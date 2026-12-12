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
}
