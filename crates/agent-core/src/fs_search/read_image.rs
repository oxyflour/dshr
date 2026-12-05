use std::io::{self, Read};
use std::path::Path;

use dshr_agent_core::{Cancellation, Model, Session, ToolCall, ToolDefinition, ToolReply};
use dshr_plugin_host::profile::ProfilePlan;
use serde_json::{Value, json};

use super::{
    invalid,
    observation::{FileObservations, FileVersion, Observation},
    paths::SearchDirectory,
    read::{self, FileKind, FsFailure},
};

pub(crate) fn check_profile(profile: Option<&ProfilePlan>) -> io::Result<()> {
    let Some(profile) = profile else {
        return Ok(());
    };
    let config = profile.enabled_config("tool-fs", "@deepseek-ai/dsh-tool-fs")?;
    if !config.is_null() && (!config.is_object() || config.get("__jsExpr").is_some()) {
        return Err(invalid("tool-fs expects a literal config object"));
    }
    match config.get("readImage") {
        None | Some(Value::Bool(true)) => (),
        Some(Value::Bool(false)) => return Err(invalid("tool-fs config.readImage is disabled")),
        _ => return Err(invalid("tool-fs config.readImage must be boolean")),
    }
    profile.enabled_config("attachment-local", "@deepseek-ai/dsh-attachment-local")?;
    Ok(())
}

pub(crate) fn definition() -> ToolDefinition {
    ToolDefinition {
        name: "read_image".into(),
        description: "Read a PNG/JPEG/WebP/GIF file and return the image itself. Large images are downscaled automatically; do not install image libraries or create thumbnails to inspect an image.".to_owned(),
        input_schema: json!({"type": "object", "properties": { "file_path": {
            "type": "string", "description": "Path to the image file, resolved by the filesystem backend."
        } }, "required": ["file_path"]}),
    }
}

