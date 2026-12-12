//! Run a benchmark command in a fresh Windows job and report process-tree counters.

#[cfg(windows)]
fn main() {
    match windows::measure() {
        Ok(code) => std::process::exit(code as i32),
        Err(error) => {
            eprintln!("measure_process_tree: {error}");
            std::process::exit(1);
        }
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("measure_process_tree requires Windows");
    std::process::exit(1);
}

#[cfg(windows)]
mod windows {
    use std::ffi::OsStr;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::ptr::{null, null_mut};
    use std::time::{Duration, Instant};

    use serde_json::json;
    use windows_sys::Win32::Foundation::{
        DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectBasicAndIoAccountingInformation, JobObjectExtendedLimitInformation,
        QueryInformationJobObject, SetInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_SUSPENDED, CreateProcessW, GetCurrentProcess, GetExitCodeProcess,
        PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOW, TerminateProcess,
        WaitForSingleObject,
    };

    pub(super) fn measure() -> io::Result<u32> {
        let mut args = std::env::args_os().skip(1);
        let program = args.next().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected an absolute executable path",
            )
        })?;
        if !std::path::Path::new(&program).is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "executable path must be absolute",
            ));
        }
        let application: Vec<_> = program.encode_wide().chain([0]).collect();
        let mut command = Vec::new();
        quote(&mut command, &program);
        for arg in args {
            command.push(b' ' as u16);
            quote(&mut command, &arg);
        }
        command.push(0);

        // SAFETY: Null selects a new, private unnamed job with default security.
        let job = owned_handle(unsafe { CreateJobObjectW(null(), null()) })?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: The Job Object is live. The input structure matches the information class.
        os_result(unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        })?;

        use windows_sys::Win32::System::{
            IO::{CreateIoCompletionPort, GetQueuedCompletionStatus},
            JobObjects::{
                JOBOBJECT_ASSOCIATE_COMPLETION_PORT, JobObjectAssociateCompletionPortInformation,
            },
            SystemServices::JOB_OBJECT_MSG_NEW_PROCESS,
            Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        };
        // SAFETY: request a private, initially unassociated port. Only this job
        // posts packets. Its process IDs are values, never OVERLAPPED pointers.
        let port = owned_handle(unsafe {
            CreateIoCompletionPort(INVALID_HANDLE_VALUE, null_mut(), 0, 1)
        })?;
        let association = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
            CompletionKey: null_mut(),
            CompletionPort: port.as_raw_handle(),
        };
        // SAFETY: the association and both handles are valid for the call.
        os_result(unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectAssociateCompletionPortInformation,
                (&raw const association).cast(),
                size_of_val(&association) as u32,
            )
        })?;
        let stdin = duplicate_standard(STD_INPUT_HANDLE)?;
        let stdout = duplicate_standard(STD_OUTPUT_HANDLE)?;
        let stderr = duplicate_standard(STD_ERROR_HANDLE)?;
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            dwFlags: STARTF_USESTDHANDLES,
            hStdInput: stdin.as_raw_handle(),
            hStdOutput: stdout.as_raw_handle(),
            hStdError: stderr.as_raw_handle(),
            ..Default::default()
        };
        let mut child = PROCESS_INFORMATION::default();
        // SAFETY: The program and writable command buffers are NUL-terminated. The process
        // inherits valid standard handles, environment and working directory for the benchmark.
        os_result(unsafe {
            CreateProcessW(
                application.as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                1,
                CREATE_SUSPENDED | CREATE_NO_WINDOW,
                null(),
                null(),
                &startup,
                &mut child,
            )
        })?;
        let process = owned_handle(child.hProcess)?;
        let thread = owned_handle(child.hThread)?;
        drop((stdin, stdout, stderr));

        // SAFETY: The new process is suspended and both input handles remain live.
        if let Err(error) = os_result(unsafe {
            AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle())
        }) {
            // SAFETY: Terminate only the suspended child just created by this wrapper.
            unsafe { TerminateProcess(process.as_raw_handle(), 1) };
            return Err(error);
        }
        // SAFETY: The new main thread stays live until this call returns.
        if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
            return Err(io::Error::last_os_error());
        }
        drop(thread);
        let mut images = Vec::new();
        loop {
            let (mut event, mut key, mut pid) = (0, 0, null_mut());
            // SAFETY: output arguments are live and the port is private to this job.
            if unsafe {
                GetQueuedCompletionStatus(port.as_raw_handle(), &mut event, &mut key, &mut pid, 25)
            } == 0
            {
                // SAFETY: process is owned and has not been closed.
                if unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } == WAIT_OBJECT_0 {
                    break;
                }
                continue;
            }
            if event == JOB_OBJECT_MSG_NEW_PROCESS {
                let pid = pid as usize as u32;
                // A short-lived process can exit before the query. Keep it in
                // the evidence with a null image rather than dropping the PID.
                let image = (|| {
                    // SAFETY: query only the image name for this job notification.
                    let handle = owned_handle(unsafe {
                        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)
                    })
                    .ok()?;
                    let mut path = vec![0u16; 32768];
                    let mut len = path.len() as u32;
                    // SAFETY: len is the writable capacity in UTF-16 code units.
                    os_result(unsafe {
                        QueryFullProcessImageNameW(
                            handle.as_raw_handle(),
                            0,
                            path.as_mut_ptr(),
                            &mut len,
                        )
                    })
                    .ok()?;
                    let path = String::from_utf16_lossy(&path[..len as usize]);
                    Some(
                        std::path::Path::new(&path)
                            .file_name()?
                            .to_string_lossy()
                            .into_owned(),
                    )
                })();
                images.push(json!({"pid":pid,"image":image}));
            }
        }
        let mut code = 0;
        // SAFETY: The kernel writes one exit code to the supplied, live u32.
        os_result(unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) })?;
        drop(process);

        let start = Instant::now();
        let counters = loop {
            let mut accounting = JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION::default();
            // SAFETY: The output structure matches the job accounting information class.
            os_result(unsafe {
                QueryInformationJobObject(
                    job.as_raw_handle(),
                    JobObjectBasicAndIoAccountingInformation,
                    (&raw mut accounting).cast(),
                    size_of_val(&accounting) as u32,
                    null_mut(),
                )
            })?;
            if accounting.BasicInfo.ActiveProcesses == 0 {
                break accounting;
            }
            if start.elapsed() > Duration::from_secs(5) {
                return Err(io::Error::other(
                    "a benchmark child survived the root process",
                ));
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        // SAFETY: The output structure matches the job extended-limit information class.
        os_result(unsafe {
            QueryInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw mut limits).cast(),
                size_of_val(&limits) as u32,
                null_mut(),
            )
        })?;
        eprintln!(
            "DSHR_PROCESS_TREE {}",
            json!({
                "processes": counters.BasicInfo.TotalProcesses,
                "images": images,
                "userCpuMs": counters.BasicInfo.TotalUserTime as f64 / 10_000.0,
                "kernelCpuMs": counters.BasicInfo.TotalKernelTime as f64 / 10_000.0,
                "peakCommitBytes": limits.PeakJobMemoryUsed,
                "readBytes": counters.IoInfo.ReadTransferCount,
                "writeBytes": counters.IoInfo.WriteTransferCount,
                "otherBytes": counters.IoInfo.OtherTransferCount,
            })
        );
        Ok(code)
    }

    fn duplicate_standard(which: u32) -> io::Result<OwnedHandle> {
        let mut copy = null_mut();
        // SAFETY: Duplicate the caller's own standard handle into a new inheritable handle.
        os_result(unsafe {
            let this = GetCurrentProcess();
            DuplicateHandle(
                this,
                GetStdHandle(which),
                this,
                &mut copy,
                0,
                1,
                DUPLICATE_SAME_ACCESS,
            )
        })?;
        owned_handle(copy)
    }

    fn owned_handle(raw: HANDLE) -> io::Result<OwnedHandle> {
        if raw.is_null() || raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: The caller passes a live newly created or duplicated handle.
        Ok(unsafe { OwnedHandle::from_raw_handle(raw) })
    }

    fn os_result(value: i32) -> io::Result<()> {
        if value == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn quote(output: &mut Vec<u16>, argument: &OsStr) {
        const QUOTE: u16 = b'"' as u16;
        const BACKSLASH: u16 = b'\\' as u16;
        output.push(QUOTE);
        let mut slashes = 0;
        for unit in argument.encode_wide() {
            if unit == BACKSLASH {
                slashes += 1;
                continue;
            }
            let escaped = if unit == QUOTE {
                2 * slashes + 1
            } else {
                slashes
            };
            output.extend(std::iter::repeat_n(BACKSLASH, escaped));
            output.push(unit);
            slashes = 0;
        }
        output.extend(std::iter::repeat_n(BACKSLASH, 2 * slashes));
        output.push(QUOTE);
    }
}
