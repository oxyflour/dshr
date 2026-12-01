use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::io;
use std::ptr::{NonNull, null, null_mut};
use std::slice;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use serde_json::Value;
use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::Win32::System::Time::SystemTimeToFileTime;

use crate::model_retry::RequestFailure;
use crate::{Cancellation, invalid, now};

const BUFFER_SIZE: usize = 16 * 1024;
const FILES_BETA: &str = "files-api-2025-04-14";

pub(crate) struct Endpoint {
    host: Vec<u16>,
    path: Vec<u16>,
    files: String,
    port: u16,
    secure: bool,
    local: bool,
}

impl Endpoint {
    pub(crate) fn messages(base_url: &str) -> io::Result<Self> {
        if !matches!(base_url.split_once("://"), Some(("https" | "http", _)))
            || base_url.contains(['?', '#', '\\'])
            || base_url.chars().any(char::is_control)
        {
            return Err(invalid(
                "DeepSeek base URL must be an HTTP(S) root with no query or fragment",
            ));
        }
        let source = wide(base_url);
        let mut parts = URL_COMPONENTS {
            dwStructSize: size_of::<URL_COMPONENTS>() as u32,
            dwHostNameLength: 1,
            dwUrlPathLength: 1,
            dwUserNameLength: 1,
            dwPasswordLength: 1,
            ..Default::default()
        };
        // SAFETY: returned component pointers reference the live source buffer.
        if unsafe { WinHttpCrackUrl(source.as_ptr(), 0, 0, &mut parts) } == 0
            || parts.dwHostNameLength == 0
            || parts.dwUserNameLength != 0
            || parts.dwPasswordLength != 0
        {
            return Err(invalid("invalid DeepSeek base URL or embedded credentials"));
        }
        let host = read_part(parts.lpszHostName, parts.dwHostNameLength)?;
        let scheme_secure = base_url.starts_with("https://");
        let local = matches!(
            host.to_ascii_lowercase().as_str(),
            "localhost" | "127.0.0.1" | "[::1]" | "::1"
        );
        if !scheme_secure && !local {
            return Err(invalid(
                "the DeepSeek API key requires HTTPS outside loopback",
            ));
        }
        let path = read_part(parts.lpszUrlPath, parts.dwUrlPathLength)?;
        let root = path.trim_end_matches('/');
        let root = if root.ends_with("/v1") {
            root.to_owned()
        } else {
            format!("{root}/v1")
        };
        Ok(Self {
            host: wide(&host),
            path: wide(&format!("{root}/messages")),
            files: format!("{root}/files"),
            port: parts.nPort,
            secure: scheme_secure,
            local,
        })
    }
}

fn read_part(pointer: *const u16, length: u32) -> io::Result<String> {
    if length == 0 {
        return Ok(String::new());
    }
    // SAFETY: WinHttpCrackUrl returned this component within the still-live input.
    String::from_utf16(unsafe { slice::from_raw_parts(pointer, length as usize) })
        .map_err(|_| invalid("invalid DeepSeek URL component"))
}

struct Handle(NonNull<c_void>);

impl Handle {
    fn new(handle: *mut c_void) -> io::Result<Self> {
        NonNull::new(handle)
            .map(Self)
            .ok_or_else(io::Error::last_os_error)
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: this RAII object uniquely owns an asynchronous WinHTTP handle.
        unsafe { WinHttpCloseHandle(self.0.as_ptr()) };
    }
}

pub(crate) struct Client {
    connection: Handle,
    _session: Handle,
    path: Vec<u16>,
    files: String,
    secure: bool,
}

impl Client {
    pub(crate) fn open(endpoint: Endpoint) -> io::Result<Self> {
        let user_agent = wide(concat!("dshr/", env!("CARGO_PKG_VERSION")));
        let proxy = if endpoint.local {
            WINHTTP_ACCESS_TYPE_NO_PROXY
        } else {
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
        };
        // SAFETY: all strings are NUL-terminated and the OS manages returned handles.
        let flags = if endpoint.secure {
            WINHTTP_FLAG_SECURE_DEFAULTS
        } else {
            WINHTTP_FLAG_ASYNC
        };
        let session =
            Handle::new(unsafe { WinHttpOpen(user_agent.as_ptr(), proxy, null(), null(), flags) })
                .map_err(|error| operation("open session", error))?;
        let raw = session.0.as_ptr();
        // SAFETY: raw is the owned session, and timeouts are valid positive milliseconds.
        checked(unsafe { WinHttpSetTimeouts(raw, 10_000, 10_000, 10_000, 60_000) })
            .map_err(|error| operation("configure timeouts", error))?;
        // SAFETY: endpoint's host buffer is live and NUL-terminated.
        let connection =
            Handle::new(unsafe { WinHttpConnect(raw, endpoint.host.as_ptr(), endpoint.port, 0) })
                .map_err(|error| operation("open connection", error))?;
        Ok(Self {
            connection,
            _session: session,
            path: endpoint.path,
            files: endpoint.files,
            secure: endpoint.secure,
        })
    }

