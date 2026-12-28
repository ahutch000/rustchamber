//! Local single-instance bridge.
//!
//! The first GUI process listens on a loopback ephemeral port and writes
//! `instance.json` (`{pid, port, token}`, private to the user) into the
//! config directory. Later invocations read that file, send newline-delimited
//! JSON requests authenticated with the shared token, and exit. Stale or
//! unreachable files are replaced by a fresh listener.

use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::args::LaunchArgs;

pub const INSTANCE_FILE: &str = "instance.json";
pub const MAX_FRAME_BYTES: usize = 8 * 1024;
pub const MAX_RESPONSE_BYTES: usize = 1024;
pub const MAX_LINK_BYTES: usize = 2048;
pub const MAX_TOKEN_LEN: usize = 128;
/// Upper bound on connection handlers that may run at once. Extra connections
/// are answered with a `busy` error instead of queueing behind slow clients.
pub const MAX_CONCURRENT_CONNECTIONS: usize = 8;

const CONNECT_TIMEOUT: Duration = Duration::from_millis(400);
const IO_TIMEOUT: Duration = Duration::from_millis(800);
const CLIENT_READ_DEADLINE: Duration = Duration::from_millis(1_000);
/// Idle wait for the first byte of an unauthenticated request frame.
const PRE_AUTH_READ_TIMEOUT: Duration = Duration::from_millis(150);
/// Total time an unauthenticated client may take to deliver its request frame.
const PRE_AUTH_DEADLINE: Duration = Duration::from_millis(400);
/// Handoff attempts before binding a candidate listener.
const HANDOFF_ATTEMPTS: u32 = 5;
/// Handoff attempts after binding a candidate listener, before publishing it.
const RECHECK_ATTEMPTS: u32 = 2;
const HANDOFF_RETRY_DELAY: Duration = Duration::from_millis(150);
const BUSY_WRITE_TIMEOUT: Duration = Duration::from_millis(100);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstanceRecord {
    pub pid: u32,
    pub port: u16,
    pub token: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RequestKind {
    Link,
    Summon,
    Focus,
    QuickChat,
    Quake,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub token: String,
    pub kind: RequestKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

impl Response {
    fn ok() -> Self {
        Self {
            ok: true,
            error: None,
        }
    }

    fn error(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            error: Some(message.into()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameError {
    Empty,
    TooLarge,
    Unterminated,
    Timeout,
    InvalidUtf8,
    InvalidJson(String),
    InvalidToken,
    InvalidValue,
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(formatter, "empty frame"),
            Self::TooLarge => write!(formatter, "frame too large"),
            Self::Unterminated => write!(formatter, "frame is not newline terminated"),
            Self::Timeout => write!(formatter, "timed out waiting for frame"),
            Self::InvalidUtf8 => write!(formatter, "frame is not valid UTF-8"),
            Self::InvalidJson(error) => write!(formatter, "invalid JSON frame: {error}"),
            Self::InvalidToken => write!(formatter, "invalid token"),
            Self::InvalidValue => write!(formatter, "invalid request value"),
        }
    }
}

/// Config directory for `instance.json`. `RCHAMBER_CONFIG_DIR` wins so tests
/// and portable runs can relocate the file.
pub fn config_dir() -> Option<PathBuf> {
    rchamber_ui::os_integration::config_dir()
}

// ---------------------------------------------------------------------------
// Framing
// ---------------------------------------------------------------------------

/// Encode one newline-terminated JSON frame. Requests and responses are capped
/// before they reach a socket.
pub fn encode_frame<T: Serialize>(value: &T) -> Result<Vec<u8>, String> {
    let mut bytes = serde_json::to_vec(value)
        .map_err(|error| format!("Could not encode the instance frame: {error}"))?;
    bytes.push(b'\n');
    if bytes.len() > MAX_FRAME_BYTES {
        return Err("Instance frame is too large.".to_string());
    }
    Ok(bytes)
}

/// Decode and validate one request frame, including its terminating newline.
pub fn decode_request(bytes: &[u8]) -> Result<Request, FrameError> {
    if bytes.is_empty() {
        return Err(FrameError::Empty);
    }
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge);
    }
    let Some(stripped) = bytes.strip_suffix(b"\n") else {
        return Err(FrameError::Unterminated);
    };
    let stripped = stripped.strip_suffix(b"\r").unwrap_or(stripped);
    if stripped.is_empty() {
        return Err(FrameError::Empty);
    }
    let text = std::str::from_utf8(stripped).map_err(|_| FrameError::InvalidUtf8)?;
    let request: Request =
        serde_json::from_str(text).map_err(|error| FrameError::InvalidJson(error.to_string()))?;
    validate_request(&request)?;
    Ok(request)
}

fn valid_token(token: &str) -> bool {
    (16..=MAX_TOKEN_LEN).contains(&token.len())
        && token.chars().all(|value| value.is_ascii_hexdigit())
}

fn validate_request(request: &Request) -> Result<(), FrameError> {
    if !valid_token(&request.token) {
        return Err(FrameError::InvalidToken);
    }
    match request.kind {
        RequestKind::Link => {
            let Some(value) = request.value.as_deref() else {
                return Err(FrameError::InvalidValue);
            };
            if value.is_empty() || value.len() > MAX_LINK_BYTES {
                return Err(FrameError::InvalidValue);
            }
            if rchamber_ext::parse_install_link(value).is_none()
                && rchamber_ext::parse_session_link(value).is_none()
                && rchamber_ext::parse_connect_link(value).is_err()
            {
                return Err(FrameError::InvalidValue);
            }
        }
        RequestKind::Summon | RequestKind::Focus | RequestKind::QuickChat | RequestKind::Quake => {
            if request.value.is_some() {
                return Err(FrameError::InvalidValue);
            }
        }
    }
    Ok(())
}

/// Constant-time token comparison so local probes cannot learn the token one
/// byte at a time.
pub fn verify_token(expected: &str, actual: &str) -> bool {
    let expected = expected.as_bytes();
    let actual = actual.as_bytes();
    if expected.len() != actual.len() || expected.is_empty() {
        return false;
    }
    let mut difference = 0u8;
    for (left, right) in expected.iter().zip(actual) {
        difference |= left ^ right;
    }
    difference == 0
}

fn read_limited_line(
    stream: &mut TcpStream,
    limit: usize,
    deadline: Duration,
) -> Result<Vec<u8>, FrameError> {
    let started = Instant::now();
    let mut buffer = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        if started.elapsed() > deadline {
            return Err(FrameError::Timeout);
        }
        match stream.read(&mut byte) {
            Ok(0) => {
                return Err(if buffer.is_empty() {
                    FrameError::Empty
                } else {
                    FrameError::Unterminated
                });
            }
            Ok(_) => {
                buffer.push(byte[0]);
                if byte[0] == b'\n' {
                    if buffer.len() > limit {
                        return Err(FrameError::TooLarge);
                    }
                    return Ok(buffer);
                }
                if buffer.len() >= limit {
                    return Err(FrameError::TooLarge);
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return Err(FrameError::Timeout),
        }
    }
}

// ---------------------------------------------------------------------------
// Instance file
// ---------------------------------------------------------------------------

fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// Atomically write `instance.json` with private permissions on Unix.
pub fn write_record(path: &Path, record: &InstanceRecord) -> std::io::Result<()> {
    let Some(parent) = path.parent() else {
        return Err(std::io::Error::other(
            "instance file has no parent directory",
        ));
    };
    ensure_private_dir(parent)?;
    let text = serde_json::to_string(record).map_err(std::io::Error::other)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let tmp = path.with_extension(format!("tmp-{}-{stamp}", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let write = (|| -> std::io::Result<()> {
        let mut file = options.open(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if write.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    write
}

/// Read the instance record if it exists and looks structurally valid.
pub fn read_record(dir: &Path) -> Option<InstanceRecord> {
    let text = std::fs::read_to_string(dir.join(INSTANCE_FILE)).ok()?;
    let record: InstanceRecord = serde_json::from_str(&text).ok()?;
    if record.pid == 0 || record.port == 0 || !valid_token(&record.token) {
        return None;
    }
    Some(record)
}

fn remove_if_matches(path: &Path, record: &InstanceRecord) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let Ok(existing) = serde_json::from_str::<InstanceRecord>(&text) else {
        return;
    };
    if existing.pid == record.pid && verify_token(&existing.token, &record.token) {
        let _ = std::fs::remove_file(path);
    }
}

fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    if fill_random(&mut bytes).is_err() {
        tracing::warn!("OS random source failed; deriving the instance token from process entropy");
        fill_fallback(&mut bytes);
    }
    let mut token = String::with_capacity(bytes.len() * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in bytes {
        token.push(HEX[(byte >> 4) as usize] as char);
        token.push(HEX[(byte & 0x0f) as usize] as char);
    }
    token
}

fn fill_fallback(bytes: &mut [u8]) {
    use std::hash::{BuildHasher, Hasher};
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let base = bytes.as_ptr() as usize;
    for (index, chunk) in bytes.chunks_mut(8).enumerate() {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u128(now);
        hasher.write_u32(std::process::id());
        hasher.write_usize(index);
        hasher.write_usize(base);
        let value = hasher.finish().to_le_bytes();
        chunk.copy_from_slice(&value[..chunk.len()]);
    }
}

#[cfg(unix)]
fn fill_random(buffer: &mut [u8]) -> std::io::Result<()> {
    let mut file = std::fs::File::open("/dev/urandom")?;
    file.read_exact(buffer)
}

#[cfg(windows)]
fn fill_random(buffer: &mut [u8]) -> std::io::Result<()> {
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;

    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(
            algorithm: *mut core::ffi::c_void,
            buffer: *mut u8,
            length: u32,
            flags: u32,
        ) -> i32;
    }

    // SAFETY: `buffer` is a valid mutable slice for `buffer.len()` bytes and a
    // null algorithm handle is required with BCRYPT_USE_SYSTEM_PREFERRED_RNG.
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "BCryptGenRandom failed with status {status}"
        )))
    }
}

#[cfg(not(any(unix, windows)))]
fn fill_random(_buffer: &mut [u8]) -> std::io::Result<()> {
    Err(std::io::Error::other("no OS random source"))
}

// ---------------------------------------------------------------------------
// Listener
// ---------------------------------------------------------------------------

pub struct InstanceServer {
    record: InstanceRecord,
    path: PathBuf,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    #[cfg(test)]
    active: Arc<AtomicUsize>,
}

impl InstanceServer {
    pub fn port(&self) -> u16 {
        self.record.port
    }

    #[cfg(test)]
    fn active_connections(&self) -> usize {
        self.active.load(Ordering::Acquire)
    }
}

impl Drop for InstanceServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, self.record.port));
        let _ = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        remove_if_matches(&self.path, &self.record);
    }
}

