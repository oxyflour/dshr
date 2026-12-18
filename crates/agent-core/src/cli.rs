use std::collections::BTreeSet;
use std::env;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use cordis_core::{FiberState, Plugin, PreparedPlugin};
use dshr_agent_core::{
    Agent, ApprovalPolicy, ApprovalRequest, Cancellation, CompactionConfig, DeepSeekModel,
    DeepSeekRequestOptions, FilesOptions, GoalSettings, GoalTool, ImageBackend, ImageConfig, Model,
    ModelRequestMetadata, ModelRetryPolicy, Notification, PersistenceBackend, PersistenceConfig,
    PersistencePlugin, PersistenceSelection, PersistenceService, QueryBackend, ReasoningEffort,
    RepeatToolReminder, SandboxMode, ScriptedModel, Session, SessionLocation, SessionModel,
    SessionQuery, SessionTitles, Tool, ToolCall, ToolDefinition, ToolExecution, ToolReply,
    TurnBoundary, TurnOutcome, add_file_approval_fields, retain_tool_text,
};
use dshr_plugin_host::{
    DesktopShellConfig, DesktopWebConfig, HumanCommandExecutor, JOB_TOOLS, ShellAclBackend,
    ShellSettings, TitleChange, TitleProviderSettings, TitleSettings, ToolChainSettings,
    ToolWorker, WEB_TOOLS, WebSettings, feedback_telemetry_config, is_mcp_tool,
    profile::ProfilePlan,
};
use dshr_session_log::{Encoding, SessionPersistence};
use serde::Deserialize;
use serde_json::{Value, json};
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};

use crate::approval_cli::ApprovalInput;
use crate::fs_search::{FileMutations, FileToolSelection, SpillStore, ToolBackend, WorkspaceFiles};
use crate::instructions_cli::{InstructionSettings, WorkspaceInstructions};
use crate::interactive_connection::{
    InteractiveConnection, MODEL_ENDPOINT, connection_environment,
};
use crate::interactive_delegation::{InteractiveDelegation, ObserveInteractiveChild};
use crate::mcp_cli::{McpBridge, McpSelection};
use crate::model_cli::Selection;
use crate::office_cli::{NAMES as OFFICE_TOOLS, WorkspaceOffice};
use crate::permission::{ApprovalDecision, ApprovalResponder};
use crate::shared_cordis_cli::SharedCordis;
use crate::shell_cli::ShellBridge;
use crate::skills_cli::{SkillSettings, WorkspaceSkills};
use crate::subagent_cli::{
    CHILD_GUIDANCE, ChildRunner, DesktopSubagentTree, FORK_TOOL, INTERRUPT_TOOL, SEND_TOOL,
    SPAWN_TOOL, SubagentTurnOwner, Subagents, validate_composition,
};
use crate::subagent_control::{ControlTool, InteractiveControl};
use crate::subagent_delivery::ChildInbox;
use crate::subagent_models::{self, ChildModelPolicy, DISCOVERY_TOOL};
use crate::system_prompt_cli::SystemPromptSettings;
use crate::team_cli::{
    RUN_CODE, TEAM_TOOLS, TeamBridge, TeamSettings, WORKFLOW, is_collaboration_tool,
};
use crate::web_cli::{WebBridge, WebSelection};
use crate::workspace_dependencies::{NAME as WORKSPACE_DEPENDENCIES, WorkspaceDependencies};

const USAGE: &str = "\
dshr run --session ID [--script FILE | --model ID] [--workspace DIR]
         [--reasoning-effort off|low|high|max]
         [--attach-image FILE]... [--image-ingest rust|dsh] [--image-projection rust|dsh]
         [--image-transport inline|files] [--workspace-instructions] [--instructions-backend rust|dsh]
         [--dsh-tools] [--todo-backend rust|dsh] [--fs-search] [--fs-read] [--fs-write] [--fs-edit] [--fs-working-directory]
         [--working-directory-backend rust|dsh] [--skill-backend rust|dsh]
         [--permission-mode PRESET] [--approval-policy ask|never] [--add-dir DIR]...
         [--approval-stdio]
         [--allow-tool NAME] [--cancel-after-ms MS] [--json] -- PROMPT
dshr headless [--session-id ID] [--json] [run options] [-- PROMPT | -- -]
dshr --profile headless [--patch FILE]... [--json] [--session-id ID] [-- TASK | -- -]
dshr history --session ID [--workspace DIR]
dshr export-headless --session ID --output-data-dir NEW_DIR
dshr projections --session ID [--workspace DIR]
dshr compact --session ID [--workspace DIR] [--cancel-after-ms MS] [--json]
dshr run --session ID --dsh-install DIR [--json] -- '/feedback TEXT'
dshr run --session ID --dsh-install DIR [--json] -- '/goal [OBJECTIVE | edit OBJECTIVE | pause | resume | clear]'
dshr run --profile FILE --session ID [--json] -- '/plan [off|MESSAGE]'
dshr stat --session ID
dshr list
dshr query [--request FILE] [--query-backend rust|dsh] [--dsh-install DIR]
dshr title --session ID [--workspace DIR] [--rename TITLE | --refresh]
dshr profile --dsh-install DIR [--dsh-home DIR] [--profile NAME]
             [--patch FILE]... [--dump-default-config | --settings | --edit-settings FILE]
             [--plugins | --bundles | --set-plugin ENTRY STATE | --set-bundle NAME STATE
              | --install-bundle SPEC | --update-bundle NAME VERSION | --remove-bundle NAME]
dshr plugins DSH_INSTALL_DIR

Supply --data-dir DIR or set dataDir in --profile FILE for session commands.
Plugin management STATE is enabled or disabled.
Session commands accept --persistence rust|dsh and --dsh-install DIR.
Explicit flags override the profile. Rust persistence is the default.
DeepSeek Messages uses DEEPSEEK_API_KEY and optional DEEPSEEK_BASE_URL by default.
An explicit DSH profile may set llm-deepseek.config.apiKeyEnv and baseURL.
--attach-image stores standard images in Rust. Images requiring normalization use --dsh-install.
--image-ingest selects the admission backend for new image files.
--image-projection selects stored image projection and pricing. Standard images use Rust by default.
--image-transport files enables DeepSeek Files uploads and cross-run reuse. The default is inline.
--workspace-instructions enables DSH workspace instructions. Original rendering requires --dsh-install.
--instructions-backend selects an explicit workspace instruction backend.
--allow-tool skill loads filesystem skills. --skill-backend dsh uses the locked original packages.
--allow-tool pwsh enables the PowerShell tool in the session sandbox.
--allow-tool job_list, job_output or job_kill enables that original job control.
--shell-job-backend rust|dsh selects the PowerShell Windows Job runner. Requires a DSH installation.
--shell-acl-backend rust|dsh selects the standard PowerShell ACL runner. The default uses Rust for read-only and supported workspace-write.
--shell-tool-backend rust|dsh overrides the standard foreground PowerShell tool backend. By default, reuse an existing Node worker or run in Rust.
--allow-tool mcp__SERVER__TOOL grants an exact tool from a configured DSH mcp-client.
--mcp-backend auto|rust|dsh overrides plugins.mcp-client. The default is auto.
--allow-tool list_mcp_resources, list_mcp_resource_templates or read_mcp_resource grants that resource operation.
--allow-tool web_search or web_fetch grants that Web tool from the locked DSH installation.
--web-fetch-backend auto|rust|dsh selects HTTP web_fetch. The default is auto.
--allow-tool todo_write registers and grants the native tool in standard configurations.
--allow-tool subagent enables fresh one-shot delegation on the DeepSeek adapter.
--allow-tool subagent_fork enables one-shot delegation with settled conversation history.
--allow-tool workflow enables the locked workflow tool for a confined session. Grant a job tool for background execution.
--allow-tool run_code selects per-call Node PTC and exposes granted Team and text file tools as program bindings.
--ptc-startup auto|eager selects when to load the Node PTC worker. The default is auto.
--allow-tool get_goal, create_goal or update_goal grants that Rust goal operation.
--allow-tool exit_plan_mode grants the original review tool after entering plan mode.
--allow-tool team_task_create, team_task_list, team_task_get or team_task_update grants
         an original Team tool when Team mode is enabled for the root session.
--allow-tool list_agents or wait_agent grants the original subagent control tool
         for the active root session.
--allow-tool send_message grants durable messages to compatible continuable children.
--allow-tool interrupt_agent requires interrupt in the subagent control profile.
--dsh-tools registers the original todo_write tool. Grant it with --allow-tool todo_write.
--todo-backend rust|dsh overrides the todo_write implementation.
--fs-search registers glob and grep. Use --allow-tool glob or --allow-tool grep to grant access.
--fs-read registers read. Use --allow-tool read to grant access.
--allow-tool read_image registers a workspace-scoped image read on supported DeepSeek routes.
--fs-write and --fs-edit register write and edit. Grant each with --allow-tool.
--fs-working-directory registers working_directory. Allow it with --allow-tool working_directory.
--working-directory-backend rust|dsh selects the directory tool implementation.
--search-backend rust|dsh overrides the profile's tool-fs-search implementation.
--read-backend rust|dsh overrides the profile's text read implementation.
--mutation-backend rust|dsh selects the write and edit implementation.
Existing sessions are looked up across workspaces when --workspace is omitted.
headless reads stdin when the task is omitted or is -, and adopts only an existing
session in the selected workspace when --session-id is present.
headless --json emits the DSH Headless event stream.
--approval-stdio accepts one-shot approval through the console or through JSON Lines
on stdin/stdout with --json. Supply the task as an argument.
The default model is deepseek-flash. --script selects an offline adapter.
Each step accepts text (an array of chunks), calls, and delay_ms.";

static CONSOLE_CANCEL: OnceLock<Cancellation> = OnceLock::new();

pub fn run() -> io::Result<ExitCode> {
    let mut args = env::args_os().skip(1);
    let command = args.next().unwrap_or_else(|| "--help".into());
    if command == "--help" || command == "-h" {
        println!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    }
    if command == "--version" {
        println!("dshr {}", env!("CARGO_PKG_VERSION"));
        return Ok(ExitCode::SUCCESS);
    }

    if command == "--profile" {
        return run_named_profile(args.next(), args.collect());
    }
    if let Some(name) = command
        .to_str()
        .and_then(|arg| arg.strip_prefix("--profile="))
    {
        return run_named_profile(Some(name.into()), args.collect());
    }
    if command
        .to_str()
        .is_some_and(|name| name.eq_ignore_ascii_case("desktop"))
    {
        return run_named_profile(Some(command), args.collect());
    }
    let mut args = args.peekable();
    if args
        .peek()
        .is_some_and(|arg| arg == "--help" || arg == "-h")
    {
        println!("{USAGE}");
        return Ok(ExitCode::SUCCESS);
    }
    match command.to_str() {
        Some("run") => with_persistence(Options::parse(args, Mode::Run)?, run_turn),
        Some("headless") => {
            let args: Vec<_> = args.collect();
            let result = Options::parse(args.iter().cloned(), Mode::Headless)
                .and_then(|options| with_persistence(options, run_turn));
            if let Err(error) = &result
                && crate::headless::requests_json(&args)
            {
                crate::headless::report_error(error)?;
            }
            result
        }
        Some("history") => with_persistence(Options::parse(args, Mode::History)?, read_history),
        Some("export-headless") => export_headless(Options::parse(args, Mode::ExportHeadless)?),
        Some("projections") => {
            with_persistence(Options::parse(args, Mode::Projections)?, projections)
        }
        Some("stat") => with_persistence(Options::parse(args, Mode::Stat)?, session_stat),
        Some("list") => with_persistence(Options::parse(args, Mode::List)?, session_list),
        Some("query") => session_query(Options::parse(args, Mode::Query)?),
        Some("title") => with_persistence(Options::parse(args, Mode::Title)?, session_title),
        Some("compact") => with_persistence(Options::parse(args, Mode::Compact)?, compact_session),
        Some("profile") => crate::plugins_cli::profile(args),
        Some("plugins") => crate::plugins_cli::control(args),
        _ => Err(input_error(
            "expected run, history, export-headless, projections, compact, stat, list, query, title, profile, or plugins (see --help)",
        )),
    }
}

fn run_named_profile(name: Option<OsString>, args: Vec<OsString>) -> io::Result<ExitCode> {
    use crate::headless;

    let Some(name) = name else {
        eprintln!("error: option '--profile <name>' argument missing");
        return Ok(ExitCode::FAILURE);
    };
    let name = unicode(name, "profile name")?;
    if name.eq_ignore_ascii_case("desktop") {
        eprintln!("error: profile \"desktop\" is managed exclusively by the desktop application");
        return Ok(ExitCode::FAILURE);
    }
    if name.is_empty() {
        eprintln!("error: --profile needs a name");
        return Ok(ExitCode::FAILURE);
    }
    if name != "headless" {
        return Err(input_error(format!(
            "unsupported launch profile {name:?}; use headless"
        )));
    }

    let mut args = args.into_iter().peekable();
    let mut patches = Vec::new();
    while let Some(flag) = args.peek().and_then(|arg| arg.to_str()) {
        let patch = if flag == "--patch" {
            args.next();
            let Some(path) = args.next() else {
                eprintln!("error: option '--patch <path>' argument missing");
                return Ok(ExitCode::FAILURE);
            };
            path
        } else if let Some(path) = flag.strip_prefix("--patch=") {
            let path = OsString::from(path);
            args.next();
            path
        } else if flag == "--profile" || flag.starts_with("--profile=") {
            eprintln!("error: select a profile only once");
            return Ok(ExitCode::FAILURE);
        } else {
            break;
        };
        if patch.is_empty() {
            eprintln!("error: --patch needs a path");
            return Ok(ExitCode::FAILURE);
        }
        patches.push(PathBuf::from(patch));
    }
    let args: Vec<_> = args.collect();
    let json = headless::named_requests_json(&args);
    let parsed = match headless::named_args(&args) {
        Ok(None) => {
            println!("{}", headless::NAMED_HELP);
            return Ok(ExitCode::SUCCESS);
        }
        Ok(Some(args)) => Options::parse(args.into_iter(), Mode::Headless),
        Err(error) => Err(error),
    };
    let mut options = match parsed {
        Ok(options) => options,
        Err(error) => {
            if json {
                headless::report_error(&error)?;
            } else {
                eprintln!("error: {error}");
            }
            return Ok(ExitCode::FAILURE);
        }
    };
    options.named_headless_patches = Some(patches);
    let result =
        headless::read_task(options.prompt.take(), headless::TASK_REQUIRED).and_then(|prompt| {
            options.prompt = Some(prompt);
            with_persistence(options, run_turn)
        });
    if let Err(error) = &result
        && json
    {
        headless::report_error(error)?;
    }
    result
}

fn with_persistence(
    mut options: Options,
    command: impl FnOnce(Options, PersistenceBackend) -> io::Result<ExitCode>,
) -> io::Result<ExitCode> {
    let config = options.persistence_config()?;
    let context = crate::runtime::persistence_scope();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let input = PersistencePlugin.prepare(config)?;
    let fiber = runtime
        .block_on(context.spawn(PreparedPlugin::from_input(PersistencePlugin, input)))
        .map_err(io::Error::other)?;
    let result = runtime
        .block_on(fiber.ready())
        .map_err(io::Error::other)
        .and_then(|state| {
            if state != FiberState::Active {
                return Err(io::Error::other(
                    "session persistence service did not activate",
                ));
            }
            context
                .try_service::<PersistenceService>()
                .map_err(io::Error::other)
        })
        .and_then(|store| command(options, store.0.clone()));
    let disposed = runtime.block_on(fiber.dispose()).map_err(io::Error::other);
    result.and_then(|code| disposed.map(|()| code))
}

