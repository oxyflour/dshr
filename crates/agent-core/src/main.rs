#[cfg(windows)]
mod approval_cli;
#[cfg(windows)]
mod cli;
#[cfg(windows)]
mod fs_search;
#[cfg(windows)]
mod headless;
#[cfg(windows)]
mod instructions_cli;
#[cfg(windows)]
mod mcp_catalog;
#[cfg(windows)]
mod mcp_cli;
#[cfg(windows)]
mod mcp_native;
#[cfg(windows)]
mod mcp_stdio;
mod model_cli;
#[cfg(windows)]
mod permission_cli;
#[cfg(windows)]
mod plan_cli;
#[cfg(windows)]
mod plugin_manager_cli;
#[cfg(windows)]
mod plugins_cli;
#[cfg(windows)]
mod pwsh_native;
#[cfg(windows)]
mod shared_cordis_cli;
#[cfg(windows)]
mod shell_cli;
#[cfg(windows)]
mod shell_workspace;
#[cfg(windows)]
mod skills_cli;
#[cfg(windows)]
mod subagent_cli;
#[cfg(windows)]
mod subagent_delivery;
#[cfg(windows)]
mod system_prompt_cli;
#[cfg(windows)]
mod team_cli;
#[cfg(windows)]
mod todo;
#[cfg(windows)]
mod web_cli;
#[cfg(windows)]
mod web_markdown;
#[cfg(windows)]
mod web_native;
#[cfg(windows)]
mod windows_job;
#[cfg(windows)]
mod windows_shell_grant;
#[cfg(windows)]
mod windows_shell_token;
#[cfg(windows)]
mod workflow_cli;
#[cfg(windows)]
mod workspace_context;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--internal-windows-job"))
    {
        return match windows_job::run() {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("dshr Windows Job: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    let result = cli::run();
    #[cfg(feature = "agent-phase-timings")]
    dshr_agent_core::diagnostics::print_phase_timings();
    match result {
        Ok(code) => code,
        Err(error) => {
            eprintln!("dshr: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("dshr: native v4 session writing currently requires Windows");
    std::process::ExitCode::FAILURE
}
