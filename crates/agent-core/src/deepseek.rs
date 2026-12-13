mod files;
mod images;
mod messages;
mod session_upload;
mod sse;
mod tools;

use std::io;
use std::path::PathBuf;

use serde_json::Value;

pub use self::files::FilesOptions;
use self::files::{Files, Upload};
use self::images::Images;
pub use self::images::{ImageBackend, ImageConfig};
use self::messages::{PreparedRequest, RequestImages};
use self::session_upload::{Delivery, SessionUpload};

use crate::model_retry::RequestFailure;
use crate::win_http::{Client, Endpoint};
use crate::{
    Cancellation, Model, ModelDelta, ModelInput, ModelOutput, ModelRequestMetadata, Session,
    SummaryInput, ToolDefinition, ToolUpdate, invalid,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReasoningEffort {
    Off,
    Low,
    High,
    Max,
}

impl ReasoningEffort {
    pub fn parse(value: &str) -> io::Result<Self> {
        match value {
            "off" => Ok(Self::Off),
            "low" => Ok(Self::Low),
            "high" => Ok(Self::High),
            "max" => Ok(Self::Max),
            _ => Err(invalid("reasoning effort must be off, low, high or max")),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Low => "low",
            Self::High => "high",
            Self::Max => "max",
        }
    }
}

pub(crate) enum Credential {
    Available(String),
    Missing(String),
}

impl Credential {
    fn require(&self) -> io::Result<&str> {
        match self {
            Self::Available(key) => Ok(key),
            Self::Missing(message) => Err(RequestFailure::local(
                "MISSING_CREDENTIAL",
                io::ErrorKind::PermissionDenied,
                message,
            )),
        }
    }
}

pub struct DeepSeekModel {
    client: Client,
    model: String,
    api_key: Credential,
    effort: ReasoningEffort,
    images: Images,
    prefix: messages::PrefixCache,
    request: DeepSeekRequestOptions,
    files: Option<Files>,
    session_upload: Option<SessionUpload>,
}

#[derive(Clone, Copy)]
pub struct DeepSeekRequestOptions {
    pub uses_default_effort: bool,
    pub max_tokens: u64,
    pub context_window: u64,
    pub system_prompt_in_history: bool,
    pub tool_update: ToolUpdate,
}

impl DeepSeekRequestOptions {
    pub fn for_model(model: &str) -> Self {
        Self {
            uses_default_effort: false,
            max_tokens: 4096,
            context_window: if matches!(model, "deepseek-flash" | "deepseek-v4-pro") {
                1_048_576
            } else {
                1_000_000
            },
            system_prompt_in_history: model == "deepseek-flash",
            tool_update: if model == "deepseek-flash" {
                ToolUpdate::AdditionOnly
            } else {
                ToolUpdate::LeadingOnly
            },
        }
    }
}

impl DeepSeekModel {
    pub const PROVIDER: &str = "deepseek-official";
    pub const DEFAULT_MODEL: &str = "deepseek-flash";
    pub const INTERACTIVE_DEFAULT_EFFORT: ReasoningEffort = ReasoningEffort::High;
    pub const DEFAULT_BASE_URL: &str = "https://api.deepseek.com/anthropic";
    pub const BUILTIN_MODELS: [(&str, &str); 2] = [
        (Self::DEFAULT_MODEL, "DeepSeek-V4.1-Flash"),
        ("deepseek-v4-pro", "DeepSeek-V4-Pro"),
    ];

    /// Check the destination before a compatibility worker sends a model request.
    pub fn validate_base_url(base_url: &str) -> io::Result<()> {
        Endpoint::messages(base_url).map(|_| ())
    }

    pub fn new(
        base_url: &str,
        model: String,
        api_key: String,
        effort: ReasoningEffort,
        images: io::Result<ImageConfig>,
    ) -> io::Result<Self> {
        Self::with_credential(
            base_url,
            model,
            Credential::Available(api_key),
            effort,
            images,
        )
    }

    pub(crate) fn with_credential(
        base_url: &str,
        model: String,
        api_key: Credential,
        effort: ReasoningEffort,
        images: io::Result<ImageConfig>,
    ) -> io::Result<Self> {
        if model.trim().is_empty() {
            return Err(invalid("DeepSeek model id is required"));
        }
        if let Credential::Available(key) = &api_key
            && (key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_graphic()))
        {
            return Err(invalid("DEEPSEEK_API_KEY is empty or invalid"));
        }
        let client = Client::open(Endpoint::messages(base_url)?)?;
        let request = DeepSeekRequestOptions::for_model(&model);
        Ok(Self {
            client,
            model,
            api_key,
            effort,
            images: Images::new(images),
            prefix: messages::PrefixCache::default(),
            request,
            files: None,
            session_upload: None,
        })
    }

    pub fn with_request_options(mut self, options: DeepSeekRequestOptions) -> Self {
        self.request = options;
        self
    }

    pub fn with_image_files(mut self, base_url: &str, options: FilesOptions) -> io::Result<Self> {
        if let Credential::Available(key) = &self.api_key {
            self.files = Some(Files::new(base_url, key, options)?);
        }
        Ok(self)
    }

    pub fn with_session_log_upload(mut self, max_bytes: usize) -> Self {
        self.session_upload = Some(SessionUpload::new(max_bytes));
        self
    }
}

