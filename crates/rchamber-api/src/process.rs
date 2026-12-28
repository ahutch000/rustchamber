use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

use crate::client::{ApiError, Client, ClientConfig};
use crate::models::ServerInfo;

#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Debug, Default)]
pub struct LaunchOptions {
    pub directory: Option<PathBuf>,
    pub binary: Option<PathBuf>,
    pub port: Option<u16>,
    pub password: Option<String>,
    pub external_url: Option<String>,
}

pub struct ServerHandle {
    pub client: Client,
    pub info: ServerInfo,
    pub password: Option<String>,
    pub endpoint: String,
    pub(crate) child: Option<Child>,
    pub(crate) ssh: Option<Child>,
    pub(crate) ssh_stdin: Option<tokio::process::ChildStdin>,
}

impl ServerHandle {
    pub fn is_managed(&self) -> bool {
        self.child.is_some() || self.ssh.is_some()
    }

    /// Reap and report whether the SSH child has exited.
    pub fn ssh_exited(&mut self) -> bool {
        match &mut self.ssh {
            Some(child) => matches!(child.try_wait(), Ok(Some(_))),
            None => false,
        }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.start_kill();
        }
        if let Some(stdin) = self.ssh_stdin.take() {
            drop(stdin);
        }
        if let Some(child) = &mut self.ssh {
            let _ = child.start_kill();
        }
    }
}

pub async fn launch(options: LaunchOptions) -> Result<ServerHandle, ApiError> {
    if let Some(url) = options.external_url.clone() {
        let password = options
            .password
            .or_else(|| std::env::var("OPENCODE_PASSWORD").ok())
            .filter(|p| !p.is_empty());
        let mut config = ClientConfig::new(&url)?;
        config.password = password.clone();
        if let Some(dir) = readable_directory(options.directory.as_deref()) {
            config.directory = Some(dir);
        }
        let client = Client::new(config)?;
        let info = wait_ready(&client, Duration::from_secs(8)).await?;
        return Ok(ServerHandle {
            client,
            info,
            password,
            endpoint: url,
            child: None,
            ssh: None,
            ssh_stdin: None,
        });
    }

    let binary = options
        .binary
        .clone()
        .or_else(find_opencode_binary)
        .ok_or_else(|| {
            ApiError::Config(
                "OpenCode binary not found. Install opencode or set RCHAMBER_OPENCODE_BIN.".into(),
            )
        })?;
    if let Some(major) = opencode_major(&binary)
        && major < 2
    {
        return Err(ApiError::Config(format!(
            "OpenCode 2.x is required, but {} reports version {major}.x. Install OpenCode 2 or set RCHAMBER_OPENCODE_BIN.",
            binary.display()
        )));
    }
    let port = match options.port {
        Some(port) => port,
        None => free_port().map_err(|e| ApiError::Other(format!("no free port: {e}")))?,
    };
    let password = options
        .password
        .or_else(|| std::env::var("OPENCODE_PASSWORD").ok())
        .filter(|p| !p.is_empty())
        .unwrap_or_else(random_password);
    let endpoint = format!("http://127.0.0.1:{port}");

    tracing::debug!(
        endpoint = %endpoint,
        password_len = password.len(),
        "starting managed OpenCode server"
    );
    let mut command = Command::new(&binary);
    command
        .arg("serve")
        .arg("--hostname")
        .arg("127.0.0.1")
        .arg("--port")
        .arg(port.to_string())
        .env("OPENCODE_PASSWORD", &password)
        .env("OPENCODE_SERVER_PASSWORD", &password)
        .env("OPENCODE_SERVER_USERNAME", "opencode")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(dir) = options.directory.as_deref()
        && dir.is_dir()
    {
        command.current_dir(dir);
    }
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);

    let mut child = command
        .spawn()
        .map_err(|e| ApiError::Other(format!("could not start {}: {e}", binary.display())))?;
    if let Some(stdout) = child.stdout.take() {
        spawn_log_reader(stdout, "stdout");
    }
    if let Some(stderr) = child.stderr.take() {
        spawn_log_reader(stderr, "stderr");
    }

    let mut config = ClientConfig::new(&endpoint)?;
    config.password = Some(password.clone());
    if let Some(dir) = readable_directory(options.directory.as_deref()) {
        config.directory = Some(dir);
    }
    let client = Client::new(config)?;
    let info = match wait_ready(&client, Duration::from_secs(45)).await {
        Ok(info) => info,
        Err(err) => {
            let _ = child.start_kill();
            return Err(err);
        }
    };

    Ok(ServerHandle {
        client,
        info,
        password: Some(password),
        endpoint,
        child: Some(child),
        ssh: None,
        ssh_stdin: None,
    })
}