/// A bound listener that has not published `instance.json` yet, so the owner
/// path can re-check for a live primary before replacing its record.
struct CandidateListener {
    listener: TcpListener,
    record: InstanceRecord,
    path: PathBuf,
}

impl CandidateListener {
    fn bind(dir: &Path) -> std::io::Result<Self> {
        ensure_private_dir(dir)?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let record = InstanceRecord {
            pid: std::process::id(),
            port,
            token: generate_token(),
        };
        Ok(Self {
            listener,
            record,
            path: dir.join(INSTANCE_FILE),
        })
    }

    fn publish(self) -> std::io::Result<InstanceServer> {
        let Self {
            listener,
            record,
            path,
        } = self;
        write_record(&path, &record)?;
        let stop = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicUsize::new(0));
        let thread_record = record.clone();
        let thread_stop = Arc::clone(&stop);
        let accept_active = Arc::clone(&active);
        let join = match std::thread::Builder::new()
            .name("rchamber-instance".into())
            .spawn(move || accept_loop(listener, thread_record, thread_stop, accept_active))
        {
            Ok(join) => join,
            Err(error) => {
                remove_if_matches(&path, &record);
                return Err(error);
            }
        };
        Ok(InstanceServer {
            record,
            path,
            stop,
            join: Some(join),
            #[cfg(test)]
            active,
        })
    }
}

