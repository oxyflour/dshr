use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use dshr_plugin_host::UpstreamAttachments;
use serde::Deserialize;
use serde_json::{Value, json};

use super::files::{Mappings, Upload};
use crate::model_retry::RequestFailure;
use crate::{Cancellation, ToolImageLimits, invalid};

mod native;

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub enum ImageBackend {
    #[default]
    Auto,
    Rust,
    Dsh,
}

pub struct ImageConfig {
    pub installation: Option<PathBuf>,
    pub desktop_runtime: Option<PathBuf>,
    pub store: Value,
    pub provider: Value,
    pub backend: ImageBackend,
    pub ingest_backend: ImageBackend,
}

pub(super) struct Images {
    config: io::Result<ImageConfig>,
    limits: io::Result<Limits>,
    native: Option<native::Store>,
    attachment_home: Option<PathBuf>,
    worker: Option<Worker>,
    cache: HashMap<String, HashMap<String, ImageProjection>>,
    prices: HashMap<String, u64>,
}

struct Worker {
    runtime: tokio::runtime::Runtime,
    executor: UpstreamAttachments,
    tool_limits: ToolImageLimits,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.runtime.block_on(self.executor.close());
    }
}

async fn cancellable<T>(
    operation: impl Future<Output = io::Result<T>>,
    cancel: &Cancellation,
) -> io::Result<T> {
    tokio::select! {
        result = operation => result,
        () = cancel.cancelled() => Err(io::Error::new(io::ErrorKind::Interrupted, "image preparation cancelled")),
    }
}

struct Limits {
    max_inline_bytes: u64,
    max_files_bytes: u64,
    max_images: u64,
    inline_quantum: u64,
    files_quantum: u64,
    count_quantum: u64,
}

impl Limits {
    fn raw_budget(&self, upload: Option<Upload<'_>>) -> u64 {
        upload.map_or(self.max_files_bytes, |upload| upload.files.byte_budget())
    }

    fn from_provider(config: &Value) -> io::Result<Self> {
        const MIB: u64 = 1024 * 1024;
        let integer = |key, default| {
            config.get(key).map_or(Ok(default), |value| {
                value
                    .as_f64()
                    .filter(|v| (1.0..(1_u64 << 53) as f64).contains(v) && v.fract() == 0.0)
                    .map(|v| v as u64)
                    .ok_or_else(|| {
                        invalid(format!(
                            "llm-deepseek.{key} must be a positive safe integer"
                        ))
                    })
            })
        };
        let limits = Self {
            max_inline_bytes: integer("maxInlineRequestImageBytes", 20 * MIB)?,
            max_files_bytes: integer("maxRequestFilesBytes", 128 * MIB)?,
            max_images: integer("maxImagesPerRequest", 600)?,
            inline_quantum: integer("inlineImageOffloadByteQuantum", 10 * MIB)?,
            files_quantum: integer("imageOffloadByteQuantum", 64 * MIB)?,
            count_quantum: integer("imageOffloadCountQuantum", 20)?,
        };
        if limits.inline_quantum > limits.max_inline_bytes
            || limits.files_quantum > limits.max_files_bytes
            || limits.count_quantum > limits.max_images
        {
            return Err(invalid(
                "DeepSeek image offload quantum exceeds its request budget",
            ));
        }
        Ok(limits)
    }

    fn check(&self, sizes: &[u64], inline: bool, upload: Option<Upload<'_>>) -> io::Result<()> {
        let (budget, quantum) = if inline {
            (self.max_inline_bytes, self.inline_quantum)
        } else {
            (self.raw_budget(upload), self.files_quantum)
        };
        let lengths = sizes.iter().map(|bytes| {
            if inline {
                bytes.div_ceil(3) * 4
            } else {
                *bytes
            }
        });
        let total = lengths.clone().fold(0_u64, u64::saturating_add);
        let count = (sizes.len() as u64).saturating_sub(self.max_images);
        let bytes = total.saturating_sub(budget);
        if count == 0 && bytes == 0 {
            return Ok(());
        }
        let remove_count = count.div_ceil(self.count_quantum) * self.count_quantum;
        let remove_bytes = bytes.div_ceil(quantum).saturating_mul(quantum);
        let mut removed = 0_u64;
        let mut count = 0;
        for length in lengths {
            // For a coarser byte quantum the locked adapter clears the entire bucket.
            if count as u64 >= remove_count
                && (remove_bytes == 0
                    || removed > remove_bytes
                    || quantum == 1 && removed == remove_bytes)
            {
                break;
            }
            removed = removed.saturating_add(length);
            count += 1;
        }
        Err(RequestFailure::image_offload(
            if inline { "base64" } else { "raw" },
            count,
        ))
    }
}

