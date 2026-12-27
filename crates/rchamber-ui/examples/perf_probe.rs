//! Headless performance harness for RustChamber.
//!
//! Runs deterministic, windowless egui layout workloads with
//! `egui::Context::run_ui`, times `AppModel::apply` on synthetic backend
//! events, measures synthetic settings/workspace JSON parsing, optionally
//! enforces `docs/perf/baseline-linux.json`, and writes a JSON report.
//!
//! Usage:
//!   cargo run --release -p rchamber-ui --example perf_probe -- \
//!     --json perf-headless.json --budget docs/perf/baseline-linux.json \
//!     [--markdown path/to/corpus.md]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

use eframe::egui;
use rchamber_app::workspace::SessionFolder;
use rchamber_app::{AppModel, Chat, ProjectEntry, WorkspaceStore};
use rchamber_ui::markdown::Markdown;
use rchamber_ui::perf::{
    self, BudgetCheck, CorpusInfo, HEADLESS_CAVEATS, HEADLESS_REPORT_VERSION, HeadlessReport,
    MetricReport, PerfBudget,
};
use rchamber_ui::persist::Settings;
use rchamber_ui::theme::{self, Palette};

const SAMPLES: usize = 5;
const MODEL_APPLY_EVENTS: usize = 10_000;
const SETTINGS_PARSE_BATCH: usize = 200;
const WORKSPACE_PARSE_BATCH: usize = 50;
const CORPUS_64K: usize = 64 * 1024;
const CORPUS_1M: usize = 1024 * 1024;
const VIEWPORT: [f32; 2] = [1024.0, 768.0];
const COLUMN_WIDTH: f32 = 760.0;

struct Args {
    json: Option<PathBuf>,
    markdown: Option<PathBuf>,
    budget: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        json: None,
        markdown: None,
        budget: None,
    };
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        let mut value = |flag: &str| -> Result<PathBuf, String> {
            iter.next()
                .map(PathBuf::from)
                .ok_or_else(|| format!("{flag} needs a path"))
        };
        match arg.as_str() {
            "--json" => args.json = Some(value("--json")?),
            "--markdown" => args.markdown = Some(value("--markdown")?),
            "--budget" => args.budget = Some(value("--budget")?),
            "--help" | "-h" => {
                println!(
                    "usage: perf_probe [--json <report.json>] [--markdown <corpus.md>] [--budget <budget.json>]"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(args)
}

fn viewport_input() -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(VIEWPORT[0], VIEWPORT[1]),
        )),
        ..Default::default()
    }
}

fn run_markdown_frame(
    ctx: &egui::Context,
    md: &mut Markdown,
    palette: &Palette,
    corpus: &str,
) -> f64 {
    let started = Instant::now();
    let output = ctx.run_ui(viewport_input(), |ui| {
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(palette.bg))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(COLUMN_WIDTH);
                        md.show_at(ui, egui::Id::unique("perf-markdown"), corpus, palette);
                    });
            });
    });
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    output.drop_without_applying_deltas();
    elapsed_ms
}

fn measure_markdown(corpus: &str, samples: usize) -> (Vec<f64>, Vec<f64>) {
    let mut cold = Vec::with_capacity(samples);
    let mut warm = Vec::with_capacity(samples);
    for _ in 0..samples {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let palette = Palette::dark();
        theme::apply(&ctx, &palette);
        let mut md = Markdown::default();
        cold.push(run_markdown_frame(&ctx, &mut md, &palette, corpus));
        warm.push(run_markdown_frame(&ctx, &mut md, &palette, corpus));
    }
    (cold, warm)
}

fn measure_model_apply(samples: usize) -> Vec<f64> {
    let mut out = Vec::with_capacity(samples);
    for _ in 0..samples {
        let mut model = AppModel::default();
        let mut chat = Chat::new(perf::fixture_session());
        chat.loading = false;
        chat.busy = false;
        chat.messages.clear();
        model.active = Some(chat);
        model.sessions = vec![perf::fixture_session()];
        let events = perf::synthetic_backend_events(MODEL_APPLY_EVENTS);
        let started = Instant::now();
        for event in events {
            model.apply(std::hint::black_box(event));
        }
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        std::hint::black_box(&model);
        out.push(elapsed_ms);
    }
    out
}

