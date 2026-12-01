//! Private runner for the locked DSH Windows subprocess provider.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::io::{self, BufRead, BufReader, PipeReader, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use dshr_agent_core::Cancellation;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use windows_sys::Win32::Foundation::{
    DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows_sys::Win32::System::JobObjects::{
    CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW,
    CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
    GetExitCodeProcess, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_INFORMATION,
    ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW, UpdateProcThreadAttribute,
    WaitForSingleObject,
};

const TARGET_DESCRIPTORS: [i32; 3] = [4, 5, 6];
const MAX_REQUEST_BYTES: u64 = 1024 * 1024;
const WAIT_MS: u32 = 10;
const RUNNING: u8 = 0;
const TERMINATE: u8 = 1;
const DISCONNECTED: u8 = 2;

type InvalidParameterHandler = unsafe extern "C" fn(*const u16, *const u16, *const u16, u32, usize);

unsafe extern "C" {
    fn _get_osfhandle(fd: i32) -> isize;
    fn _close(fd: i32) -> i32;
    fn _set_thread_local_invalid_parameter_handler(
        handler: Option<InvalidParameterHandler>,
    ) -> Option<InvalidParameterHandler>;
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
enum Control {
    Start {
        application: String,
        argv: Vec<String>,
        cwd: String,
        env: BTreeMap<String, String>,
        #[serde(default, rename = "readOnlySandbox")]
        read_only_sandbox: Option<ReadOnlySandbox>,
        #[serde(default, rename = "workspaceWriteSandbox")]
        workspace_write_sandbox: Option<Box<WorkspaceWriteSandbox>>,
    },
    Terminate,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadOnlySandbox {
    workspace: String,
    temp: String,
}

impl ReadOnlySandbox {
    fn prepare(&self) -> io::Result<OwnedHandle> {
        let workspace = shell_directory(&self.workspace)?;
        shell_directory(&self.temp)?;
        crate::shell_workspace::check(workspace)?;
        crate::windows_shell_token::restricted_token(None)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WorkspaceWriteSandbox {
    workspace: String,
    temp: String,
    write_sid: String,
    temp_write_sid: String,
}

impl WorkspaceWriteSandbox {
    fn prepare(&self, env: &mut BTreeMap<String, String>) -> io::Result<OwnedHandle> {
        let workspace = shell_directory(&self.workspace)?;
        let temp = shell_directory(&self.temp)?;
        crate::shell_workspace::check(workspace)?;
        let workspace_path = workspace.canonicalize()?;
        let temp_path = temp.canonicalize()?;
        for ancestor in temp_path.ancestors() {
            if same_path(ancestor, &workspace_path)? {
                return Err(invalid(
                    "PowerShell private temp must be outside the workspace",
                ));
            }
        }
        crate::shell_workspace::check_private_temp(&temp_path)?;
        // Use the provider's path spelling for its SID hash, as the locked runner does.
        if self.write_sid != write_sid(&self.workspace, false)
            || self.temp_write_sid != write_sid(&self.temp, true)
        {
            return Err(invalid(
                "PowerShell write grant does not match its directory",
            ));
        }
        env.retain(|name, _| {
            !name.eq_ignore_ascii_case("TMP") && !name.eq_ignore_ascii_case("TEMP")
        });
        env.insert("TMP".into(), self.temp.clone());
        env.insert("TEMP".into(), self.temp.clone());
        crate::windows_shell_token::restricted_token(Some([&self.write_sid, &self.temp_write_sid]))
    }
}

fn shell_directory(value: &str) -> io::Result<&Path> {
    let directory = Path::new(value);
    if !directory.is_absolute() || !directory.is_dir() {
        return Err(invalid(
            "PowerShell sandbox requires absolute workspace and temp directories",
        ));
    }
    Ok(directory)
}

pub(super) fn same_path(left: &Path, right: &Path) -> io::Result<bool> {
    let left: Vec<_> = left.as_os_str().encode_wide().collect();
    let right: Vec<_> = right.as_os_str().encode_wide().collect();
    // SAFETY: Both buffers remain live for the call. Windows paths fit in an i32 length.
    let result = unsafe {
        CompareStringOrdinal(
            left.as_ptr(),
            left.len() as i32,
            right.as_ptr(),
            right.len() as i32,
            1,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(result == CSTR_EQUAL)
}

pub(super) fn write_sid(path: &str, private_temp: bool) -> String {
    const MAX_SUBAUTHORITY: u32 = (1 << 30) - 1;
    let mut hash = Sha256::new();
    if private_temp {
        hash.update(b"temp\0");
    }
    hash.update(path.as_bytes());
    let digest = hash.finalize();
    let subauthority = |offset| {
        u32::from_le_bytes(digest[offset..offset + 4].try_into().unwrap()) % MAX_SUBAUTHORITY + 1
    };
    let suffix = if private_temp { "-1" } else { "" };
    format!("S-1-4-{}-{}{suffix}", subauthority(0), subauthority(4))
}

pub(super) fn run() -> io::Result<()> {
    let mut input = BufReader::new(io::stdin());
    let mut output = io::stdout().lock();
    let Some(request) = read_control(&mut input)? else {
        return Ok(());
    };
    let Control::Start {
        application,
        argv,
        cwd,
        mut env,
        read_only_sandbox,
        workspace_write_sandbox,
    } = request
    else {
        return cancelled(&mut output);
    };

    let control = Arc::new(AtomicU8::new(RUNNING));
    let reader_control = Arc::clone(&control);
    std::thread::Builder::new().spawn(move || {
        if matches!(read_control(&mut input), Ok(Some(Control::Terminate))) {
            reader_control.store(TERMINATE, Ordering::Release);
            // A parent that disconnected after cancelling cannot read a result.
            let _ = read_control(&mut input);
        }
        reader_control.store(DISCONNECTED, Ordering::Release);
    })?;

    let stdio = inherit_stdio()?;
    let confined = read_only_sandbox.is_some() || workspace_write_sandbox.is_some();
    let token = match (read_only_sandbox, workspace_write_sandbox) {
        (Some(sandbox), None) => sandbox.prepare().map(Some),
        (None, Some(sandbox)) => sandbox.prepare(&mut env).map(Some),
        (None, None) => Ok(None),
        (Some(_), Some(_)) => Err(invalid("conflicting PowerShell sandbox modes")),
    };
    let process = token.map_err(StartError::Runner).and_then(|token| {
        JobProcess::create(&application, &argv, &cwd, &env, &stdio, token.as_ref())
    });
    for descriptor in TARGET_DESCRIPTORS {
        // SAFETY: inherit_stdio has verified these are live descriptors owned by this runner.
        unsafe { _close(descriptor) };
    }
    let process = match process {
        Err(StartError::Runner(error) | StartError::Spawn(error)) if confined => {
            return acl_unavailable(&mut output, stdio, &error);
        }
        result => {
            drop(stdio);
            result
        }
    };
    let process = match process {
        Ok(process) => process,
        Err(StartError::Spawn(error)) => return spawn_error(&mut output, &argv[0], &error),
        Err(StartError::Runner(error)) => return Err(error),
    };
    match control.load(Ordering::Acquire) {
        TERMINATE => return cancelled(&mut output),
        DISCONNECTED => return Ok(()),
        _ => process.resume()?,
    }
    process.finish(
        || control.load(Ordering::Acquire),
        |code| {
            emit(
                &mut output,
                json!({"type": "target-exit", "exitCode": code}),
            )
        },
        confined,
    )
}

fn read_control(input: &mut impl BufRead) -> io::Result<Option<Control>> {
    let mut bytes = Vec::new();
    if input
        .take(MAX_REQUEST_BYTES + 1)
        .read_until(b'\n', &mut bytes)?
        == 0
    {
        return Ok(None);
    }
    if bytes.len() as u64 > MAX_REQUEST_BYTES || bytes.last() != Some(&b'\n') {
        return Err(invalid("malformed Windows Job control frame"));
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(io::Error::from)
}

pub(super) struct JobProcess {
    job: OwnedHandle,
    process: OwnedHandle,
    thread: OwnedHandle,
}

enum StartError {
    Runner(io::Error),
    Spawn(io::Error),
}

impl From<io::Error> for StartError {
    fn from(error: io::Error) -> Self {
        Self::Runner(error)
    }
}

impl JobProcess {
    pub(super) fn start_read_only(
        argv: &[String],
        workdir: &str,
        workspace: &Path,
        temp: &Path,
        env: &BTreeMap<String, String>,
    ) -> io::Result<(Self, PipeReader, PipeReader)> {
        let workspace = workspace
            .to_str()
            .ok_or_else(|| invalid("PowerShell workspace must be Unicode"))?;
        let temp = temp
            .to_str()
            .ok_or_else(|| invalid("PowerShell temp must be Unicode"))?;
        let token = ReadOnlySandbox {
            workspace: workspace.into(),
            temp: temp.into(),
        }
        .prepare()?;
        Self::start_shell(argv, workdir, &token, env)
    }

    pub(super) fn start_workspace_write(
        argv: &[String],
        workdir: &str,
        grant: &crate::windows_shell_grant::WorkspaceWriteGrant,
        mut env: BTreeMap<String, String>,
    ) -> io::Result<(Self, PipeReader, PipeReader)> {
        let sandbox = WorkspaceWriteSandbox {
            workspace: grant.workspace.clone(),
            temp: grant.temp.clone(),
            write_sid: write_sid(&grant.workspace, false),
            temp_write_sid: write_sid(&grant.temp, true),
        };
        let token = sandbox.prepare(&mut env)?;
        Self::start_shell(argv, workdir, &token, &env)
    }

    fn start_shell(
        argv: &[String],
        workdir: &str,
        token: &OwnedHandle,
        env: &BTreeMap<String, String>,
    ) -> io::Result<(Self, PipeReader, PipeReader)> {
        let stdin = std::fs::File::open("NUL")?;
        let (stdout, stdout_writer) = io::pipe()?;
        let (stderr, stderr_writer) = io::pipe()?;
        let application = argv
            .first()
            .ok_or_else(|| invalid("missing PowerShell executable"))?;
        let process = dshr_plugin_host::with_process_spawn(|| {
            let stdio = [
                duplicate_for_child(stdin.as_raw_handle())?,
                duplicate_for_child(stdout_writer.as_raw_handle())?,
                duplicate_for_child(stderr_writer.as_raw_handle())?,
            ];
            Self::create(application, argv, workdir, env, &stdio, Some(token)).map_err(|error| {
                match error {
                    StartError::Runner(error) | StartError::Spawn(error) => error,
                }
            })
        })?;
        Ok((process, stdout, stderr))
    }

    pub(super) fn wait_shell(
        self,
        cancel: &Cancellation,
        deadline: Instant,
    ) -> io::Result<(Option<u32>, bool)> {
        cancel.check()?;
        if Instant::now() >= deadline {
            return Ok((None, true));
        }
        self.resume()?;
        let expired = std::cell::Cell::new(false);
        let mut exit = None;
        self.finish(
            || {
                if cancel.is_cancelled() {
                    TERMINATE
                } else if Instant::now() >= deadline {
                    expired.set(true);
                    TERMINATE
                } else {
                    RUNNING
                }
            },
            |code| {
                exit = Some(code);
                Ok(())
            },
            true,
        )?;
        cancel.check()?;
        Ok((exit, expired.get()))
    }

    fn create(
        application: &str,
        argv: &[String],
        cwd: &str,
        environment: &BTreeMap<String, String>,
        stdio: &[OwnedHandle; 3],
        token: Option<&OwnedHandle>,
    ) -> Result<Self, StartError> {
        if !Path::new(application).is_absolute() || !Path::new(cwd).is_absolute() || argv.is_empty()
        {
            return Err(
                invalid("Windows Job requires absolute application and working directory").into(),
            );
        }
        let application = wide(application)?;
        let cwd = wide(cwd)?;
        let mut command = command_line(argv)?;
        let environment = environment_block(environment)?;

        // SAFETY: An unnamed job with no custom security owns only the new process tree.
        let job = owned_handle(unsafe { CreateJobObjectW(null(), null()) })?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: The information class expects exactly the input structure below.
        os_result(unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        })?;
        let handles = stdio.each_ref().map(AsRawHandle::as_raw_handle);
        let jobs = [job.as_raw_handle()];
        let mut attributes = AttributeList::new()?;
        attributes.add(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)?;
        attributes.add(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        [
            startup.StartupInfo.hStdInput,
            startup.StartupInfo.hStdOutput,
            startup.StartupInfo.hStdError,
        ] = handles;
        startup.lpAttributeList = attributes.as_ptr();
        let mut child = PROCESS_INFORMATION::default();
        let flags = CREATE_SUSPENDED
            | CREATE_NO_WINDOW
            | CREATE_UNICODE_ENVIRONMENT
            | EXTENDED_STARTUPINFO_PRESENT;
        // SAFETY: The input buffers, attributes and optional token remain live during creation.
        // Windows assigns the suspended child to the job, inheriting only the listed handles.
        let result = unsafe {
            match token {
                Some(token) => CreateProcessAsUserW(
                    token.as_raw_handle(),
                    application.as_ptr(),
                    command.as_mut_ptr(),
                    null(),
                    null(),
                    1,
                    flags,
                    environment.as_ptr().cast(),
                    cwd.as_ptr(),
                    &startup.StartupInfo,
                    &mut child,
                ),
                None => CreateProcessW(
                    application.as_ptr(),
                    command.as_mut_ptr(),
                    null(),
                    null(),
                    1,
                    flags,
                    environment.as_ptr().cast(),
                    cwd.as_ptr(),
                    &startup.StartupInfo,
                    &mut child,
                ),
            }
        };
        os_result(result).map_err(StartError::Spawn)?;
        Ok(Self {
            job,
            process: owned_handle(child.hProcess)?,
            thread: owned_handle(child.hThread)?,
        })
    }

    fn resume(&self) -> io::Result<()> {
        // SAFETY: The thread handle is owned by this runner and the target is already in its job.
        if unsafe { ResumeThread(self.thread.as_raw_handle()) } == u32::MAX {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn finish(
        self,
        control: impl Fn() -> u8,
        mut on_exit: impl FnMut(u32) -> io::Result<()>,
        reap_on_root_exit: bool,
    ) -> io::Result<()> {
        drop(self.thread);
        let mut root = Some(self.process);
        let job = self.job;
        let mut terminated = false;
        loop {
            match control() {
                DISCONNECTED => return Ok(()),
                TERMINATE if !terminated => {
                    // SAFETY: The handle owns only this invocation's job.
                    os_result(unsafe { TerminateJobObject(job.as_raw_handle(), 1) })?;
                    terminated = true;
                }
                _ => {}
            }
            if let Some(process) = &root {
                // SAFETY: The root process handle keeps its exit status available.
                match unsafe { WaitForSingleObject(process.as_raw_handle(), WAIT_MS) } {
                    WAIT_TIMEOUT => continue,
                    WAIT_OBJECT_0 => {
                        let mut code = 0;
                        // SAFETY: The handle and the destination DWORD are live.
                        os_result(unsafe {
                            GetExitCodeProcess(process.as_raw_handle(), &mut code)
                        })?;
                        if reap_on_root_exit && !terminated {
                            // The original ACL runner closes its inner kill-on-close job on shell exit.
                            // SAFETY: This job owns only the restricted invocation and its descendants.
                            os_result(unsafe { TerminateJobObject(job.as_raw_handle(), 1) })?;
                            terminated = true;
                        }
                        on_exit(code)?;
                        root = None;
                    }
                    _ => return Err(io::Error::last_os_error()),
                }
            }
            let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            // SAFETY: The information class expects exactly this output structure.
            os_result(unsafe {
                QueryInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectBasicAccountingInformation,
                    (&raw mut info).cast(),
                    size_of_val(&info) as u32,
                    null_mut(),
                )
            })?;
            if info.ActiveProcesses == 0 {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(u64::from(WAIT_MS)));
        }
    }
}

struct AttributeList(Vec<usize>);

impl AttributeList {
    fn new() -> io::Result<Self> {
        let mut size = 0;
        // SAFETY: A null list is the documented sizing call.
        unsafe { InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut size) };
        if size == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut words = vec![0; size.div_ceil(size_of::<usize>())];
        // SAFETY: The backing storage is aligned and has at least the requested byte length.
        os_result(unsafe {
            InitializeProcThreadAttributeList(words.as_mut_ptr().cast(), 2, 0, &mut size)
        })?;
        Ok(Self(words))
    }

    fn as_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }

    fn add(&mut self, attribute: u32, handles: &[HANDLE]) -> io::Result<()> {
        // SAFETY: The caller retains the handle array through CreateProcessW.
        os_result(unsafe {
            UpdateProcThreadAttribute(
                self.as_ptr(),
                0,
                attribute as usize,
                handles.as_ptr().cast::<c_void>(),
                size_of_val(handles),
                null_mut(),
                null(),
            )
        })
    }
}

impl Drop for AttributeList {
    fn drop(&mut self) {
        // SAFETY: The storage contains an initialized process attribute list.
        unsafe { DeleteProcThreadAttributeList(self.0.as_mut_ptr().cast()) };
    }
}

fn inherit_stdio() -> io::Result<[OwnedHandle; 3]> {
    unsafe extern "C" fn invalid_crt_fd(
        _: *const u16,
        _: *const u16,
        _: *const u16,
        _: u32,
        _: usize,
    ) {
    }

    let duplicate = |descriptor| -> io::Result<OwnedHandle> {
        // SAFETY: Use a thread-local nonfatal handler while probing only our own descriptors.
        let handle = unsafe {
            let prior = _set_thread_local_invalid_parameter_handler(Some(invalid_crt_fd));
            let handle = _get_osfhandle(descriptor) as HANDLE;
            _set_thread_local_invalid_parameter_handler(prior);
            handle
        };
        if matches!(handle as isize, -2..=0) {
            return Err(invalid("missing Windows Job target stdio"));
        }
        duplicate_for_child(handle)
    };
    let [stdin, stdout, stderr] = TARGET_DESCRIPTORS;
    Ok([duplicate(stdin)?, duplicate(stdout)?, duplicate(stderr)?])
}

fn duplicate_for_child(handle: HANDLE) -> io::Result<OwnedHandle> {
    let mut copy = null_mut();
    // SAFETY: Callers pass a live local handle, and the destination pointer is writable.
    os_result(unsafe {
        let this = GetCurrentProcess();
        DuplicateHandle(this, handle, this, &mut copy, 0, 1, DUPLICATE_SAME_ACCESS)
    })?;
    owned_handle(copy)
}

fn command_line(argv: &[String]) -> io::Result<Vec<u16>> {
    let mut command = Vec::new();
    for argument in argv {
        if argument.contains('\0') {
            return Err(invalid("NUL in Windows Job argument"));
        }
        if !command.is_empty() {
            command.push(u16::from(b' '));
        }
        let quote = u16::from(b'"');
        let slash = u16::from(b'\\');
        command.push(quote);
        let mut slashes = 0;
        for unit in argument.encode_utf16() {
            if unit == slash {
                slashes += 1;
                continue;
            }
            command.extend(std::iter::repeat_n(
                slash,
                if unit == quote {
                    2 * slashes + 1
                } else {
                    slashes
                },
            ));
            command.push(unit);
            slashes = 0;
        }
        command.extend(std::iter::repeat_n(slash, 2 * slashes));
        command.push(quote);
    }
    command.push(0);
    Ok(command)
}

fn environment_block(env: &BTreeMap<String, String>) -> io::Result<Vec<u16>> {
    let mut entries = env.iter().collect::<Vec<_>>();
    entries.sort_by_cached_key(|(name, _)| name.to_uppercase());
    let mut block = Vec::new();
    for (name, value) in entries {
        let key = name.strip_prefix('=').unwrap_or(name);
        if key.is_empty() || key.contains('=') {
            return Err(invalid("invalid Windows Job environment name"));
        }
        block.extend(wide(&format!("{name}={value}"))?);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

fn wide(value: &str) -> io::Result<Vec<u16>> {
    if value.contains('\0') {
        return Err(invalid("NUL in Windows Job request"));
    }
    Ok(value.encode_utf16().chain([0]).collect())
}

fn cancelled(output: &mut impl Write) -> io::Result<()> {
    emit(
        output,
        json!({"type": "error", "error": {"name": "Error", "message": "subprocess target start was cancelled"}}),
    )
}

fn spawn_error(output: &mut impl Write, program: &str, error: &io::Error) -> io::Result<()> {
    let code = match error.kind() {
        io::ErrorKind::NotFound => "ENOENT",
        io::ErrorKind::PermissionDenied => "EACCES",
        _ => "UNKNOWN",
    };
    emit(
        output,
        json!({"type": "error", "error": {"name": "Error", "message": error.to_string(),
        "code": code, "syscall": format!("spawn {program}"), "path": program}}),
    )
}

fn acl_unavailable(
    output: &mut impl Write,
    [stdin, stdout, stderr]: [OwnedHandle; 3],
    error: &io::Error,
) -> io::Result<()> {
    // Preserve the locked ACL runner's failure signature for the provider's classifier.
    writeln!(std::fs::File::from(stderr), "windows-acl-run: {error}")?;
    drop((stdin, stdout));
    emit(output, json!({"type": "target-exit", "exitCode": 127}))
}

fn emit(output: &mut impl Write, value: Value) -> io::Result<()> {
    serde_json::to_writer(&mut *output, &value)?;
    output.write_all(b"\n")?;
    output.flush()
}

fn owned_handle(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: Callers supply a newly created or duplicated handle.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn os_result(value: i32) -> io::Result<()> {
    if value == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
