use gpui::{Context, Div, ListOffset, Window, div, prelude::*, px};

use super::Conversation;

const TURN_RAIL_WIDTH: f32 = 40.;

impl Conversation {
    pub(super) fn center_column_width(&self, window: &Window) -> f32 {
        let vp_w = f32::from(window.viewport_size().width);
        let left_w = if self.left_sidebar_collapsed() {
            0.
        } else {
            self.left_sidebar_width()
        };
        let rightbar_open = self.embedded_plugin_page.is_none()
            && (self.embedded_sidebar_open
                || self.child_panel.is_some()
                || self.document_fullscreen().is_some());
        let right_w = if rightbar_open {
            let full = self
                .child_panel
                .as_ref()
                .map(|p| p.full)
                .or_else(|| self.document_fullscreen())
                .unwrap_or(self.embedded_sidebar_fullscreen);
            if full {
                vp_w
            } else {
                (vp_w * 0.45).clamp(300., (vp_w * 0.7).max(300.))
            }
        } else {
            0.
        };
        (vp_w - left_w - right_w).max(0.)
    }

    pub(super) fn turn_rail(&mut self, window: &Window, cx: &Context<Self>) -> Option<Div> {
        let _scope = self.selected_scope()?;
        let outline = &self.messages.outline;
        let count = outline.entries().len();
        if count < 2 {
            return None;
        }
        // Match upstream TurnNavigator.module.css @container (width<74px):
        // hide the floating turn rail when the left gutter beside the chat column is too narrow.
        let gutter = (self.center_column_width(window) - 712.) / 2.;
        if gutter < 74. {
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
        let viewport = window.viewport_size();
        let height =
            (count as f32 * 10. + 2.).min((f32::from(viewport.height) - 260.).clamp(28., 420.));
        let preview_width = (f32::from(viewport.width) - 350.).clamp(120., 300.);
        let rail = self.react_turn_rail(
            active
                .and_then(|index| outline.entries().get(index))
                .map(|entry| entry.turn),
            height,
            preview_width,
            cx,
        )?;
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