pub(crate) fn execute(
    model: &mut dyn Model,
    session: &mut Session,
    call: &ToolCall,
    cancel: &Cancellation,
    observations: Option<&FileObservations>,
) -> io::Result<ToolReply> {
    let arguments: Value = serde_json::from_str(&call.arguments).unwrap_or(Value::Null);
    let Some(path) = arguments["file_path"]
        .as_str()
        .filter(|path| !path.trim().is_empty())
    else {
        return Ok(ToolReply::failure(
            "Error: invalid arguments: file_path must be a non-empty string".to_owned(),
            "ToolArgsError",
            "INVALID_ARGS",
        ));
    };
    // Windows path parsing also treats backslashes as separators.
    let extension = Path::new(path)
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase);
    let declared = match extension.as_deref() {
        None => None,
        Some("png") => Some("image/png"),
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("webp") => Some("image/webp"),
        Some("gif") => Some("image/gif"),
        Some(extension) => {
            return Ok(image_error(
                path,
                "IMAGE_UNSUPPORTED_FORMAT",
                &format!(
                    "the .{extension} extension does not declare a supported image format; read_image accepts PNG/JPEG/WebP/GIF files, including extension-less files in those formats"
                ),
            ));
        }
    };
    let Some(limits) = model.tool_image_limits(cancel)? else {
        return Ok(ToolReply::failure(
            format!(
                "Error: cannot read \"{path}\" as an image: model \"{}\" does not declare image input; switch to an image-capable model to read images",
                model.name()
            ),
            "ImageInputError",
            "IMAGE_UNSUPPORTED_MODEL",
        ));
    };
    let accepted = |media: &str| {
        limits
            .media_types
            .iter()
            .any(|candidate| candidate == media)
    };
    if let Some(media) = declared
        && !accepted(media)
    {
        return Ok(image_error(
            path,
            "IMAGE_UNSUPPORTED_FORMAT",
            &format!("{media} images are not accepted by this deployment"),
        ));
    }
    let directory = match SearchDirectory::read(session) {
        Ok(directory) => directory,
        Err(failure) => {
            return Ok(FsFailure::new(
                if failure.code == "SEARCH_PATH_DENIED" {
                    "FS_SANDBOX_DENIED"
                } else {
                    "FS_IO_ERROR"
                },
                failure.text,
            )
            .reply());
        }
    };
    let target = match read::open(&directory, session, read::Sources::default(), path, cancel) {
        Ok(target) => target,
        Err(failure) => return Ok(failure.reply()),
    };
    let handle = match target.kind {
        FileKind::Regular(handle) => handle,
        FileKind::Missing => {
            if let Some(observations) = observations {
                observations.record(&target.canonical, Observation::Absent);
            }
            return Ok(FsFailure::new(
                "FS_NOT_FOUND",
                format!("cannot read \"{}\": not found", target.display),
            )
            .reply());
        }
        FileKind::Other => {
            return Ok(FsFailure::new(
                "FS_NOT_REGULAR_FILE",
                format!("cannot read \"{}\": not a regular file", target.display),
            )
            .reply());
        }
    };
    let size = handle.limit();
    if size > limits.max_bytes {
        return Ok(FsFailure::new(
            "FS_TOO_LARGE",
            format!(
                "cannot read \"{}\": {size} bytes exceeds the {}-byte limit",
                target.display, limits.max_bytes,
            ),
        )
        .reply());
    }
    let size = usize::try_from(size).map_err(|_| invalid("image is too large to read"))?;
    let version = if observations.is_some() {
        match FileVersion::read(handle.get_ref()) {
            Ok(version) => Some(version),
            Err(error) => return Ok(read::io_failure("stat", &target.display, error).reply()),
        }
    } else {
        None
    };
    // Keep the authorized handle and recheck the cap if the source grows after stat.
    let mut handle = handle.into_inner().take(limits.max_bytes.saturating_add(1));
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size).map_err(io::Error::other)?;
    let mut chunk = [0; 64 * 1024];
    loop {
        cancel.check()?;
        let count = match handle.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => count,
            Err(error) => return Ok(read::io_failure("read", &target.display, error).reply()),
        };
        if bytes.len() as u64 + count as u64 > limits.max_bytes {
            return Ok(FsFailure::new(
                "FS_TOO_LARGE",
                format!(
                    "cannot read \"{}\": content exceeds the {}-byte limit",
                    target.display, limits.max_bytes
                ),
            )
            .reply());
        }
        bytes.try_reserve(count).map_err(io::Error::other)?;
        bytes.extend_from_slice(&chunk[..count]);
    }
    let Some(sniffed) = sniff(&bytes) else {
        return Ok(match declared {
            Some(_) => ToolReply::failure(
                format!(
                    "Error: cannot read \"{}\": the bytes do not decode as a supported PNG/JPEG/WebP/GIF image; the file may be truncated or corrupt",
                    target.display
                ),
                "AttachmentError",
                "INVALID_IMAGE",
            ),
            None => image_error(
                &target.display,
                "IMAGE_UNSUPPORTED_FORMAT",
                "the file content is not a supported image format; read_image accepts PNG/JPEG/WebP/GIF",
            ),
        });
    };
    if let Some(media) = declared
        && media != sniffed
    {
        return Ok(ToolReply::failure(
            format!(
                "Error: cannot read \"{}\": the .{} extension declares {media}, but the bytes use a different image format; rename the file to match its actual format if it is PNG/JPEG/WebP/GIF, or convert it to one of those formats",
                target.display,
                extension.as_deref().unwrap_or_default()
            ),
            "AttachmentError",
            "IMAGE_TYPE_MISMATCH",
        ));
    }
    if !accepted(sniffed) {
        return Ok(image_error(
            &target.display,
            "IMAGE_UNSUPPORTED_FORMAT",
            &format!("{sniffed} images are not accepted by this deployment"),
        ));
    }
    let name = Path::new(&target.display)
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| invalid("image path must have a Unicode basename"))?;
    let mut saved = model.save_tool_image(bytes, name, sniffed, cancel)?;
    cancel.check()?;
    if let Some(error) = saved["error"].as_object() {
        let code = error
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("TOOL_EXECUTION_FAILED");
        let detail = match code {
            "INVALID_IMAGE" => {
                "the bytes do not decode as a supported PNG/JPEG/WebP/GIF image; the file may be truncated or corrupt"
            }
            "IMAGE_TOO_LARGE" | "IMAGES_TOO_LARGE" => {
                "the image cannot be stored within the deployment's byte limits; downscale the image and read the smaller copy"
            }
            _ => error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("image admission failed"),
        };
        return Ok(ToolReply::failure(
            format!("Error: cannot read \"{}\": {detail}", target.display),
            "AttachmentError",
            code,
        ));
    }
    let attachment = saved["attachment"].take();
    if !attachment["attachmentId"].is_string() {
        return Err(invalid("image store returned no durable attachment"));
    }
    let media = attachment["mediaType"]
        .as_str()
        .ok_or_else(|| invalid("image store returned no media type"))?;
    let width = image_number(&attachment, "width")?;
    let height = image_number(&attachment, "height")?;
    let bytes = image_number(&attachment, "bytes")?;
    let scaled = match attachment.get("originalDimensions") {
        Some(original) => {
            let original_width = image_number(original, "width")?;
            let original_height = image_number(original, "height")?;
            let x = format!("{:.2}", original_width as f64 / width as f64);
            let y = format!("{:.2}", original_height as f64 / height as f64);
            let advice = if x == y {
                format!("multiply coordinates by {x}")
            } else {
                format!("multiply x coordinates by {x} and y coordinates by {y}")
            };
            format!(
                " (downscaled from {original_width}x{original_height} px; {advice} to locate features in the original file)"
            )
        }
        None => String::new(),
    };
    let text = format!(
        "<path>{}</path>\n<type>image</type>\n<content>\n{media} image, {width}x{height} px, {bytes} bytes{scaled}\n</content>",
        target.canonical
    );
    let mut reply = ToolReply::text(text, Some(json!({"path": target.canonical})));
    reply
        .content
        .push(json!({"type": "image", "attachment": attachment}));
    if let (Some(observations), Some(version)) = (observations, version) {
        observations.record(&target.canonical, Observation::Present(version));
    }
    Ok(reply)
}

fn image_number(image: &Value, key: &str) -> io::Result<u64> {
    image[key]
        .as_u64()
        .filter(|value| *value > 0)
        .ok_or_else(|| invalid(format!("image store returned an invalid {key}")))
}

fn image_error(path: &str, code: &str, detail: &str) -> ToolReply {
    ToolReply::failure(
        format!("Error: cannot read \"{path}\": {detail}"),
        "ImageInputError",
        code,
    )
}

fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else {
        None
    }
}
