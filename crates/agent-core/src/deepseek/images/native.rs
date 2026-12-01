//! Direct projection for byte-identical DSH request images.
//! Model wording and vision pricing follow the locked Apache 2.0 packages.

mod admission;
mod metadata;

pub(super) use admission::{attach, try_attach_image};

use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

use crate::{Cancellation, invalid, win_file::final_path};

use super::{EncodedImage, ImageBackend, ImageConfig, ImageProjection};

const REQUEST_BYTES: u64 = 2 * 1024 * 1024;
const MAX_SIDE: u64 = 4096;
const MAX_TOKENS: u64 = 1024;
const PATCH: u64 = 14;
const CELL: u64 = PATCH * 3;

pub(super) struct Store {
    home: PathBuf,
}

impl Store {
    pub(super) fn new(config: &ImageConfig) -> Option<Self> {
        if config.backend == ImageBackend::Dsh
            || config.provider.as_object()?.keys().any(|key| {
                !matches!(
                    key.as_str(),
                    "maxInlineRequestImageBytes"
                        | "maxRequestFilesBytes"
                        | "maxImagesPerRequest"
                        | "imageOffloadByteQuantum"
                        | "inlineImageOffloadByteQuantum"
                        | "imageOffloadCountQuantum"
                )
            })
        {
            return None;
        }
        Some(Self {
            home: standard_home(config)?,
        })
    }

    pub(super) fn project(
        &self,
        model: &str,
        block: &Value,
        cancel: &Cancellation,
    ) -> io::Result<Option<ImageProjection>> {
        cancel.check()?;
        let Some(description) = describe(model, block)? else {
            return Ok(None);
        };
        let image = if let Some(image) = description.inline {
            let variant = variant_digest(&image);
            // Original DSH consults the v6 cache even for an identity target.
            // A cache entry may change the request representation.
            match fs::symlink_metadata(self.cache_path(&variant)) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                _ => return Ok(None),
            }
            let data = self.read(&image, cancel)?;
            let Some((media_type, width, height)) = metadata::probe(&data) else {
                return Ok(None);
            };
            if (media_type, width, height) != (image.media_type, image.width, image.height) {
                return Err(invalid(
                    "Stored attachment metadata does not match its reference (ATTACHMENT_CORRUPT).",
                ));
            }
            let data = base64(&data);
            Some(EncodedImage {
                variant_id: format!("sha256:{variant}"),
                media_type: media_type.into(),
                bytes: image.bytes,
                data,
            })
        } else {
            None
        };
        cancel.check()?;
        Ok(Some(ImageProjection {
            text: description.text,
            image,
        }))
    }

    pub(super) fn price(&self, model: &str, block: &Value) -> io::Result<Option<u64>> {
        let Some(description) = describe(model, block)? else {
            return Ok(None);
        };
        let visual = match description.inline {
            Some(image) => {
                let Some(tokens) = vision_tokens(image.width, image.height) else {
                    return Ok(None);
                };
                tokens
            }
            None => 0,
        };
        Ok(Some(
            visual + 4 + (description.text.encode_utf16().count() as u64).div_ceil(4),
        ))
    }

    fn cache_path(&self, digest: &str) -> PathBuf {
        self.home
            .join("cache")
            .join("attachments")
            .join("request-images")
            .join(&digest[..2])
            .join(digest)
    }

    fn read(&self, image: &Inline<'_>, cancel: &Cancellation) -> io::Result<Vec<u8>> {
        let missing = || invalid("Attachment object is missing (ATTACHMENT_NOT_FOUND).");
        let home = self.home.canonicalize().map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                missing()
            } else {
                error
            }
        })?;
        let path = home
            .join("attachments")
            .join("v1")
            .join("objects")
            .join(&image.digest[..2])
            .join(image.digest);
        let mut file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&path)
            .map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    missing()
                } else {
                    error
                }
            })?;
        if final_path(&file)? != path {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Stored attachment resolves outside its authorized object path.",
            ));
        }
        let meta = file.metadata()?;
        if !meta.is_file() || meta.len() != image.bytes {
            return Err(invalid(
                "Stored attachment size does not match its reference (ATTACHMENT_CORRUPT).",
            ));
        }
        let mut bytes = vec![0; image.bytes as usize];
        let mut digest = Sha256::new();
        for chunk in bytes.chunks_mut(64 * 1024) {
            cancel.check()?;
            file.read_exact(chunk)?;
            digest.update(chunk);
        }
        if format!("{:x}", digest.finalize()) != image.digest {
            return Err(invalid(
                "Stored attachment failed integrity verification (ATTACHMENT_CORRUPT).",
            ));
        }
        Ok(bytes)
    }
}

pub(super) fn standard_home(config: &ImageConfig) -> Option<PathBuf> {
    if config.store.as_object()?.keys().any(|key| key != "dshHome") {
        return None;
    }
    let home = match config.store.get("dshHome") {
        Some(value) => expand_home(value.as_str()?)?,
        None => match std::env::var("DSH_HOME") {
            Ok(value) if !value.trim().is_empty() => expand_home(&value)?,
            _ => std::env::home_dir()?.join(".dsh"),
        },
    };
    std::path::absolute(home).ok()
}

fn expand_home(path: &str) -> Option<PathBuf> {
    if path == "~" {
        std::env::home_dir()
    } else if let Some(relative) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        Some(std::env::home_dir()?.join(relative.trim_start_matches(['/', '\\'])))
    } else {
        Some(Path::new(path).to_path_buf())
    }
}

struct Inline<'a> {
    digest: &'a str,
    media_type: &'a str,
    bytes: u64,
    width: u64,
    height: u64,
}

