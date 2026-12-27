//! External formatter planning and background execution.
//!
//! Formatters run as direct child processes (never through a shell): the
//! command line is split with a quote-aware splitter, `{path}` is expanded to
//! the local file path, the buffer text goes to stdin, and formatted text is
//! read back from stdout with caps, a timeout, and kill-on-drop.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, Id};

pub const FORMAT_STDOUT_CAP: usize = 4 * 1024 * 1024;
pub const FORMAT_STDERR_CAP: usize = 64 * 1024;
pub const FORMAT_TIMEOUT: Duration = Duration::from_secs(10);
const POLL_INTERVAL: Duration = Duration::from_millis(12);
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Formatter slots edited in Settings → Editor.
pub const FORMATTER_LANGUAGES: [&str; 7] =
    ["rust", "json", "ts", "js", "python", "markdown", "toml"];

/// Per-job slot in egui temp data; several tabs can format concurrently.
pub fn format_result_id(job_id: u64) -> Id {
    Id::unique(("editor-format-result", job_id))
}

fn extension(path: &str) -> String {
    path.rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Maps a file path to its formatter slot (`rust`, `json`, `ts`, `js`,
/// `python`, `markdown`, `toml`).
pub fn formatter_key_for_path(path: &str) -> Option<&'static str> {
    match extension(path).as_str() {
        "rs" => Some("rust"),
        "json" | "jsonc" => Some("json"),
        "ts" | "tsx" | "mts" | "cts" => Some("ts"),
        "js" | "jsx" | "mjs" | "cjs" => Some("js"),
        "py" | "pyi" => Some("python"),
        "md" | "markdown" | "mdx" => Some("markdown"),
        "toml" => Some("toml"),
        _ => None,
    }
}

/// Optional extra keys accepted in `editor_formatters` for the same slot.
pub fn formatter_aliases(key: &str) -> &'static [&'static str] {
    match key {
        "rust" => &["rust", "rs"],
        "json" => &["json", "jsonc"],
        "ts" => &["ts", "typescript"],
        "js" => &["js", "javascript"],
        "python" => &["python", "py"],
        "markdown" => &["markdown", "md"],
        "toml" => &["toml"],
        _ => &[],
    }
}

pub fn formatter_display_name(key: &str) -> &str {
    match key {
        "rust" => "Rust",
        "json" => "JSON",
        "ts" => "TypeScript",
        "js" => "JavaScript",
        "python" => "Python",
        "markdown" => "Markdown",
        "toml" => "TOML",
        other => other,
    }
}

/// Trimmed formatter command for `key`, accepting configured aliases.
pub fn configured_formatter<'a>(
    formatters: &'a BTreeMap<String, String>,
    key: &str,
) -> Option<&'a str> {
    formatter_aliases(key)
        .iter()
        .filter_map(|alias| formatters.get(*alias))
        .map(|command| command.trim())
        .find(|command| !command.is_empty())
}

/// Removes the canonical slot and every legacy alias for `key`, so clearing or
/// replacing a formatter cannot leave a stale alias behind that still runs.
pub fn clear_formatter(formatters: &mut BTreeMap<String, String>, key: &str) {
    for alias in formatter_aliases(key) {
        formatters.remove(*alias);
    }
    formatters.remove(key);
}

/// Stores `command` in the canonical `key` slot after removing stale aliases.
/// A blank command clears the slot.
pub fn set_formatter(formatters: &mut BTreeMap<String, String>, key: &str, command: &str) {
    clear_formatter(formatters, key);
    let command = command.trim();
    if !command.is_empty() {
        formatters.insert(key.to_string(), command.to_string());
    }
}

