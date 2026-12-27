//! Gates in-app performance probe reports against memory ceilings and renders
//! a Markdown table (for `$GITHUB_STEP_SUMMARY`).
//!
//! Usage:
//!   cargo run --release -p rchamber-ui --example perf_gate -- \
//!     --budget docs/perf/baseline-linux.json \
//!     --report perf-app-idle.json --report perf-app-transcript-500.json \
//!     [--summary summary.md]

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;

use rchamber_ui::perf::{AppGateRow, AppPerfReport, PerfBudget, evaluate_app_gate};

struct Args {
    budget: Option<PathBuf>,
    reports: Vec<PathBuf>,
    summary: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        budget: None,
        reports: Vec::new(),
        summary: None,
    };
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        let mut value = |flag: &str| -> Result<PathBuf, String> {
            iter.next()
                .map(PathBuf::from)
                .ok_or_else(|| format!("{flag} needs a path"))
        };
        match arg.as_str() {
            "--budget" => args.budget = Some(value("--budget")?),
            "--report" => args.reports.push(value("--report")?),
            "--summary" => args.summary = Some(value("--summary")?),
            "--help" | "-h" => {
                println!(
                    "usage: perf_gate --budget <budget.json> --report <app-report.json> [--report ...] [--summary <file.md>]"
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    if args.budget.is_none() {
        return Err("--budget <budget.json> is required".to_string());
    }
    if args.reports.is_empty() {
        return Err("at least one --report <app-report.json> is required".to_string());
    }
    Ok(args)
}

fn format_ms(value: Option<f64>) -> String {
    value
        .map(|ms| format!("{ms:.1}"))
        .unwrap_or_else(|| "n/a".to_string())
}

fn format_mb(value: Option<u64>) -> String {
    value
        .map(|kb| format!("{:.1}", kb as f64 / 1024.0))
        .unwrap_or_else(|| "n/a".to_string())
}

fn mb_label(value: Option<u64>) -> String {
    value
        .map(|kb| format!("{:.1}MB", kb as f64 / 1024.0))
        .unwrap_or_else(|| "n/a".to_string())
}

fn timing_cell(row: &AppGateRow) -> &'static str {
    match row.timing_within_report_limits {
        None => "n/a",
        Some(true) => "within report bounds",
        Some(false) => "over report bounds (report-only)",
    }
}

fn markdown_table(rows: &[(PathBuf, AppGateRow)]) -> String {
    let mut out = String::new();
    out.push_str(
        "| OS | Scenario | Startup ms | First frame ms | Connected ms | Frame p50 ms | Frame p95 ms | Frame max ms | RSS startup MB | RSS first frame MB | RSS end MB | Peak MB | Memory gate | Timing (report-only) |\n",
    );
    out.push_str(
        "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- | --- |\n",
    );
    for (_, row) in rows {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {:.1} | {:.1} | {:.1} | {} | {} | {} | {} | {} | {} |\n",
            row.os,
            row.scenario,
            format_ms(row.startup_total_ms),
            format_ms(row.first_frame_ms),
            format_ms(row.connected_ms),
            row.frame_p50_ms,
            row.frame_p95_ms,
            row.frame_max_ms,
            format_mb(row.rss_after_startup_kb),
            format_mb(row.rss_after_first_frame_kb),
            format_mb(row.rss_at_end_kb),
            format_mb(row.rss_peak_kb),
            if row.memory_ok { "pass" } else { "FAIL" },
            timing_cell(row),
        ));
    }
    out
}

fn print_human(rows: &[(PathBuf, AppGateRow)]) {
    for (path, row) in rows {
        println!(
            "{}: {} {} / {}  startup={}ms first_frame={}ms connected={}ms frame p50={:.1} p95={:.1} max={:.1}ms",
            path.display(),
            row.os,
            row.arch,
            row.scenario,
            format_ms(row.startup_total_ms),
            format_ms(row.first_frame_ms),
            format_ms(row.connected_ms),
            row.frame_p50_ms,
            row.frame_p95_ms,
            row.frame_max_ms,
        );
        println!(
            "  rss: startup={} first_frame={} end={} peak={}  memory_gate={}  timing_report_only={}",
            mb_label(row.rss_after_startup_kb),
            mb_label(row.rss_after_first_frame_kb),
            mb_label(row.rss_at_end_kb),
            mb_label(row.rss_peak_kb),
            if row.memory_ok { "pass" } else { "FAIL" },
            timing_cell(row),
        );
        for check in &row.memory_checks {
            if !check.ok {
                println!(
                    "  FAIL memory {}: actual={:?} limit={}KB",
                    check.field, check.actual_kb, check.limit_kb
                );
            }
        }
    }
}

fn run() -> Result<bool, String> {
    let args = parse_args()?;
    let budget_path = args.budget.as_ref().expect("budget required");
    let budget_text = std::fs::read_to_string(budget_path)
        .map_err(|error| format!("cannot read --budget {}: {error}", budget_path.display()))?;
    let budget: PerfBudget = serde_json::from_str(&budget_text)
        .map_err(|error| format!("invalid budget JSON {}: {error}", budget_path.display()))?;
    if !budget.version.is_empty() && budget.version != rchamber_ui::perf::BUDGET_VERSION {
        return Err(format!(
            "unsupported budget version {:?} in {} (expected {:?})",
            budget.version,
            budget_path.display(),
            rchamber_ui::perf::BUDGET_VERSION
        ));
    }

    let mut rows = Vec::with_capacity(args.reports.len());
    for path in &args.reports {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("cannot read --report {}: {error}", path.display()))?;
        let report: AppPerfReport = serde_json::from_str(&text)
            .map_err(|error| format!("invalid app report JSON {}: {error}", path.display()))?;
        if report.version != rchamber_ui::perf::APP_REPORT_VERSION {
            return Err(format!(
                "unsupported app report version {:?} in {} (expected {:?})",
                report.version,
                path.display(),
                rchamber_ui::perf::APP_REPORT_VERSION
            ));
        }
        let row = evaluate_app_gate(&report, &budget);
        rows.push((path.clone(), row));
    }

    print_human(&rows);
    let table = markdown_table(&rows);
    match &args.summary {
        Some(path) => {
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .map_err(|error| format!("cannot open --summary {}: {error}", path.display()))?;
            writeln!(file, "\n### Performance app probe\n\n{table}")
                .map_err(|error| format!("cannot write --summary {}: {error}", path.display()))?;
        }
        None => println!("\n{table}"),
    }

    let ok = rows.iter().all(|(_, row)| row.memory_ok);
    if !ok {
        eprintln!("perf_gate: memory ceiling breached");
    }
    Ok(ok)
}

fn main() {
    match run() {
        Ok(true) => {}
        Ok(false) => std::process::exit(1),
        Err(error) => {
            eprintln!("perf_gate: {error}");
            std::process::exit(2);
        }
    }
}
