use std::collections::BTreeSet;
use std::env;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use cordis_core::{Context, FiberState, Plugin, PreparedPlugin};
use dshr_agent_core::{
    Agent, ApprovalPolicy, ApprovalRequest, Cancellation, CompactionConfig, DeepSeekModel,
    DeepSeekRequestOptions, FilesOptions, GoalSettings, GoalTool, ImageBackend, ImageConfig, Model,
    ModelRequestMetadata, ModelRetryPolicy, Notification, PersistenceBackend, PersistenceConfig,
    PersistencePlugin, PersistenceSelection, PersistenceService, QueryBackend, ReasoningEffort,
    RepeatToolReminder, SandboxMode, ScriptedModel, Session, SessionLocation, SessionQuery,
    SessionTitles, Tool, ToolCall, ToolDefinition, ToolExecution, ToolReply, TurnBoundary,
    TurnOutcome, add_file_approval_fields, retain_tool_text,
};
use dshr_plugin_host::{
    HumanCommandExecutor, JOB_TOOLS, ShellAclBackend, ShellSettings, TitleChange,
    TitleProviderSettings, TitleSettings, ToolChainSettings, ToolWorker, WEB_TOOLS, WebSettings,
    feedback_telemetry_config, is_mcp_tool, profile::ProfilePlan,
};
use dshr_session_log::{Encoding, SessionPersistence};
use serde::Deserialize;
use serde_json::{Value, json};
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};

use crate::approval_cli::ApprovalInput;
use crate::fs_search::{FileMutations, FileToolSelection, SpillStore, ToolBackend, WorkspaceFiles};
use crate::instructions_cli::{InstructionSettings, WorkspaceInstructions};
use crate::mcp_cli::{McpBridge, McpSelection};
use crate::model_cli::Selection;
use crate::shared_cordis_cli::SharedCordis;
use crate::shell_cli::ShellBridge;
use crate::skills_cli::{SkillSettings, WorkspaceSkills};
use crate::subagent_cli::{
    CHILD_GUIDANCE, ChildRunner, FORK_TOOL, INTERRUPT_TOOL, SEND_TOOL, SPAWN_TOOL, Subagents,
    validate_composition,
};
use crate::subagent_delivery::ChildInbox;
use crate::system_prompt_cli::SystemPromptSettings;
use crate::team_cli::{RUN_CODE, TeamBridge, TeamSettings, WORKFLOW, is_collaboration_tool};
use crate::web_cli::{WebBridge, WebSelection};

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

