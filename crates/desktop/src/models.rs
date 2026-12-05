use dshr_agent_core::{
    DeepSeekModel, SessionModel,
    compat_model::{DesktopCompatModels, DesktopModelOption},
};
use gpui::{Context, SharedString};
use rok_ui::prelude::Select;

use crate::model_preferences;

use super::{Conversation, PluginsPage};

impl Conversation {
    fn current_model(&self) -> &SessionModel {
        self.model.as_ref().unwrap_or(&self.default_model)
    }

    pub(super) fn refresh_model_catalog(&mut self, cx: &mut Context<Self>) {
        let (Ok(home), Ok(executable)) = (
            self.data_home.as_ref(),
            crate::compatibility_host::desktop_installation(),
        ) else {
            return;
        };
        let home = home.join("official-desktop");
        let load = cx.background_executor().spawn(async move {
            let models = DesktopCompatModels::load(&home)?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            runtime.block_on(models.catalog(&executable, &home))
        });
        self.model_catalog_task = Some(cx.spawn(async move |view, cx| {
            let result = load.await;
            let _ = view.update(cx, |this, cx| {
                this.model_catalog = result.unwrap_or_default();
                cx.notify();
            });
        }));
    }

    fn compatibility_model(&self, selection: &SessionModel) -> Option<&DesktopModelOption> {
        self.model_catalog
            .iter()
            .find(|group| group.id == selection.provider)
            .and_then(|group| {
                group
                    .models
                    .iter()
                    .find(|model| model.id == selection.model)
            })
    }

    pub(super) fn apply_model_choice(
        &mut self,
        selected: SessionModel,
        preference_error: Option<String>,
    ) {
        if preference_error.is_none() {
            self.default_model = selected.clone();
        }
        self.model = Some(selected);
        self.status = preference_error
            .map(|error| format!("会话模型已更新，保存新会话默认模型失败。{error}"));
    }

    pub(super) fn model_select(&self, editing: bool, cx: &mut Context<Self>) -> Select {
        let current = self.current_model();
        let selected = current.model.as_str();
        let native = current.provider == DeepSeekModel::PROVIDER;
        let known_native = native
            && DeepSeekModel::BUILTIN_MODELS
                .iter()
                .any(|(id, _)| *id == selected);
        let mut menu = Select::new("active-model")
            .placeholder("选择模型")
            .small()
            .disabled(!editing);
        for (id, label) in DeepSeekModel::BUILTIN_MODELS {
            menu = menu.option(id, label);
        }
        for group in &self.model_catalog {
            for model in &group.models {
                menu = menu.option(
                    model_menu_value(&group.id, &model.id),
                    format!("{} · {}", model.name, group.name),
                );
            }
        }
        let value = if known_native {
            selected.to_owned()
        } else if self.compatibility_model(current).is_some() {
            model_menu_value(&current.provider, selected)
        } else {
            menu = menu.disabled_option(
                "recorded-model",
                format!("{selected} · {}", current.provider),
            );
            "recorded-model".into()
        };
        menu.value(Some(value))
            .on_change(cx.listener(|this, value: &SharedString, _, cx| {
                let (provider, model) = value
                    .split_once('\u{1f}')
                    .unwrap_or((DeepSeekModel::PROVIDER, value));
                let mut selected = SessionModel {
                    provider: provider.into(),
                    model: model.into(),
                    reasoning_effort: None,
                };
                let current = this.current_model();
                if current.provider == selected.provider {
                    selected.reasoning_effort = current.reasoning_effort.clone().filter(|effort| {
                        provider == DeepSeekModel::PROVIDER
                            || this
                                .compatibility_model(&selected)
                                .and_then(|model| model.reasoning.as_ref())
                                .is_some_and(|reasoning| {
                                    reasoning.efforts.iter().any(|level| level.id == *effort)
                                })
                    });
                }
                this.select_model(selected, cx);
            }))
    }

    pub(super) fn reasoning_select(&self, editing: bool, cx: &mut Context<Self>) -> Select {
        let current = self.current_model();
        let native = current.provider == DeepSeekModel::PROVIDER
            && DeepSeekModel::BUILTIN_MODELS
                .iter()
                .any(|(id, _)| *id == current.model);
        let effort = current
            .reasoning_effort
            .clone()
            .unwrap_or_else(|| "default".into());
        let mut menu = Select::new("reasoning-effort")
            .placeholder("推理强度")
            .option("default", "默认推理");
        let compat = self
            .compatibility_model(current)
            .and_then(|model| model.reasoning.as_ref());
        let present = if native {
            for (id, label) in [
                ("off", "关闭推理"),
                ("low", "低推理"),
                ("high", "高推理"),
                ("max", "最高推理"),
            ] {
                menu = menu.option(id, label);
            }
            matches!(effort.as_str(), "off" | "low" | "high" | "max")
        } else if let Some(reasoning) = compat {
            for level in &reasoning.efforts {
                menu = menu.option(format!("effort:{}", level.id), level.name.clone());
            }
            reasoning.efforts.iter().any(|level| level.id == effort)
        } else {
            false
        };
        let effort = if native || current.reasoning_effort.is_none() {
            effort
        } else {
            format!("effort:{effort}")
        };
        if effort != "default" && !present {
            menu = menu.disabled_option(effort.clone(), effort.clone());
        }
        menu.value(Some(effort))
            .small()
            .disabled(!editing || (!native && compat.is_none()))
            .on_change(cx.listener(|this, value: &SharedString, _, cx| {
                let mut selected = this.current_model().clone();
                selected.reasoning_effort = (value.as_str() != "default")
                    .then(|| value.strip_prefix("effort:").unwrap_or(value).to_owned());
                this.select_model(selected, cx);
            }))
    }

    fn select_model(&mut self, selected: SessionModel, cx: &mut Context<Self>) {
        if !self.can_navigate() {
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
        let (home, workspace, session) = (home.clone(), workspace.clone(), session.clone());
        let default_permission = self.default_permission_preset();
        let reopen_plugins = self.close_session_plugins(cx);
        let save = cx.background_executor().spawn(async move {
            if selected.provider != DeepSeekModel::PROVIDER
                && DesktopCompatModels::load(&home.join("official-desktop"))?
                    .route(&selected)?
                    .is_none()
            {
                return Err(std::io::Error::other("此会话的模型提供方已不可用。"));
            }
            let selected =
                store.set_model_selection(&workspace, &session, selected, default_permission)?;
            let preference_error = model_preferences::remember(&home, &selected)
                .err()
                .map(|error| error.to_string());
            Ok::<_, std::io::Error>((selected, preference_error))
        });
        self.loading = true;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = save.await;
            let _ = view.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok((model, preference_error)) => {
                        this.inherits_default_permission = false;
                        this.apply_model_choice(model, preference_error);
                        if reopen_plugins {
                            this.open_plugins(PluginsPage::Session, cx);
                        } else {
                            this.refresh_sessions(false, cx);
                        }
                        this.restore_embedded_sidebar(cx);
                    }
                    Err(error) => this.status = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn model_menu_value(provider: &str, model: &str) -> String {
    format!("{provider}\u{1f}{model}")
}
