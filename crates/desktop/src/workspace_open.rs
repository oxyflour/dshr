use std::{
    collections::HashMap,
    fs,
    io::{self, Write},
    path::Path,
    sync::Arc,
};

use dshr_agent_core::Cancellation;
use gpui::{
    AnyElement, App, Context, Div, Image, ImageFormat, ImageSource, KeyBinding, MouseButton,
    SharedString, div, prelude::*,
};
use reqwest::header;
use serde::Deserialize;
use serde_json::json;
use url::Url;

use super::{Conversation, TurnScope, session_export::authenticated_host};
use rok_ui::prelude::{Button, ContextMenu, DropdownMenu, IconName, Menu, MenuItem};

gpui::actions!(dshr_open_in_app, [OpenWorkspaceInApp]);

const PREFERENCE: &str = "open-in-app-choice.json";
const CATALOG: &str = "/open-in-app/apps";
const OPEN: &str = "/open-in-app/open";

#[derive(Default)]
pub(super) struct WorkspaceOpen {
    directory_apps: Option<Vec<String>>,
    preferred: Option<String>,
    busy: bool,
    failed_catalog_scope: Option<TurnScope>,
    icons_loaded: bool,
    icon_request: Option<Cancellation>,
    icons: HashMap<String, Arc<Image>>,
    last_hosted_launch: Option<String>,
}

impl WorkspaceOpen {
    pub(super) fn clear_catalog(&mut self) {
        self.directory_apps = None;
        self.failed_catalog_scope = None;
        self.icons_loaded = false;
        if let Some(request) = self.icon_request.take() {
            request.cancel();
        }
        self.icons.clear();
        self.last_hosted_launch = None;
    }

    pub(super) fn snapshot(&self, enabled: bool) -> serde_json::Value {
        json!({
            "enabled": enabled,
            "apps": self.directory_apps.as_deref().unwrap_or_default(),
            "preferred": self.preferred,
            "icons": self.icons.keys().collect::<std::collections::BTreeSet<_>>(),
        })
    }

    pub(super) fn app_icon(&self, source: &str) -> Option<ImageSource> {
        let id = source.strip_prefix("dshr-open-in-app:")?;
        self.icons.get(id).cloned().map(ImageSource::Image)
    }
}

pub(super) fn bind_keys(app: &mut App) {
    app.bind_keys([KeyBinding::new(
        "secondary-alt-o",
        OpenWorkspaceInApp,
        Some("DshrConversation && !HostedShortcuts"),
    )]);
}

