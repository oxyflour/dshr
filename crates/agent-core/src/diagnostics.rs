use std::cell::RefCell;
use std::time::Instant;

use serde::Serialize;

thread_local! {
    static TIMINGS: RefCell<Timings> = RefCell::default();
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Timings {
    pub(crate) session_open: Timing,
    pub(crate) projection_restore: Timing,
    pub(crate) turn_recovery: Timing,
    pub(crate) history_surface: Timing,
    pub(crate) request_cache: Timing,
    pub(crate) request_projection: Timing,
    pub(crate) request_json: Timing,
    pub(crate) http_post: Timing,
    pub(crate) http_send: Timing,
    pub(crate) http_send_api: Timing,
    pub(crate) winhttp_connection_acquire: Timing,
    pub(crate) winhttp_send_headers: Timing,
    pub(crate) winhttp_send_body: Timing,
    pub(crate) winhttp_receive_headers: Timing,
    pub(crate) http_headers: Timing,
    pub(crate) response_read: Timing,
    pub(crate) sse_decode: Timing,
    pub(crate) tool_invoke: Timing,
    pub(crate) session_commit: Timing,
    pub(crate) persistence_append: Timing,
    pub(crate) mcp_http_client: Timing,
    pub(crate) mcp_http_negotiation: Timing,
    pub(crate) mcp_catalog: Timing,
    pub(crate) mcp_schema_validation: Timing,
    pub(crate) query_native: Timing,
    pub(crate) query_original_open: Timing,
    pub(crate) query_original: Timing,
    pub(crate) query_catalog_read: Timing,
    pub(crate) image_worker_open: Timing,
    pub(crate) image_save: Timing,
    pub(crate) image_save_native: Timing,
    pub(crate) image_project: Timing,
    pub(crate) image_project_native: Timing,
    pub(crate) image_price: Timing,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Timing {
    calls: usize,
    total_ms: f64,
}

pub(crate) struct Timer {
    start: Instant,
    select: fn(&mut Timings) -> &mut Timing,
}

pub(crate) fn record(select: fn(&mut Timings) -> &mut Timing, elapsed_ms: f64) {
    TIMINGS.with_borrow_mut(|timings| {
        let timing = select(timings);
        timing.calls += 1;
        timing.total_ms += elapsed_ms;
    });
}

impl Timer {
    pub(crate) fn start(select: fn(&mut Timings) -> &mut Timing) -> Self {
        Self {
            start: Instant::now(),
            select,
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        let elapsed = self.start.elapsed().as_secs_f64() * 1000.0;
        record(self.select, elapsed);
    }
}

pub enum McpPhase {
    HttpClient,
    HttpNegotiation,
    Catalog,
    SchemaValidation,
}

pub fn mcp_timer(phase: McpPhase) -> impl Drop {
    let select: fn(&mut Timings) -> &mut Timing = match phase {
        McpPhase::HttpClient => |row| &mut row.mcp_http_client,
        McpPhase::HttpNegotiation => |row| &mut row.mcp_http_negotiation,
        McpPhase::Catalog => |row| &mut row.mcp_catalog,
        McpPhase::SchemaValidation => |row| &mut row.mcp_schema_validation,
    };
    Timer::start(select)
}

pub fn print_phase_timings() {
    TIMINGS.with_borrow(|timings| {
        if (timings.session_open.calls > 0
            || timings.query_native.calls > 0
            || timings.query_original_open.calls > 0)
            && let Ok(report) = serde_json::to_string(timings)
        {
            eprintln!("DSHR_AGENT_PHASES {report}");
        }
    });
    if let Some(report) = dshr_session_log::write_timings::report() {
        eprintln!("DSHR_SESSION_WRITE {report}");
    }
    if let Some(report) = dshr_session_log::write_timings::read_report() {
        eprintln!("DSHR_SESSION_READ {report}");
    }
}