/// Splits a formatter command line without a shell.
///
/// Single quotes keep everything literal, double quotes honor `\"` and `\\`,
/// and a backslash outside quotes only escapes whitespace or a quote so
/// unquoted Windows paths such as `C:\tools\fmt.exe` survive intact.
pub fn split_command_line(input: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();
    while let Some(character) = chars.next() {
        match quote {
            Some('\'') => {
                if character == '\'' {
                    quote = None;
                } else {
                    current.push(character);
                }
            }
            Some('"') => {
                if character == '"' {
                    quote = None;
                } else if character == '\\' {
                    match chars.peek().copied() {
                        Some(next @ ('"' | '\\')) => {
                            chars.next();
                            current.push(next);
                        }
                        _ => current.push('\\'),
                    }
                } else {
                    current.push(character);
                }
            }
            _ => match character {
                '\'' | '"' => {
                    quote = Some(character);
                    in_token = true;
                }
                '\\' => match chars.peek().copied() {
                    Some(next) if next.is_whitespace() || next == '"' || next == '\'' => {
                        chars.next();
                        current.push(next);
                        in_token = true;
                    }
                    _ => {
                        current.push('\\');
                        in_token = true;
                    }
                },
                other if other.is_whitespace() => {
                    if in_token {
                        tokens.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                other => {
                    current.push(other);
                    in_token = true;
                }
            },
        }
    }
    if let Some(quote) = quote {
        return Err(format!(
            "The formatter command has an unterminated {quote} quote."
        ));
    }
    if in_token {
        tokens.push(current);
    }
    Ok(tokens)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatterPlan {
    pub program: String,
    pub args: Vec<String>,
}

/// Parses a formatter command and expands `{path}` in every argument.
pub fn formatter_plan(command: &str, path: &str) -> Result<FormatterPlan, String> {
    let mut tokens = split_command_line(command)?;
    if tokens.is_empty() {
        return Err("The formatter command is empty.".into());
    }
    let program = tokens.remove(0);
    if program.trim().is_empty() {
        return Err("The formatter command has no program.".into());
    }
    let args = tokens
        .into_iter()
        .map(|argument| argument.replace("{path}", path))
        .collect();
    Ok(FormatterPlan { program, args })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormatOutcome {
    Formatted { text: String },
    Failed { message: String },
}

#[derive(Clone, Debug)]
pub struct FormatResult {
    pub job_id: u64,
    pub path: String,
    pub outcome: FormatOutcome,
}

struct SharedChild {
    child: Mutex<Option<Child>>,
    cancelled: AtomicBool,
}

/// Keeps a background formatter reachable so dropping it kills the child.
pub struct FormatterHandle {
    shared: Arc<SharedChild>,
}

impl Drop for FormatterHandle {
    fn drop(&mut self) {
        self.shared.cancelled.store(true, Ordering::SeqCst);
        terminate_child_tree(&self.shared);
    }
}

/// Kills the formatter and its descendants (process group on Unix,
/// `taskkill /T /F` on Windows) and reaps the direct child.
fn terminate_child_tree(shared: &SharedChild) -> bool {
    let mut guard = shared
        .child
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let Some(child) = guard.as_mut() else {
        return false;
    };
    let pid = child.id();
    kill_process_tree(pid);
    let _ = child.kill();
    let _ = child.wait();
    true
}

/// Program and arguments used to kill a formatter process tree by root pid.
fn kill_tree_plan(pid: u32) -> (&'static str, Vec<String>) {
    #[cfg(unix)]
    {
        ("kill", vec!["-KILL".to_string(), format!("-{pid}")])
    }
    #[cfg(windows)]
    {
        (
            "taskkill",
            vec![
                "/T".to_string(),
                "/F".to_string(),
                "/PID".to_string(),
                pid.to_string(),
            ],
        )
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        ("", Vec::new())
    }
}

fn kill_process_tree(pid: u32) {
    let (program, args) = kill_tree_plan(pid);
    if program.is_empty() {
        return;
    }
    let mut command = Command::new(program);
    command
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let _ = command.status();
}

pub struct FormatJob {
    pub job_id: u64,
    pub path: String,
    pub plan: FormatterPlan,
    pub cwd: PathBuf,
    pub input: String,
    pub ctx: egui::Context,
}

/// Runs the formatter on a background thread. The result is stored in egui
/// temp data under [`format_result_id`] and the UI is asked to repaint.
pub fn spawn_format(job: FormatJob) -> FormatterHandle {
    spawn_format_with_timeout(job, FORMAT_TIMEOUT)
}

/// Same as [`spawn_format`] with an explicit timeout.
pub fn spawn_format_with_timeout(job: FormatJob, timeout: Duration) -> FormatterHandle {
    let shared = Arc::new(SharedChild {
        child: Mutex::new(None),
        cancelled: AtomicBool::new(false),
    });
    let handle = FormatterHandle {
        shared: Arc::clone(&shared),
    };
    let result_ctx = job.ctx.clone();
    let result_job_id = job.job_id;
    let result_path = job.path.clone();
    let worker_shared = Arc::clone(&shared);
    let spawned = std::thread::Builder::new()
        .name("rchamber-format".into())
        .spawn(move || {
            let outcome = run_formatter(&job, &worker_shared, timeout);
            if !worker_shared.cancelled.load(Ordering::SeqCst) {
                publish_result(
                    &job.ctx,
                    FormatResult {
                        job_id: job.job_id,
                        path: job.path.clone(),
                        outcome,
                    },
                );
            }
        });
    if let Err(error) = spawned {
        publish_result(
            &result_ctx,
            FormatResult {
                job_id: result_job_id,
                path: result_path,
                outcome: FormatOutcome::Failed {
                    message: format!("Could not start the formatter worker thread: {error}."),
                },
            },
        );
    }
    handle
}

fn publish_result(ctx: &egui::Context, result: FormatResult) {
    let id = format_result_id(result.job_id);
    ctx.data_mut(|data| {
        data.insert_temp(id, result);
    });
    ctx.request_repaint();
}

/// Human-readable failure line for a formatter that exited unsuccessfully.
pub fn format_failure(program: &str, code: Option<i32>, stderr: &str) -> String {
    let detail = stderr.trim();
    if detail.is_empty() {
        return match code {
            Some(code) => format!("{program} exited with status {code}."),
            None => format!("{program} was terminated."),
        };
    }
    format!("{program} failed: {}", clip_message(detail, 400))
}

pub fn clip_message(text: &str, limit: usize) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() <= limit {
        return normalized;
    }
    let mut clipped: String = normalized.chars().take(limit.saturating_sub(1)).collect();
    clipped.push('…');
    clipped
}

struct CappedOutput {
    bytes: Vec<u8>,
    exceeded: bool,
}

fn read_capped(mut reader: impl Read, cap: usize) -> CappedOutput {
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 8192];
    let mut exceeded = false;
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                if bytes.len() < cap {
                    let room = cap - bytes.len();
                    let take = room.min(count);
                    bytes.extend_from_slice(&buffer[..take]);
                    if take < count {
                        exceeded = true;
                    }
                } else {
                    exceeded = true;
                }
            }
            Err(_) => break,
        }
    }
    CappedOutput { bytes, exceeded }
}

