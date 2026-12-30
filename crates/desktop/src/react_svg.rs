use std::{
    collections::{HashMap, VecDeque},
    fmt::Write,
    hash::{Hash, Hasher},
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};

use gpui::{Hsla, Pixels, RenderImage, SharedString, Transformation, point, px, radians};
use image::{Frame, RgbaImage};
use regex::Regex;
use resvg::{tiny_skia, usvg};
use serde::{Deserialize, Deserializer};

static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?").expect("SVG number syntax")
});

static PAINT_ATTR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(?:fill|stroke|stop-color)\s*=\s*"([^"]+)""#)
        .expect("SVG paint attr syntax")
});

static CURRENT_COLOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)currentColor").expect("currentColor regex"));

const POLYCHROME_CACHE_LIMIT: usize = 512;

struct PolychromeCache {
    map: HashMap<u64, Arc<RenderImage>>,
    order: VecDeque<u64>,
}

static POLYCHROME_CACHE: LazyLock<Mutex<PolychromeCache>> = LazyLock::new(|| {
    Mutex::new(PolychromeCache {
        map: HashMap::new(),
        order: VecDeque::new(),
    })
});

fn is_polychrome_markup(markup: &str) -> bool {
    if markup.contains("<linearGradient")
        || markup.contains("<radialGradient")
        || markup.contains("<stop")
        || markup.contains("<foreignObject")
    {
        return true;
    }
    let mut explicit_colors = Vec::new();
    for cap in PAINT_ATTR.captures_iter(markup) {
        let value = cap[1].trim();
        let lower = value.to_ascii_lowercase();
        if lower.is_empty()
            || lower == "none"
            || lower == "transparent"
            || lower == "currentcolor"
            || lower.starts_with("url(")
        {
            continue;
        }
        if !explicit_colors.contains(&lower) {
            explicit_colors.push(lower);
        }
    }
    if explicit_colors.is_empty() {
        return false;
    }
    // Any explicit non-currentColor paint (including single-color artworks like #679EFE
    // or multi-color wordmarks combining currentColor + #ffffff) must bypass GPUI's
    // monochrome svg().text_color(...) override.
    true
}

fn hsla_to_hex(color: Hsla) -> String {
    let rgb = color.to_rgb();
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}", byte(rgb.r), byte(rgb.g), byte(rgb.b))
}

#[derive(Clone)]
pub(super) struct HostedSvg {
    pub(super) asset: SharedString,
    pub(super) motion: Option<Arc<SvgPathMotion>>,
    pub(super) polychrome: bool,
}

static FOREIGN_OBJECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)<foreignObject\b([^>]*)>([\s\S]*?)</foreignObject>").expect("foreignObject regex")
});

static FO_ATTR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(x|y|width|height)\s*=\s*"([^"]+)""#).expect("foreignObject attr regex")
});

static FO_GRADIENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)(conic|linear)-gradient\(((?:[^()]|\([^()]*\))*)\)").expect("gradient regex")
});

static FO_FROM_DEG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*from\s+(-?[\d.]+)\s*deg\b").expect("conic from deg regex")
});

static FO_STOP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:rgb\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*\)|#([0-9a-f]{3,8}))(?:\s+([\d.]+)(deg|%))?")
        .expect("gradient stop regex")
});

fn parse_stop_rgb(cap: &regex::Captures<'_>) -> Option<[u8; 3]> {
    if let (Some(r), Some(g), Some(b)) = (cap.get(1), cap.get(2), cap.get(3)) {
        return Some([
            r.as_str().parse().ok()?,
            g.as_str().parse().ok()?,
            b.as_str().parse().ok()?,
        ]);
    }
    let hex = cap.get(4)?.as_str();
    match hex.len() {
        3 | 4 => {
            let mut it = hex.chars();
            let d = |c: char| c.to_digit(16).map(|v| (v * 17) as u8);
            Some([d(it.next()?)?, d(it.next()?)?, d(it.next()?)?])
        }
        6 | 8 => Some([
            u8::from_str_radix(&hex[0..2], 16).ok()?,
            u8::from_str_radix(&hex[2..4], 16).ok()?,
            u8::from_str_radix(&hex[4..6], 16).ok()?,
        ]),
        _ => None,
    }
}