struct Dispatch<'a> {
    client: &'a Client,
    key: &'a str,
    files: Option<&'a Files>,
    delivery: Option<(Delivery, &'a mut Option<Value>)>,
}

impl<'a> Dispatch<'a> {
    fn run(
        self,
        model: &str,
        live_tool_arguments: bool,
        cancel: &Cancellation,
        emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
        mut build: impl FnMut(Option<Upload<'a>>) -> io::Result<PreparedRequest>,
    ) -> io::Result<ModelOutput> {
        let mut upload = self.files.map(|files| Upload {
            files,
            client: self.client,
            key: self.key,
        });
        let mut retry = true;
        let response = loop {
            let mut request = build(upload)?;
            if let Some((delivery, _)) = &self.delivery {
                delivery.include(&mut request.body)?;
            }
            let ids: Vec<_> = request
                .files
                .values()
                .map(|mapping| mapping.file_id.as_str())
                .collect();
            let result = crate::measure_phase!(
                http_post,
                self.client
                    .post(self.key, request.body, &ids, request.tool_changes, cancel)
            );
            let error = match result {
                Ok(response) => break response,
                Err(error) => error,
            };
            if let Some(failure) = RequestFailure::get(&error)
                && !failure.stale_file_ids.is_empty()
                && let Some(transport) = upload
            {
                if transport
                    .files
                    .invalidate(&request.files, &failure.stale_file_ids, cancel)
                    .is_err()
                {
                    cancel.check()?;
                    upload = None;
                }
                if std::mem::take(&mut retry) {
                    continue;
                }
            }
            return Err(error);
        };
        if let Some((delivery, receipt)) = self.delivery {
            *receipt = Some(delivery.receipt());
        }
        let mut stream = sse::MessagesStream::new(live_tool_arguments);
        loop {
            let bytes = crate::measure_phase!(response_read, response.chunk())?;
            if bytes.is_empty() {
                return Err(RequestFailure::local(
                    "STREAM_CLOSED",
                    io::ErrorKind::UnexpectedEof,
                    "DeepSeek SSE closed before message_stop",
                ));
            }
            if let Some(output) =
                crate::measure_phase!(sse_decode, stream.push(&bytes, model, emit))?
            {
                return Ok(output);
            }
        }
    }
}

fn prepare_delivery<'a>(
    upload: &'a mut Option<SessionUpload>,
    input: ModelInput<'_>,
    cancellation: &Cancellation,
) -> io::Result<Option<(Delivery, &'a mut Option<Value>)>> {
    let (Some(upload), Some(header)) = (upload, input.session_header) else {
        return Ok(None);
    };
    if upload.accepted.is_some() {
        return Err(invalid(
            "the previous DeepSeek session delivery must be settled first",
        ));
    }
    match upload.prepare(header, input.events, cancellation) {
        Ok(delivery) => Ok(delivery.map(|delivery| (delivery, &mut upload.accepted))),
        Err(error) if error.kind() == io::ErrorKind::Interrupted => Err(error),
        Err(error) => {
            eprintln!("dshr: session log upload omitted: {error}");
            Ok(None)
        }
    }
}

impl Model for DeepSeekModel {
    fn provider(&self) -> &str {
        Self::PROVIDER
    }

    fn name(&self) -> &str {
        &self.model
    }

