//! Measured performance contract for RustChamber.
//!
//! This module owns the deterministic fixtures, the in-app probe (startup
//! checkpoints, first/connected frame marks, per-frame UI wall time and RSS
//! samples) and the report/budget schemas shared with the headless
//! `perf_probe` and `perf_gate` examples.
//!
//! The in-app probe is enabled only when `RCHAMBER_PERF_REPORT` points at a
//! JSON output path. When that variable is unset, every hook returns after a
//! single atomic load and no state is allocated.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use eframe::egui;
use rchamber_api::models::{
    AssistantMessage, CompletedTool, ErrorTool, LocationRef, Message, MessageTime, ModelRef, Part,
    PartTime, ReasoningPart, Session, SessionTime, StructuredError, TextPart, TokenUsage,
    ToolContent, ToolPart, ToolState, UserMessage,
};
use rchamber_app::{BackendEvent, Chat, Connection, LiveEvent, ToastKind};
use serde::{Deserialize, Serialize};

use crate::app::RustChamber;

/// Version string for the in-app probe JSON report.
pub const APP_REPORT_VERSION: &str = "rchamber.perf.v1";
/// Version string for the headless harness JSON report.
pub const HEADLESS_REPORT_VERSION: &str = "rchamber.perf.headless.v1";
/// Version string for budget files (`docs/perf/baseline-linux.json`).
pub const BUDGET_VERSION: &str = "rchamber.perf.budget.v1";

/// Default number of measured UI frames for the in-app probe.
pub const DEFAULT_PROBE_FRAMES: u32 = 120;
/// Upper bound for `RCHAMBER_PERF_FRAMES` so a typo cannot hang a CI job.
pub const MAX_PROBE_FRAMES: u32 = 3600;
/// Frames rendered after injection before sampling starts (cold layout and
/// animations settle).
pub const PROBE_WARMUP_FRAMES: u64 = 2;

/// Stable session id used by the synthetic transcript fixture.
pub const FIXTURE_SESSION_ID: &str = "ses_perf_probe";
const FIXTURE_SEED: u64 = 0x9E37_79B9_7F4A_7C15;
const EVENT_SEED: u64 = 0xD1B5_4A32_D192_ED03;
const MARKDOWN_SEED: u64 = 0xA5A5_5A5A_1234_9876;
const MAX_TRANSCRIPT_MESSAGES: usize = 20_000;

/// Caveats attached to every in-app report so numbers are never read as
/// something they are not.
pub const CAVEATS: &[&str] = &[
    "startup_ms starts at main() via mark_process_start, not at the OS process loader; dynamic linking, runtime init and window/GPU creation before eframe's first callback are excluded or fold into first_frame_ms",
    "first_frame_ms is a wall-clock mark on the first UI frame, not a vsync or GPU present timestamp; connected_ms is the first frame that observed a settled backend connection (ready, reconnecting or failed) after leaving connecting/disconnected, not network readiness",
    "frame timings measure egui CPU work (layout and shape generation) inside the eframe UI callback only; tessellation, GPU upload, vsync, compositor and software rasterization (SwiftShader/lavapipe in CI) are not included, so CI results are not representative of GPU frame pacing",
    "the transcript renders every turn on every frame in immediate mode without virtualization; transcript scenarios intentionally expose that re-layout cost rather than a cached steady state",
    "rss is sampled from the OS at startup end, first frame and report time; peak_kb is only available on Linux (VmHWM) and RSS includes shared pages",
];

/// Caveats attached to the headless harness report.
pub const HEADLESS_CAVEATS: &[&str] = &[
    "headless layout runs egui::Context::run_ui without a window, GPU, tessellation or vsync; timings measure CPU layout and shape generation only",
    "markdown cold samples use a fresh Context and Markdown instance per sample so font shaping, highlighting and layout caches are empty; warm samples re-run the same corpus and width on the same Context",
    "medians are taken over 5 samples; CI hardware noise can exceed 10 percent, so budgets carry generous absolute caps and a 30 percent regression band against the committed baseline",
    "model_apply measures synchronous AppModel::apply cost for 10,000 pre-built synthetic BackendEvents; channel, polling and repaint scheduling are excluded",
    "settings and workspace parse metrics are serde_json string parses of synthetic documents, not disk I/O or migration",
];

// ---------------------------------------------------------------------------
// Deterministic PRNG and small hashing helpers
// ---------------------------------------------------------------------------

struct Lcg {
    state: u64,
}

impl Lcg {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u32(&mut self) -> u32 {
        self.state = self
            .state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.state >> 32) as u32
    }

    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next_u32() as usize) % n
        }
    }
}

/// FNV-1a 64-bit hash, used for fixture/corpus fingerprints.
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Hex fingerprint string for a byte slice.
pub fn fnv1a_hex(bytes: &[u8]) -> String {
    format!("fnv1a64:{:016x}", fnv1a64(bytes))
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

// ---------------------------------------------------------------------------
// Statistics
// ---------------------------------------------------------------------------

/// Summary of a sample window using nearest-rank percentiles
/// (`index = ceil(q * n) - 1`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stats {
    pub count: usize,
    pub min_ms: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
    pub mean_ms: f64,
}

/// Nearest-rank percentile over an ascending slice. Returns 0 for an empty
/// slice and clamps the quantile into `0.0..=1.0`.
pub fn percentile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let q = q.clamp(0.0, 1.0);
    let n = sorted.len();
    let rank = (q * n as f64).ceil() as usize;
    let index = rank.saturating_sub(1).min(n - 1);
    sorted[index]
}

