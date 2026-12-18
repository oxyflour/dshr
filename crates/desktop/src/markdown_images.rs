use std::{
    io::{self, Cursor, Read},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
    time::Duration,
};

use dshr_agent_core::win_file::{
    relative::{Parent, relative},
    resolve_file_path, unprefixed,
};
use gpui::{App, Asset, ImageCacheError, Img, ObjectFit, RenderImage, StyledImage, img};
use image::{
    AnimationDecoder, Frame, ImageDecoder, ImageFormat, ImageReader, RgbaImage,
    codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder},
    imageops::{self, FilterType},
};
use resvg::{
    tiny_skia::{Pixmap, Transform},
    usvg,
};
use url::Url;

use crate::file_preview::FilePreview;

const MAX_BYTES: usize = 20 * 1024 * 1024;
const MAX_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_PREVIEW_EDGE: u32 = 1600;

#[derive(Clone, Hash)]
enum Source {
    Workspace { root: PathBuf, path: PathBuf },
    Web(Url),
}

#[derive(Clone, Hash)]
pub(super) struct MarkdownImage {
    source: Source,
    // A reopened message should observe the latest local file, as the original
    // client's versioned media route does when its image remounts.
    message: u64,
}

impl MarkdownImage {
    pub(super) fn new(destination: &str, workspace: &Path, message: u64) -> Option<Self> {
        if let Some(url) = super::markdown_view::external_link(destination) {
            return Some(Self {
                source: Source::Web(url),
                message: 0,
            });
        }
        let preview = FilePreview::markdown(destination)?;
        if preview
            .path
            .as_bytes()
            .iter()
            .take(2)
            .filter(|&&ch| matches!(ch, b'/' | b'\\'))
            .count()
            == 2
        {
            return None;
        }
        Some(Self {
            source: Source::Workspace {
                root: workspace.into(),
                path: PathBuf::from(preview.path),
            },
            message,
        })
    }

    pub(super) fn render(&self, alt: String) -> Img {
        let request = self.clone();
        img(move |window: &mut gpui::Window, app: &mut App| {
            window.use_asset::<LoadMarkdownImage>(&request, app)
        })
        .object_fit(ObjectFit::Contain)
        .with_loading(|| gpui::div().child("正在加载图片…").into_any_element())
        .with_fallback(move || {
            gpui::div()
                .child(format!("图片无法读取 · {alt}"))
                .into_any_element()
        })
    }
}

use gpui::prelude::*;

struct LoadMarkdownImage;

impl Asset for LoadMarkdownImage {
    type Source = MarkdownImage;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        source: Self::Source,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        cx.background_executor().spawn(async move {
            read_image(source.source)
                .map(Arc::new)
                .map_err(|error| ImageCacheError::Io(Arc::new(error)))
        })
    }
}

fn read_image(source: Source) -> io::Result<RenderImage> {
    let bytes = match source {
        Source::Workspace { root, path } => read_workspace_image(&root, &path)?,
        Source::Web(url) => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(read_web_image(url))?,
    };
    decode_image(&bytes)
}

pub(super) fn decode_image(bytes: &[u8]) -> io::Result<RenderImage> {
    match image::guess_format(bytes) {
        Ok(format) => raster(bytes, format),
        Err(_) => vector(bytes),
    }
}

