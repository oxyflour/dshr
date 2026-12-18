use gpui::{
    Context, Div, FontWeight, ListOffset, ScrollStrategy, SharedString, UniformListScrollHandle,
    Window, div, prelude::*, px, uniform_list,
};
use rok_ui::components::overlay::popover_surface;
use rok_ui::prelude::{ActiveTheme, Button};

use super::Conversation;

const ITEM_HEIGHT: f32 = 24.0;
const TURN_RAIL_WIDTH: f32 = 40.;

#[derive(Default)]
pub(super) struct TurnNavigation {
    scroll: UniformListScrollHandle,
    last_active: Option<usize>,
}

#[derive(Clone)]
struct TurnPreview {
    prompt: SharedString,
    response: SharedString,
    running: bool,
}

impl Render for TurnPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().colors.muted_foreground;
        let width = (window.viewport_size().width - px(120.)).clamp(px(120.), px(300.));
        popover_surface()
            .w(width)
            .overflow_hidden()
            .px_3()
            .py_2()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .line_clamp(1)
                    .child(self.prompt.clone()),
            )
            .when(!self.response.is_empty(), |preview| {
                preview.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .line_clamp(3)
                        .child(self.response.clone()),
                )
            })
            .when(self.running, |preview| {
                preview.child(div().text_xs().text_color(muted).child("运行中"))
            })
    }
}