    pub(crate) fn post<'a>(
        &'a self,
        key: &str,
        body: Vec<u8>,
        file_ids: &[&str],
        tool_changes: bool,
        signal: &'a Cancellation,
    ) -> io::Result<Body<'a>> {
        let beta = match (file_ids.is_empty(), tool_changes) {
            (true, false) => "",
            (false, false) => "anthropic-beta: files-api-2025-04-14\r\n",
            (true, true) => "anthropic-beta: mid-conversation-tool-changes-2026-07-01\r\n",
            (false, true) => {
                "anthropic-beta: files-api-2025-04-14,mid-conversation-tool-changes-2026-07-01\r\n"
            }
        };
        let headers = format!(
            "Content-Type: application/json\r\nAccept: text/event-stream\r\n{beta}anthropic-version: 2023-06-01\r\nx-api-key: {key}\r\n"
        );
        let (packet, status) = self.send(&self.path, "POST", &headers, body, signal)?;
        if (200..300).contains(&status) {
            Ok(packet)
        } else {
            Err(packet.failure(status, file_ids)?)
        }
    }

    pub(crate) fn upload_file<'a>(
        &'a self,
        key: &str,
        boundary: &str,
        body: Vec<u8>,
        signal: &'a Cancellation,
    ) -> io::Result<Body<'a>> {
        let headers = format!(
            "Content-Type: multipart/form-data; boundary={boundary}\r\nAccept: application/json\r\nanthropic-version: 2023-06-01\r\nanthropic-beta: {FILES_BETA}\r\nx-api-key: {key}\r\n"
        );
        let (packet, status) = self.send(&wide(&self.files), "POST", &headers, body, signal)?;
        if (200..300).contains(&status) {
            Ok(packet)
        } else {
            Err(packet.failure(status, &[])?)
        }
    }

    pub(crate) fn delete_file(&self, key: &str, id: &str, signal: &Cancellation) -> io::Result<()> {
        let path = wide(&format!("{}/{id}", self.files));
        let headers = format!(
            "Accept: application/json\r\nanthropic-version: 2023-06-01\r\nanthropic-beta: {FILES_BETA}\r\nx-api-key: {key}\r\n"
        );
        let (packet, status) = self.send(&path, "DELETE", &headers, Vec::new(), signal)?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(packet.failure(status, &[])?)
        }
    }

    fn send<'a>(
        &'a self,
        path: &[u16],
        method: &str,
        headers: &str,
        body: Vec<u8>,
        signal: &'a Cancellation,
    ) -> io::Result<(Body<'a>, u32)> {
        signal.check()?;
        let method = wide(method);
        let flags = if self.secure { WINHTTP_FLAG_SECURE } else { 0 };
        // SAFETY: the connection and NUL-terminated method/path buffers are live.
        let handle = Handle::new(unsafe {
            WinHttpOpenRequest(
                self.connection.0.as_ptr(),
                method.as_ptr(),
                path.as_ptr(),
                null(),
                null(),
                null(),
                flags,
            )
        })
        .map_err(|error| operation("open request", error))?;
        let raw = handle.0.as_ptr();
        let disabled =
            WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
        // SAFETY: the option consumes the initialized DWORD before returning.
        checked(unsafe {
            WinHttpSetOption(
                raw,
                WINHTTP_OPTION_DISABLE_FEATURE,
                (&raw const disabled).cast(),
                size_of_val(&disabled) as u32,
            )
        })
        .map_err(|error| operation("configure redirect and authentication policy", error))?;
        let length =
            u32::try_from(body.len()).map_err(|_| invalid("DeepSeek request is too large"))?;
        let packet = Body::attach(handle, signal, body, wide(headers))
            .map_err(|error| operation("attach request callback", error))?;
        // SAFETY: the callback context owns headers and body through HANDLE_CLOSING.
        let buffers = unsafe { packet.context.as_ref() };
        crate::measure_phase!(http_send, {
            // SAFETY: buffers are immutable, alive and sized through the asynchronous send.
            crate::measure_phase!(
                http_send_api,
                checked(unsafe {
                    WinHttpSendRequest(
                        raw,
                        buffers.headers.as_ptr(),
                        u32::MAX,
                        buffers.body.as_ptr().cast(),
                        length,
                        length,
                        packet.context.as_ptr() as usize,
                    )
                })
            )
            .map_err(|error| operation("send request", error))?;
            if !matches!(packet.wait("send request")?, Event::Sent) {
                return Err(invalid("unexpected WinHTTP send notification"));
            }
        });
        crate::measure_phase!(http_headers, {
            // SAFETY: send completed; WinHTTP now owns the in-progress response operation.
            checked(unsafe { WinHttpReceiveResponse(raw, null_mut()) })
                .map_err(|error| operation("receive response", error))?;
            if !matches!(packet.wait("receive response")?, Event::Headers) {
                return Err(invalid("unexpected WinHTTP headers notification"));
            }
        });
        #[cfg(feature = "agent-phase-timings")]
        record_request_times(raw);
        let mut status: u32 = 0;
        let mut status_size = size_of_val(&status) as u32;
        // SAFETY: status is a writable DWORD and the headers notification already arrived.
        checked(unsafe {
            WinHttpQueryHeaders(
                raw,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                (&raw mut status).cast(),
                &mut status_size,
                null_mut(),
            )
        })
        .map_err(|error| operation("read HTTP status", error))?;
        Ok((packet, status))
    }
}