fn variant_digest(image: &Inline<'_>) -> String {
    let descriptor = format!(
        concat!(
            r#"{{"transformVersion":"request-image-v6","attachmentId":"sha256:{}","targetWidth":{},"targetHeight":{},"encodedByteBudget":{},"encoding":"#,
            r#"{{"webpQualities":[85,75,60],"webpEffort":0,"jpegQualities":[85,75,60],"order":["alpha:webp","opaque:jpeg"],"colourspace":"srgb"}}}}"#
        ),
        image.digest, image.width, image.height, REQUEST_BYTES
    );
    format!("{:x}", Sha256::digest(descriptor))
}

struct Description<'a> {
    text: String,
    inline: Option<Inline<'a>>,
}

fn describe<'a>(model: &str, block: &'a Value) -> io::Result<Option<Description<'a>>> {
    if !matches!(model, "deepseek-flash" | "deepseek-v4-pro") {
        return Ok(None);
    }
    let reference = &block["attachment"];
    let id = reference["attachmentId"].as_str().unwrap_or_default();
    let digest = id
        .strip_prefix("sha256:")
        .filter(|digest| {
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .ok_or_else(|| invalid("invalid image attachment identifier"))?;
    if model == "deepseek-v4-pro" {
        return Ok(Some(Description {
            text: format!(
                "[image omitted because this model accepts text only; attachment sha256:{}]",
                &digest[..8]
            ),
            inline: None,
        }));
    }
    let identity = match reference.get("name") {
        Some(Value::String(name)) => format!("{} ({id})", serde_json::to_string(name)?),
        Some(_) => return Ok(None),
        None => id.to_owned(),
    };
    if block["offloaded"] == true {
        return Ok(Some(Description {
            text: format!(
                "[image omitted to fit request image limits; {identity}. No local normalized image path is available; ask the user to attach it again if needed.]"
            ),
            inline: None,
        }));
    }
    let (Some(media_type), Some(bytes), Some(width), Some(height)) = (
        reference["mediaType"].as_str(),
        reference["bytes"].as_u64(),
        reference["width"].as_u64(),
        reference["height"].as_u64(),
    ) else {
        return Ok(None);
    };
    if !matches!(media_type, "image/png" | "image/jpeg" | "image/webp")
        || !(1..=REQUEST_BYTES).contains(&bytes)
        || !(1..=MAX_SIDE).contains(&width)
        || !(1..=MAX_SIDE).contains(&height)
        || grid_tokens(width, height) > MAX_TOKENS
    {
        return Ok(None);
    }
    Ok(Some(Description {
        text: format!(
            "Image {identity}; request preview {width}x{height}px. It may be resized or re-encoded; source dimensions, format, and byte size may differ."
        ),
        inline: Some(Inline {
            digest,
            media_type,
            bytes,
            width,
            height,
        }),
    }))
}

fn grid_tokens(width: u64, height: u64) -> u64 {
    height.div_ceil(CELL) * (width.div_ceil(CELL) + 1) + 2
}

fn vision_tokens(mut width: u64, mut height: u64) -> Option<u64> {
    let mut prior = None;
    for _ in 0..10 {
        let pixels = width * height;
        if pixels != 0 && pixels < 544 * 544 {
            let scale = ((544.0 * 544.0) / pixels as f64).sqrt();
            width = (width as f64 * scale) as u64;
            height = (height as f64 * scale) as u64;
        }
        let padded = (
            width.div_ceil(PATCH) * PATCH,
            height.div_ceil(PATCH) * PATCH,
        );
        if grid_tokens(padded.0, padded.1) <= MAX_TOKENS {
            (width, height) = padded;
        } else {
            (width, height) = resize_for_grid(width, height);
        }
        let tokens = grid_tokens(width, height);
        if tokens > MAX_TOKENS {
            return None;
        }
        if prior == Some((width, height)) {
            return Some(tokens);
        }
        prior = Some((width, height));
    }
    None
}

fn resize_for_grid(width: u64, height: u64) -> (u64, u64) {
    let budget = MAX_TOKENS - 2;
    let aspect = height as f64 / width as f64;
    let ideal_width = (budget as f64 / aspect + 0.25).sqrt() - 0.5;
    let ideal_height = ideal_width * aspect;
    if ideal_width < 1.0 {
        (CELL, budget / 2 * CELL)
    } else if ideal_height < 1.0 {
        ((budget - 1) * CELL, CELL)
    } else {
        let scale = (ideal_width.trunc() * CELL as f64 / width as f64)
            .min(ideal_height.trunc() * CELL as f64 / height as f64);
        (
            (width as f64 * scale / PATCH as f64) as u64 * PATCH,
            (height as f64 * scale / PATCH as f64) as u64 * PATCH,
        )
    }
}

pub(super) fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or_default();
        let third = chunk.get(2).copied().unwrap_or_default();
        let digits = [
            first >> 2,
            (first & 3) << 4 | second >> 4,
            (second & 15) << 2 | third >> 6,
            third & 63,
        ];
        for (index, digit) in digits.into_iter().enumerate() {
            text.push(if index > chunk.len() {
                '='
            } else {
                char::from(DIGITS[usize::from(digit)])
            });
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::vision_tokens;

    #[test]
    fn matches_pinned_deepseek_price_for_identity_targets() {
        // Captured from dsh-llm-deepseek 0.2.2-rc.5, including the v41 edge cases.
        for (width, height, expected) in [
            (1, 1, 184),
            (64, 48, 194),
            (512, 512, 184),
            (1024, 1024, 652),
            (1288, 1288, 994),
            (1, 4096, 1024),
            (4096, 1, 832),
            (42, 4096, 386),
            (853, 640, 354),
            (173, 2196, 320),
        ] {
            assert_eq!(
                vision_tokens(width, height),
                Some(expected),
                "{width}x{height}"
            );
        }
    }
}
