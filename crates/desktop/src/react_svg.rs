use std::{
    fmt::Write,
    sync::{Arc, LazyLock},
    time::Duration,
};

use gpui::{Pixels, SharedString, Transformation, point, px, radians};
use regex::Regex;
use serde::{Deserialize, Deserializer};

static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?").expect("SVG number syntax")
});

#[derive(Clone)]
pub(super) struct HostedSvg {
    pub(super) asset: SharedString,
    pub(super) motion: Option<Arc<SvgPathMotion>>,
}

impl<'de> Deserialize<'de> for HostedSvg {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let markup = String::deserialize(deserializer)?;
        let motion = markup
            .contains("<animate ")
            .then(|| SvgPathMotion::compile(&markup))
            .flatten();
        Ok(Self {
            asset: asset(&markup),
            motion: motion.map(Arc::new),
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
