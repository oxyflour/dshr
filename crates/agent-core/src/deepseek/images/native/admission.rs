use std::borrow::Cow;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Cursor, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_DISK, GetFileType};
use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};

use crate::win_file::relative::{Parent, readonly};
use crate::{Cancellation, invalid};

use super::super::ImageConfig;
use super::{metadata, standard_home};

// Admission handles the identity branch of the locked attachment-local policy.
const MAX_IMAGES: usize = 20;
const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_PIXELS: u64 = 2048 * 2048;
const MAX_DIMENSION: u64 = 8192;
const PAGE: usize = 64 * 1024;

struct Source<'a> {
    media_type: &'static str,
    width: u64,
    height: u64,
    name: String,
    data: Cow<'a, [u8]>,
}

pub(in super::super) fn attach(
    config: &ImageConfig,
    paths: &[PathBuf],
    cancel: &Cancellation,
) -> io::Result<Option<Vec<Value>>> {
    let Some(home) = standard_home(config) else {
        return Ok(None);
    };
    if paths.len() > MAX_IMAGES {
        return Err(invalid("too many images in one prompt"));
    }
    let mut batch = Vec::with_capacity(paths.len());
    for path in paths {
        cancel.check()?;
        let Some(source) = read_source(path, cancel)? else {
            return Ok(None);
        };
        batch.push(source);
    }
    for source in &batch {
        cancel.check()?;
        if !source.decode(cancel)? {
            return Ok(None);
        }
    }

    let home = attachment_home(&home, cancel)?;
    batch
        .into_iter()
        .map(|image| publish(&home, image, cancel))
        .collect::<io::Result<_>>()
        .map(Some)
}

pub(in super::super) fn try_attach_image(
    config: &ImageConfig,
    data: &[u8],
    name: &str,
    media_type: &str,
    cancel: &Cancellation,
) -> io::Result<Option<Value>> {
    let Some(home) = standard_home(config) else {
        return Ok(None);
    };
    let Some(source) = identify(Cow::Borrowed(data), name) else {
        return Ok(None);
    };
    if source.media_type != media_type || !source.decode(cancel)? {
        return Ok(None);
    }
    let home = attachment_home(&home, cancel)?;
    publish(&home, source, cancel).map(Some)
}

fn attachment_home(home: &Path, cancel: &Cancellation) -> io::Result<PathBuf> {
    cancel.check()?;
    fs::create_dir_all(home).map_err(|error| storage_error("create attachment home", error))?;
    home.canonicalize()
        .map_err(|error| storage_error("resolve attachment home", error))
}

fn read_source(path: &Path, cancel: &Cancellation) -> io::Result<Option<Source<'static>>> {
    let mut file = File::open(path)?;
    // SAFETY: the file handle is open throughout the type query.
    let disk = unsafe { GetFileType(file.as_raw_handle()) } == FILE_TYPE_DISK;
    let attributes = file.metadata()?;
    if !disk || !attributes.is_file() || attributes.len() == 0 {
        return Err(invalid("image source must be a nonempty regular file"));
    }
    let length = attributes.len();
    if length > MAX_BYTES {
        return Ok(None);
    }
    let mut data = vec![0; length as usize];
    for chunk in data.chunks_mut(PAGE) {
        cancel.check()?;
        file.read_exact(chunk)?;
    }
    if file.read(&mut [0])? != 0 {
        return Err(invalid("image source size changed while reading"));
    }
    let Some(name) = path.file_name().and_then(OsStr::to_str) else {
        return Ok(None);
    };
    Ok(identify(Cow::Owned(data), name))
}

fn identify<'a>(data: Cow<'a, [u8]>, name: &str) -> Option<Source<'a>> {
    if data.len() as u64 > MAX_BYTES {
        return None;
    }
    let (media_type, width, height) = metadata::probe_for_admission(&data)?;
    if width * height > MAX_PIXELS || width.max(height) > MAX_DIMENSION {
        return None;
    }
    let name: String = name
        .chars()
        .filter(|c| !matches!(c, '\0'..='\x1f' | '\x7f'))
        .collect();
    let name = name.trim_matches(|c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}'));
    if name.encode_utf16().count() > 255 {
        return None;
    }
    Some(Source {
        media_type,
        width,
        height,
        name: name.to_owned(),
        data,
    })
}