/// Counts connection handlers in flight so unauthenticated clients cannot
/// create unbounded threads.
struct ConnectionPermit {
    active: Arc<AtomicUsize>,
}

impl ConnectionPermit {
    fn acquire(active: &Arc<AtomicUsize>) -> Option<Self> {
        let mut current = active.load(Ordering::Relaxed);
        loop {
            if current >= MAX_CONCURRENT_CONNECTIONS {
                return None;
            }
            match active.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    return Some(Self {
                        active: Arc::clone(active),
                    });
                }
                Err(actual) => current = actual,
            }
        }
    }
}

impl Drop for ConnectionPermit {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

fn accept_loop(
    listener: TcpListener,
    record: InstanceRecord,
    stop: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
) {
    for stream in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = stream else {
            break;
        };
        // Never handle a client on the accept thread: an unauthenticated
        // client may stall until the pre-auth deadline, while the listener has
        // to keep accepting valid requests and the shutdown self-connect.
        let Some(permit) = ConnectionPermit::acquire(&active) else {
            let _ = reject_busy(stream);
            continue;
        };
        let worker_record = record.clone();
        let _ = std::thread::Builder::new()
            .name("rchamber-instance-conn".into())
            .spawn(move || {
                let _permit = permit;
                let _ = handle_connection(stream, &worker_record);
            });
    }
}

fn reject_busy(mut stream: TcpStream) -> std::io::Result<()> {
    let _ = stream.set_write_timeout(Some(BUSY_WRITE_TIMEOUT));
    write_response(&mut stream, &Response::error("busy"))
}

fn handle_connection(mut stream: TcpStream, record: &InstanceRecord) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(PRE_AUTH_READ_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let request = match read_limited_line(&mut stream, MAX_FRAME_BYTES, PRE_AUTH_DEADLINE)
        .and_then(|bytes| decode_request(&bytes))
    {
        Ok(request) => request,
        Err(error) => {
            let unread = matches!(
                error,
                FrameError::TooLarge | FrameError::Unterminated | FrameError::Timeout
            );
            write_response(&mut stream, &Response::error(error.to_string()))?;
            if unread {
                // Closing a socket with unread request bytes can reset the
                // connection before the client reads the error response.
                drain_briefly(&mut stream);
            }
            return Ok(());
        }
    };
    if !verify_token(&record.token, &request.token) {
        return write_response(&mut stream, &Response::error("unauthorized"));
    }
    match request.kind {
        RequestKind::Link => {
            if let Some(link) = request.value {
                rchamber_ui::os_integration::enqueue_link(link);
                rchamber_ui::os_integration::request_wake();
            }
        }
        RequestKind::Summon => rchamber_ui::os_integration::request_summon(),
        RequestKind::Focus => rchamber_ui::os_integration::request_wake(),
        RequestKind::QuickChat => rchamber_ui::os_integration::request_quick_chat(),
        RequestKind::Quake => rchamber_ui::os_integration::request_quake_toggle(),
    }
    write_response(&mut stream, &Response::ok())
}

fn write_response(stream: &mut TcpStream, response: &Response) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec(response).map_err(std::io::Error::other)?;
    bytes.push(b'\n');
    stream.write_all(&bytes)?;
    stream.flush()
}

fn drain_briefly(stream: &mut TcpStream) {
    const DRAIN_LIMIT: usize = 64 * 1024;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(40)));
    let mut scratch = [0u8; 1024];
    let mut drained = 0usize;
    while drained < DRAIN_LIMIT {
        match stream.read(&mut scratch) {
            Ok(0) => break,
            Ok(count) => drained += count,
            Err(_) => break,
        }
    }
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

/// Why a launch could not be handed to a recorded primary instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ForwardError {
    /// Nothing answered at the recorded loopback port; the record is stale.
    Unreachable(String),
    /// A listener answered but rejected the request (for example `busy` or
    /// `unauthorized`).
    Rejected(String),
    /// A listener accepted the connection but stalled or closed mid-exchange.
    Stalled(String),
}

impl ForwardError {
    /// Whether another attempt could reach a primary that is merely stalled
    /// or saturated.
    fn is_retryable(&self) -> bool {
        match self {
            Self::Unreachable(_) => false,
            Self::Stalled(_) => true,
            Self::Rejected(message) => message == "busy",
        }
    }
}

