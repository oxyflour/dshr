use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_STRING_BASE64, CRYPT_STRING_STRICT, CryptStringToBinaryA,
};
use windows_sys::Win32::System::Time::SystemTimeToFileTime;

use crate::model_retry;
use crate::win_file::relative::Parent;
use crate::win_http::Client;
use crate::{Cancellation, invalid, now};

use super::images::EncodedImage;

const INDEX: &str = "files-v3.json";
const MAX_INDEX: u64 = 16 * 1024 * 1024;
const MAX_RESPONSE: usize = 64 * 1024;
const MAX_IMAGE_BYTES: u64 = 32 * 1024 * 1024;

pub struct FilesOptions {
    pub home: PathBuf,
    pub timeout: Duration,
    pub expires_seconds: u64,
    pub refresh_seconds: u64,
    pub max_request_bytes: u64,
}

pub(super) struct Files {
    options: FilesOptions,
    scope: String,
}

pub(super) type Mappings = HashMap<String, Mapping>;

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Mapping {
    scope: String,
    attachment_id: String,
    variant_id: String,
    pub file_id: String,
    bytes: u64,
    created_at: u64,
    expires_at: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Index {
    format_version: u8,
    records: Vec<Mapping>,
}

impl Default for Index {
    fn default() -> Self {
        Self {
            format_version: 3,
            records: Vec::new(),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Upload<'a> {
    pub files: &'a Files,
    pub client: &'a Client,
    pub key: &'a str,
}

impl Files {
    pub(super) fn new(base_url: &str, key: &str, options: FilesOptions) -> io::Result<Self> {
        if !(3600..=2_592_000).contains(&options.expires_seconds)
            || options.timeout.is_zero()
            || options.max_request_bytes == 0
        {
            return Err(invalid(
                "invalid DeepSeek Files expiry, refresh margin, timeout or byte budget",
            ));
        }
        let base = base_url.trim_end_matches('/');
        let root_path = base
            .split_once("://")
            .and_then(|(_, rest)| rest.split_once('/'))
            .map_or("", |(_, path)| path);
        let credentials = serde_json::to_vec(&json!([["x-api-key", key]]))?;
        let mut digest = Sha256::new();
        digest.update(base.as_bytes());
        if root_path != "v1" && !root_path.ends_with("/v1") {
            digest.update(b"/v1");
        }
        digest.update(b"\0");
        digest.update(credentials);
        Ok(Self {
            scope: format!("{:x}", digest.finalize()),
            options,
        })
    }

    pub(super) fn byte_budget(&self) -> u64 {
        self.options.max_request_bytes
    }

    fn directory(&self) -> io::Result<Parent> {
        fs::create_dir_all(&self.options.home)?;
        let home = self.options.home.canonicalize()?;
        Parent::open(&home, Path::new("llm-deepseek"), true)
    }

    fn reusable(&self, record: &Mapping, at: u64) -> bool {
        record.expires_at.saturating_sub(at) > self.options.refresh_seconds.saturating_mul(1000)
    }

    fn find<'a>(&self, index: &'a Index, variant: &str, at: u64) -> Option<&'a Mapping> {
        index.records.iter().find(|record| {
            record.scope == self.scope && record.variant_id == variant && self.reusable(record, at)
        })
    }

    pub(super) fn invalidate(
        &self,
        used: &Mappings,
        ids: &[String],
        signal: &Cancellation,
    ) -> io::Result<()> {
        let dir = self.directory()?;
        let _lock = lease(&dir, signal)?;
        let mut index = load(&dir)?;
        let before = index.records.len();
        index.records.retain(|record| {
            record.scope != self.scope
                || !ids.contains(&record.file_id)
                || !used.values().any(|mapping| {
                    mapping.variant_id == record.variant_id && mapping.file_id == record.file_id
                })
        });
        if index.records.len() != before {
            save(&dir, &index)?;
        }
        Ok(())
    }
}

impl Upload<'_> {
    pub(super) fn resolve<'a>(
        self,
        images: impl Iterator<Item = (&'a str, &'a EncodedImage)>,
        signal: &Cancellation,
    ) -> io::Result<Mappings> {
        let dir = self.files.directory()?;
        let mut index = load(&dir)?;
        let mut mappings = HashMap::new();
        for (id, image) in images {
            signal.check()?;
            if mappings.contains_key(id) {
                continue;
            }
            if !digest_id(id) || !digest_id(&image.variant_id) || image.bytes > MAX_IMAGE_BYTES {
                return Err(invalid("invalid DeepSeek upload image identity or size"));
            }
            let record = match self.files.find(&index, &image.variant_id, now()) {
                Some(record) if record.attachment_id == id && record.bytes == image.bytes => {
                    record.clone()
                }
                Some(_) => return Err(invalid("DeepSeek Files cache image metadata differs")),
                None => {
                    let record = self.upload(id, image, signal)?;
                    let chosen = (|| {
                        let _lock = lease(&dir, signal)?;
                        index = load(&dir)?;
                        let at = now();
                        if let Some(existing) = self.files.find(&index, &image.variant_id, at) {
                            if existing.attachment_id != id || existing.bytes != image.bytes {
                                return Err(invalid("DeepSeek Files cache image metadata differs"));
                            }
                            return Ok(existing.clone());
                        }
                        index.records.retain(|old| {
                            old.expires_at > at
                                && !(old.scope == self.files.scope
                                    && old.variant_id == record.variant_id)
                        });
                        index.records.push(record.clone());
                        save(&dir, &index)?;
                        Ok(record.clone())
                    })();
                    if (chosen
                        .as_ref()
                        .is_ok_and(|winner| winner.file_id != record.file_id)
                        || chosen.is_err())
                        && let Ok(cleanup) = signal.limited(Duration::from_secs(2))
                    {
                        let _ = self.client.delete_file(self.key, &record.file_id, &cleanup);
                    }
                    chosen?
                }
            };
            mappings.insert(id.to_owned(), record);
        }
        Ok(mappings)
    }

    fn upload(self, id: &str, image: &EncodedImage, signal: &Cancellation) -> io::Result<Mapping> {
        let limit = signal.limited(self.files.options.timeout)?;
        let mut random = [0_u8; 16];
        getrandom::fill(&mut random).map_err(io::Error::other)?;
        let boundary = format!("dshr-{:032x}", u128::from_le_bytes(random));
        let suffix = match image.media_type.as_str() {
            "image/png" => "png",
            "image/jpeg" => "jpeg",
            "image/webp" => "webp",
            "image/gif" => "gif",
            _ => return Err(invalid("unsupported upload media type")),
        };
        let filename = format!("dsh-{}-{}.{suffix}", &id[7..23], &image.variant_id[7..15]);
        let duration = self.files.options.expires_seconds;
        let mut body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"expires_after[anchor]\"\r\n\r\ncreated_at\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"expires_after[seconds]\"\r\n\r\n{duration}\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: {}\r\n\r\n",
            image.media_type,
        ).into_bytes();
        append_decoded(&mut body, &image.data, image.bytes)?;
        write!(&mut body, "\r\n--{boundary}--\r\n")?;
        let reply = self.client.upload_file(self.key, &boundary, body, &limit)?;
        let mut response = Vec::new();
        loop {
            let chunk = reply.chunk()?;
            if chunk.is_empty() {
                break;
            }
            if response.len().saturating_add(chunk.len()) > MAX_RESPONSE {
                return Err(invalid("DeepSeek Files response is too large"));
            }
            response.extend(chunk);
        }
        let data: Value = serde_json::from_slice(&response)?;
        let id_remote = data["id"]
            .as_str()
            .filter(|value| valid_file_id(value))
            .ok_or_else(|| invalid("DeepSeek Files response lacks a valid file ID"))?;
        if data["type"] != "file"
            || data["size_bytes"].as_u64() != Some(image.bytes)
            || data["mime_type"] != image.media_type
            || data["filename"].as_str().is_none_or(str::is_empty)
        {
            return Err(invalid(
                "DeepSeek Files response metadata does not match the upload",
            ));
        }
        let created = data["created_at"]
            .as_str()
            .and_then(utc_timestamp)
            .map(|time| time / 1000 * 1000)
            .ok_or_else(|| invalid("DeepSeek Files response lacks a valid creation time"))?;
        let expires = created.saturating_add(duration.saturating_mul(1000));
        if expires <= now() {
            return Err(invalid("DeepSeek Files returned an expired upload"));
        }
        Ok(Mapping {
            scope: self.files.scope.clone(),
            attachment_id: id.into(),
            variant_id: image.variant_id.clone(),
            file_id: id_remote.into(),
            bytes: image.bytes,
            created_at: created,
            expires_at: expires,
        })
    }
}