fn rewrite_foreign_object_gradients(markup: &str) -> std::borrow::Cow<'_, str> {
    if !markup.contains("<foreignObject") {
        return std::borrow::Cow::Borrowed(markup);
    }
    let mut index = 0usize;
    FOREIGN_OBJECT.replace_all(markup, |caps: &regex::Captures<'_>| {
        let attrs = &caps[1];
        let body = &caps[2];
        let Some(grad) = FO_GRADIENT.captures(body) else {
            return caps[0].to_owned();
        };
        let is_conic = grad[1].eq_ignore_ascii_case("conic");
        let grad_args = &grad[2];
        let stops_raw: Vec<_> = FO_STOP.captures_iter(grad_args).collect();
        if stops_raw.is_empty() {
            return caps[0].to_owned();
        }
        let mut x = "0";
        let mut y = "0";
        let mut width = "100%";
        let mut height = "100%";
        for attr in FO_ATTR.captures_iter(attrs) {
            match attr[1].to_ascii_lowercase().as_str() {
                "x" => x = attr.get(2).map_or("0", |m| m.as_str()),
                "y" => y = attr.get(2).map_or("0", |m| m.as_str()),
                "width" => width = attr.get(2).map_or("100%", |m| m.as_str()),
                "height" => height = attr.get(2).map_or("100%", |m| m.as_str()),
                _ => {}
            }
        }
        let last = stops_raw.len().saturating_sub(1);
        let parsed_stops: Vec<(f32, [u8; 3])> = stops_raw
            .iter()
            .enumerate()
            .filter_map(|(i, stop)| {
                let rgb = parse_stop_rgb(stop)?;
                let offset = match (stop.get(5), stop.get(6)) {
                    (Some(val), Some(unit)) => {
                        let n: f32 = val.as_str().parse().unwrap_or(0.0);
                        if unit.as_str().eq_ignore_ascii_case("deg") {
                            (n / 360.0).clamp(0.0, 1.0)
                        } else {
                            (n / 100.0).clamp(0.0, 1.0)
                        }
                    }
                    _ => if last == 0 { 0.0 } else { i as f32 / last as f32 },
                };
                Some((offset, rgb))
            })
            .collect();
        if parsed_stops.is_empty() {
            return caps[0].to_owned();
        }

        if is_conic
            && let (Ok(xf), Ok(yf), Ok(wf), Ok(hf)) = (
                x.parse::<f32>(),
                y.parse::<f32>(),
                width.parse::<f32>(),
                height.parse::<f32>(),
            )
        {
            let from_deg: f32 = FO_FROM_DEG
                .captures(grad_args)
                .and_then(|c| c[1].parse().ok())
                .unwrap_or(0.0);
            let cx = xf + wf * 0.5;
            let cy = yf + hf * 0.5;
            let r = (wf * wf + hf * hf).sqrt() * 0.5;
            let sample = |t: f32| -> [u8; 3] {
                if parsed_stops.len() == 1 || t <= parsed_stops[0].0 {
                    return parsed_stops[0].1;
                }
                for pair in parsed_stops.windows(2) {
                    if t <= pair[1].0 {
                        let span = (pair[1].0 - pair[0].0).max(1e-5);
                        let f = ((t - pair[0].0) / span).clamp(0.0, 1.0);
                        return [
                            (pair[0].1[0] as f32 + (pair[1].1[0] as f32 - pair[0].1[0] as f32) * f).round() as u8,
                            (pair[0].1[1] as f32 + (pair[1].1[1] as f32 - pair[0].1[1] as f32) * f).round() as u8,
                            (pair[0].1[2] as f32 + (pair[1].1[2] as f32 - pair[0].1[2] as f32) * f).round() as u8,
                        ];
                    }
                }
                parsed_stops.last().unwrap().1
            };
            let slices = 36usize;
            let step_deg = 360.0 / slices as f32;
            let mut out = String::new();
            for s in 0..slices {
                let d0 = s as f32 * step_deg;
                let d1 = d0 + step_deg + 0.6;
                let a0 = (from_deg - 90.0 + d0).to_radians();
                let a1 = (from_deg - 90.0 + d1).to_radians();
                let (x1, y1) = (cx + r * a0.cos(), cy + r * a0.sin());
                let (x2, y2) = (cx + r * a1.cos(), cy + r * a1.sin());
                let [cr, cg, cb] = sample((s as f32 + 0.5) / slices as f32);
                let _ = write!(
                    out,
                    r##"<path d="M {cx:.2} {cy:.2} L {x1:.2} {y1:.2} A {r:.2} {r:.2} 0 0 1 {x2:.2} {y2:.2} Z" fill="#{cr:02x}{cg:02x}{cb:02x}"/>"##
                );
            }
            return out;
        }

        let id = format!("dshr-fo-grad-{index}");
        index += 1;
        let mut stops_xml = String::new();
        for (offset, [cr, cg, cb]) in &parsed_stops {
            let _ = write!(
                stops_xml,
                r##"<stop offset="{offset:.4}" stop-color="#{cr:02x}{cg:02x}{cb:02x}"/>"##
            );
        }
        format!(
            r#"<defs><linearGradient id="{id}" x1="0%" y1="0%" x2="100%" y2="100%">{stops_xml}</linearGradient></defs><rect x="{x}" y="{y}" width="{width}" height="{height}" fill="url(#{id})"/>"#
        )
    })
}

