use std::io::{self, BufRead, Read, Write};
use std::path::PathBuf;

use dshr_agent_core::InteractiveSessions;
use serde::Deserialize;

use crate::compatibility_host::permission_receipt;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    data_dir: PathBuf,
    workspace: PathBuf,
    session_id: String,
    preset: String,
}

pub(super) fn run() -> io::Result<()> {
    const MAX_INPUT: usize = 256 * 1024;
    let mut input = String::new();
    io::stdin()
        .lock()
        .take((MAX_INPUT + 1) as u64)
        .read_line(&mut input)?;
    if input.len() > MAX_INPUT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "permission request exceeds input limit",
        ));
    }
    let request: Request = serde_json::from_str(&input)?;
    let store = InteractiveSessions::open(&request.data_dir)?;
    let result = store.execute_permission_command(
        &request.workspace,
        &request.session_id,
        &request.preset,
    )?;
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, &permission_receipt(&result))?;
    writeln!(out)
}
