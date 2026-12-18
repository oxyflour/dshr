use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    thread,
};

use dshr_agent_core::{Cancellation, SubmittedContent, SubmittedPrompt, new_id};
use dshr_plugin_host::UpstreamAttachments;
use gpui::{
    ClipboardEntry, Context, EntityInputHandler, Image, ImageFormat, PathPromptOptions, Window,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{Conversation, composer_references::ComposerText, copy_io_error};

type Scope = (PathBuf, String);

#[derive(Default)]
pub(super) struct ComposerAttachments {
    drafts: HashMap<Scope, ComposerDraft>,
    next_id: usize,
    pub(super) choosing: bool,
}

#[derive(Default)]
struct ComposerDraft {
    text: ComposerText,
    attachments: Vec<DraftAttachment>,
}

pub(super) struct NativeDraft {
    text: ComposerText,
    attachments: Vec<DraftAttachment>,
}

pub(super) struct InitialSubmission {
    pub(super) draft: NativeDraft,
    pub(super) echo: Option<Value>,
}

impl InitialSubmission {
    pub(super) fn new(draft: NativeDraft, request_id: String) -> Self {
        let echo = draft.submission_echo(&request_id, "transcript");
        Self { draft, echo }
    }

    pub(super) fn image_name(&self, id: &str) -> Option<&str> {
        self.draft.image_name(id)
    }
}

impl NativeDraft {
    pub(super) fn submission_echo(&self, request_id: &str, placement: &str) -> Option<Value> {
        let text = self.text.serialized();
        let attachments: Vec<_> = self
            .attachments
            .iter()
            .filter_map(|row| {
                let DraftState::Ready(staged) = &row.state else {
                    return None;
                };
                match &staged.content {
                    SubmittedContent::Image { attachment } => {
                        let id = attachment["attachmentId"].as_str()?;
                        let mut image =
                            json!({"name":row.name, "previewUrl":format!("dshr-tool-image:{id}")});
                        for key in ["width", "height"] {
                            if let Some(value) = attachment[key].as_u64() {
                                image[key] = value.into();
                            }
                        }
                        Some(json!({"type":"image", "value":image}))
                    }
                    SubmittedContent::File { attachment } => Some(json!({"type":"file",
                    "value":{"name":row.name, "bytes":attachment["bytes"]}})),
                    SubmittedContent::Text { .. } => None,
                }
            })
            .collect();
        (!text.trim().is_empty() || !attachments.is_empty()).then(|| {
            let time = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok());
            json!({"requestId":request_id, "placement":placement, "text":text,
                "time":time, "attachments":attachments})
        })
    }

    pub(super) fn image_name(&self, id: &str) -> Option<&str> {
        self.attachments.iter().find_map(|row| {
            let DraftState::Ready(staged) = &row.state else {
                return None;
            };
            match &staged.content {
                SubmittedContent::Image { attachment } if attachment["attachmentId"] == id => {
                    Some(row.name.as_str())
                }
                _ => None,
            }
        })
    }
}

struct DraftAttachment {
    id: usize,
    name: String,
    state: DraftState,
}

enum DraftState {
    Uploading {
        source: Source,
        cancel: Cancellation,
    },
    Failed {
        source: Source,
        message: String,
    },
    Ready(StagedAttachment),
}

#[derive(Clone)]
enum Source {
    File(PathBuf),
    Clipboard(Arc<Image>),
    Recovered(String, Arc<StagedAttachment>),
}