#[derive(Deserialize)]
pub(super) struct ImageProjection {
    pub text: String,
    pub image: Option<EncodedImage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct EncodedImage {
    pub variant_id: String,
    pub media_type: String,
    pub bytes: u64,
    pub data: String,
}

impl Images {
    pub(super) fn new(config: io::Result<ImageConfig>) -> Self {
        let native = config.as_ref().ok().and_then(native::Store::new);
        let attachment_home = config
            .as_ref()
            .ok()
            .and_then(|config| crate::file_attachments::home(&config.store));
        let limits = config
            .as_ref()
            .map_err(|error| invalid(error.to_string()))
            .and_then(|config| Limits::from_provider(&config.provider));
        Self {
            config,
            limits,
            native,
            attachment_home,
            worker: None,
            cache: HashMap::new(),
            prices: HashMap::new(),
        }
    }

    pub(super) fn attachment_home(&self) -> Option<&Path> {
        self.attachment_home.as_deref()
    }

    fn connect(&mut self, cancel: &Cancellation) -> io::Result<&Worker> {
        cancel.check()?;
        if self.worker.is_none() {
            let config = self
                .config
                .as_ref()
                .map_err(|error| invalid(error.to_string()))?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let (executor, limits) = crate::measure_phase!(
                image_worker_open,
                runtime.block_on(cancellable(
                    async {
                        if let Some(desktop) = config.desktop_runtime.as_deref() {
                            return UpstreamAttachments::open_desktop(desktop, &config.store, &config.provider).await;
                        }
                        let installation = config.installation.as_deref().ok_or_else(|| {
                            invalid("--dsh-install or profile dshInstall for the original image backend")
                        })?;
                        UpstreamAttachments::open(installation, &config.store, &config.provider).await
                    },
                    cancel,
                ))
            )?;
            self.worker = Some(Worker {
                runtime,
                executor,
                tool_limits: serde_json::from_value(limits["toolLimits"].clone())?,
            });
        }
        Ok(self.worker.as_ref().expect("active attachment executor"))
    }

    fn original_projection(&mut self, cancel: &Cancellation) -> io::Result<&Worker> {
        if self
            .config
            .as_ref()
            .is_ok_and(|config| config.backend == ImageBackend::Rust)
        {
            return Err(invalid(
                "this image requires the original DSH projection backend",
            ));
        }
        self.connect(cancel)
    }

    pub(super) fn attach(
        &mut self,
        paths: &[PathBuf],
        cancel: &Cancellation,
    ) -> io::Result<Vec<Value>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let paths = paths
            .iter()
            .map(std::path::absolute)
            .collect::<io::Result<Vec<_>>>()?;
        let mut native = None;
        if let Ok(config) = &self.config
            && config.ingest_backend != ImageBackend::Dsh
        {
            native =
                crate::measure_phase!(image_save_native, native::attach(config, &paths, cancel))?;
            if native.is_none() && config.ingest_backend == ImageBackend::Rust {
                return Err(invalid(
                    "image batch requires the original DSH admission backend",
                ));
            }
        }
        let refs = if let Some(refs) = native {
            refs
        } else {
            let worker = self.connect(cancel)?;
            crate::measure_phase!(
                image_save,
                worker
                    .runtime
                    .block_on(cancellable(worker.executor.save(&paths), cancel))
            )?
        };
        if refs.len() != paths.len() {
            return Err(invalid(
                "the attachment store returned an incomplete image batch",
            ));
        }
        Ok(refs
            .into_iter()
            .map(|reference| json!({"type":"image", "attachment": reference}))
            .collect())
    }