fn settings_json() -> String {
    let keybindings = [
        ("palette", "Ctrl+P"),
        ("search", "Ctrl+F"),
        ("new_session", "Ctrl+N"),
        ("settings", "Ctrl+,"),
    ]
    .into_iter()
    .map(|(command, binding)| (command.to_string(), binding.to_string()))
    .collect();
    let settings = Settings {
        workspace: Some("/home/perf/rustchamber".to_string()),
        endpoint: Some("http://127.0.0.1:4096".to_string()),
        sidebar_width: 300.0,
        zone_width: 360.0,
        keybindings,
        ..Settings::default()
    };
    serde_json::to_string_pretty(&settings).expect("synthetic settings serialize")
}

fn workspace_json() -> String {
    let mut projects = Vec::with_capacity(64);
    let mut order = Vec::with_capacity(64);
    for index in 0..64 {
        let id = format!("prj_{index:02}");
        projects.push(ProjectEntry {
            id: id.clone(),
            canonical: format!("/home/perf/project-{index:02}"),
            name: format!("project-{index:02}"),
            name_override: None,
            color: None,
            hidden: false,
            added_at: 1_700_000_000_000.0 + index as f64 * 1000.0,
            server: None,
        });
        order.push(id);
    }
    let mut folders = Vec::with_capacity(8);
    let mut folder_sessions: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    for index in 0..8 {
        let id = format!("fld_{index}");
        folders.push(SessionFolder {
            id: id.clone(),
            project_id: format!("prj_{index:02}"),
            name: format!("Folder {index}"),
            collapsed: index % 2 == 0,
        });
        folder_sessions.insert(
            id,
            (0..16)
                .map(|slot| format!("ses_fld_{index}_{slot}"))
                .collect(),
        );
    }
    let new_session_drafts: std::collections::HashMap<String, String> = (0..32)
        .map(|index| {
            (
                format!("prj_{index:02}"),
                format!("draft text for workspace {index}"),
            )
        })
        .collect();
    let collapsed_projects: std::collections::HashSet<String> =
        std::iter::once("prj_03".to_string()).collect();
    let store = WorkspaceStore {
        projects,
        folders,
        folder_sessions,
        order,
        active_project_id: Some("prj_00".to_string()),
        new_session_drafts,
        collapsed_projects,
        ..WorkspaceStore::default()
    };
    serde_json::to_string_pretty(&store).expect("synthetic workspace serialize")
}

fn measure_parse_batch<T: serde::de::DeserializeOwned>(
    json: &str,
    batch: usize,
    samples: usize,
) -> Vec<f64> {
    let mut out = Vec::with_capacity(samples);
    for _ in 0..samples {
        let started = Instant::now();
        for _ in 0..batch {
            let parsed: T = serde_json::from_str(std::hint::black_box(json))
                .expect("generated perf fixture JSON must parse");
            std::hint::black_box(&parsed);
        }
        out.push(started.elapsed().as_secs_f64() * 1000.0 / batch as f64);
    }
    out
}

fn insert_corpus_metrics(
    metrics: &mut BTreeMap<String, MetricReport>,
    prefix: &str,
    cold: &[f64],
    warm: &[f64],
) {
    metrics.insert(format!("{prefix}_cold_ms"), MetricReport::new("ms", cold));
    metrics.insert(format!("{prefix}_warm_ms"), MetricReport::new("ms", warm));
}

fn print_summary(report: &HeadlessReport) {
    println!(
        "RustChamber headless perf ({} / {})  ok={}",
        report.os, report.arch, report.ok
    );
    for corpus in &report.corpora {
        println!(
            "  corpus {:<14} {:>9} bytes  {}",
            corpus.id, corpus.bytes, corpus.hash
        );
    }
    println!("metrics:");
    for (name, metric) in &report.metrics {
        println!(
            "  {:<28} median {:>10.3} {:<2}  min {:>8.3}  max {:>10.3}  mean {:>10.3}  n={}",
            name, metric.median, metric.unit, metric.min, metric.max, metric.mean, metric.count
        );
    }
    if !report.checks.is_empty() {
        println!("budget checks:");
        for check in &report.checks {
            print_check(check);
        }
    }
}

