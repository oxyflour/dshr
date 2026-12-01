use std::io::{self, Write};
use std::ptr::null_mut;
use std::thread;
use std::time::Duration;

use dshr_agent_core::{ApprovalDecision, ApprovalRequest, Cancellation};
use serde::Deserialize;
use serde_json::json;
use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType, ReadFile};
use windows_sys::Win32::System::Console::{
    FlushConsoleInputBuffer, GetConsoleMode, GetStdHandle, INPUT_RECORD, KEY_EVENT,
    ReadConsoleInputW, STD_INPUT_HANDLE,
};
use windows_sys::Win32::System::Pipes::PeekNamedPipe;
use windows_sys::Win32::System::Threading::WaitForSingleObject;

const MAX_REPLY_BYTES: usize = 4096;
const POLL_MS: u32 = 10;

pub(crate) struct ApprovalInput {
    input: HANDLE,
    json: bool,
    buffered: Vec<u8>,
    available: bool,
}

impl ApprovalInput {
    pub(crate) fn open(json: bool) -> io::Result<Self> {
        // SAFETY: This borrows the process standard handle for the lifetime of the CLI.
        let input = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        if input.is_null() || input == INVALID_HANDLE_VALUE {
            return Err(invalid("approval requires an open standard input"));
        }
        let mut mode = 0;
        // SAFETY: Win32 writes one mode DWORD if this is a console input handle.
        let console = unsafe { GetConsoleMode(input, &mut mode) } != 0;
        // SAFETY: GetFileType only queries the borrowed handle.
        let pipe = unsafe { GetFileType(input) } == FILE_TYPE_PIPE;
        if !(if json { pipe } else { console }) {
            return Err(invalid(if json {
                "JSON approval requires a standard-input pipe with --json"
            } else {
                "interactive approval requires console input, or --json with a standard-input pipe"
            }));
        }
        Ok(Self {
            input,
            json,
            buffered: Vec::new(),
            available: true,
        })
    }

    pub(crate) fn respond(
        &mut self,
        request: ApprovalRequest<'_>,
        cancellation: &Cancellation,
    ) -> ApprovalDecision {
        if !self.available {
            return ApprovalDecision::Unavailable;
        }
        let decision = if self.json {
            self.json_request(request, cancellation)
        } else {
            self.console_request(request, cancellation)
        };
        decision.unwrap_or_else(|_| {
            self.available = false;
            ApprovalDecision::Unavailable
        })
    }

    fn json_request(
        &mut self,
        request: ApprovalRequest<'_>,
        cancellation: &Cancellation,
    ) -> io::Result<ApprovalDecision> {
        let mut event = json!({
            "type": "approval_request", "id": request.id, "sessionId": request.session,
            "callId": request.call.id, "tool": request.call.name, "path": request.path,
            "workspace": request.workspace, "mode": request.mode.name(),
            "justification": request.justification,
        });
        if let Some(command) = request.command {
            event["command"] = json!(command);
        }
        let mut line = serde_json::to_vec(&event)?;
        if line.len() >= 32 * 1024 {
            return Err(invalid("approval request is too large"));
        }
        line.push(b'\n');
        {
            let mut out = io::stdout().lock();
            out.write_all(&line)?;
            out.flush()?;
        }
        while !cancellation.is_cancelled() {
            if let Some(newline) = memchr::memchr(b'\n', &self.buffered) {
                let line: Vec<_> = self.buffered.drain(..=newline).collect();
                let reply: Reply = serde_json::from_slice(&line)?;
                if reply.id == request.id {
                    return Ok(reply.decision.into());
                }
                continue;
            }
            self.read_pipe()?;
        }
        Ok(ApprovalDecision::Cancel)
    }

    fn read_pipe(&mut self) -> io::Result<()> {
        let mut available = 0;
        // SAFETY: STDIN belongs exclusively to this protocol and no other thread
        // reads it. Ask only for the byte count; all other outputs are optional.
        if unsafe {
            PeekNamedPipe(
                self.input,
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if available == 0 {
            thread::sleep(Duration::from_millis(u64::from(POLL_MS)));
            return Ok(());
        }
        let mut chunk = [0_u8; 512];
        let capacity = (MAX_REPLY_BYTES - self.buffered.len()).min(chunk.len());
        if capacity == 0 {
            return Err(invalid("approval reply is too large"));
        }
        let mut read = 0;
        // SAFETY: Only request bytes already available to this sole reader.
        // The stack buffer is writable for that count and the read is synchronous.
        if unsafe {
            ReadFile(
                self.input,
                chunk.as_mut_ptr(),
                available.min(capacity as u32),
                &mut read,
                null_mut(),
            )
        } == 0
            || read == 0
        {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "approval input closed",
            ));
        }
        self.buffered.extend_from_slice(&chunk[..read as usize]);
        Ok(())
    }

    fn console_request(
        &mut self,
        request: ApprovalRequest<'_>,
        cancellation: &Cancellation,
    ) -> io::Result<ApprovalDecision> {
        // SAFETY: This CLI owns reads from the console input buffer until it
        // returns. Discard key presses queued before the prompt appeared.
        if unsafe { FlushConsoleInputBuffer(self.input) } == 0 {
            return Err(io::Error::last_os_error());
        }
        {
            let mut out = io::stderr().lock();
            writeln!(
                out,
                "Approve {} once for {:?}?",
                request.call.name, request.path
            )?;
            if let Some(command) = request.command {
                writeln!(out, "Sandbox mode {}", request.mode.name())?;
                writeln!(out, "Command {command:?}")?;
            }
            writeln!(out, "Reason {:?}", request.justification)?;
            writeln!(out, "Press A to approve, D to decline, or Esc to cancel.")?;
            out.flush()?;
        }
        while !cancellation.is_cancelled() {
            // SAFETY: The handle refers to console input and the wait is bounded.
            match unsafe { WaitForSingleObject(self.input, POLL_MS) } {
                WAIT_TIMEOUT => continue,
                WAIT_OBJECT_0 => (),
                _ => return Err(io::Error::last_os_error()),
            }
            let mut record = INPUT_RECORD::default();
            let mut read = 0;
            // SAFETY: The console was signalled and this is its sole reader.
            // The pointers describe one writable input record and its count.
            if unsafe { ReadConsoleInputW(self.input, &mut record, 1, &mut read) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if read == 0 || u32::from(record.EventType) != KEY_EVENT {
                continue;
            }
            // SAFETY: EventType identifies this union field as a key event.
            let key = unsafe { record.Event.KeyEvent };
            if key.bKeyDown == 0 {
                continue;
            }
            // SAFETY: ReadConsoleInputW fills the Unicode field.
            match char::from_u32(u32::from(unsafe { key.uChar.UnicodeChar })) {
                Some('a' | 'A') => return Ok(ApprovalDecision::AllowOnce),
                Some('d' | 'D') => return Ok(ApprovalDecision::Reject),
                Some('\u{1b}') => return Ok(ApprovalDecision::Cancel),
                _ => (),
            }
        }
        Ok(ApprovalDecision::Cancel)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    id: String,
    decision: Decision,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Decision {
    AllowOnce,
    Rejected,
    Cancelled,
}

impl From<Decision> for ApprovalDecision {
    fn from(decision: Decision) -> Self {
        match decision {
            Decision::AllowOnce => Self::AllowOnce,
            Decision::Rejected => Self::Reject,
            Decision::Cancelled => Self::Cancel,
        }
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