impl HostedSvg {
    pub(super) fn rasterize_polychrome(
        &self,
        current_color: Hsla,
        size_hint: Option<(f32, f32)>,
        scale: f32,
        rotate: bool,
    ) -> Option<Arc<RenderImage>> {
        let markup = self.asset.strip_prefix(crate::HOSTED_ICON_ASSET_PREFIX)?;
        let hex = hsla_to_hex(current_color);
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let key = {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            markup.hash(&mut hasher);
            hex.hash(&mut hasher);
            size_hint
                .map(|(w, h)| (w.round() as u32, h.round() as u32))
                .hash(&mut hasher);
            (scale * 100.0).round().to_bits().hash(&mut hasher);
            rotate.hash(&mut hasher);
            hasher.finish()
        };
        if let Ok(mut cache) = POLYCHROME_CACHE.lock()
            && let Some(hit) = cache.map.get(&key).cloned()
        {
            if cache.order.back().copied() != Some(key) {
                cache.order.retain(|k| *k != key);
                cache.order.push_back(key);
            }
            return Some(hit);
        }

        let resolved = if markup.contains("currentColor") || markup.contains("currentcolor") {
            CURRENT_COLOR.replace_all(markup, hex.as_str()).into_owned()
        } else {
            markup.to_owned()
        };
        let resolved = rewrite_foreign_object_gradients(&resolved).into_owned();
        let rendered = std::thread::Builder::new()
            .name("svg-raster".to_owned())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                let options = usvg::Options::default();
                let tree = usvg::Tree::from_str(&resolved, &options).ok()?;
                let intrinsic = tree.size();
                let (target_w, target_h) = match size_hint {
                    Some((w, h)) if w > 0.5 && h > 0.5 => (w * scale, h * scale),
                    _ => (intrinsic.width() * scale, intrinsic.height() * scale),
                };
                let px_w = target_w.ceil().clamp(1.0, 2048.0) as u32;
                let px_h = target_h.ceil().clamp(1.0, 2048.0) as u32;
                let sx = px_w as f32 / intrinsic.width().max(1.0);
                let sy = px_h as f32 / intrinsic.height().max(1.0);
                let uniform = sx.min(sy);
                let dx = (px_w as f32 - intrinsic.width() * uniform) * 0.5;
                let dy = (px_h as f32 - intrinsic.height() * uniform) * 0.5;

                let mut pixmap = tiny_skia::Pixmap::new(px_w, px_h)?;
                let mut transform =
                    tiny_skia::Transform::from_scale(uniform, uniform).post_translate(dx, dy);
                if rotate {
                    transform =
                        transform.post_rotate_at(180.0, px_w as f32 * 0.5, px_h as f32 * 0.5);
                }
                resvg::render(&tree, transform, &mut pixmap.as_mut());

                let mut pixels = Vec::with_capacity((px_w * px_h * 4) as usize);
                for pixel in pixmap.pixels() {
                    let c = pixel.demultiply();
                    // GPUI RenderImage expects BGRA byte order.
                    pixels.extend_from_slice(&[c.blue(), c.green(), c.red(), c.alpha()]);
                }
                let image = RgbaImage::from_raw(px_w, px_h, pixels)?;
                Some(Arc::new(RenderImage::new(vec![Frame::new(image)])))
            })
            .ok()?
            .join()
            .ok()??;

        if let Ok(mut cache) = POLYCHROME_CACHE.lock() {
            if !cache.map.contains_key(&key) {
                if cache.map.len() >= POLYCHROME_CACHE_LIMIT
                    && let Some(evicted) = cache.order.pop_front()
                {
                    cache.map.remove(&evicted);
                }
                cache.order.push_back(key);
            } else if cache.order.back().copied() != Some(key) {
                cache.order.retain(|k| *k != key);
                cache.order.push_back(key);
            }
            cache.map.insert(key, Arc::clone(&rendered));
        }
        Some(rendered)
    }
}