fn append_decoded(buffer: &mut Vec<u8>, encoded: &str, size: u64) -> io::Result<()> {
    let chars = u32::try_from(encoded.len()).map_err(io::Error::other)?;
    let mut bytes = u32::try_from(size).map_err(io::Error::other)?;
    let offset = buffer.len();
    buffer.resize(offset + bytes as usize, 0);
    // SAFETY: The encoded input has a checked length and the writable slice has the announced capacity.
    let ok = unsafe {
        CryptStringToBinaryA(
            encoded.as_ptr(),
            chars,
            CRYPT_STRING_BASE64 | CRYPT_STRING_STRICT,
            buffer[offset..].as_mut_ptr(),
            &mut bytes,
            null_mut(),
            null_mut(),
        )
    };
    if ok == 0 || u64::from(bytes) != size {
        return Err(invalid("invalid encoded image for Files upload"));
    }
    Ok(())
}

fn load(dir: &Parent) -> io::Result<Index> {
    let Some(file) = dir.existing(OsStr::new(INDEX), true)? else {
        return Ok(Index::default());
    };
    if file.metadata()?.len() > MAX_INDEX {
        return Err(invalid("DeepSeek Files index exceeds its read limit"));
    }
    let mut data = Vec::new();
    file.take(MAX_INDEX + 1).read_to_end(&mut data)?;
    if data.len() as u64 > MAX_INDEX {
        return Err(invalid("DeepSeek Files index exceeds its read limit"));
    }
    let index: Index = serde_json::from_slice(&data)?;
    let mut unique = HashSet::new();
    if index.format_version != 3
        || index.records.iter().any(|record| {
            !digest_hex(&record.scope)
                || !digest_id(&record.attachment_id)
                || !digest_id(&record.variant_id)
                || !valid_file_id(&record.file_id)
                || !unique.insert((&record.scope, &record.variant_id))
        })
    {
        return Err(invalid("invalid DeepSeek Files index"));
    }
    Ok(index)
}