/// Computes count/min/p50/p95/max/mean for an unsorted sample list.
pub fn summarize(samples: &[f64]) -> Stats {
    if samples.is_empty() {
        return Stats::default();
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let sum: f64 = sorted.iter().sum();
    Stats {
        count: sorted.len(),
        min_ms: sorted[0],
        p50_ms: percentile(&sorted, 0.50),
        p95_ms: percentile(&sorted, 0.95),
        max_ms: sorted[sorted.len() - 1],
        mean_ms: sum / sorted.len() as f64,
    }
}

// ---------------------------------------------------------------------------
// Deterministic fixtures
// ---------------------------------------------------------------------------

fn fixture_model_ref() -> ModelRef {
    ModelRef {
        id: "perf-model".to_string(),
        provider_id: "perf-provider".to_string(),
        variant: None,
    }
}

/// Deterministic session used to host the synthetic transcript.
pub fn fixture_session() -> Session {
    Session {
        id: FIXTURE_SESSION_ID.to_string(),
        parent_id: None,
        project_id: "prj_perf_probe".to_string(),
        slug: Some("perf-probe".to_string()),
        agent: Some("build".to_string()),
        model: Some(fixture_model_ref()),
        cost: 0.0,
        tokens: TokenUsage::default(),
        outcome: None,
        time: SessionTime {
            created: 1_700_000_000_000.0,
            updated: 1_700_000_100_000.0,
            busy: None,
            idle: Some(1_700_000_100_000.0),
            viewed: None,
            archived: None,
        },
        title: Some("Perf probe transcript".to_string()),
        subpath: None,
        metadata: None,
        permissions: None,
        revert: None,
        location: Some(LocationRef {
            directory: "perf-probe-workspace".to_string(),
        }),
        fork: None,
    }
}

/// Fingerprint of a fixture message list based on its canonical JSON form.
pub fn fixture_hash(messages: &[Message]) -> String {
    match serde_json::to_vec(messages) {
        Ok(bytes) => fnv1a_hex(&bytes),
        Err(_) => fnv1a_hex(&[]),
    }
}

fn fixture_tool_names() -> [&'static str; 5] {
    ["bash", "read", "edit", "grep", "write"]
}

fn fixture_user_text(turn: usize, rng: &mut Lcg) -> String {
    let files = [
        "crates/rchamber-ui/src/app.rs",
        "crates/rchamber-app/src/state.rs",
        "crates/rchamber-ui/src/chat.rs",
        "crates/rchamber-api/src/client.rs",
    ];
    let verbs = ["explain", "tighten", "trace", "review"];
    let file = files[rng.below(files.len())];
    let verb = verbs[rng.below(verbs.len())];
    format!(
        "Turn {turn}: {verb} `{file}` and list the risky spots.\n\n- keep the change small\n- mention tests\n- call out perf costs ({})",
        rng.below(97) + 1
    )
}

fn fixture_prose(n: usize, rng: &mut Lcg) -> String {
    format!(
        "## Findings {n}\n\nThe parser keeps `state.rs` deterministic (case {}), but **error recovery** still allocates per line. See [the notes](https://example.com/notes/{n}) and the list below.\n\n1. Keep the fast path allocation free.\n2. Cache the rendered timeline key.\n3. Re-check the {}. of the scroll offset.\n\n> Prefer the smallest change that makes the cost visible.",
        rng.below(100),
        ["width", "offset", "height"][rng.below(3)]
    )
}

fn fixture_code(n: usize, rng: &mut Lcg) -> String {
    let value = rng.below(50) + 1;
    format!(
        "Here is the minimal reproducer for `module_{n}`:\n\n```rust\nfn probe_{n}(items: &[u64]) -> u64 {{\n    let mut total = {value};\n    for item in items {{\n        total = total.wrapping_add(*item);\n    }}\n    total\n}}\n```\n\nCalling `probe_{n}` twice with the same slice must return the same value. The extra paragraph keeps wrap detection honest for narrow columns."
    )
}

fn fixture_table(n: usize, rng: &mut Lcg) -> String {
    let first = rng.below(90) + 10;
    format!(
        "The table below compares three runs of `bench_{n}`:\n\n| Run | p50 (ms) | p95 (ms) | Notes |\n| --- | --- | --- | --- |\n| cold | {first}.2 | {}.8 | fresh context |\n| warm | {}.1 | {}.4 | cached galleys |\n| delta | {}.0 | {}.5 | immediate mode |\n\nWidths vary so the table renderer must measure every cell.",
        first * 3,
        first / 2,
        first * 2,
        first + 1,
        first + 7
    )
}

fn fixture_tool(id: String, created: f64, rng: &mut Lcg) -> Part {
    let names = fixture_tool_names();
    let name = names[rng.below(names.len())];
    let path = format!("crates/rchamber-ui/src/file_{}.rs", rng.below(40) + 1);
    let input = serde_json::json!({
        "command": format!("cargo test -p rchamber-ui probe_{}", rng.below(20)),
        "path": path,
    });
    let state = if rng.below(5) == 0 {
        ToolState::Error(ErrorTool {
            input,
            error: Some(StructuredError {
                kind: "tool".to_string(),
                message: "command exited with status 1".to_string(),
                status: None,
                retry_after_ms: None,
            }),
            content: vec![ToolContent::Text {
                text: "error: test failed, to rerun pass `--lib`".to_string(),
            }],
            metadata: None,
        })
    } else {
        ToolState::Completed(CompletedTool {
            input,
            content: vec![ToolContent::Text {
                text: format!(
                    "ok: {} files scanned, {} matches, elapsed {} ms",
                    rng.below(40) + 1,
                    rng.below(20),
                    rng.below(900) + 10
                ),
            }],
            metadata: None,
        })
    };
    Part::Tool(Box::new(ToolPart {
        id,
        name: name.to_string(),
        executed: true,
        state,
        time: PartTime {
            created,
            ran: Some(created + 50.0),
            completed: Some(created + 800.0),
        },
        native: None,
    }))
}

fn fixture_assistant(id: String, created: f64, content: Vec<Part>, finish: &str) -> Message {
    Message::Assistant(Box::new(AssistantMessage {
        id,
        time: MessageTime {
            created,
            streamed: None,
            completed: Some(created + 900.0),
        },
        agent: Some("build".to_string()),
        model: Some(fixture_model_ref()),
        content,
        snapshot: None,
        finish: Some(finish.to_string()),
        raw_finish: None,
        cost: 0.0012,
        tokens: Some(TokenUsage {
            input: 1200.0,
            output: 180.0,
            reasoning: 0.0,
            cache: Default::default(),
        }),
        error: None,
        retry: None,
    }))
}

/// Builds `count` deterministic transcript messages mixing user prompts,
/// prose with lists/quotes, fenced code blocks, markdown tables, reasoning
/// parts and tool cards in typical `Message` shapes.
pub fn fixture_messages(count: usize) -> Vec<Message> {
    let mut rng = Lcg::new(FIXTURE_SEED);
    let mut messages = Vec::with_capacity(count.min(4096));
    let base_time = 1_700_000_000_000.0;
    let mut turn = 0usize;
    while messages.len() < count {
        turn += 1;
        let created = base_time + (turn as f64) * 4_000.0;
        messages.push(Message::User(Box::new(UserMessage {
            id: format!("msg-u-{turn:05}"),
            time: MessageTime {
                created,
                streamed: None,
                completed: Some(created + 10.0),
            },
            text: fixture_user_text(turn, &mut rng),
            files: Vec::new(),
            agents: Vec::new(),
            skills: Vec::new(),
            metadata: None,
        })));
        if messages.len() >= count {
            break;
        }
        let with_tool = rng.below(2) == 0;
        if with_tool {
            let tool_created = created + 1_000.0;
            let tool = fixture_tool(format!("tool-{turn:05}-0"), tool_created, &mut rng);
            let text = Part::Text(TextPart {
                text: format!("Checking the failing case for turn {turn} before summarizing."),
                native: None,
            });
            messages.push(fixture_assistant(
                format!("msg-t-{turn:05}"),
                tool_created,
                vec![text, tool],
                "tool-calls",
            ));
            if messages.len() >= count {
                break;
            }
        }
        let kind = rng.below(3);
        let final_created = created + 2_500.0;
        let mut content = Vec::with_capacity(2);
        if kind == 0 {
            content.push(Part::Reasoning(ReasoningPart {
                text: format!(
                    "Turn {turn}: check the parser path, keep the diff small and verify the layout cost before answering."
                ),
                time: None,
                native: None,
            }));
        }
        let body = match kind {
            0 => fixture_prose(turn, &mut rng),
            1 => fixture_code(turn, &mut rng),
            _ => fixture_table(turn, &mut rng),
        };
        content.push(Part::Text(TextPart {
            text: body,
            native: None,
        }));
        messages.push(fixture_assistant(
            format!("msg-a-{turn:05}"),
            final_created,
            content,
            "stop",
        ));
    }
    messages.truncate(count);
    messages
}

/// Builds a deterministic markdown corpus of at least `target_bytes` bytes
/// (truncated at a char boundary) mixing headings, paragraphs with inline
/// markup, lists, fenced Rust code, tables and blockquotes.
pub fn markdown_corpus(target_bytes: usize) -> String {
    let mut rng = Lcg::new(MARKDOWN_SEED);
    let mut text = String::with_capacity(target_bytes + 512);
    let mut section = 0usize;
    while text.len() < target_bytes {
        section += 1;
        let n = rng.below(900) + 100;
        text.push_str(&format!("## Section {section}: layout probe {n}\n\n"));
        text.push_str(&format!(
            "Paragraph {section} mixes **bold**, *italic*, `inline_code_{n}()` and a [link](https://example.com/{section}) so inline layout has real work. The quick brown fox jumps over the lazy dog while the parser measures wrap points at a fixed column width.\n\n"
        ));
        match section % 4 {
            0 => {
                text.push_str(&format!(
                    "```rust\nfn probe_{section}() -> usize {{\n    let base = {n};\n    base + {}\n}}\n```\n\n",
                    rng.below(50)
                ));
            }
            1 => {
                text.push_str(&format!(
                    "| Key | Value | Note |\n| --- | --- | --- |\n| alpha | {n} | first row |\n| beta | {} | second row |\n| gamma | {} | wrap check |\n\n",
                    n + 1,
                    n + 2
                ));
            }
            2 => {
                text.push_str(&format!(
                    "- first item {n}\n- second item `code_{section}`\n- third item with **emphasis**\n\n"
                ));
            }
            _ => {
                text.push_str(&format!(
                    "> Quoted note {section}: measure every block instead of caching the whole transcript.\n\n"
                ));
            }
        }
    }
    if text.len() > target_bytes {
        let mut end = target_bytes;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        if !text.ends_with('\n') {
            text.push('\n');
        }
    }
    text
}

/// Builds `count` deterministic synthetic backend events covering a small mix
/// of real `BackendEvent` kinds used to time `AppModel::apply`.
pub fn synthetic_backend_events(count: usize) -> Vec<BackendEvent> {
    let mut rng = Lcg::new(EVENT_SEED);
    let mut events = Vec::with_capacity(count);
    let previews = [
        "compiled", "checked", "reviewed", "queued", "settled", "trimmed",
    ];
    let session_id = FIXTURE_SESSION_ID.to_string();
    for i in 0..count {
        let event = match rng.below(5) {
            0 => BackendEvent::SessionPreview {
                id: format!("ses_{:03}", rng.below(64)),
                text: format!(
                    "preview {}: {}",
                    i % 97,
                    previews[rng.below(previews.len())]
                ),
            },
            1 => BackendEvent::Live(LiveEvent::SessionViewed {
                session_id: session_id.clone(),
                idle: 1_700_000_000_000.0 + i as f64 * 10.0,
            }),
            2 => BackendEvent::Toast {
                kind: ToastKind::Info,
                message: format!("event {}", i % 1000),
            },
            3 => BackendEvent::Connection(Connection::Ready),
            _ => BackendEvent::Live(LiveEvent::TextDelta {
                session_id: session_id.clone(),
                message_id: "msg-perf-stream".to_string(),
                ordinal: 0,
                delta: " token".to_string(),
            }),
        };
        events.push(event);
    }
    events
}

// ---------------------------------------------------------------------------
// Process memory (RSS) sampling
// ---------------------------------------------------------------------------

/// One RSS reading in kilobytes plus an optional peak (`VmHWM`) reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RssSnapshot {
    pub rss_kb: u64,
    pub peak_kb: Option<u64>,
}

