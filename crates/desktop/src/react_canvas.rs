use std::{cell::Cell, collections::HashMap, rc::Rc, sync::Arc};

use async_channel::Sender;
use base64::{Engine, engine::general_purpose::STANDARD};
use gpui::{
    AnyElement, Bounds, Corners, Pixels, RenderImage, Window, canvas, point, prelude::*, px, size,
};
use image::{Frame, ImageFormat, Pixel, RgbaImage};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::markdown_images::svg_pixels;

const ATLAS_SHA256: &str = "6ab7c778b7085b0248525bd5640933eee2891c836ba33129a1bd6bbae80eaf63";
const ATLAS_LENGTH: usize = 189_208;
const MAX_FRAME_EDGE: u32 = 4096;

pub(super) fn decode_canvas_asset(encoded: String) -> Option<Value> {
    if encoded.len() != ATLAS_LENGTH.div_ceil(3) * 4 {
        return None;
    }
    let bytes = STANDARD.decode(encoded).ok()?;
    if bytes.len() != ATLAS_LENGTH || format!("{:x}", Sha256::digest(&bytes)) != ATLAS_SHA256 {
        return None;
    }
    let atlas = image::load_from_memory_with_format(&bytes, ImageFormat::WebP)
        .ok()?
        .into_rgba8();
    let (width, height) = atlas.dimensions();
    if (width, height) != (2304, 1296) {
        return None;
    }
    let channels: Vec<_> = atlas
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|pixel| [pixel[0], pixel[1]])
        .collect();
    Some(json!({"width":width, "height":height, "channels":STANDARD.encode(channels)}))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CanvasFrame {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    svg: Option<String>,
    mask: Option<AlphaMask>,
    lettering: Option<LetteringLayer>,
    scale: Option<f32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AlphaMask {
    x: f32,
    y: f32,
    width: u32,
    height: u32,
    display_width: f32,
    display_height: f32,
    opacity: f32,
    alpha: String,
}

impl AlphaMask {
    fn apply(self, frame: Bounds<Pixels>, image: &mut RgbaImage) -> Option<()> {
        let (width, height) = (self.width, self.height);
        if width == 0
            || height == 0
            || width > 512
            || height > 512
            || ![self.x, self.y, self.display_width, self.display_height]
                .iter()
                .all(|value| value.is_finite())
            || self.display_width <= 0.
            || self.display_height <= 0.
            || !(0. ..=1.).contains(&self.opacity)
        {
            return None;
        }
        let length = (width * height) as usize;
        if self.alpha.len() != length.div_ceil(3) * 4 {
            return None;
        }
        let alpha = STANDARD.decode(self.alpha).ok()?;
        if alpha.len() != length {
            return None;
        }
        let sample = |x: u32, y: u32| f32::from(alpha[(y * width + x) as usize]);
        let scale_x = f32::from(frame.size.width) / image.width() as f32;
        let scale_y = f32::from(frame.size.height) / image.height() as f32;
        let match_column = |x: u32| {
            let position = f32::from(frame.origin.x) + (x as f32 + 0.5) * scale_x;
            sample_axis(position, self.x, self.display_width, width)
        };
        let columns: Vec<_> = (0..image.width()).map(match_column).collect();
        for (y, row) in image.rows_mut().enumerate() {
            let position = f32::from(frame.origin.y) + (y as f32 + 0.5) * scale_y;
            let vertical = sample_axis(position, self.y, self.display_height, height);
            for (pixel, horizontal) in row.zip(&columns) {
                if pixel.0[3] == 0 {
                    continue;
                }
                let coverage = match (*horizontal, vertical) {
                    (Some((x0, x1, dx)), Some((y0, y1, dy))) => {
                        let top = sample(x0, y0) * (1. - dx) + sample(x1, y0) * dx;
                        let bottom = sample(x0, y1) * (1. - dx) + sample(x1, y1) * dx;
                        top * (1. - dy) + bottom * dy
                    }
                    _ => 0.,
                };
                pixel.0[3] = (f32::from(pixel.0[3]) * coverage * self.opacity / 255.).round() as u8;
            }
        }
        Some(())
    }
}

fn sample_axis(position: f32, start: f32, extent: f32, pixels: u32) -> Option<(u32, u32, f32)> {
    let offset = (position - start) / extent;
    if !(0. ..1.).contains(&offset) {
        return None;
    }
    let coordinate = (offset * pixels as f32 - 0.5).clamp(0., (pixels - 1) as f32);
    let low = coordinate.floor() as u32;
    Some((low, (low + 1).min(pixels - 1), coordinate.fract()))
}

impl CanvasFrame {
    #[cfg(test)]
    pub(super) fn has_mask(&self) -> bool {
        self.mask.is_some()
    }
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct LetteringLayer {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    source_width: f32,
    source_height: f32,
    font_size: f32,
    ink: String,
    labels: Vec<CanvasLabel>,
}

#[derive(Deserialize, PartialEq)]
struct CanvasLabel {
    text: String,
    x: f32,
    y: f32,
    opacity: f32,
}

impl LetteringLayer {
    fn paint(&self, rect: Bounds<Pixels>, scale: f32) -> Option<RgbaImage> {
        if self.labels.len() > 5000
            || ![
                self.source_width,
                self.source_height,
                self.width,
                self.height,
            ]
            .into_iter()
            .all(|edge| edge.is_finite() && edge > 0.)
            || !(1. ..=48.).contains(&self.font_size)
        {
            return None;
        }
        let width = f32::from(rect.size.width);
        let height = f32::from(rect.size.height);
        let scale = scale.min(MAX_FRAME_EDGE as f32 / width.max(height));
        let mut image = RgbaImage::new(
            (width * scale).ceil() as u32,
            (height * scale).ceil() as u32,
        );
        let scale_x = self.width / self.source_width * image.width() as f32 / width;
        let scale_y = self.height / self.source_height * image.height() as f32 / height;
        let x_offset = (self.x - f32::from(rect.origin.x)) * image.width() as f32 / width;
        let y_offset = (self.y - f32::from(rect.origin.y)) * image.height() as f32 / height;
        let baseline = self.font_size * 1.15;
        let mut phrases = HashMap::new();
        for label in &self.labels {
            let glyphs = label.text.as_str();
            if glyphs.len() > 100
                || !(0. ..=1.).contains(&label.opacity)
                || !label.x.is_finite()
                || !label.y.is_finite()
            {
                return None;
            }
            let tile = match phrases.entry(glyphs) {
                std::collections::hash_map::Entry::Occupied(tile) => tile.into_mut(),
                std::collections::hash_map::Entry::Vacant(tile) => {
                    let logical_width = (glyphs.len() as f32 * self.font_size * 0.602).ceil() + 2.;
                    let logical_height = self.font_size * 1.5;
                    let pixel_width = (logical_width * scale_x).ceil().max(1.);
                    let pixel_height = (logical_height * scale_y).ceil().max(1.);
                    let text = canvas_xml(glyphs);
                    let ink = canvas_xml(&self.ink);
                    let svg = format!(
                        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{pixel_width}" height="{pixel_height}" viewBox="0 0 {logical_width} {logical_height}" preserveAspectRatio="none"><text x="0" y="{baseline}" font-family="Consolas, monospace" font-size="{}" font-weight="500" fill="{ink}" xml:space="preserve">{text}</text></svg>"#,
                        self.font_size
                    );
                    tile.insert(svg_pixels(svg.as_bytes(), Some(MAX_FRAME_EDGE)).ok()?)
                }
            };
            let left = (x_offset + label.x * scale_x).round() as i32;
            let top = (y_offset + (label.y - baseline) * scale_y).round() as i32;
            blend_label(&mut image, tile, left, top, label.opacity);
        }
        Some(image)
    }
}

fn canvas_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn blend_label(destination: &mut RgbaImage, tile: &RgbaImage, x: i32, y: i32, opacity: f32) {
    let right = x
        .saturating_add(tile.width() as i32)
        .min(destination.width() as i32);
    let bottom = y
        .saturating_add(tile.height() as i32)
        .min(destination.height() as i32);
    for row in y.max(0)..bottom {
        for column in x.max(0)..right {
            let mut pixel = *tile.get_pixel((column - x) as u32, (row - y) as u32);
            if pixel.0[3] != 0 {
                pixel.0[3] = (f32::from(pixel.0[3]) * opacity).round() as u8;
                destination
                    .get_pixel_mut(column as u32, row as u32)
                    .blend(&pixel);
            }
        }
    }
}

struct LetteringCache {
    layer: LetteringLayer,
    rect: Bounds<Pixels>,
    scale: f32,
    image: RgbaImage,
}

#[derive(Default)]
pub(super) struct CanvasRasterizer {
    lettering: Option<LetteringCache>,
}

impl CanvasRasterizer {
    pub(super) fn rasterize(&mut self, frame: CanvasFrame) -> Option<CanvasImage> {
        let CanvasFrame {
            x,
            y,
            width,
            height,
            svg,
            mask,
            lettering,
            scale,
        } = frame;
        if ![x, y, width, height].iter().all(|value| value.is_finite()) || width < 1. || height < 1.
        {
            return None;
        }
        let rect = Bounds::new(point(px(x), px(y)), size(px(width), px(height)));
        let mut image = if let (Some(mask), Some(layer), Some(scale)) = (mask, lettering, scale) {
            if !(1. ..=2.).contains(&scale) {
                return None;
            }
            if self.lettering.as_ref().is_none_or(|cache| {
                cache.layer != layer || cache.rect != rect || cache.scale != scale
            }) {
                let image = layer.paint(rect, scale)?;
                self.lettering = Some(LetteringCache {
                    layer,
                    rect,
                    scale,
                    image,
                });
            }
            let mut image = self.lettering.as_ref()?.image.clone();
            mask.apply(rect, &mut image)?;
            image
        } else {
            let svg = svg?;
            if svg.len() > 1024 * 1024 {
                return None;
            }
            svg_pixels(svg.as_bytes(), Some(MAX_FRAME_EDGE)).ok()?
        };
        for pixel in image.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Some(CanvasImage {
            rect,
            pixels: Arc::new(RenderImage::new(vec![Frame::new(image)])),
        })
    }
}

#[derive(Clone)]
pub(super) struct CanvasImage {
    rect: Bounds<Pixels>,
    pixels: Arc<RenderImage>,
}

#[cfg(test)]
impl CanvasImage {
    pub(super) fn visible_pixels(&self) -> usize {
        self.pixels
            .as_bytes(0)
            .into_iter()
            .flat_map(|bytes| bytes.as_chunks::<4>().0.iter())
            .filter(|pixel| pixel[3] != 0)
            .count()
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Layout {
    serial: u64,
    id: u32,
    width: Pixels,
    height: Pixels,
    scale: f32,
    active: bool,
    reduced_motion: bool,
}

#[derive(Default)]
pub(super) struct CanvasSurface {
    layout: Rc<Cell<Option<Layout>>>,
    painted: Rc<Cell<Option<Arc<RenderImage>>>>,
    image: Option<CanvasImage>,
    pending: Option<CanvasFrame>,
    rasterizing: bool,
    rasterizer: CanvasRasterizer,
    generation: u64,
}

impl CanvasSurface {
    pub(super) fn clear(&mut self) {
        self.generation += 1;
        self.pending = None;
        self.image = None;
        self.rasterizer = CanvasRasterizer::default();
    }

    pub(super) fn stage(&mut self, frame: CanvasFrame) {
        self.pending = Some(frame);
    }

    pub(super) fn begin(&mut self) -> Option<(u64, CanvasFrame, CanvasRasterizer)> {
        if self.rasterizing {
            return None;
        }
        let frame = self.pending.take()?;
        self.rasterizing = true;
        Some((self.generation, frame, std::mem::take(&mut self.rasterizer)))
    }

    pub(super) fn finish(
        &mut self,
        generation: u64,
        image: Option<CanvasImage>,
        rasterizer: CanvasRasterizer,
    ) -> bool {
        self.rasterizing = false;
        if self.generation == generation {
            self.image = image;
            self.rasterizer = rasterizer;
            return true;
        }
        false
    }

    pub(super) fn retire(&self, window: &mut Window) {
        if let Some(painted) = self.painted.take() {
            if self
                .image
                .as_ref()
                .is_some_and(|image| Arc::ptr_eq(&image.pixels, &painted))
            {
                self.painted.set(Some(painted));
            } else {
                let _ = window.drop_image(painted);
            }
        }
    }

    pub(super) fn layer(
        &self,
        worker: Sender<Value>,
        serial: u64,
        id: u32,
        reduced_motion: bool,
    ) -> AnyElement {
        let last = self.layout.clone();
        let painted = self.painted.clone();
        let image = self.image.clone();
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let layout = Layout {
                    serial,
                    id,
                    width: bounds.size.width,
                    height: bounds.size.height,
                    scale: window.scale_factor().clamp(1., 2.),
                    active: window.is_window_active(),
                    reduced_motion,
                };
                if last.get() != Some(layout) && worker.try_send(json!({
                "kind":"canvasLayout", "serial":serial, "id":id, "width":f32::from(layout.width),
                "height":f32::from(layout.height), "scale":layout.scale, "active":layout.active,
                "reducedMotion":layout.reduced_motion,
            })).is_ok() {
                last.set(Some(layout));
            }
                if let Some(image) = image
                    && layout.active
                    && !layout.reduced_motion
                {
                    let bounds = Bounds::new(bounds.origin + image.rect.origin, image.rect.size);
                    if window
                        .paint_image(bounds, Corners::default(), image.pixels.clone(), 0, false)
                        .is_ok()
                    {
                        painted.set(Some(image.pixels));
                    }
                }
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }
}