#[cfg(feature = "agent-phase-timings")]
fn record_request_times(request: *mut c_void) {
    use windows_sys::Win32::System::Performance::QueryPerformanceFrequency;

    let mut frequency = 0;
    // SAFETY: frequency is a writable performance-counter frequency.
    if unsafe { QueryPerformanceFrequency(&mut frequency) } == 0 || frequency <= 0 {
        return;
    }
    let mut times = WINHTTP_REQUEST_TIMES {
        cTimes: WinHttpRequestTimeLast as u32,
        rgullTimes: [0; WinHttpRequestTimeMax as usize],
    };
    let mut size = size_of_val(&times) as u32;
    // SAFETY: the live request has received headers and times is a writable WinHTTP timing buffer.
    if unsafe {
        WinHttpQueryOption(
            request,
            WINHTTP_OPTION_REQUEST_TIMES,
            (&raw mut times).cast(),
            &mut size,
        )
    } == 0
    {
        return;
    }
    let stamps = times.rgullTimes;
    let record = |first: WINHTTP_REQUEST_TIME_ENTRY, last: WINHTTP_REQUEST_TIME_ENTRY, select| {
        if last as u32 >= times.cTimes {
            return;
        }
        let start = stamps[first as usize];
        let end = stamps[last as usize];
        if start != 0
            && let Some(ticks) = end.checked_sub(start)
        {
            crate::diagnostics::record(select, ticks as f64 * 1000.0 / frequency as f64);
        }
    };
    record(
        WinHttpConnectionAcquireStart,
        WinHttpConnectionAcquireEnd,
        |t| &mut t.winhttp_connection_acquire,
    );
    record(WinHttpSendRequestStart, WinHttpSendRequestHeadersEnd, |t| {
        &mut t.winhttp_send_headers
    });
    record(WinHttpSendRequestHeadersEnd, WinHttpSendRequestEnd, |t| {
        &mut t.winhttp_send_body
    });
    record(
        WinHttpReceiveResponseStart,
        WinHttpReceiveResponseHeadersEnd,
        |t| &mut t.winhttp_receive_headers,
    );
}

pub(crate) struct Body<'a> {
    handle: Handle,
    context: NonNull<Context>,
    events: Receiver<Event>,
    signal: &'a Cancellation,
}

struct Context {
    events: Sender<Event>,
    body: Vec<u8>,
    headers: Vec<u16>,
    receive: UnsafeCell<[u8; BUFFER_SIZE]>,
}

enum Event {
    Sent,
    Headers,
    Available(u32),
    Bytes(Vec<u8>),
    Error(u32),
}