/// Parses `VmRSS` and `VmHWM` from `/proc/self/status`-style text.
pub fn parse_proc_status_rss(text: &str) -> Option<(u64, Option<u64>)> {
    let mut rss = None;
    let mut peak = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            rss = rest
                .split_whitespace()
                .next()
                .and_then(|value| value.parse::<u64>().ok());
        } else if let Some(rest) = line.strip_prefix("VmHWM:") {
            peak = rest
                .split_whitespace()
                .next()
                .and_then(|value| value.parse::<u64>().ok());
        }
    }
    rss.map(|value| (value, peak))
}

/// Parses the first integer from `ps -o rss= -p <pid>` output (kilobytes on
/// macOS).
pub fn parse_ps_rss(text: &str) -> Option<u64> {
    text.split_whitespace().next()?.parse::<u64>().ok()
}

/// Parses the memory-usage column from `tasklist /FO CSV /NH` output.
pub fn parse_tasklist_rss_kb(output: &str) -> Option<u64> {
    for line in output.lines() {
        let line = line.trim();
        if !line.starts_with('"') || !line.contains("\",\"") {
            continue;
        }
        let Some(field) = line.rsplit("\",\"").next() else {
            continue;
        };
        let field = field.trim_matches('"').trim();
        let digits: String = field.chars().filter(char::is_ascii_digit).collect();
        if digits.is_empty() {
            continue;
        }
        if let Ok(kb) = digits.parse::<u64>() {
            return Some(kb);
        }
    }
    None
}

#[cfg(target_os = "linux")]
/// Samples the current process RSS from `/proc/self/status`.
pub fn sample_rss() -> Option<RssSnapshot> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    let (rss_kb, peak_kb) = parse_proc_status_rss(&text)?;
    Some(RssSnapshot { rss_kb, peak_kb })
}

#[cfg(target_os = "linux")]
fn rss_source() -> &'static str {
    "procfs:/proc/self/status"
}

#[cfg(target_os = "macos")]
/// Samples the current process RSS with `ps -o rss= -p <pid>`.
pub fn sample_rss() -> Option<RssSnapshot> {
    let pid = std::process::id().to_string();
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let rss_kb = parse_ps_rss(&text)?;
    Some(RssSnapshot {
        rss_kb,
        peak_kb: None,
    })
}

#[cfg(target_os = "macos")]
fn rss_source() -> &'static str {
    "ps:-o rss= -p pid"
}

#[cfg(target_os = "windows")]
/// Samples the current process RSS with `tasklist /FI "PID eq <pid>" /FO CSV`.
pub fn sample_rss() -> Option<RssSnapshot> {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let pid = std::process::id().to_string();
    let mut command = std::process::Command::new("tasklist");
    command.args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"]);
    command.creation_flags(CREATE_NO_WINDOW);
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let rss_kb = parse_tasklist_rss_kb(&text)?;
    Some(RssSnapshot {
        rss_kb,
        peak_kb: None,
    })
}

#[cfg(target_os = "windows")]
fn rss_source() -> &'static str {
    "tasklist:/FO CSV /NH"
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
/// Unsupported platforms report no RSS samples.
pub fn sample_rss() -> Option<RssSnapshot> {
    None
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn rss_source() -> &'static str {
    "unsupported"
}

// ---------------------------------------------------------------------------
// Probe configuration and scenarios
// ---------------------------------------------------------------------------

/// In-app probe scenario selected by `RCHAMBER_PERF_SCENARIO`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scenario {
    #[default]
    Idle,
    Transcript(usize),
}

impl Scenario {
    /// Parses `idle` or `transcript-<n>`; unknown values fall back to idle.
    pub fn parse(value: &str) -> Self {
        let value = value.trim().to_ascii_lowercase();
        if value == "idle" || value.is_empty() {
            return Self::Idle;
        }
        if let Some(rest) = value.strip_prefix("transcript-")
            && let Ok(count) = rest.parse::<usize>()
            && count > 0
        {
            return Self::Transcript(count.min(MAX_TRANSCRIPT_MESSAGES));
        }
        Self::Idle
    }

    /// Canonical label used in reports.
    pub fn label(self) -> String {
        match self {
            Self::Idle => "idle".to_string(),
            Self::Transcript(count) => format!("transcript-{count}"),
        }
    }