    pub(super) fn tool_limits(
        &mut self,
        model: &str,
        cancel: &Cancellation,
    ) -> io::Result<Option<ToolImageLimits>> {
        let config = self
            .config
            .as_ref()
            .map_err(|error| invalid(error.to_string()))?;
        let accepts = match config.provider.get("models") {
            Some(models) => models.as_array().is_some_and(|entries| {
                entries.iter().any(|entry| {
                    entry["id"] == model
                        && entry["inputModalities"]
                            .as_array()
                            .is_some_and(|modalities| modalities.iter().any(|item| item == "image"))
                })
            }),
            None => model == "deepseek-flash",
        };
        if !accepts {
            return Ok(None);
        }
        if native::standard_home(config).is_some() && config.ingest_backend != ImageBackend::Dsh {
            return Ok(Some(ToolImageLimits {
                max_bytes: 50 * 1024 * 1024,
                media_types: ["image/png", "image/jpeg", "image/webp", "image/gif"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
            }));
        }
        if config.ingest_backend == ImageBackend::Rust {
            return Err(invalid(
                "custom attachment limits require the original DSH admission backend",
            ));
        }
        Ok(Some(self.connect(cancel)?.tool_limits.clone()))
    }

    pub(super) fn save_tool_image(
        &mut self,
        bytes: Vec<u8>,
        name: &str,
        media_type: &str,
        cancel: &Cancellation,
    ) -> io::Result<Value> {
        let config = self
            .config
            .as_ref()
            .map_err(|error| invalid(error.to_string()))?;
        if config.ingest_backend != ImageBackend::Dsh {
            let native = crate::measure_phase!(
                image_save_native,
                native::try_attach_image(config, &bytes, name, media_type, cancel)
            )?;
            if let Some(reference) = native {
                return Ok(json!({"attachment": reference}));
            }
            if config.ingest_backend == ImageBackend::Rust
                || (config.installation.is_none() && config.desktop_runtime.is_none())
            {
                return Ok(json!({"error": {
                    "name": "AttachmentError", "code": "ATTACHMENT_PROJECTION_UNSUPPORTED",
                    "message": "image requires the original DSH admission backend"
                }}));
            }
        }
        let worker = self.connect(cancel)?;
        let encoded = native::base64(&bytes);
        drop(bytes);
        crate::measure_phase!(
            image_save,
            worker.runtime.block_on(cancellable(
                worker.executor.save_image(name, media_type, &encoded),
                cancel
            ))
        )
    }

    pub(super) fn prepare<'a>(
        &mut self,
        blocks: impl Iterator<Item = &'a Value>,
        model: &str,
        upload: Option<Upload<'_>>,
        cancel: &Cancellation,
    ) -> io::Result<Mappings> {
        let mut sizes = Vec::new();
        let mut retained = Vec::new();
        let mut raw = 0_u64;
        let mut inline = 0_u64;
        let mut oversized = None::<HashMap<String, u64>>;
        for block in blocks {
            cancel.check()?;
            let key = serde_json::to_string(block)?;
            if let Some(size) = oversized.as_ref().and_then(|known| known.get(&key)) {
                sizes.push(*size);
                continue;
            }
            if !self
                .cache
                .get(model)
                .is_some_and(|route| route.contains_key(&key))
            {
                let native = if let Some(store) = &self.native {
                    crate::measure_phase!(
                        image_project_native,
                        store.project(model, block, cancel)
                    )?
                } else {
                    None
                };
                let projection = match native {
                    Some(projection) => projection,
                    None => {
                        let worker = self.original_projection(cancel)?;
                        let value = crate::measure_phase!(
                            image_project,
                            worker.runtime.block_on(cancellable(
                                worker.executor.project(model, block),
                                cancel
                            ))
                        )?;
                        serde_json::from_value(value)?
                    }
                };
                self.cache
                    .entry(model.to_owned())
                    .or_default()
                    .insert(key.clone(), projection);
            }
            if let Some(size) = self.cache[model][&key]
                .image
                .as_ref()
                .map(|image| image.bytes)
            {
                sizes.push(size);
                if let Some(known) = &mut oversized {
                    self.cache
                        .get_mut(model)
                        .expect("projected route")
                        .remove(&key);
                    known.insert(key, size);
                    continue;
                }
                let limits = self
                    .limits
                    .as_ref()
                    .map_err(|error| invalid(error.to_string()))?;
                raw = raw.saturating_add(size);
                inline = inline.saturating_add(size.div_ceil(3) * 4);
                if raw > limits.raw_budget(upload)
                    || sizes.len() as u64 > limits.max_images
                    || (upload.is_none() && inline > limits.max_inline_bytes)
                {
                    // The current attempt cannot send its images. Keep exact sizes for
                    // quota rounding and stop retaining encoded data for this attempt.
                    let mut known = HashMap::new();
                    self.cache.get_mut(model).expect("projected route").retain(
                        |key, projection| {
                            if let Some(image) = &projection.image {
                                known.insert(key.clone(), image.bytes);
                                false
                            } else {
                                true
                            }
                        },
                    );
                    oversized = Some(known);
                    retained.clear();
                    continue;
                }
                if upload.is_some() {
                    let id = block["attachment"]["attachmentId"]
                        .as_str()
                        .ok_or_else(|| invalid("attachment requires an ID"))?;
                    retained.push((key, id));
                }
            }
        }
        if sizes.is_empty() {
            return Ok(Mappings::new());
        }
        let limits = self
            .limits
            .as_ref()
            .map_err(|error| invalid(error.to_string()))?;
        limits.check(&sizes, false, upload)?;
        if let Some(upload) = upload
            && !retained.is_empty()
        {
            let projected = &self.cache[model];
            match upload.resolve(
                retained.iter().map(|(key, id)| {
                    (
                        *id,
                        projected[key]
                            .image
                            .as_ref()
                            .expect("retained image projection"),
                    )
                }),
                cancel,
            ) {
                Ok(mappings) => return Ok(mappings),
                Err(_) => cancel.check()?,
            }
        }
        limits.check(&sizes, true, None)?;
        Ok(Mappings::new())
    }