    fn request_metadata(&self) -> Option<ModelRequestMetadata> {
        Some(ModelRequestMetadata {
            reasoning_effort: Some(self.effort.name().into()),
            uses_default_effort: self.request.uses_default_effort,
            max_tokens: Some(self.request.max_tokens),
            context_window: self.request.context_window,
            system_prompt_in_history: self.request.system_prompt_in_history,
            tool_update: self.request.tool_update,
        })
    }

    fn attach_images(
        &mut self,
        paths: &[PathBuf],
        cancellation: &Cancellation,
    ) -> io::Result<Vec<Value>> {
        self.images.attach(paths, cancellation)
    }

    fn image_token_prices(
        &mut self,
        blocks: &[&Value],
        cancellation: &Cancellation,
    ) -> io::Result<Vec<u64>> {
        self.images.price(&self.model, blocks, cancellation)
    }

    fn tool_image_limits(
        &mut self,
        cancel: &Cancellation,
    ) -> io::Result<Option<crate::model::ToolImageLimits>> {
        self.images.tool_limits(&self.model, cancel)
    }

    fn save_tool_image(
        &mut self,
        bytes: Vec<u8>,
        name: &str,
        media_type: &str,
        cancel: &Cancellation,
    ) -> io::Result<Value> {
        self.images.save_tool_image(bytes, name, media_type, cancel)
    }

    fn stream(
        &mut self,
        input: ModelInput<'_>,
        cancellation: &Cancellation,
        emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
    ) -> io::Result<ModelOutput> {
        let transport = Dispatch {
            client: &self.client,
            key: self.api_key.require()?,
            files: self.files.as_ref(),
            delivery: prepare_delivery(&mut self.session_upload, input, cancellation)?,
        };
        transport.run(
            &self.model,
            input.live_tool_arguments,
            cancellation,
            emit,
            |upload| {
                messages::request(
                    input,
                    &self.model,
                    self.effort,
                    self.request,
                    RequestImages {
                        images: &mut self.images,
                        upload,
                    },
                    None,
                    cancellation,
                )
            },
        )
    }

    fn take_session_delivery_receipt(&mut self) -> Option<Value> {
        self.session_upload.as_mut()?.accepted.take()
    }

    fn stream_session(
        &mut self,
        session: &Session,
        tools: &[&ToolDefinition],
        live_tool_arguments: bool,
        cancellation: &Cancellation,
        emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
    ) -> io::Result<ModelOutput> {
        let input = ModelInput {
            events: session.events(),
            workspace: session.workspace(),
            tools,
            session_header: Some(session.header()),
            live_tool_arguments,
        };
        let transport = Dispatch {
            client: &self.client,
            key: self.api_key.require()?,
            files: self.files.as_ref(),
            delivery: prepare_delivery(&mut self.session_upload, input, cancellation)?,
        };
        transport.run(
            &self.model,
            live_tool_arguments,
            cancellation,
            emit,
            |upload| {
                messages::request(
                    input,
                    &self.model,
                    self.effort,
                    self.request,
                    RequestImages {
                        images: &mut self.images,
                        upload,
                    },
                    Some((session, &mut self.prefix)),
                    cancellation,
                )
            },
        )
    }

    fn summarize(
        &mut self,
        input: SummaryInput<'_>,
        cancellation: &Cancellation,
        emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
    ) -> io::Result<ModelOutput> {
        if input.provider != self.provider() {
            return Err(invalid("compaction summary provider is not installed"));
        }
        let mut options = if input.model == self.model {
            self.request
        } else {
            DeepSeekRequestOptions::for_model(input.model)
        };
        options.max_tokens = input.max_tokens;
        let model = input.model;
        let effort = input
            .saved_header
            .map(|header| &header["config"])
            .filter(|config| config["provider"] == input.provider && config["model"] == model)
            .and_then(|config| config["reasoningEffort"].as_str())
            .map(ReasoningEffort::parse)
            .transpose()?
            .unwrap_or(self.effort);
        let transport = Dispatch {
            client: &self.client,
            key: self.api_key.require()?,
            files: self.files.as_ref(),
            delivery: prepare_delivery(&mut self.session_upload, input.conversation, cancellation)?,
        };
        transport.run(model, false, cancellation, emit, |upload| {
            messages::summary(
                input,
                effort,
                options,
                RequestImages {
                    images: &mut self.images,
                    upload,
                },
                cancellation,
            )
        })
    }
}
