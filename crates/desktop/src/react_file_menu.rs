use std::{
    io::{self, Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use dshr_agent_core::Cancellation;
use gpui::{Bounds, Image, Pixels, Point, RenderImage, size};
use image::{DynamicImage, ImageFormat, ImageReader};
#[cfg(test)]
use reqwest::header;
use serde::Deserialize;
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use sha2::{Digest, Sha256};
#[cfg(test)]
use url::Url;

#[cfg(test)]
use super::session_export::authenticated_host;
use super::{composer_attachments::thumbnail_path, markdown_images, react_host::PopupAnchor};
use crate::file_preview::FilePreview;
#[path = "workspace_read.rs"]
pub(super) mod workspace_read;

pub(super) const SEAT: &str = "transcript-file-menu";

#[derive(Default)]
pub(super) struct FileMenu {
    pub(super) anchor: PopupAnchor,
    pub(super) target: Option<Target>,
    sequence: u64,
}

pub(super) struct Target {
    pub(super) id: u64,
    pub(super) source: MenuSource,
    pub(super) absolute: Option<PathBuf>,
    pub(super) version: Option<String>,
    pub(super) bytes: Option<Vec<u8>>,
    pub(super) clipboard_image: Option<Image>,
    pub(super) cancel: Cancellation,
}

#[derive(Clone)]
pub(super) enum MenuSource {
    Workspace(FilePreview),
    Attachment(StoredImage),
}

#[derive(Clone)]
pub(super) struct StoredImage {
    pub(super) name: String,
    object: PathBuf,
}

impl StoredImage {
    pub(super) fn new(home: &Path, id: &str, name: &str) -> Option<Self> {
        let name = name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .trim_end_matches([' ', '.']);
        let name = if name.is_empty()
            || name.contains(['<', '>', ':', '"', '|', '?', '*'])
            || name.chars().any(char::is_control)
        {
            "image"
        } else {
            name
        };
        Some(Self {
            name: name.to_owned(),
            object: thumbnail_path(home, id)?,
        })
    }

    pub(super) fn read(&self) -> io::Result<Vec<u8>> {
        const MAX_BYTES: u64 = 64 * 1024 * 1024;
        let mut bytes = Vec::new();
        std::fs::File::open(&self.object)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES
            || self.object.file_name().and_then(|name| name.to_str())
                != Some(&format!("{:x}", Sha256::digest(&bytes)))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "图片附件内容无效",
            ));
        }
        Ok(bytes)
    }
}

impl FileMenu {
    pub(super) fn locate(&self, position: Point<Pixels>) {
        self.anchor.set(Some(Bounds {
            origin: position,
            size: size(gpui::px(1.), gpui::px(1.)),
        }));
    }

    pub(super) fn open(&mut self, source: MenuSource) -> u64 {
        self.close();
        let id = self.next_request();
        self.target = Some(Target {
            id,
            source,
            absolute: None,
            version: None,
            bytes: None,
            clipboard_image: None,
            cancel: Cancellation::default(),
        });
        id
    }

    pub(super) fn next_request(&mut self) -> u64 {
        self.sequence += 1;
        self.sequence
    }