    pub(super) fn projection(&self, model: &str, block: &Value) -> io::Result<&ImageProjection> {
        let key = serde_json::to_string(block)?;
        self.cache
            .get(model)
            .and_then(|route| route.get(&key))
            .ok_or_else(|| invalid("missing image projection"))
    }

    pub(super) fn price(
        &mut self,
        model: &str,
        blocks: &[&Value],
        cancel: &Cancellation,
    ) -> io::Result<Vec<u64>> {
        let keys = blocks
            .iter()
            .map(serde_json::to_string)
            .collect::<Result<Vec<_>, _>>()?;
        let mut pending = HashMap::new();
        for (key, block) in keys.iter().zip(blocks) {
            if !self.prices.contains_key(key) {
                cancel.check()?;
                let native = if let Some(store) = &self.native {
                    store.price(model, block)?
                } else {
                    None
                };
                if let Some(cost) = native {
                    self.prices.insert(key.clone(), cost);
                } else {
                    pending.insert(key, *block);
                }
            }
        }
        if !pending.is_empty() {
            let (keys, blocks): (Vec<_>, Vec<_>) = pending.into_iter().unzip();
            let worker = self.original_projection(cancel)?;
            let prices = crate::measure_phase!(
                image_price,
                worker.runtime.block_on(cancellable(
                    worker.executor.price_images(model, &blocks),
                    cancel
                ))
            )?;
            if prices.len() != keys.len() {
                return Err(invalid(
                    "the attachment adapter returned an incomplete price batch",
                ));
            }
            self.prices.extend(keys.into_iter().cloned().zip(prices));
        }
        Ok(keys.iter().map(|key| self.prices[key]).collect())
    }
}