/// Result of trying to join or claim the single-instance role.
pub enum PrimaryOutcome {
    /// The launch was delivered to the running primary; this process should exit.
    Forwarded,
    /// A running primary owns the instance file and the launch carried `--workspace`.
    WorkspaceConflict,
    /// This process now owns the instance file with an active listener.
    Primary(InstanceServer),
}

/// Forward to an existing primary if one answers, otherwise claim ownership.
///
/// A candidate listener is bound before the final re-check and only published
/// (writing `instance.json` and spawning the accept loop) after no live
/// primary accepted the launch. That keeps a transient stall or a full worker
/// set on the running primary from turning into a second primary that
/// overwrites the live record.
pub fn claim_or_forward(dir: &Path, launch: &LaunchArgs) -> std::io::Result<PrimaryOutcome> {
    claim_or_forward_with(
        dir,
        launch,
        HANDOFF_ATTEMPTS,
        RECHECK_ATTEMPTS,
        HANDOFF_RETRY_DELAY,
    )
}

fn claim_or_forward_with(
    dir: &Path,
    launch: &LaunchArgs,
    attempts: u32,
    recheck_attempts: u32,
    retry_delay: Duration,
) -> std::io::Result<PrimaryOutcome> {
    if let Some(outcome) = try_existing_primary(dir, launch, attempts, retry_delay) {
        return Ok(outcome);
    }
    let candidate = CandidateListener::bind(dir)?;
    if let Some(outcome) = try_existing_primary(dir, launch, recheck_attempts, retry_delay) {
        return Ok(outcome);
    }
    Ok(PrimaryOutcome::Primary(candidate.publish()?))
}

fn try_existing_primary(
    dir: &Path,
    launch: &LaunchArgs,
    attempts: u32,
    retry_delay: Duration,
) -> Option<PrimaryOutcome> {
    let attempts = attempts.max(1);
    for attempt in 0..attempts {
        let record = read_record(dir)?;
        if launch.workspace.is_some() {
            if reachable(&record) {
                return Some(PrimaryOutcome::WorkspaceConflict);
            }
            return None;
        }
        match forward_launch(&record, launch) {
            Ok(()) => return Some(PrimaryOutcome::Forwarded),
            Err(error) if error.is_retryable() && attempt + 1 < attempts => {
                std::thread::sleep(retry_delay);
            }
            Err(_) => return None,
        }
    }
    None
}

/// Send one authenticated request and wait for the listener's response.
fn send_request(record: &InstanceRecord, request: &Request) -> Result<Response, ForwardError> {
    if record.port == 0 {
        return Err(ForwardError::Unreachable(
            "Instance record has no port.".to_string(),
        ));
    }
    let frame = encode_frame(request).map_err(ForwardError::Rejected)?;
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, record.port));
    let mut stream = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT).map_err(|error| {
        ForwardError::Unreachable(format!("Could not reach the running instance: {error}"))
    })?;
    stream
        .set_read_timeout(Some(IO_TIMEOUT))
        .map_err(|error| ForwardError::Stalled(error.to_string()))?;
    stream
        .set_write_timeout(Some(IO_TIMEOUT))
        .map_err(|error| ForwardError::Stalled(error.to_string()))?;
    stream
        .write_all(&frame)
        .and_then(|()| stream.flush())
        .map_err(|error| {
            ForwardError::Stalled(format!("Could not send to the running instance: {error}"))
        })?;
    let response = read_limited_line(&mut stream, MAX_RESPONSE_BYTES, CLIENT_READ_DEADLINE)
        .map_err(|error| {
            ForwardError::Stalled(format!("Could not read the instance response: {error}"))
        })?;
    let text = std::str::from_utf8(&response)
        .map_err(|_| ForwardError::Stalled("Instance response is not valid UTF-8.".to_string()))?;
    let text = text.trim_end_matches(['\n', '\r']);
    serde_json::from_str::<Response>(text)
        .map_err(|error| ForwardError::Stalled(format!("Invalid instance response: {error}")))
}

/// Cheap liveness probe used when `--workspace` needs to know whether an
/// existing instance owns the single-instance file.
pub fn reachable(record: &InstanceRecord) -> bool {
    if record.port == 0 {
        return false;
    }
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, record.port));
    TcpStream::connect_timeout(&address, Duration::from_millis(250)).is_ok()
}

fn requests_for(token: &str, launch: &LaunchArgs) -> Vec<Request> {
    let mut requests: Vec<Request> = launch
        .links_with_session()
        .into_iter()
        .map(|link| Request {
            token: token.to_string(),
            kind: RequestKind::Link,
            value: Some(link),
        })
        .collect();
    if launch.summon {
        requests.push(Request {
            token: token.to_string(),
            kind: RequestKind::Summon,
            value: None,
        });
    }
    if launch.quake {
        requests.push(Request {
            token: token.to_string(),
            kind: RequestKind::Quake,
            value: None,
        });
    }
    if launch.quick_chat {
        requests.push(Request {
            token: token.to_string(),
            kind: RequestKind::QuickChat,
            value: None,
        });
    }
    if requests.is_empty() {
        requests.push(Request {
            token: token.to_string(),
            kind: RequestKind::Focus,
            value: None,
        });
    }
    requests
}