    pub(super) fn close(&mut self) {
        if let Some(target) = self.target.take() {
            target.cancel.cancel();
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase")]
pub(super) enum FileRequest {
    Stat,
    CanOpen,
    Applications {
        path: PathBuf,
    },
    Reveal {
        path: PathBuf,
    },
    Open {
        path: PathBuf,
        application: Option<String>,
    },
    Read,
    ReadPreviewImage,
    ReadPage {
        offset: u64,
    },
    ReadClipboardImage,
    Save {
        download: bool,
    },
    CopyPath,
    CopyImage,
    Sidebar,
    Float {
        address: String,
        line: Option<u64>,
    },
}

pub(super) enum FileReply {
    Result(Value),
    Bytes(Vec<u8>),
    ClipboardImage(Vec<u8>),
    PreviewImage {
        result: Value,
        image: Option<(RenderImage, Arc<[u8]>)>,
    },
}

impl FileRequest {
    pub(super) fn claimed_path(&self) -> Option<&Path> {
        match self {
            Self::Applications { path } | Self::Reveal { path } | Self::Open { path, .. } => {
                Some(path)
            }
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) async fn execute(
        self,
        host: &Url,
        session: &str,
        file: &FilePreview,
        absolute: Option<&Path>,
    ) -> io::Result<FileReply> {
        let read = matches!(
            self,
            Self::Read | Self::ReadClipboardImage | Self::ReadPreviewImage
        );
        let page = matches!(self, Self::ReadPage { .. });
        let checked_stat = matches!(self, Self::Stat) && absolute.is_some();
        if (read || page) && absolute.is_none() {
            return Err(io::Error::other("文件尚未验证"));
        }
        let (client, cookie) = authenticated_host(host).await?;
        let origin = host.origin().ascii_serialization();
        let (method, args) = match &self {
            Self::Stat => (
                "workspaceFiles/stat",
                json!({"workspaceFileScopeId":session, "path":file.path}),
            ),
            Self::CanOpen => ("session/canOpenWorkspacePath", json!({})),
            Self::Applications { path } => (
                "session/workspacePathApplications",
                json!({"request":{"path":path}}),
            ),
            Self::Reveal { path } => (
                "session/openWorkspacePath",
                json!({"request":{"path":path,"action":"reveal"}}),
            ),
            Self::Open { path, application } => {
                let mut request = json!({"path":path});
                if let Some(app) = application {
                    request["application"] = json!(app);
                }
                ("session/openWorkspacePath", json!({"request":request}))
            }
            Self::Read | Self::ReadClipboardImage | Self::ReadPreviewImage => (
                "workspaceFiles/readBytes",
                json!({"workspaceFileScopeId":session, "path":file.path, "options":{}}),
            ),
            Self::ReadPage { offset } => (
                "workspaceFiles/read",
                json!({"workspaceFileScopeId":session, "path":file.path, "range":{"offset":offset}}),
            ),
            _ => return Err(io::Error::other("未知文件操作")),
        };
        let url = host
            .join(&format!("/api/{method}"))
            .map_err(io::Error::other)?;
        let body = json!({"type":"client-request","method":method,"rpcId":"native-file-menu","payload":{"args":args}});
        let response = client
            .post(url)
            .header(header::ORIGIN, origin)
            .header(header::COOKIE, cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.to_string())
            .send()
            .await
            .map_err(io::Error::other)?
            .error_for_status()
            .map_err(io::Error::other)?;
        let boundary = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(multipart_boundary)
            .map(str::to_owned);
        let bytes = response.bytes().await.map_err(io::Error::other)?;
        if read && let (Some(boundary), Some(path)) = (boundary, absolute) {
            let (result, bytes) = read_attachment(&bytes, &boundary, path)?;
            return file_bytes(&self, result, bytes.to_vec());
        }
        let mut payload: Value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
        if (page || checked_stat)
            && payload["result"]["ok"] == true
            && payload["result"]["value"]["absolutePath"]
                .as_str()
                .map(Path::new)
                != absolute
        {
            return Err(io::Error::other("文件位置已变更"));
        }
        Ok(FileReply::Result(payload["result"].take()))
    }
}

fn file_bytes(action: &FileRequest, mut result: Value, bytes: Vec<u8>) -> io::Result<FileReply> {
    if matches!(action, FileRequest::ReadClipboardImage) {
        return clipboard_png(bytes).map(FileReply::ClipboardImage);
    }
    if matches!(action, FileRequest::ReadPreviewImage) {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let image = markdown_images::decode_image(&bytes).ok();
        result["value"]["data"] = STANDARD.encode(&bytes).into();
        if let Some(image) = &image {
            let decoded = image.size(0);
            let (width, height) = ImageReader::new(Cursor::new(&bytes))
                .with_guessed_format()
                .ok()
                .and_then(|reader| reader.into_dimensions().ok())
                .unwrap_or((decoded.width.0 as u32, decoded.height.0 as u32));
            result["value"]["width"] = width.into();
            result["value"]["height"] = height.into();
        }
        return Ok(FileReply::PreviewImage {
            result,
            image: image.map(|image| (image, Arc::from(bytes))),
        });
    }
    Ok(FileReply::Bytes(bytes))
}

pub(super) fn clipboard_png(bytes: Vec<u8>) -> io::Result<Vec<u8>> {
    let image = match image::guess_format(&bytes) {
        Ok(format) => {
            let reader = || ImageReader::with_format(Cursor::new(&bytes), format);
            markdown_images::check_dimensions(
                reader().into_dimensions().map_err(io::Error::other)?,
            )?;
            reader().decode().map_err(io::Error::other)?.into_rgba8()
        }
        Err(_) => markdown_images::svg_pixels(&bytes, None)?,
    };
    let mut png = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(image)
        .write_to(&mut png, ImageFormat::Png)
        .map_err(io::Error::other)?;
    Ok(png.into_inner())
}

#[cfg(test)]
fn multipart_boundary(content_type: &str) -> Option<&str> {
    let mut fields = content_type.split(';').map(str::trim);
    if !fields.next()?.eq_ignore_ascii_case("multipart/form-data") {
        return None;
    }
    let boundary = fields.find_map(|part| part.strip_prefix("boundary="))?;
    let boundary = boundary.trim_matches('"');
    (!boundary.is_empty()
        && boundary.len() <= 70
        && boundary.bytes().all(|byte| byte.is_ascii_graphic()))
    .then_some(boundary)
}

#[cfg(test)]
fn read_attachment<'a>(
    body: &'a [u8],
    boundary: &str,
    path: &Path,
) -> io::Result<(Value, &'a [u8])> {
    fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack
            .windows(needle.len())
            .position(|part| part == needle)
    }

    const INVALID: &str = "原版读取接口未返回有效的文件附件";
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, INVALID);
    let first = format!("--{boundary}\r\n");
    let delimiter = format!("\r\n--{boundary}");
    let mut rest = body.strip_prefix(first.as_bytes()).ok_or_else(invalid)?;
    let mut parts = Vec::new();
    loop {
        let header_end = find(rest, b"\r\n\r\n").ok_or_else(invalid)?;
        let headers = std::str::from_utf8(&rest[..header_end]).map_err(io::Error::other)?;
        let name = headers
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(key, _)| key.eq_ignore_ascii_case("content-disposition"))
            .and_then(|(_, value)| {
                value.split(';').map(str::trim).find_map(|field| {
                    field
                        .strip_prefix("name=\"")
                        .and_then(|name| name.strip_suffix('"'))
                })
            })
            .ok_or_else(invalid)?;
        rest = &rest[header_end + 4..];
        let end = find(rest, delimiter.as_bytes()).ok_or_else(invalid)?;
        parts.push((name, &rest[..end]));
        rest = &rest[end + delimiter.len()..];
        if rest.starts_with(b"--") {
            break;
        }
        rest = rest.strip_prefix(b"\r\n").ok_or_else(invalid)?;
    }
    let part = |name: &str| {
        parts
            .iter()
            .find(|(id, _)| *id == name)
            .map(|(_, data)| *data)
    };
    let mut metadata: Value =
        serde_json::from_slice(part("metadata").ok_or_else(invalid)?).map_err(io::Error::other)?;
    let result = &metadata["result"];
    let [attachment] = metadata["attachments"]
        .as_array()
        .ok_or_else(invalid)?
        .as_slice()
    else {
        return Err(invalid());
    };
    if result["ok"] != true
        || result["value"]["eof"] != true
        || result["value"]["offset"] != 0
        || result["value"]["absolutePath"].as_str().map(Path::new) != Some(path)
        || attachment["path"] != json!(["data"])
        || attachment["codec"] != "bytes"
    {
        return Err(invalid());
    }
    let data = part(attachment["part"].as_str().ok_or_else(invalid)?).ok_or_else(invalid)?;
    if result["value"]["bytes"]
        .as_u64()
        .is_some_and(|length| length != data.len() as u64)
    {
        return Err(invalid());
    }
    Ok((metadata["result"].take(), data))
}