impl<'a> Body<'a> {
    fn attach(
        handle: Handle,
        signal: &'a Cancellation,
        body: Vec<u8>,
        headers: Vec<u16>,
    ) -> io::Result<Self> {
        let raw = handle.0.as_ptr();
        let notifications = WINHTTP_CALLBACK_FLAG_SENDREQUEST_COMPLETE
            | WINHTTP_CALLBACK_FLAG_HEADERS_AVAILABLE
            | WINHTTP_CALLBACK_FLAG_READ_COMPLETE
            | WINHTTP_CALLBACK_FLAG_DATA_AVAILABLE
            | WINHTTP_CALLBACK_FLAG_REQUEST_ERROR
            | WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING;
        // SAFETY: this function pointer has WinHTTP's ABI and static lifetime.
        let previous = unsafe { WinHttpSetStatusCallback(raw, Some(callback), notifications, 0) };
        if previous.is_some_and(|callback| callback as usize == usize::MAX) {
            return Err(io::Error::last_os_error());
        }
        let (tx, events) = mpsc::channel();
        let context = Box::new(Context {
            events: tx,
            body,
            headers,
            receive: UnsafeCell::new([0; BUFFER_SIZE]),
        });
        let context = NonNull::new(Box::into_raw(context)).expect("Box is nonnull");
        let value = context.as_ptr() as usize;
        // SAFETY: the option copies the context value. The box then lives through HANDLE_CLOSING.
        let assigned = unsafe {
            WinHttpSetOption(
                raw,
                WINHTTP_OPTION_CONTEXT_VALUE,
                (&raw const value).cast(),
                size_of_val(&value) as u32,
            )
        };
        if let Err(error) = checked(assigned) {
            // SAFETY: option failed so the handle never owned this context value.
            drop(unsafe { Box::from_raw(context.as_ptr()) });
            return Err(error);
        }
        Ok(Self {
            handle,
            context,
            events,
            signal,
        })
    }

    pub(crate) fn chunk(&self) -> io::Result<Vec<u8>> {
        self.read_chunk(None)
    }

    fn read_chunk(&self, deadline: Option<Instant>) -> io::Result<Vec<u8>> {
        self.signal.check()?;
        let raw = self.handle.0.as_ptr();
        // SAFETY: headers have arrived, and async byte counts go through the callback.
        checked(unsafe { WinHttpQueryDataAvailable(raw, null_mut()) })
            .map_err(|error| operation("wait for SSE bytes", error))?;
        let Event::Available(ready) = self.wait_until("wait for response bytes", deadline)? else {
            return Err(invalid("unexpected WinHTTP availability notification"));
        };
        // Read only what is immediately available so a short SSE chunk reaches the UI.
        // At zero, a one-byte read confirms EOF through READ_COMPLETE.
        let length = ready.clamp(1, BUFFER_SIZE as u32);
        // SAFETY: only WinHTTP accesses the buffer during one outstanding read. The callback
        // copies it before publishing READ_COMPLETE, and the box lives through HANDLE_CLOSING.
        let buffer = unsafe { self.context.as_ref() }.receive.get();
        checked(unsafe { WinHttpReadData(raw, buffer.cast(), length, null_mut()) })
            .map_err(|error| operation("read response body", error))?;
        match self.wait_until("read response body", deadline)? {
            Event::Bytes(bytes) => Ok(bytes),
            _ => Err(invalid("unexpected WinHTTP read notification")),
        }
    }

    fn wait(&self, phase: &str) -> io::Result<Event> {
        self.wait_until(phase, None)
    }

    fn wait_until(&self, phase: &str, deadline: Option<Instant>) -> io::Result<Event> {
        loop {
            self.signal.check()?;
            let mut interval = Duration::from_millis(20);
            if let Some(deadline) = deadline {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                interval = interval.min(remaining);
            }
            match self.events.recv_timeout(interval) {
                Ok(Event::Error(code)) => {
                    return Err(operation(phase, io::Error::from_raw_os_error(code as i32)));
                }
                Ok(event) => return Ok(event),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(RequestFailure::local(
                        "TRANSPORT",
                        io::ErrorKind::BrokenPipe,
                        "WinHTTP request closed",
                    ));
                }
                Err(RecvTimeoutError::Timeout) => (),
            }
        }
    }

    fn failure(&self, status: u32, file_ids: &[&str]) -> io::Result<io::Error> {
        let retry_after = retry_after(self.handle.0.as_ptr());
        // Status is available immediately. Classify a short error body when supplied,
        // without allowing an error response to keep the request open indefinitely.
        let mut body = Vec::new();
        let mut payload = Value::Null;
        if !matches!(status, 401 | 403) {
            let deadline = Instant::now() + Duration::from_millis(250);
            while let Ok(bytes) = self.read_chunk(Some(deadline)) {
                if bytes.is_empty() {
                    payload = serde_json::from_slice(&body).unwrap_or_default();
                    break;
                }
                if body.len() + bytes.len() > 64 * 1024 {
                    break;
                }
                body.extend(bytes);
            }
        }
        self.signal.check()?;
        Ok(RequestFailure::provider_with_files(
            Some(status),
            &payload,
            retry_after,
            file_ids,
        ))
    }
}