#[derive(Clone, Default)]
struct Options {
    root: Option<PathBuf>,
    profile: Option<PathBuf>,
    named_headless_patches: Option<Vec<PathBuf>>,
    persistence: Option<StorageMode>,
    workspace: Option<PathBuf>,
    id: Option<String>,
    script: Option<PathBuf>,
    request_file: Option<PathBuf>,
    query_backend: QueryBackend,
    output_data_dir: Option<PathBuf>,
    model: Option<String>,
    interactive_default_model: Option<SessionModel>,
    interactive_plan_section: Option<String>,
    interactive_todo_parallel: Option<bool>,
    interactive_present: Option<usize>,
    workspace_changes: Option<crate::DesktopWorkspaceChanges>,
    desktop_skills: Option<crate::DesktopSkills>,
    workspace_dependencies: Option<crate::DesktopWorkspaceDependencies>,
    desktop_office: Option<crate::DesktopOffice>,
    office_grants: BTreeSet<String>,
    interactive_questions: Option<InteractiveQuestions>,
    interactive_web: Option<InteractiveWeb>,
    interactive_shell: Option<InteractiveShell>,
    desktop_shell_sessions: Option<Arc<crate::DesktopShellSessions>>,
    desktop_title_tasks: Option<Arc<crate::DesktopTitleTasks>>,
    desktop_image_runtime: Option<PathBuf>,
    interactive_ptc: Option<InteractivePtc>,
    desktop_team: Option<InteractiveTeam>,
    desktop_mcp: Option<crate::DesktopMcp>,
    interactive_default_permission: Option<crate::InteractivePermissionPreset>,
    interactive_provider_home: Option<PathBuf>,
    interactive_delegation: Option<InteractiveDelegation>,
    desktop_subagent_tree: Option<Arc<DesktopSubagentTree>>,
    delegated_request: Option<DeepSeekRequestOptions>,
    workflow_route: crate::workflow_cli::ChildRoute,
    structured_output: Option<Value>,
    reasoning_effort: Option<ReasoningEffort>,
    images: Vec<PathBuf>,
    image_backend: ImageBackend,
    image_ingest_backend: ImageBackend,
    image_files: bool,
    prompt: Option<String>,
    json: bool,
    headless: bool,
    cancel_after: Option<u64>,
    allow: BTreeSet<String>,
    permission_mode: Option<String>,
    additional_writable_roots: Vec<PathBuf>,
    approval_policy: Option<ApprovalPolicy>,
    approval_stdio: bool,
    installation: Option<PathBuf>,
    rename: Option<String>,
    refresh_title: bool,
    dsh_plan: Option<ProfilePlan>,
    dsh_home: Option<PathBuf>,
    dsh_overlays: Vec<PathBuf>,
    shared_host: Option<Arc<SharedCordis>>,
    dsh_tools: bool,
    fs_search: bool,
    fs_read: bool,
    fs_write: bool,
    fs_edit: bool,
    fs_working_directory: bool,
    directory_backend: Option<ToolBackend>,
    workspace_instructions: bool,
    instructions_backend: Option<ToolBackend>,
    search_backend: Option<ToolBackend>,
    read_backend: Option<ToolBackend>,
    mutation_backend: Option<ToolBackend>,
    todo_backend: Option<ToolBackend>,
    skill_backend: Option<ToolBackend>,
    shell_job_backend: Option<ToolBackend>,
    shell_acl_backend: Option<ToolBackend>,
    shell_tool_backend: Option<ToolBackend>,
    mcp_backend: Option<McpSelection>,
    web_fetch_backend: WebSelection,
    eager_ptc_startup: bool,
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum StorageMode {
    #[default]
    Rust,
    Dsh,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Profile {
    data_dir: Option<PathBuf>,
    dsh_install: Option<PathBuf>,
    dsh_profile: Option<DshProfile>,
    #[serde(default)]
    plugins: ProfilePlugins,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DshProfile {
    name: String,
    home: Option<PathBuf>,
    #[serde(default)]
    patches: Vec<PathBuf>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfilePlugins {
    #[serde(rename = "session-persistence-jsonl")]
    persistence: Option<StorageMode>,
    #[serde(rename = "tool-fs-search")]
    search: Option<ToolBackend>,
    #[serde(rename = "tool-fs")]
    read: Option<ToolBackend>,
    #[serde(rename = "tool-todo")]
    todo: Option<ToolBackend>,
    #[serde(rename = "mcp-client")]
    mcp: Option<McpSelection>,
    #[serde(rename = "subprocess")]
    subprocess: Option<ToolBackend>,
}

impl Profile {
    fn read(path: &Path) -> io::Result<Self> {
        let path = std::path::absolute(path)?;
        let directory = path
            .parent()
            .ok_or_else(|| input_error("profile must name a file"))?;
        let bytes = std::fs::read(&path)?;
        let contents = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        let mut profile: Self = serde_json::from_slice(contents)
            .map_err(|error| input_error(format!("invalid profile {}: {error}", path.display())))?;
        profile.data_dir = profile.data_dir.map(|root| directory.join(root));
        profile.dsh_install = profile.dsh_install.map(|install| directory.join(install));
        if let Some(dsh) = &mut profile.dsh_profile {
            dsh.home = dsh.home.take().map(|home| directory.join(home));
            dsh.patches
                .iter_mut()
                .for_each(|path| *path = directory.join(&*path));
        }
        Ok(profile)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Run,
    Headless,
    Compact,
    History,
    ExportHeadless,
    Projections,
    Title,
    Stat,
    List,
    Query,
}

impl Options {
    fn parse(mut args: impl Iterator<Item = OsString>, mode: Mode) -> io::Result<Self> {
        let headless = mode == Mode::Headless;
        let is_run = headless || mode == Mode::Run;
        let mut options = Self {
            headless,
            ..Self::default()
        };
        while let Some(flag) = args.next() {
            let next = |args: &mut dyn Iterator<Item = OsString>| {
                args.next().ok_or_else(|| {
                    input_error(format!("missing value for {}", flag.to_string_lossy()))
                })
            };
            match flag.to_str() {
                Some("--data-dir") => options.root = Some(next(&mut args)?.into()),
                Some("--profile") => options.profile = Some(next(&mut args)?.into()),
                Some("--persistence") if mode != Mode::ExportHeadless => {
                    options.persistence = Some(match next(&mut args)?.to_str() {
                        Some("rust") => StorageMode::Rust,
                        Some("dsh") => StorageMode::Dsh,
                        _ => return Err(input_error("--persistence expects rust or dsh")),
                    });
                }
                Some("--workspace")
                    if !matches!(
                        mode,
                        Mode::Stat | Mode::List | Mode::Query | Mode::ExportHeadless
                    ) =>
                {
                    options.workspace = Some(next(&mut args)?.into())
                }
                Some("--session") if !matches!(mode, Mode::List | Mode::Query | Mode::Headless) => {
                    options.id = Some(unicode(next(&mut args)?, "session id")?)
                }
                Some("--session-id") if headless => {
                    let id = unicode(next(&mut args)?, "session id")?;
                    if id.trim().is_empty() {
                        return Err(input_error("--session-id requires a non-empty session id"));
                    }
                    options.id = Some(id);
                }
                Some("--dsh-install") => options.installation = Some(next(&mut args)?.into()),
                Some("--rename") if mode == Mode::Title => {
                    options.rename = Some(unicode(next(&mut args)?, "title")?)
                }
                Some("--refresh") if mode == Mode::Title => options.refresh_title = true,
                Some("--script") if is_run => options.script = Some(next(&mut args)?.into()),
                Some("--request") if mode == Mode::Query => {
                    options.request_file = Some(next(&mut args)?.into())
                }
                Some("--query-backend") if mode == Mode::Query => {
                    options.query_backend = match next(&mut args)?.to_str() {
                        Some("rust") => QueryBackend::Rust,
                        Some("dsh") => QueryBackend::Dsh,
                        _ => return Err(input_error("--query-backend must be rust or dsh")),
                    };
                }
                Some("--output-data-dir") if mode == Mode::ExportHeadless => {
                    options.output_data_dir = Some(next(&mut args)?.into())
                }
                Some("--model") if is_run => {
                    options.model = Some(unicode(next(&mut args)?, "model id")?)
                }
                Some("--reasoning-effort") if is_run => {
                    let effort = unicode(next(&mut args)?, "reasoning effort")?;
                    options.reasoning_effort = Some(ReasoningEffort::parse(&effort)?);
                }
                Some("--attach-image") if is_run => options.images.push(next(&mut args)?.into()),
                Some("--image-ingest") if is_run => {
                    options.image_ingest_backend = match next(&mut args)?.to_str() {
                        Some("rust") => ImageBackend::Rust,
                        Some("dsh") => ImageBackend::Dsh,
                        _ => return Err(input_error("--image-ingest must be rust or dsh")),
                    };
                }
                Some("--image-projection") if is_run => {
                    options.image_backend = match next(&mut args)?.to_str() {
                        Some("rust") => ImageBackend::Rust,
                        Some("dsh") => ImageBackend::Dsh,
                        _ => return Err(input_error("--image-projection must be rust or dsh")),
                    };
                }
                Some("--image-transport") if is_run || mode == Mode::Compact => {
                    options.image_files = match next(&mut args)?.to_str() {
                        Some("inline") => false,
                        Some("files") => true,
                        _ => return Err(input_error("--image-transport must be inline or files")),
                    }
                }
                Some("--json") if is_run || mode == Mode::Compact => options.json = true,
                Some("--dsh-tools") if is_run => options.dsh_tools = true,
                Some("--fs-search") if is_run => options.fs_search = true,
                Some("--fs-read") if is_run => options.fs_read = true,
                Some("--fs-write") if is_run => options.fs_write = true,
                Some("--fs-edit") if is_run => options.fs_edit = true,
                Some("--fs-working-directory") if is_run => options.fs_working_directory = true,
                Some("--working-directory-backend") if is_run => {
                    options.directory_backend = Some(match next(&mut args)?.to_str() {
                        Some("rust") => ToolBackend::Rust,
                        Some("dsh") => ToolBackend::Dsh,
                        _ => {
                            return Err(input_error(
                                "--working-directory-backend must be rust or dsh",
                            ));
                        }
                    });
                }
                Some("--skill-backend") if is_run => {
                    options.skill_backend = Some(match next(&mut args)?.to_str() {
                        Some("rust") => ToolBackend::Rust,
                        Some("dsh") => ToolBackend::Dsh,
                        _ => return Err(input_error("--skill-backend must be rust or dsh")),
                    });
                }
                Some("--shell-job-backend") if is_run => {
                    options.shell_job_backend = Some(match next(&mut args)?.to_str() {
                        Some("rust") => ToolBackend::Rust,
                        Some("dsh") => ToolBackend::Dsh,
                        _ => return Err(input_error("--shell-job-backend must be rust or dsh")),
                    });
                }
                Some("--shell-acl-backend") if is_run => {
                    options.shell_acl_backend = Some(match next(&mut args)?.to_str() {
                        Some("rust") => ToolBackend::Rust,
                        Some("dsh") => ToolBackend::Dsh,
                        _ => return Err(input_error("--shell-acl-backend must be rust or dsh")),
                    });
                }
                Some("--shell-tool-backend") if is_run => {
                    options.shell_tool_backend = Some(match next(&mut args)?.to_str() {
                        Some("rust") => ToolBackend::Rust,
                        Some("dsh") => ToolBackend::Dsh,
                        _ => return Err(input_error("--shell-tool-backend must be rust or dsh")),
                    });
                }
                Some("--mcp-backend") if is_run => {
                    options.mcp_backend = Some(match next(&mut args)?.to_str() {
                        Some("rust") => McpSelection::Rust,
                        Some("dsh") => McpSelection::Dsh,
                        Some("auto") => McpSelection::Auto,
                        _ => return Err(input_error("--mcp-backend must be auto, rust or dsh")),
                    });
                }
                Some("--ptc-startup") if is_run => {
                    options.eager_ptc_startup = match next(&mut args)?.to_str() {
                        Some("auto") => false,
                        Some("eager") => true,
                        _ => return Err(input_error("--ptc-startup must be auto or eager")),
                    };
                }
                Some("--web-fetch-backend") if is_run => {
                    options.web_fetch_backend = match next(&mut args)?.to_str() {
                        Some("auto") => WebSelection::Auto,
                        Some("rust") => WebSelection::Rust,
                        Some("dsh") => WebSelection::Dsh,
                        _ => {
                            return Err(input_error(
                                "--web-fetch-backend must be auto, rust or dsh",
                            ));
                        }
                    };
                }
                Some("--workspace-instructions") if is_run => options.workspace_instructions = true,
                Some("--instructions-backend") if is_run => {
                    options.instructions_backend = Some(match next(&mut args)?.to_str() {
                        Some("rust") => ToolBackend::Rust,
                        Some("dsh") => ToolBackend::Dsh,
                        _ => return Err(input_error("--instructions-backend must be rust or dsh")),
                    });
                }
                Some("--search-backend") if is_run => {
                    options.search_backend = Some(match next(&mut args)?.to_str() {
                        Some("rust") => ToolBackend::Rust,
                        Some("dsh") => ToolBackend::Dsh,
                        _ => return Err(input_error("--search-backend must be rust or dsh")),
                    });
                }
                Some("--read-backend") if is_run => {
                    options.read_backend = Some(match next(&mut args)?.to_str() {
                        Some("rust") => ToolBackend::Rust,
                        Some("dsh") => ToolBackend::Dsh,
                        _ => return Err(input_error("--read-backend must be rust or dsh")),
                    });
                }
                Some("--mutation-backend") if is_run => {
                    options.mutation_backend = Some(match next(&mut args)?.to_str() {
                        Some("rust") => ToolBackend::Rust,
                        Some("dsh") => ToolBackend::Dsh,
                        _ => return Err(input_error("--mutation-backend must be rust or dsh")),
                    });
                }
                Some("--todo-backend") if is_run => {
                    options.todo_backend = Some(match next(&mut args)?.to_str() {
                        Some("rust") => ToolBackend::Rust,
                        Some("dsh") => ToolBackend::Dsh,
                        _ => return Err(input_error("--todo-backend must be rust or dsh")),
                    });
                }
                Some("--allow-tool") if is_run => {
                    options
                        .allow
                        .insert(unicode(next(&mut args)?, "tool name")?);
                }
                Some("--permission-mode") if is_run => {
                    options.permission_mode = Some(unicode(next(&mut args)?, "permission preset")?);
                }
                Some("--add-dir") if headless => {
                    options
                        .additional_writable_roots
                        .push(next(&mut args)?.into());
                }
                Some(flag) if headless && flag.starts_with("--add-dir=") => {
                    options
                        .additional_writable_roots
                        .push(PathBuf::from(&flag["--add-dir=".len()..]));
                }
                Some("--approval-policy") if is_run => {
                    options.approval_policy =
                        Some(unicode(next(&mut args)?, "approval policy")?.parse()?);
                }
                Some("--approval-stdio") if is_run => options.approval_stdio = true,
                Some("--cancel-after-ms") if is_run || mode == Mode::Compact => {
                    let value = unicode(next(&mut args)?, "cancellation timeout")?;
                    options.cancel_after = Some(
                        value
                            .parse()
                            .map_err(|_| input_error("expected a timeout in milliseconds"))?,
                    );
                }
                Some("--") if headless => {
                    options.prompt = crate::headless::task(args)?;
                    break;
                }
                Some(task) if headless && (task == "-" || !task.starts_with('-')) => {
                    options.prompt = crate::headless::task(std::iter::once(flag).chain(args))?;
                    break;
                }
                Some("--") if is_run => {
                    options.prompt = Some(unicode(next(&mut args)?, "prompt")?);
                    if args.next().is_some() {
                        return Err(input_error("pass the prompt as one quoted argument"));
                    }
                    break;
                }
                _ => {
                    return Err(input_error(format!(
                        "unexpected argument {} (see --help)",
                        flag.to_string_lossy()
                    )));
                }
            }
        }
        Ok(options)
    }

    fn persistence_config(&mut self) -> io::Result<PersistenceConfig> {
        let mut profile = self
            .profile
            .as_deref()
            .map(Profile::read)
            .transpose()?
            .unwrap_or_default();
        let named = self.named_headless_patches.is_some();
        let explicit_root = self.root.is_some() || profile.data_dir.is_some();
        if let Some(patches) = self.named_headless_patches.take() {
            let home = crate::workspace_context::resolve_home(
                env::var_os("DSH_HOME").map(PathBuf::from),
                ".dshr",
            )?;
            profile
                .data_dir
                .get_or_insert_with(|| home.join("sessions"));
            self.dsh_home = Some(home.clone());
            if self.installation.is_some() || profile.dsh_install.is_some() {
                profile.dsh_profile = Some(DshProfile {
                    name: "headless".into(),
                    home: Some(home),
                    patches,
                });
            } else if !patches.is_empty() {
                return Err(input_error(
                    "--patch requires --dsh-install for the named Headless profile",
                ));
            }
        }
        let mut root = required(
            self.root.take().or(profile.data_dir),
            "--data-dir or profile dataDir",
        )?;
        self.installation = self.installation.take().or(profile.dsh_install);
        self.search_backend = self.search_backend.or(profile.plugins.search);
        self.read_backend = self.read_backend.or(profile.plugins.read);
        self.mcp_backend = self.mcp_backend.or(profile.plugins.mcp);
        self.shell_job_backend = self.shell_job_backend.or(profile.plugins.subprocess);
        self.todo_backend = self
            .todo_backend
            .or(self.dsh_tools.then_some(ToolBackend::Dsh))
            .or(profile.plugins.todo);
        if self.dsh_home.is_none() {
            self.dsh_home = env::var_os("DSH_HOME").map(PathBuf::from);
        }
        let default_encoding = if let Some(dsh) = profile.dsh_profile {
            let installation = required(
                self.installation.as_deref(),
                "--dsh-install or profile dshInstall",
            )?;
            self.dsh_home = dsh.home.or(self.dsh_home.take());
            let plan = dshr_plugin_host::profile::resolve(
                installation,
                self.dsh_home.as_deref(),
                &dsh.name,
                &dsh.patches,
                false,
            )?;
            let config = plan.enabled_config(
                "session-persistence-jsonl",
                "@deepseek-ai/dsh-session-persistence-jsonl",
            )?;
            if !config.is_null() && (!config.is_object() || config.get("__jsExpr").is_some()) {
                return Err(input_error(
                    "session-persistence-jsonl expects a literal config object",
                ));
            }
            if named && !explicit_root {
                match &config["root"] {
                    Value::Null => {}
                    Value::String(path) => root = std::path::absolute(path)?,
                    expression if expression["__jsExpr"] == "dshHomePath('sessions')" => {}
                    _ => {
                        return Err(input_error(
                            "session-persistence-jsonl config.root must be a path or the default DSH sessions directory",
                        ));
                    }
                }
            }
            let encoding = match &config["compression"] {
                Value::Null => Encoding::Zstandard,
                Value::String(value) if value == "zstd" => Encoding::Zstandard,
                Value::String(value) if value == "none" => Encoding::Jsonl,
                _ => {
                    return Err(input_error(
                        "session-persistence-jsonl config.compression expects none or zstd",
                    ));
                }
            };
            for warning in &plan.warnings {
                eprintln!("dshr: {warning}");
            }
            self.dsh_plan = Some(plan);
            self.dsh_overlays = dsh.patches;
            encoding
        } else {
            Encoding::Zstandard
        };
        let engine = match self
            .persistence
            .or(profile.plugins.persistence)
            .unwrap_or_default()
        {
            StorageMode::Rust => PersistenceSelection::Rust,
            StorageMode::Dsh => PersistenceSelection::Dsh {
                installation: required(
                    self.installation.clone(),
                    "--dsh-install or profile dshInstall",
                )?,
            },
        };
        self.root = Some(root.clone());
        Ok(PersistenceConfig {
            root,
            engine,
            default_encoding,
        })
    }

    fn location(&mut self, store: PersistenceBackend) -> io::Result<SessionLocation> {
        let id = required(self.id.take(), "--session")?;
        match self.workspace.take() {
            Some(workspace) => {
                if !workspace.is_dir() {
                    return Err(input_error("workspace must be an existing directory"));
                }
                SessionLocation::new(store, &workspace, id, true)
            }
            None => SessionLocation::new(store, &env::current_dir()?, id, false),
        }
    }
}

enum RunTarget<'a> {
    Cli(PersistenceBackend),
    Interactive(Box<Session>),
    Child(&'a mut Session, &'a Cancellation, Option<&'a ChildInbox>),
    Queued(Box<Session>, &'a Cancellation),
}

/// One interactive turn for a native client of the same runtime the CLI uses.
pub struct InteractiveTurn {
    pub data_dir: PathBuf,
    pub dsh_home: PathBuf,
    pub workspace: PathBuf,
    pub session_id: String,
    pub prompt: String,
    pub model: Option<String>,
    pub default_model: Option<SessionModel>,
    pub default_permission: Option<crate::InteractivePermissionPreset>,
    pub input: Option<crate::InteractiveInput>,
    pub submitted_prompt: Option<crate::SubmittedPrompt>,
    /// The owning profile home for a desktop-managed provider connection.
    pub managed_provider_home: Option<PathBuf>,
    pub desktop_image_runtime: Option<PathBuf>,
    pub scripted_model: Option<PathBuf>,
    pub allowed_tools: BTreeSet<String>,
}

pub struct InteractiveCompaction {
    pub data_dir: PathBuf,
    pub workspace: PathBuf,
    pub session_id: String,
    pub default_model: SessionModel,
    pub managed_provider_home: PathBuf,
    pub desktop_image_runtime: Option<PathBuf>,
    pub scripted_model: Option<PathBuf>,
    pub raw_input: String,
    pub has_attachments: bool,
}

pub fn run_interactive_compaction(
    request: InteractiveCompaction,
    config: CompactionConfig,
    cancellation: &Cancellation,
) -> io::Result<Value> {
    let mut options = Options {
        workspace: Some(request.workspace),
        id: Some(request.session_id),
        interactive_default_model: Some(request.default_model),
        interactive_provider_home: Some(request.managed_provider_home),
        desktop_image_runtime: request.desktop_image_runtime,
        script: request.scripted_model,
        ..Options::default()
    };
    let store = PersistenceBackend::Rust(dshr_session_log::SessionPersistence::new(
        &request.data_dir,
        dshr_session_log::Encoding::Zstandard,
    )?);
    let mut session = Session::open(options.location(store)?)?;
    config.desktop_command(
        &mut session,
        &request.raw_input,
        request.has_attachments,
        cancellation,
        |session| open_model(&mut options, session, TurnOrigin::Interactive),
    )
}

#[derive(Debug)]
pub struct InteractiveSubagentImageUnsupported;

impl std::fmt::Display for InteractiveSubagentImageUnsupported {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output.write_str("child model does not support images")
    }
}

impl std::error::Error for InteractiveSubagentImageUnsupported {}

struct ClientTurn<'a> {
    cancellation: &'a Cancellation,
    notify: &'a mut dyn FnMut(Notification<'_>) -> io::Result<()>,
    approval: Option<&'a mut ApprovalResponder<'a>>,
    outcome: &'a mut Option<TurnOutcome>,
    input: Option<crate::InteractiveInput>,
    submitted_prompt: Option<crate::SubmittedPrompt>,
    origin: TurnOrigin,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TurnOrigin {
    Cli,
    Interactive,
    ArmedGoal,
    JobWake,
    ScheduleWake,
}

impl TurnOrigin {
    fn queued(self) -> bool {
        matches!(self, Self::JobWake | Self::ScheduleWake)
    }
}

enum InteractiveSubject<'a> {
    Root,
    Child(&'a str),
    ArmedGoal,
    JobWake(&'a str),
    ScheduleWake(&'a str),
}

/// Run on a background thread. The caller owns cancellation and approval presentation.
pub fn run_interactive_turn(
    turn: InteractiveTurn,
    cancellation: &Cancellation,
    notify: &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
    approval: Option<&mut ApprovalResponder<'_>>,
) -> io::Result<TurnOutcome> {
    run_interactive_turn_with_delegation(turn, None, cancellation, notify, approval)
}

pub fn run_interactive_turn_with_delegation(
    turn: InteractiveTurn,
    delegation: Option<InteractiveDelegation>,
    cancellation: &Cancellation,
    notify: &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
    approval: Option<&mut ApprovalResponder<'_>>,
) -> io::Result<TurnOutcome> {
    run_interactive(
        turn,
        InteractiveSubject::Root,
        delegation,
        None,
        cancellation,
        notify,
        approval,
    )
}

/// Resolve the saved preset while holding the lease used to start the turn.
pub struct InteractivePresetTurn {
    pub default_preset: Option<String>,
    pub allowed_tools: Option<BTreeSet<String>>,
    pub goal_tools: BTreeSet<String>,
    pub team: Option<InteractiveTeam>,
    pub plan_section: Option<String>,
    pub todo_parallel: Option<bool>,
    pub present_max_files: Option<usize>,
    pub workspace_changes: Option<crate::DesktopWorkspaceChanges>,
    pub skills: Option<crate::DesktopSkills>,
    pub workspace_dependencies: Option<crate::DesktopWorkspaceDependencies>,
    pub office: Option<crate::DesktopOffice>,
    pub questions: Option<InteractiveQuestions>,
    pub web: Option<InteractiveWeb>,
    pub shell: Option<InteractiveShell>,
    pub shell_sessions: Option<Arc<crate::DesktopShellSessions>>,
    pub title_tasks: Option<Arc<crate::DesktopTitleTasks>>,
    pub delegation: Option<InteractiveDelegation>,
    pub ptc: Option<InteractivePtc>,
    pub mcp: Option<crate::DesktopMcp>,
}

/// Effective PTC configurations from the active, locked Desktop profile.
#[derive(Clone)]
pub struct InteractivePtc {
    pub executable: PathBuf,
    pub executor: Value,
    pub runtime: Value,
    pub search: Option<Value>,
    pub subagent_bindings: Vec<Value>,
}

impl InteractivePtc {
    fn without_delegation(mut self) -> Self {
        self.subagent_bindings.clear();
        self
    }

    fn child_controls(mut self) -> Self {
        self.subagent_bindings.retain(|binding| {
            ControlTool::ALL
                .into_iter()
                .any(|tool| binding["name"] == tool.name())
        });
        self
    }
}

#[derive(Clone)]
pub struct InteractiveWeb {
    pub executable: PathBuf,
    pub config: DesktopWebConfig,
}

#[derive(Clone)]
pub struct InteractiveShell {
    pub executable: PathBuf,
    pub home: PathBuf,
    pub config: DesktopShellConfig,
}

#[derive(Clone)]
pub struct InteractiveQuestions {
    pub executable: PathBuf,
    pub config: Value,
}

#[derive(Clone)]
pub struct InteractiveTeam {
    pub executable: PathBuf,
    pub config: Value,
}

type PresetResolver<'a> = dyn FnMut(Option<&str>, bool) -> io::Result<InteractivePresetTurn> + 'a;

pub fn run_interactive_turn_with_preset(
    turn: InteractiveTurn,
    mut resolve: impl FnMut(Option<&str>, bool) -> io::Result<InteractivePresetTurn>,
    cancellation: &Cancellation,
    notify: &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
    approval: Option<&mut ApprovalResponder<'_>>,
) -> io::Result<TurnOutcome> {
    run_interactive(
        turn,
        InteractiveSubject::Root,
        None,
        Some(&mut resolve),
        cancellation,
        notify,
        approval,
    )
}

pub fn run_armed_interactive_goal(
    turn: InteractiveTurn,
    mut resolve: impl FnMut(Option<&str>, bool) -> io::Result<InteractivePresetTurn>,
    cancellation: &Cancellation,
    notify: &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
    approval: Option<&mut ApprovalResponder<'_>>,
) -> io::Result<TurnOutcome> {
    run_interactive(
        turn,
        InteractiveSubject::ArmedGoal,
        None,
        Some(&mut resolve),
        cancellation,
        notify,
        approval,
    )
}

/// Drive a durable job completion follow-up in its original desktop session.
pub fn run_interactive_job_wake(
    turn: InteractiveTurn,
    notice_id: &str,
    mut resolve: impl FnMut(Option<&str>, bool) -> io::Result<InteractivePresetTurn>,
    cancellation: &Cancellation,
    notify: &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
    approval: Option<&mut ApprovalResponder<'_>>,
) -> io::Result<TurnOutcome> {
    run_interactive(
        turn,
        InteractiveSubject::JobWake(notice_id),
        None,
        Some(&mut resolve),
        cancellation,
        notify,
        approval,
    )
}

/// Drive a follow-up already admitted by the Schedule runtime in this session.
pub fn run_interactive_schedule_wake(
    turn: InteractiveTurn,
    message_id: &str,
    mut resolve: impl FnMut(Option<&str>, bool) -> io::Result<InteractivePresetTurn>,
    cancellation: &Cancellation,
    notify: &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
    approval: Option<&mut ApprovalResponder<'_>>,
) -> io::Result<TurnOutcome> {
    run_interactive(
        turn,
        InteractiveSubject::ScheduleWake(message_id),
        None,
        Some(&mut resolve),
        cancellation,
        notify,
        approval,
    )
}

/// Continue an existing child through the parent tree selected by the desktop client.
pub fn run_interactive_subagent(
    turn: InteractiveTurn,
    root_session: &str,
    mut resolve: impl FnMut(Option<&str>, bool) -> io::Result<InteractivePresetTurn>,
    cancellation: &Cancellation,
    notify: &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
) -> io::Result<TurnOutcome> {
    run_interactive(
        turn,
        InteractiveSubject::Child(root_session),
        None,
        Some(&mut resolve),
        cancellation,
        notify,
        None,
    )
}

fn run_interactive(
    turn: InteractiveTurn,
    subject: InteractiveSubject<'_>,
    delegation: Option<InteractiveDelegation>,
    preset: Option<&mut PresetResolver<'_>>,
    cancellation: &Cancellation,
    notify: &mut dyn FnMut(Notification<'_>) -> io::Result<()>,
    approval: Option<&mut ApprovalResponder<'_>>,
) -> io::Result<TurnOutcome> {
    use crate::interactive_sessions::{
        agent_preset_locked, commit_agent_preset, recorded_agent_preset,
    };
    let origin = match subject {
        InteractiveSubject::JobWake(_) => TurnOrigin::JobWake,
        InteractiveSubject::ScheduleWake(_) => TurnOrigin::ScheduleWake,
        InteractiveSubject::ArmedGoal => TurnOrigin::ArmedGoal,
        InteractiveSubject::Child(_) | InteractiveSubject::Root => TurnOrigin::Interactive,
    };
    let mut options = Options {
        root: Some(turn.data_dir),
        dsh_home: Some(turn.dsh_home),
        workspace: Some(turn.workspace),
        id: Some(turn.session_id),
        prompt: Some(turn.prompt),
        model: turn.model,
        interactive_default_model: turn.default_model,
        interactive_default_permission: turn.default_permission,
        interactive_provider_home: turn.managed_provider_home,
        desktop_image_runtime: turn.desktop_image_runtime,
        script: turn.scripted_model,
        allow: turn.allowed_tools,
        ..Options::default()
    };
    apply_interactive_delegation(&mut options, delegation);
    let mut outcome = None;
    let has_approval = approval.is_some();
    let mut approval = approval;
    let mut response = |request: ApprovalRequest<'_>, cancellation: &Cancellation| {
        approval
            .as_mut()
            .map_or(ApprovalDecision::Unavailable, |reply| {
                reply(request, cancellation)
            })
    };
    with_persistence(options, |mut options, store| {
        let mut child;
        let target = if let InteractiveSubject::Child(root) = subject {
            cancellation.check()?;
            child = Session::open_interactive_child(
                store,
                options.workspace.as_deref().expect("interactive workspace"),
                root,
                options.id.as_deref().expect("interactive child id"),
            )?;
            let descriptor = child.delegation_descriptor();
            configure_interactive_child(&mut options, descriptor)?;
            if let Some(prompt) = turn.submitted_prompt.as_ref() {
                if let Some(event) = child.local_events().iter().find(|event| {
                    crate::prompt_receipts(event).any(|(request, _)| request == prompt.request_id)
                }) {
                    notify(Notification::Committed {
                        session: child.id(),
                        event,
                    })?;
                    outcome = Some(TurnOutcome::Completed);
                    return Ok(ExitCode::SUCCESS);
                }
                let model = options.model.as_deref().or_else(|| {
                    crate::model_cli::recorded_selection(child.events())
                        .and_then(|fields| fields[1])
                });
                if prompt.has_images()
                    && model.unwrap_or(DeepSeekModel::DEFAULT_MODEL) != "deepseek-flash"
                {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        InteractiveSubagentImageUnsupported,
                    ));
                }
            }
            let root = child.read_workspace_session(root)?;
            let recorded = descriptor["agentPreset"]
                .as_str()
                .or_else(|| recorded_agent_preset(root.header(), root.events()));
            let locked = agent_preset_locked(root.header(), root.events());
            let resolve = preset.expect("desktop child preset resolver");
            let mut resolved = resolve(recorded, locked)?;
            if let Some(allowed) = &resolved.allowed_tools {
                options.allow.retain(|name| allowed.contains(name));
            }
            if resolved.ptc.is_some()
                && descriptor["toolFilter"]["allow"]
                    .as_array()
                    .is_some_and(|tools| tools.iter().any(|name| name == RUN_CODE))
            {
                options.allow.insert(RUN_CODE.into());
                if resolved.todo_parallel.is_some() {
                    options.allow.insert("todo_write".into());
                }
                if resolved.present_max_files.is_some() {
                    options.allow.insert(crate::present::NAME.into());
                }
            }
            options.desktop_mcp = resolved.mcp.take();
            restrict_interactive_child_tools(&mut options, descriptor)?;
            apply_interactive_workspace_plugins(&mut options, &mut resolved);
            if options.allow.contains(RUN_CODE) {
                options.interactive_ptc =
                    resolved.ptc.take().map(InteractivePtc::without_delegation);
                options.interactive_todo_parallel = resolved
                    .todo_parallel
                    .filter(|_| options.allow.contains("todo_write"));
                options.interactive_present = resolved
                    .present_max_files
                    .filter(|_| options.allow.contains(crate::present::NAME));
            }
            options.interactive_default_model = None;
            options.interactive_default_permission = None;
            if options.script.is_some() {
                options.model = None;
                options.reasoning_effort = None;
            }
            RunTarget::Child(&mut child, cancellation, None)
        } else if let Some(resolve) = preset {
            cancellation.check()?;
            let mut session = Session::open_desktop(
                options.location(store)?,
                !origin.queued(),
                Some(cancellation),
            )?;
            let pending = match subject {
                InteractiveSubject::JobWake(id) => session.inbox.has_job_wake(Some(id)),
                InteractiveSubject::ScheduleWake(id) => {
                    crate::scheduled_reminder::check_target(session.header())?;
                    session.inbox.has_schedule_wake(id)
                }
                _ => true,
            };
            if !pending {
                outcome = Some(TurnOutcome::Completed);
                return Ok(ExitCode::SUCCESS);
            }
            let recorded = recorded_agent_preset(session.header(), session.events());
            let locked = agent_preset_locked(session.header(), session.events());
            let mut resolved = resolve(recorded, locked)?;
            cancellation.check()?;
            if recorded.is_none()
                && !locked
                && let Some(preset) = resolved.default_preset.as_deref()
                && let Some(event) = commit_agent_preset(&mut session, preset)?
            {
                notify(Notification::Committed {
                    session: session.id(),
                    event: &event,
                })?;
            }
            if let Some(team) = resolved.team.take() {
                if !locked && session.team_mode().is_none() && team.config["defaultEnabled"] == true
                {
                    let start = session.events().len();
                    session.set_team_mode(true)?;
                    for event in &session.events()[start..] {
                        notify(Notification::Committed {
                            session: session.id(),
                            event,
                        })?;
                    }
                }
                if session.team_mode() == Some(true) {
                    options.desktop_team = Some(team);
                }
            }
            if let Some(allowed) = &resolved.allowed_tools {
                options.allow.retain(|name| allowed.contains(name));
            }
            apply_interactive_workspace_plugins(&mut options, &mut resolved);
            options.interactive_plan_section = resolved.plan_section;
            options.interactive_todo_parallel = resolved.todo_parallel;
            options.interactive_present = resolved.present_max_files;
            options.workspace_changes = resolved.workspace_changes;
            options.interactive_questions = resolved.questions;
            options.desktop_shell_sessions = resolved.shell_sessions;
            options.desktop_title_tasks = resolved.title_tasks;
            options.interactive_shell = resolved.shell;
            if options.interactive_shell.as_ref().is_none_or(|shell| {
                !shell.config.keeps_session_host()
                    || (resolved.ptc.is_some() && shell.config.is_persistent())
            }) && let Some(shells) = &options.desktop_shell_sessions
            {
                shells.close_session(&mut session)?;
            }
            options.desktop_mcp = resolved.mcp;
            if let Some(ptc) = resolved.ptc {
                options
                    .allow
                    .retain(|name| crate::fs_search::program::FILE_TOOLS.contains(&name.as_str()));
                options.allow.insert(RUN_CODE.into());
                options.interactive_ptc = Some(ptc);
                if options.script.is_none() {
                    options.interactive_delegation = resolved.delegation;
                }
            } else {
                if let Some(mcp) = &options.desktop_mcp {
                    options.allow.extend(mcp.names().map(str::to_owned));
                }
                options.allow.extend(resolved.goal_tools);
                if options.desktop_team.is_some() {
                    options.allow.extend(TEAM_TOOLS.map(str::to_owned));
                }
                if options.interactive_present.is_some() {
                    options.allow.insert(crate::present::NAME.into());
                }
                if options.interactive_questions.is_some() {
                    options
                        .allow
                        .insert(crate::interactive_questions::ASK_TOOL.into());
                }
                if let Some(web) = &resolved.web {
                    options.allow.extend(web.config.grants().map(str::to_owned));
                }
                if let Some(shell) = &options.interactive_shell {
                    options
                        .allow
                        .extend(shell.config.grants().map(str::to_owned));
                }
                if options.interactive_todo_parallel.is_some() {
                    options.allow.insert("todo_write".into());
                }
                if options.interactive_plan_section.is_some() {
                    options.allow.insert(crate::plan_cli::EXIT_TOOL.into());
                }
                if options.script.is_none() {
                    apply_interactive_delegation(&mut options, resolved.delegation);
                }
            }
            options.interactive_web = resolved.web;
            RunTarget::Interactive(Box::new(session))
        } else {
            RunTarget::Cli(store)
        };
        run_for_client(
            options,
            target,
            Some(ClientTurn {
                cancellation,
                notify,
                approval: has_approval.then_some(&mut response as &mut ApprovalResponder<'_>),
                outcome: &mut outcome,
                input: turn.input,
                submitted_prompt: turn.submitted_prompt,
                origin,
            }),
        )
    })?;
    outcome.ok_or_else(|| io::Error::other("interactive turn ended without an outcome"))
}

fn apply_interactive_delegation(options: &mut Options, delegation: Option<InteractiveDelegation>) {
    options.interactive_delegation = delegation.filter(|delegation| {
        delegation.tools.is_enabled() || delegation.new_session_model_policy.is_some()
    });
    if let Some(delegation) = &options.interactive_delegation {
        options.allow.extend(
            [
                (SPAWN_TOOL, delegation.tools.spawn_depth),
                (FORK_TOOL, delegation.tools.fork_depth),
            ]
            .into_iter()
            .filter_map(|(name, depth)| depth.map(|_| name.to_owned())),
        );
    }
}

fn run_turn(options: Options, store: PersistenceBackend) -> io::Result<ExitCode> {
    run_for(options, RunTarget::Cli(store))
}

fn is_builtin_tool(name: &str) -> bool {
    matches!(
        name,
        "count_chars"
            | "todo_write"
            | "glob"
            | "grep"
            | "read"
            | "read_image"
            | "write"
            | "edit"
            | "working_directory"
            | "skill"
            | "pwsh"
            | crate::plugin_manager_cli::NAME
            | SPAWN_TOOL
            | FORK_TOOL
            | crate::plan_cli::EXIT_TOOL
    ) || JOB_TOOLS.contains(&name)
        || is_mcp_tool(name)
        || is_collaboration_tool(name)
        || WEB_TOOLS.contains(&name)
        || GoalTool::ALL.iter().any(|tool| tool.name() == name)
}

fn run_for(options: Options, target: RunTarget<'_>) -> io::Result<ExitCode> {
    run_for_client(options, target, None)
}

fn run_for_client(
    mut options: Options,
    target: RunTarget<'_>,
    client: Option<ClientTurn<'_>>,
) -> io::Result<ExitCode> {
    let queued_child =
        matches!(target, RunTarget::Child(_, _, Some(_))) && options.prompt.is_none();
    if options.headless
        && options.approval_stdio
        && options.prompt.as_deref().is_none_or(|task| task == "-")
    {
        return Err(input_error(
            "--approval-stdio requires a task argument and reserves stdin for approvals",
        ));
    }
    let prompt = if queued_child {
        String::new()
    } else if options.headless {
        crate::headless::read_task(options.prompt.take(), "a task is required")?
    } else {
        required(options.prompt.take(), "-- PROMPT")?
    };
    if client.is_none()
        && !options.headless
        && let Some(command) = prompt.strip_prefix('/').and_then(|line| {
            line.split([' ', '\t', '\r', '\n'])
                .next()
                .filter(|name| matches!(*name, "feedback" | "goal" | "plan"))
        })
        && let RunTarget::Cli(store) = target
    {
        return if command == "plan" {
            plan_command(options, store, &prompt)
        } else {
            human_command(options, store, &prompt, command)
        };
    }
    let mut words = prompt.split_whitespace();
    if client.is_none()
        && !options.headless
        && words.next() == Some("/compact")
        && let RunTarget::Cli(store) = target
    {
        if words.next().is_some() {
            return Err(input_error("Usage: /compact"));
        }
        if options.script.is_some() || !options.images.is_empty() {
            return Err(input_error(
                "/compact requires a DeepSeek model and accepts no attachments",
            ));
        }
        return compact_session(options, store);
    }
    let structured_prompt = client
        .as_ref()
        .and_then(|client| client.submitted_prompt.as_ref())
        .is_some_and(|prompt| prompt.content.is_empty() || prompt.has_attachments());
    let goal_only = client
        .as_ref()
        .is_some_and(|client| client.origin == TurnOrigin::ArmedGoal);
    let queued_wake = client.as_ref().is_some_and(|client| client.origin.queued());
    if prompt.trim().is_empty() && !queued_child && !structured_prompt && !goal_only && !queued_wake
    {
        return Err(input_error("prompt is empty"));
    }
    let shared_root = if options.headless
        && let RunTarget::Cli(store) = &target
        && let Some(plan) = options
            .dsh_plan
            .as_ref()
            .filter(|plan| plan.profile == "headless")
        && let Some(directory) = plan.directory.as_deref().filter(|directory| {
            directory.join("package.json").is_file() && directory.join("cordis.yml").is_file()
        }) {
        let shared_required = options.allow.iter().any(|name| !is_builtin_tool(name))
            || plan.requires_headless_cordis(
                required(
                    options.installation.as_deref(),
                    "--dsh-install or profile dshInstall",
                )?,
                directory,
            )?;
        if plan
            .enabled_config("agent-loop", "@deepseek-ai/dsh-agent-loop")
            .is_err()
        {
            if !shared_required {
                return Err(input_error(
                    "no agent factory registered (load an agent-loop plugin)",
                ));
            }
            return drive_cordis(options, store.clone(), &prompt);
        }
        shared_required
    } else {
        false
    };
    let shared = shared_root || options.shared_host.is_some();
    if options.script.is_some() && options.reasoning_effort.is_some() {
        return Err(input_error(
            "--reasoning-effort requires the DeepSeek model adapter",
        ));
    }
    if options.script.is_some() && options.model.is_some() {
        return Err(input_error("choose either --script or --model"));
    }
    if options.script.is_some()
        && [SPAWN_TOOL, FORK_TOOL]
            .iter()
            .any(|name| options.allow.contains(*name))
    {
        return Err(input_error(
            "subagent tools require the DeepSeek model adapter",
        ));
    }
    for name in &options.allow {
        if !shared
            && !is_builtin_tool(name)
            && !options
                .desktop_mcp
                .as_ref()
                .is_some_and(|tools| tools.names().any(|known| known == name))
            && !(name == crate::interactive_questions::ASK_TOOL
                && options.interactive_questions.is_some())
            && !(name == crate::present::NAME && options.interactive_present.is_some())
            && !(name == WORKSPACE_DEPENDENCIES && options.workspace_dependencies.is_some())
            && !(OFFICE_TOOLS.contains(&name.as_str()) && options.desktop_office.is_some())
        {
            return Err(input_error(format!("unknown allowed tool {name}")));
        }
    }
    if options.allow.contains("read_image") {
        crate::fs_search::read_image::check_profile(options.dsh_plan.as_ref())?;
    }
    let program = options.allow.contains(RUN_CODE);
    let search = (options.allow.contains("glob")
        || options.allow.contains("grep")
        || !program && options.fs_search)
        .then_some(if program {
            ToolBackend::Rust
        } else {
            options.search_backend.unwrap_or_default()
        });
    let read = (!program && options.fs_read || options.allow.contains("read"))
        .then_some(options.read_backend.unwrap_or_default());
    let mutations = FileMutations {
        write: !program && options.fs_write || options.allow.contains("write"),
        edit: !program && options.fs_edit || options.allow.contains("edit"),
    };
    let working_directory =
        !program && (options.fs_working_directory || options.allow.contains("working_directory"));
    let files_enabled =
        search.is_some() || read.is_some() || mutations.enabled() || working_directory;
    let todo_enabled = options.interactive_ptc.is_none()
        && (options.dsh_tools || options.allow.contains("todo_write"));
    let todo = todo_enabled
        .then(|| {
            let settings = options
                .dsh_plan
                .as_ref()
                .map(ToolChainSettings::from_profile)
                .transpose()?
                .unwrap_or_else(|| {
                    ToolChainSettings::stock_todo(options.interactive_todo_parallel.unwrap_or(true))
                });
            let standard = settings.supports_native();
            let backend = options.todo_backend.unwrap_or(if standard {
                ToolBackend::Rust
            } else {
                ToolBackend::Dsh
            });
            if backend == ToolBackend::Rust && !standard {
                return Err(input_error(
                    "custom tool-todo dependencies require --todo-backend dsh",
                ));
            }
            Ok((backend, settings))
        })
        .transpose()?;
    let todo_needs_node = todo
        .as_ref()
        .is_some_and(|(backend, _)| *backend == ToolBackend::Dsh);
    let instructions = InstructionSettings::select(
        options.dsh_plan.as_ref(),
        options.workspace_instructions,
        options.dsh_home.as_deref(),
    )?;
    let skills = if let Some(desktop) = &options.desktop_skills {
        Some(SkillSettings::from_desktop(desktop)?)
    } else {
        options
            .allow
            .contains("skill")
            .then(|| {
                SkillSettings::from_profile(options.dsh_plan.as_ref(), options.dsh_home.as_deref())
            })
            .transpose()?
    };
    let mut shell_tools = ["pwsh"]
        .into_iter()
        .chain(JOB_TOOLS)
        .filter(|name| options.allow.contains(*name))
        .collect::<Vec<_>>();
    let retained_shell = options.desktop_shell_sessions.is_some()
        && options
            .interactive_shell
            .as_ref()
            .is_some_and(|shell| shell.config.keeps_session_host());
    let shell_enabled = !shell_tools.is_empty() && !retained_shell;
    let mcp_tools = options
        .allow
        .iter()
        .map(String::as_str)
        .filter(|name| options.desktop_mcp.is_none() && is_mcp_tool(name))
        .collect::<Vec<_>>();
    let web_tools = WEB_TOOLS
        .into_iter()
        .filter(|name| options.allow.contains(*name))
        .collect::<Vec<_>>();
    let desktop_web_auth = crate::interactive_connection::desktop_web_auth(
        options.interactive_provider_home.as_deref(),
        options.interactive_web.as_ref().map(|web| &web.config),
    )?;
    let web_model_route = if options.script.is_some() {
        "scripted"
    } else {
        "deepseek-official"
    };
    let web_settings = (!web_tools.is_empty())
        .then(|| {
            if let Some(web) = &options.interactive_web {
                return WebSettings::desktop(&web.config, &desktop_web_auth, web_model_route);
            }
            WebSettings::new(options.dsh_plan.as_ref(), &web_tools, web_model_route)
        })
        .transpose()?;
    let mut team_settings = ((!matches!(&target, RunTarget::Child(..))
        || options.interactive_ptc.is_some()
        || options.desktop_team.is_some())
        && (options.interactive_questions.is_some()
            || options.allow.iter().any(|name| is_collaboration_tool(name))))
    .then(|| {
        let file_grants = options.interactive_ptc.as_ref().map(|_| {
            options
                .allow
                .iter()
                .filter(|name| {
                    name.as_str() == RUN_CODE
                        || crate::fs_search::program::FILE_TOOLS.contains(&name.as_str())
                })
                .cloned()
                .collect()
        });
        let settings = TeamSettings::from_profile(
            options.dsh_plan.as_ref(),
            required(options.root.as_deref(), "resolved data directory")?,
            file_grants.as_ref().unwrap_or(&options.allow),
            options.eager_ptc_startup,
        )?
        .with_desktop_team(options.desktop_team.as_ref().map(|team| &team.config))?;
        let settings =
            if options.desktop_subagent_tree.is_some() || options.interactive_ptc.is_some() {
                settings.with_team_relay(options.desktop_subagent_tree.is_some())
            } else {
                settings
            };
        let settings = if let Some(ptc) = &options.interactive_ptc {
            let settings = settings.with_desktop_program(
                &ptc.executor,
                &ptc.runtime,
                options.interactive_plan_section.as_deref(),
                options.interactive_todo_parallel,
                options.interactive_present,
            )?;
            settings
                .with_desktop_program_subagents(if options.interactive_delegation.is_some() {
                    &ptc.subagent_bindings
                } else {
                    &[]
                })?
                .with_desktop_program_skill(options.desktop_skills.as_ref())
                .with_desktop_program_dependencies(options.workspace_dependencies.as_ref())
                .with_desktop_program_office(
                    options.desktop_office.as_ref(),
                    &options.office_grants,
                )
                .with_desktop_program_mcp(options.desktop_mcp.as_ref())
                .with_desktop_program_web(
                    options.interactive_web.as_ref().map(|web| &web.config),
                    &desktop_web_auth,
                )
                .with_desktop_program_shell(options.interactive_shell.as_ref())?
        } else {
            settings
        };
        if let Some(questions) = &options.interactive_questions {
            settings.with_desktop_questions(&questions.config)
        } else {
            Ok(settings)
        }
    })
    .transpose()?;
    let job_workflow = if shell_tools.iter().any(|tool| JOB_TOOLS.contains(tool)) {
        team_settings
            .as_mut()
            .and_then(TeamSettings::take_job_workflow)
    } else {
        None
    };
    if job_workflow.is_some() {
        shell_tools.push(WORKFLOW);
    }
    let team_settings = team_settings.filter(|settings| !settings.is_empty());
    let runtime = (files_enabled
        || todo_needs_node
        || instructions.is_some()
        || skills.is_some()
        || shell_enabled
        || !mcp_tools.is_empty()
        || options.desktop_mcp.is_some()
        || team_settings.is_some()
        || web_settings.is_some()
        || options.workspace_dependencies.is_some()
        || options.workspace_changes.is_some())
    .then(|| {
        let mut builder = if job_workflow.is_some()
            || (options.workspace_changes.is_some()
                || options.desktop_skills.is_some()
                || options.workspace_dependencies.is_some()
                || options.desktop_office.is_some())
                && options.allow.contains(RUN_CODE)
        {
            let mut builder = tokio::runtime::Builder::new_multi_thread();
            builder.worker_threads(1);
            builder
        } else {
            tokio::runtime::Builder::new_current_thread()
        };
        builder.enable_all().build()
    })
    .transpose()?;
    let desktop_runtime = options
        .interactive_ptc
        .as_ref()
        .map(|settings| &settings.executable)
        .or_else(|| options.desktop_team.as_ref().map(|team| &team.executable))
        .or_else(|| {
            options
                .interactive_questions
                .as_ref()
                .map(|settings| &settings.executable)
        })
        .or_else(|| {
            options
                .interactive_web
                .as_ref()
                .map(|settings| &settings.executable)
        })
        .or_else(|| {
            options
                .interactive_shell
                .as_ref()
                .map(|settings| &settings.executable)
        })
        .or_else(|| {
            options
                .desktop_skills
                .as_ref()
                .map(|settings| &settings.executable)
        });
    // Nested program callbacks may use files while Team awaits their replies.
    // Keep independent request queues on the same Core-owned transport.
    let desktop_worker = |executable: &std::path::Path| -> io::Result<_> {
        let home = required(options.dsh_home.as_deref(), "desktop home")?;
        ToolWorker::for_desktop_scope(
            crate::plugin_runtime(),
            executable,
            &home.join("official-desktop"),
            Duration::from_secs(8),
        )
        .map(Arc::new)
    };
    let team_worker = desktop_runtime
        .filter(|_| team_settings.is_some())
        .map(|path| desktop_worker(path))
        .transpose()?;
    let worker = if let Some(executable) = desktop_runtime.filter(|_| runtime.is_some()) {
        Some(desktop_worker(executable)?)
    } else {
        runtime
            .as_ref()
            .and(options.installation.as_deref())
            .map(|installation| Arc::new(ToolWorker::new(installation, Duration::from_secs(8))))
    };
    let runtime = || runtime.as_ref().expect("tool runtime is enabled");
    let workspace_dependencies = options
        .workspace_dependencies
        .as_ref()
        .map(|settings| WorkspaceDependencies::new(runtime(), settings))
        .transpose()?;
    // Tool owners have independent callback routes, including nested PTC requests.
    let skill_worker = options
        .desktop_skills
        .as_ref()
        .map(|desktop| {
            ToolWorker::for_desktop_scope(
                crate::plugin_runtime(),
                &desktop.executable,
                &desktop.home,
                Duration::from_secs(8),
            )
            .map(Arc::new)
        })
        .transpose()?;
    let skills = skills
        .map(|settings| {
            WorkspaceSkills::new(
                runtime(),
                skill_worker.as_ref().or(worker.as_ref()).cloned(),
                settings,
                options.skill_backend,
            )
        })
        .transpose()?;
    let mut instructions = instructions
        .map(|settings| {
            WorkspaceInstructions::new(
                runtime(),
                options.installation.clone(),
                settings,
                options.instructions_backend,
            )
        })
        .transpose()?;
    let spill_budget = tool_spill_budget(options.dsh_plan.as_ref())?;
    let spill = if files_enabled || spill_budget.is_some() {
        SpillStore::configure(
            required(options.root.as_deref(), "resolved data directory")?,
            options.dsh_plan.as_ref(),
        )?
    } else {
        None
    };
    let writable_roots = crate::permission_cli::additional_writable_roots(
        options.dsh_plan.as_ref(),
        &options.additional_writable_roots,
    )?;
    let office = options
        .desktop_office
        .as_ref()
        .map(|settings| WorkspaceOffice::new(settings, &writable_roots))
        .transpose()?;
    let files = files_enabled
        .then(|| {
            WorkspaceFiles::new(
                runtime(),
                required(options.root.as_deref(), "resolved data directory")?,
                worker.as_ref(),
                options.dsh_plan.as_ref(),
                FileToolSelection {
                    program,
                    search,
                    search_config: options
                        .interactive_ptc
                        .as_ref()
                        .and_then(|ptc| ptc.search.clone()),
                    read,
                    mutations,
                    mutation_backend: options.mutation_backend,
                    working_directory,
                    directory_backend: options.directory_backend,
                    writable_roots: &writable_roots,
                },
                spill.as_ref(),
                attachment_store_config(&options)
                    .ok()
                    .and_then(|store| crate::file_attachments::home(&store)),
            )
        })
        .transpose()?;
    let shell = shell_enabled
        .then(|| {
            if let Some(shell) = &options.interactive_shell {
                let worker = Arc::new(ToolWorker::for_desktop_scope(
                    crate::plugin_runtime(),
                    &shell.executable,
                    &shell.home,
                    Duration::from_secs(8),
                )?);
                return ShellBridge::open(
                    runtime(),
                    worker,
                    ShellSettings::desktop(&shell.config, &shell.home)?,
                    &shell_tools,
                    options.shell_tool_backend,
                );
            }
            let worker = required(worker.clone(), "--dsh-install or profile dshInstall")?;
            let native_job = options.shell_job_backend.unwrap_or_default() == ToolBackend::Rust;
            let acl_backend = match options.shell_acl_backend {
                Some(ToolBackend::Rust) => ShellAclBackend::Rust,
                Some(ToolBackend::Dsh) => ShellAclBackend::Dsh,
                None if native_job
                    && shell_tools == ["pwsh"]
                    && crate::shell_workspace::node_temp_root_allows_native_write() =>
                {
                    ShellAclBackend::Rust
                }
                None => ShellAclBackend::RustReadOnly,
            };
            let home = crate::workspace_context::resolve_home(options.dsh_home.clone(), ".dsh")?;
            let runner = (native_job && shell_tools.contains(&"pwsh"))
                .then(std::env::current_exe)
                .transpose()?;
            let settings = ShellSettings::new(
                options.dsh_plan.as_ref(),
                &home,
                runner.as_deref(),
                acl_backend,
                &shell_tools,
                job_workflow.as_ref(),
            )?;
            ShellBridge::open(
                runtime(),
                worker,
                settings,
                &shell_tools,
                options.shell_tool_backend,
            )
        })
        .transpose()?;
    let (mut todo, definition) = match todo {
        Some((ToolBackend::Rust, settings)) => {
            let definition = crate::todo::definition(settings.pinned_schema()?)?;
            (
                Some(TodoExecution::Rust(crate::todo::TodoTool::new(
                    settings.allow_parallel(),
                ))),
                Some(definition),
            )
        }
        Some((ToolBackend::Dsh, settings)) => {
            let worker = required(worker.clone(), "--dsh-install or profile dshInstall")?;
            let (bridge, definition) =
                crate::plugins_cli::ToolBridge::open(runtime(), worker, settings)?;
            (
                Some(TodoExecution::Original(Box::new(bridge))),
                Some(definition),
            )
        }
        None => (None, None),
    };
    let mcp = (!mcp_tools.is_empty())
        .then(|| {
            McpBridge::open(
                runtime(),
                worker.as_deref(),
                required(
                    options.dsh_plan.as_ref(),
                    "DSH profile with configured mcp-client entries",
                )?,
                &mcp_tools,
                options.mcp_backend.unwrap_or_default(),
            )
        })
        .transpose()?
        .or_else(|| {
            if options.interactive_ptc.is_some() {
                None
            } else {
                options
                    .desktop_mcp
                    .as_ref()
                    .cloned()
                    .map(|bridge| McpBridge::desktop(runtime(), bridge))
            }
        });
    let web = web_settings
        .map(|settings| {
            WebBridge::open(
                runtime(),
                required(worker.clone(), "--dsh-install or profile dshInstall")?,
                settings,
                &web_tools,
                options.web_fetch_backend,
            )
        })
        .transpose();
    let web = match web {
        Ok(web) => web,
        Err(error) => {
            if let Some(bridge) = &mcp {
                let _ = bridge.close();
            }
            if let Some(worker) = &worker {
                runtime().block_on(worker.shutdown());
            }
            return Err(error);
        }
    };

    let recording_runtime = options.workspace_changes.is_some().then(runtime);
    let result = run_with_tools(
        &mut options,
        target,
        &prompt,
        todo.as_mut().zip(definition),
        files.as_ref(),
        StepPlugins {
            shared,
            instructions: instructions.as_mut(),
            skills: skills.as_ref(),
            workspace_dependencies: workspace_dependencies.as_ref(),
            office: office.as_ref(),
            shell: shell.as_ref(),
            mcp: mcp.as_ref(),
            web: web.as_ref(),
            team: team_settings.map(|settings| {
                (
                    runtime(),
                    team_worker.as_deref().or(worker.as_deref()),
                    settings,
                )
            }),
            spill_store: spill.as_ref(),
            spill: spill.as_ref().zip(spill_budget),
            writable_roots: &writable_roots,
            recording_runtime,
        },
        client,
    );
    if let Some(instructions) = instructions {
        instructions.close();
    }
    let shutdown = match todo {
        Some(TodoExecution::Original(bridge)) => bridge.shutdown(),
        _ => Ok(()),
    };
    let mcp_shutdown = mcp.as_ref().map_or(Ok(()), McpBridge::close);
    let web_shutdown = web.as_ref().map_or(Ok(()), WebBridge::close);
    if let Some(worker) = &worker {
        runtime().block_on(worker.shutdown());
    }
    if let Some(worker) = &team_worker {
        runtime().block_on(worker.shutdown());
    }
    if let Some(worker) = &skill_worker {
        runtime().block_on(worker.shutdown());
    }
    result.and_then(|code| shutdown.and(mcp_shutdown).and(web_shutdown).map(|()| code))
}

fn plan_command(
    mut options: Options,
    store: PersistenceBackend,
    line: &str,
) -> io::Result<ExitCode> {
    let settings = crate::plan_cli::PlanSettings::from_profile(options.dsh_plan.as_ref())?;
    let profile = options.dsh_plan.as_ref().expect("explicit plan profile");
    profile.enabled_config("commands", "@deepseek-ai/dsh-commands")?;
    profile.enabled_config("system-prompt", "@deepseek-ai/dsh-system-prompt")?;
    if !options.images.is_empty() {
        return Err(input_error(
            "/plan command attachments require the original DSH client",
        ));
    }
    let installation = required(
        options.installation.as_deref(),
        "--dsh-install or profile dshInstall",
    )?;
    let mut session = Session::open_existing(options.clone().location(store)?)?;
    let signal = console_cancellation(options.cancel_after)?;
    if signal.is_cancelled() {
        return Ok(ExitCode::from(130));
    }
    session.prepare_plan_command()?;
    let mut request = settings.request(&session);
    request["line"] = json!(line);
    let response =
        match crate::plan_cli::execute(installation, options.dsh_home.as_deref(), request, &signal)
        {
            Ok(response) => response,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                return Ok(ExitCode::from(130));
            }
            Err(error) => return Err(error),
        };
    if signal.is_cancelled() {
        return Ok(ExitCode::from(130));
    }
    let (result, queued) = session.commit_plan_command(&response, &line["/plan".len()..])?;
    if queued {
        options.prompt = Some(
            response["messages"][0]["content"][0]["text"]
                .as_str()
                .expect("validated plan prompt")
                .to_owned(),
        );
        return run_for(options, RunTarget::Queued(Box::new(session), &signal));
    }
    if options.json {
        print_json(&result)?;
    } else if let Some(text) = result["text"].as_str() {
        println!("{text}");
    }
    Ok(ExitCode::SUCCESS)
}

fn human_command(
    mut options: Options,
    store: PersistenceBackend,
    line: &str,
    command: &str,
) -> io::Result<ExitCode> {
    if let Some(plan) = &options.dsh_plan {
        plan.enabled_config("commands", "@deepseek-ai/dsh-commands")?;
        if command == "feedback" {
            plan.enabled_config("command-feedback", "@deepseek-ai/dsh-command-feedback")?;
        } else {
            plan.enabled_config("command-goal", "@deepseek-ai/dsh-command-goal")?;
        }
    }
    let has_attachments = !options.images.is_empty();
    let goal_rounds = if command == "goal" {
        if has_attachments {
            return Err(input_error(
                "use the original DSH runner for goal attachments",
            ));
        }
        Some(goal_round_limit(options.dsh_plan.as_ref())?)
    } else {
        None
    };
    let install = required(options.installation.take(), "--dsh-install")?;
    let mut session = Session::open_existing(options.location(store)?)?;
    let signal = console_cancellation(options.cancel_after)?;
    let mut request =
        json!({"sessionId":session.id(),"line":line,"hasAttachments":has_attachments});
    if let Some(rounds) = goal_rounds {
        request["maxGoalRounds"] = json!(rounds);
        request["goalHistory"] = json!(session.goal_history());
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let execution = runtime.block_on(async {
        tokio::select! {
            biased;
            () = signal.cancelled() => Err(io::ErrorKind::Interrupted.into()),
            result = async {
                let worker = HumanCommandExecutor::open(&install, options.dsh_home.as_deref()).await?;
                match worker.execute(request).await {
                    Ok(response) => Ok((worker, response)),
                    Err(error) => {
                        worker.stop().await;
                        Err(error)
                    }
                }
            } => result,
        }
    });
    let (worker, response) = match execution {
        Ok(result) => result,
        Err(error) if error.kind() == io::ErrorKind::Interrupted => return Ok(ExitCode::from(130)),
        Err(error) => return Err(error),
    };
    let input = &line[command.len() + 1..];
    let result = if let Some(rounds) = goal_rounds {
        session.commit_goal_command(&response, input, rounds)
    } else {
        session.commit_feedback(&response, input, has_attachments)
    };
    if command == "feedback"
        && result.as_ref().is_ok_and(|done| done["kind"] == "success")
        && let Some(plan) = &options.dsh_plan
        && let Err(error) = report_feedback(&runtime, &worker, &signal, session, plan)
    {
        eprintln!("dshr: feedback saved locally. Telemetry: {error}");
    }
    runtime.block_on(worker.stop());
    let result = result?;
    if options.json {
        print_json(&result)?;
    } else if let Some(text) = result["text"].as_str() {
        println!("{text}");
    }
    Ok(if result["kind"] == "success" {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn report_feedback(
    runtime: &tokio::runtime::Runtime,
    worker: &HumanCommandExecutor,
    signal: &Cancellation,
    session: Session,
    plan: &ProfilePlan,
) -> io::Result<()> {
    let Some(config) = feedback_telemetry_config(plan)? else {
        return Ok(());
    };
    signal.check()?;
    // The last event is command/done. Capture ends at the durable feedback record.
    let (_, prefix) = session
        .events()
        .split_last()
        .ok_or_else(|| input_error("missing feedback events"))?;
    let request = json!({"config":config,"inspection":{
        "meta":session.header(), "events":prefix, "inheritedEventCount":session.inherited_event_count(),
    }});
    drop(session);
    runtime.block_on(async {
        tokio::select! {
            biased;
            () = signal.cancelled() => Err(io::ErrorKind::Interrupted.into()),
            outcome = worker.report_feedback(request) => outcome,
        }
    })
}

fn goal_round_limit(plan: Option<&ProfilePlan>) -> io::Result<u64> {
    let Some(plan) = plan else { return Ok(256) };
    let config = plan.enabled_config("goal", "@deepseek-ai/dsh-goal")?;
    if !config.is_null()
        && config
            .as_object()
            .is_none_or(|config| config.keys().any(|key| key != "defaultMaxGoalRounds"))
    {
        return Err(input_error(
            "goal expects a literal defaultMaxGoalRounds configuration",
        ));
    }
    config.get("defaultMaxGoalRounds").map_or(Ok(256), |limit| {
        limit
            .as_f64()
            .filter(|value| (1.0..((1_u64 << 53) as f64)).contains(value) && value.fract() == 0.0)
            .map(|value| value as u64)
            .ok_or_else(|| input_error("goal.defaultMaxGoalRounds must be a positive safe integer"))
    })
}

fn goal_tool_settings(plan: Option<&ProfilePlan>) -> io::Result<GoalSettings> {
    let max_rounds = goal_round_limit(plan)?;
    let mut settings = GoalSettings {
        max_rounds,
        blocked_after: 3,
        auto_continue: true,
    };
    if let Some(plan) = plan {
        let config = plan.enabled_config("tool-goal", "@deepseek-ai/dsh-tool-goal")?;
        if !config.is_null()
            && config.as_object().is_none_or(|object| {
                object
                    .keys()
                    .any(|key| key != "blockedAfterConsecutiveRounds")
            })
        {
            return Err(input_error(
                "tool-goal expects a literal blockedAfterConsecutiveRounds configuration",
            ));
        }
        if let Some(value) = config.get("blockedAfterConsecutiveRounds") {
            settings.blocked_after = value
                .as_f64()
                .filter(|value| {
                    (1.0..((1_u64 << 53) as f64)).contains(value) && value.fract() == 0.0
                })
                .map(|value| value as u64)
                .ok_or_else(|| {
                    input_error(
                        "tool-goal.blockedAfterConsecutiveRounds must be a positive safe integer",
                    )
                })?;
        }
        settings.auto_continue = plan
            .entries
            .iter()
            .rev()
            .find(|entry| entry["id"] == "goal-round-driver")
            .is_some_and(|entry| entry["disabled"] != true);
        if settings.auto_continue {
            let config =
                plan.enabled_config("goal-round-driver", "@deepseek-ai/dsh-goal-round-driver")?;
            if !config.is_null() && config.as_object().is_none_or(|object| !object.is_empty()) {
                return Err(input_error(
                    "goal-round-driver expects an empty configuration",
                ));
            }
        }
    }
    Ok(settings)
}

fn compact_session(mut options: Options, store: PersistenceBackend) -> io::Result<ExitCode> {
    if let Some(plan) = &options.dsh_plan {
        plan.enabled_config("command-compact", "@deepseek-ai/dsh-command-compact")?;
    }
    let config = compaction_config(options.dsh_plan.as_ref())?
        .ok_or_else(|| input_error("compaction-basic is disabled"))?;
    let mut session = Session::open_existing(options.location(store)?)?;
    if options.model.is_none() {
        options.model = session
            .events()
            .iter()
            .rev()
            .find(|event| event["type"] == "request/header")
            .map(|event| &event["data"]["header"]["config"])
            .filter(|route| route["provider"] == "deepseek-official")
            .and_then(|route| route["model"].as_str())
            .map(str::to_owned);
    }
    let mut model = open_model(&mut options, &session, TurnOrigin::Cli)?;
    let signal = console_cancellation(options.cancel_after)?;
    let done = match config.compact_session(model.as_mut(), &mut session, &signal) {
        Ok(done) => done,
        Err(error) if error.kind() == io::ErrorKind::Interrupted => return Ok(ExitCode::from(130)),
        Err(error) => return Err(error),
    };
    if options.json {
        return print_json(&done);
    } else if let Some(text) = done["text"].as_str() {
        println!("{text}");
    }
    Ok(ExitCode::SUCCESS)
}

fn open_model(
    options: &mut Options,
    session: &Session,
    origin: TurnOrigin,
) -> io::Result<Box<dyn Model>> {
    let interactive = origin != TurnOrigin::Cli;
    if let Some(script) = options.script.take() {
        return Ok(Box::new(ScriptedModel::read(BufReader::new(File::open(
            script,
        )?))?));
    }
    use crate::workflow_cli::ChildRoute;
    if matches!(options.workflow_route, ChildRoute::Inherited)
        && options.model.is_none()
        && let Some(profile) = &options.dsh_plan
        && let Some(route) = dshr_agent_core::compat_model::CompatRoute::from_profile(profile)?
    {
        if options.image_files {
            return Err(input_error(
                "DeepSeek Files transport is unavailable on this compatibility route",
            ));
        }
        let installation = required(
            options.installation.as_deref(),
            "--dsh-install or profile dshInstall",
        )?;
        return Ok(Box::new(route.open(
            installation,
            options.dsh_home.as_deref(),
            options.reasoning_effort,
        )?));
    }
    if interactive
        && matches!(options.workflow_route, ChildRoute::Inherited)
        && options.model.is_none()
        && let Some(home) = options.interactive_provider_home.as_deref()
        && let Some(selection) = SessionModel::recorded(session.events())
            .or_else(|| options.interactive_default_model.clone())
        && selection.provider != DeepSeekModel::PROVIDER
    {
        if options.image_files {
            return Err(input_error("此模型提供方不支持 DeepSeek Files 附件传输。"));
        }
        let profile = dshr_agent_core::compat_model::DesktopCompatModels::load(home)?;
        let route = profile.route(&selection)?.ok_or_else(|| {
            input_error("此会话的模型提供方已不可用。请在原版模型设置中检查配置。")
        })?;
        let executable = required(options.desktop_image_runtime.as_deref(), "DSHR_DESKTOP_DSH")?;
        return Ok(Box::new(route.open_desktop(
            executable,
            home,
            options.reasoning_effort,
        )?));
    }
    let managed = options
        .interactive_provider_home
        .as_deref()
        .map(InteractiveConnection::open)
        .transpose()?;
    let selection = match std::mem::take(&mut options.workflow_route) {
        ChildRoute::Unavailable(model) => return Ok(Box::new(model)),
        ChildRoute::Model(model) => {
            Selection::for_workflow_model(options.dsh_plan.as_ref(), model)?
        }
        ChildRoute::Inherited if interactive => Selection::for_interactive(
            options.model.take(),
            options.reasoning_effort,
            session.events(),
            options.interactive_default_model.as_ref(),
            managed.as_ref().map(|connection| &connection.adapter),
        )?,
        ChildRoute::Inherited => Selection::resolve(
            options.dsh_plan.as_ref(),
            options.model.take(),
            options.reasoning_effort,
            session.events(),
        )?,
    };
    let explicit_base_url = match selection.base_url {
        Some(url) => Some(url),
        None => match env::var(MODEL_ENDPOINT) {
            Ok(url) => Some(url),
            Err(env::VarError::NotPresent) => None,
            Err(_) => return Err(input_error("DEEPSEEK_BASE_URL must be Unicode")),
        },
    };
    let (key, base_url) = match (&managed, &options.interactive_provider_home) {
        (Some(connection), Some(home)) => {
            let key = connection.explicit_key(&selection.api_key_env)?;
            let environment = connection_environment(
                home,
                options.desktop_image_runtime.as_deref(),
                key.is_none().then_some(selection.api_key_env.as_str()),
                explicit_base_url.is_none(),
            )?;
            let key = key.or(environment.key);
            (key, explicit_base_url.or(environment.base_url))
        }
        _ => {
            let key = env::var(&selection.api_key_env).map_err(|_| {
                input_error(format!("set {} or use --script", selection.api_key_env))
            })?;
            (Some(key), explicit_base_url)
        }
    };
    use crate::deepseek::Credential;
    let key = match key {
        Some(key) => {
            // The locked adapter uses JavaScript String.trim for credentials.
            let key = key.trim_matches(|ch: char| {
                ch == '\u{feff}' || (ch.is_whitespace() && ch != '\u{85}')
            });
            if key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
                return Err(input_error(format!(
                    "{} is empty or invalid",
                    selection.api_key_env
                )));
            }
            Credential::Available(key.to_owned())
        }
        None => {
            let message = format!(
                "请在设置的模型页面填写 DeepSeek API 密钥，或设置 {}。",
                selection.api_key_env
            );
            // A persisted reminder already belongs to the inbox. Consume it
            // in the normal turn and fail at dispatch, before any network I/O.
            if origin != TurnOrigin::ScheduleWake {
                return Err(input_error(message));
            }
            Credential::Missing(message)
        }
    };
    let base_url = base_url.unwrap_or_else(|| DeepSeekModel::DEFAULT_BASE_URL.into());
    let mut model = DeepSeekModel::with_credential(
        &base_url,
        selection.model,
        key,
        selection.effort,
        image_config(options),
    )?
    .with_request_options(options.delegated_request.unwrap_or(selection.request));
    if options.image_files {
        model = model.with_image_files(&base_url, files_options(options)?)?;
    }
    if let Some(max_bytes) = session_log_upload_budget(options.dsh_plan.as_ref())? {
        model = model.with_session_log_upload(max_bytes);
    }
    Ok(Box::new(model))
}

fn session_log_upload_budget(plan: Option<&ProfilePlan>) -> io::Result<Option<usize>> {
    let Some(plan) = plan else { return Ok(None) };
    let Some(entry) = plan
        .entries
        .iter()
        .rev()
        .find(|entry| entry["id"] == "session-log-deepseek")
    else {
        return Ok(None);
    };
    if entry["disabled"] == true {
        return Ok(None);
    }
    match entry["config"].get("enabled") {
        None | Some(Value::Bool(false)) => return Ok(None),
        Some(Value::Bool(true)) => (),
        Some(_) => {
            return Err(input_error(
                "session-log-deepseek.enabled must be a literal boolean",
            ));
        }
    }
    let config = plan.enabled_config(
        "session-log-deepseek",
        "@deepseek-ai/dsh-session-log-deepseek",
    )?;
    plan.enabled_config(
        "deepseek-llm-api-extensions",
        "@deepseek-ai/dsh-deepseek-llm-api-extensions",
    )?;
    if config.as_object().is_none_or(|fields| {
        fields
            .keys()
            .any(|key| key != "enabled" && key != "maxBytes")
    }) {
        return Err(input_error(
            "session-log-deepseek requires literal enabled and maxBytes fields",
        ));
    }
    config
        .get("maxBytes")
        .map_or(Ok(Some(8 * 1024 * 1024)), |value| {
            value
                .as_u64()
                .filter(|&bytes| (1..(1 << 53)).contains(&bytes))
                .and_then(|bytes| usize::try_from(bytes).ok())
                .map(Some)
                .ok_or_else(|| {
                    input_error("session-log-deepseek.maxBytes must be a positive safe integer")
                })
        })
}

fn files_options(options: &Options) -> io::Result<FilesOptions> {
    let provider = options
        .dsh_plan
        .as_ref()
        .map(|plan| plan.enabled_config("llm-deepseek", "@deepseek-ai/dsh-llm-deepseek-api-key"))
        .transpose()?
        .unwrap_or(&Value::Null);
    let integer = |key, default| {
        provider.get(key).map_or(Ok(default), |value| {
            value.as_u64().ok_or_else(|| {
                input_error(format!("llm-deepseek.{key} must be a nonnegative integer"))
            })
        })
    };
    let timeout =
        provider
            .get("filesApiTimeoutMs")
            .map_or(Ok(Duration::from_secs(60)), |value| {
                value
                    .as_f64()
                    .filter(|number| (0.0..=i32::MAX as f64).contains(number) && *number > 0.0)
                    .and_then(|number| Duration::try_from_secs_f64(number / 1000.0).ok())
                    .ok_or_else(|| {
                        input_error("llm-deepseek.filesApiTimeoutMs must be a positive duration")
                    })
            })?;
    let home = options
        .dsh_home
        .as_ref()
        .filter(|path| !path.as_os_str().is_empty())
        .map(|path| dshr_agent_core::win_file::expand_home(&path.to_string_lossy()))
        .or_else(|| env::home_dir().map(|home| home.join(".dsh")))
        .ok_or_else(|| input_error("cannot determine DSH Home for the Files cache"))?;
    Ok(FilesOptions {
        home,
        timeout,
        expires_seconds: integer("fileExpiresAfterSeconds", 604_800)?,
        refresh_seconds: integer("fileRefreshMarginSeconds", 3600)?,
        max_request_bytes: integer("maxRequestFilesBytes", 128 * 1024 * 1024)?,
    })
}

fn attachment_store_config(options: &Options) -> io::Result<Value> {
    let mut store = json!({});
    if let Some(plan) = &options.dsh_plan {
        let config =
            plan.enabled_config("attachment-local", "@deepseek-ai/dsh-attachment-local")?;
        if !config.is_null() {
            if !config.is_object() || config.get("__jsExpr").is_some() {
                return Err(input_error(
                    "attachment-local requires literal configuration",
                ));
            }
            store = config.clone();
        }
    }
    if store.get("dshHome").is_none()
        && let Some(home) = &options.dsh_home
    {
        let home = home
            .to_str()
            .ok_or_else(|| input_error("DSH Home must be Unicode"))?;
        if !home.trim().is_empty() {
            store["dshHome"] = json!(home);
        }
    }
    Ok(store)
}

fn image_config(options: &Options) -> io::Result<ImageConfig> {
    let store = attachment_store_config(options)?;
    let mut provider = json!({});
    if let Some(plan) = &options.dsh_plan {
        let config =
            plan.enabled_config("llm-deepseek", "@deepseek-ai/dsh-llm-deepseek-api-key")?;
        for field in [
            "models",
            "maxInlineRequestImageBytes",
            "maxRequestFilesBytes",
            "maxImagesPerRequest",
            "imageOffloadByteQuantum",
            "inlineImageOffloadByteQuantum",
            "imageOffloadCountQuantum",
        ] {
            if let Some(value) = config.get(field) {
                provider[field] = value.clone();
            }
        }
    }
    Ok(ImageConfig {
        installation: options.installation.clone(),
        desktop_runtime: options.desktop_image_runtime.clone(),
        store,
        provider,
        backend: options.image_backend,
        ingest_backend: options.image_ingest_backend,
    })
}

fn model_retry(plan: Option<&ProfilePlan>) -> io::Result<Option<ModelRetryPolicy>> {
    let Some(plan) = plan else {
        return ModelRetryPolicy::from_profile(None).map(Some);
    };
    let entry = plan
        .entries
        .iter()
        .rev()
        .find(|entry| entry["id"] == "llm-retry");
    if entry.is_none_or(|entry| entry["disabled"] == true) {
        return Ok(None);
    }
    let plugin = plan.enabled_config("llm-retry", "@deepseek-ai/dsh-llm-retry")?;
    if !plugin.is_null() && !plugin.as_object().is_some_and(serde_json::Map::is_empty) {
        return Err(input_error(
            "llm-retry does not accept plugin configuration",
        ));
    }
    let provider = plan.enabled_config("llm-deepseek", "@deepseek-ai/dsh-llm-deepseek-api-key")?;
    ModelRetryPolicy::from_profile(provider.get("retryPolicy")).map(Some)
}

fn repeat_tool_reminder(plan: Option<&ProfilePlan>) -> io::Result<Option<RepeatToolReminder>> {
    let Some(plan) = plan else { return Ok(None) };
    let entry = plan
        .entries
        .iter()
        .rev()
        .find(|entry| entry["id"] == "repeat-tool-reminder");
    if entry.is_none_or(|entry| entry["disabled"] == true) {
        return Ok(None);
    }
    let config = plan.enabled_config(
        "repeat-tool-reminder",
        "@deepseek-ai/dsh-repeat-tool-reminder",
    )?;
    RepeatToolReminder::from_config(config).map(Some)
}

fn tool_spill_budget(plan: Option<&ProfilePlan>) -> io::Result<Option<u64>> {
    let Some(plan) = plan else { return Ok(None) };
    let entry = plan
        .entries
        .iter()
        .rev()
        .find(|entry| entry["id"] == "spill-policy");
    if entry.is_none_or(|entry| entry["disabled"] == true) {
        return Ok(None);
    }
    let config = plan.enabled_config("spill-policy", "@deepseek-ai/dsh-spill-policy")?;
    if !config.is_null() && (!config.is_object() || config.get("__jsExpr").is_some()) {
        return Err(input_error("spill-policy expects a literal config object"));
    }
    config
        .get("maxInlineTokens")
        .map(|value| {
            value
                .as_u64()
                .filter(|&tokens| tokens < 1 << 53)
                .ok_or_else(|| {
                    input_error("spill-policy maxInlineTokens must be a non-negative safe integer")
                })
        })
        .transpose()
}

fn image_offload_enabled(plan: Option<&ProfilePlan>) -> io::Result<bool> {
    let Some(plan) = plan else { return Ok(true) };
    if !plan
        .entries
        .iter()
        .rev()
        .find(|entry| entry["id"] == "image-offload")
        .is_some_and(|entry| entry["disabled"] != true)
    {
        return Ok(false);
    }
    plan.enabled_config("image-offload", "@deepseek-ai/dsh-compaction-image-offload")?;
    Ok(true)
}

fn compaction_config(plan: Option<&ProfilePlan>) -> io::Result<Option<CompactionConfig>> {
    let Some(plan) = plan else {
        return CompactionConfig::default()
            .with_image_offload(true)
            .with_tool_result_pruner(Some(&Value::Null))
            .map(Some);
    };
    let entry = plan
        .entries
        .iter()
        .rev()
        .find(|entry| entry["id"] == "compaction-basic");
    if entry.is_none_or(|entry| entry["disabled"] == true) {
        return Ok(None);
    }
    let config = plan.enabled_config("compaction-basic", "@deepseek-ai/dsh-compaction-basic")?;
    let pruner = plan
        .entries
        .iter()
        .rev()
        .find(|entry| entry["id"] == "tool-result-pruner")
        .filter(|entry| entry["disabled"] != true)
        .map(|_| {
            plan.enabled_config(
                "tool-result-pruner",
                "@deepseek-ai/dsh-compaction-tool-result-pruner",
            )
        })
        .transpose()?;
    CompactionConfig::from_profile(config)?
        .with_image_offload(image_offload_enabled(Some(plan))?)
        .with_tool_result_pruner(pruner)
        .map(Some)
}

enum TodoExecution<'a> {
    Rust(crate::todo::TodoTool),
    Original(Box<crate::plugins_cli::ToolBridge<'a>>),
}

impl TodoExecution<'_> {
    fn execute(
        &mut self,
        session: &mut Session,
        call: &ToolCall,
        cancellation: &Cancellation,
    ) -> io::Result<ToolReply> {
        match self {
            Self::Rust(tool) => tool.execute(session, call, cancellation),
            Self::Original(tool) => tool.execute(session, call, cancellation),
        }
    }
}

struct StepPlugins<'a, 'runtime> {
    shared: bool,
    instructions: Option<&'a mut WorkspaceInstructions<'runtime>>,
    skills: Option<&'a WorkspaceSkills<'runtime>>,
    workspace_dependencies: Option<&'a WorkspaceDependencies<'runtime>>,
    office: Option<&'a WorkspaceOffice>,
    shell: Option<&'a ShellBridge<'runtime>>,
    mcp: Option<&'a McpBridge<'runtime>>,
    web: Option<&'a WebBridge<'runtime>>,
    team: Option<(
        &'runtime tokio::runtime::Runtime,
        Option<&'a ToolWorker>,
        TeamSettings,
    )>,
    spill_store: Option<&'a SpillStore>,
    spill: Option<(&'a SpillStore, u64)>,
    writable_roots: &'a [PathBuf],
    recording_runtime: Option<&'runtime tokio::runtime::Runtime>,
}

fn continuable_runner(template: Options, observe: Option<ObserveInteractiveChild>) -> ChildRunner {
    Arc::new(move |session, signal, prompt, inbox| {
        let descriptor = session.delegation_descriptor();
        let mut child = template.clone();
        if observe.is_some() {
            configure_interactive_child(&mut child, descriptor)?;
        } else {
            restrict_child_tools(&mut child, descriptor)?;
            pin_continuable_model(&mut child, descriptor)?;
        }
        child.prompt = prompt;
        if let Some(observe) = &observe {
            let input = crate::InteractiveInput::default();
            let mut notify = observe(session.id(), signal.clone(), input.clone())?;
            let mut outcome = None;
            run_for_client(
                child,
                RunTarget::Child(session, signal, Some(inbox)),
                Some(ClientTurn {
                    cancellation: signal,
                    notify: notify.as_mut(),
                    approval: None,
                    outcome: &mut outcome,
                    input: Some(input),
                    submitted_prompt: None,
                    origin: TurnOrigin::Interactive,
                }),
            )
            .map(|_| ())
        } else {
            run_for(child, RunTarget::Child(session, signal, Some(inbox))).map(|_| ())
        }
    })
}

fn restrict_child_tools(options: &mut Options, descriptor: &Value) -> io::Result<()> {
    validate_composition(descriptor)?;
    let allowed = descriptor["toolFilter"]["allow"]
        .as_array()
        .expect("validated tool filter");
    options
        .allow
        .retain(|name| allowed.iter().any(|entry| entry == name.as_str()));
    Ok(())
}

fn pin_continuable_model(options: &mut Options, descriptor: &Value) -> io::Result<()> {
    options.model = descriptor["agentModel"].as_str().map(str::to_owned);
    options.reasoning_effort = Some(ReasoningEffort::parse(
        descriptor["agentReasoningEffort"]
            .as_str()
            .expect("validated reasoning effort"),
    )?);
    Ok(())
}

fn apply_interactive_workspace_plugins(options: &mut Options, preset: &mut InteractivePresetTurn) {
    let allowed = |name: &str| {
        options.allow.contains(name)
            && preset
                .allowed_tools
                .as_ref()
                .is_none_or(|tools| tools.contains(name))
    };
    options.desktop_skills = preset.skills.take().filter(|_| allowed("skill"));
    options.workspace_dependencies = preset
        .workspace_dependencies
        .take()
        .filter(|_| allowed(WORKSPACE_DEPENDENCIES));
    options.office_grants = OFFICE_TOOLS
        .into_iter()
        .filter(|name| allowed(name))
        .map(str::to_owned)
        .collect();
    options.desktop_office = preset
        .office
        .take()
        .filter(|_| !options.office_grants.is_empty());
    if options.desktop_skills.is_none() {
        options.allow.remove("skill");
    }
    if options.workspace_dependencies.is_none() {
        options.allow.remove(WORKSPACE_DEPENDENCIES);
    }
    options.allow.retain(|name| {
        !OFFICE_TOOLS.contains(&name.as_str())
            || (options.desktop_office.is_some() && options.office_grants.contains(name))
    });
}

fn configure_interactive_child(options: &mut Options, descriptor: &Value) -> io::Result<()> {
    let unsupported = || {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "subagent has no supported Desktop model and tool scope",
        )
    };
    if !matches!(descriptor["provider"].as_str(), Some("spawn" | "fork"))
        || descriptor
            .get("agentProvider")
            .is_some_and(|provider| provider != DeepSeekModel::PROVIDER)
        || descriptor.get("persona").is_some()
        || descriptor
            .get("agentPreset")
            .is_some_and(|preset| preset.as_str().is_none_or(str::is_empty))
    {
        return Err(unsupported());
    }
    options.model = descriptor
        .get("agentModel")
        .map(|value| {
            value
                .as_str()
                .filter(|model| !model.is_empty())
                .map(str::to_owned)
                .ok_or_else(unsupported)
        })
        .transpose()?;
    options.reasoning_effort = descriptor
        .get("agentReasoningEffort")
        .map(|value| {
            value
                .as_str()
                .and_then(|effort| ReasoningEffort::parse(effort).ok())
                .ok_or_else(unsupported)
        })
        .transpose()?;
    restrict_interactive_child_tools(options, descriptor)
}

fn restrict_interactive_child_tools(options: &mut Options, descriptor: &Value) -> io::Result<()> {
    let invalid_filter = || {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "subagent has no supported Desktop tool scope",
        )
    };
    if let Some(mcp) = options.desktop_mcp.take() {
        options.allow.retain(|name| !is_mcp_tool(name));
        if mcp.matches_child_preset(descriptor) {
            options.allow.extend(mcp.names().map(str::to_owned));
            options.desktop_mcp = Some(mcp);
        }
    }
    if let Some(filter) = descriptor.get("toolFilter") {
        let filter = filter.as_object().ok_or_else(invalid_filter)?;
        for (key, list) in filter {
            if !matches!(key.as_str(), "allow" | "deny")
                || list
                    .as_array()
                    .is_none_or(|names| names.iter().any(|name| !name.is_string()))
            {
                return Err(invalid_filter());
            }
        }
        options.allow.retain(|name| {
            let contains = |list: &Vec<Value>| list.iter().any(|item| item == name.as_str());
            filter
                .get("allow")
                .and_then(Value::as_array)
                .is_none_or(contains)
                && !filter
                    .get("deny")
                    .and_then(Value::as_array)
                    .is_some_and(contains)
        });
    }
    options.desktop_mcp = options
        .desktop_mcp
        .take()
        .and_then(|mcp| mcp.restrict(&options.allow));
    if let Some(ptc) = options.interactive_ptc.as_mut() {
        ptc.subagent_bindings.retain(|binding| {
            binding["name"]
                .as_str()
                .is_some_and(|name| options.allow.contains(name))
        });
    }
    Ok(())
}

pub(crate) fn check_interactive_child_descriptor(descriptor: &Value) -> io::Result<()> {
    configure_interactive_child(&mut Options::default(), descriptor)
}

fn pin_child_route(
    child: &mut Options,
    model: &dyn Model,
    request: &ModelRequestMetadata,
) -> io::Result<()> {
    if model.provider() != "deepseek-official" {
        return Err(input_error(
            "delegation requires a DeepSeek API Key model route",
        ));
    }
    child.model = Some(model.name().to_owned());
    child.reasoning_effort = request
        .reasoning_effort
        .as_deref()
        .map(ReasoningEffort::parse)
        .transpose()?;
    child.delegated_request = Some(DeepSeekRequestOptions {
        uses_default_effort: request.uses_default_effort,
        max_tokens: request
            .max_tokens
            .ok_or_else(|| input_error("delegation requires an output token cap"))?,
        context_window: request.context_window,
        system_prompt_in_history: request.system_prompt_in_history,
        tool_update: request.tool_update,
    });
    Ok(())
}

fn drive_cordis(
    mut options: Options,
    store: PersistenceBackend,
    prompt: &str,
) -> io::Result<ExitCode> {
    if options.script.is_some()
        || !options.images.is_empty()
        || options.approval_stdio
        || options.approval_policy.is_some()
        || !options.additional_writable_roots.is_empty()
        || options.fs_read
        || options.fs_search
        || options.fs_write
        || options.fs_edit
        || options.fs_working_directory
        || options.dsh_tools
        || options.workspace_instructions
    {
        return Err(input_error(
            "the Cordis driver uses profile model and tool configuration and accepts text input",
        ));
    }
    let resume = options.id.is_some();
    let mut session =
        crate::headless::open_session(store, options.workspace.as_deref(), options.id.take())?;
    let tools: Vec<_> = options.allow.iter().map(String::as_str).collect();
    let host = SharedCordis::open(
        required(
            options.installation.as_deref(),
            "--dsh-install or profile dshInstall",
        )?,
        options.dsh_home.as_deref(),
        session.workspace(),
        &options.dsh_overlays,
        &tools,
        false,
    )?;
    let signal = console_cancellation(options.cancel_after)?;
    let request = json!({"task":prompt, "resume":resume, "model":options.model,
        "reasoningEffort":options.reasoning_effort.map(ReasoningEffort::name),
        "permissionMode":options.permission_mode, "tools":tools});
    crate::headless::project(&mut session, options.json, |session, notify| {
        host.drive(session, request, &signal, notify)
    })
}

fn run_with_tools(
    options: &mut Options,
    target: RunTarget<'_>,
    prompt: &str,
    todo: Option<(&mut TodoExecution<'_>, ToolDefinition)>,
    files: Option<&WorkspaceFiles<'_>>,
    plugins: StepPlugins<'_, '_>,
    mut client: Option<ClientTurn<'_>>,
) -> io::Result<ExitCode> {
    let mut approval_input = options
        .approval_stdio
        .then(|| ApprovalInput::open(options.json))
        .transpose()?;
    let client_cancel = client.as_ref().map(|client| client.cancellation);
    let mut client_approval = client.as_mut().and_then(|client| client.approval.take());
    let has_approval = approval_input.is_some() || client_approval.is_some();
    let mut respond = |request: ApprovalRequest<'_>, signal: &Cancellation| {
        if let Some(reply) = client_approval.as_mut() {
            reply(request, signal)
        } else if let Some(input) = approval_input.as_mut() {
            input.respond(request, signal)
        } else {
            ApprovalDecision::Unavailable
        }
    };
    let StepPlugins {
        shared,
        mut instructions,
        skills,
        workspace_dependencies,
        office,
        shell,
        mcp,
        web,
        team,
        spill_store,
        spill,
        writable_roots,
        recording_runtime,
    } = plugins;
    let startup = (matches!(&target, RunTarget::Cli(..))
        && !(options.headless && options.id.is_some()))
        || matches!(&target, RunTarget::Interactive(..));
    let mut cli_session;
    let command_signal = match &target {
        RunTarget::Queued(_, signal) => Some(*signal),
        _ => None,
    };
    let child_inbox = match &target {
        RunTarget::Child(_, _, inbox) => *inbox,
        _ => None,
    };
    let (session, delegated_cancel) = match target {
        RunTarget::Child(session, cancel, _) => (session, Some(cancel)),
        RunTarget::Queued(session, _) | RunTarget::Interactive(session) => {
            cli_session = *session;
            (&mut cli_session, None)
        }
        RunTarget::Cli(store) => {
            cli_session = if options.headless {
                crate::headless::open_session(
                    store,
                    options.workspace.as_deref(),
                    options.id.take(),
                )?
            } else {
                Session::open(options.location(store)?)?
            };
            (&mut cli_session, None)
        }
    };
    let shared_host = match (&options.shared_host, shared) {
        (Some(host), _) => Some(Arc::clone(host)),
        (None, true) => {
            let tools: Vec<_> = options
                .allow
                .iter()
                .map(String::as_str)
                .filter(|name| !is_builtin_tool(name))
                .collect();
            Some(Arc::new(SharedCordis::open(
                required(
                    options.installation.as_deref(),
                    "--dsh-install or profile dshInstall",
                )?,
                options.dsh_home.as_deref(),
                session.workspace(),
                &options.dsh_overlays,
                &tools,
                true,
            )?))
        }
        (None, false) => None,
    };
    let shared = shared_host
        .as_ref()
        .map(|host| host.session(session))
        .transpose()?;
    if options.allow.contains("pwsh") && options.interactive_shell.is_none() {
        crate::shell_workspace::check(session.workspace())?;
    }
    let profile_management = options
        .allow
        .contains(crate::plugin_manager_cli::NAME)
        .then(|| {
            crate::plugin_manager_cli::ProfileManagement::prepare(
                options.dsh_plan.as_ref(),
                options.installation.as_deref(),
                &options.dsh_overlays,
            )
        })
        .transpose()?;
    let plan_enabled = options.interactive_provider_home.is_none()
        && options.interactive_plan_section.is_none()
        && options.dsh_plan.as_ref().is_none_or(|profile| {
            profile
                .entries
                .iter()
                .rev()
                .find(|entry| entry["id"] == "plan-mode")
                .is_some_and(|entry| entry["disabled"] != true)
        });
    let (logged_plan_active, plan_entered) = session.plan_mode_status();
    let plan_active = plan_enabled && logged_plan_active;
    let review = plan_enabled && plan_entered && options.allow.contains(crate::plan_cli::EXIT_TOOL);
    let plan = (plan_active || review)
        .then(|| crate::plan_cli::PlanSettings::from_profile(options.dsh_plan.as_ref()))
        .transpose()?;
    let origin = client
        .as_ref()
        .map_or(TurnOrigin::Cli, |client| client.origin);
    let mut model = open_model(options, session, origin)?;
    let desktop_plan = options
        .interactive_plan_section
        .as_deref()
        .map(|section| crate::system_prompt_cli::plan_policy(section, model.as_ref()))
        .transpose()?;
    let mut model_selection = shared
        .as_ref()
        .map(|_| json!({"provider":model.provider(), "model":model.name()}));
    if let Some(selection) = &mut model_selection
        && let Some(effort) = model
            .request_metadata()
            .and_then(|metadata| metadata.reasoning_effort)
    {
        selection["reasoningEffort"] = json!(effort);
    }
    let retry = if model.provider() == "deepseek-official" {
        model_retry(options.dsh_plan.as_ref())?
    } else {
        None
    };
    let compaction = if model.provider() == "deepseek-official" {
        compaction_config(options.dsh_plan.as_ref())?
    } else {
        None
    };
    let cli_signal;
    let signal = if let Some(cancel) = command_signal.or(delegated_cancel).or(client_cancel) {
        cancel
    } else {
        cli_signal = console_cancellation(options.cancel_after)?;
        &cli_signal
    };

    let permissions = crate::permission_cli::config(options.dsh_plan.as_ref())?;
    let team = team
        .filter(|_| {
            session.header()["origin"] != "subagent"
                || options.interactive_ptc.is_some()
                || options.desktop_team.is_some()
        })
        .map(|(runtime, worker, mut settings)| {
            let worker = required(
                worker,
                "--dsh-install or profile dshInstall for collaboration tools",
            )?;
            settings.configure_program_files(files)?;
            TeamBridge::open(
                runtime,
                worker,
                settings,
                session,
                model.as_ref(),
                startup && session.events().is_empty(),
                signal,
            )
        })
        .transpose()?;
    let mut permission_mode = options.permission_mode.as_deref();
    if permission_mode.is_none()
        && let Some(preset) = options.interactive_default_permission
        && session.inherits_default_permission()?
    {
        permission_mode = Some(preset.name());
    }
    let file_permissions =
        session.configure_permissions(&permissions, permission_mode, options.approval_policy)?;
    let managed_program_shell = options.interactive_ptc.is_some();
    let desktop_shell_settings = options.interactive_shell.as_ref().filter(|shell| {
        shell.config.keeps_session_host()
            && (options.allow.contains("pwsh")
                || (managed_program_shell && !shell.config.is_persistent()))
    });
    let persistent_shell = desktop_shell_settings.is_some_and(|shell| shell.config.is_persistent());
    let shell_events = session.events().len();
    let retained_shell = desktop_shell_settings
        .zip(options.desktop_shell_sessions.as_deref())
        .map(|(settings, shells)| shells.bind(settings, session, signal))
        .transpose()?;
    if let Some(shell) = retained_shell.as_ref().filter(|shell| shell.has_jobs()) {
        shell.checkpoint(session, TurnBoundary::BeforeNextStep)?;
    }
    if let Some(client) = client.as_mut() {
        for event in &session.events()[shell_events..] {
            (client.notify)(Notification::Committed {
                session: session.id(),
                event,
            })?;
        }
    }
    let program_shell = retained_shell.as_ref().filter(|_| managed_program_shell);
    let shell = retained_shell
        .as_ref()
        .filter(|_| !managed_program_shell)
        .or(shell);
    let job_shell = program_shell.or(shell).filter(|shell| shell.has_jobs());
    let program = options.interactive_ptc.as_ref();
    let admits = |name: &str| {
        options.allow.contains(name)
            || (options.interactive_delegation.is_some()
                && program.is_some_and(|ptc| {
                    ptc.subagent_bindings
                        .iter()
                        .any(|binding| binding["name"] == name)
                }))
    };
    let spawn_child = admits(SPAWN_TOOL);
    let fork_child = admits(FORK_TOOL);
    let desktop_delegation = options.interactive_delegation.as_ref();
    let is_delegated_child = session.header()["origin"] == "subagent";
    let root_controls =
        !is_delegated_child && desktop_delegation.is_some_and(|desktop| desktop.tools.control);
    let root_team = options
        .desktop_team
        .as_ref()
        .filter(|_| !is_delegated_child);
    let owns_tree = root_controls || root_team.is_some();
    let interactive_input = client.as_mut().and_then(|client| {
        if owns_tree && client.input.is_none() {
            client.input = Some(crate::InteractiveInput::default());
        }
        client.input.clone()
    });
    let root_tree = interactive_input
        .as_ref()
        .filter(|_| owns_tree)
        .map(|input| {
            Arc::new(DesktopSubagentTree::new(
                session.id(),
                input.clone(),
                signal,
            ))
        });
    let tree = root_tree
        .as_deref()
        .or(options.desktop_subagent_tree.as_deref());
    let (child_model_policy, committed_policy) = if let Some(delegation) = desktop_delegation {
        ChildModelPolicy::load(
            session,
            delegation.new_session_model_policy.as_deref(),
            signal,
        )?
    } else {
        (ChildModelPolicy::default(), None)
    };
    if let Some(event) = committed_policy.as_ref()
        && let Some(client) = client.as_mut()
    {
        (client.notify)(Notification::Committed {
            session: session.id(),
            event,
        })?;
    }
    let spawn_model_selection =
        desktop_delegation.is_some_and(|desktop| desktop.tools.spawn_model_selection);
    let discover_child_models =
        desktop_delegation.is_some_and(|desktop| desktop.tools.model_discovery);
    let relay_tools = desktop_delegation.is_some_and(|desktop| desktop.tools.control)
        || team.as_ref().is_some_and(|bridge| {
            bridge
                .definitions
                .iter()
                .any(|definition| matches!(definition.name.as_ref(), SEND_TOOL | INTERRUPT_TOOL))
        });
    let continuable_children = !is_delegated_child
        && (relay_tools || desktop_delegation.is_some_and(|desktop| desktop.tools.is_enabled()));
    let job_workflow = shell.and_then(|bridge| bridge.definition(WORKFLOW));
    let workflow_definition = job_workflow.clone().or_else(|| {
        team.as_ref().and_then(|bridge| {
            bridge
                .definitions
                .iter()
                .find(|def| def.name == WORKFLOW)
                .cloned()
        })
    });
    let workflow_capacity = job_workflow
        .as_ref()
        .map(|_| {
            let config = options
                .dsh_plan
                .as_ref()
                .map(|profile| {
                    dshr_plugin_host::literal_tool_config(
                        profile,
                        "subagent",
                        "@deepseek-ai/dsh-subagent",
                    )
                })
                .transpose()?
                .unwrap_or(&Value::Null);
            crate::subagent_cli::configured_max_active(config)
        })
        .transpose()?;
    let board = root_team
        .map(|team| {
            crate::team_board::TeamBoard::new(
                team,
                &required(options.dsh_home.as_deref(), "desktop home")?.join("official-desktop"),
                required(options.root.as_deref(), "resolved data directory")?,
                session,
            )
        })
        .transpose()?;
    let delegated = spawn_child || fork_child || continuable_children || board.is_some();
    let child_options = (delegated || workflow_definition.is_some()).then(|| {
        let mut child = options.clone();
        child.shared_host = shared_host.clone();
        child.allow.remove(SPAWN_TOOL);
        child.allow.remove(FORK_TOOL);
        child.allow.remove(crate::plugin_manager_cli::NAME);
        child.allow.retain(|name| !is_collaboration_tool(name));
        child.desktop_team = root_team.filter(|_| root_tree.is_some()).cloned();
        if child.desktop_team.is_some() {
            child.allow.extend(crate::team_board::board_grants());
        }
        if let Some(ptc) = child.interactive_ptc.take() {
            child.allow.insert(RUN_CODE.into());
            child.interactive_ptc = Some(if root_tree.is_some() {
                ptc.child_controls()
            } else {
                ptc.without_delegation()
            });
            child.interactive_plan_section = None;
            child.interactive_questions = None;
            child.allow.extend(child.office_grants.iter().cloned());
            for (enabled, name) in [
                (child.desktop_skills.is_some(), "skill"),
                (
                    child.workspace_dependencies.is_some(),
                    WORKSPACE_DEPENDENCIES,
                ),
                (child.interactive_todo_parallel.is_some(), "todo_write"),
                (child.interactive_present.is_some(), crate::present::NAME),
            ] {
                if enabled {
                    child.allow.insert(name.into());
                }
            }
            if let Some(mcp) = &child.desktop_mcp {
                child.allow.extend(mcp.names().map(str::to_owned));
            }
        }
        child.desktop_subagent_tree = root_tree.clone();
        child.interactive_delegation =
            desktop_delegation
                .filter(|_| root_tree.is_some())
                .map(|desktop| {
                    let mut desktop = desktop.clone();
                    desktop.tools.spawn_depth = None;
                    desktop.tools.fork_depth = None;
                    desktop.tools.spawn_model_selection = false;
                    desktop.tools.model_discovery = false;
                    for tool in ControlTool::ALL
                        .into_iter()
                        .filter(|tool| tool.enabled(&desktop))
                    {
                        child.allow.insert(tool.name().into());
                    }
                    desktop
                });
        if let Some(web) = child.interactive_web.take() {
            for name in web.config.grants() {
                child.allow.remove(name);
            }
        }
        if let Some(shell) = child.interactive_shell.take() {
            for name in shell.config.grants() {
                child.allow.remove(name);
            }
        }
        child.approval_stdio = false;
        child.permission_mode = None;
        child.approval_policy = None;
        child.headless = false;
        child.images.clear();
        child
    });
    let runner = if continuable_children {
        Some(continuable_runner(
            child_options
                .as_ref()
                .expect("continuable child options")
                .clone(),
            desktop_delegation.map(|delegation| delegation.observe.clone()),
        ))
    } else {
        None
    };
    let subagents = delegated
        .then(|| {
            if let Some(delegation) = desktop_delegation {
                return Ok(Subagents::with_limits(
                    session,
                    runner,
                    delegation.tools.spawn_depth.unwrap_or(0),
                    delegation.tools.fork_depth.unwrap_or(0),
                    delegation.tools.max_active,
                    relay_tools,
                ));
            }
            Subagents::new(
                options.dsh_plan.as_ref(),
                session,
                spawn_child,
                fork_child,
                runner,
            )
        })
        .transpose()?
        .map(|supervisor| Arc::new(supervisor.with_team_board(board)));
    if let Some(tree) = &root_tree {
        tree.bind(subagents.as_ref().expect("root subagent supervisor"));
    }
    let _root_owner = root_tree
        .as_ref()
        .zip(subagents.as_deref())
        .map(|(_, supervisor)| SubagentTurnOwner(supervisor));
    let inherited_supervisor = options
        .desktop_subagent_tree
        .as_deref()
        .and_then(DesktopSubagentTree::supervisor);
    let control_runtime = desktop_delegation
        .zip(subagents.as_deref().or(inherited_supervisor.as_deref()))
        .map(|(desktop, children)| InteractiveControl {
            children,
            desktop,
            input: interactive_input.as_ref(),
            inbox: child_inbox,
            tree,
        });
    let delegate =
        |model: &mut dyn Model, parent: &mut Session, call: &ToolCall, cancel: &Cancellation| {
            let args = match crate::subagent_cli::Arguments::parse(call) {
                Ok(args) => args,
                Err(reply) => return Ok(reply),
            };
            let selected = match child_model_policy.select(
                args.requested_model(),
                spawn_model_selection && call.name == SPAWN_TOOL,
                model,
            ) {
                Ok(selected) => selected,
                Err(reply) => return Ok(reply),
            };
            let select_adapter_effort = selected
                .as_ref()
                .is_some_and(|(_, effort)| effort.is_none());
            cancel.check()?;
            let mut child = child_options
                .as_ref()
                .expect("delegation tool is active")
                .clone();
            let selected_model = if let Some((selected, effort)) = selected {
                let mut preflight = child.clone();
                preflight.model = Some(selected);
                preflight.reasoning_effort = effort;
                preflight.delegated_request = None;
                match open_model(&mut preflight, parent, TurnOrigin::Interactive) {
                    Ok(route) => Some(route),
                    Err(error) => return Ok(subagent_models::unavailable(error.to_string())),
                }
            } else {
                None
            };
            let route = selected_model.as_deref().unwrap_or(model);
            let request = route
                .request_metadata()
                .ok_or_else(|| input_error("subagent requires a model route"))?;
            let mut composition = continuable_children.then(|| {
                json!({
                    "agentProvider":route.provider(), "agentModel":route.name(),
                    "toolFilter":{"allow":child.allow},
                })
            });
            if let Some(composition) = composition.as_mut() {
                if !select_adapter_effort {
                    composition["agentReasoningEffort"] = json!(request.reasoning_effort);
                }
                if let Some(routes) = child_model_policy.routes() {
                    composition["modelSelectionPolicy"] = json!(routes);
                }
            }
            pin_child_route(&mut child, route, &request)?;
            subagents
                .as_ref()
                .expect("delegation tool is active")
                .start(
                    parent,
                    args,
                    cancel,
                    composition.as_ref(),
                    move |session, signal, prompt| {
                        child.prompt = Some(prompt);
                        run_for(child, RunTarget::Child(session, signal, None)).map(|_| ())
                    },
                )
        };
    let mut call_subagent = delegate;
    let mut call_fork = delegate;
    let mut call_discover_child_models =
        |model: &mut dyn Model, _: &mut Session, call: &ToolCall, cancel: &Cancellation| {
            child_model_policy.discover(
                model,
                call,
                options.interactive_provider_home.as_deref(),
                cancel,
            )
        };
    let mut call_workflow =
        |model: &mut dyn Model, session: &mut Session, call: &ToolCall, cancel: &Cancellation| {
            let run_child = if let Some(request) = model
                .request_metadata()
                .filter(|_| model.provider() == "deepseek-official")
            {
                let mut template = child_options
                    .as_ref()
                    .expect("workflow child options")
                    .clone();
                pin_child_route(&mut template, model, &request)?;
                let run: crate::workflow_cli::RunChild = Arc::new(move |child, signal, request| {
                    let mut options = template.clone();
                    options.prompt = Some(request.prompt);
                    options.structured_output = request.schema;
                    if !matches!(request.route, crate::workflow_cli::ChildRoute::Inherited) {
                        options.delegated_request = None;
                    }
                    options.workflow_route = request.route;
                    run_for(options, RunTarget::Child(child, signal, None)).map(|_| ())
                });
                Some(run)
            } else {
                None
            };
            if let Some(capacity) = workflow_capacity {
                let capacity = subagents
                    .as_deref()
                    .map(Subagents::available_capacity)
                    .transpose()?
                    .unwrap_or(capacity);
                shell
                    .expect("workflow job tools are active")
                    .execute_workflow(
                        session,
                        call,
                        cancel,
                        run_child,
                        json!({"provider":model.provider(),"model":model.name()}),
                        capacity,
                    )
            } else {
                team.as_ref()
                    .expect("workflow tooling is active")
                    .execute_workflow(session, call, cancel, run_child, subagents.as_deref())
            }
        };
    let schema = options.structured_output.as_ref();
    let output_validator = schema
        .map(jsonschema::validator_for)
        .transpose()
        .map_err(|error| input_error(format!("invalid workflow output schema: {error}")))?;
    let allow = |name: &str| {
        options.allow.contains(name)
            || (discover_child_models && name == DISCOVERY_TOOL)
            || desktop_delegation.is_some_and(|desktop| {
                ControlTool::ALL
                    .into_iter()
                    .any(|tool| tool.name() == name && tool.enabled(desktop))
            })
            || (schema.is_some() && name == crate::workflow_cli::STRUCTURED_OUTPUT)
    };
    let control_enabled = |tool: ControlTool, desktop: &InteractiveDelegation| {
        tool.enabled(desktop) && (!is_delegated_child || options.allow.contains(tool.name()))
    };
    let mut control_calls: Vec<_> = control_runtime
        .into_iter()
        .filter(|runtime| runtime.desktop.tools.control && program.is_none())
        .flat_map(|runtime| {
            ControlTool::ALL
                .into_iter()
                .filter(move |tool| control_enabled(*tool, runtime.desktop))
                .map(move |tool| {
                    (
                        tool.definition(),
                        move |session: &mut Session, call: &ToolCall, cancel: &Cancellation| {
                            tool.execute(session, call, cancel, &runtime)
                        },
                    )
                })
        })
        .collect();
    let mut submit_output = |_: &mut Session, call: &ToolCall, cancel: &Cancellation| {
        cancel.check()?;
        crate::workflow_cli::submit_structured(
            output_validator
                .as_ref()
                .expect("structured tool is registered"),
            call,
        )
    };
    let goal_settings = if let Some(home) = options.interactive_provider_home.as_deref() {
        GoalSettings::desktop_profile(home).ok().flatten()
    } else {
        GoalTool::ALL
            .iter()
            .any(|tool| allow(tool.name()))
            .then(|| goal_tool_settings(options.dsh_plan.as_ref()))
            .transpose()?
    };
    let (mut todo, todo_definition) = match todo {
        Some((tool, definition)) => (Some(tool), Some(definition)),
        None => (None, None),
    };
    let mut call_todo = |session: &mut Session, call: &ToolCall, cancellation: &Cancellation| {
        todo.as_deref_mut()
            .ok_or_else(|| io::Error::other("todo tool is not active"))?
            .execute(session, call, cancellation)
    };
    let call_file_tool = |session: &mut Session, call: &ToolCall, cancellation: &Cancellation| {
        files
            .ok_or_else(|| io::Error::other("workspace filesystem tools are not active"))?
            .execute(session, call, cancellation)
    };
    let mut call_glob = call_file_tool;
    let mut call_grep = call_file_tool;
    let mut call_read = call_file_tool;
    let mut call_write = call_file_tool;
    let mut call_edit = call_file_tool;
    let mut call_directory = call_file_tool;
    let mut call_read_image =
        |model: &mut dyn Model, session: &mut Session, call: &ToolCall, cancel: &Cancellation| {
            crate::fs_search::read_image::execute(
                model,
                session,
                call,
                cancel,
                files.and_then(WorkspaceFiles::observations),
            )
        };
    let mut call_skill = |session: &mut Session, call: &ToolCall, cancel: &Cancellation| {
        skills
            .expect("skill tool is registered")
            .execute(session, call, cancel)
    };
    let mut call_workspace_dependencies =
        |_: &mut Session, call: &ToolCall, cancel: &Cancellation| {
            workspace_dependencies
                .expect("workspace dependency tool is registered")
                .execute(call, cancel)
        };
    let call_office =
        |model: &mut dyn Model, session: &mut Session, call: &ToolCall, cancel: &Cancellation| {
            office
                .expect("Office tools are registered")
                .execute(model, session, call, cancel)
        };
    let (mut render_office, mut convert_office, mut recalculate_office) =
        (call_office, call_office, call_office);
    let mut call_shell =
        |session: &mut Session, call: &ToolCall, mode: SandboxMode, cancel: &Cancellation| {
            shell
                .expect("PowerShell tool is registered")
                .execute(session, call, Some(mode), cancel)
        };
    let mut call_persistent_shell =
        |session: &mut Session, call: &ToolCall, cancel: &Cancellation| {
            let mode = session.sandbox_mode()?;
            shell
                .expect("persistent PowerShell tool is registered")
                .execute(session, call, Some(mode), cancel)
        };
    let call_job_tool = |session: &mut Session, call: &ToolCall, cancel: &Cancellation| {
        shell
            .expect("job tool is registered")
            .execute(session, call, None, cancel)
    };
    let mut job_list = call_job_tool;
    let mut job_output = call_job_tool;
    let mut job_kill = call_job_tool;
    let mut mcp_calls = mcp.map(|bridge| {
        vec![
            move |model: &mut dyn Model,
                  session: &mut Session,
                  call: &ToolCall,
                  cancel: &Cancellation| bridge.execute(model, session, call, cancel);
            bridge.definitions.len()
        ]
    });
    let mut web_calls = web.map(|bridge| {
        vec![
            move |session: &mut Session, call: &ToolCall, cancel: &Cancellation| bridge
                .execute(session, call, cancel);
            bridge.definitions.len()
        ]
    });
    let mut team_calls = team.as_ref().map(|bridge| {
        let children = subagents.as_deref();
        let member_board = inherited_supervisor
            .as_deref()
            .and_then(Subagents::team_board);
        vec![
            move |session: &mut Session, call: &ToolCall, cancel: &Cancellation| {
                if is_delegated_child && crate::team_cli::TEAM_TOOLS.contains(&call.name.as_str()) {
                    let committed = session.events().last().is_some_and(|event| {
                        event["type"] == "tool/call"
                            && event["data"]["callId"] == call.id
                            && event["data"]["name"] == call.name
                    });
                    let result =
                        if let Some((tree, board)) = tree.zip(member_board).filter(|_| committed) {
                            board.submit(&tree.root, session, call, cancel)?
                        } else {
                            crate::team_board::member_unavailable()
                        };
                    return crate::plugins_cli::decode_tool_reply(result, &call.name);
                }
                bridge.execute(session, call, cancel, children)
            };
            bridge.definitions.len()
        ]
    });
    let invoke_program_subagent =
        |model: &mut dyn Model, session: &mut Session, call: &ToolCall, signal: &Cancellation| {
            if let Some(control) = ControlTool::ALL
                .into_iter()
                .find(|tool| tool.name() == call.name)
            {
                let runtime = control_runtime
                    .as_ref()
                    .filter(|runtime| control_enabled(control, runtime.desktop))
                    .ok_or_else(|| input_error("subagent control is disabled in this preset"))?;
                return control.invoke(session, call, signal, runtime);
            }
            let discovery = call.name == DISCOVERY_TOOL;
            let reply = if discovery {
                if !discover_child_models {
                    return Err(input_error(
                        "subagent model discovery is disabled in this preset",
                    ));
                }
                child_model_policy.discover(
                    model,
                    call,
                    options.interactive_provider_home.as_deref(),
                    signal,
                )?
            } else {
                delegate(model, session, call, signal)?
            };
            if reply.error.is_some() {
                return Ok(Err(reply));
            }
            let value = if discovery {
                reply
                    .content
                    .first()
                    .and_then(|block| block["text"].as_str())
                    .map(|text| json!(text))
            } else {
                reply
                    .meta
                    .filter(|meta| meta["kind"] == "activation" && meta["name"].is_string())
            };
            Ok(Ok(value.ok_or_else(|| {
                input_error("invalid native subagent result")
            })?))
        };
    let program_subagents =
        program
            .and(control_runtime)
            .map(|runtime| crate::team_cli::ProgramSubagents {
                invoke: &invoke_program_subagent,
                children: (!is_delegated_child).then_some(runtime.children),
                input: runtime.input,
                inbox: runtime.inbox,
            });
    let program_team = subagents
        .as_deref()
        .filter(|children| children.team_board().is_some())
        .map(|children| (children, None))
        .or_else(|| {
            tree.zip(inherited_supervisor.as_deref())
                .filter(|(_, children)| children.team_board().is_some())
                .map(|(tree, children)| (children, Some(tree.root.as_str())))
        });
    let mut call_program =
        |model: &mut dyn Model,
         session: &mut Session,
         call: &ToolCall,
         cancel: &Cancellation,
         office_active: bool,
         approval: Option<&mut ApprovalResponder<'_>>,
         capture: Option<&dyn Fn(&Path)>,
         publish: &mut dyn FnMut(Notification<'_>) -> io::Result<()>| {
            team.as_ref()
                .expect("registered program executor")
                .execute_program(
                    model,
                    session,
                    call,
                    cancel,
                    files,
                    skills,
                    workspace_dependencies,
                    office.filter(|_| office_active),
                    options.desktop_mcp.as_ref(),
                    program_subagents,
                    program_team,
                    program_shell,
                    approval,
                    capture,
                    publish,
                )
        };
    let demo_tool = Tool {
        definition: ToolDefinition {
            name: "count_chars".into(),
            description: "Count Unicode scalar values in a string.".to_owned(),
            input_schema: json!({"type": "object", "properties": {"text": {"type": "string"}},
                "required": ["text"], "additionalProperties": false}),
        },
        execute: ToolExecution::Native(count_chars),
    };
    // The demo tool is not a desktop profile contribution. An interactive
    // caller must grant it explicitly before it can appear in the catalog.
    let mut tools = if options.allow.contains(RUN_CODE)
        || (client.is_some() && !options.allow.contains("count_chars"))
    {
        Vec::new()
    } else {
        vec![demo_tool]
    };
    if let Some(host) = &shared_host {
        tools.extend(
            host.definitions
                .iter()
                .filter(|definition| options.allow.contains(definition.name.as_ref()))
                .cloned()
                .map(|definition| Tool {
                    definition,
                    execute: ToolExecution::Shared,
                }),
        );
    }
    let mut manage_profile = |grant: crate::ApprovedProfileCall<'_>,
                              cancellation: &Cancellation| {
        profile_management
            .as_ref()
            .expect("registered profile tool")
            .execute(grant, cancellation)
    };
    if let Some(management) = &profile_management {
        tools.push(Tool {
            definition: management.definition(),
            execute: ToolExecution::ProfileManagement {
                profile: &management.directory,
                execute: &mut manage_profile,
            },
        });
    }
    if let Some(settings) = &goal_settings {
        tools.extend(
            GoalTool::ALL
                .into_iter()
                .filter(|tool| allow(tool.name()))
                .map(|tool| Tool {
                    definition: tool.definition(settings),
                    execute: ToolExecution::Goal(tool),
                }),
        );
    }
    if spawn_child && program.is_none() {
        tools.push(Tool {
            definition: Subagents::definition(
                SPAWN_TOOL,
                continuable_children,
                relay_tools,
                spawn_model_selection,
            ),
            execute: ToolExecution::WithModel(&mut call_subagent),
        });
    }
    if fork_child && program.is_none() {
        tools.push(Tool {
            definition: Subagents::definition(FORK_TOOL, continuable_children, relay_tools, false),
            execute: ToolExecution::WithModel(&mut call_fork),
        });
    }
    if discover_child_models && program.is_none() {
        tools.push(Tool {
            definition: subagent_models::discovery_definition(),
            execute: ToolExecution::WithModel(&mut call_discover_child_models),
        });
    }
    tools.extend(control_calls.iter_mut().map(|(definition, execute)| Tool {
        definition: definition.clone(),
        execute: ToolExecution::External(execute),
    }));
    if let Some(definition) = todo_definition {
        tools.push(Tool {
            definition,
            execute: ToolExecution::External(&mut call_todo),
        });
    }
    if let Some(skills) = skills
        && !options.allow.contains(RUN_CODE)
    {
        tools.push(Tool {
            definition: skills.definition(),
            execute: ToolExecution::External(&mut call_skill),
        });
    }
    if let Some(dependencies) = workspace_dependencies
        && !options.allow.contains(RUN_CODE)
    {
        tools.push(Tool {
            definition: dependencies.definition(),
            execute: ToolExecution::External(&mut call_workspace_dependencies),
        });
    }
    if let Some(office) = office.filter(|_| program.is_none()) {
        for (definition, execute) in office.definitions().zip([
            &mut render_office,
            &mut convert_office,
            &mut recalculate_office,
        ]) {
            if options.allow.contains(definition.name.as_ref()) {
                tools.push(Tool {
                    definition,
                    execute: ToolExecution::WithModel(execute),
                });
            }
        }
    }
    if let Some(shell) = shell {
        if let Some(definition) = shell.definition("pwsh") {
            tools.push(Tool {
                definition,
                execute: if persistent_shell {
                    ToolExecution::External(&mut call_persistent_shell)
                } else {
                    ToolExecution::Shell(&mut call_shell)
                },
            });
        }
        for (name, execute) in [
            ("job_list", &mut job_list),
            ("job_output", &mut job_output),
            ("job_kill", &mut job_kill),
        ] {
            if let Some(definition) = shell.definition(name) {
                tools.push(Tool {
                    definition,
                    execute: ToolExecution::External(execute),
                });
            }
        }
    }
    if let Some((bridge, calls)) = mcp.zip(mcp_calls.as_mut()) {
        tools.extend(
            bridge
                .definitions
                .iter()
                .cloned()
                .zip(calls)
                .map(|(definition, execute)| Tool {
                    definition,
                    execute: ToolExecution::WithModel(execute),
                }),
        );
    }
    if let Some((bridge, calls)) = web.zip(web_calls.as_mut()) {
        tools.extend(
            bridge
                .definitions
                .iter()
                .cloned()
                .zip(calls)
                .map(|(definition, execute)| Tool {
                    definition,
                    execute: ToolExecution::External(execute),
                }),
        );
    }
    if let Some((bridge, calls)) = team.as_ref().zip(team_calls.as_mut()) {
        tools.extend(
            bridge
                .definitions
                .iter()
                .filter(|definition| {
                    !matches!(
                        definition.name.as_ref(),
                        WORKFLOW | RUN_CODE | crate::interactive_questions::ASK_TOOL
                    )
                })
                .cloned()
                .zip(calls)
                .map(|(definition, execute)| Tool {
                    definition,
                    execute: ToolExecution::External(execute),
                }),
        );
        if let Some(definition) = bridge.definitions.iter().find(|definition| {
            matches!(
                definition.name.as_ref(),
                RUN_CODE | crate::interactive_questions::ASK_TOOL
            )
        }) {
            tools.push(Tool {
                definition: definition.clone(),
                execute: ToolExecution::Program(&mut call_program),
            });
        }
    }
    if let Some(definition) = workflow_definition {
        tools.push(Tool {
            definition,
            execute: ToolExecution::WithModel(&mut call_workflow),
        });
    }
    if options.allow.contains("read_image") {
        tools.push(Tool {
            definition: crate::fs_search::read_image::definition(),
            execute: ToolExecution::WithModel(&mut call_read_image),
        });
    }
    if let Some(maximum) = options
        .interactive_present
        .filter(|_| options.interactive_ptc.is_none())
    {
        tools.push(Tool {
            definition: crate::present::definition(),
            execute: ToolExecution::Present(maximum),
        });
    }
    if let Some(files) = files.filter(|_| !options.allow.contains(RUN_CODE)) {
        for (name, execute) in [
            ("glob", &mut call_glob),
            ("grep", &mut call_grep),
            ("read", &mut call_read),
            ("write", &mut call_write),
            ("edit", &mut call_edit),
            ("working_directory", &mut call_directory),
        ] {
            if let Some(mut definition) = files.definition(name)? {
                if file_permissions && matches!(name, "write" | "edit") {
                    add_file_approval_fields(&mut definition)?;
                }
                tools.push(Tool {
                    definition,
                    execute: ToolExecution::External(execute),
                });
            }
        }
    }
    let mut review_plan = |session: &mut Session, call: &ToolCall, cancellation: &Cancellation| {
        let install = required(
            options.installation.as_deref(),
            "--dsh-install or profile dshInstall",
        )?;
        plan.as_ref().expect("plan review is enabled").review(
            install,
            options.dsh_home.as_deref(),
            session,
            call,
            cancellation,
        )
    };
    if review {
        tools.push(Tool {
            definition: crate::plan_cli::definition(),
            execute: ToolExecution::External(&mut review_plan),
        });
    }
    if desktop_plan.is_some() && options.interactive_ptc.is_none() {
        tools.push(Tool {
            definition: crate::plan_cli::definition(),
            execute: ToolExecution::PlanReview,
        });
    }
    if let Some(schema) = schema {
        tools.push(Tool {
            definition: crate::workflow_cli::structured_definition(schema),
            execute: ToolExecution::External(&mut submit_output),
        });
    }
    let profile_prompt = SystemPromptSettings::from_profile(options.dsh_plan.as_ref())?;
    if plan_active && profile_prompt.is_none() {
        return Err(input_error(
            "an active plan requires the system-prompt plugin",
        ));
    }
    let mut opening = profile_prompt
        .as_ref()
        .map(|settings| {
            settings.render(
                model.as_ref(),
                &tools,
                &allow,
                plan.as_ref()
                    .filter(|_| plan_active)
                    .map(|plan| plan.section.as_str()),
                &web.into_iter()
                    .flat_map(|bridge| &bridge.instructions)
                    .chain(mcp.into_iter().flat_map(|bridge| &bridge.instructions))
                    .chain(team.iter().flat_map(|bridge| &bridge.instructions))
                    .chain(shell.iter().flat_map(|bridge| &bridge.instructions))
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
            )
        })
        .transpose()?;
    if options.interactive_ptc.is_some()
        && let Some(bridge) = &team
    {
        opening = Some((bridge.instructions.join("\n\n"), None));
    } else if options.interactive_web.is_some()
        || options.interactive_shell.is_some()
        || (options.interactive_provider_home.is_some() && mcp.is_some())
    {
        let sections = web
            .into_iter()
            .flat_map(|bridge| &bridge.instructions)
            .chain(shell.into_iter().flat_map(|bridge| &bridge.instructions))
            .chain(mcp.into_iter().flat_map(|bridge| &bridge.instructions))
            .map(String::as_str)
            .collect::<Vec<_>>();
        opening = Some((sections.join("\n\n"), None));
    }
    let has_opening = opening.is_some();
    let mut adopt_plan_prompt = false;
    if plan_entered
        && let Some(profile) = options.dsh_plan.as_ref()
        && let Some((prompt, _)) = opening.as_mut()
        && let Some(merged) =
            crate::plan_cli::merge_foreign_prompt(session, profile, model.as_ref(), plan_active)?
    {
        *prompt = merged;
        adopt_plan_prompt = true;
    }
    let use_step_context = instructions.is_some() || skills.is_some() || profile_prompt.is_some();
    let mut compose = |session: &Session, step, touches: &[String], cancel: &Cancellation| {
        let mut messages = Vec::new();
        if let Some(instructions) = &mut instructions
            && let Some(message) = instructions.compose(session, step, touches, cancel)?
        {
            messages.push(message);
        }
        if let Some(skills) = skills {
            messages.extend(skills.compose(session, step, cancel)?);
        }
        if let Some(settings) = &profile_prompt
            && let Some(context) = settings.context(session, writable_roots, cancel)?
        {
            messages.push(context);
        }
        Ok(messages)
    };
    let titles = if let Some(home) = options.interactive_provider_home.as_deref() {
        if crate::title_checkpoint::current_title(session.events())
            .is_some_and(|title| title["data"]["source"]["kind"] == "user")
        {
            None
        } else {
            TitleSettings::desktop_profile(home)
                .ok()
                .flatten()
                .map(|settings| desktop_titles(settings, home, options, model.provider()))
        }
    } else if delegated_cancel.is_some() {
        None
    } else {
        profile_titles(
            options.dsh_plan.as_ref(),
            options.installation.as_deref(),
            model.provider() == "deepseek-official",
        )?
    };
    let mut retain_result =
        |session: &Session, call: &ToolCall, reply: &mut ToolReply, cancel: &Cancellation| {
            let Some((store, budget)) = spill else { return };
            if call.name == "read" || cancel.is_cancelled() {
                return;
            }
            match retain_tool_text(&reply.content, budget, |content| {
                store.save_tool_result(session.id(), &call.name, content)
            }) {
                Ok(Some(content)) => reply.content = content,
                Ok(None) => (),
                Err(error) => eprintln!("dshr: spill-policy kept inline result: {error}"),
            }
        };
    let mut pre_step = shared
        .as_ref()
        .zip(model_selection.as_ref())
        .map(|(host, selection)| {
            move |session: &Session, turn, step, messages, cancel: &Cancellation| {
                host.pre_step(session, turn, step, messages, selection, cancel)
            }
        });
    let mut agent = Agent::new(model.as_mut(), &mut tools, &allow)
        .with_goals(goal_settings)
        .with_file_writable_roots(writable_roots)
        .with_model_retry(retry)
        .with_auto_compaction(compaction)
        .with_image_offload(image_offload_enabled(options.dsh_plan.as_ref())?)
        .with_session_titles(titles)
        .with_repeat_tool_reminder(repeat_tool_reminder(options.dsh_plan.as_ref())?);
    if let Some(pre_step) = pre_step.as_mut() {
        agent = agent.with_pre_step(pre_step);
    }
    if let Some(host) = &shared {
        agent = agent.with_shared_tools(host);
        if host.has_model_stream() {
            agent = agent.with_shared_model(host);
        }
    }
    if schema.is_some() {
        agent = agent.with_terminal_tool(crate::workflow_cli::STRUCTURED_OUTPUT);
    }
    if adopt_plan_prompt {
        agent = agent.with_adopted_plan_prompt();
    }
    if spill.is_some() {
        agent = agent.with_tool_result_filter(&mut retain_result);
    }
    if has_approval {
        agent = agent.with_approval_responder(&mut respond);
    }
    if delegated_cancel.is_some() {
        let (mut system, order) = opening.unwrap_or_default();
        if !system.is_empty() {
            system.push_str("\n\n");
        }
        system.push_str(CHILD_GUIDANCE);
        if is_delegated_child
            && control_runtime.is_some_and(|runtime| runtime.desktop.tools.control)
            && options.allow.contains(SEND_TOOL)
        {
            system.push_str("\n\nThe root agent is named lead. Use list_agents to find collaborators and send_message to contact an agent in your tree.");
        }
        if schema.is_some() {
            system.push_str("\n\n");
            system.push_str(crate::workflow_cli::STRUCTURED_INSTRUCTION);
        }
        agent = agent.with_profile_prompt(system, order)?;
    } else if let Some((prompt, tool_order)) = opening {
        agent = agent.with_profile_prompt(prompt, tool_order)?;
    } else if options.dsh_plan.is_some() {
        agent = agent.with_profile_prompt(String::new(), None)?;
    }
    if let Some(section) = desktop_plan {
        if options.interactive_ptc.is_some() {
            let instructions = team
                .as_ref()
                .and_then(|bridge| bridge.plan_instructions.as_ref())
                .ok_or_else(|| {
                    input_error("PTC plan review is unavailable in the original executor")
                })?;
            agent = agent.with_program_plan_prompt(instructions.join("\n\n"));
        } else if !has_opening {
            let current = session.latest_system_prompt()?.unwrap_or_default();
            let baseline = crate::plan_cli::without_plan_section(current, &section)
                .unwrap_or_else(|| current.to_owned());
            agent = agent.with_profile_prompt(baseline, None)?;
        }
        agent = agent.with_plan_policy(section);
    }
    if use_step_context {
        agent = agent.with_step_context(&mut compose);
    }
    if let Some(office) = office {
        agent = agent.with_office_activation(office.activation_skills());
        if options.interactive_ptc.is_some() {
            let bridge = team.as_ref().expect("PTC Office worker is configured");
            let instructions = bridge.office_instructions.as_ref().ok_or_else(|| {
                input_error("PTC Office SDK declarations are unavailable in the original executor")
            })?;
            agent = agent.with_program_office_prompt(
                instructions.join("\n\n"),
                bridge
                    .office_plan_instructions
                    .as_ref()
                    .map(|plan| plan.join("\n\n")),
            );
        }
    }
    if let Some(input) = &interactive_input {
        agent = agent.with_interactive_input(input);
    }
    if let (Some(home), Some(root), Some(executable)) = (
        &options.interactive_provider_home,
        &options.root,
        &options.desktop_image_runtime,
    ) {
        agent = agent.with_session_references(
            crate::session_references::SessionReferences::new(root, executable, spill_store)
                .with_desktop_profile(home),
        );
    }
    if let Some((settings, runtime)) = options.workspace_changes.as_ref().zip(recording_runtime) {
        agent = agent.with_workspace_changes(runtime, settings);
    }
    let mut checkpoint = |session: &mut Session, boundary| {
        if let Some(inbox) = child_inbox
            && !matches!(boundary, TurnBoundary::AfterTurn)
        {
            inbox.drain(session, matches!(boundary, TurnBoundary::Idle), signal)?;
        }
        if let Some(subagents) = &subagents {
            subagents.checkpoint_while(session, boundary, signal, || {
                interactive_input
                    .as_ref()
                    .is_none_or(|input| !input.has_pending_submission())
            })?;
        }
        if let Some(shell) = job_shell
            && !matches!(boundary, TurnBoundary::Idle)
        {
            shell.checkpoint(session, boundary)?;
        }
        Ok(())
    };
    if job_shell.is_some() || subagents.is_some() || child_inbox.is_some() {
        agent = agent.with_turn_checkpoint(&mut checkpoint);
    }
    if child_inbox.is_some() || (delegated_cancel.is_some() && client.is_some()) {
        agent = agent.with_preserved_inbox_on_cancel();
    }
    if delegated_cancel.is_some() && client.is_none() {
        if child_inbox.is_some() && prompt.is_empty() {
            agent.run_queued(session, signal, &mut |_| Ok(()))?;
        } else {
            agent.run(session, prompt, &[], signal, &mut |_| Ok(()))?;
        }
        return Ok(ExitCode::SUCCESS);
    }
    if options.headless {
        return crate::headless::drive(
            &mut agent,
            session,
            prompt,
            &options.images,
            signal,
            options.json,
        );
    }
    if let Some(client) = client {
        *client.outcome = Some(match client.submitted_prompt {
            _ if client.origin == TurnOrigin::ArmedGoal => {
                agent.run_armed_goal(session, signal, client.notify)?
            }
            _ if client.origin.queued() => agent.run_queued(session, signal, client.notify)?,
            Some(submitted) => agent.run_submitted(session, &submitted, signal, client.notify)?,
            None if child_inbox.is_some() && prompt.is_empty() => {
                agent.run_queued(session, signal, client.notify)?
            }
            None => agent.run(session, prompt, &options.images, signal, client.notify)?,
        });
        return Ok(ExitCode::SUCCESS);
    }
    let mut stdout = io::stdout().lock();
    let mut notify = |notification: Notification<'_>| {
        if options.json {
            serde_json::to_writer(&mut stdout, &notification)?;
            writeln!(stdout)?;
        } else if let Notification::Text { text, .. } = notification {
            stdout.write_all(text.as_bytes())?;
        }
        stdout.flush()
    };
    let outcome = if command_signal.is_some() {
        agent.run_queued(session, signal, &mut notify)?
    } else {
        agent.run(session, prompt, &options.images, signal, &mut notify)?
    };
    if !options.json {
        writeln!(stdout)?;
    }
    Ok(match outcome {
        TurnOutcome::Completed => ExitCode::SUCCESS,
        TurnOutcome::Blocked => ExitCode::FAILURE,
        TurnOutcome::MaxTokens => {
            eprintln!("dshr: the model reached its output token limit");
            ExitCode::from(2)
        }
        TurnOutcome::Aborted => ExitCode::from(130),
    })
}

fn read_history(mut options: Options, store: PersistenceBackend) -> io::Result<ExitCode> {
    let log = options.location(store)?.read()?;
    print_json(
        &json!({"header": log.header(), "events": log.events(), "tail": log.tail().as_str()}),
    )
}

fn export_headless(mut options: Options) -> io::Result<ExitCode> {
    options.persistence = Some(StorageMode::Rust);
    let config = options.persistence_config()?;
    let id = required(options.id, "--session")?;
    let output = required(options.output_data_dir, "--output-data-dir")?;
    let source = SessionPersistence::new(&config.root, config.default_encoding)?;
    print_json(&source.copy_for_headless(&id, &output)?)
}

fn projections(mut options: Options, store: PersistenceBackend) -> io::Result<ExitCode> {
    if let Some(plan) = &options.dsh_plan {
        plan.enabled_config("session-projection", "@deepseek-ai/dsh-session-projection")?;
    }
    print_json(&options.location(store)?.projections()?)
}

fn session_stat(options: Options, store: PersistenceBackend) -> io::Result<ExitCode> {
    let id = required(options.id, "--session")?;
    print_json(&store.stat(&id)?)
}

fn session_list(_: Options, store: PersistenceBackend) -> io::Result<ExitCode> {
    print_json(&store.list()?)
}

fn session_query(mut options: Options) -> io::Result<ExitCode> {
    let persistence = options.persistence_config()?;
    let config = if let Some(plan) = options.dsh_plan.as_ref() {
        let store = "@deepseek-ai/dsh-session-store";
        plan.enabled_config("session", store)?;
        let config = plan.enabled_config(
            "session-query-sqlite",
            "@deepseek-ai/dsh-session-query-sqlite",
        )?;
        if !config.is_object() || config.get("__jsExpr").is_some() {
            return Err(input_error(
                "session-query-sqlite expects a literal config object",
            ));
        }
        config.clone()
    } else {
        json!({"path": ":memory:", "openAt": "never"})
    };
    let input: Box<dyn BufRead> = if let Some(path) = options.request_file {
        Box::new(BufReader::new(File::open(path)?))
    } else {
        Box::new(io::stdin().lock())
    };
    let mut query = SessionQuery::with_backend(
        persistence,
        options.installation.as_deref(),
        config,
        options.query_backend,
    )?;
    let result = (|| {
        let mut output = io::stdout().lock();
        for (row, line) in input.lines().enumerate() {
            let line = line?;
            let text = if row == 0 {
                line.trim_start_matches('\u{feff}').trim()
            } else {
                line.trim()
            };
            if text.is_empty() {
                continue;
            }
            let response = match serde_json::from_str(text) {
                Ok(request) => query.execute(request)?,
                Err(error) => json!({"ok": false, "error": {"name": "QueryRequestError",
                    "code": "INVALID_QUERY_REQUEST", "message": error.to_string()}}),
            };
            serde_json::to_writer(&mut output, &response)?;
            writeln!(output)?;
            output.flush()?;
        }
        Ok(ExitCode::SUCCESS)
    })();
    query.close();
    result
}

fn print_json(value: &Value) -> io::Result<ExitCode> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, value)?;
    writeln!(stdout)?;
    Ok(ExitCode::SUCCESS)
}

fn session_title(mut options: Options, store: PersistenceBackend) -> io::Result<ExitCode> {
    if options.refresh_title && options.rename.is_some() {
        return Err(input_error("choose --rename or --refresh"));
    }
    let installation = required(options.installation.take(), "--dsh-install")?;
    let settings = match &options.dsh_plan {
        Some(plan) => TitleSettings::from_config(
            plan.enabled_config("session-title", "@deepseek-ai/dsh-session-title")?,
        )?,
        None => TitleSettings::default(),
    };
    let location = options.location(store)?;
    let change = if options.refresh_title {
        Some(TitleChange::Refresh)
    } else {
        options.rename.as_deref().map(TitleChange::Rename)
    };
    let provider = if options.refresh_title {
        title_provider(options.dsh_plan.as_ref())?
    } else {
        None
    };
    crate::plugins_cli::title(&installation, location, change, settings, provider.as_ref())?;
    Ok(ExitCode::SUCCESS)
}

fn title_provider(plan: Option<&ProfilePlan>) -> io::Result<Option<TitleProviderSettings>> {
    let Some(plan) = plan else { return Ok(None) };
    if plan
        .entries
        .iter()
        .rev()
        .find(|entry| entry["id"] == "session-title-llm")
        .is_none_or(|entry| entry["disabled"] == true)
    {
        return Ok(None);
    }
    let title = plan.enabled_config(
        "session-title-llm",
        "@deepseek-ai/dsh-session-title-first-prompt-llm",
    )?;
    let llm = plan.enabled_config("llm-deepseek", "@deepseek-ai/dsh-llm-deepseek-api-key")?;
    if let Some(base_url) = crate::model_cli::configured_base_url(llm)? {
        DeepSeekModel::validate_base_url(base_url)?;
    }
    TitleProviderSettings::from_config(title, llm).map(Some)
}

fn profile_titles(
    plan: Option<&ProfilePlan>,
    installation: Option<&Path>,
    deepseek: bool,
) -> io::Result<Option<SessionTitles>> {
    let Some(plan) = plan else { return Ok(None) };
    if plan
        .entries
        .iter()
        .rev()
        .find(|entry| entry["id"] == "session-title")
        .is_none_or(|entry| entry["disabled"] == true)
    {
        return Ok(None);
    }
    let settings = TitleSettings::from_config(
        plan.enabled_config("session-title", "@deepseek-ai/dsh-session-title")?,
    )?;
    let provider = if deepseek {
        title_provider(Some(plan))?
            .zip(installation)
            .map(|(provider, path)| (path.into(), provider))
    } else {
        None
    };
    Ok(Some(SessionTitles::new(settings, provider)))
}

fn desktop_titles(
    settings: TitleSettings,
    home: &Path,
    options: &Options,
    provider: &str,
) -> SessionTitles {
    let configured = || -> io::Result<Option<SessionTitles>> {
        let (Some(executable), Some(tasks), "deepseek-official") = (
            options.desktop_image_runtime.as_deref(),
            options.desktop_title_tasks.as_ref(),
            provider,
        ) else {
            return Ok(None);
        };
        let connection = InteractiveConnection::open(home)?;
        let Some(provider) = TitleProviderSettings::desktop_profile(home, &connection.adapter)?
        else {
            return Ok(None);
        };
        let key = connection.managed_key(provider.api_key_env())?;
        Ok(Some(SessionTitles::desktop(
            settings,
            home,
            executable,
            provider,
            key,
            Arc::clone(tasks),
        )))
    };
    configured()
        .ok()
        .flatten()
        .unwrap_or_else(|| SessionTitles::new(settings, None))
}

fn count_chars(_: &Path, input: &Value, cancellation: &Cancellation) -> io::Result<String> {
    cancellation.check()?;
    let text = input["text"]
        .as_str()
        .ok_or_else(|| input_error("count_chars requires text"))?;
    Ok(text.chars().count().to_string())
}

fn console_cancellation(timeout: Option<u64>) -> io::Result<Cancellation> {
    let signal = timeout.map_or_else(
        || Ok(Cancellation::default()),
        |ms| Cancellation::with_timeout(Duration::from_millis(ms)),
    )?;
    CONSOLE_CANCEL
        .set(signal.clone())
        .map_err(|_| io::Error::other("console cancellation already initialized"))?;
    // SAFETY: the callback has the OS ABI and remains valid until process exit.
    if unsafe { SetConsoleCtrlHandler(Some(console_handler), 1) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(signal)
}

unsafe extern "system" fn console_handler(signal: u32) -> i32 {
    if matches!(signal, CTRL_C_EVENT | CTRL_BREAK_EVENT)
        && let Some(cancellation) = CONSOLE_CANCEL.get()
    {
        cancellation.cancel();
        return 1;
    }
    0
}

fn required<T>(option: Option<T>, label: &str) -> io::Result<T> {
    option.ok_or_else(|| input_error(format!("missing {label}")))
}

fn unicode(arg: OsString, label: &str) -> io::Result<String> {
    arg.into_string()
        .map_err(|_| input_error(format!("{label} must be Unicode")))
}

fn input_error(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}