pub(crate) fn spawn_log_reader<R>(reader: R, source: &'static str)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            tracing::debug!(target: "opencode", "%{source}% {line}");
        }
    });
}

async fn wait_ready(client: &Client, timeout: Duration) -> Result<ServerInfo, ApiError> {
    let started = tokio::time::Instant::now();
    let mut last: Option<ApiError> = None;
    while started.elapsed() < timeout {
        match tokio::time::timeout(Duration::from_secs(2), client.info()).await {
            Ok(Ok(info)) => return Ok(info),
            Ok(Err(err)) => last = Some(err),
            Err(_) => last = Some(ApiError::Other("health request timed out".into())),
        }
        tokio::time::sleep(Duration::from_millis(180)).await;
    }
    let error = last.unwrap_or_else(|| ApiError::Other("server did not become ready".into()));
    tracing::debug!(error = %error, "OpenCode server did not become ready");
    Err(error)
}

fn readable_directory(directory: Option<&Path>) -> Option<String> {
    let dir = directory?;
    if dir.is_dir() {
        Some(dir.to_string_lossy().to_string())
    } else {
        None
    }
}

pub(crate) fn random_password() -> String {
    use rand::Rng;
    let mut rng = rand::rng();
    let bytes: [u8; 24] = rng.random();
    let mut out = String::with_capacity(48);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

pub(crate) fn free_port() -> std::io::Result<u16> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    drop(listener);
    Ok(port)
}

pub fn find_opencode_binary() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("RCHAMBER_OPENCODE_BIN") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    let path_var = std::env::var_os("PATH");
    let home = home_dir();
    let appdata = cfg!(windows).then(|| non_empty_env("APPDATA")).flatten();
    let local_appdata = cfg!(windows)
        .then(|| non_empty_env("LOCALAPPDATA"))
        .flatten();
    let candidates = collect_candidates(
        path_var.as_deref(),
        home.as_deref(),
        appdata.as_deref(),
        local_appdata.as_deref(),
        cfg!(windows),
    );
    select_candidate(&candidates, opencode_major)
}

fn non_empty_env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn home_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME");
    let userprofile = std::env::var_os("USERPROFILE");
    resolve_home_dir(home.as_deref(), userprofile.as_deref(), cfg!(windows))
}

fn resolve_home_dir(
    home: Option<&OsStr>,
    userprofile: Option<&OsStr>,
    windows: bool,
) -> Option<PathBuf> {
    if let Some(home) = home.filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(home));
    }
    if windows {
        return userprofile
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
    }
    None
}

#[derive(Eq, PartialEq, Hash)]
enum DedupKey {
    Windows(String),
    Other(OsString),
}

fn dedup_key(path: &Path, windows: bool) -> DedupKey {
    if windows {
        let mut normalized = path.to_string_lossy().replace('/', "\\").to_lowercase();
        while normalized.len() > 1 && normalized.ends_with('\\') && !normalized.ends_with(":\\") {
            normalized.pop();
        }
        DedupKey::Windows(normalized)
    } else {
        DedupKey::Other(path.as_os_str().to_os_string())
    }
}