struct Upload {
    id: usize,
    source: Source,
    cancel: Cancellation,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct StagedAttachment {
    content: SubmittedContent,
    image_budget: Option<ImageBudget>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct ImageBudget {
    source_bytes: u64,
    max_count: u64,
    max_bytes: u64,
}

impl ComposerAttachments {
    fn recovery_path(home: &Path, scope: &Scope) -> PathBuf {
        let mut key = Sha256::new();
        key.update(scope.0.as_os_str().as_encoded_bytes());
        key.update([0]);
        key.update(scope.1.as_bytes());
        home.join("draft-attachments/v1")
            .join(format!("{:x}.json", key.finalize()))
    }

    fn checkpoint(&self, home: &Path, scope: &Scope) -> io::Result<()> {
        let path = Self::recovery_path(home, scope);
        let rows = self.rows(scope);
        if rows.is_empty() {
            return match fs::remove_file(path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                result => result,
            };
        }
        // Incomplete uploads leave a loss marker, never a path to reopen or clipboard data.
        let refs: Vec<_> = rows
            .iter()
            .map(|row| {
                let staged = match &row.state {
                    DraftState::Ready(staged) => staged,
                    DraftState::Uploading {
                        source: Source::Recovered(_, staged),
                        ..
                    }
                    | DraftState::Failed {
                        source: Source::Recovered(_, staged),
                        ..
                    } => staged.as_ref(),
                    _ => return None,
                };
                Some((&row.name, staged))
            })
            .collect();
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut temp, &refs)?;
        temp.as_file().sync_all()?;
        temp.persist(path).map_err(|e| e.error)?;
        Ok(())
    }

    fn recover(home: &Path, scope: &Scope) -> io::Result<Vec<Option<(String, StagedAttachment)>>> {
        match fs::File::open(Self::recovery_path(home, scope)) {
            Ok(file) => Ok(serde_json::from_reader(io::BufReader::new(file))?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    fn rows(&self, scope: &Scope) -> &[DraftAttachment] {
        self.drafts
            .get(scope)
            .map_or(&[], |draft| &draft.attachments)
    }

    fn clear_empty(&mut self, scope: &Scope) {
        if self
            .drafts
            .get(scope)
            .is_some_and(|draft| draft.text.is_empty() && draft.attachments.is_empty())
        {
            self.drafts.remove(scope);
        }
    }
}

impl Drop for ComposerAttachments {
    fn drop(&mut self) {
        for draft in self.drafts.values() {
            for item in &draft.attachments {
                item.cancel();
            }
        }
    }
}

impl DraftAttachment {
    fn upload(&mut self, source: Source) -> Upload {
        let cancel = Cancellation::default();
        self.state = DraftState::Uploading {
            source: source.clone(),
            cancel: cancel.clone(),
        };
        Upload {
            id: self.id,
            source,
            cancel,
        }
    }

    fn cancel(&self) {
        if let DraftState::Uploading { cancel, .. } = &self.state {
            cancel.cancel();
        }
    }
}

impl Source {
    fn name(&self) -> String {
        match self {
            Self::Recovered(name, _) => name.clone(),
            Self::File(path) => path
                .file_name()
                .map_or_else(|| "文件".into(), |name| name.to_string_lossy().into_owned()),
            Self::Clipboard(image) => {
                let suffix = match image.format {
                    ImageFormat::Png => "png",
                    ImageFormat::Jpeg => "jpg",
                    ImageFormat::Webp => "webp",
                    ImageFormat::Gif => "gif",
                    ImageFormat::Svg => "svg",
                    ImageFormat::Bmp => "bmp",
                    ImageFormat::Tiff => "tiff",
                };
                format!("剪贴板.{suffix}")
            }
        }
    }

    async fn stage(
        &self,
        worker: &UpstreamAttachments,
        cancel: &Cancellation,
    ) -> io::Result<StagedAttachment> {
        cancel.check()?;
        let result = match self {
            Self::Recovered(..) => return Err(io::Error::other("恢复附件不使用上传服务。")),
            Self::File(path) => {
                if !fs::metadata(path)?.is_file() {
                    return Err(io::Error::other("只能添加普通文件。"));
                }
                worker.stage(path, || cancel.check()).await?
            }
            Self::Clipboard(image) => {
                let temporary = tempfile::tempdir()?;
                let path = temporary.path().join(self.name());
                fs::write(&path, &image.bytes)?;
                worker.stage(&path, || cancel.check()).await?
            }
        };
        if let Some(reason) = result["error"].as_str() {
            let message = match reason {
                "INVALID_IMAGE" | "IMAGE_TYPE_MISMATCH" => "无法读取图片。",
                "UNSUPPORTED_IMAGE_TYPE" => "不支持此图片格式。",
                "IMAGE_TOO_LARGE" | "IMAGES_TOO_LARGE" => "图片文件过大。",
                "IMAGE_TOO_MANY_PIXELS" | "IMAGE_DIMENSION_TOO_LARGE" => "图片尺寸过大。",
                "TOO_MANY_IMAGES" => "图片数量超过限制。",
                _ => "无法保存附件。",
            };
            return Err(io::Error::other(message));
        }
        Ok(serde_json::from_value(result)?)
    }
}

impl Conversation {
    pub(super) fn composer_scope(&self) -> Option<Scope> {
        Some((
            self.workspace.as_ref().ok()?.clone(),
            self.session.as_ref().ok()?.clone(),
        ))
    }

    pub(super) fn save_composer_text(&mut self, cx: &mut Context<Self>) {
        if let Some(scope) = self.composer_scope() {
            let text = self.composer_draft(cx);
            if let Some(draft) = self.attachments.drafts.get_mut(&scope) {
                draft.text = text;
                self.attachments.clear_empty(&scope);
            } else if !text.is_empty() {
                self.attachments.drafts.entry(scope).or_default().text = text;
            }
        }
    }

    fn checkpoint_attachments(&mut self, scope: &Scope) {
        if let Ok(home) = &self.data_home
            && let Err(error) = self.attachments.checkpoint(home, scope)
        {
            self.status = Some(format!("无法更新草稿附件恢复记录：{error}"));
        }
    }

    pub(super) fn restore_composer_text(&mut self, cx: &mut Context<Self>) {
        if let Some(scope) = self.composer_scope()
            && self.attachments.rows(&scope).is_empty()
            && let Ok(home) = &self.data_home
        {
            match ComposerAttachments::recover(home, &scope) {
                Ok(refs) if !refs.is_empty() => {
                    if refs.iter().any(Option::is_none) {
                        self.status = Some("上次退出时部分附件未完成暂存，请重新添加。".into());
                    }
                    let sources = refs
                        .into_iter()
                        .flatten()
                        .map(|(name, staged)| Source::Recovered(name, Arc::new(staged)));
                    self.add_attachment_sources(scope.clone(), sources, cx);
                    if self.attachments.rows(&scope).is_empty() {
                        self.checkpoint_attachments(&scope);
                    }
                }
                Err(error) => self.status = Some(format!("无法恢复草稿附件，请重新添加：{error}")),
                _ => {}
            }
        }
        let text = self
            .composer_scope()
            .and_then(|scope| self.attachments.drafts.get(&scope))
            .map(|draft| draft.text.clone())
            .unwrap_or_default();
        let display = text.text().to_owned();
        self.composer_text = text;
        self.composer
            .update(cx, |input, cx| input.set_text(display, cx));
    }

    fn draft_rows(&self) -> &[DraftAttachment] {
        self.composer_scope()
            .map_or(&[], |scope| self.attachments.rows(&scope))
    }

    pub(super) fn draft_attachment_ids(&self) -> Vec<usize> {
        self.draft_rows().iter().map(|row| row.id).collect()
    }

    pub(super) fn has_draft_attachments(&self) -> bool {
        !self.draft_rows().is_empty()
    }

    pub(super) fn draft_uploads_pending(&self) -> bool {
        self.draft_rows()
            .iter()
            .any(|row| !matches!(row.state, DraftState::Ready(_)))
    }

    pub(super) fn submit_attachments(&self, text: &str) -> io::Result<Option<SubmittedPrompt>> {
        let rows = self.draft_rows();
        if rows.is_empty() {
            return Ok(None);
        }
        let mut content = Vec::with_capacity(rows.len() + 1);
        let mut count = 0;
        let mut bytes = 0u64;
        let mut max_count = u64::MAX;
        let mut max_bytes = u64::MAX;
        for row in rows {
            let staged = match &row.state {
                DraftState::Ready(staged) => staged,
                DraftState::Uploading { .. } => {
                    return Err(io::Error::other("请等待附件上传完成。"));
                }
                DraftState::Failed { message, .. } => {
                    return Err(io::Error::other(format!("{}：{message}", row.name)));
                }
            };
            if let Some(budget) = &staged.image_budget {
                count += 1;
                bytes = bytes.saturating_add(budget.source_bytes);
                max_count = max_count.min(budget.max_count);
                max_bytes = max_bytes.min(budget.max_bytes);
            }
            content.push(staged.content.clone());
        }
        if count > max_count || bytes > max_bytes {
            return Err(io::Error::other(
                "图片总数或总大小超过限制，请移除部分图片。",
            ));
        }
        if !text.is_empty() {
            content.push(SubmittedContent::Text {
                text: text.to_owned(),
            });
        }
        Ok(Some(SubmittedPrompt {
            request_id: new_id()?,
            client_time_zone: None,
            content,
        }))
    }

    pub(super) fn take_native_draft(&mut self, text: String, cx: &Context<Self>) -> NativeDraft {
        let mut draft = self.composer_draft(cx);
        if draft.serialized() != text {
            draft = ComposerText::default();
            draft.reconcile(&text);
        }
        let attachments = self
            .composer_scope()
            .and_then(|scope| self.attachments.drafts.remove(&scope))
            .map_or_else(Vec::new, |draft| draft.attachments);
        if !attachments.is_empty()
            && let Some(scope) = self.composer_scope()
        {
            self.checkpoint_attachments(&scope);
        }
        NativeDraft {
            text: draft,
            attachments,
        }
    }

    pub(super) fn restore_native_drafts(
        &mut self,
        drafts: Vec<NativeDraft>,
        cx: &mut Context<Self>,
    ) {
        if let Some(scope) = self.composer_scope() {
            self.restore_native_drafts_for(&scope, drafts, cx);
        }
    }

    pub(super) fn restore_native_drafts_for(
        &mut self,
        scope: &Scope,
        drafts: Vec<NativeDraft>,
        cx: &mut Context<Self>,
    ) {
        if drafts.is_empty() {
            return;
        }
        let selected = self.is_turn_scope(scope);
        if selected {
            self.save_composer_text(cx);
        }
        let mut text = ComposerText::default();
        let mut attachments = Vec::new();
        for draft in drafts {
            text.append(draft.text);
            attachments.extend(draft.attachments);
        }
        let current = self.attachments.drafts.entry(scope.clone()).or_default();
        if !attachments.is_empty() {
            attachments.append(&mut current.attachments);
            current.attachments = attachments;
        }
        if !text.is_empty() {
            text.append(std::mem::take(&mut current.text));
            current.text = text;
            if selected {
                self.restore_composer_text(cx);
            }
        }
        self.attachments.clear_empty(scope);
        self.checkpoint_attachments(scope);
    }

    pub(super) fn accepts_attachments(&self) -> bool {
        !self.is_archived()
            && !self.closing
            && !self.loading
            && !self.choosing_workspace
            && !self.attachments.choosing
    }

    pub(super) fn choose_attachments(&mut self, cx: &mut Context<Self>) {
        let Some(scope) = self.composer_scope().filter(|_| self.accepts_attachments()) else {
            return;
        };
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("添加文件".into()),
        });
        self.attachments.choosing = true;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let paths = paths.await;
            let _ = view.update(cx, |this, cx| {
                this.attachments.choosing = false;
                if !this.closing {
                    match paths {
                        Ok(Ok(Some(paths))) => this.add_attachment_sources(
                            scope,
                            paths.into_iter().map(Source::File),
                            cx,
                        ),
                        Ok(Err(error)) => this.status = Some(error.to_string()),
                        _ => (),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn drop_attachments(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if let Some(scope) = self.composer_scope().filter(|_| self.accepts_attachments()) {
            self.add_attachment_sources(scope, paths.iter().cloned().map(Source::File), cx);
        }
    }

    pub(super) fn paste_with_attachments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(scope) = self.composer_scope().filter(|_| self.accepts_attachments()) else {
            return;
        };
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        if let Some(text) = item.text().filter(|text| !text.is_empty()) {
            let text = text.replace("\r\n", "\n").replace('\r', "\n");
            self.normalize_reference_selection(window, cx);
            self.composer.update(cx, |input, cx| {
                input.replace_text_in_range(None, &text, window, cx)
            });
        } else {
            let images = item.into_entries().filter_map(|entry| match entry {
                ClipboardEntry::Image(image) => Some(Source::Clipboard(Arc::new(image))),
                ClipboardEntry::String(_) => None,
            });
            self.add_attachment_sources(scope, images, cx);
        }
    }

    fn add_attachment_sources(
        &mut self,
        scope: Scope,
        sources: impl IntoIterator<Item = Source>,
        cx: &mut Context<Self>,
    ) {
        let mut jobs = Vec::new();
        for source in sources {
            let id = self.attachments.next_id;
            self.attachments.next_id += 1;
            let name = source.name();
            let cancel = Cancellation::default();
            let state = DraftState::Uploading {
                source: source.clone(),
                cancel: cancel.clone(),
            };
            let draft = self.attachments.drafts.entry(scope.clone()).or_default();
            draft.attachments.push(DraftAttachment { id, name, state });
            jobs.push(Upload { id, source, cancel });
        }
        if !jobs.is_empty() {
            self.checkpoint_attachments(&scope);
            self.run_uploads(scope, jobs, cx);
        }
    }

    pub(super) fn retry_attachment(&mut self, scope: Scope, id: usize, cx: &mut Context<Self>) {
        let Some(row) = self
            .attachments
            .drafts
            .get_mut(&scope)
            .and_then(|draft| draft.attachments.iter_mut().find(|row| row.id == id))
        else {
            return;
        };
        let DraftState::Failed { source, .. } = &row.state else {
            return;
        };
        let job = row.upload(source.clone());
        self.run_uploads(scope, vec![job], cx);
    }

    pub(super) fn remove_attachment(&mut self, scope: &Scope, id: usize, cx: &mut Context<Self>) {
        if let Some(draft) = self.attachments.drafts.get_mut(scope)
            && let Some(index) = draft.attachments.iter().position(|row| row.id == id)
        {
            draft.attachments.remove(index).cancel();
            self.attachments.clear_empty(scope);
            self.checkpoint_attachments(scope);
            cx.notify();
        }
    }

    fn run_uploads(&mut self, scope: Scope, jobs: Vec<Upload>, cx: &mut Context<Self>) {
        let home = self.data_home.as_ref().map_err(copy_io_error).cloned();
        let identities: Vec<_> = jobs.iter().map(|job| job.id).collect();
        let (sender, receiver) = async_channel::unbounded();
        let thread = thread::Builder::new()
            .name("dshr-draft-uploads".into())
            .spawn(move || upload_batch(home, jobs, sender));
        if let Err(error) = thread {
            for id in identities {
                self.finish_upload(&scope, id, Err(io::Error::other(error.to_string())));
            }
        } else {
            cx.spawn(async move |view, cx| {
                while let Ok((id, result)) = receiver.recv().await {
                    if view
                        .update(cx, |this, cx| {
                            this.finish_upload(&scope, id, result);
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        cx.notify();
    }

    fn finish_upload(&mut self, scope: &Scope, id: usize, result: io::Result<StagedAttachment>) {
        let Some(row) = self
            .attachments
            .drafts
            .get_mut(scope)
            .and_then(|draft| draft.attachments.iter_mut().find(|row| row.id == id))
        else {
            return;
        };
        let DraftState::Uploading { source, .. } = &row.state else {
            return;
        };
        row.state = match result {
            Ok(staged) => DraftState::Ready(staged),
            Err(error) => DraftState::Failed {
                source: source.clone(),
                message: error.to_string(),
            },
        };
        self.checkpoint_attachments(scope);
    }

    pub(super) fn hosted_attachments(&self) -> (Vec<Value>, serde_json::Map<String, Value>) {
        let mut uploads = serde_json::Map::new();
        let attachments = self
            .draft_rows()
            .iter()
            .map(|row| {
                let (kind, bytes, upload) = match &row.state {
                    DraftState::Uploading { .. } => ("file", 0, json!({"status":"uploading"})),
                    DraftState::Failed { message, .. } => {
                        ("file", 0, json!({"status":"error", "reason":message}))
                    }
                    DraftState::Ready(staged) => match &staged.content {
                        SubmittedContent::Image { attachment } => (
                            "image",
                            attachment["bytes"].as_u64().unwrap_or_default(),
                            json!({"status":"ready"}),
                        ),
                        SubmittedContent::File { attachment } => (
                            "file",
                            attachment["bytes"].as_u64().unwrap_or_default(),
                            json!({"status":"ready"}),
                        ),
                        SubmittedContent::Text { .. } => ("file", 0, json!({"status":"ready"})),
                    },
                };
                let id = row.id.to_string();
                uploads.insert(id.clone(), upload);
                json!({"id":id, "kind":kind, "file":{"name":row.name, "size":bytes},
                "previewUrl": (kind == "image").then(|| format!("dshr-attachment:{id}"))})
            })
            .collect();
        (attachments, uploads)
    }

    pub(super) fn hosted_attachment_image(&self, source: &str) -> Option<PathBuf> {
        let id = source
            .strip_prefix("dshr-attachment:")?
            .parse::<usize>()
            .ok()?;
        let row = self.draft_rows().iter().find(|row| row.id == id)?;
        let DraftState::Ready(staged) = &row.state else {
            return None;
        };
        let SubmittedContent::Image { attachment } = &staged.content else {
            return None;
        };
        thumbnail_path(
            self.data_home.as_ref().ok()?,
            attachment["attachmentId"].as_str()?,
        )
    }
}

pub(super) fn file_metadata(name: &str, bytes: u64) -> String {
    let size = if bytes < 1024 {
        format!("{bytes}B")
    } else {
        let mut value = bytes as f64 / 1024.;
        let mut unit = "KB";
        for next in ["MB", "GB", "TB"] {
            if value < 1024. {
                break;
            }
            value /= 1024.;
            unit = next;
        }
        format!("{value:.1}{unit}")
    };
    match name.rsplit_once('.') {
        Some((_, extension)) if !extension.is_empty() => {
            let extension: String = extension.to_uppercase().chars().take(8).collect();
            format!("{extension} {size}")
        }
        _ => size,
    }
}

pub(super) fn thumbnail_path(home: &Path, attachment_id: &str) -> Option<PathBuf> {
    let digest = attachment_id.strip_prefix("sha256:")?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    Some(
        home.join("attachments/v1/objects")
            .join(&digest[..2])
            .join(digest),
    )
}

fn upload_batch(
    home: io::Result<PathBuf>,
    jobs: Vec<Upload>,
    sender: async_channel::Sender<(usize, io::Result<StagedAttachment>)>,
) {
    let setup = home.and_then(|home| {
        let executable = crate::compatibility_host::desktop_installation()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        Ok((home, executable, runtime))
    });
    let (home, executable, runtime) = match setup {
        Ok(setup) => setup,
        Err(error) => {
            for job in jobs {
                let _ = sender.send_blocking((job.id, Err(io::Error::other(error.to_string()))));
            }
            return;
        }
    };
    runtime.block_on(async move {
        let settings = json!({"dshHome": home});
        let provider = json!({});
        let mut worker = None;
        for job in jobs {
            if job.cancel.is_cancelled() {
                continue;
            }
            let result = async {
                if let Source::Recovered(_, staged) = &job.source {
                    staged
                        .content
                        .verify_staged_attachment(&home, &job.cancel)
                        .map_err(|_| io::Error::other("草稿附件缺失或损坏，请重新添加。"))?;
                    return Ok(staged.as_ref().clone());
                }
                if worker.is_none() {
                    worker = Some(
                        UpstreamAttachments::open_desktop(&executable, &settings, &provider)
                            .await?
                            .0,
                    );
                }
                job.source
                    .stage(
                        worker.as_ref().expect("attachment worker started"),
                        &job.cancel,
                    )
                    .await
            }
            .await;
            if result.as_ref().is_err_and(|error| {
                matches!(
                    error.kind(),
                    io::ErrorKind::BrokenPipe
                        | io::ErrorKind::NotConnected
                        | io::ErrorKind::TimedOut
                )
            }) && let Some(inactive) = worker.take()
            {
                inactive.close().await;
            }
            if !job.cancel.is_cancelled() && sender.send((job.id, result)).await.is_err() {
                break;
            }
        }
        if let Some(worker) = worker {
            worker.close().await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use dshr_agent_core::{
        InteractiveSessions, InteractiveTurn, TurnOutcome, run_interactive_turn,
    };

    #[test]
    #[ignore = "subprocess fixture for abrupt exit after staging"]
    fn checkpoint_before_exit() -> io::Result<()> {
        let home = std::env::current_dir()?;
        let input = home.join("fixture-staged.json");
        if !input.is_file() {
            return Ok(());
        }
        let staged: Vec<StagedAttachment> = serde_json::from_slice(&fs::read(input)?)?;
        let scope = (home.join("workspace"), "owner".into());
        let mut state = ComposerAttachments::default();
        for (id, staged) in staged.into_iter().enumerate() {
            state
                .drafts
                .entry(scope.clone())
                .or_default()
                .attachments
                .push(DraftAttachment {
                    id,
                    name: format!("item-{id}"),
                    state: DraftState::Ready(staged),
                });
            state.checkpoint(&home, &scope)?;
        }
        state
            .drafts
            .get_mut(&scope)
            .unwrap()
            .attachments
            .push(DraftAttachment {
                id: 2,
                name: "pending".into(),
                state: DraftState::Uploading {
                    source: Source::File(home.join("never-reopen.txt")),
                    cancel: Cancellation::default(),
                },
            });
        state.checkpoint(&home, &scope)?;
        std::process::exit(86);
    }

    fn verify_crash_recovery(
        home: &Path,
        file: &StagedAttachment,
        image: &StagedAttachment,
    ) -> io::Result<()> {
        fs::write(
            home.join("fixture-staged.json"),
            serde_json::to_vec(&[file, image])?,
        )?;
        crate::compatibility_host::run_attachment_exit_fixture(home)?;
        let scope = (home.join("workspace"), "owner".to_string());
        let recover = ComposerAttachments::recover;
        assert!(recover(home, &(scope.0.clone(), "neighbor".into()))?.is_empty());
        assert!(recover(home, &(home.join("other"), scope.1.clone()))?.is_empty());
        let mut refs = recover(home, &scope)?;
        assert_eq!(refs.len(), 3);
        assert!(refs.pop().unwrap().is_none());
        let jobs = refs
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(id, (name, staged))| Upload {
                id,
                source: Source::Recovered(name, Arc::new(staged)),
                cancel: Cancellation::default(),
            })
            .collect();
        let (send, recv) = async_channel::unbounded();
        upload_batch(Ok(home.to_owned()), jobs, send);
        for (index, expected) in [file, image].into_iter().enumerate() {
            let (id, actual) = recv.recv_blocking().unwrap();
            assert_eq!(id, index);
            assert_eq!(
                serde_json::to_value(actual?)?,
                serde_json::to_value(expected)?
            );
        }
        let mut corrupt = file.clone();
        let SubmittedContent::File { attachment } = &mut corrupt.content else {
            unreachable!()
        };
        attachment["bytes"] = json!(1);
        assert!(
            corrupt
                .content
                .verify_staged_attachment(home, &Cancellation::default())
                .is_err()
        );
        let mut missing = image.clone();
        let SubmittedContent::Image { attachment } = &mut missing.content else {
            unreachable!()
        };
        attachment["attachmentId"] = json!(format!("sha256:{}", "0".repeat(64)));
        assert!(
            missing
                .content
                .verify_staged_attachment(home, &Cancellation::default())
                .is_err()
        );
        ComposerAttachments::default().checkpoint(home, &scope)?;
        assert!(recover(home, &scope)?.is_empty());
        Ok(())
    }

    #[test]
    #[ignore = "requires the locked official Windows Desktop install"]
    fn installed_native_attachments_stage_cancel_and_submit_in_picker_order() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("data");
        let workspace = root.path().join("workspace");
        fs::create_dir_all(&workspace)?;
        let file = workspace.join("workspace-notes.txt");
        fs::write(&file, "Native picker notes.\n")?;
        let invalid_image = workspace.join("invalid.png");
        fs::write(&invalid_image, "not a PNG")?;
        let gif = workspace.join("workspace-image.gif");
        let gif_bytes = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff\x21\xf9\x04\x01\x00\x00\x00\x00\x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x44\x01\x00\x3b";
        fs::write(&gif, gif_bytes)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let executable = crate::compatibility_host::desktop_installation()?;
        let cancel = Cancellation::default();
        let (file, image) = runtime.block_on(async {
            let (worker, _) = UpstreamAttachments::open_desktop(
                &executable,
                &json!({"dshHome": home}),
                &json!({}),
            )
            .await?;
            let mut checkpoints = 0;
            let rejected = worker
                .stage(&file, || {
                    checkpoints += 1;
                    if checkpoints == 2 {
                        return Err(io::Error::other("fixture attachment cancellation"));
                    }
                    Ok(())
                })
                .await
                .expect_err("the worker must honor cancellation");
            assert!(
                rejected
                    .to_string()
                    .contains("fixture attachment cancellation")
            );
            let failure = Source::File(invalid_image)
                .stage(&worker, &cancel)
                .await
                .err()
                .expect("broken PNG is rejected");
            assert_eq!(failure.to_string(), "无法读取图片。");
            let file = Source::File(file).stage(&worker, &cancel).await?;
            let image = Source::File(gif).stage(&worker, &cancel).await?;
            assert_eq!(
                image.image_budget.as_ref().unwrap().source_bytes,
                gif_bytes.len() as u64
            );
            let clipboard = Source::Clipboard(Arc::new(Image::from_bytes(
                ImageFormat::Gif,
                gif_bytes.to_vec(),
            )))
            .stage(&worker, &cancel)
            .await?;
            let SubmittedContent::Image { attachment } = clipboard.content else {
                return Err(io::Error::other("expected a clipboard image"));
            };
            assert_eq!(attachment["name"], "剪贴板.gif");
            worker.close().await;
            Ok::<_, io::Error>((file, image))
        })?;
        verify_crash_recovery(&home, &file, &image)?;
        let parts = vec![
            file.content,
            image.content,
            SubmittedContent::Text {
                text: "Picker order".into(),
            },
        ];
        let [
            SubmittedContent::File { attachment: file },
            SubmittedContent::Image { attachment: image },
            _,
        ] = parts.as_slice()
        else {
            return Err(io::Error::other("staged file and image types"));
        };
        let id = file["attachmentId"]
            .as_str()
            .unwrap()
            .strip_prefix("sha256:")
            .unwrap();
        let file = home
            .join("attachments/v1/files")
            .join(&id[..2])
            .join(id)
            .join("workspace-notes.txt");
        assert_eq!(fs::read_to_string(file)?, "Native picker notes.\n");
        assert!(
            thumbnail_path(&home, image["attachmentId"].as_str().unwrap())
                .unwrap()
                .is_file()
        );
        let mut draft_text = ComposerText::default();
        draft_text.reconcile("Picker order");
        let pending = InitialSubmission::new(
            NativeDraft {
                text: draft_text,
                attachments: [
                    ("workspace-notes.txt", &parts[0]),
                    ("workspace-image.gif", &parts[1]),
                ]
                .into_iter()
                .enumerate()
                .map(|(id, (name, content))| DraftAttachment {
                    id,
                    name: name.to_owned(),
                    state: DraftState::Ready(StagedAttachment {
                        content: content.clone(),
                        image_budget: None,
                    }),
                })
                .collect(),
            },
            "native-picker".into(),
        );
        let echo = pending.echo.as_ref().unwrap();
        assert_eq!(
            echo["attachments"][0]["value"]["name"],
            "workspace-notes.txt"
        );
        assert_eq!(echo["attachments"][0]["value"]["bytes"], 21);
        let image_id = image["attachmentId"].as_str().unwrap();
        assert_eq!(
            echo["attachments"][1]["value"]["previewUrl"],
            format!("dshr-tool-image:{image_id}")
        );
        assert_eq!(pending.image_name(image_id), Some("workspace-image.gif"));
        assert!(pending.image_name("sha256:unowned").is_none());
        let durable_content = serde_json::to_value(&parts)?;
        let script = root.path().join("model.json");
        fs::write(&script, r#"[{"text":["Native picker accepted."]}]"#)?;
        let sessions = home.join("sessions");
        let outcome = run_interactive_turn(
            InteractiveTurn {
                data_dir: sessions.clone(),
                dsh_home: home,
                workspace: workspace.clone(),
                session_id: "native-attachments".into(),
                prompt: "Picker order".into(),
                submitted_prompt: Some(SubmittedPrompt {
                    request_id: "native-picker".into(),
                    client_time_zone: None,
                    content: parts,
                }),
                model: None,
                default_model: None,
                default_permission: None,
                input: None,
                managed_provider_home: None,
                desktop_image_runtime: Some(executable),
                scripted_model: Some(script),
                allowed_tools: Default::default(),
            },
            &cancel,
            &mut |_| Ok(()),
            None,
        )?;
        assert_eq!(outcome, TurnOutcome::Completed);
        let log =
            InteractiveSessions::open(&sessions)?.history(&workspace, "native-attachments")?;
        let user = log
            .surface
            .iter()
            .find(|event| event["type"] == "user/message")
            .expect("submitted user message");
        assert_eq!(user["data"]["content"], durable_content);
        Ok(())
    }
}