impl<'de> Deserialize<'de> for HostedSvg {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let markup = String::deserialize(deserializer)?;
        let motion = markup
            .contains("<animate ")
            .then(|| SvgPathMotion::compile(&markup))
            .flatten();
        let polychrome = motion.is_none() && is_polychrome_markup(&markup);
        Ok(Self {
            asset: asset(&markup),
            motion: motion.map(Arc::new),
            polychrome,
        })
    }
}

fn asset(markup: &str) -> SharedString {
    format!("{}{markup}", crate::HOSTED_ICON_ASSET_PREFIX).into()
}

pub(super) struct SvgPathMotion {
    pub(super) duration: Duration,
    frames: Vec<SharedString>,
}

impl SvgPathMotion {
    fn compile(markup: &str) -> Option<Self> {
        let document = roxmltree::Document::parse(markup).ok()?;
        let animation = document
            .descendants()
            .find(|node| node.tag_name().name() == "animate")?;
        if animation.attribute("attributeName")? != "d"
            || animation.attribute("repeatCount")? != "indefinite"
        {
            return None;
        }
        let path = animation.parent()?.attribute_node("d")?.range_value();
        let seconds: f32 = animation
            .attribute("dur")?
            .strip_suffix('s')?
            .parse()
            .ok()?;
        if !(0.05..=10.).contains(&seconds) {
            return None;
        }
        let values: Vec<_> = animation.attribute("values")?.split(';').collect();
        let offsets: Vec<f32> = animation
            .attribute("keyTimes")?
            .split(';')
            .map(str::parse)
            .collect::<Result<_, _>>()
            .ok()?;
        if values.len() != offsets.len()
            || !(2..=12).contains(&offsets.len())
            || offsets.first() != Some(&0.)
            || offsets.last() != Some(&1.)
            || !offsets.windows(2).all(|pair| pair[0] < pair[1])
        {
            return None;
        }
        let splines = animation
            .attribute("keySplines")?
            .split(';')
            .map(|spline| {
                let values: Vec<f32> = spline
                    .split_ascii_whitespace()
                    .map(str::parse)
                    .collect::<Result<_, _>>()
                    .ok()?;
                let values: [f32; 4] = values.try_into().ok()?;
                values
                    .iter()
                    .all(|v| (0. ..=1.).contains(v))
                    .then_some(values)
            })
            .collect::<Option<Vec<_>>>()?;
        if animation.attribute("calcMode")? != "spline" || splines.len() + 1 != offsets.len() {
            return None;
        }

        let pieces: Vec<_> = NUMBER.split(values[0]).collect();
        let coordinates = values
            .iter()
            .map(|value| {
                if value.len() > 8192 || !NUMBER.split(value).eq(pieces.iter().copied()) {
                    return None;
                }
                NUMBER
                    .find_iter(value)
                    .map(|number| {
                        let number: f32 = number.as_str().parse().ok()?;
                        number.is_finite().then_some(number)
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .collect::<Option<Vec<_>>>()?;
        let animate_range = animation.range();
        let count = (seconds * 40.).ceil().clamp(8., 72.) as usize;
        let frames = (0..count)
            .map(|index| {
                let progress = index as f32 / count as f32;
                let (segment, blend) = interval(&offsets, progress);
                let blend = cubic_ease(blend, splines[segment]);
                let mut svg = String::with_capacity(markup.len() - animate_range.len());
                svg.push_str(&markup[..path.start]);
                for ((prefix, a), b) in pieces
                    .iter()
                    .zip(&coordinates[segment])
                    .zip(&coordinates[segment + 1])
                {
                    svg.push_str(prefix);
                    let _ = write!(svg, "{:.4}", lerp(*a, *b, blend));
                }
                svg.push_str(pieces.last()?);
                svg.push_str(&markup[path.end..animate_range.start]);
                svg.push_str(&markup[animate_range.end..]);
                Some(asset(&svg))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            duration: Duration::from_secs_f32(seconds),
            frames,
        })
    }

    pub(super) fn frame(&self, progress: f32) -> SharedString {
        let index = (progress * self.frames.len() as f32) as usize;
        self.frames[index.min(self.frames.len() - 1)].clone()
    }

    #[cfg(test)]
    pub(super) fn raster_changes(&self) -> bool {
        let rasterize = |progress| {
            let frame = self.frame(progress);
            let markup = frame.strip_prefix(crate::HOSTED_ICON_ASSET_PREFIX)?;
            let tree = resvg::usvg::Tree::from_str(markup, &Default::default()).ok()?;
            let size = tree.size().to_int_size();
            let mut image = resvg::tiny_skia::Pixmap::new(size.width(), size.height())?;
            resvg::render(
                &tree,
                resvg::tiny_skia::Transform::identity(),
                &mut image.as_mut(),
            );
            image
                .pixels()
                .iter()
                .any(|pixel| pixel.alpha() != 0)
                .then_some(image)
        };
        let (Some(rest), Some(up), Some(down)) = (rasterize(0.), rasterize(0.35), rasterize(0.75))
        else {
            return false;
        };
        rest.data() != up.data() && up.data() != down.data()
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SvgSway {
    frames: Vec<TransformFrame>,
    origin_y: f32,
}

#[derive(Clone, Deserialize)]
struct TransformFrame {
    at: f32,
    angle: f32,
    x: f32,
    y: f32,
}

impl SvgSway {
    pub(super) fn transform(&self, progress: f32, height: Pixels) -> Transformation {
        if self.frames.len() < 2 {
            return Transformation::default();
        }
        let index = self
            .frames
            .partition_point(|frame| frame.at <= progress)
            .saturating_sub(1)
            .min(self.frames.len() - 2);
        let (a, b) = (&self.frames[index], &self.frames[index + 1]);
        let blend = cubic_ease(
            ((progress - a.at) / (b.at - a.at)).clamp(0., 1.),
            [0.42, 0., 0.58, 1.],
        );
        let angle = lerp(a.angle, b.angle, blend).to_radians();
        let (sin, cos) = angle.sin_cos();
        let (x, y) = (lerp(a.x, b.x, blend), lerp(a.y, b.y, blend));
        // GPUI rotates about the center. Move that pivot to the authored origin.
        let pivot = f32::from(height) * (self.origin_y - 0.5);
        Transformation::rotate(radians(angle)).with_translation(point(
            px(x * cos - y * sin + pivot * sin),
            px(x * sin + y * cos + pivot * (1. - cos)),
        ))
    }
}

fn interval(offsets: &[f32], progress: f32) -> (usize, f32) {
    let index = offsets
        .partition_point(|offset| *offset <= progress)
        .saturating_sub(1)
        .min(offsets.len() - 2);
    (
        index,
        (progress - offsets[index]) / (offsets[index + 1] - offsets[index]),
    )
}

fn lerp(a: f32, b: f32, fraction: f32) -> f32 {
    a + (b - a) * fraction
}

fn cubic_ease(fraction: f32, [x1, y1, x2, y2]: [f32; 4]) -> f32 {
    if fraction <= 0. || fraction >= 1. {
        return fraction;
    }
    let coordinate = |t: f32, a: f32, b: f32| {
        let rest = 1. - t;
        3. * rest * rest * t * a + 3. * rest * t * t * b + t * t * t
    };
    let (mut low, mut high) = (0., 1.);
    for _ in 0..12 {
        let mid = (low + high) / 2.;
        if coordinate(mid, x1, x2) < fraction {
            low = mid;
        } else {
            high = mid;
        }
    }
    coordinate((low + high) / 2., y1, y2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polychrome_svg_preserves_dark_and_light_badge_pixels() {
        let markup = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 20"><rect x="0" y="0" width="40" height="20" fill="currentColor"/><rect x="10" y="5" width="20" height="10" fill="#ffffff"/></svg>"##;
        let svg: HostedSvg = serde_json::from_str(&serde_json::to_string(markup).unwrap()).unwrap();
        assert!(svg.polychrome);
        let img = svg
            .rasterize_polychrome(gpui::rgb(0x111111).into(), Some((40.0, 20.0)), 1.0, false)
            .expect("rasterized");
        let bytes = img.as_bytes(0).expect("frame bytes");
        let mut saw_dark = false;
        let mut saw_light = false;
        for px in bytes.as_chunks::<4>().0 {
            let luma = px[0] as u16 + px[1] as u16 + px[2] as u16;
            if px[3] > 200 && luma < 100 {
                saw_dark = true;
            }
            if px[3] > 200 && luma > 700 {
                saw_light = true;
            }
        }
        assert!(
            saw_dark && saw_light,
            "expected both dark pill and white glyph pixels"
        );

        let mono = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M0 0h16v16H0z" fill="currentColor"/></svg>"#;
        let mono_svg: HostedSvg =
            serde_json::from_str(&serde_json::to_string(mono).unwrap()).unwrap();
        assert!(!mono_svg.polychrome);
    }

    #[test]
    fn plugin_artwork_search_foreign_object_gradient_renders_ring_pixels() {
        let markup = r##"<svg width="36" height="36" viewBox="0 0 36 36" fill="none" xmlns="http://www.w3.org/2000/svg"><path d="M26.5362 26.9865L22.3813 22.8317" stroke="#658EFF" stroke-width="3"/><g clip-path="url(#sring)"><g transform="matrix(0.0119394 -0.00173904 0.00173904 0.0119394 15.7661 16.2159)"><foreignObject x="-958.94" y="-958.94" width="1917.88" height="1917.88"><div style="background:conic-gradient(from 90deg, rgb(65, 225, 172) 0deg, rgb(101, 142, 255) 62.0619deg, rgb(65, 225, 172) 360deg)"></div></foreignObject></g></g><defs><clipPath id="sring"><path d="M21.9717 16.2159H19.9717C19.9717 18.5386 18.0888 20.4215 15.7661 20.4215V22.4215V24.4215C20.2979 24.4215 23.9717 20.7478 23.9717 16.2159H21.9717ZM15.7661 22.4215V20.4215C13.4434 20.4215 11.5605 18.5386 11.5605 16.2159H9.56055H7.56055C7.56055 20.7478 11.2343 24.4215 15.7661 24.4215V22.4215ZM9.56055 16.2159H11.5605C11.5605 13.8933 13.4434 12.0104 15.7661 12.0104V10.0104V8.01038C11.2343 8.01038 7.56055 11.6841 7.56055 16.2159H9.56055ZM15.7661 10.0104V12.0104C18.0888 12.0104 19.9717 13.8933 19.9717 16.2159H21.9717H23.9717C23.9717 11.6841 20.2979 8.01038 15.7661 8.01038V10.0104Z"/></clipPath></defs></svg>"##;
        let svg: HostedSvg = serde_json::from_str(&serde_json::to_string(markup).unwrap()).unwrap();
        assert!(svg.polychrome, "foreignObject gradient SVG must be polychrome");
        let img = svg
            .rasterize_polychrome(gpui::rgb(0xffffff).into(), Some((36.0, 36.0)), 1.0, false)
            .expect("PluginArtworkSearch rasterized");
        let bytes = img.as_bytes(0).expect("frame bytes");
        // GPUI RenderImage is BGRA.
        let mut saw_teal = false;
        let mut saw_blue = false;
        for (i, px) in bytes.as_chunks::<4>().0.iter().enumerate() {
            let x = i % 36;
            let y = i / 36;
            if px[3] > 180 && x < 21 && y < 21 {
                let (b, g, r) = (px[0], px[1], px[2]);
                if g > 170 && g > b {
                    saw_teal = true;
                }
                if b > 170 && b > r {
                    saw_blue = true;
                }
            }
        }
        assert!(
            saw_teal && saw_blue,
            "expected PluginArtworkSearch ring region (x<21,y<21) to contain both teal and blue pixels (saw_teal={saw_teal}, saw_blue={saw_blue})"
        );
    }
}