fn collect_candidates(
    path_var: Option<&OsStr>,
    home: Option<&Path>,
    appdata: Option<&Path>,
    local_appdata: Option<&Path>,
    windows: bool,
) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(path_var) = path_var {
        for dir in std::env::split_paths(path_var) {
            if !dir.as_os_str().is_empty() {
                dirs.push(dir);
            }
        }
    }
    if let Some(home) = home {
        // The official installer and common package layouts. A desktop session
        // launched from the application menu often has a shorter PATH than an
        // interactive shell, so these must not depend on PATH alone.
        dirs.push(home.join(".opencode").join("bin"));
        dirs.push(home.join(".local").join("bin"));
        dirs.push(home.join(".bun").join("bin"));
        dirs.push(home.join(".npm-global").join("bin"));
        if windows {
            dirs.push(home.join(".npm-global"));
            dirs.push(home.join("scoop").join("shims"));
        } else {
            // Some desktop apps ship the OpenCode 2 CLI under a resource directory.
            dirs.push(
                home.join(".local")
                    .join("share")
                    .join("openchamber")
                    .join("resources")
                    .join("opencode-cli"),
            );
        }
    }
    if windows {
        if let Some(appdata) = appdata {
            dirs.push(appdata.join("npm"));
        }
        if let Some(local_appdata) = local_appdata {
            dirs.push(
                local_appdata
                    .join("OpenChamber")
                    .join("resources")
                    .join("opencode-cli"),
            );
            dirs.push(
                local_appdata
                    .join("Programs")
                    .join("OpenChamber")
                    .join("resources")
                    .join("opencode-cli"),
            );
        }
    } else {
        dirs.push(PathBuf::from("/opt/OpenChamber/resources/opencode-cli"));
        dirs.push(PathBuf::from("/opt/opencode/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
        dirs.push(PathBuf::from("/usr/bin"));
    }

    let mut seen_dirs = HashSet::with_capacity(dirs.len());
    let mut raw = Vec::new();
    for dir in dirs {
        if seen_dirs.insert(dedup_key(&dir, windows)) {
            push_dir_candidates(&mut raw, &dir, windows);
        }
    }

    let mut seen_candidates = HashSet::with_capacity(raw.len());
    raw.into_iter()
        .filter(|candidate| seen_candidates.insert(dedup_key(candidate, windows)))
        .collect()
}

fn push_dir_candidates(candidates: &mut Vec<PathBuf>, dir: &Path, windows: bool) {
    if !windows {
        candidates.push(dir.join("opencode"));
        return;
    }
    candidates.push(dir.join("opencode.exe"));
    for shim_name in ["opencode.cmd", "opencode.bat"] {
        let shim = dir.join(shim_name);
        if shim.is_file() {
            if let Some(exe) = resolve_cmd_shim(&shim) {
                candidates.push(exe);
            }
            candidates.push(shim);
        }
    }
}

fn resolve_cmd_shim(shim: &Path) -> Option<PathBuf> {
    let content = std::fs::read_to_string(shim).ok()?;
    let base = shim.parent()?;
    for line in content.lines() {
        let trimmed = line.trim_start().trim_start_matches('@').trim_start();
        let Some(rest) = strip_ascii_prefix(trimmed, "\"%dp0%")
            .or_else(|| strip_ascii_prefix(trimmed, "\"%~dp0"))
        else {
            continue;
        };
        let Some((rel, after)) = rest.split_once('"') else {
            continue;
        };
        let after = after.trim();
        if !(after.is_empty() || after == "%*") {
            continue;
        }
        let mut target = base.to_path_buf();
        let mut pushed = false;
        let mut valid = true;
        for segment in rel
            .trim_start_matches(['\\', '/'])
            .split(['\\', '/'])
            .filter(|part| !part.is_empty())
        {
            if segment == "." {
                continue;
            }
            if segment == ".." || segment.contains(':') {
                valid = false;
                break;
            }
            let mut components = Path::new(segment).components();
            match (components.next(), components.next()) {
                (Some(Component::Normal(part)), None) => {
                    target.push(part);
                    pushed = true;
                }
                _ => {
                    valid = false;
                    break;
                }
            }
        }
        if valid
            && pushed
            && target
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            && target.is_file()
        {
            return Some(target);
        }
    }
    None
}

fn strip_ascii_prefix<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    value
        .get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &value[prefix.len()..])
}