/// How long the worker waits for stdout/stderr readers after the direct child
/// exited. Descendants that inherited the pipes are killed when it expires.
const PIPE_GRACE: Duration = Duration::from_millis(350);

fn format_timeout_label(timeout: Duration) -> String {
    if timeout.subsec_nanos() == 0 {
        format!("{} seconds", timeout.as_secs())
    } else {
        format!("{} ms", timeout.as_millis())
    }
}

fn collect_pipes(
    receiver: &std::sync::mpsc::Receiver<(bool, CappedOutput)>,
    stdout: &mut Option<CappedOutput>,
    stderr: &mut Option<CappedOutput>,
    wait: Duration,
) -> bool {
    let deadline = Instant::now() + wait;
    while stdout.is_none() || stderr.is_none() {
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        match receiver.recv_timeout(deadline - now) {
            Ok((true, output)) => *stdout = Some(output),
            Ok((false, output)) => *stderr = Some(output),
            Err(_) => return false,
        }
    }
    true
}

fn run_formatter(job: &FormatJob, shared: &SharedChild, timeout: Duration) -> FormatOutcome {
    let mut command = Command::new(&job.plan.program);
    command
        .args(&job.plan.args)
        .current_dir(&job.cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Own process group so timeouts can kill descendants as well.
        command.process_group(0);
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            return FormatOutcome::Failed {
                message: format!("could not start {}: {error}", job.plan.program),
            };
        }
    };
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    *shared
        .child
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = Some(child);
    let input = job.input.as_bytes().to_vec();
    // The stdin writer is detached: a formatter that never reads stdin must
    // not keep the worker blocked after the child exits.
    if let Some(mut stdin) = stdin {
        let _ = std::thread::Builder::new()
            .name("rchamber-format-stdin".into())
            .spawn(move || {
                let _ = stdin.write_all(&input);
            });
    }
    // Reader threads only report through a channel, so every wait below is
    // bounded even when a descendant keeps a pipe open forever.
    let (pipe_tx, pipe_rx) = std::sync::mpsc::channel::<(bool, CappedOutput)>();
    if let Some(stdout) = stdout {
        let tx = pipe_tx.clone();
        let _ = std::thread::Builder::new()
            .name("rchamber-format-stdout".into())
            .spawn(move || {
                let _ = tx.send((true, read_capped(stdout, FORMAT_STDOUT_CAP)));
            });
    }
    if let Some(stderr) = stderr {
        let tx = pipe_tx.clone();
        let _ = std::thread::Builder::new()
            .name("rchamber-format-stderr".into())
            .spawn(move || {
                let _ = tx.send((false, read_capped(stderr, FORMAT_STDERR_CAP)));
            });
    }
    drop(pipe_tx);
    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let mut cancelled = false;
    let status = loop {
        let polled = {
            let mut guard = shared
                .child
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            match guard.as_mut() {
                Some(child) => child.try_wait(),
                None => break None,
            }
        };
        match polled {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(_) => break None,
        }
        if shared.cancelled.load(Ordering::SeqCst) {
            cancelled = true;
            break None;
        }
        if Instant::now() >= deadline {
            timed_out = true;
            break None;
        }
        std::thread::sleep(POLL_INTERVAL);
    };
    if status.is_none() {
        terminate_child_tree(shared);
        // Reader and stdin threads finish on their own once the killed tree's
        // pipes close; the worker must not wait for them here.
        return if cancelled {
            FormatOutcome::Failed {
                message: "formatting was cancelled".into(),
            }
        } else if timed_out {
            FormatOutcome::Failed {
                message: format!(
                    "the formatter timed out after {}",
                    format_timeout_label(timeout)
                ),
            }
        } else {
            FormatOutcome::Failed {
                message: "the formatter stopped unexpectedly".into(),
            }
        };
    }
    let child_pid = shared
        .child
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take()
        .map(|child| child.id());
    let mut stdout_out: Option<CappedOutput> = None;
    let mut stderr_out: Option<CappedOutput> = None;
    if !collect_pipes(&pipe_rx, &mut stdout_out, &mut stderr_out, PIPE_GRACE) {
        // The direct child exited but a descendant still holds stdout/stderr
        // open. Kill the process tree, then allow one more bounded window for
        // the readers to deliver whatever was already written.
        if let Some(pid) = child_pid {
            kill_process_tree(pid);
        }
        let _ = collect_pipes(&pipe_rx, &mut stdout_out, &mut stderr_out, PIPE_GRACE);
    }
    let stdout = stdout_out.unwrap_or(CappedOutput {
        bytes: Vec::new(),
        exceeded: false,
    });
    let stderr = stderr_out.unwrap_or(CappedOutput {
        bytes: Vec::new(),
        exceeded: false,
    });
    let Some(status) = status else {
        return FormatOutcome::Failed {
            message: "the formatter stopped unexpectedly".into(),
        };
    };
    if !status.success() {
        let mut detail = String::from_utf8_lossy(&stderr.bytes).to_string();
        if stderr.exceeded {
            detail.push_str(" …");
        }
        return FormatOutcome::Failed {
            message: format_failure(&job.plan.program, status.code(), &detail),
        };
    }
    if stdout.exceeded {
        return FormatOutcome::Failed {
            message: format!(
                "the formatter produced more than {} MB of output",
                FORMAT_STDOUT_CAP / (1024 * 1024)
            ),
        };
    }
    match String::from_utf8(stdout.bytes) {
        Ok(text) if text.trim().is_empty() => FormatOutcome::Failed {
            message: "the formatter produced no output".into(),
        },
        Ok(text) => FormatOutcome::Formatted { text },
        Err(_) => FormatOutcome::Failed {
            message: "the formatter output is not valid UTF-8".into(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatter_slots_follow_extensions() {
        assert_eq!(formatter_key_for_path("src/main.rs"), Some("rust"));
        assert_eq!(formatter_key_for_path("config.JSON"), Some("json"));
        assert_eq!(formatter_key_for_path("web/app.tsx"), Some("ts"));
        assert_eq!(formatter_key_for_path("web/app.jsx"), Some("js"));
        assert_eq!(formatter_key_for_path("tool.py"), Some("python"));
        assert_eq!(formatter_key_for_path("README.md"), Some("markdown"));
        assert_eq!(formatter_key_for_path("Cargo.toml"), Some("toml"));
        assert_eq!(formatter_key_for_path("notes.txt"), None);
        assert_eq!(formatter_key_for_path("archive.zip"), None);
    }

    #[test]
    fn configured_formatter_accepts_aliases_and_ignores_blank_entries() {
        let mut map = BTreeMap::new();
        map.insert(
            "rust".to_string(),
            "  rustfmt --edition 2024 --emit stdout  ".into(),
        );
        map.insert("js".to_string(), "   ".into());
        map.insert(
            "javascript".to_string(),
            "prettier --stdin-filepath {path}".into(),
        );
        assert_eq!(
            configured_formatter(&map, "rust"),
            Some("rustfmt --edition 2024 --emit stdout")
        );
        assert_eq!(
            configured_formatter(&map, "js"),
            Some("prettier --stdin-filepath {path}")
        );
        assert_eq!(configured_formatter(&map, "python"), None);
    }

    #[test]
    fn split_command_line_handles_quotes_and_escapes() {
        assert_eq!(
            split_command_line("rustfmt --edition 2024 --emit stdout").unwrap(),
            vec!["rustfmt", "--edition", "2024", "--emit", "stdout"]
        );
        assert_eq!(
            split_command_line("prettier --stdin-filepath {path}").unwrap(),
            vec!["prettier", "--stdin-filepath", "{path}"]
        );
        assert_eq!(
            split_command_line("\"C:\\Program Files\\tools\\fmt.exe\" --check").unwrap(),
            vec!["C:\\Program Files\\tools\\fmt.exe", "--check"]
        );
        assert_eq!(
            split_command_line("'my formatter' --flag='a b'").unwrap(),
            vec!["my formatter", "--flag=a b"]
        );
        assert_eq!(
            split_command_line("C:\\tools\\fmt.exe --stdin").unwrap(),
            vec!["C:\\tools\\fmt.exe", "--stdin"]
        );
        assert_eq!(
            split_command_line("fmt --message \"say \\\"hi\\\"\" --path \"C:\\\\tmp\\\\a.rs\"")
                .unwrap(),
            vec!["fmt", "--message", "say \"hi\"", "--path", "C:\\tmp\\a.rs"]
        );
        assert_eq!(
            split_command_line("fmt my\\ file.rs").unwrap(),
            vec!["fmt", "my file.rs"]
        );
        assert_eq!(split_command_line("   ").unwrap(), Vec::<String>::new());
    }

    #[test]
    fn split_command_line_reports_unterminated_quotes() {
        let error = split_command_line("prettier --stdin-filepath \"{path}").unwrap_err();
        assert!(error.contains("unterminated"));
        assert!(error.ends_with('.'));
        assert!(split_command_line("fmt 'oops").is_err());
    }

    #[test]
    fn formatter_plan_expands_path_placeholders() {
        let plan = formatter_plan(
            "prettier --stdin-filepath {path} --log-level warn",
            "/work/src/app.ts",
        )
        .unwrap();
        assert_eq!(plan.program, "prettier");
        assert_eq!(
            plan.args,
            vec![
                "--stdin-filepath",
                "/work/src/app.ts",
                "--log-level",
                "warn"
            ]
        );
        let plan =
            formatter_plan("rustfmt --edition 2024 --emit stdout", "/work/src/main.rs").unwrap();
        assert_eq!(plan.program, "rustfmt");
        assert_eq!(plan.args, vec!["--edition", "2024", "--emit", "stdout"]);
    }

    #[test]
    fn formatter_plan_rejects_blank_or_invalid_commands() {
        assert!(formatter_plan("   ", "a.rs").unwrap_err().contains("empty"));
        assert!(formatter_plan("\"\" --flag", "a.rs").is_err());
        assert!(formatter_plan("rustfmt \"--emit", "a.rs").is_err());
    }

    #[test]
    fn format_failure_prefers_stderr_and_falls_back_to_status() {
        assert_eq!(
            format_failure(
                "rustfmt",
                Some(1),
                "error: expected `;`\n --> main.rs:2:5\n"
            ),
            "rustfmt failed: error: expected `;` --> main.rs:2:5"
        );
        assert_eq!(
            format_failure("prettier", Some(2), "   "),
            "prettier exited with status 2."
        );
        assert_eq!(
            format_failure("prettier", None, ""),
            "prettier was terminated."
        );
        let long = "x".repeat(600);
        let message = format_failure("fmt", Some(1), &long);
        assert!(message.ends_with('…'));
        assert!(message.chars().count() < 430);
    }

    #[test]
    fn formatter_output_caps_keep_the_prefix_and_flag_overflow() {
        let input = vec![b'a'; 100];
        let capped = read_capped(std::io::Cursor::new(&input), 16);
        assert!(capped.exceeded);
        assert_eq!(capped.bytes.len(), 16);
        let exact = read_capped(std::io::Cursor::new(&input), 100);
        assert!(!exact.exceeded);
        assert_eq!(exact.bytes.len(), 100);
    }

    #[test]
    fn missing_formatter_program_reports_failure_off_thread() {
        let ctx = egui::Context::default();
        let _handle = spawn_format(FormatJob {
            job_id: 7,
            path: "src/main.rs".into(),
            plan: FormatterPlan {
                program: "rchamber-missing-formatter-binary".into(),
                args: Vec::new(),
            },
            cwd: std::env::temp_dir(),
            input: "fn main() {}\n".into(),
            ctx: ctx.clone(),
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut result = None;
        let result_id = format_result_id(7);
        while Instant::now() < deadline {
            result = ctx.data(|data| data.get_temp::<FormatResult>(result_id));
            if result.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let result = result.expect("formatter failure result");
        assert_eq!(result.job_id, 7);
        assert_eq!(result.path, "src/main.rs");
        match result.outcome {
            FormatOutcome::Failed { message } => {
                assert!(message.contains("could not start"), "{message}");
            }
            other => panic!("expected failure, got {other:?}"),
        }
    }

    #[test]
    fn formatter_runs_with_stdin_stdout_and_expanded_path() {
        // Cross-platform tiny "formatter": echo stdin through the test binary
        // is not available, so use the platform shell only as a formatter
        // program chosen by the test, never by production code.
        let directory =
            std::env::temp_dir().join(format!("rchamber-format-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&directory);
        let ctx = egui::Context::default();
        let (program, args) = if cfg!(windows) {
            (
                "cmd".to_string(),
                vec!["/C".to_string(), "more".to_string()],
            )
        } else {
            ("cat".to_string(), Vec::new())
        };
        let _handle = spawn_format(FormatJob {
            job_id: 9,
            path: "note.txt".into(),
            plan: FormatterPlan { program, args },
            cwd: directory.clone(),
            input: "fn main() {}\n".into(),
            ctx: ctx.clone(),
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut result = None;
        let result_id = format_result_id(9);
        while Instant::now() < deadline {
            result = ctx.data(|data| data.get_temp::<FormatResult>(result_id));
            if result.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let result = result.expect("formatter result");
        assert_eq!(result.job_id, 9);
        match result.outcome {
            FormatOutcome::Formatted { text } => {
                assert!(text.contains("fn main() {}"), "{text:?}");
            }
            other => panic!("expected formatted output, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&directory);
    }

    fn wait_for_result(ctx: &egui::Context, job_id: u64, wait: Duration) -> Option<FormatResult> {
        let deadline = Instant::now() + wait;
        let result_id = format_result_id(job_id);
        while Instant::now() < deadline {
            let result = ctx.data(|data| data.get_temp::<FormatResult>(result_id));
            if result.is_some() {
                return result;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }

    #[test]
    fn formatter_slot_updates_remove_stale_aliases() {
        let mut map = BTreeMap::new();
        map.insert("javascript".into(), "old-js --stdin".into());
        map.insert("js".into(), "old-canonical --stdin".into());

        // Saving the canonical key replaces the canonical entry and aliases.
        set_formatter(&mut map, "js", "prettier --stdin-filepath {path}");
        assert_eq!(
            map.get("js").map(String::as_str),
            Some("prettier --stdin-filepath {path}")
        );
        assert!(!map.contains_key("javascript"));
        assert_eq!(
            configured_formatter(&map, "js"),
            Some("prettier --stdin-filepath {path}")
        );
        // Clearing removes the canonical entry.
        clear_formatter(&mut map, "js");
        assert!(map.is_empty(), "{map:?}");

        // Clearing also removes alias-only entries.
        map.insert("py".into(), "py-alias --stdin".into());
        map.insert("python".into(), "py-canonical --stdin".into());
        clear_formatter(&mut map, "python");
        assert!(!map.contains_key("python"));
        assert!(!map.contains_key("py"));
        assert_eq!(configured_formatter(&map, "python"), None);

        // Saving trims and a blank command clears the slot.
        set_formatter(&mut map, "rust", "  rustfmt --emit stdout  ");
        assert_eq!(
            map.get("rust").map(String::as_str),
            Some("rustfmt --emit stdout")
        );
        set_formatter(&mut map, "rust", "   ");
        assert!(map.is_empty(), "{map:?}");
    }

    #[test]
    fn kill_tree_plan_targets_the_whole_process_tree() {
        let (program, args) = kill_tree_plan(4242);
        #[cfg(unix)]
        {
            assert_eq!(program, "kill");
            assert_eq!(args, vec!["-KILL".to_string(), "-4242".to_string()]);
        }
        #[cfg(windows)]
        {
            assert_eq!(program, "taskkill");
            assert_eq!(
                args,
                vec![
                    "/T".to_string(),
                    "/F".to_string(),
                    "/PID".to_string(),
                    "4242".to_string()
                ]
            );
        }
    }

    #[test]
    fn formatter_timeout_reports_failure_and_clears_within_bound() {
        let ctx = egui::Context::default();
        let (program, args) = if cfg!(windows) {
            (
                "cmd".to_string(),
                vec!["/C".to_string(), "ping -n 30 127.0.0.1".to_string()],
            )
        } else {
            (
                "sh".to_string(),
                vec!["-c".to_string(), "sleep 30".to_string()],
            )
        };
        let started = Instant::now();
        let handle = spawn_format_with_timeout(
            FormatJob {
                job_id: 21,
                path: "src/main.rs".into(),
                plan: FormatterPlan { program, args },
                cwd: std::env::temp_dir(),
                input: "fn main() {}\n".into(),
                ctx: ctx.clone(),
            },
            Duration::from_millis(250),
        );
        let result = wait_for_result(&ctx, 21, Duration::from_secs(6)).expect("timeout result");
        let elapsed = started.elapsed();
        assert!(elapsed < Duration::from_secs(5), "took {elapsed:?}");
        assert!(
            elapsed >= Duration::from_millis(200),
            "returned before the timeout: {elapsed:?}"
        );
        match result.outcome {
            FormatOutcome::Failed { message } => {
                assert!(message.contains("timed out after 250 ms"), "{message}");
            }
            other => panic!("expected timeout failure, got {other:?}"),
        }
        drop(handle);
    }

    #[cfg(unix)]
    #[test]
    fn formatter_exiting_while_a_descendant_holds_pipes_returns_promptly() {
        let ctx = egui::Context::default();
        let started = Instant::now();
        let _handle = spawn_format_with_timeout(
            FormatJob {
                job_id: 22,
                path: "note.txt".into(),
                plan: FormatterPlan {
                    program: "sh".into(),
                    args: vec!["-c".into(), "sleep 30 & exit 0".into()],
                },
                cwd: std::env::temp_dir(),
                input: "hello\n".into(),
                ctx: ctx.clone(),
            },
            Duration::from_secs(10),
        );
        let result = wait_for_result(&ctx, 22, Duration::from_secs(5))
            .expect("result must arrive long before the 10 s timeout");
        let elapsed = started.elapsed();
        assert!(elapsed < Duration::from_secs(4), "took {elapsed:?}");
        // The direct child exited 0 with no output; the lingering descendant
        // was killed after the pipe grace period instead of hanging the worker.
        match result.outcome {
            FormatOutcome::Failed { message } => {
                assert!(message.contains("no output"), "{message}");
            }
            other => panic!("expected empty-output failure, got {other:?}"),
        }
    }
}