/// Forward a launch to the running instance. Failures are classified so the
/// owner path can distinguish a dead record from a stalled or saturated
/// primary that deserves a retry.
pub fn forward_launch(record: &InstanceRecord, launch: &LaunchArgs) -> Result<(), ForwardError> {
    let mut delivered_any = false;
    for request in requests_for(&record.token, launch) {
        match send_request(record, &request) {
            Ok(response) if response.ok => delivered_any = true,
            Ok(response) => {
                if delivered_any {
                    return Ok(());
                }
                let message = response
                    .error
                    .unwrap_or_else(|| "The running instance rejected the request.".to_string());
                return Err(ForwardError::Rejected(message));
            }
            Err(error) => {
                // Never start a second primary after a partial delivery.
                if delivered_any {
                    return Ok(());
                }
                return Err(error);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    const TOKEN_A: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// The link queue lives in a process-wide static, so tests that deliver
    /// links must not interleave with each other on the parallel test threads.
    static LINK_QUEUE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn lock_link_queue() -> std::sync::MutexGuard<'static, ()> {
        LINK_QUEUE_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn link_request(value: &str) -> Request {
        Request {
            token: TOKEN_A.to_string(),
            kind: RequestKind::Link,
            value: Some(value.to_string()),
        }
    }

    fn connect_local(port: u16) -> TcpStream {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let stream = TcpStream::connect_timeout(&address, Duration::from_millis(500)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_millis(2_500)))
            .unwrap();
        stream
    }

    fn raw_exchange(port: u16, bytes: &[u8]) -> Response {
        let mut stream = connect_local(port);
        stream.write_all(bytes).unwrap();
        stream.flush().unwrap();
        let mut reader = std::io::BufReader::new(stream);
        let mut line = String::new();
        use std::io::BufRead;
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(line.trim_end()).unwrap()
    }

    fn start_primary(dir: &Path) -> InstanceServer {
        match claim_or_forward_with(dir, &LaunchArgs::default(), 1, 1, Duration::ZERO) {
            Ok(PrimaryOutcome::Primary(server)) => server,
            _ => panic!("expected a primary listener"),
        }
    }

    fn wait_for_active(server: &InstanceServer, target: usize) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if server.active_connections() >= target {
                return true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        server.active_connections() >= target
    }

    /// Minimal loopback primary that answers each connection with a scripted
    /// JSON response line and records decoded requests.
    fn spawn_stub_primary(
        token: &str,
        responses: Vec<&'static str>,
    ) -> (u16, Arc<std::sync::Mutex<Vec<Request>>>, JoinHandle<()>) {
        use std::io::BufRead;

        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let token = token.to_string();
        let received = Arc::new(std::sync::Mutex::new(Vec::new()));
        let thread_received = Arc::clone(&received);
        let handle = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut index = 0usize;
            while index < responses.len() && Instant::now() < deadline {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                        let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                        let mut line = String::new();
                        if reader.read_line(&mut line).is_ok()
                            && let Ok(request) = decode_request(line.as_bytes())
                        {
                            assert_eq!(request.token, token);
                            thread_received.lock().unwrap().push(request);
                        }
                        let response = format!("{}\n", responses[index]);
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.flush();
                        index += 1;
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        (port, received, handle)
    }

    #[test]
    fn frames_round_trip_each_request_kind() {
        let link = link_request("rchamber://session/ses_abc123");
        let frame = encode_frame(&link).unwrap();
        assert!(frame.ends_with(b"\n"));
        assert_eq!(decode_request(&frame).unwrap(), link);

        for (kind, value) in [
            (RequestKind::Summon, None),
            (RequestKind::Focus, None),
            (RequestKind::QuickChat, None),
            (RequestKind::Quake, None),
            (
                RequestKind::Link,
                Some("rchamber://extensions/install?path=/tmp/ext".to_string()),
            ),
        ] {
            let request = Request {
                token: TOKEN_A.to_string(),
                kind,
                value,
            };
            let frame = encode_frame(&request).unwrap();
            assert_eq!(decode_request(&frame).unwrap(), request);
        }
    }

    #[test]
    fn frame_decoder_rejects_oversized_unterminated_and_malformed_frames() {
        let valid = encode_frame(&link_request("rchamber://session/ses_abc")).unwrap();
        let mut unterminated = valid.clone();
        unterminated.pop();
        assert_eq!(decode_request(&unterminated), Err(FrameError::Unterminated));
        assert_eq!(decode_request(b""), Err(FrameError::Empty));
        assert_eq!(decode_request(b"\n"), Err(FrameError::Empty));

        let big = vec![b'a'; MAX_FRAME_BYTES + 1];
        assert_eq!(decode_request(&big), Err(FrameError::TooLarge));

        let mut bad_utf8 = b"{\"token\":\"".to_vec();
        bad_utf8.extend_from_slice(&[0xff, 0xfe]);
        bad_utf8.extend_from_slice(b"\"}\n");
        assert_eq!(decode_request(&bad_utf8), Err(FrameError::InvalidUtf8));

        assert!(matches!(
            decode_request(b"not json\n"),
            Err(FrameError::InvalidJson(_))
        ));
        let unknown = format!("{{\"token\":\"{TOKEN_A}\",\"kind\":\"focus\",\"extra\":1}}\n");
        assert!(matches!(
            decode_request(unknown.as_bytes()),
            Err(FrameError::InvalidJson(_))
        ));
        let bad_kind = format!("{{\"token\":\"{TOKEN_A}\",\"kind\":\"exec\"}}\n");
        assert!(matches!(
            decode_request(bad_kind.as_bytes()),
            Err(FrameError::InvalidJson(_))
        ));

        let missing_value = format!("{{\"token\":\"{TOKEN_A}\",\"kind\":\"link\"}}\n");
        assert_eq!(
            decode_request(missing_value.as_bytes()),
            Err(FrameError::InvalidValue)
        );
        let value_on_focus =
            format!("{{\"token\":\"{TOKEN_A}\",\"kind\":\"focus\",\"value\":\"x\"}}\n");
        assert_eq!(
            decode_request(value_on_focus.as_bytes()),
            Err(FrameError::InvalidValue)
        );
        let bad_link = encode_frame(&link_request("rchamber://unknown/thing")).unwrap();
        assert_eq!(decode_request(&bad_link), Err(FrameError::InvalidValue));
        let relative_install =
            encode_frame(&link_request("rchamber://extensions/install?path=relative")).unwrap();
        assert_eq!(
            decode_request(&relative_install),
            Err(FrameError::InvalidValue)
        );

        let short_token = "{\"token\":\"abc\",\"kind\":\"focus\"}\n";
        assert_eq!(
            decode_request(short_token.as_bytes()),
            Err(FrameError::InvalidToken)
        );
        let non_hex_token = format!("{{\"token\":\"{}\",\"kind\":\"focus\"}}\n", "z".repeat(32));
        assert_eq!(
            decode_request(non_hex_token.as_bytes()),
            Err(FrameError::InvalidToken)
        );
    }

    #[test]
    fn token_verification_is_exact() {
        assert!(verify_token(TOKEN_A, TOKEN_A));
        let mut different = TOKEN_A.as_bytes().to_vec();
        different[10] = b'0';
        let different = String::from_utf8(different).unwrap();
        assert_ne!(different, TOKEN_A);
        assert!(!verify_token(TOKEN_A, &different));
        assert!(!verify_token(TOKEN_A, &TOKEN_A[..32]));
        assert!(!verify_token("", ""));
    }

    #[test]
    fn records_round_trip_and_corrupt_files_are_ignored() {
        let dir = tempdir().unwrap();
        assert!(read_record(dir.path()).is_none());
        let record = InstanceRecord {
            pid: std::process::id(),
            port: 45678,
            token: TOKEN_A.to_string(),
        };
        let path = dir.path().join(INSTANCE_FILE);
        write_record(&path, &record).unwrap();
        assert_eq!(read_record(dir.path()), Some(record.clone()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        std::fs::write(&path, "not json").unwrap();
        assert!(read_record(dir.path()).is_none());
        std::fs::write(
            &path,
            "{\"pid\":1,\"port\":0,\"token\":\"0123456789abcdef0123456789abcdef\"}",
        )
        .unwrap();
        assert!(read_record(dir.path()).is_none());
        std::fs::write(&path, "{\"pid\":1,\"port\":5000,\"token\":\"short\"}").unwrap();
        assert!(read_record(dir.path()).is_none());
    }

    #[test]
    fn loopback_requests_deliver_links_and_wake() {
        let _links = lock_link_queue();
        let _ = rchamber_ui::os_integration::drain_links();
        let dir = tempdir().unwrap();
        let server = start_primary(dir.path());
        let record = read_record(dir.path()).unwrap();
        assert_eq!(record.port, server.port());
        assert_eq!(record.pid, std::process::id());
        assert!(reachable(&record));

        let launch = LaunchArgs {
            open_session: Some("ses_loopback".to_string()),
            summon: true,
            ..LaunchArgs::default()
        };
        forward_launch(&record, &launch).unwrap();
        assert_eq!(
            rchamber_ui::os_integration::drain_links(),
            vec!["rchamber://session/ses_loopback".to_string()]
        );

        let install = LaunchArgs {
            links: vec![
                "rchamber://extensions/install?path=/tmp/ext".to_string(),
                "rchamber://session/ses_second".to_string(),
            ],
            ..LaunchArgs::default()
        };
        forward_launch(&record, &install).unwrap();
        let links = rchamber_ui::os_integration::drain_links();
        assert_eq!(
            links,
            vec![
                "rchamber://extensions/install?path=/tmp/ext".to_string(),
                "rchamber://session/ses_second".to_string(),
            ]
        );

        // A plain launch sends only a focus request and queues no links.
        let plain = LaunchArgs::default();
        forward_launch(&record, &plain).unwrap();
        assert!(rchamber_ui::os_integration::drain_links().is_empty());
        drop(server);
    }

    #[test]
    fn loopback_rejects_bad_tokens_and_oversized_frames() {
        let _links = lock_link_queue();
        let _ = rchamber_ui::os_integration::drain_links();
        let dir = tempdir().unwrap();
        let server = start_primary(dir.path());
        let record = read_record(dir.path()).unwrap();

        let wrong_token = Request {
            token: "f".repeat(64),
            kind: RequestKind::Link,
            value: Some("rchamber://session/ses_never".to_string()),
        };
        let frame = encode_frame(&wrong_token).unwrap();
        let response = raw_exchange(record.port, &frame);
        assert!(!response.ok);
        assert_eq!(response.error.as_deref(), Some("unauthorized"));

        let oversized = vec![b'x'; MAX_FRAME_BYTES + 10];
        let response = raw_exchange(record.port, &oversized);
        assert!(!response.ok);
        assert_eq!(response.error.as_deref(), Some("frame too large"));
        assert!(rchamber_ui::os_integration::drain_links().is_empty());

        // The listener stays healthy after rejected probes.
        let good = Request {
            token: record.token.clone(),
            kind: RequestKind::Link,
            value: Some("rchamber://session/ses_after_probe".to_string()),
        };
        let frame = encode_frame(&good).unwrap();
        let response = raw_exchange(record.port, &frame);
        assert!(response.ok);
        assert_eq!(
            rchamber_ui::os_integration::drain_links(),
            vec!["rchamber://session/ses_after_probe".to_string()]
        );
        drop(server);
    }

    #[test]
    fn unreachable_record_is_rejected_and_replaced_by_a_new_listener() {
        let dir = tempdir().unwrap();
        let placeholder = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let dead_port = placeholder.local_addr().unwrap().port();
        drop(placeholder);
        let stale = InstanceRecord {
            pid: 999_999,
            port: dead_port,
            token: TOKEN_A.to_string(),
        };
        let path = dir.path().join(INSTANCE_FILE);
        write_record(&path, &stale).unwrap();
        assert!(!reachable(&stale));
        assert!(matches!(
            forward_launch(&stale, &LaunchArgs::default()),
            Err(ForwardError::Unreachable(_))
        ));

        let server =
            match claim_or_forward_with(dir.path(), &LaunchArgs::default(), 1, 1, Duration::ZERO)
                .unwrap()
            {
                PrimaryOutcome::Primary(server) => server,
                _ => panic!("stale record should be replaced by a new primary"),
            };
        let fresh = read_record(dir.path()).unwrap();
        assert_eq!(fresh.port, server.port());
        assert_ne!(fresh, stale);
        assert_ne!(fresh.token, stale.token);
        assert!(reachable(&fresh));
        forward_launch(&fresh, &LaunchArgs::default()).unwrap();
        drop(server);
        assert!(!path.exists());
    }

    #[test]
    fn workspace_launch_reports_conflict_without_overwriting_live_primary() {
        let dir = tempdir().unwrap();
        let server = start_primary(dir.path());
        let record = read_record(dir.path()).unwrap();
        let launch = LaunchArgs {
            workspace: Some("/work/other".to_string()),
            ..LaunchArgs::default()
        };
        let outcome = claim_or_forward_with(dir.path(), &launch, 1, 1, Duration::ZERO).unwrap();
        assert!(matches!(outcome, PrimaryOutcome::WorkspaceConflict));
        assert_eq!(read_record(dir.path()).unwrap(), record);
        drop(server);
    }

    #[test]
    fn dropping_the_listener_removes_only_its_own_instance_file() {
        let dir = tempdir().unwrap();
        let server = start_primary(dir.path());
        let path = dir.path().join(INSTANCE_FILE);
        let record = read_record(dir.path()).unwrap();
        assert!(path.exists());
        drop(server);
        assert!(!path.exists());

        // Another process's file must survive cleanup.
        let other = InstanceRecord {
            pid: std::process::id().wrapping_add(1).max(1),
            port: 50000,
            token: TOKEN_A.to_string(),
        };
        write_record(&path, &other).unwrap();
        remove_if_matches(&path, &record);
        assert!(path.exists());
        assert_eq!(read_record(dir.path()), Some(other.clone()));

        // The same pid with the same token is cleaned up.
        let matching = InstanceRecord {
            pid: other.pid,
            port: other.port,
            token: other.token.clone(),
        };
        remove_if_matches(&path, &matching);
        assert!(!path.exists());
    }

    #[test]
    fn request_plan_prioritizes_links_and_adds_focus_only_when_empty() {
        let links = LaunchArgs {
            links: vec!["rchamber://session/ses_one".to_string()],
            ..LaunchArgs::default()
        };
        let requests = requests_for(TOKEN_A, &links);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].kind, RequestKind::Link);

        let plain = requests_for(TOKEN_A, &LaunchArgs::default());
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0].kind, RequestKind::Focus);
        assert_eq!(plain[0].value, None);

        let summon = requests_for(
            TOKEN_A,
            &LaunchArgs {
                summon: true,
                ..LaunchArgs::default()
            },
        );
        assert_eq!(summon[0].kind, RequestKind::Summon);

        let quick = requests_for(
            TOKEN_A,
            &LaunchArgs {
                quick_chat: true,
                ..LaunchArgs::default()
            },
        );
        assert_eq!(quick.len(), 1);
        assert_eq!(quick[0].kind, RequestKind::QuickChat);
        assert_eq!(quick[0].value, None);

        let quake = requests_for(
            TOKEN_A,
            &LaunchArgs {
                quake: true,
                ..LaunchArgs::default()
            },
        );
        assert_eq!(quake.len(), 1);
        assert_eq!(quake[0].kind, RequestKind::Quake);
        assert_eq!(quake[0].value, None);
    }

    #[test]
    fn slow_unauthenticated_connections_do_not_block_valid_requests() {
        let _links = lock_link_queue();
        let _ = rchamber_ui::os_integration::drain_links();
        let dir = tempdir().unwrap();
        let server = start_primary(dir.path());
        let record = read_record(dir.path()).unwrap();

        // A silent client and a partial frame stay unauthenticated and would
        // previously occupy the accept loop for up to ~2 seconds each.
        let mut silent = connect_local(record.port);
        let mut partial = connect_local(record.port);
        partial.write_all(b"{\"token\":\"abc").unwrap();
        partial.flush().unwrap();
        assert!(wait_for_active(&server, 2));

        let started = Instant::now();
        let launch = LaunchArgs {
            links: vec!["rchamber://session/ses_concurrent".to_string()],
            ..LaunchArgs::default()
        };
        forward_launch(&record, &launch).unwrap();
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(250),
            "valid request waited {elapsed:?} behind unauthenticated connections"
        );
        assert_eq!(
            rchamber_ui::os_integration::drain_links(),
            vec!["rchamber://session/ses_concurrent".to_string()]
        );

        // The silent client is dropped by the short pre-auth read timeout.
        let timeout_started = Instant::now();
        let mut line = String::new();
        {
            use std::io::BufRead;
            std::io::BufReader::new(&mut silent)
                .read_line(&mut line)
                .unwrap();
        }
        let response: Response = serde_json::from_str(line.trim_end()).unwrap();
        assert!(!response.ok);
        assert_eq!(
            response.error.as_deref(),
            Some("timed out waiting for frame")
        );
        assert!(
            timeout_started.elapsed() < Duration::from_secs(1),
            "unauthenticated client was not timed out promptly"
        );

        drop(partial);
        drop(silent);
        drop(server);
    }

    #[test]
    fn trickling_unauthenticated_client_does_not_block_valid_request() {
        let _links = lock_link_queue();
        let _ = rchamber_ui::os_integration::drain_links();
        let dir = tempdir().unwrap();
        let server = start_primary(dir.path());
        let record = read_record(dir.path()).unwrap();

        // Keep sending partial frame bytes so this worker stays busy until the
        // pre-auth deadline instead of timing out on an idle read.
        let mut trickle = connect_local(record.port);
        trickle.write_all(b"{\"token\":\"").unwrap();
        trickle.flush().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let mut trickle_writer = trickle.try_clone().unwrap();
        let trickle_thread = std::thread::spawn(move || {
            while !thread_stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(40));
                if trickle_writer
                    .write_all(b"a")
                    .and_then(|()| trickle_writer.flush())
                    .is_err()
                {
                    break;
                }
            }
        });
        assert!(wait_for_active(&server, 1));

        let started = Instant::now();
        let launch = LaunchArgs {
            links: vec!["rchamber://session/ses_fast".to_string()],
            ..LaunchArgs::default()
        };
        forward_launch(&record, &launch).unwrap();
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(250),
            "valid request waited {elapsed:?} behind a trickling client"
        );
        assert_eq!(
            rchamber_ui::os_integration::drain_links(),
            vec!["rchamber://session/ses_fast".to_string()]
        );

        stop.store(true, Ordering::Relaxed);
        drop(trickle);
        let _ = trickle_thread.join();
        drop(server);
    }

    #[test]
    fn saturated_workers_recheck_and_keep_the_live_instance_record() {
        let _links = lock_link_queue();
        let _ = rchamber_ui::os_integration::drain_links();
        let dir = tempdir().unwrap();
        let server = start_primary(dir.path());
        let record = read_record(dir.path()).unwrap();

        let mut slow = Vec::new();
        for _ in 0..MAX_CONCURRENT_CONNECTIONS {
            slow.push(connect_local(record.port));
        }
        assert!(
            wait_for_active(&server, MAX_CONCURRENT_CONNECTIONS),
            "accept loop did not start one worker per slow connection"
        );

        // Connections above the cap are rejected or closed immediately with a
        // retryable failure instead of queueing behind slow clients.
        let excess = forward_launch(
            &record,
            &LaunchArgs {
                summon: true,
                ..LaunchArgs::default()
            },
        )
        .expect_err("connection above the worker cap must not be served");
        assert!(
            excess.is_retryable(),
            "over-cap rejection should be retryable, got {excess:?}"
        );

        // The first handoff attempt fails while workers are saturated. After binding a
        // candidate listener, the re-check waits for slow workers to time out
        // and forwards to the original primary instead of overwriting it.
        let second = LaunchArgs {
            links: vec!["rchamber://session/ses_second_launch".to_string()],
            ..LaunchArgs::default()
        };
        let outcome =
            claim_or_forward_with(dir.path(), &second, 1, 3, Duration::from_millis(250)).unwrap();
        assert!(matches!(outcome, PrimaryOutcome::Forwarded));
        assert_eq!(read_record(dir.path()).unwrap(), record);
        assert_eq!(
            rchamber_ui::os_integration::drain_links(),
            vec!["rchamber://session/ses_second_launch".to_string()]
        );
        assert!(reachable(&record));

        drop(slow);
        drop(server);
        assert!(!dir.path().join(INSTANCE_FILE).exists());
    }

    #[test]
    fn recheck_after_binding_candidate_forwards_to_recovered_primary() {
        let dir = tempdir().unwrap();
        let (port, received, stub) = spawn_stub_primary(
            TOKEN_A,
            vec!["{\"ok\":false,\"error\":\"busy\"}", "{\"ok\":true}"],
        );
        let stub_record = InstanceRecord {
            pid: std::process::id().wrapping_add(7).max(1),
            port,
            token: TOKEN_A.to_string(),
        };
        let path = dir.path().join(INSTANCE_FILE);
        write_record(&path, &stub_record).unwrap();
        let launch = LaunchArgs {
            links: vec!["rchamber://session/ses_recovered".to_string()],
            ..LaunchArgs::default()
        };
        let outcome =
            claim_or_forward_with(dir.path(), &launch, 1, 2, Duration::from_millis(10)).unwrap();
        assert!(matches!(outcome, PrimaryOutcome::Forwarded));
        stub.join().unwrap();

        // The candidate listener was bound but never published: the live
        // record still names the original primary.
        assert_eq!(read_record(dir.path()).unwrap(), stub_record);
        let requests = received.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[1].value.as_deref(),
            Some("rchamber://session/ses_recovered")
        );
    }
}