impl Conversation {
    pub(super) fn workspace_open_control(&self, cx: &mut Context<Self>) -> Option<Div> {
        let scope = self.workspace_open_scope()?;
        let available = self
            .workspace_open
            .directory_apps
            .as_deref()
            .unwrap_or_default();
        let current = preferred_app(available, self.workspace_open.preferred.as_deref());
        if self.workspace_open.directory_apps.is_some() && available.is_empty() {
            return None;
        }
        let primary_scope = scope.clone();
        let primary = Button::new("workspace-open-default")
            .icon_only(IconName::ExternalLink)
            .tooltip(current.and_then(app_label).map_or_else(
                || "在应用中打开 · Ctrl+Alt+O".to_owned(),
                |label| format!("用 {label} 打开 · Ctrl+Alt+O"),
            ))
            .ghost()
            .small()
            .disabled(self.workspace_open.busy)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.request_workspace_open(
                    primary_scope.clone(),
                    DirectoryOperation::Open(None),
                    cx,
                );
            }));
        let mut control = div().flex().items_center().gap_0().child(primary);
        if self.workspace_open.directory_apps.is_none() || available.len() > 1 {
            let open_scope = scope.clone();
            control = control.child(
                DropdownMenu::new("workspace-open-applications")
                    .trigger(
                        Button::new("workspace-open-more")
                            .icon_only(IconName::ChevronDown)
                            .tooltip("更多打开方式")
                            .small()
                            .ghost(),
                    )
                    .menu(self.workspace_app_menu(&scope, cx))
                    .on_open_change(cx.listener(move |this, open, _, cx| {
                        if *open && this.workspace_open.directory_apps.is_none() {
                            this.request_workspace_open(
                                open_scope.clone(),
                                DirectoryOperation::List,
                                cx,
                            );
                        }
                    })),
            );
        }
        Some(control)
    }

    pub(super) fn workspace_open_row(
        &self,
        scope: TurnScope,
        row: Button,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !self.can_open_workspace(&scope)
            || self
                .workspace_open
                .directory_apps
                .as_ref()
                .is_some_and(Vec::is_empty)
        {
            return row.into_any_element();
        }
        let menu = MenuItem::new("在应用中打开").submenu(self.workspace_app_menu(&scope, cx));
        ContextMenu::new(SharedString::from(format!(
            "workspace-open-row-{}",
            scope.1
        )))
        .menu(Menu::new().item(menu))
        .child(
            div()
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _, _, cx| {
                        if this.workspace_open.directory_apps.is_none() {
                            this.request_workspace_open(
                                scope.clone(),
                                DirectoryOperation::List,
                                cx,
                            );
                        }
                    }),
                )
                .child(row),
        )
        .into_any_element()
    }

    fn workspace_app_menu(&self, scope: &TurnScope, cx: &mut Context<Self>) -> Menu {
        let available = self
            .workspace_open
            .directory_apps
            .as_deref()
            .unwrap_or_default();
        let current = preferred_app(available, self.workspace_open.preferred.as_deref());
        if available.is_empty() {
            let target = scope.clone();
            return Menu::new().item(
                MenuItem::new(if self.workspace_open.busy {
                    "正在读取本机应用…"
                } else {
                    "读取本机应用"
                })
                .disabled(self.workspace_open.busy)
                .on_select(cx.listener(move |this, _, _, cx| {
                    this.request_workspace_open(target.clone(), DirectoryOperation::List, cx);
                })),
            );
        }
        available.iter().fold(Menu::new(), |menu, id| {
            let target = scope.clone();
            let app = id.clone();
            menu.item(
                MenuItem::new(app_label(id).expect("catalog app label"))
                    .checked(current == Some(id.as_str()))
                    .disabled(self.workspace_open.busy)
                    .on_select(cx.listener(move |this, _, _, cx| {
                        this.request_workspace_open(
                            target.clone(),
                            DirectoryOperation::Open(Some(app.clone())),
                            cx,
                        );
                    })),
            )
        })
    }

    pub(super) fn open_workspace_in_app(&mut self, cx: &mut Context<Self>) {
        if let Some(scope) = self.workspace_open_scope() {
            self.request_workspace_open(scope, DirectoryOperation::Open(None), cx);
        }
    }

    pub(super) fn workspace_open_scope(&self) -> Option<TurnScope> {
        self.selected_scope()
            .filter(|scope| self.can_open_workspace(scope))
    }

    fn can_open_workspace(&self, scope: &TurnScope) -> bool {
        self.preset_menu.workspace_open != Some(false)
            && scope.0.is_absolute()
            && !self.closing
            && !self.choosing_workspace
            && (self.is_turn_scope(scope)
                || self
                    .sessions
                    .iter()
                    .any(|entry| entry.workspace == scope.0 && entry.id == scope.1))
    }

    fn request_workspace_open(
        &mut self,
        scope: TurnScope,
        operation: DirectoryOperation,
        cx: &mut Context<Self>,
    ) {
        self.request_workspace_application(scope, operation, None, cx);
    }

    pub(super) fn prepare_workspace_applications(&mut self, cx: &mut Context<Self>) {
        if (self.workspace_open.directory_apps.is_none()
            || (!self.workspace_open.icons_loaded
                && self.workspace_open.icon_request.is_none()
                && self
                    .workspace_open
                    .directory_apps
                    .as_ref()
                    .is_some_and(|apps| !apps.is_empty())))
            && !self.workspace_open.busy
            && self.can_change_selection()
            && let Some(scope) = self.workspace_open_scope()
            && self.workspace_open.failed_catalog_scope.as_ref() != Some(&scope)
        {
            self.request_workspace_open(scope, DirectoryOperation::List, cx);
        }
    }

    pub(super) fn launch_workspace_application(
        &mut self,
        path: &Path,
        app: String,
        reply: async_channel::Sender<bool>,
        cx: &mut Context<Self>,
    ) {
        if app_label(&app).is_none() {
            return;
        }
        let scope = self
            .selected_scope()
            .filter(|scope| scope.0 == path)
            .or_else(|| {
                self.sessions
                    .iter()
                    .find(|entry| entry.workspace == path)
                    .map(|entry| (entry.workspace.clone(), entry.id.clone()))
            });
        if let Some(scope) = scope {
            self.request_workspace_application(
                scope,
                DirectoryOperation::HostedOpen(app),
                Some(reply),
                cx,
            );
        }
    }

    pub(super) fn remember_workspace_application(&mut self, app: String, cx: &mut Context<Self>) {
        if self.workspace_open.last_hosted_launch.as_deref() != Some(&app)
            || self.workspace_open_scope().is_none()
        {
            return;
        }
        self.workspace_open.last_hosted_launch = None;
        if let Ok(home) = &self.data_home {
            self.workspace_open.preferred = Some(app.clone());
            if let Err(error) = save_choice(home, &app) {
                self.status = Some(format!("已打开工作区，无法保存应用选择：{error}"));
            }
            cx.notify();
        }
    }

    fn request_workspace_application(
        &mut self,
        scope: TurnScope,
        operation: DirectoryOperation,
        reply: Option<async_channel::Sender<bool>>,
        cx: &mut Context<Self>,
    ) {
        if self.workspace_open.busy || !self.can_open_workspace(&scope) {
            return;
        }
        let Ok(home) = &self.data_home else { return };
        let home = home.clone();
        let Some((mut ready, cancellation)) = self.workspace_application_host(cx) else {
            return;
        };
        let previous = self.workspace_open.directory_apps.clone();
        let current = self.workspace_open.preferred.clone();
        let directory = scope.0.clone();
        let listing = matches!(operation, DirectoryOperation::List);
        let load_icons = listing
            && !self.workspace_open.icons_loaded
            && self.workspace_open.icon_request.is_none();
        let hosted_app = match &operation {
            DirectoryOperation::HostedOpen(app) => Some(app.clone()),
            _ => None,
        };
        if hosted_app.is_some() {
            self.workspace_open.last_hosted_launch = None;
        }
        self.workspace_open.busy = true;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            let url = ready.wait_for(Option::is_some).await
                .map_err(|_| io::Error::other("无法启动原版应用打开服务。"))?
                .as_ref().expect("ready plugin Host").url.clone();
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
            runtime.block_on(async {
                tokio::select! {
                    biased;
                    () = cancellation.cancelled() => Err(io::Error::from(io::ErrorKind::Interrupted)),
                    result = async {
                        let (apps, choice, result) =
                            directory_operation(&url, &directory, &home, previous, current, operation).await?;
                        let icon_source = load_icons.then(|| (url.clone(), cancellation.clone()));
                        Ok((apps, choice, result, icon_source))
                    } => result,
                }
            })
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.workspace_open.busy = false;
                let opened = matches!(&result, Ok((_, _, DirectoryResult::Opened(_), _)));
                if opened {
                    this.workspace_open.last_hosted_launch = hosted_app;
                }
                let message = match result {
                    Ok((apps, choice, result, icon_source)) => {
                        if let Some((url, cancellation)) = icon_source
                            && !apps.is_empty()
                        {
                            this.load_workspace_app_icons(url, cancellation, apps.clone(), cx);
                        }
                        this.workspace_open.failed_catalog_scope = None;
                        this.workspace_open.directory_apps = Some(apps);
                        this.workspace_open.preferred = choice;
                        match result {
                            DirectoryResult::Listed => None,
                            DirectoryResult::Opened(preference_error) => preference_error
                                .map(|error| format!("已打开工作区，无法保存应用选择：{error}")),
                            DirectoryResult::Unavailable => {
                                Some("当前工作区或本地应用不可用。".into())
                            }
                            DirectoryResult::Failed(error) => Some(error.to_string()),
                        }
                    }
                    Err(error) => {
                        this.workspace_open.directory_apps = None;
                        if listing && error.kind() != io::ErrorKind::Interrupted {
                            this.workspace_open.failed_catalog_scope = Some(scope.clone());
                        }
                        (error.kind() != io::ErrorKind::Interrupted).then(|| error.to_string())
                    }
                };
                if let Some(message) = message
                    && this.can_open_workspace(&scope)
                {
                    this.status = Some(message);
                }
                if let Some(reply) = reply {
                    let _ = reply.try_send(opened);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_workspace_app_icons(
        &mut self,
        url: Url,
        host_cancellation: Cancellation,
        apps: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let request = Cancellation::default();
        self.workspace_open.icon_request = Some(request.clone());
        let cancelled = request.clone();
        let task = cx.background_executor().spawn(async move {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()?;
            runtime.block_on(async {
                tokio::select! {
                    biased;
                    () = host_cancellation.cancelled() => None,
                    () = cancelled.cancelled() => None,
                    icons = application_icons(&url, &apps) => Some(icons),
                }
            })
        });
        cx.spawn(async move |owner, cx| {
            let icons = task.await;
            if !request.is_cancelled() {
                let _ = owner.update(cx, |this, cx| {
                    this.workspace_open.icon_request = None;
                    if let Some(icons) = icons {
                        this.workspace_open.icons_loaded = true;
                        this.workspace_open.icons = icons;
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

enum DirectoryOperation {
    List,
    Open(Option<String>),
    HostedOpen(String),
}

enum DirectoryResult {
    Listed,
    Opened(Option<String>),
    Unavailable,
    Failed(io::Error),
}

async fn directory_operation(
    url: &Url,
    directory: &Path,
    home: &Path,
    previous: Option<Vec<String>>,
    preference: Option<String>,
    operation: DirectoryOperation,
) -> io::Result<(Vec<String>, Option<String>, DirectoryResult)> {
    let mut apps = match previous {
        Some(apps) if !apps.is_empty() => apps,
        _ => applications(url).await?,
    };
    let mut preference = preference.or_else(|| load_choice(home));
    let (pick, remember) = match operation {
        DirectoryOperation::List => return Ok((apps, preference, DirectoryResult::Listed)),
        DirectoryOperation::Open(pick) => (pick, true),
        DirectoryOperation::HostedOpen(app) => (Some(app), false),
    };
    let selected = match pick.as_deref() {
        Some(id) => apps
            .iter()
            .find(|app| app.as_str() == id)
            .map(String::as_str),
        None => preferred_app(&apps, preference.as_deref()),
    };
    let result = match selected {
        Some(id) => match open_directory(url, id, directory).await {
            Ok(()) => DirectoryResult::Opened(pick.filter(|_| remember).and_then(|id| {
                let error = save_choice(home, &id).err().map(|error| error.to_string());
                preference = Some(id);
                error
            })),
            Err(error) => {
                apps = applications(url).await.unwrap_or(apps);
                DirectoryResult::Failed(error)
            }
        },
        None => DirectoryResult::Unavailable,
    };
    Ok((apps, preference, result))
}

async fn application_icons(url: &Url, apps: &[String]) -> HashMap<String, Arc<Image>> {
    let Ok((client, cookie)) = authenticated_host(url).await else {
        return HashMap::new();
    };
    let mut icons = HashMap::new();
    for app in apps {
        let Ok(available) = client
            .get(
                url.join(&format!("/open-in-app/icon/{app}"))
                    .expect("known app id"),
            )
            .header(header::ORIGIN, url.origin().ascii_serialization())
            .header(header::COOKIE, &cookie)
            .send()
            .await
        else {
            continue;
        };
        if available.status().is_success()
            && available
                .content_length()
                .is_none_or(|length| length <= 262_144)
            && let Ok(bytes) = available.bytes().await
            && bytes.len() <= 262_144
            && bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        {
            icons.insert(
                app.clone(),
                Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec())),
            );
        }
    }
    icons
}

#[derive(Deserialize)]
struct AppCatalog {
    apps: Vec<String>,
}

pub(crate) async fn applications(url: &Url) -> io::Result<Vec<String>> {
    let (client, cookie) = authenticated_host(url).await?;
    let response = client
        .get(url.join(CATALOG).map_err(io::Error::other)?)
        .header(header::ORIGIN, url.origin().ascii_serialization())
        .header(header::COOKIE, cookie)
        .header(header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(io::Error::other)?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(Vec::new());
    }
    if !response.status().is_success() {
        return Err(io::Error::other("无法获取本机应用列表。"));
    }
    let payload: AppCatalog =
        serde_json::from_slice(&response.bytes().await.map_err(io::Error::other)?)?;
    Ok(payload
        .apps
        .into_iter()
        .filter(|id| app_label(id).is_some())
        .collect())
}

pub(crate) async fn open_directory(url: &Url, id: &str, path: &Path) -> io::Result<()> {
    let directory = path
        .to_str()
        .filter(|_| path.is_absolute())
        .ok_or_else(|| io::Error::other("工作区目录无效。"))?;
    let (client, cookie) = authenticated_host(url).await?;
    let response = client
        .post(url.join(OPEN).map_err(io::Error::other)?)
        .header(header::ORIGIN, url.origin().ascii_serialization())
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(json!({"app": id, "path": directory}).to_string())
        .send()
        .await
        .map_err(io::Error::other)?;
    if response.status().is_success() {
        Ok(())
    } else if response.status() == reqwest::StatusCode::NOT_FOUND {
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "工作区目录已不存在。",
        ))
    } else {
        Err(io::Error::other("打开失败，请重试。"))
    }
}

fn preferred_app<'a>(apps: &'a [String], remembered: Option<&str>) -> Option<&'a str> {
    remembered
        .and_then(|id| apps.iter().find(|app| app.as_str() == id))
        .or_else(|| apps.first())
        .map(String::as_str)
}

fn load_choice(home: &Path) -> Option<String> {
    let id: String = serde_json::from_slice(&fs::read(home.join(PREFERENCE)).ok()?).ok()?;
    app_label(&id).map(|_| id)
}

fn save_choice(home: &Path, id: &str) -> io::Result<()> {
    let mut staged = tempfile::NamedTempFile::new_in(home)?;
    serde_json::to_writer(&mut staged, id)?;
    writeln!(staged)?;
    staged.as_file().sync_all()?;
    staged
        .persist(home.join(PREFERENCE))
        .map_err(|error| error.error)?;
    Ok(())
}

fn app_label(id: &str) -> Option<&'static str> {
    Some(match id {
        "finder" => "访达",
        "explorer" => "文件资源管理器",
        "filemanager" => "文件管理器",
        "cursor" => "Cursor",
        "vscode" => "VS Code",
        "vscodeinsiders" => "VS Code Insiders",
        "windsurf" => "Windsurf",
        "zed" => "Zed",
        "sublimetext" => "Sublime Text",
        "xcode" => "Xcode",
        "androidstudio" => "Android Studio",
        "intellij" => "IntelliJ IDEA",
        "pycharm" => "PyCharm",
        "webstorm" => "WebStorm",
        "phpstorm" => "PhpStorm",
        "goland" => "GoLand",
        "rider" => "Rider",
        "rustrover" => "RustRover",
        "fork" => "Fork",
        "sourcetree" => "Sourcetree",
        "github" => "GitHub Desktop",
        "tower" => "Tower",
        "gitkraken" => "GitKraken",
        "smartgit" => "SmartGit",
        "sublimemerge" => "Sublime Merge",
        "ghostty" => "Ghostty",
        "warp" => "Warp",
        "iterm" => "iTerm2",
        "kitty" => "kitty",
        "terminal" => "终端",
        "windowsterminal" => "Windows Terminal",
        "gitbash" => "Git Bash",
        "gnometerminal" => "GNOME Terminal",
        "konsole" => "Konsole",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_open_restores_the_choice_and_falls_back_by_catalog_order() -> io::Result<()> {
        let profile = tempfile::tempdir()?;
        let installed = vec!["explorer".to_owned(), "vscode".to_owned()];
        assert_eq!(preferred_app(&installed, None), Some("explorer"));
        save_choice(profile.path(), "vscode")?;
        let remembered = load_choice(profile.path());
        assert_eq!(
            preferred_app(&installed, remembered.as_deref()),
            Some("vscode")
        );
        assert_eq!(
            preferred_app(&installed[..1], remembered.as_deref()),
            Some("explorer")
        );
        assert_eq!(load_choice(profile.path()).as_deref(), Some("vscode"));
        assert_eq!(preferred_app(&[], remembered.as_deref()), None);
        Ok(())
    }
}