fn with_persistence(
    mut options: Options,
    command: impl FnOnce(Options, PersistenceBackend) -> io::Result<ExitCode>,
) -> io::Result<ExitCode> {
    let config = options.persistence_config()?;
    let context = Context::new();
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
    persistence: Option<StorageMode>,
    workspace: Option<PathBuf>,
    id: Option<String>,
    script: Option<PathBuf>,
    request_file: Option<PathBuf>,
    query_backend: QueryBackend,
    output_data_dir: Option<PathBuf>,
    model: Option<String>,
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
        let profile = self
            .profile
            .as_deref()
            .map(Profile::read)
            .transpose()?
            .unwrap_or_default();
        let root = required(
            self.root.take().or(profile.data_dir),
            "--data-dir or profile dataDir",
        )?;
        self.root = Some(root.clone());
        self.installation = self.installation.take().or(profile.dsh_install);
        self.search_backend = self.search_backend.or(profile.plugins.search);
        self.read_backend = self.read_backend.or(profile.plugins.read);
        self.mcp_backend = self.mcp_backend.or(profile.plugins.mcp);
        self.shell_job_backend = self.shell_job_backend.or(profile.plugins.subprocess);
        self.todo_backend = self
            .todo_backend
            .or(self.dsh_tools.then_some(ToolBackend::Dsh))
            .or(profile.plugins.todo);
        self.dsh_home = env::var_os("DSH_HOME").map(PathBuf::from);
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
    Child(&'a mut Session, &'a Cancellation, Option<&'a ChildInbox>),
    Queued(Box<Session>, &'a Cancellation),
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

fn run_for(mut options: Options, target: RunTarget<'_>) -> io::Result<ExitCode> {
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
        crate::headless::read_task(options.prompt.take())?
    } else {
        required(options.prompt.take(), "-- PROMPT")?
    };
    if !options.headless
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
    if !options.headless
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
    if prompt.trim().is_empty() && !queued_child {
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
        if !shared && !is_builtin_tool(name) {
            return Err(input_error(format!("unknown allowed tool {name}")));
        }
    }
    if options.allow.contains("read_image") {
        crate::fs_search::read_image::check_profile(options.dsh_plan.as_ref())?;
    }
    let program = options.allow.contains(RUN_CODE);
    let search = (!program
        && (options.fs_search || options.allow.contains("glob") || options.allow.contains("grep")))
    .then_some(options.search_backend.unwrap_or_default());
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
    let todo_enabled = options.dsh_tools || options.allow.contains("todo_write");
    let todo = todo_enabled
        .then(|| {
            let settings = options
                .dsh_plan
                .as_ref()
                .map(ToolChainSettings::from_profile)
                .transpose()?
                .unwrap_or_default();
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
    let skills = options
        .allow
        .contains("skill")
        .then(|| {
            SkillSettings::from_profile(options.dsh_plan.as_ref(), options.dsh_home.as_deref())
        })
        .transpose()?;
    let mut shell_tools = ["pwsh"]
        .into_iter()
        .chain(JOB_TOOLS)
        .filter(|name| options.allow.contains(*name))
        .collect::<Vec<_>>();
    let shell_enabled = !shell_tools.is_empty();
    let mcp_tools = options
        .allow
        .iter()
        .map(String::as_str)
        .filter(|name| is_mcp_tool(name))
        .collect::<Vec<_>>();
    let web_tools = WEB_TOOLS
        .into_iter()
        .filter(|name| options.allow.contains(*name))
        .collect::<Vec<_>>();
    let web_settings = (!web_tools.is_empty())
        .then(|| {
            WebSettings::new(
                options.dsh_plan.as_ref(),
                &web_tools,
                if options.script.is_some() {
                    "scripted"
                } else {
                    "deepseek-official"
                },
            )
        })
        .transpose()?;
    let mut team_settings = (!matches!(&target, RunTarget::Child(..))
        && options.allow.iter().any(|name| is_collaboration_tool(name)))
    .then(|| {
        TeamSettings::from_profile(
            options.dsh_plan.as_ref(),
            required(options.root.as_deref(), "resolved data directory")?,
            &options.allow,
            options.eager_ptc_startup,
        )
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
        || team_settings.is_some()
        || web_settings.is_some())
    .then(|| {
        let mut builder = if job_workflow.is_some() {
            let mut builder = tokio::runtime::Builder::new_multi_thread();
            builder.worker_threads(1);
            builder
        } else {
            tokio::runtime::Builder::new_current_thread()
        };
        builder.enable_all().build()
    })
    .transpose()?;
    let worker = runtime
        .as_ref()
        .and(options.installation.as_deref())
        .map(|installation| Arc::new(ToolWorker::new(installation, Duration::from_secs(8))));
    let runtime = || runtime.as_ref().expect("tool runtime is enabled");
    let skills = skills
        .map(|settings| {
            WorkspaceSkills::new(runtime(), worker.clone(), settings, options.skill_backend)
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
                    read,
                    mutations,
                    mutation_backend: options.mutation_backend,
                    working_directory,
                    directory_backend: options.directory_backend,
                    writable_roots: &writable_roots,
                },
                spill.as_ref(),
            )
        })
        .transpose()?;
    let shell = shell_enabled
        .then(|| {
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
                required(worker.clone(), "--dsh-install or profile dshInstall")?,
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
        .transpose()?;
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
            shell: shell.as_ref(),
            mcp: mcp.as_ref(),
            web: web.as_ref(),
            team: team_settings.map(|settings| (runtime(), worker.as_deref(), settings)),
            spill: spill.as_ref().zip(spill_budget),
            writable_roots: &writable_roots,
        },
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
    let mut model = open_model(&mut options, &session)?;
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

fn open_model(options: &mut Options, session: &Session) -> io::Result<Box<dyn Model>> {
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
    let selection = match std::mem::take(&mut options.workflow_route) {
        ChildRoute::Unavailable(model) => return Ok(Box::new(model)),
        ChildRoute::Model(model) => {
            Selection::for_workflow_model(options.dsh_plan.as_ref(), model)?
        }
        ChildRoute::Inherited => Selection::resolve(
            options.dsh_plan.as_ref(),
            options.model.take(),
            options.reasoning_effort,
            session.events(),
        )?,
    };
    let key = env::var(&selection.api_key_env)
        .map_err(|_| input_error(format!("set {} or use --script", selection.api_key_env)))?;
    // The locked adapter uses JavaScript String.trim for credentials.
    let key =
        key.trim_matches(|ch: char| ch == '\u{feff}' || (ch.is_whitespace() && ch != '\u{85}'));
    if key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(input_error(format!(
            "{} is empty or invalid",
            selection.api_key_env
        )));
    }
    let base_url = match selection.base_url {
        Some(url) => url,
        None => match env::var("DEEPSEEK_BASE_URL") {
            Ok(url) => url,
            Err(env::VarError::NotPresent) => DeepSeekModel::DEFAULT_BASE_URL.into(),
            Err(_) => return Err(input_error("DEEPSEEK_BASE_URL must be Unicode")),
        },
    };
    let mut model = DeepSeekModel::new(
        &base_url,
        selection.model,
        key.to_owned(),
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

fn image_config(options: &Options) -> io::Result<ImageConfig> {
    let mut store = json!({});
    let mut provider = json!({});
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
    Ok(ImageConfig {
        installation: options.installation.clone(),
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
    shell: Option<&'a ShellBridge<'runtime>>,
    mcp: Option<&'a McpBridge<'runtime>>,
    web: Option<&'a WebBridge<'runtime>>,
    team: Option<(
        &'runtime tokio::runtime::Runtime,
        Option<&'a ToolWorker>,
        TeamSettings,
    )>,
    spill: Option<(&'a SpillStore, u64)>,
    writable_roots: &'a [PathBuf],
}

fn continuable_runner(template: Options) -> ChildRunner {
    Arc::new(move |session, signal, prompt, inbox| {
        let descriptor = session.delegation_descriptor();
        validate_composition(descriptor)?;
        let mut child = template.clone();
        let allowed = descriptor["toolFilter"]["allow"]
            .as_array()
            .expect("validated tool filter");
        child
            .allow
            .retain(|name| allowed.iter().any(|entry| entry == name.as_str()));
        child.model = descriptor["agentModel"].as_str().map(str::to_owned);
        child.reasoning_effort = Some(ReasoningEffort::parse(
            descriptor["agentReasoningEffort"]
                .as_str()
                .expect("validated reasoning effort"),
        )?);
        child.prompt = prompt;
        run_for(child, RunTarget::Child(session, signal, Some(inbox))).map(|_| ())
    })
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
) -> io::Result<ExitCode> {
    let mut approval_input = options
        .approval_stdio
        .then(|| ApprovalInput::open(options.json))
        .transpose()?;
    let mut approval = approval_input.as_mut().map(|input| {
        move |request: ApprovalRequest<'_>, signal: &Cancellation| input.respond(request, signal)
    });
    let StepPlugins {
        shared,
        mut instructions,
        skills,
        shell,
        mcp,
        web,
        team,
        spill,
        writable_roots,
    } = plugins;
    let startup =
        matches!(&target, RunTarget::Cli(..)) && !(options.headless && options.id.is_some());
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
        RunTarget::Queued(session, _) => {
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
    if options.allow.contains("pwsh") {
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
    let plan_enabled = options.dsh_plan.as_ref().is_none_or(|profile| {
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
    let mut model = open_model(options, session)?;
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
    let signal = if let Some(cancel) = command_signal.or(delegated_cancel) {
        cancel
    } else {
        cli_signal = console_cancellation(options.cancel_after)?;
        &cli_signal
    };

    let permissions = crate::permission_cli::config(options.dsh_plan.as_ref())?;
    let team = team
        .filter(|_| session.header()["origin"] != "subagent")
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
    let file_permissions = session.configure_permissions(
        &permissions,
        options.permission_mode.as_deref(),
        options.approval_policy,
    )?;
    let spawn_child = options.allow.contains(SPAWN_TOOL);
    let fork_child = options.allow.contains(FORK_TOOL);
    let continuable_children = team.as_ref().is_some_and(|bridge| {
        bridge
            .definitions
            .iter()
            .any(|definition| matches!(definition.name.as_ref(), SEND_TOOL | INTERRUPT_TOOL))
    });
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
    let delegated = spawn_child || fork_child || continuable_children;
    let child_options = (delegated || workflow_definition.is_some()).then(|| {
        let mut child = options.clone();
        child.shared_host = shared_host.clone();
        child.allow.remove(SPAWN_TOOL);
        child.allow.remove(FORK_TOOL);
        child.allow.remove(crate::plugin_manager_cli::NAME);
        child.allow.retain(|name| !is_collaboration_tool(name));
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
        ))
    } else {
        None
    };
    let subagents = delegated
        .then(|| {
            Subagents::new(
                options.dsh_plan.as_ref(),
                session,
                spawn_child,
                fork_child,
                runner,
            )
        })
        .transpose()?;
    let delegate =
        |model: &mut dyn Model, parent: &mut Session, call: &ToolCall, cancel: &Cancellation| {
            let mut child = child_options
                .as_ref()
                .expect("delegation tool is active")
                .clone();
            let request = model
                .request_metadata()
                .ok_or_else(|| input_error("subagent requires a model route"))?;
            let composition = continuable_children.then(|| json!({
                "agentProvider":model.provider(), "agentModel":model.name(),
                "agentReasoningEffort":request.reasoning_effort, "toolFilter":{"allow":child.allow},
            }));
            pin_child_route(&mut child, model, &request)?;
            subagents
                .as_ref()
                .expect("delegation tool is active")
                .start(
                    parent,
                    call,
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
                    .as_ref()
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
                    .execute_workflow(session, call, cancel, run_child, subagents.as_ref())
            }
        };
    let schema = options.structured_output.as_ref();
    let output_validator = schema
        .map(jsonschema::validator_for)
        .transpose()
        .map_err(|error| input_error(format!("invalid workflow output schema: {error}")))?;
    let allow = |name: &str| {
        options.allow.contains(name)
            || (schema.is_some() && name == crate::workflow_cli::STRUCTURED_OUTPUT)
    };
    let mut submit_output = |_: &mut Session, call: &ToolCall, cancel: &Cancellation| {
        cancel.check()?;
        crate::workflow_cli::submit_structured(
            output_validator
                .as_ref()
                .expect("structured tool is registered"),
            call,
        )
    };
    let goal_settings = GoalTool::ALL
        .iter()
        .any(|tool| allow(tool.name()))
        .then(|| goal_tool_settings(options.dsh_plan.as_ref()))
        .transpose()?;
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
    let mut call_shell =
        |session: &mut Session, call: &ToolCall, mode: SandboxMode, cancel: &Cancellation| {
            shell
                .expect("PowerShell tool is registered")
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
            move |session: &mut Session, call: &ToolCall, cancel: &Cancellation| bridge
                .execute(session, call, cancel);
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
        let children = subagents.as_ref();
        vec![
            move |session: &mut Session, call: &ToolCall, cancel: &Cancellation| {
                if call.name == RUN_CODE {
                    bridge.execute_program(session, call, cancel, files)
                } else {
                    bridge.execute(session, call, cancel, children)
                }
            };
            bridge.definitions.len()
        ]
    });
    let demo_tool = Tool {
        definition: ToolDefinition {
            name: "count_chars".into(),
            description: "Count Unicode scalar values in a string.".to_owned(),
            input_schema: json!({"type": "object", "properties": {"text": {"type": "string"}},
                "required": ["text"], "additionalProperties": false}),
        },
        execute: ToolExecution::Native(count_chars),
    };
    let mut tools = if options.allow.contains(RUN_CODE) {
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
    let mut manage_profile = |_: &mut Session, call: &ToolCall, cancellation: &Cancellation| {
        profile_management
            .as_ref()
            .expect("registered profile tool")
            .execute(call, cancellation)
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
    if spawn_child {
        tools.push(Tool {
            definition: Subagents::definition(SPAWN_TOOL, continuable_children),
            execute: ToolExecution::WithModel(&mut call_subagent),
        });
    }
    if fork_child {
        tools.push(Tool {
            definition: Subagents::definition(FORK_TOOL, continuable_children),
            execute: ToolExecution::WithModel(&mut call_fork),
        });
    }
    if let Some(definition) = todo_definition {
        tools.push(Tool {
            definition,
            execute: ToolExecution::External(&mut call_todo),
        });
    }
    if let Some(skills) = skills {
        tools.push(Tool {
            definition: skills.definition(),
            execute: ToolExecution::External(&mut call_skill),
        });
    }
    if let Some(shell) = shell {
        if let Some(definition) = shell.definition("pwsh") {
            tools.push(Tool {
                definition,
                execute: ToolExecution::Shell(&mut call_shell),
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
                    execute: ToolExecution::External(execute),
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
                .filter(|definition| definition.name != WORKFLOW)
                .cloned()
                .zip(calls)
                .map(|(definition, execute)| Tool {
                    definition,
                    execute: ToolExecution::External(execute),
                }),
        );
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
    let titles = if delegated_cancel.is_some() {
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
    if let Some(approval) = approval.as_mut() {
        agent = agent.with_approval_responder(approval);
    }
    if delegated_cancel.is_some() {
        let (mut system, order) = opening.unwrap_or_default();
        if !system.is_empty() {
            system.push_str("\n\n");
        }
        system.push_str(CHILD_GUIDANCE);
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
    if use_step_context {
        agent = agent.with_step_context(&mut compose);
    }
    let mut checkpoint = |session: &mut Session, boundary| {
        if let Some(inbox) = child_inbox
            && !matches!(boundary, TurnBoundary::AfterTurn)
        {
            inbox.drain(session, matches!(boundary, TurnBoundary::Idle), signal)?;
        }
        if let Some(subagents) = &subagents {
            subagents.checkpoint(session, boundary, signal)?;
        }
        if let Some(shell) = shell.filter(|shell| shell.has_jobs())
            && !matches!(boundary, TurnBoundary::Idle)
        {
            shell.checkpoint(session, boundary)?;
        }
        Ok(())
    };
    if shell.is_some_and(ShellBridge::has_jobs) || subagents.is_some() || child_inbox.is_some() {
        agent = agent.with_turn_checkpoint(&mut checkpoint);
    }
    if child_inbox.is_some() {
        agent = agent.with_preserved_inbox_on_cancel();
    }
    if delegated_cancel.is_some() {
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
        plan.enabled_config("session", "@deepseek-ai/dsh-session")?;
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