    fn message_count(self) -> Option<usize> {
        match self {
            Self::Idle => None,
            Self::Transcript(count) => Some(count),
        }
    }
}

/// Resolved probe configuration. Only created when `RCHAMBER_PERF_REPORT` is
/// set to a non-empty path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProbeConfig {
    pub report_path: PathBuf,
    pub scenario: Scenario,
    pub frames: u32,
}

impl ProbeConfig {
    /// Reads configuration through an injectable lookup so tests never mutate
    /// process environment variables.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let report = lookup("RCHAMBER_PERF_REPORT")?;
        let report = report.trim();
        if report.is_empty() {
            return None;
        }
        let scenario = lookup("RCHAMBER_PERF_SCENARIO")
            .map(|value| Scenario::parse(&value))
            .unwrap_or(Scenario::Idle);
        let frames = lookup("RCHAMBER_PERF_FRAMES")
            .and_then(|value| value.trim().parse::<u32>().ok())
            .filter(|value| *value > 0)
            .map(|value| value.min(MAX_PROBE_FRAMES))
            .unwrap_or(DEFAULT_PROBE_FRAMES);
        Some(Self {
            report_path: PathBuf::from(report),
            scenario,
            frames,
        })
    }

    /// Reads configuration from the process environment.
    pub fn from_env() -> Option<Self> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }
}

fn probe_active_for(lookup: impl Fn(&str) -> Option<String>) -> bool {
    ProbeConfig::from_lookup(lookup).is_some()
}

// ---------------------------------------------------------------------------
// Report schema (app probe)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub name: String,
    /// Milliseconds since `mark_process_start()`.
    pub at_ms: f64,
    /// Milliseconds since `startup_begin()`, when known.
    pub since_startup_ms: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StartupReport {
    pub begin_ms: Option<f64>,
    pub end_ms: Option<f64>,
    pub total_ms: Option<f64>,
    pub first_frame_ms: Option<f64>,
    pub first_frame_ui_ms: Option<f64>,
    pub connected_ms: Option<f64>,
    pub connection: Option<String>,
    pub checkpoints: Vec<Checkpoint>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FrameReport {
    /// Requested sample window (`RCHAMBER_PERF_FRAMES`).
    pub window: u32,
    pub collected: u32,
    pub total_frames: u64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
    pub min_ms: f64,
    pub mean_ms: f64,
    pub samples_ms: Vec<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RssReport {
    pub source: String,
    pub after_startup_kb: Option<u64>,
    pub after_first_frame_kb: Option<u64>,
    pub at_end_kb: Option<u64>,
    pub peak_kb: Option<u64>,
}

/// `rchamber.perf.v1` JSON report written by the in-app probe.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppPerfReport {
    pub version: String,
    pub os: String,
    pub arch: String,
    pub scenario: String,
    pub fixture_hash: String,
    pub fixture_messages: usize,
    pub fixture_bytes: usize,
    pub startup: StartupReport,
    pub frames: FrameReport,
    pub rss: RssReport,
    pub caveats: Vec<String>,
}

// ---------------------------------------------------------------------------
// Report schema (headless probe) and budgets
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CorpusInfo {
    pub id: String,
    pub bytes: usize,
    pub hash: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MetricReport {
    pub unit: String,
    pub samples: Vec<f64>,
    pub count: usize,
    pub min: f64,
    pub median: f64,
    pub p95: f64,
    pub max: f64,
    pub mean: f64,
}

impl MetricReport {
    /// Builds a rounded metric report from raw samples.
    pub fn new(unit: &str, samples: &[f64]) -> Self {
        let stats = summarize(samples);
        Self {
            unit: unit.to_string(),
            samples: samples.iter().map(|value| round3(*value)).collect(),
            count: stats.count,
            min: round3(stats.min_ms),
            median: round3(stats.p50_ms),
            p95: round3(stats.p95_ms),
            max: round3(stats.max_ms),
            mean: round3(stats.mean_ms),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BudgetCheck {
    pub metric: String,
    pub actual: f64,
    pub baseline: Option<f64>,
    pub limit: Option<f64>,
    pub regression_factor: Option<f64>,
    pub limit_ok: Option<bool>,
    pub regression_ok: Option<bool>,
    pub ok: bool,
    pub note: String,
}

/// Headless harness JSON report.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HeadlessReport {
    pub version: String,
    pub os: String,
    pub arch: String,
    pub corpora: Vec<CorpusInfo>,
    pub metrics: BTreeMap<String, MetricReport>,
    pub checks: Vec<BudgetCheck>,
    pub ok: bool,
    pub caveats: Vec<String>,
}

fn default_regression_factor() -> f64 {
    1.3
}

/// One headless metric rule from the budget file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HeadlessBudget {
    #[serde(default)]
    pub baseline_ms: Option<f64>,
    #[serde(default)]
    pub limit_ms: Option<f64>,
    #[serde(default)]
    pub regression_factor: Option<f64>,
    #[serde(default)]
    pub report_only: bool,
    #[serde(default)]
    pub note: String,
}

/// Memory ceilings for one app scenario (kilobytes). Omitted fields are not
/// checked for that scenario.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RssLimits {
    #[serde(default)]
    pub after_startup_kb: Option<u64>,
    #[serde(default)]
    pub after_first_frame_kb: Option<u64>,
    #[serde(default)]
    pub at_end_kb: Option<u64>,
    #[serde(default)]
    pub peak_kb: Option<u64>,
}

/// Report-only timing ceilings for one app scenario (milliseconds). These
/// never fail the gate; they exist for the summary table.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TimingLimits {
    #[serde(default)]
    pub startup_total_ms: Option<f64>,
    #[serde(default)]
    pub first_frame_ms: Option<f64>,
    #[serde(default)]
    pub p95_frame_ms: Option<f64>,
    #[serde(default)]
    pub max_frame_ms: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AppBudget {
    #[serde(default)]
    pub rss_limit_kb: BTreeMap<String, RssLimits>,
    #[serde(default)]
    pub report_only_ms: BTreeMap<String, TimingLimits>,
}

/// Budget file schema (`rchamber.perf.budget.v1`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PerfBudget {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub platform: Option<String>,
    #[serde(default)]
    pub updated: Option<String>,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default = "default_regression_factor")]
    pub regression_factor: f64,
    #[serde(default)]
    pub headless: BTreeMap<String, HeadlessBudget>,
    #[serde(default)]
    pub app: AppBudget,
}