fn retry_after(handle: *mut c_void) -> Option<f64> {
    let mut value = [0_u16; 128];
    let mut bytes = size_of_val(&value) as u32;
    // SAFETY: the handle has response headers and the output buffer is writable.
    if unsafe {
        WinHttpQueryHeaders(
            handle,
            WINHTTP_QUERY_RETRY_AFTER,
            null(),
            value.as_mut_ptr().cast(),
            &mut bytes,
            null_mut(),
        )
    } == 0
    {
        return None;
    }
    let header = String::from_utf16(&value[..bytes as usize / size_of::<u16>()]).ok()?;
    let header = header.trim();
    let digits = |value: &str| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit());
    let decimal = header.split_once('.').map_or_else(
        || digits(header),
        |(whole, fraction)| digits(whole) && digits(fraction),
    );
    if decimal && let Ok(seconds) = header.parse::<f64>() {
        let milliseconds = seconds * 1000.0;
        return (milliseconds.is_finite() && milliseconds > 0.0).then_some(milliseconds);
    }
    let source = wide(header);
    let mut date = SYSTEMTIME::default();
    let mut ticks = FILETIME::default();
    // SAFETY: the input is NUL-terminated and both conversion outputs are writable.
    if unsafe { WinHttpTimeToSystemTime(source.as_ptr(), &mut date) } == 0
        || unsafe { SystemTimeToFileTime(&date, &mut ticks) } == 0
    {
        return None;
    }
    let windows_ms =
        (u64::from(ticks.dwHighDateTime) << 32 | u64::from(ticks.dwLowDateTime)) / 10_000;
    let remaining = windows_ms
        .checked_sub(11_644_473_600_000)?
        .checked_sub(now())?;
    (remaining > 0).then_some(remaining as f64)
}

unsafe extern "system" fn callback(
    _: *mut c_void,
    context: usize,
    status: u32,
    information: *mut c_void,
    length: u32,
) {
    if context == 0 {
        return;
    }
    let context = context as *mut Context;
    if status == WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING {
        // SAFETY: HANDLE_CLOSING is the final notification; it owns disposal of the box.
        drop(unsafe { Box::from_raw(context) });
        return;
    }
    let event = match status {
        WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE => Event::Sent,
        WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE => Event::Headers,
        WINHTTP_CALLBACK_STATUS_DATA_AVAILABLE => {
            // SAFETY: the DATA_AVAILABLE notification supplies one DWORD.
            Event::Available(unsafe { *information.cast::<u32>() })
        }
        WINHTTP_CALLBACK_STATUS_READ_COMPLETE if length == 0 => Event::Bytes(Vec::new()),
        WINHTTP_CALLBACK_STATUS_READ_COMPLETE => {
            // SAFETY: WinHTTP has completed the read and supplies exactly length bytes.
            let bytes = unsafe { slice::from_raw_parts(information.cast::<u8>(), length as usize) };
            Event::Bytes(bytes.to_vec())
        }
        WINHTTP_CALLBACK_STATUS_REQUEST_ERROR => {
            // SAFETY: the REQUEST_ERROR notification supplies a WINHTTP_ASYNC_RESULT.
            Event::Error(unsafe { (*information.cast::<WINHTTP_ASYNC_RESULT>()).dwError })
        }
        _ => return,
    };
    // SAFETY: WinHTTP has not yet delivered HANDLE_CLOSING. Sender is thread-safe.
    let _ = unsafe { &(*context).events }.send(event);
}

fn checked(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn operation(phase: &str, error: io::Error) -> io::Error {
    let raw = error.raw_os_error().map(|code| code as u32);
    let kind = error.kind();
    let code = match raw {
        Some(ERROR_WINHTTP_TIMEOUT) => Some("TIMEOUT"),
        Some(
            ERROR_WINHTTP_NAME_NOT_RESOLVED
            | ERROR_WINHTTP_CANNOT_CONNECT
            | ERROR_WINHTTP_CONNECTION_ERROR,
        ) => Some("TRANSPORT"),
        _ => match kind {
            io::ErrorKind::TimedOut => Some("TIMEOUT"),
            io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe => Some("TRANSPORT"),
            _ => None,
        },
    };
    let message = format!("WinHTTP {phase}: {error}");
    match code {
        Some(code) => RequestFailure::local(code, kind, message),
        None => io::Error::new(kind, message),
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}