impl Source<'_> {
    fn decode(&self, cancel: &Cancellation) -> io::Result<bool> {
        match self.media_type {
            "image/png" => decode_png(&self.data, cancel),
            "image/jpeg" => Ok(decode_jpeg(&self.data, self.width, self.height)),
            "image/webp" => Ok(decode_webp(&self.data, self.width, self.height)),
            _ => Ok(false),
        }
    }
}

fn decode_png(data: &[u8], cancel: &Cancellation) -> io::Result<bool> {
    let Ok(mut reader) = png::Decoder::new(Cursor::new(data)).read_info() else {
        return Ok(false);
    };
    loop {
        cancel.check()?;
        match reader.next_row() {
            Ok(Some(_)) => (),
            Ok(None) => return Ok(reader.finish().is_ok()),
            Err(_) => return Ok(false),
        }
    }
}

fn decode_jpeg(data: &[u8], width: u64, height: u64) -> bool {
    let options = DecoderOptions::default()
        .set_strict_mode(true)
        .set_max_width(width as usize)
        .set_max_height(height as usize);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(data), options);
    decoder.decode_headers().is_ok()
        && decoder
            .info()
            .is_some_and(|info| (u64::from(info.width), u64::from(info.height)) == (width, height))
        && matches!(
            decoder.input_colorspace(),
            Some(ColorSpace::RGB | ColorSpace::YCbCr)
        )
        && decoder.decode().is_ok()
}

fn decode_webp(data: &[u8], width: u64, height: u64) -> bool {
    let Ok(mut decoder) = image_webp::WebPDecoder::new(Cursor::new(data)) else {
        return false;
    };
    if decoder.is_animated() || decoder.dimensions() != (width as u32, height as u32) {
        return false;
    }
    decoder.set_memory_limit(64 * 1024 * 1024);
    let Some(size) = decoder.output_buffer_size() else {
        return false;
    };
    decoder.read_image(&mut vec![0; size]).is_ok()
}

fn publish(home: &Path, image: Source<'_>, cancel: &Cancellation) -> io::Result<Value> {
    cancel.check()?;
    let digest = format!("{:x}", Sha256::digest(&image.data));
    let parent_path = Path::new("attachments")
        .join("v1")
        .join("objects")
        .join(&digest[..2]);
    let parent = Parent::open(home, &parent_path, true)
        .map_err(|error| storage_error("open attachment directory", error))?;
    let name = OsStr::new(&digest);
    if !verify_existing(&parent, name, &image.data, cancel)? {
        let mut stage = parent
            .stage_attachment()
            .map_err(|error| storage_error("stage attachment", error))?;
        for chunk in image.data.chunks(PAGE) {
            cancel.check()?;
            stage
                .file
                .write_all(chunk)
                .map_err(|error| storage_error("write attachment", error))?;
        }
        stage
            .file
            .sync_all()
            .map_err(|error| storage_error("sync attachment", error))?;
        cancel.check()?;
        match stage.publish_attachment(name) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if !verify_existing(&parent, name, &image.data, cancel)? {
                    return Err(error);
                }
            }
            Err(error) => return Err(storage_error("publish attachment", error)),
        }
    }
    let mut reference = json!({"attachmentId": format!("sha256:{digest}"), "mediaType": image.media_type,
        "width": image.width, "height": image.height, "bytes": image.data.len()});
    if !image.name.is_empty() {
        reference["name"] = json!(image.name);
    }
    Ok(reference)
}

fn verify_existing(
    parent: &Parent,
    name: &OsStr,
    expected: &[u8],
    cancel: &Cancellation,
) -> io::Result<bool> {
    let deadline = Instant::now() + Duration::from_millis(125);
    let mut file = loop {
        cancel.check()?;
        match parent.existing_attachment(name) {
            Ok(Some(file)) => break file,
            Ok(None) => return Ok(false),
            Err(error)
                if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32)
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(2));
            }
            Err(error) => return Err(storage_error("open existing attachment", error)),
        }
    };
    let corrupt =
        || invalid("Stored attachment failed integrity verification (ATTACHMENT_CORRUPT).");
    let info = file.metadata()?;
    if !info.is_file() || info.len() != expected.len() as u64 {
        return Err(corrupt());
    }
    let mut buffer = [0; PAGE];
    for chunk in expected.chunks(PAGE) {
        cancel.check()?;
        file.read_exact(&mut buffer[..chunk.len()])?;
        if buffer[..chunk.len()] != *chunk {
            return Err(corrupt());
        }
    }
    readonly(&file)?;
    Ok(true)
}

fn storage_error(operation: &str, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{operation}: {error}"))
}