fn read_workspace_image(workspace: &Path, path: &Path) -> io::Result<Vec<u8>> {
    let root = workspace.canonicalize()?;
    let target = resolve_file_path(workspace, path)?;
    let relative_path = relative(workspace, &target)
        .or_else(|| relative(&unprefixed(&root).ok()?, &target))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "image is outside the workspace",
            )
        })?;
    let directory = relative_path.parent().ok_or(io::ErrorKind::NotFound)?;
    let name = relative_path.file_name().ok_or(io::ErrorKind::NotFound)?;
    let parent = Parent::open(&root, directory, false)?;
    let file = parent
        .existing(name, true)?
        .ok_or(io::ErrorKind::NotFound)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES as u64 {
        return Err(io::Error::other("unsupported workspace image"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES {
        return Err(io::Error::other(
            "workspace image exceeds the preview limit",
        ));
    }
    Ok(bytes)
}

async fn read_web_image(url: Url) -> io::Result<Vec<u8>> {
    let http_error = |error: reqwest::Error| io::Error::other(error.without_url());
    let client = reqwest::Client::builder()
        .referer(false)
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let target = attempt.url();
            if attempt.previous().len() < 10
                && super::markdown_view::external_link(target.as_str()).is_some()
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(http_error)?;
    let mut response = client.get(url).send().await.map_err(http_error)?;
    if !response.status().is_success()
        || response
            .content_length()
            .is_some_and(|size| size > MAX_BYTES as u64)
    {
        return Err(io::Error::other("web image is unavailable"));
    }
    let mut bytes = Vec::new();
    while let Some(part) = response.chunk().await.map_err(http_error)? {
        if part.len() > MAX_BYTES - bytes.len() {
            return Err(io::Error::other("web image exceeds the preview limit"));
        }
        bytes.extend_from_slice(&part);
    }
    Ok(bytes)
}

pub(super) fn check_dimensions((width, height): (u32, u32)) -> io::Result<()> {
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(io::Error::other(
            "image dimensions exceed the preview limit",
        ));
    }
    Ok(())
}

fn raster(bytes: &[u8], format: ImageFormat) -> io::Result<RenderImage> {
    let reader = || ImageReader::with_format(Cursor::new(bytes), format);
    check_dimensions(reader().into_dimensions().map_err(io::Error::other)?)?;
    if format == ImageFormat::Gif {
        return animated(
            GifDecoder::new(Cursor::new(bytes))
                .map_err(io::Error::other)?
                .into_frames(),
        );
    }
    if format == ImageFormat::WebP {
        let decoder = WebPDecoder::new(Cursor::new(bytes)).map_err(io::Error::other)?;
        if decoder.has_animation() {
            return animated(decoder.into_frames());
        }
    }
    let image = reader().decode().map_err(io::Error::other)?.into_rgba8();
    Ok(RenderImage::new(vec![Frame::new(preview_pixels(image))]))
}

fn animated(iter: image::Frames<'_>) -> io::Result<RenderImage> {
    animated_pixels(iter, preview_pixels)
}

pub(super) fn tinted_apng(bytes: &[u8], color: u32) -> io::Result<RenderImage> {
    let decoder = PngDecoder::new(Cursor::new(bytes)).map_err(io::Error::other)?;
    check_dimensions(decoder.dimensions())?;
    let [r, g, b, opacity] = color.to_be_bytes();
    animated_pixels(
        decoder.apng().map_err(io::Error::other)?.into_frames(),
        |mut pixels| {
            for pixel in pixels.as_chunks_mut::<4>().0 {
                let alpha = ((u16::from(pixel[3]) * u16::from(opacity) + 127) / 255) as u8;
                pixel.copy_from_slice(&[b, g, r, alpha]);
            }
            pixels
        },
    )
}

fn animated_pixels(
    iter: image::Frames<'_>,
    prepare: impl Fn(RgbaImage) -> RgbaImage,
) -> io::Result<RenderImage> {
    let mut frames = Vec::new();
    let mut pixels = 0;
    for frame in iter.take(120) {
        let frame = frame.map_err(io::Error::other)?;
        let delay = frame.delay();
        let data = prepare(frame.into_buffer());
        pixels += u64::from(data.width()) * u64::from(data.height());
        if pixels > MAX_PIXELS {
            break;
        }
        frames.push(Frame::from_parts(data, 0, 0, delay));
    }
    if frames.is_empty() {
        return Err(io::Error::other("image has no displayable frames"));
    }
    Ok(RenderImage::new(frames))
}

fn preview_pixels(mut rgba: RgbaImage) -> RgbaImage {
    let longest = rgba.width().max(rgba.height());
    if longest > MAX_PREVIEW_EDGE {
        let scale = MAX_PREVIEW_EDGE as f32 / longest as f32;
        let edge = |value| (value as f32 * scale).round().max(1.) as u32;
        rgba = imageops::resize(
            &rgba,
            edge(rgba.width()),
            edge(rgba.height()),
            FilterType::Triangle,
        );
    }
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    rgba
}

fn vector(bytes: &[u8]) -> io::Result<RenderImage> {
    let rgba = svg_pixels(bytes, Some(MAX_PREVIEW_EDGE))?;
    Ok(RenderImage::new(vec![Frame::new(preview_pixels(rgba))]))
}

pub(super) fn svg_pixels(bytes: &[u8], max_edge: Option<u32>) -> io::Result<RgbaImage> {
    static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
        let mut fonts = usvg::fontdb::Database::new();
        fonts.load_system_fonts();
        Arc::new(fonts)
    });
    let options = usvg::Options {
        fontdb: Arc::clone(&FONTS),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let text = std::str::from_utf8(bytes).map_err(io::Error::other)?;
    let tree = usvg::Tree::from_str(text, &options).map_err(io::Error::other)?;
    let size = tree.size();
    let scale = max_edge.map_or(1., |limit| {
        (limit as f32 / size.width().max(size.height())).min(1.)
    });
    let edge = |number: f32| (number * scale).ceil().max(1.) as u32;
    let dimensions = (edge(size.width()), edge(size.height()));
    check_dimensions(dimensions)?;
    let mut pixmap = Pixmap::new(dimensions.0, dimensions.1)
        .ok_or_else(|| io::Error::other("invalid SVG size"))?;
    resvg::render(
        &tree,
        Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let (width, height) = (pixmap.width(), pixmap.height());
    let rgba = pixmap
        .pixels()
        .iter()
        .flat_map(|color| {
            let color = color.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect();
    RgbaImage::from_raw(width, height, rgba).ok_or_else(|| io::Error::other("invalid SVG image"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
    use std::{fs, io::Write, net::TcpListener, thread};

    fn png_fixture() -> Vec<u8> {
        let mut bytes = Vec::new();
        PngEncoder::new(&mut bytes)
            .write_image(&[0xff, 0, 0, 0xff], 1, 1, ExtendedColorType::Rgba8)
            .unwrap();
        bytes
    }

    #[test]
    fn markdown_images_use_the_workspace_root_and_checked_file_handles() -> io::Result<()> {
        let fixture = tempfile::tempdir()?;
        let workspace = fixture.path().join("workspace");
        fs::create_dir_all(workspace.join("notes"))?;
        let file = workspace.join("notes/中文 #1.png");
        fs::write(&file, png_fixture())?;
        let outside = fixture.path().join("outside.png");
        fs::write(&outside, png_fixture())?;
        let image =
            MarkdownImage::new("notes/%E4%B8%AD%E6%96%87%20%231.png", &workspace, 7).unwrap();
        let result = read_image(image.source)?;
        assert_eq!(result.as_bytes(0), Some([0, 0, 0xff, 0xff].as_slice()));
        assert_eq!(read_workspace_image(&workspace, &file)?, png_fixture());
        for path in [&outside, Path::new("../outside.png")] {
            assert!(read_workspace_image(&workspace, path).is_err(), "{path:?}");
        }
        for destination in [
            "file:///C:/outside.png",
            "data:image/png;base64,AA",
            "//server/share/a.png",
            "notes/%ZZ.png",
            "http://user@example.org/image.png",
        ] {
            assert!(
                MarkdownImage::new(destination, &workspace, 7).is_none(),
                "{destination}"
            );
        }
        Ok(())
    }

    #[test]
    fn previews_svg_without_resolving_external_images() -> io::Result<()> {
        let fixture = tempfile::tempdir()?;
        let path = fixture.path().join("outside.svg");
        fs::write(&path, br#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"><rect width="1" height="1" fill="red"/></svg>"#)?;
        let url = Url::from_file_path(&path).unwrap();
        let source = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="2" height="1"><rect width="1" height="1" fill="blue"/><image x="1" width="1" height="1" xlink:href="{url}"/></svg>"#
        );
        let result = vector(source.as_bytes())?;
        assert_eq!(
            result.as_bytes(0),
            Some([255, 0, 0, 255, 0, 0, 0, 0].as_slice())
        );
        Ok(())
    }

    #[test]
    #[ignore = "makes an isolated loopback HTTP image request"]
    fn native_web_markdown_images_omit_referrer_and_cookies() -> io::Result<()> {
        let server = TcpListener::bind("127.0.0.1:0")?;
        let url = Url::parse(&format!("http://{}/fixture.png", server.local_addr()?)).unwrap();
        let received = thread::spawn(move || -> io::Result<()> {
            let (mut stream, _) = server.accept()?;
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") && request.len() < 4096 {
                let mut byte = [0];
                stream.read_exact(&mut byte)?;
                request.push(byte[0]);
            }
            let request = String::from_utf8_lossy(&request).to_ascii_lowercase();
            assert!(request.starts_with("get /fixture.png http/1.1\r\n"));
            assert!(!request.contains("\r\nreferer:") && !request.contains("\r\ncookie:"));
            let png = png_fixture();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                png.len()
            )?;
            stream.write_all(&png)
        });
        let image = read_image(Source::Web(url))?;
        assert_eq!(image.as_bytes(0), Some([0, 0, 0xff, 0xff].as_slice()));
        received.join().unwrap()
    }
}