/// Evaluates every headless rule against measured metric medians. Missing
/// metrics fail closed; `report_only` rules record their status without
/// failing the gate.
pub fn evaluate_budget(
    metrics: &BTreeMap<String, MetricReport>,
    budget: &PerfBudget,
) -> Vec<BudgetCheck> {
    let mut checks = Vec::with_capacity(budget.headless.len());
    for (name, rule) in &budget.headless {
        let Some(metric) = metrics.get(name) else {
            checks.push(BudgetCheck {
                metric: name.clone(),
                actual: 0.0,
                baseline: rule.baseline_ms,
                limit: rule.limit_ms,
                regression_factor: None,
                limit_ok: None,
                regression_ok: None,
                ok: false,
                note: "metric missing from report".to_string(),
            });
            continue;
        };
        let actual = metric.median;
        let limit_ok = rule.limit_ms.map(|limit| actual <= limit);
        let factor = rule.regression_factor.unwrap_or(budget.regression_factor);
        let regression_ok = rule.baseline_ms.map(|base| actual <= base * factor);
        let ok = rule.report_only || (limit_ok.unwrap_or(true) && regression_ok.unwrap_or(true));
        let note = if rule.report_only {
            if rule.note.is_empty() {
                "report only".to_string()
            } else {
                format!("report only: {}", rule.note)
            }
        } else {
            rule.note.clone()
        };
        checks.push(BudgetCheck {
            metric: name.clone(),
            actual: round3(actual),
            baseline: rule.baseline_ms,
            limit: rule.limit_ms,
            regression_factor: rule.baseline_ms.map(|_| factor),
            limit_ok,
            regression_ok,
            ok,
            note,
        });
    }
    checks
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemoryCheck {
    pub field: String,
    pub actual_kb: Option<u64>,
    pub limit_kb: u64,
    pub ok: bool,
}

/// Gate result for one app probe report.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AppGateRow {
    pub os: String,
    pub arch: String,
    pub scenario: String,
    pub startup_total_ms: Option<f64>,
    pub first_frame_ms: Option<f64>,
    pub connected_ms: Option<f64>,
    pub frame_p50_ms: f64,
    pub frame_p95_ms: f64,
    pub frame_max_ms: f64,
    pub rss_after_startup_kb: Option<u64>,
    pub rss_after_first_frame_kb: Option<u64>,
    pub rss_at_end_kb: Option<u64>,
    pub rss_peak_kb: Option<u64>,
    pub memory_checks: Vec<MemoryCheck>,
    pub memory_ok: bool,
    pub timing_within_report_limits: Option<bool>,
}

/// Applies memory ceilings (hard gate) and report-only timing bounds to one
/// app report. Missing scenario or sample fails closed for memory.
pub fn evaluate_app_gate(report: &AppPerfReport, budget: &PerfBudget) -> AppGateRow {
    let mut checks = Vec::new();
    match budget.app.rss_limit_kb.get(&report.scenario) {
        None => checks.push(MemoryCheck {
            field: "scenario".to_string(),
            actual_kb: None,
            limit_kb: 0,
            ok: false,
        }),
        Some(limits) => {
            let fields = [
                (
                    "after_startup_kb",
                    report.rss.after_startup_kb,
                    limits.after_startup_kb,
                ),
                (
                    "after_first_frame_kb",
                    report.rss.after_first_frame_kb,
                    limits.after_first_frame_kb,
                ),
                ("at_end_kb", report.rss.at_end_kb, limits.at_end_kb),
                ("peak_kb", report.rss.peak_kb, limits.peak_kb),
            ];
            for (field, actual, limit) in fields {
                if let Some(limit_kb) = limit {
                    let ok = actual.is_some_and(|kb| kb <= limit_kb);
                    checks.push(MemoryCheck {
                        field: field.to_string(),
                        actual_kb: actual,
                        limit_kb,
                        ok,
                    });
                }
            }
            if checks.is_empty() {
                checks.push(MemoryCheck {
                    field: "budget".to_string(),
                    actual_kb: None,
                    limit_kb: 0,
                    ok: false,
                });
            }
        }
    }
    let memory_ok = checks.iter().all(|check| check.ok);
    let timing_within_report_limits =
        budget
            .app
            .report_only_ms
            .get(&report.scenario)
            .map(|limits| {
                let within = |limit: Option<f64>, actual: Option<f64>| {
                    limit.is_none_or(|limit| actual.is_some_and(|value| value <= limit))
                };
                within(limits.startup_total_ms, report.startup.total_ms)
                    && within(limits.first_frame_ms, report.startup.first_frame_ms)
                    && within(limits.p95_frame_ms, Some(report.frames.p95_ms))
                    && within(limits.max_frame_ms, Some(report.frames.max_ms))
            });
    AppGateRow {
        os: report.os.clone(),
        arch: report.arch.clone(),
        scenario: report.scenario.clone(),
        startup_total_ms: report.startup.total_ms,
        first_frame_ms: report.startup.first_frame_ms,
        connected_ms: report.startup.connected_ms,
        frame_p50_ms: report.frames.p50_ms,
        frame_p95_ms: report.frames.p95_ms,
        frame_max_ms: report.frames.max_ms,
        rss_after_startup_kb: report.rss.after_startup_kb,
        rss_after_first_frame_kb: report.rss.after_first_frame_kb,
        rss_at_end_kb: report.rss.at_end_kb,
        rss_peak_kb: report.rss.peak_kb,
        memory_checks: checks,
        memory_ok,
        timing_within_report_limits,
    }
}

// ---------------------------------------------------------------------------
// In-app probe state
// ---------------------------------------------------------------------------

static PROCESS_START: OnceLock<Instant> = OnceLock::new();
static PROBE_MODE: AtomicU8 = AtomicU8::new(0);
static PROBE_STATE: Mutex<Option<ProbeState>> = Mutex::new(None);

fn process_start() -> Instant {
    *PROCESS_START.get_or_init(Instant::now)
}

fn since_process_start_ms() -> f64 {
    Instant::now()
        .saturating_duration_since(process_start())
        .as_secs_f64()
        * 1000.0
}

fn lock_state() -> std::sync::MutexGuard<'static, Option<ProbeState>> {
    PROBE_STATE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

fn probe_active() -> bool {
    match PROBE_MODE.load(Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => {
            let active = probe_active_for(|key| std::env::var(key).ok());
            PROBE_MODE.store(if active { 2 } else { 1 }, Ordering::Relaxed);
            active
        }
    }
}

fn connection_label(connection: &Connection) -> &'static str {
    match connection {
        Connection::Connecting => "connecting",
        Connection::Ready => "ready",
        Connection::Reconnecting(_) => "reconnecting",
        Connection::Failed(_) => "failed",
        Connection::Disconnected => "disconnected",
    }
}

/// True once the backend has produced a real outcome (ready, reconnecting or
/// failed). The initial `Disconnected` state before any event is ignored so
/// the mark does not collapse into the first frame.
fn connection_settled(connection: &Connection) -> bool {
    matches!(
        connection,
        Connection::Ready | Connection::Reconnecting(_) | Connection::Failed(_)
    )
}

struct ProbeState {
    config: ProbeConfig,
    startup_begin: Option<Instant>,
    startup_begin_ms: Option<f64>,
    checkpoints: Vec<Checkpoint>,
    startup_end_ms: Option<f64>,
    startup_total_ms: Option<f64>,
    first_frame_ms: Option<f64>,
    first_frame_ui_ms: Option<f64>,
    connected_ms: Option<f64>,
    connection: Option<String>,
    fixture_messages: usize,
    fixture_bytes: usize,
    fixture_hash: String,
    frame_samples_ms: Vec<f64>,
    rss: RssReport,
    total_frames: u64,
    finished: bool,
}

impl ProbeState {
    fn new(config: ProbeConfig) -> Self {
        let now = Instant::now();
        let begin_ms = now.saturating_duration_since(process_start()).as_secs_f64() * 1000.0;
        Self {
            config,
            startup_begin: Some(now),
            startup_begin_ms: Some(begin_ms),
            checkpoints: Vec::new(),
            startup_end_ms: None,
            startup_total_ms: None,
            first_frame_ms: None,
            first_frame_ui_ms: None,
            connected_ms: None,
            connection: None,
            fixture_messages: 0,
            fixture_bytes: 0,
            fixture_hash: fixture_hash(&[]),
            frame_samples_ms: Vec::new(),
            rss: RssReport {
                source: rss_source().to_string(),
                ..RssReport::default()
            },
            total_frames: 0,
            finished: false,
        }
    }