pub(super) fn save(path: PathBuf, bytes: &[u8], download: bool) -> io::Result<PathBuf> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("保存位置无效"))?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(bytes)?;
    staged.as_file().sync_all()?;
    if !download {
        staged.persist(&path).map_err(|error| error.error)?;
        return Ok(path);
    }
    let stem = path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map_or_else(String::new, |ext| format!(".{ext}"));
    for index in 0.. {
        let candidate = if index == 0 {
            path.clone()
        } else {
            parent.join(format!("{stem} ({index}){ext}"))
        };
        match staged.persist_noclobber(&candidate) {
            Ok(_) => return Ok(candidate),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => staged = error.file,
            Err(error) => return Err(error.error),
        }
    }
    unreachable!()
}

#[cfg(test)]
#[test]
fn attachment_copy_preserves_dimensions_and_save_keeps_original_bytes() -> io::Result<()> {
    let mut jpeg = Cursor::new(Vec::new());
    DynamicImage::new_rgb8(3, 2)
        .write_to(&mut jpeg, ImageFormat::Jpeg)
        .map_err(io::Error::other)?;
    let original = jpeg.into_inner();
    let digest = format!("sha256:{:x}", Sha256::digest(&original));
    let root = tempfile::tempdir()?;
    let image = StoredImage::new(root.path(), &digest, "photos/照片.jpg").unwrap();
    assert_eq!(image.name, "照片.jpg");
    std::fs::create_dir_all(image.object.parent().unwrap())?;
    std::fs::write(&image.object, &original)?;

    let png = clipboard_png(image.read()?)?;
    let pixels =
        image::load_from_memory_with_format(&png, ImageFormat::Png).map_err(io::Error::other)?;
    assert_eq!((pixels.width(), pixels.height()), (3, 2));
    let installed = save(root.path().join(&image.name), &image.read()?, false)?;
    assert_eq!(std::fs::read(installed)?, original);

    let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="3" height="2"><rect width="3" height="2" fill="red"/></svg>"#;
    let png = clipboard_png(svg.to_vec())?;
    let rgba = image::load_from_memory_with_format(&png, ImageFormat::Png)
        .map_err(io::Error::other)?
        .into_rgba8();
    assert_eq!(rgba.get_pixel(0, 0).0, [255, 0, 0, 255]);
    std::fs::write(&image.object, b"corrupt image")?;
    assert_eq!(image.read().unwrap_err().kind(), io::ErrorKind::InvalidData);
    Ok(())
}

