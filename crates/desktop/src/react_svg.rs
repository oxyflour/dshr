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
}
