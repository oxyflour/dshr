use std::{
    cell::RefCell,
    env, fs, io,
    path::PathBuf,
    rc::Rc,
    time::{SystemTime, UNIX_EPOCH},
};

use gpui::{Canvas, Entity, Styled, canvas, px};
use serde::{Deserialize, Serialize};

use super::Conversation;

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BboxProbeConfig {
    pub(super) trigger_path: PathBuf,
    pub(super) output_dir: PathBuf,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Config {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    first_turn: Option<u64>,
    #[serde(default)]
    oldest_prefix: Option<String>,
    #[serde(default)]
    newest_prefix: Option<String>,
    #[serde(default)]
    report_path: Option<PathBuf>,
    #[serde(default)]
    bbox: Option<BboxProbeConfig>,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Initial,
    JumpPending,
    Oldest,
    ReturnPending,
    Latest,
    Finished,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    newest_frame_ms: u64,
    jump_requested_ms: u64,
    oldest_frame_ms: u64,
    return_requested_ms: u64,
    returned_frame_ms: u64,
}

struct State {
    config: Config,
    phase: Phase,
    report: Report,
}

#[derive(Clone)]
pub(super) struct RenderProbe(Rc<RefCell<State>>);

impl RenderProbe {
    pub(super) fn load() -> Option<Self> {
        let path = env::var_os("DSHR_RENDER_PROBE_CONFIG")?;
        let config = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
        Some(Self(Rc::new(RefCell::new(State {
            config,
            phase: Phase::Initial,
            report: Report::default(),
        }))))
    }

    pub(super) fn bbox_config(&self) -> Option<BboxProbeConfig> {
        self.0.borrow().config.bbox.clone()
    }

    pub(super) fn marker(
        &self,
        session: &str,
        text: &str,
        view: &Entity<Conversation>,
    ) -> Option<Canvas<()>> {
        let state = self.0.borrow();
        let target_session = state.config.session_id.as_deref()?;
        if session != target_session {
            return None;
        }
        let first_turn = state.config.first_turn?;
        let phase = state.phase;
        let prefix = match phase {
            Phase::Initial | Phase::Latest => state.config.newest_prefix.as_deref()?,
            Phase::Oldest => state.config.oldest_prefix.as_deref()?,
            _ => return None,
        };
        if !text.starts_with(prefix) {
            return None;
        }
        let probe = self.clone();
        let view = view.downgrade();
        Some(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    let visible = bounds.intersect(&window.content_mask().bounds);
                    if visible.size.height <= px(0.) || visible.size.width <= px(0.) {
                        return;
                    }
                    let mut state = probe.0.borrow_mut();
                    if state.phase != phase {
                        return;
                    }
                    match phase {
                        Phase::Initial => {
                            state.report.newest_frame_ms = now();
                            state.phase = Phase::JumpPending;
                            drop(state);
                            window.on_next_frame(move |_, cx| {
                                let mut state = probe.0.borrow_mut();
                                state.phase = Phase::Oldest;
                                state.report.jump_requested_ms = now();
                                drop(state);
                                let _ =
                                    view.update(cx, |view, cx| view.jump_to_turn(first_turn, cx));
                            });
                            window.request_animation_frame();
                        }
                        Phase::Oldest => {
                            state.report.oldest_frame_ms = now();
                            state.phase = Phase::ReturnPending;
                            drop(state);
                            window.on_next_frame(move |_, cx| {
                                let mut state = probe.0.borrow_mut();
                                state.phase = Phase::Latest;
                                state.report.return_requested_ms = now();
                                drop(state);
                                let _ = view.update(cx, Conversation::return_to_latest_turn);
                            });
                            window.request_animation_frame();
                        }
                        Phase::Latest => {
                            state.report.returned_frame_ms = now();
                            state.phase = Phase::Finished;
                            if let Err(error) = write_report(&state) {
                                eprintln!("desktop render probe: {error}");
                            }
                        }
                        _ => (),
                    }
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0(),
        )
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn write_report(state: &State) -> io::Result<()> {
    let Some(report_path) = state.config.report_path.as_ref() else {
        return Ok(());
    };
    let staged_path = report_path.with_extension("tmp");
    fs::write(&staged_path, serde_json::to_vec(&state.report)?)?;
    fs::rename(staged_path, report_path)
}
