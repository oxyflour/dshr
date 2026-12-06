use dshr_agent_core::{
    DeepSeekModel, SessionModel,
    compat_model::{DesktopCompatModels, DesktopModelOption},
};
use gpui::{
    Context, ElementId, Entity, FocusHandle, FontWeight, SharedString, Window, div, prelude::*, px,
};
use rok_ui::prelude::{
    ActiveTheme, Align, Button, Icon, IconName, Input, InputEvent, InputState, Popover, Side,
};

use crate::model_preferences;

use super::{Conversation, TurnScope};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ModelPane {
    Main,
    Models,
    Reasoning,
}

pub(super) struct ModelPicker {
    open: Option<(TurnScope, ModelPane)>,
    search: Entity<InputState>,
    focus: FocusHandle,
}

impl ModelPicker {
    pub(super) fn new(cx: &mut Context<Conversation>) -> Self {
        let search = cx.new(|cx| InputState::new(cx).with_placeholder("搜索模型"));
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&search, |this, _, event, cx| {
            if matches!(event, InputEvent::Submitted(_))
                && this
                    .model_picker
                    .open
                    .as_ref()
                    .is_some_and(|(scope, pane)| {
                        this.is_turn_scope(scope) && *pane == ModelPane::Models
                    })
                && let Some((provider, model)) = this
                    .model_options(cx)
                    .into_iter()
                    .find_map(|group| group.models.first().map(|(id, _)| (group.provider, *id)))
                    .map(|(provider, id)| (provider.to_owned(), id.to_owned()))
            {
                this.choose_model(&provider, &model, cx);
            }
        })
        .detach();
        Self {
            open: None,
            search,
            focus: cx.focus_handle(),
        }
    }
}

struct PickerGroup<'a> {
    provider: &'a str,
    label: &'a str,
    models: Vec<(&'a str, &'a str)>,
}

const NATIVE_EFFORTS: [(&str, &str); 4] = [
    ("off", "关闭推理"),
    ("low", "低推理"),
    ("high", "高推理"),
    ("max", "最高推理"),
];

impl Conversation {
    pub(super) fn current_model(&self) -> &SessionModel {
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

    fn native_model(&self, current: &SessionModel) -> bool {
        current.provider == DeepSeekModel::PROVIDER
            && DeepSeekModel::BUILTIN_MODELS
                .iter()
                .any(|(id, _)| *id == current.model)
    }

    fn model_label<'a>(&'a self, current: &'a SessionModel) -> &'a str {
        if current.provider == DeepSeekModel::PROVIDER
            && let Some((_, label)) = DeepSeekModel::BUILTIN_MODELS
                .iter()
                .find(|(id, _)| *id == current.model)
        {
            return label;
        }
        self.compatibility_model(current)
            .map_or(&current.model, |model| model.name.as_str())
    }

    fn efforts(&self, current: &SessionModel) -> Option<Vec<(&str, &str)>> {
        if self.native_model(current) {
            Some(NATIVE_EFFORTS.to_vec())
        } else {
            self.compatibility_model(current)?
                .reasoning
                .as_ref()
                .map(|model| {
                    model
                        .efforts
                        .iter()
                        .map(|effort| (effort.id.as_str(), effort.name.as_str()))
                        .collect()
                })
        }
    }

    fn model_options(&self, cx: &Context<Self>) -> Vec<PickerGroup<'_>> {
        let query = self
            .model_picker
            .search
            .read(cx)
            .text()
            .trim()
            .to_lowercase();
        std::iter::once(PickerGroup {
            provider: DeepSeekModel::PROVIDER,
            label: "DeepSeek",
            models: DeepSeekModel::BUILTIN_MODELS.to_vec(),
        })
        .chain(self.model_catalog.iter().map(|group| {
            PickerGroup {
                provider: &group.id,
                label: &group.name,
                models: group
                    .models
                    .iter()
                    .map(|model| (model.id.as_str(), model.name.as_str()))
                    .collect(),
            }
        }))
        .filter_map(|mut group| {
            if !query.is_empty() && !group.label.to_lowercase().contains(&query) {
                group.models.retain(|(id, name)| {
                    id.to_lowercase().contains(&query) || name.to_lowercase().contains(&query)
                });
            }
            (!group.models.is_empty()).then_some(group)
        })
        .collect()
    }

