#[cfg(windows)]
fn main() -> std::process::ExitCode {
    dshr_agent_core::run_cli()
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("dshr: native v4 session writing currently requires Windows");
    std::process::ExitCode::FAILURE
}