impl Conversation {
    pub(super) fn turn_rail(&mut self, window: &Window, cx: &Context<Self>) -> Option<Div> {
        let scope = self.selected_scope()?;
        let outline = &self.messages.outline;
        let count = outline.entries().len();
        if count < 2 {
            return None;
        }
        let active = if self.follow_tail {
            Some(count - 1)
        } else {
            self.messages.turn_index_at(
                self.messages
                    .source_index(self.transcript.logical_scroll_top().item_ix),
            )
        };
        let busy = outline.active_turn();
        let viewport = window.viewport_size();
        let height =
            (count as f32 * 10. + 2.).min((f32::from(viewport.height) - 260.).clamp(28., 420.));
        let preview_width = (f32::from(viewport.width) - 350.).clamp(120., 300.);
        if let Some(rail) = self.react_turn_rail(
            active
                .and_then(|index| outline.entries().get(index))
                .map(|entry| entry.turn),
            height,
            preview_width,
            cx,
        ) {
            return Some(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(TURN_RAIL_WIDTH))
                    .h_full()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .pl(px(12.))
                    .child(rail),
            );
        }
        if self.turn_navigation.last_active != active {
            if let Some(index) = active {
                self.turn_navigation
                    .scroll
                    .scroll_to_item(index, ScrollStrategy::Center);
            }
            self.turn_navigation.last_active = active;
        }
        let handle = self.turn_navigation.scroll.clone();
        let entity = cx.entity();
        let rail = uniform_list(
            "conversation-turn-navigation",
            count,
            move |range, _, cx| {
                let outline = &entity.read(cx).messages.outline;
                let colors = &cx.theme().colors;
                range
                    .map(|index| {
                        let entry = &outline.entries()[index];
                        let turn = entry.turn;
                        let preview = TurnPreview {
                            prompt: if entry.prompt.is_empty() {
                                format!("第 {turn} 轮").into()
                            } else {
                                entry.prompt.clone().into()
                            },
                            response: entry.response.clone().into(),
                            running: busy == Some(turn),
                        };
                        let current = active == Some(index);
                        let view = entity.clone();
                        let target = scope.clone();
                        div()
                            .id(("turn-preview", index))
                            .h(px(ITEM_HEIGHT))
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .tooltip(move |_, cx| cx.new(|_| preview.clone()).into())
                            .child(
                                Button::new(("turn-mark", index))
                                    .label(turn.to_string())
                                    .small()
                                    .ghost()
                                    .h(px(22.))
                                    .w_full()
                                    .px_0()
                                    .rounded_md()
                                    .when(current, |button| {
                                        button
                                            .bg(colors.accent)
                                            .text_color(colors.accent_foreground)
                                    })
                                    .when(!current && busy == Some(turn), |button| {
                                        button.text_color(colors.primary)
                                    })
                                    .on_click(move |_, _, cx| {
                                        view.update(cx, |this, cx| {
                                            if this.is_turn_scope(&target) {
                                                this.jump_to_turn(turn, cx);
                                            }
                                        });
                                    }),
                            )
                    })
                    .collect()
            },
        )
        .track_scroll(handle)
        .w_full()
        .h(px(ITEM_HEIGHT * count.min(14) as f32))
        .max_h_full()
        .min_h_0()
        .flex_shrink();
        Some(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(TURN_RAIL_WIDTH))
                .h_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .justify_center()
                .py_3()
                .pl(px(12.))
                .child(rail),
        )
    }

    pub(super) fn jump_to_turn(&mut self, turn: u64, cx: &mut Context<Self>) {
        let Some(row) = self.messages.turn_anchor(turn) else {
            return;
        };
        self.follow_tail = false;
        self.transcript.scroll_to(ListOffset {
            item_ix: self.messages.display_index(row),
            offset_in_item: px(0.),
        });
        cx.notify();
    }

    pub(super) fn latest_turn_control(&self, _has_rail: bool, cx: &Context<Self>) -> Option<Div> {
        let button = self.react_latest_control(cx)?;
        Some(
            div().absolute().bottom(px(16.)).left_0().right_0().child(
                div()
                    .w_full()
                    .max_w(px(780.))
                    .mx_auto()
                    .pr_4()
                    .flex()
                    .justify_end()
                    .child(button),
            ),
        )
    }

    pub(super) fn return_to_latest_turn(&mut self, cx: &mut Context<Self>) {
        self.follow_tail = true;
        self.scroll_to_latest();
        cx.notify();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{
        fs, io,
        path::{Path, PathBuf},
    };

    use dshr_agent_core::{
        Cancellation, CompactionConfig, InteractiveSessions, InteractiveTurn, Model, ModelDelta,
        ModelInput, ModelOutput, Notification, PersistenceBackend, ScriptedModel, Session,
        SessionLocation, SummaryInput, TurnOutcome, TurnOutline, TurnOutlineEvent,
        run_interactive_turn,
    };
    use dshr_session_log::{Encoding, SessionPersistence};

    use crate::conversation::session_transcript::{Row, TranscriptRows};

    struct SummaryModel(ScriptedModel);

    impl Model for SummaryModel {
        fn provider(&self) -> &str {
            self.0.provider()
        }
        fn name(&self) -> &str {
            self.0.name()
        }

        fn stream(
            &mut self,
            input: ModelInput<'_>,
            cancel: &Cancellation,
            emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
        ) -> io::Result<ModelOutput> {
            self.0.stream(input, cancel, emit)
        }

        fn summarize(
            &mut self,
            input: SummaryInput<'_>,
            cancel: &Cancellation,
            emit: &mut dyn FnMut(ModelDelta<'_>) -> io::Result<()>,
        ) -> io::Result<ModelOutput> {
            self.stream(input.conversation, cancel, emit)
        }
    }

    pub(crate) fn record_and_compact(
        home: &Path,
        count: u64,
    ) -> io::Result<(PathBuf, TurnOutline)> {
        let workspace = home.join("workspace");
        let data_dir = home.join("sessions");
        let script = home.join("model.json");
        fs::create_dir(&workspace)?;
        fs::write(&script, r#"[{"text":["轮次导航回复"]}]"#)?;
        let cancel = Cancellation::default();
        let mut live = TurnOutline::default();
        for index in 1..=count {
            let prompt = format!(
                "轮次导航题目 {index} · {}",
                "以前的中文历史保留。".repeat(14)
            );
            let outcome = run_interactive_turn(
                InteractiveTurn {
                    data_dir: data_dir.clone(),
                    workspace: workspace.clone(),
                    dsh_home: home.to_owned(),
                    session_id: "turn-navigation".into(),
                    prompt,
                    submitted_prompt: None,
                    model: None,
                    default_model: None,
                    default_permission: None,
                    input: None,
                    managed_provider_home: None,
                    desktop_image_runtime: None,
                    scripted_model: Some(script.clone()),
                    allowed_tools: Default::default(),
                },
                &cancel,
                &mut |notice| {
                    if let Notification::Committed { event, .. } = notice
                        && let Some(event) = TurnOutlineEvent::capture(event)
                    {
                        live.apply(event);
                    }
                    Ok(())
                },
                None,
            )?;
            assert_eq!(outcome, TurnOutcome::Completed);
        }
        let store =
            PersistenceBackend::Rust(SessionPersistence::new(&data_dir, Encoding::Zstandard)?);
        let mut session = Session::open(SessionLocation::new(
            store,
            &workspace,
            "turn-navigation".into(),
            true,
        )?)?;
        let mut summary = SummaryModel(ScriptedModel::read(
            r#"[{"text":["压缩后的模型摘要"]}]"#.as_bytes(),
        )?);
        let compacted =
            CompactionConfig::default().compact_session(&mut summary, &mut session, &cancel)?;
        assert!(compacted["sourceEventSeq"].is_number(), "{compacted}");
        Ok((workspace, live))
    }

    #[test]
    fn restored_navigation_lands_on_the_original_messages_after_compaction() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (workspace, live) = record_and_compact(root.path(), 3)?;
        let history = InteractiveSessions::open(&root.path().join("sessions"))?
            .history(&workspace, "turn-navigation")?;
        assert_eq!(history.turn_outline.entries(), live.entries());
        assert_eq!(history.turn_outline.entries().len(), 3);
        assert!(
            history
                .surface
                .iter()
                .any(|event| event["data"]["source"]["kind"] == "compact-checkpoint")
        );
        let original = &history.turn_outline.entries()[0];
        assert!(original.prompt.starts_with("轮次导航题目 1"));
        assert!(original.prompt.ends_with('…'));
        assert_eq!(original.response, "轮次导航回复");
        assert!(history.shadowed_transcript.iter().any(|event| {
            event["data"]["content"][0]["text"]
                .as_str()
                .is_some_and(|text| text.starts_with("轮次导航题目 1"))
        }));
        let transcript = TranscriptRows::restore(&history);
        for index in 0..3 {
            let turn = transcript.outline.entries()[index].turn;
            let row = transcript.turn_anchor(turn).expect("known turn anchor");
            assert_eq!(transcript.turn_index_at(row), Some(index));
            assert!(matches!(transcript.get(row), Some(Row::TurnAnchor)));
            assert!(
                matches!(transcript.get(row + 1), Some(Row::Message(message))
                if message.text.starts_with(&format!("轮次导航题目 {}", index + 1)))
            );
        }
        assert_eq!(transcript.turn_anchor(100), None);
        Ok(())
    }
}