    pub(super) fn model_picker_control(&self, editing: bool, cx: &Context<Self>) -> Popover {
        let current = self.current_model();
        let efforts = self.efforts(current);
        let selected_effort = current.reasoning_effort.as_deref();
        let effort_label = selected_effort
            .map(|name| {
                efforts
                    .as_ref()
                    .and_then(|options| {
                        options
                            .iter()
                            .find_map(|(id, label)| (*id == name).then_some(*label))
                    })
                    .unwrap_or(name)
            })
            .or(efforts.as_ref().map(|_| "默认推理"));
        let show_search = DeepSeekModel::BUILTIN_MODELS.len()
            + self
                .model_catalog
                .iter()
                .map(|group| group.models.len())
                .sum::<usize>()
            > 4;
        let pane = self
            .model_picker
            .open
            .as_ref()
            .filter(|(scope, _)| self.is_turn_scope(scope))
            .map(|(_, pane)| *pane)
            .filter(|_| editing);
        let colors = cx.theme().colors.clone();
        let trigger = Button::new("model-picker-trigger")
            .ghost()
            .small()
            .rounded_lg()
            .disabled(!editing)
            .tooltip("模型与推理")
            .max_w(px(300.))
            .child(
                div()
                    .max_w(px(185.))
                    .truncate()
                    .child(self.model_label(current).to_owned()),
            )
            .children(effort_label.map(|label| {
                div()
                    .flex_shrink_0()
                    .max_w(px(84.))
                    .truncate()
                    .text_color(colors.muted_foreground)
                    .child(label.to_owned())
            }))
            .child(Icon::new(IconName::ChevronDown));
        let picker = Popover::new("model-picker")
            .side(Side::Top)
            .align(Align::End)
            .open(pane.is_some())
            .on_open_change(cx.listener(|this, open: &bool, window, cx| {
                this.model_picker.open = if *open && this.can_navigate() {
                    this.selected_scope().map(|scope| (scope, ModelPane::Main))
                } else {
                    None
                };
                if this.model_picker.open.is_some() {
                    this.focus_model_pane(false, window, cx);
                }
                cx.notify();
            }))
            .trigger(trigger)
            .w(px(310.))
            .gap_1()
            .p_2();
        let Some(pane) = pane else { return picker };
        let focus = self.model_picker.focus.clone();
        let mut panel = div()
            .track_focus(&focus)
            .flex()
            .flex_col()
            .gap_1()
            .capture_key_down(
                cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                    match event.keystroke.key.as_str() {
                        "escape" if pane != ModelPane::Main => {
                            this.set_model_pane(ModelPane::Main, window, cx);
                        }
                        "down" | "up" => {
                            if event.keystroke.key == "down" {
                                window.focus_next();
                            } else {
                                window.focus_prev();
                            }
                            if !focus.contains_focused(window, cx) {
                                window.focus(&focus);
                            }
                        }
                        _ => return,
                    }
                    cx.stop_propagation();
                }),
            );
        if pane != ModelPane::Main {
            panel = panel.child(
                Button::new("model-picker-back")
                    .ghost()
                    .small()
                    .icon(IconName::ChevronLeft)
                    .label(if pane == ModelPane::Models {
                        "模型"
                    } else {
                        "推理强度"
                    })
                    .justify_start()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_model_pane(ModelPane::Main, window, cx)
                    })),
            );
        }
        let panel = match pane {
            ModelPane::Main => panel
                .child(
                    model_picker_row("model-picker-models", "模型", self.model_label(current), cx)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_model_directory(show_search, window, cx)
                        })),
                )
                .children(effort_label.map(|label| {
                    model_picker_row("model-picker-reasoning", "推理强度", label, cx)
                        .disabled(efforts.is_none())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.set_model_pane(ModelPane::Reasoning, window, cx)
                        }))
                })),
            ModelPane::Models => {
                let groups = self.model_options(cx);
                let mut list = div()
                    .id("model-picker-directory")
                    .overflow_y_scroll()
                    .max_h(px(300.))
                    .flex()
                    .flex_col()
                    .gap_1();
                if groups.is_empty() {
                    list = list.child(
                        div()
                            .px_2()
                            .py_1()
                            .text_sm()
                            .text_color(colors.muted_foreground)
                            .child("没有匹配的模型"),
                    );
                }
                for group in groups {
                    list = list.child(
                        div()
                            .px_2()
                            .pt_1()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colors.muted_foreground)
                            .child(group.label.to_owned()),
                    );
                    for (id, name) in group.models {
                        let provider = group.provider.to_owned();
                        let id = id.to_owned();
                        list = list.child(
                            model_picker_option(
                                (
                                    "model-option",
                                    SharedString::from(format!("{provider}\u{1f}{id}")),
                                ),
                                name,
                                current.provider == provider && current.model == id,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| this.choose_model(&provider, &id, cx),
                            )),
                        );
                    }
                }
                panel
                    .when(show_search, |panel| {
                        panel.child(Input::new(&self.model_picker.search))
                    })
                    .child(list)
            }
            ModelPane::Reasoning => panel.children(
                std::iter::once(("default", "默认推理"))
                    .chain(efforts.unwrap_or_default())
                    .map(|(id, label)| {
                        let effort = (id != "default").then(|| id.to_owned());
                        model_picker_option(
                            ("effort-option", SharedString::from(id.to_owned())),
                            label,
                            selected_effort.unwrap_or("default") == id,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let mut model = this.current_model().clone();
                            model.reasoning_effort = effort.clone();
                            this.select_model(model, cx);
                        }))
                    }),
            ),
        };
        picker.child(panel)
    }

    fn set_model_pane(&mut self, pane: ModelPane, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, open)) = &mut self.model_picker.open {
            *open = pane;
            self.focus_model_pane(false, window, cx);
            cx.notify();
        }
    }

    fn open_model_directory(&mut self, search: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.model_picker
            .search
            .update(cx, |input, cx| input.set_text("", cx));
        if let Some((_, pane)) = &mut self.model_picker.open {
            *pane = ModelPane::Models;
            self.focus_model_pane(search, window, cx);
            cx.notify();
        }
    }

    fn focus_model_pane(&self, search: bool, window: &mut Window, cx: &Context<Self>) {
        let focus = if search {
            self.model_picker.search.read(cx).focus_handle_ref().clone()
        } else {
            self.model_picker.focus.clone()
        };
        window.on_next_frame(move |window, _| window.focus(&focus));
    }

    fn choose_model(&mut self, provider: &str, id: &str, cx: &mut Context<Self>) {
        let current = self.current_model();
        let mut selected = SessionModel {
            provider: provider.into(),
            model: id.into(),
            reasoning_effort: None,
        };
        if current.provider == selected.provider {
            selected.reasoning_effort = current.reasoning_effort.clone().filter(|effort| {
                provider == DeepSeekModel::PROVIDER
                    || self
                        .efforts(&selected)
                        .is_some_and(|options| options.iter().any(|(id, _)| *id == effort))
            });
        }
        self.select_model(selected, cx);
    }

    fn select_model(&mut self, selected: SessionModel, cx: &mut Context<Self>) {
        if !self.can_navigate() {
            return;
        }
        self.model_picker.open = None;
        cx.notify();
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
        self.close_session_plugins(cx);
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
                        this.refresh_sessions(false, cx);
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

fn model_picker_row(
    id: &'static str,
    label: &str,
    value: &str,
    cx: &Context<Conversation>,
) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .w_full()
        .justify_start()
        .child(div().flex_shrink_0().child(label.to_owned()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(cx.theme().colors.muted_foreground)
                .child(value.to_owned()),
        )
        .child(Icon::new(IconName::ChevronRight))
}

fn model_picker_option(id: (&'static str, SharedString), label: &str, selected: bool) -> Button {
    Button::new((ElementId::from(id.0), id.1))
        .ghost()
        .small()
        .w_full()
        .justify_start()
        .child(div().flex_1().min_w_0().truncate().child(label.to_owned()))
        .when(selected, |button| button.child(Icon::new(IconName::Check)))
}