fn select_candidate(
    candidates: &[PathBuf],
    probe_major: impl Fn(&Path) -> Option<u64>,
) -> Option<PathBuf> {
    // OpenCode 1 and OpenCode 2 expose different HTTP schemas. RustChamber
    // targets OpenCode 2, so prefer a v2 binary even when an older CLI comes
    // first in PATH. Keep the first existing binary as a fallback so the user
    // gets a useful version error instead of "binary not found".
    let mut fallback = None;
    for candidate in candidates {
        if !candidate.is_file() {
            continue;
        }
        let major = probe_major(candidate);
        tracing::debug!(path = %candidate.display(), ?major, "opencode candidate");
        if fallback.is_none() {
            fallback = Some(candidate.clone());
        }
        if major.is_some_and(|major| major >= 2) {
            return Some(candidate.clone());
        }
    }
    fallback
}

/// The full version text reported by `opencode --version`, trimmed to its first
/// non-empty line. Returns `None` when the file cannot be executed or exits
/// unsuccessfully.
pub fn opencode_version(binary: &Path) -> Option<String> {
    let mut command = std::process::Command::new(binary);
    command
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(line.to_string())
}

fn opencode_major(binary: &Path) -> Option<u64> {
    opencode_version(binary).and_then(|text| version_major(&text))
}

/// Why a user-picked OpenCode binary was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BinaryError {
    Missing,
    NotExecutable,
    VersionUnreadable,
    WrongMajor { version: String, major: u64 },
}

impl std::fmt::Display for BinaryError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => write!(formatter, "that file does not exist"),
            Self::NotExecutable => write!(formatter, "that file is not an executable program"),
            Self::VersionUnreadable => {
                write!(formatter, "that file did not report an OpenCode version")
            }
            Self::WrongMajor { version, major } => write!(
                formatter,
                "that file reports OpenCode {version} ({major}.x); OpenCode 2.x is required"
            ),
        }
    }
}

impl std::error::Error for BinaryError {}

fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(windows)]
    {
        path.extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                matches!(
                    extension.to_ascii_lowercase().as_str(),
                    "exe" | "cmd" | "bat" | "com"
                )
            })
    }
    #[cfg(not(any(unix, windows)))]
    {
        true
    }
}

/// Validates a user-chosen OpenCode binary path: it must exist, be executable,
/// and report major version 2 from `--version`.
pub fn validate_opencode_binary(path: &Path) -> Result<String, BinaryError> {
    validate_opencode_binary_with(path, opencode_version)
}

fn validate_opencode_binary_with(
    path: &Path,
    probe: impl Fn(&Path) -> Option<String>,
) -> Result<String, BinaryError> {
    if !path.exists() {
        return Err(BinaryError::Missing);
    }
    if !is_executable_file(path) {
        return Err(BinaryError::NotExecutable);
    }
    let Some(version) = probe(path) else {
        return Err(BinaryError::VersionUnreadable);
    };
    match version_major(&version) {
        Some(2) => Ok(version),
        Some(major) => Err(BinaryError::WrongMajor { version, major }),
        None => Err(BinaryError::VersionUnreadable),
    }
}

pub fn version_major(text: &str) -> Option<u64> {
    text.split(|character: char| !character.is_ascii_digit())
        .find(|part| !part.is_empty())
        .and_then(|part| part.parse().ok())
}

