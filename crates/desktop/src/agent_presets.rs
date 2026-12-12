use async_channel::Receiver;
use dshr_agent_core::Cancellation;
use gpui::Context;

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

    pub(super) fn with_commands(
        &mut self,
        cx: &mut Context<Self>,
        then: impl FnOnce(
            &mut Self,
            std::io::Result<crate::input_catalog::Commands>,
            &mut Context<Self>,
        ) + 'static,
    ) {
        use crate::input_catalog::Commands;
        if self.closing || self.is_archived() || self.preset_catalog_load.is_some() {
            return then(self, Err(std::io::ErrorKind::WouldBlock.into()), cx);
        }
        let Ok(home) = self.data_home.as_ref().cloned() else {
            return then(self, Err(std::io::ErrorKind::NotFound.into()), cx);
        };
        let preset = self.command_preset().map(str::to_owned);
        let locked = self.agent_preset_locked;
        match Commands::local(&home, preset.as_deref(), locked) {
            Ok(Some(commands)) => return then(self, Ok(commands), cx),
            Err(e) => return then(self, Err(e), cx),
            Ok(None) => {}
        }
        let scope = self.selected_scope();
        let prompt = self.composer_draft(cx).serialized();
        let attachments = self.draft_attachment_ids();
        let cancel = Cancellation::default();
        let worker_cancel = cancel.clone();
        let (complete, finished) = async_channel::bounded(1);
        let selected = preset.clone();
        let task = cx.background_executor().spawn(async move {
            let _complete = complete;
            tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
                tokio::select! {
                    () = worker_cancel.cancelled() => Err(std::io::ErrorKind::Interrupted.into()),
                    result = Commands::project(&home, selected.as_deref(), locked) => result,
                }
            })
        });
        self.preset_catalog_load = Some(PresetCatalogLoad { cancel, finished });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                this.preset_catalog_load = None;
                let valid = !this.closing
                    && !this.loading
                    && !this.control_pending
                    && !this.is_archived()
                    && !this.composer_submission_pending()
                    && this.selected_scope() == scope
                    && this.command_preset() == preset.as_deref()
                    && this.agent_preset_locked == locked
                    && this.composer_draft(cx).serialized() == prompt
                    && this.draft_attachment_ids() == attachments;
                then(
                    this,
                    if valid {
                        result
                    } else {
                        Err(std::io::ErrorKind::Interrupted.into())
                    },
                    cx,
                );
                cx.notify();
            });
        })
        .detach();
    }
}