    fn report(&self) -> AppPerfReport {
        let stats = summarize(&self.frame_samples_ms);
        let frames = FrameReport {
            window: self.config.frames,
            collected: self.frame_samples_ms.len() as u32,
            total_frames: self.total_frames,
            p50_ms: round3(stats.p50_ms),
            p95_ms: round3(stats.p95_ms),
            max_ms: round3(stats.max_ms),
            min_ms: round3(stats.min_ms),
            mean_ms: round3(stats.mean_ms),
            samples_ms: self.frame_samples_ms.iter().copied().map(round3).collect(),
        };
        AppPerfReport {
            version: APP_REPORT_VERSION.to_string(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            scenario: self.config.scenario.label(),
            fixture_hash: self.fixture_hash.clone(),
            fixture_messages: self.fixture_messages,
            fixture_bytes: self.fixture_bytes,
            startup: StartupReport {
                begin_ms: self.startup_begin_ms.map(round3),
                end_ms: self.startup_end_ms.map(round3),
                total_ms: self.startup_total_ms.map(round3),
                first_frame_ms: self.first_frame_ms.map(round3),
                first_frame_ui_ms: self.first_frame_ui_ms.map(round3),
                connected_ms: self.connected_ms.map(round3),
                connection: self.connection.clone(),
                checkpoints: self
                    .checkpoints
                    .iter()
                    .map(|checkpoint| Checkpoint {
                        name: checkpoint.name.clone(),
                        at_ms: round3(checkpoint.at_ms),
                        since_startup_ms: checkpoint.since_startup_ms.map(round3),
                    })
                    .collect(),
            },
            frames,
            rss: self.rss.clone(),
            caveats: CAVEATS.iter().map(|text| (*text).to_string()).collect(),
        }
    }
}

/// Marks the process start reference used by every startup/first-frame
/// measurement. Cheap and always called first in `main`.
pub fn mark_process_start() {
    let _ = PROCESS_START.get_or_init(Instant::now);
}

/// Starts the startup timer. No-op unless `RCHAMBER_PERF_REPORT` is set.
pub fn startup_begin() {
    if !probe_active() {
        return;
    }
    let Some(config) = ProbeConfig::from_env() else {
        return;
    };
    let mut guard = lock_state();
    if guard.is_none() {
        *guard = Some(ProbeState::new(config));
    } else if let Some(state) = guard.as_mut()
        && state.startup_begin.is_none()
    {
        let now = Instant::now();
        state.startup_begin = Some(now);
        state.startup_begin_ms =
            Some(now.saturating_duration_since(process_start()).as_secs_f64() * 1000.0);
    }
}

/// Records a named startup checkpoint with times relative to process start
/// and startup begin.
pub fn startup_checkpoint(name: &str) {
    if !probe_active() {
        return;
    }
    let mut guard = lock_state();
    let Some(state) = guard.as_mut() else {
        return;
    };
    let now = Instant::now();
    let at_ms = now.saturating_duration_since(process_start()).as_secs_f64() * 1000.0;
    let since_startup_ms = state
        .startup_begin
        .map(|begin| now.saturating_duration_since(begin).as_secs_f64() * 1000.0);
    state.checkpoints.push(Checkpoint {
        name: name.to_string(),
        at_ms,
        since_startup_ms,
    });
}

/// Ends the startup phase and samples RSS after `RustChamber::new`.
pub fn startup_end() {
    if !probe_active() {
        return;
    }
    let mut guard = lock_state();
    let Some(state) = guard.as_mut() else {
        return;
    };
    let now = Instant::now();
    state.startup_end_ms =
        Some(now.saturating_duration_since(process_start()).as_secs_f64() * 1000.0);
    state.startup_total_ms = state
        .startup_begin
        .map(|begin| now.saturating_duration_since(begin).as_secs_f64() * 1000.0);
    if let Some(snapshot) = sample_rss() {
        state.rss.after_startup_kb = Some(snapshot.rss_kb);
    }
}

fn inject_transcript(app: &mut RustChamber, messages: Vec<Message>) {
    let mut chat = Chat::new(fixture_session());
    chat.messages = messages;
    chat.loading = false;
    chat.busy = false;
    chat.has_more = false;
    chat.scroll_to_bottom = true;
    chat.model = Some(fixture_model_ref());
    chat.agent = Some("build".to_string());
    app.model.active = Some(chat);
    app.ui.home_session = false;
}

fn finish_probe(ctx: &egui::Context, app: &RustChamber, state: &mut ProbeState, frames: u64) {
    state.finished = true;
    state.total_frames = frames;
    state.connection = Some(connection_label(&app.model.connection).to_string());
    if let Some(snapshot) = sample_rss() {
        state.rss.at_end_kb = Some(snapshot.rss_kb);
        state.rss.peak_kb = snapshot.peak_kb;
    }
    let report = state.report();
    match serde_json::to_string_pretty(&report) {
        Ok(json) => {
            let path = &state.config.report_path;
            if let Some(parent) = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                && let Err(error) = std::fs::create_dir_all(parent)
            {
                tracing::warn!(%error, path = %parent.display(), "perf: cannot create report directory");
            }
            if let Err(error) = std::fs::write(path, json) {
                tracing::warn!(%error, path = %path.display(), "perf: cannot write report");
            }
        }
        Err(error) => tracing::warn!(%error, "perf: cannot serialize report"),
    }
    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    ctx.request_repaint();
}

/// Per-frame hook called at the end of `RustChamber::ui`. Returns immediately
/// unless the probe is enabled.
pub fn on_frame(ctx: &egui::Context, app: &mut RustChamber, elapsed: Duration, frames: u64) {
    if !probe_active() {
        return;
    }
    let mut guard = lock_state();
    if guard.is_none() {
        let Some(config) = ProbeConfig::from_env() else {
            return;
        };
        *guard = Some(ProbeState::new(config));
    }
    let Some(state) = guard.as_mut() else {
        return;
    };
    if state.finished {
        return;
    }
    let elapsed_ms = elapsed.as_secs_f64() * 1000.0;
    let since_start_ms = since_process_start_ms();
    if state.connected_ms.is_none() && connection_settled(&app.model.connection) {
        state.connected_ms = Some(since_start_ms);
    }
    if frames <= 1 {
        state.first_frame_ms = Some(since_start_ms);
        state.first_frame_ui_ms = Some(elapsed_ms);
        match state.config.scenario.message_count() {
            Some(count) => {
                let messages = fixture_messages(count);
                state.fixture_messages = messages.len();
                state.fixture_bytes = serde_json::to_vec(&messages)
                    .map(|bytes| bytes.len())
                    .unwrap_or(0);
                state.fixture_hash = fixture_hash(&messages);
                inject_transcript(app, messages);
            }
            None => {
                state.fixture_messages = 0;
                state.fixture_bytes = 0;
                state.fixture_hash = fixture_hash(&[]);
            }
        }
        if let Some(snapshot) = sample_rss() {
            state.rss.after_first_frame_kb = Some(snapshot.rss_kb);
        }
        ctx.request_repaint();
        return;
    }
    if frames <= 1 + PROBE_WARMUP_FRAMES {
        ctx.request_repaint();
        return;
    }
    state.frame_samples_ms.push(elapsed_ms);
    let hard_cap = 1 + PROBE_WARMUP_FRAMES + u64::from(state.config.frames) + 120;
    if state.frame_samples_ms.len() >= state.config.frames as usize || frames >= hard_cap {
        finish_probe(ctx, app, state, frames);
    } else {
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find_check<'a>(checks: &'a [BudgetCheck], metric: &str) -> &'a BudgetCheck {
        checks
            .iter()
            .find(|check| check.metric == metric)
            .expect("budget check present")
    }