pub fn default_workspace() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| home_dir().unwrap_or_else(|| PathBuf::from(".")))
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{
        BinaryError, collect_candidates, dedup_key, resolve_cmd_shim, resolve_home_dir,
        select_candidate, validate_opencode_binary, validate_opencode_binary_with, version_major,
    };

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "rchamber-process-{label}-{}-{id}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write_file(path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, contents).unwrap();
    }

    #[test]
    fn reads_the_major_version_from_opencode_output() {
        assert_eq!(version_major("opencode v2.2.5\n"), Some(2));
        assert_eq!(version_major("1.18.31"), Some(1));
        assert_eq!(version_major("opencode v10.0.1"), Some(10));
        assert_eq!(version_major("unknown"), None);
    }

    #[test]
    fn resolves_npm_cmd_shim_to_native_exe_and_ignores_node_wrappers() {
        let dir = TempDir::new("cmd-shim");
        let npm_dir = dir.path().join("npm");
        let shim = npm_dir.join("opencode.cmd");
        let target_exe = npm_dir
            .join("node_modules")
            .join("@opencode")
            .join("cli")
            .join("bin")
            .join("opencode.exe");
        write_file(&target_exe, "");
        write_file(
            &shim,
            "@ECHO off\r\nSET dp0=%~dp0\r\n\"%dp0%\\node_modules\\@opencode\\cli\\bin\\opencode.exe\"   %*\r\n",
        );
        assert_eq!(
            resolve_cmd_shim(&shim).as_deref(),
            Some(target_exe.as_path())
        );

        let tilde_shim = npm_dir.join("opencode-tilde.cmd");
        write_file(
            &tilde_shim,
            "@\"%~dp0\\node_modules\\@opencode\\cli\\bin\\opencode.exe\" %*\r\n",
        );
        assert_eq!(
            resolve_cmd_shim(&tilde_shim).as_deref(),
            Some(target_exe.as_path())
        );

        let node_shim = npm_dir.join("opencode-node.cmd");
        let js_entry = npm_dir
            .join("node_modules")
            .join("opencode-ai")
            .join("bin")
            .join("opencode");
        write_file(&js_entry, "");
        write_file(
            &node_shim,
            "@ECHO off\r\n\"%_prog%\"  \"%dp0%\\node_modules\\opencode-ai\\bin\\opencode\" %*\r\n",
        );
        assert_eq!(resolve_cmd_shim(&node_shim), None);

        // Classic cmd-shim invoking a co-located node.exe with a script arg must NOT unwrap to node.exe.
        let colocated_node_exe = npm_dir.join("node.exe");
        write_file(&colocated_node_exe, "");
        let node_exe_shim = npm_dir.join("opencode-colocated-node.cmd");
        write_file(
            &node_exe_shim,
            "@IF EXIST \"%~dp0\\node.exe\" (\r\n  \"%~dp0\\node.exe\"  \"%~dp0\\node_modules\\opencode-ai\\bin\\opencode\" %*\r\n)\r\n",
        );
        assert_eq!(resolve_cmd_shim(&node_exe_shim), None);

        // Extra fixed arguments must also stay on the .cmd shim instead of dropping flags.
        let extra_args_shim = npm_dir.join("opencode-extra-args.cmd");
        write_file(
            &extra_args_shim,
            "\"%dp0%\\node_modules\\@opencode\\cli\\bin\\opencode.exe\" --flag %*\r\n",
        );
        assert_eq!(resolve_cmd_shim(&extra_args_shim), None);

        let unclosed_quote_shim = npm_dir.join("opencode-unclosed.cmd");
        write_file(
            &unclosed_quote_shim,
            "\"%dp0%\\node_modules\\@opencode\\cli\\bin\\opencode.exe\r\n",
        );
        assert_eq!(resolve_cmd_shim(&unclosed_quote_shim), None);

        let outside_exe = dir.path().join("outside.exe");
        write_file(&outside_exe, "");
        let traversal_shim = npm_dir.join("opencode-traversal.cmd");
        write_file(&traversal_shim, "\"%dp0%\\..\\outside.exe\" %*\r\n");
        assert_eq!(resolve_cmd_shim(&traversal_shim), None);

        let drive_prefix_shim = npm_dir.join("opencode-drive.cmd");
        write_file(
            &drive_prefix_shim,
            &format!("\"%dp0%\\{}\" %*\r\n", target_exe.display()),
        );
        assert_eq!(resolve_cmd_shim(&drive_prefix_shim), None);

        let broken_shim = npm_dir.join("opencode-missing.cmd");
        write_file(
            &broken_shim,
            "\"%~dp0\\node_modules\\@opencode\\cli\\bin\\missing.exe\" %*\r\n",
        );
        assert_eq!(resolve_cmd_shim(&broken_shim), None);
    }

    #[test]
    fn windows_candidates_find_npm_shim_and_userprofile_without_home() {
        let dir = TempDir::new("win-candidates");
        let userprofile = dir.path().join("User");
        let appdata = dir.path().join("AppData");
        let local_appdata = dir.path().join("LocalAppData");
        let npm_dir = appdata.join("npm");
        let shim = npm_dir.join("opencode.cmd");
        let npm_exe = npm_dir
            .join("node_modules")
            .join("@opencode")
            .join("cli")
            .join("bin")
            .join("opencode.exe");
        let home_exe = userprofile
            .join(".opencode")
            .join("bin")
            .join("opencode.exe");
        let bundled_exe = local_appdata
            .join("OpenChamber")
            .join("resources")
            .join("opencode-cli")
            .join("opencode.exe");
        write_file(&npm_exe, "");
        write_file(
            &shim,
            "\"%dp0%\\node_modules\\@opencode\\cli\\bin\\opencode.exe\" %*\r\n",
        );
        write_file(&home_exe, "");
        write_file(&bundled_exe, "");

        assert_eq!(
            resolve_home_dir(None, Some(userprofile.as_os_str()), true).as_deref(),
            Some(userprofile.as_path())
        );
        assert_eq!(
            resolve_home_dir(Some(OsStr::new("")), Some(userprofile.as_os_str()), true).as_deref(),
            Some(userprofile.as_path())
        );
        assert_eq!(
            resolve_home_dir(None, Some(userprofile.as_os_str()), false),
            None
        );

        // Without PATH, discovery still finds USERPROFILE, APPDATA\npm, and LOCALAPPDATA.
        let no_path = collect_candidates(
            None,
            Some(&userprofile),
            Some(&appdata),
            Some(&local_appdata),
            true,
        );
        let home_pos = no_path.iter().position(|p| p == &home_exe).unwrap();
        let npm_exe_pos = no_path.iter().position(|p| p == &npm_exe).unwrap();
        let shim_pos = no_path.iter().position(|p| p == &shim).unwrap();
        let bundled_pos = no_path.iter().position(|p| p == &bundled_exe).unwrap();
        assert!(home_pos < npm_exe_pos);
        assert!(npm_exe_pos < shim_pos);
        assert!(shim_pos < bundled_pos);
        assert!(!no_path.iter().any(|p| p == Path::new("/usr/bin/opencode")));

        // With differently-cased duplicate directory in PATH, dedup collapses both directory and candidate.
        let upper_npm_dir = PathBuf::from(npm_dir.to_string_lossy().to_uppercase());
        let path_var = std::env::join_paths([&npm_dir, &upper_npm_dir]).unwrap();
        let with_path = collect_candidates(
            Some(path_var.as_os_str()),
            Some(&userprofile),
            Some(&appdata),
            Some(&local_appdata),
            true,
        );
        let path_npm_exe_pos = with_path.iter().position(|p| p == &npm_exe).unwrap();
        let path_home_pos = with_path.iter().position(|p| p == &home_exe).unwrap();
        assert!(path_npm_exe_pos < path_home_pos);
        let npm_bin_key = dedup_key(&npm_dir.join("opencode.exe"), true);
        assert_eq!(
            with_path
                .iter()
                .filter(|p| dedup_key(p, true) == npm_bin_key)
                .count(),
            1
        );
        assert_eq!(with_path.iter().filter(|p| *p == &npm_exe).count(), 1);
        assert_eq!(with_path.iter().filter(|p| *p == &shim).count(), 1);
    }

    #[test]
    fn unix_candidates_keep_search_order_and_ignore_windows_paths() {
        let path_dir = Path::new("/custom/bin");
        let home = Path::new("/home/tester");
        let appdata = Path::new("/ignored/appdata");
        let local_appdata = Path::new("/ignored/local");
        let candidates = collect_candidates(
            Some(path_dir.as_os_str()),
            Some(home),
            Some(appdata),
            Some(local_appdata),
            false,
        );
        assert_eq!(
            candidates,
            vec![
                PathBuf::from("/custom/bin/opencode"),
                PathBuf::from("/home/tester/.opencode/bin/opencode"),
                PathBuf::from("/home/tester/.local/bin/opencode"),
                PathBuf::from("/home/tester/.bun/bin/opencode"),
                PathBuf::from("/home/tester/.npm-global/bin/opencode"),
                PathBuf::from(
                    "/home/tester/.local/share/openchamber/resources/opencode-cli/opencode"
                ),
                PathBuf::from("/opt/OpenChamber/resources/opencode-cli/opencode"),
                PathBuf::from("/opt/opencode/bin/opencode"),
                PathBuf::from("/usr/local/bin/opencode"),
                PathBuf::from("/usr/bin/opencode"),
            ]
        );
    }

    #[test]
    fn validates_custom_binary_paths_and_versions() {
        let dir = TempDir::new("binary-validation");
        let missing = dir.path().join("missing-opencode");
        assert_eq!(
            validate_opencode_binary(&missing),
            Err(BinaryError::Missing)
        );

        // Existing but not an executable program (the extension is rejected on
        // Windows; the missing permission bit is rejected on Unix).
        let not_executable = dir.path().join("opencode.txt");
        write_file(&not_executable, "not a program");
        assert_eq!(
            validate_opencode_binary_with(&not_executable, |_| Some("2.0.1".into())),
            Err(BinaryError::NotExecutable)
        );

        let candidate = if cfg!(windows) {
            dir.path().join("opencode.exe")
        } else {
            dir.path().join("opencode")
        };
        write_file(&candidate, "placeholder");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&candidate, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        assert_eq!(
            validate_opencode_binary_with(&candidate, |_| Some("opencode v2.2.5".into())),
            Ok("opencode v2.2.5".into())
        );
        assert_eq!(
            validate_opencode_binary_with(&candidate, |_| Some("1.18.31".into())),
            Err(BinaryError::WrongMajor {
                version: "1.18.31".into(),
                major: 1
            })
        );
        assert_eq!(
            validate_opencode_binary_with(&candidate, |_| Some("unknown version".into())),
            Err(BinaryError::VersionUnreadable)
        );
        assert_eq!(
            validate_opencode_binary_with(&candidate, |_| None),
            Err(BinaryError::VersionUnreadable)
        );
    }

    #[test]
    fn select_candidate_prefers_v2_over_earlier_v1_and_falls_back_to_v1() {
        let dir = TempDir::new("select");
        let missing = dir.path().join("missing.exe");
        let subdir = dir.path().join("subdir");
        std::fs::create_dir_all(&subdir).unwrap();
        let v1 = dir.path().join("v1.exe");
        let v2 = dir.path().join("v2.exe");
        write_file(&v1, "");
        write_file(&v2, "");

        let probe = |path: &Path| {
            if path == v1 {
                Some(1)
            } else if path == v2 {
                Some(2)
            } else {
                None
            }
        };

        let picked = select_candidate(
            &[missing.clone(), subdir.clone(), v1.clone(), v2.clone()],
            probe,
        );
        assert_eq!(picked.as_deref(), Some(v2.as_path()));

        let fallback = select_candidate(&[missing, subdir, v1.clone()], probe);
        assert_eq!(fallback.as_deref(), Some(v1.as_path()));
    }
}
