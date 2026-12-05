use async_channel::Receiver;
use dshr_agent_core::Cancellation;
use gpui::{AnyElement, Context, IntoElement, SharedString};
use rok_ui::prelude::{Button, Select};

use crate::delegation_preferences;

use super::Conversation;

pub(super) struct PresetCatalogLoad {
    cancel: Cancellation,
    pub(super) finished: Receiver<()>,
}

impl Drop for PresetCatalogLoad {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Conversation {
    pub(super) fn refresh_preset_menu(&mut self) {
        if let Ok(home) = &self.data_home {
            let menu = delegation_preferences::menu(home).unwrap_or_default();
            if self.preset_menu.workspace_open != menu.workspace_open {
                self.workspace_open.clear_catalog();
            }
            self.preset_menu = menu;
        }
    }

    pub(super) fn load_blank_session_presets(&mut self, cx: &mut Context<Self>) {
        if self.is_archived()
            || self.closing
            || self.preset_menu.ready
            || self.preset_catalog_load.is_some()
        {
            return;
        }
        let Ok(home) = self.data_home.as_ref() else {
            return;
        };
        let home = home.clone();
        if crate::compatibility_host::desktop_installation().is_err() {
            return;
        }
        let Some(host) = self.turn_tool_host(cx) else {
            return;
        };
        let cancel = Cancellation::default();
        let worker_cancel = cancel.clone();
        let (complete, finished) = async_channel::bounded(1);
        let task = cx.background_executor().spawn(async move {
            let _complete = complete;
            let _ = delegation_preferences::wait_for_catalog(&home, &host, &worker_cancel);
        });
        self.preset_catalog_load = Some(PresetCatalogLoad { cancel, finished });
        cx.spawn(async move |view, cx| {
            task.await;
            let _ = view.update(cx, |this, cx| {
                this.preset_catalog_load = None;
                if !this.closing {
                    this.refresh_preset_menu();
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn new_session_preset_selector(
        &self,
        editing: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.agent_preset_locked || self.is_archived() {
            return None;
        }
        if !self.preset_menu.ready {
            let loading = self.preset_catalog_load.is_some();
            return Some(
                Button::new("load-agent-presets")
                    .label(if loading {
                        "正在读取模式"
                    } else {
                        "选择模式"
                    })
                    .small()
                    .ghost()
                    .disabled(!editing || loading)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_plugins(crate::compatibility_host::PluginsPage::Session, cx);
                    }))
                    .into_any_element(),
            );
        }
        if self.preset_menu.options.is_empty() {
            return None;
        }
        let mut picker = Select::new("new-session-agent-preset")
            .placeholder("选择模式")
            .small()
            .disabled(!editing);
        for (id, label) in &self.preset_menu.options {
            picker = picker.option(id.clone(), label.clone());
        }
        let selected = self
            .agent_preset
            .as_ref()
            .map(|(id, _)| id)
            .or(self.preset_menu.default_preset.as_ref());
        if let Some(id) = selected
            && !self
                .preset_menu
                .options
                .iter()
                .any(|(option, _)| option == id)
        {
            let label = self
                .agent_preset
                .as_ref()
                .map(|(_, label)| label)
                .unwrap_or(id);
            picker = picker.disabled_option(id.clone(), label.clone());
        }
        Some(
            picker
                .value(selected.cloned())
                .on_change(cx.listener(|this, id: &SharedString, _, cx| {
                    this.select_agent_preset(id.as_ref(), cx);
                }))
                .into_any_element(),
        )
    }

    fn select_agent_preset(&mut self, preset: &str, cx: &mut Context<Self>) {
        if !self.can_navigate() || self.agent_preset_locked || self.is_archived() {
            return;
        }
        let (Ok(home), Ok(store), Ok(workspace), Ok(session)) = (
            self.data_home.as_ref(),
            self.store(),
            self.workspace.as_ref(),
            self.session.as_ref(),
        ) else {
            return;
        };
        let (home, workspace, session, preset) = (
            home.clone(),
            workspace.clone(),
            session.clone(),
            preset.to_owned(),
        );
        let journal = self.current_session_journal();
        self.loading = true;
        cx.notify();
        let save = cx.background_executor().spawn(async move {
            if !delegation_preferences::registered(&home, &preset)? {
                return Err(std::io::Error::other("此 Agent 预设当前不可用。"));
            }
            if let Some(event) = store.set_agent_preset(&workspace, &session, &preset, false)?
                && let Some(journal) = journal
            {
                journal.committed(&event);
            }
            Ok(preset)
        });
        cx.spawn(async move |view, cx| {
            let result = save.await;
            let _ = view.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(preset) => {
                        this.restore_agent_preset(Some(preset));
                        this.status = None;
                        this.refresh_sessions(false, cx);
                    }
                    Err(error) => this.status = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