    fn sample_app_report(scenario: &str) -> AppPerfReport {
        AppPerfReport {
            version: APP_REPORT_VERSION.to_string(),
            os: "linux".to_string(),
            arch: "x86_64".to_string(),
            scenario: scenario.to_string(),
            fixture_hash: fixture_hash(&[]),
            fixture_messages: 0,
            fixture_bytes: 0,
            startup: StartupReport {
                begin_ms: Some(1.0),
                end_ms: Some(20.0),
                total_ms: Some(19.0),
                first_frame_ms: Some(25.0),
                first_frame_ui_ms: Some(2.0),
                connected_ms: Some(30.0),
                connection: Some("ready".to_string()),
                checkpoints: vec![Checkpoint {
                    name: "settings_loaded".to_string(),
                    at_ms: 5.0,
                    since_startup_ms: Some(4.0),
                }],
            },
            frames: FrameReport {
                window: 120,
                collected: 120,
                total_frames: 123,
                p50_ms: 2.0,
                p95_ms: 4.0,
                max_ms: 6.0,
                min_ms: 1.0,
                mean_ms: 2.5,
                samples_ms: vec![1.0, 2.0],
            },
            rss: RssReport {
                source: "test".to_string(),
                after_startup_kb: Some(100_000),
                after_first_frame_kb: Some(100_000),
                at_end_kb: Some(120_000),
                peak_kb: Some(130_000),
            },
            caveats: CAVEATS.iter().map(|text| (*text).to_string()).collect(),
        }
    }

    #[test]
    fn summarize_reports_nearest_rank_percentiles() {
        let stats = summarize(&[5.0, 1.0, 4.0, 2.0, 3.0]);
        assert_eq!(stats.count, 5);
        assert_eq!(stats.min_ms, 1.0);
        assert_eq!(stats.max_ms, 5.0);
        assert_eq!(stats.p50_ms, 3.0);
        assert_eq!(stats.p95_ms, 5.0);
        assert_eq!(stats.mean_ms, 3.0);
        assert_eq!(summarize(&[]), Stats::default());
        assert_eq!(percentile(&[7.0], 0.95), 7.0);
        let hundred: Vec<f64> = (1..=100).map(|value| value as f64).collect();
        assert_eq!(percentile(&hundred, 0.0), 1.0);
        assert_eq!(percentile(&hundred, 0.5), 50.0);
        assert_eq!(percentile(&hundred, 0.95), 95.0);
        assert_eq!(percentile(&hundred, 1.0), 100.0);
    }

    #[test]
    fn fixture_messages_are_deterministic_and_mixed() {
        let first = fixture_messages(120);
        let second = fixture_messages(120);
        assert_eq!(first.len(), 120);
        assert_eq!(
            serde_json::to_string(&first).unwrap(),
            serde_json::to_string(&second).unwrap()
        );
        assert_eq!(fixture_hash(&first), fixture_hash(&second));
        assert_ne!(fixture_hash(&first), fixture_hash(&fixture_messages(119)));
        assert!(fixture_hash(&[]).starts_with("fnv1a64:"));

        let encoded = serde_json::to_string(&first).unwrap();
        assert!(encoded.contains("```rust"));
        assert!(encoded.contains("| --- |"));
        assert!(encoded.contains("tool-calls"));
        for message in &first {
            match message {
                Message::User(user) => assert!(!user.text.is_empty()),
                Message::Assistant(assistant) => assert!(!assistant.content.is_empty()),
                _ => panic!("fixture should only contain user/assistant messages"),
            }
        }
        assert!(first.iter().any(|message| matches!(
            message,
            Message::Assistant(assistant)
                if assistant.content.iter().any(|part| matches!(part, Part::Tool(_)))
        )));
        assert!(first.iter().any(|message| matches!(
            message,
            Message::Assistant(assistant)
                if assistant.content.iter().any(|part| matches!(part, Part::Reasoning(_)))
        )));
        assert!(first.iter().any(|message| matches!(
            message,
            Message::Assistant(assistant)
                if assistant
                    .content
                    .iter()
                    .any(|part| matches!(part, Part::Tool(tool) if matches!(tool.state, ToolState::Error(_))))
        )));
    }

    #[test]
    fn markdown_corpus_is_deterministic_and_reaches_target_size() {
        let corpus = markdown_corpus(64 * 1024);
        let again = markdown_corpus(64 * 1024);
        assert!(corpus.len() >= 64 * 1024);
        assert!(corpus.len() < 64 * 1024 + 4096);
        assert_eq!(corpus, again);
        assert_eq!(fnv1a64(corpus.as_bytes()), fnv1a64(again.as_bytes()));
        assert!(corpus.contains("```rust"));
        assert!(corpus.contains("| --- |"));
        assert!(corpus.contains("**bold**"));
        let small = markdown_corpus(1024);
        assert!(small.len() >= 1024);
        assert_ne!(fnv1a64(small.as_bytes()), fnv1a64(corpus.as_bytes()));
    }

    #[test]
    fn rss_parsers_extract_kilobytes() {
        let status = "Name:\trchamber\nVmPeak:\t 1234567 kB\nVmHWM:\t  234567 kB\nVmRSS:\t  123456 kB\nThreads:\t12\n";
        assert_eq!(
            parse_proc_status_rss(status),
            Some((123_456, Some(234_567)))
        );
        assert_eq!(
            parse_proc_status_rss("VmRSS:\t  4242 kB\n"),
            Some((4242, None))
        );
        assert_eq!(parse_proc_status_rss("Name:\trchamber\n"), None);
        assert_eq!(parse_ps_rss(" 123456\n"), Some(123_456));
        assert_eq!(parse_ps_rss("123456 789\n"), Some(123_456));
        assert_eq!(parse_ps_rss(""), None);
        assert_eq!(parse_ps_rss("not-a-number\n"), None);
        assert_eq!(
            parse_tasklist_rss_kb("\"rchamber.exe\",\"4321\",\"Console\",\"1\",\"24,560 K\"\r\n"),
            Some(24_560)
        );
        assert_eq!(
            parse_tasklist_rss_kb(
                "INFO: No tasks are running which match the specified criteria.\r\n"
            ),
            None
        );
        assert_eq!(parse_tasklist_rss_kb(""), None);
        if let Some(snapshot) = sample_rss() {
            assert!(snapshot.rss_kb > 0);
        }
    }