fn save(dir: &Parent, index: &Index) -> io::Result<()> {
    let mut stage = dir.stage()?;
    serde_json::to_writer(&mut stage.file, index)?;
    stage.file.write_all(b"\n")?;
    stage.file.sync_all()?;
    stage.publish(OsStr::new(INDEX), true)
}

fn lease(dir: &Parent, signal: &Cancellation) -> io::Result<File> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut backoff = 20.0_f64;
    loop {
        signal.check()?;
        match dir.shared_lease(OsStr::new("files-v3.json.lock")) {
            Ok(mut lock) => {
                writeln!(lock, "{}", std::process::id())?;
                return Ok(lock);
            }
            Err(error)
                if error.kind() == io::ErrorKind::AlreadyExists
                    || matches!(error.raw_os_error(), Some(5 | 32 | 303)) => {}
            Err(error) => return Err(error),
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "DeepSeek Files index lock is busy",
            ));
        }
        model_retry::wait(backoff, signal)?;
        backoff = (backoff * 2.0).min(200.0);
    }
}

fn digest_id(id: &str) -> bool {
    id.strip_prefix("sha256:").is_some_and(digest_hex)
}

fn digest_hex(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn valid_file_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn utc_timestamp(value: &str) -> Option<u64> {
    let value = value
        .strip_suffix('Z')
        .or_else(|| value.strip_suffix("+00:00"))?;
    let (date, time) = value.split_once('T')?;
    let [year, month, day] = date.split('-').collect::<Vec<_>>().try_into().ok()?;
    let (clock, fraction) = time.split_once('.').unwrap_or((time, ""));
    let [hour, minute, second] = clock.split(':').collect::<Vec<_>>().try_into().ok()?;
    if !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let milliseconds = fraction
        .bytes()
        .chain([b'0'; 3])
        .take(3)
        .fold(0_u16, |number, digit| number * 10 + u16::from(digit - b'0'));
    let date = SYSTEMTIME {
        wYear: year.parse().ok()?,
        wMonth: month.parse().ok()?,
        wDay: day.parse().ok()?,
        wHour: hour.parse().ok()?,
        wMinute: minute.parse().ok()?,
        wSecond: second.parse().ok()?,
        wMilliseconds: milliseconds,
        ..Default::default()
    };
    let mut ticks = FILETIME::default();
    // SAFETY: Both values are initialized, and the output pointer is writable.
    if unsafe { SystemTimeToFileTime(&date, &mut ticks) } == 0 {
        return None;
    }
    let ticks = (u64::from(ticks.dwHighDateTime) << 32) | u64::from(ticks.dwLowDateTime);
    ticks
        .checked_sub(116_444_736_000_000_000)
        .map(|elapsed| elapsed / 10_000)
}
