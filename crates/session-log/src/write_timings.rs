use std::cell::RefCell;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

thread_local! {
    static TIMINGS: RefCell<[Timing; NAMES.len()]> = const { RefCell::new([Timing::ZERO; NAMES.len()]) };
}

#[derive(Clone, Copy)]
pub(crate) enum Phase {
    Encode,
    Position,
    Write,
    Sync,
    Catalog,
    Lease,
    Generation,
    Open,
    Read,
    DecodeFrames,
    DecodeRows,
    ValidateEvents,
    ValidateRelationships,
}

const NAMES: [&str; 13] = [
    "encode",
    "position",
    "write",
    "sync",
    "catalog",
    "lease",
    "generation",
    "open",
    "read",
    "decodeFrames",
    "decodeRows",
    "validateEvents",
    "validateRelationships",
];

#[derive(Clone, Copy)]
struct Timing {
    calls: usize,
    total: Duration,
}

impl Timing {
    const ZERO: Self = Self {
        calls: 0,
        total: Duration::ZERO,
    };
}

pub(crate) fn measure<T>(phase: Phase, action: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = action();
    let elapsed = start.elapsed();
    TIMINGS.with_borrow_mut(|timings| {
        let timing = &mut timings[phase as usize];
        timing.calls += 1;
        timing.total += elapsed;
    });
    result
}

pub fn report() -> Option<Value> {
    report_phases(0..Phase::Catalog as usize)
}

pub fn read_report() -> Option<Value> {
    report_phases(Phase::Catalog as usize..NAMES.len())
}

fn report_phases(range: std::ops::Range<usize>) -> Option<Value> {
    TIMINGS.with_borrow(|timings| {
        let names = &NAMES[range.clone()];
        let phases = &timings[range];
        phases.iter().any(|timing| timing.calls != 0).then(|| {
            Value::Object(names.iter().zip(phases)
                .map(|(&name, timing)| (name.to_owned(), json!({
                    "calls": timing.calls, "totalMs": timing.total.as_secs_f64() * 1000.0
                }))).collect())
        })
    })
}

macro_rules! measure_write {
    ($phase:ident, $action:expr) => {
        $crate::write_timings::measure($crate::write_timings::Phase::$phase, || $action)
    };
}

pub(crate) use measure_write;