    #[test]
    fn probe_config_reads_env_lookup_and_defaults() {
        assert!(ProbeConfig::from_lookup(|_| None).is_none());
        assert!(!probe_active_for(|_| None));
        assert_eq!(Scenario::parse("idle"), Scenario::Idle);
        assert_eq!(Scenario::parse("transcript-500"), Scenario::Transcript(500));
        assert_eq!(
            Scenario::parse("transcript-2000"),
            Scenario::Transcript(2000)
        );
        assert_eq!(Scenario::parse("bogus"), Scenario::Idle);
        assert_eq!(Scenario::parse("transcript-0"), Scenario::Idle);
        assert_eq!(Scenario::Transcript(2000).label(), "transcript-2000");
        assert_eq!(Scenario::Idle.label(), "idle");

        let lookup = |key: &str| match key {
            "RCHAMBER_PERF_REPORT" => Some("out/report.json".to_string()),
            "RCHAMBER_PERF_SCENARIO" => Some("transcript-500".to_string()),
            _ => None,
        };
        let config = ProbeConfig::from_lookup(lookup).unwrap();
        assert_eq!(config.report_path, PathBuf::from("out/report.json"));
        assert_eq!(config.scenario, Scenario::Transcript(500));
        assert_eq!(config.frames, DEFAULT_PROBE_FRAMES);

        let with_frames = |value: &str| {
            let value = value.to_string();
            ProbeConfig::from_lookup(move |key| match key {
                "RCHAMBER_PERF_REPORT" => Some("r.json".to_string()),
                "RCHAMBER_PERF_FRAMES" => Some(value.clone()),
                _ => None,
            })
        };
        assert_eq!(with_frames("45").unwrap().frames, 45);
        assert_eq!(with_frames("0").unwrap().frames, DEFAULT_PROBE_FRAMES);
        assert_eq!(with_frames("999999").unwrap().frames, MAX_PROBE_FRAMES);
        assert_eq!(with_frames("abc").unwrap().frames, DEFAULT_PROBE_FRAMES);

        assert!(
            ProbeConfig::from_lookup(
                |key| (key == "RCHAMBER_PERF_REPORT").then(|| "   ".to_string())
            )
            .is_none()
        );
    }

    #[test]
    fn unset_env_makes_probe_hooks_noops() {
        assert!(!probe_active_for(|_| None));
        assert!(ProbeConfig::from_lookup(|_| None).is_none());
        assert!(lock_state().is_none());
        mark_process_start();
        mark_process_start();
    }

    #[test]
    fn app_report_json_has_expected_shape() {
        let mut state = ProbeState::new(ProbeConfig {
            report_path: PathBuf::from("report.json"),
            scenario: Scenario::Transcript(12),
            frames: 120,
        });
        state.checkpoints.push(Checkpoint {
            name: "settings_loaded".to_string(),
            at_ms: 4.0,
            since_startup_ms: Some(1.0),
        });
        state.startup_end_ms = Some(20.0);
        state.startup_total_ms = Some(18.0);
        state.first_frame_ms = Some(25.0);
        state.connected_ms = Some(30.0);
        state.frame_samples_ms = vec![1.0, 2.0, 3.0, 4.0, 100.0];
        state.total_frames = 6;
        state.fixture_hash = "fnv1a64:0123456789abcdef".to_string();
        state.fixture_messages = 12;
        state.rss.after_startup_kb = Some(1000);
        let report = state.report();
        let value = serde_json::to_value(&report).unwrap();
        assert_eq!(value["version"], APP_REPORT_VERSION);
        assert_eq!(value["os"], std::env::consts::OS);
        assert_eq!(value["arch"], std::env::consts::ARCH);
        assert_eq!(value["scenario"], "transcript-12");
        assert_eq!(value["fixture_hash"], "fnv1a64:0123456789abcdef");
        assert_eq!(
            value["startup"]["checkpoints"][0]["name"],
            "settings_loaded"
        );
        assert_eq!(value["frames"]["p50_ms"], 3.0);
        assert_eq!(value["frames"]["p95_ms"], 100.0);
        assert_eq!(value["frames"]["max_ms"], 100.0);
        assert_eq!(value["rss"]["after_startup_kb"], 1000);
        assert!(
            value["caveats"]
                .as_array()
                .is_some_and(|caveats| !caveats.is_empty())
        );
        let decoded: AppPerfReport = serde_json::from_value(value).unwrap();
        assert_eq!(decoded.version, APP_REPORT_VERSION);
        assert_eq!(decoded.frames.collected, 5);
        assert_eq!(decoded.startup.checkpoints.len(), 1);
    }

    #[test]
    fn budget_checks_enforce_limits_regressions_and_report_only() {
        let budget: PerfBudget = serde_json::from_str(
            r#"{
                "version": "rchamber.perf.budget.v1",
                "regression_factor": 1.3,
                "headless": {
                    "fast_ms": { "baseline_ms": 10.0, "limit_ms": 100.0 },
                    "slow_ms": { "baseline_ms": 10.0, "limit_ms": 100.0 },
                    "capped_ms": { "baseline_ms": 10.0, "limit_ms": 12.0 },
                    "info_ms": { "baseline_ms": 1.0, "limit_ms": 1.0, "report_only": true }
                }
            }"#,
        )
        .unwrap();
        let mut metrics = BTreeMap::new();
        metrics.insert(
            "fast_ms".to_string(),
            MetricReport::new("ms", &[10.0, 10.0]),
        );
        metrics.insert(
            "slow_ms".to_string(),
            MetricReport::new("ms", &[14.0, 14.0]),
        );
        metrics.insert(
            "capped_ms".to_string(),
            MetricReport::new("ms", &[11.0, 11.0]),
        );
        metrics.insert("info_ms".to_string(), MetricReport::new("ms", &[5.0, 5.0]));
        let checks = evaluate_budget(&metrics, &budget);
        assert!(find_check(&checks, "fast_ms").ok);
        let slow = find_check(&checks, "slow_ms");
        assert!(!slow.ok);
        assert_eq!(slow.regression_ok, Some(false));
        assert_eq!(slow.limit_ok, Some(true));
        assert!(find_check(&checks, "capped_ms").ok);
        let info = find_check(&checks, "info_ms");
        assert!(info.ok);
        assert!(info.note.starts_with("report only"));
        let missing = evaluate_budget(&BTreeMap::new(), &budget);
        assert!(missing.iter().all(|check| !check.ok));
    }

    #[test]
    fn app_gate_checks_memory_ceilings_and_keeps_timing_report_only() {
        let budget: PerfBudget = serde_json::from_str(
            r#"{
                "version": "rchamber.perf.budget.v1",
                "app": {
                    "rss_limit_kb": {
                        "idle": {
                            "after_startup_kb": 500000,
                            "after_first_frame_kb": 500000,
                            "at_end_kb": 600000,
                            "peak_kb": 700000
                        }
                    },
                    "report_only_ms": {
                        "idle": {
                            "startup_total_ms": 1.0,
                            "first_frame_ms": 1.0,
                            "p95_frame_ms": 1.0,
                            "max_frame_ms": 1.0
                        }
                    }
                }
            }"#,
        )
        .unwrap();
        let report = sample_app_report("idle");
        let row = evaluate_app_gate(&report, &budget);
        assert!(row.memory_ok);
        assert_eq!(row.memory_checks.len(), 4);
        assert_eq!(row.timing_within_report_limits, Some(false));

        let mut heavy = report.clone();
        heavy.rss.at_end_kb = Some(700_000);
        let row = evaluate_app_gate(&heavy, &budget);
        assert!(!row.memory_ok);
        assert!(
            row.memory_checks
                .iter()
                .any(|check| check.field == "at_end_kb" && !check.ok)
        );

        let mut missing_sample = report.clone();
        missing_sample.rss.after_startup_kb = None;
        assert!(!evaluate_app_gate(&missing_sample, &budget).memory_ok);

        let mut unknown = report.clone();
        unknown.scenario = "transcript-9999".to_string();
        assert!(!evaluate_app_gate(&unknown, &budget).memory_ok);
    }
}