#[cfg(test)]
pub(crate) fn assert_file_menu_transfer(
    host: &Url,
    session: &str,
    source: &str,
    expected: &[u8],
    destination: &Path,
) -> io::Result<()> {
    let file = FilePreview::new(source.into(), None).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let FileReply::Result(stat) =
        runtime.block_on(FileRequest::Stat.execute(host, session, &file, None))?
    else {
        panic!("stat returned file bytes");
    };
    assert_eq!(stat["ok"], true, "{stat:?}");
    let absolute = Path::new(stat["value"]["absolutePath"].as_str().unwrap());
    assert_eq!(absolute.file_name(), Path::new(source).file_name());
    let FileReply::Result(page) = runtime.block_on(FileRequest::ReadPage { offset: 2 }.execute(
        host,
        session,
        &file,
        Some(absolute),
    ))?
    else {
        panic!("the original text reader did not return a page");
    };
    assert_eq!(page["ok"], true, "{page:?}");
    assert_eq!(page["value"]["offset"], 2, "{page:?}");
    assert!(
        page["value"]["text"]
            .as_str()
            .unwrap()
            .starts_with("second report line"),
        "{page:?}"
    );
    let FileReply::Bytes(bytes) =
        runtime.block_on(FileRequest::Read.execute(host, session, &file, Some(absolute)))?
    else {
        panic!("read did not return file bytes");
    };
    assert_eq!(bytes, expected);
    let root = destination.join("workspace");
    let cancel = Cancellation::default();
    for (action, checked, expected) in [
        (FileRequest::Stat, None, &stat),
        (FileRequest::ReadPage { offset: 2 }, Some(absolute), &page),
    ] {
        let FileReply::Result(actual) =
            workspace_read::read(action, &root, source, checked, &cancel)?
        else {
            panic!("missing file result");
        };
        assert_eq!(&actual, expected);
    }
    let FileReply::Bytes(local) =
        workspace_read::read(FileRequest::Read, &root, source, Some(absolute), &cancel)?
    else {
        panic!("missing file bytes");
    };
    assert_eq!(local, bytes);
    assert!(workspace_read::read(FileRequest::Read, &root, source, Some(&root), &cancel).is_err());
    assert!(
        workspace_read::read(FileRequest::Stat, &root, "../private.txt", None, &cancel).is_err()
    );
    // Individual previews use the same path semantics as the original Host.
    // The workspace reader above stays confined, including after this call.
    let external = destination.join("external report.txt");
    std::fs::write(&external, expected)?;
    for source in ["../external report.txt", external.to_str().unwrap()] {
        let file = FilePreview::new(source.into(), None).unwrap();
        let FileReply::Result(stat) =
            runtime.block_on(FileRequest::Stat.execute(host, session, &file, None))?
        else {
            panic!("missing external stat")
        };
        assert_eq!(stat["ok"], true, "{stat}");
        let checked = Path::new(stat["value"]["absolutePath"].as_str().unwrap());
        let FileReply::Result(page) = runtime.block_on(
            FileRequest::ReadPage { offset: 2 }.execute(host, session, &file, Some(checked)),
        )?
        else {
            panic!("missing external page")
        };
        let run = |action, path| {
            workspace_read::execute(action, destination, &root, source, path, &cancel)
        };
        let FileReply::Result(local) = run(FileRequest::Stat, None)? else {
            panic!()
        };
        assert_eq!(local, stat);
        let FileReply::Result(local) = run(FileRequest::ReadPage { offset: 2 }, Some(checked))?
        else {
            panic!()
        };
        assert_eq!(local, page);
        let FileReply::Bytes(local) = run(FileRequest::Read, Some(checked))? else {
            panic!()
        };
        assert_eq!(local, expected);
        assert!(run(FileRequest::Read, Some(absolute)).is_err());
        assert!(run(FileRequest::Read, None).is_err());
        assert!(workspace_read::read(FileRequest::Stat, &root, source, None, &cancel).is_err());
    }
    let requested = destination.join("copy with spaces.txt");
    assert_eq!(save(requested.clone(), &bytes, false)?, requested);
    assert_eq!(std::fs::read(&requested)?, bytes);
    let suffixed = save(requested.clone(), b"second copy", true)?;
    assert_eq!(suffixed, destination.join("copy with spaces (1).txt"));
    assert_eq!(std::fs::read(requested)?, bytes);
    assert_eq!(std::fs::read(suffixed)?, b"second copy");
    Ok(())
}
