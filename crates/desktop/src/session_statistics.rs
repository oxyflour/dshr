pub(crate) mod tests {
    use std::{
        fs, io,
        path::{Path, PathBuf},
    };

    use dshr_agent_core::{
        Cancellation, InteractiveSessions, InteractiveTurn, Notification, SessionStats,
        SessionStatsEvent, SessionTokenTotals, TurnOutcome, run_interactive_turn,
    };

    use crate::conversation::session_transcript::TranscriptRows;

    pub(crate) fn record_statistics_session(home: &Path) -> io::Result<(PathBuf, SessionStats)> {
        let workspace = home.join("workspace");
        let data_dir = home.join("sessions");
        let script = home.join("model.json");
        fs::create_dir(&workspace)?;
        fs::write(&script, r#"[{"text":["一","二"],"delay_ms":4}]"#)?;
        let mut live = SessionStats::default();
        for prompt in ["第一次提问", "再次提问"] {
            let result = run_interactive_turn(
                InteractiveTurn {
                    data_dir: data_dir.clone(),
                    dsh_home: home.to_owned(),
                    workspace: workspace.clone(),
                    session_id: "stats".into(),
                    prompt: prompt.into(),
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
                &Cancellation::default(),
                &mut |notice| {
                    if let Notification::Committed { event, .. } = notice
                        && let Some(event) = SessionStatsEvent::capture(event)
                    {
                        live.apply(event);
                    }
                    Ok(())
                },
                None,
            )?;
            assert_eq!(result, TurnOutcome::Completed);
        }
        Ok((workspace, live))
    }

    #[test]
    fn live_statistics_match_reopened_native_history() -> io::Result<()> {
        let fixture = tempfile::tempdir()?;
        let (workspace, live) = record_statistics_session(fixture.path())?;
        let store = InteractiveSessions::open(&fixture.path().join("sessions"))?;
        let saved = store.history(&workspace, "stats")?;
        let restored = TranscriptRows::restore(&saved);
        assert_eq!(restored.stats.totals, live.totals);
        assert_eq!(restored.stats.tokens, live.tokens);
        assert_eq!(restored.stats.totals.turns, 2);
        assert_eq!(restored.stats.totals.steps, 2);
        assert_eq!(restored.stats.totals.ttft_steps, 2);
        assert!(restored.stats.totals.llm_ms > 0);
        assert_eq!(restored.stats.tokens, SessionTokenTotals::default());
        Ok(())
    }
}