fn print_check(check: &BudgetCheck) {
    let status = if check.ok { "PASS" } else { "FAIL" };
    let baseline = check
        .baseline
        .map(|value| format!("{value:.3}"))
        .unwrap_or_else(|| "n/a".to_string());
    let limit = check
        .limit
        .map(|value| format!("{value:.3}"))
        .unwrap_or_else(|| "n/a".to_string());
    let note = if check.note.is_empty() {
        String::new()
    } else {
        format!("  ({})", check.note)
    };
    println!(
        "  {status} {:<28} actual {:>10.3}  baseline {:>10}  limit {:>10}{}",
        check.metric, check.actual, baseline, limit, note
    );
}

fn run() -> Result<bool, String> {
    let args = parse_args()?;
    let corpus_64k = perf::markdown_corpus(CORPUS_64K);
    let corpus_1m = perf::markdown_corpus(CORPUS_1M);

    let mut corpora = vec![
        CorpusInfo {
            id: "corpus_64k".to_string(),
            bytes: corpus_64k.len(),
            hash: perf::fnv1a_hex(corpus_64k.as_bytes()),
        },
        CorpusInfo {
            id: "corpus_1m".to_string(),
            bytes: corpus_1m.len(),
            hash: perf::fnv1a_hex(corpus_1m.as_bytes()),
        },
    ];

    let (cold_64k, warm_64k) = measure_markdown(&corpus_64k, SAMPLES);
    let (cold_1m, warm_1m) = measure_markdown(&corpus_1m, SAMPLES);

    let mut metrics = BTreeMap::new();
    insert_corpus_metrics(&mut metrics, "markdown_64k", &cold_64k, &warm_64k);
    insert_corpus_metrics(&mut metrics, "markdown_1m", &cold_1m, &warm_1m);

    if let Some(path) = &args.markdown {
        let file_corpus = std::fs::read_to_string(path)
            .map_err(|error| format!("cannot read --markdown {}: {error}", path.display()))?;
        let (cold_file, warm_file) = measure_markdown(&file_corpus, SAMPLES);
        corpora.push(CorpusInfo {
            id: "markdown_file".to_string(),
            bytes: file_corpus.len(),
            hash: perf::fnv1a_hex(file_corpus.as_bytes()),
        });
        insert_corpus_metrics(&mut metrics, "markdown_file", &cold_file, &warm_file);
    }

    let apply_samples = measure_model_apply(SAMPLES);
    metrics.insert(
        "model_apply_10k_ms".to_string(),
        MetricReport::new("ms", &apply_samples),
    );

    let settings = settings_json();
    let workspace = workspace_json();
    let settings_samples =
        measure_parse_batch::<Settings>(&settings, SETTINGS_PARSE_BATCH, SAMPLES);
    let workspace_samples =
        measure_parse_batch::<WorkspaceStore>(&workspace, WORKSPACE_PARSE_BATCH, SAMPLES);
    metrics.insert(
        "settings_parse_ms".to_string(),
        MetricReport::new("ms", &settings_samples),
    );
    metrics.insert(
        "workspace_parse_ms".to_string(),
        MetricReport::new("ms", &workspace_samples),
    );

    let checks = match &args.budget {
        Some(path) => {
            let text = std::fs::read_to_string(path)
                .map_err(|error| format!("cannot read --budget {}: {error}", path.display()))?;
            let budget: PerfBudget = serde_json::from_str(&text)
                .map_err(|error| format!("invalid budget JSON {}: {error}", path.display()))?;
            if !budget.version.is_empty() && budget.version != perf::BUDGET_VERSION {
                return Err(format!(
                    "unsupported budget version {:?} in {} (expected {:?})",
                    budget.version,
                    path.display(),
                    perf::BUDGET_VERSION
                ));
            }
            perf::evaluate_budget(&metrics, &budget)
        }
        None => Vec::new(),
    };
    let ok = checks.iter().all(|check| check.ok);
    let report = HeadlessReport {
        version: HEADLESS_REPORT_VERSION.to_string(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        corpora,
        metrics,
        checks,
        ok,
        caveats: HEADLESS_CAVEATS
            .iter()
            .map(|text| (*text).to_string())
            .collect(),
    };

    if let Some(path) = &args.json {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        }
        let json = serde_json::to_string_pretty(&report)
            .map_err(|error| format!("cannot serialize report: {error}"))?;
        std::fs::write(path, json)
            .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    }

    print_summary(&report);
    Ok(report.ok)
}

fn main() {
    match run() {
        Ok(true) => {}
        Ok(false) => std::process::exit(1),
        Err(error) => {
            eprintln!("perf_probe: {error}");
            std::process::exit(2);
        }
    }
}
