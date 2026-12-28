#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use args::Command;
use rchamber_ui::RustChamber;
use rchamber_ui::transfer::{
    CliExportRequest, CliImportOutcome, CliImportRequest, ExportOptions, ImportOptions, ImportPlan,
    PlanAction,
};
use tracing_subscriber::EnvFilter;

mod args;
mod instance;
mod platform;

/// Tees formatted log lines to stderr and to the bounded in-process buffer
/// that feeds "Copy diagnostics" in Settings → About.
struct DiagnosticsLogWriter;

struct DiagnosticsLineWriter {
    pending: Vec<u8>,
}

impl std::io::Write for DiagnosticsLineWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = std::io::Write::write_all(&mut std::io::stderr(), buf);
        self.pending.extend_from_slice(buf);
        while let Some(position) = self.pending.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=position).collect();
            let text = String::from_utf8_lossy(&line);
            rchamber_ui::diagnostics::push_log_line(&text);
        }
        // Bound a pathological write without a newline.
        if self.pending.len() > 16 * 1024 {
            let text = String::from_utf8_lossy(&self.pending).to_string();
            rchamber_ui::diagnostics::push_log_line(&text);
            self.pending.clear();
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        std::io::Write::flush(&mut std::io::stderr())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for DiagnosticsLogWriter {
    type Writer = DiagnosticsLineWriter;

    fn make_writer(&'a self) -> Self::Writer {
        DiagnosticsLineWriter {
            pending: Vec::new(),
        }
    }
}

fn main() -> eframe::Result<()> {
    rchamber_ui::perf::mark_process_start();
    let raw_args: Vec<String> = std::env::args().collect();
    if raw_args.iter().any(|arg| arg == rchamber_ext::WORKER_FLAG) {
        std::process::exit(rchamber_ext::serve_stdio());
    }
    let parsed = args::parse(raw_args.get(1..).unwrap_or(&[]));
    let cli = matches!(
        parsed,
        Ok(Command::Version
            | Command::Help
            | Command::ExtCheck(_)
            | Command::Import(_)
            | Command::Export(_)
            | Command::Audit(_)
            | Command::CredentialHelper(_))
    );
    if cli {
        #[cfg(windows)]
        attach_parent_console();
    }
    let launch = match parsed {
        Ok(Command::Version) => {
            println!("RustChamber {}", app_version());
            return Ok(());
        }
        Ok(Command::Help) => {
            print!("{}", args::HELP);
            return Ok(());
        }
        Ok(Command::ExtCheck(path)) => {
            run_ext_check(&path);
            return Ok(());
        }
        Ok(Command::Import(import)) => {
            // Headless: never initializes tracing, single-instance, or eframe.
            let code = run_import(&import);
            if code != 0 {
                std::process::exit(code);
            }
            return Ok(());
        }
        Ok(Command::Export(export)) => {
            // Headless: never initializes tracing, single-instance, or eframe.
            let code = run_export(&export);
            if code != 0 {
                std::process::exit(code);
            }
            return Ok(());
        }
        Ok(Command::Audit(audit)) => {
            // Headless: never initializes tracing, single-instance, or eframe.
            let code = run_audit(&audit);
            if code != 0 {
                std::process::exit(code);
            }
            return Ok(());
        }
        Ok(Command::CredentialHelper(action)) => {
            // Headless: Git invokes this as a credential helper. The token is
            // read from or written to the OS keychain and never logged.
            let code = run_credential_helper_cli(&action);
            if code != 0 {
                std::process::exit(code);
            }
            return Ok(());
        }
        Ok(Command::Launch(launch)) => launch,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };

    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| {
            EnvFilter::new(
                "warn,rchamber=debug,rchamber_app=debug,rchamber_ui=debug,rchamber_api=debug",
            )
        }))
        .with_target(false)
        .compact()
        .with_writer(DiagnosticsLogWriter)
        .init();

    let screenshot = std::env::var_os("RCHAMBER_SCREENSHOT").is_some();
    let single_instance = !launch.new_instance
        && !screenshot
        && std::env::var_os("RCHAMBER_NO_SINGLE_INSTANCE").is_none();
    let mut instance_server = None;
    if single_instance && let Some(dir) = instance::config_dir() {
        match instance::claim_or_forward(&dir, &launch) {
            Ok(instance::PrimaryOutcome::Forwarded) => return Ok(()),
            Ok(instance::PrimaryOutcome::WorkspaceConflict) => {
                eprintln!(
                    "RustChamber is already running. Add --new-instance to open another window with --workspace."
                );
                std::process::exit(2);
            }
            Ok(instance::PrimaryOutcome::Primary(server)) => {
                tracing::debug!(port = server.port(), "single-instance listener started");
                instance_server = Some(server);
            }
            Err(error) => {
                tracing::warn!(%error, "single-instance listener unavailable; continuing without it");
            }
        }
    }
    if let Some(workspace) = launch.workspace.clone() {
        rchamber_ui::os_integration::set_launch_workspace(workspace);
    }
    for link in launch.links_with_session() {
        rchamber_ui::os_integration::enqueue_link(link);
    }
    if launch.quick_chat {
        rchamber_ui::os_integration::request_quick_chat();
    }
    if launch.quake {
        rchamber_ui::os_integration::request_quake_toggle();
    }

    platform::apply_scale_override();
    let mut size = [1320.0, 860.0];
    if let Ok(value) = std::env::var("RCHAMBER_WINDOW")
        && let Some((width, height)) = value.split_once('x')
        && let (Ok(width), Ok(height)) = (width.parse(), height.parse())
    {
        size = [width, height];
    }
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("RustChamber")
        .with_icon(rchamber_ui::app_icon::app_icon())
        .with_inner_size(size)
        .with_min_inner_size([900.0, 600.0])
        .with_app_id("dev.rustchamber.RustChamber");
    if cfg!(target_os = "macos") {
        viewport = viewport
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false);
    }
    if screenshot {
        viewport = viewport
            .with_position([-12000.0, -12000.0])
            .with_active(false)
            .with_taskbar(false);
    }
    let options = eframe::NativeOptions {
        viewport,
        persist_window: !screenshot,
        ..Default::default()
    };

    let result = eframe::run_native(
        "RustChamber",
        options,
        Box::new(|cc| Ok(Box::new(RustChamber::new(cc)))),
    );
    // Dropping the listener removes instance.json only if it still belongs to
    // this process.
    drop(instance_server);
    result
}

fn run_credential_helper_cli(action: &str) -> i32 {
    use std::io::{Read, Write};
    let mut input = String::new();
    let _ = std::io::stdin().lock().read_to_string(&mut input);
    let store = rchamber_app::vault::keychain_store();
    let (code, stdout, stderr) =
        rchamber_app::github::run_credential_helper(&[action.to_string()], &input, store);
    if !stdout.is_empty() {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(stdout.as_bytes());
        let _ = out.flush();
    }
    if !stderr.is_empty() {
        let mut err = std::io::stderr().lock();
        let _ = err.write_all(stderr.as_bytes());
        let _ = err.write_all(b"\n");
    }
    code
}

fn run_ext_check(path: &str) {
    match rchamber_ext::check_package(&rchamber_ext::expand_home(std::path::Path::new(path))) {
        Ok(report) => {
            println!("{} {} ({})", report.name, report.version, report.id);
            if report.capabilities.is_empty() {
                println!("permissions: none");
            } else {
                println!("permissions: {}", report.capabilities.join(", "));
            }
            if report.methods.is_empty() {
                println!("methods: none");
            } else {
                println!("methods: {}", report.methods.join(", "));
            }
            for warning in report.warnings {
                println!("warning: {warning}");
            }
            println!("ready");
        }
        Err(error) => {
            eprintln!("invalid extension: {error}");
            std::process::exit(1);
        }
    }
}

fn run_import(args: &args::ImportArgs) -> i32 {
    let Some(config_root) = rchamber_ui::transfer::default_config_root() else {
        return cli_error(args.json, "Could not locate the RustChamber config folder.");
    };
    let source = std::path::PathBuf::from(&args.path);
    let options = ImportOptions {
        replace_appearance: args.replace,
        include_drafts: args.include_drafts,
        copy_snippets: args.copy_snippets,
        keep_missing_paths: args.keep_missing,
    };
    let request = CliImportRequest {
        source: &source,
        apply: args.apply,
        options,
        config_root: &config_root,
        snippets_dir: None,
    };
    match rchamber_ui::transfer::cli_import(&request) {
        Ok(outcome) => {
            if args.json {
                print_import_json(&outcome);
            } else {
                print_import_text(&outcome);
            }
            0
        }
        Err(error) => cli_error(args.json, &error),
    }
}

fn run_export(args: &args::ExportArgs) -> i32 {
    let Some(config_root) = rchamber_ui::transfer::default_config_root() else {
        return cli_error(args.json, "Could not locate the RustChamber config folder.");
    };
    let destination = std::path::PathBuf::from(&args.dir);
    let request = CliExportRequest {
        destination: &destination,
        config_root: &config_root,
        options: ExportOptions::default(),
        snippets_dir: None,
    };
    match rchamber_ui::transfer::cli_export(&request) {
        Ok(outcome) => {
            if args.json {
                print_json(&serde_json::json!({
                    "mode": "export",
                    "exported": true,
                    "dir": outcome.dir.display().to_string(),
                    "manifest": &outcome.manifest,
                    "report": &outcome.report,
                    "warnings": &outcome.warnings,
                }));
            } else {
                println!("Exported RustChamber bundle to {}", outcome.dir.display());
                println!(
                    "  {} project(s), {} folder(s), {} connection(s), {} snippet(s), {} draft(s); {} password(s) stripped.",
                    outcome.report.projects,
                    outcome.report.folders,
                    outcome.report.connections,
                    outcome.report.snippets,
                    outcome.report.drafts,
                    outcome.report.passwords_removed
                );
                println!("  Files: {}", outcome.manifest.files.join(", "));
                for warning in &outcome.warnings {
                    println!("  Note: {warning}");
                }
                println!(
                    "  Passwords, legacy server settings, the workspace path, and extensions are excluded."
                );
            }
            0
        }
        Err(error) => cli_error(args.json, &error),
    }
}

fn run_audit(command: &args::AuditCommand) -> i32 {
    let Some(dir) = rchamber_trust::default_audit_dir() else {
        eprintln!("Could not locate the RustChamber config folder for audit logs.");
        return 1;
    };
    run_audit_in(&dir, command)
}

fn run_audit_in(dir: &std::path::Path, command: &args::AuditCommand) -> i32 {
    match command {
        args::AuditCommand::Path => {
            println!("{}", dir.display());
            0
        }
        args::AuditCommand::Verify { json } => {
            let verify = rchamber_trust::verify_chain(dir);
            if *json {
                print_json(&serde_json::json!({
                    "ok": verify.ok,
                    "entries": verify.entries,
                    "broken_at": verify.broken_at,
                    "reason": verify.reason,
                    "dir": dir.display().to_string(),
                }));
            } else if verify.ok {
                let noun = if verify.entries == 1 {
                    "entry"
                } else {
                    "entries"
                };
                println!("Audit log verified: {} {noun}.", verify.entries);
                println!("Dir: {}", dir.display());
            } else {
                println!("{}", verify.summary());
                println!("Dir: {}", dir.display());
            }
            if verify.ok { 0 } else { 1 }
        }
    }
}

fn cli_error(json: bool, message: &str) -> i32 {
    if json {
        match serde_json::to_string_pretty(&serde_json::json!({ "error": message })) {
            Ok(text) => println!("{text}"),
            Err(error) => eprintln!("Could not serialize the error as JSON: {error}"),
        }
    }
    eprintln!("Error: {message}");
    1
}

fn print_json(value: &serde_json::Value) {
    match serde_json::to_string_pretty(value) {
        Ok(text) => println!("{text}"),
        Err(error) => eprintln!("Could not serialize JSON output: {error}"),
    }
}

fn plan_items_json(plan: &ImportPlan) -> Vec<serde_json::Value> {
    plan.items
        .iter()
        .map(|item| {
            let (action, reason) = match &item.action {
                PlanAction::Add => ("add", None),
                PlanAction::Replace => ("replace", None),
                PlanAction::Skip(reason) => ("skip", Some(reason.as_str())),
            };
            serde_json::json!({
                "group": item.group,
                "label": item.label,
                "action": action,
                "reason": reason,
            })
        })
        .collect()
}

fn options_json(options: &ImportOptions) -> serde_json::Value {
    serde_json::json!({
        "replace_appearance": options.replace_appearance,
        "include_drafts": options.include_drafts,
        "copy_snippets": options.copy_snippets,
        "keep_missing_paths": options.keep_missing_paths,
    })
}

fn print_import_json(outcome: &CliImportOutcome) {
    let plan = outcome.plan();
    let value = match outcome.outcome() {
        None => serde_json::json!({
            "mode": "plan",
            "applied": false,
            "source": plan.source_folder.display().to_string(),
            "detected": plan.detected.export_name(),
            "source_kind": plan.detected.label(),
            "has_changes": plan.has_changes(),
            "options": options_json(&plan.options),
            "counts": {
                "add": plan.additions(),
                "replace": plan.replacements(),
                "skip": plan.skips(),
            },
            "items": plan_items_json(plan),
            "warnings": &plan.warnings,
        }),
        Some(apply) => serde_json::json!({
            "mode": "apply",
            "applied": true,
            "source": plan.source_folder.display().to_string(),
            "detected": plan.detected.export_name(),
            "source_kind": plan.detected.label(),
            "changed": apply.report.changed,
            "added": apply.report.added,
            "replaced": apply.report.replaced,
            "skipped": apply.report.skipped,
            "has_changes": plan.has_changes(),
            "options": options_json(&plan.options),
            "items": plan_items_json(plan),
            "warnings": &apply.report.warnings,
            "backup": apply.backup_dir.as_ref().map(|path| path.display().to_string()),
            "message": &apply.message,
            "files_written": &apply.report.files_written,
            "snippets_copied": &apply.report.snippets_copied,
            "snippets_skipped": &apply.report.snippets_skipped,
        }),
    };
    print_json(&value);
}

fn print_import_text(outcome: &CliImportOutcome) {
    match outcome {
        CliImportOutcome::Plan(plan) => {
            println!(
                "Import plan for {} ({})",
                plan.source_folder.display(),
                plan.detected.label()
            );
            if plan.items.is_empty() {
                println!("  (no items)");
            }
            for item in &plan.items {
                match &item.action {
                    PlanAction::Add => println!("  Add      [{}] {}", item.group, item.label),
                    PlanAction::Replace => println!("  Replace  [{}] {}", item.group, item.label),
                    PlanAction::Skip(reason) => {
                        println!("  Skip     [{}] {} ({})", item.group, item.label, reason);
                    }
                }
            }
            if !plan.warnings.is_empty() {
                println!("Warnings:");
                for warning in &plan.warnings {
                    println!("  - {warning}");
                }
            }
            let next = if plan.has_changes() {
                "Dry run: no files were written. Re-run with --apply to import (a backup is created first)."
            } else {
                "Nothing to import."
            };
            println!(
                "Summary: {} add, {} replace, {} skip. {next}",
                plan.additions(),
                plan.replacements(),
                plan.skips()
            );
        }
        CliImportOutcome::Applied { plan, outcome } => {
            println!("{}", outcome.message);
            if let Some(backup) = &outcome.backup_dir {
                println!("Backup: {}", backup.display());
            }
            if !outcome.report.files_written.is_empty() {
                println!("Files written: {}", outcome.report.files_written.join(", "));
            }
            if !outcome.report.warnings.is_empty() {
                println!("Notes:");
                for warning in &outcome.report.warnings {
                    println!("  - {warning}");
                }
            }
            println!(
                "Source: {} ({})",
                plan.source_folder.display(),
                plan.detected.label()
            );
        }
    }
}

fn app_version() -> &'static str {
    option_env!("RCHAMBER_VERSION")
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(env!("CARGO_PKG_VERSION"))
}

#[cfg(windows)]
fn attach_parent_console() {
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6;
    const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
    const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4;
    const INVALID_HANDLE_VALUE: isize = -1;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            security: *mut std::ffi::c_void,
            creation: u32,
            flags: u32,
            template: isize,
        ) -> isize;
        fn GetStdHandle(which: u32) -> isize;
        fn SetStdHandle(which: u32, handle: isize) -> i32;
    }

    let valid = |handle: isize| handle != 0 && handle != INVALID_HANDLE_VALUE;
    let open_console = |name: &str, access: u32| -> isize {
        let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `name` is a NUL-terminated UTF-16 string that outlives the call.
        unsafe {
            CreateFileW(
                name.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                0,
                0,
            )
        }
    };
    // AttachConsole does not reliably leave this process's standard handles
    // alone. Without valid handles bound to CONOUT$, `rchamber --version` and
    // `rchamber ext check` print nothing in a release build (which uses the
    // windows subsystem). Piped or redirected streams keep their handle.
    unsafe {
        let stdin = GetStdHandle(STD_INPUT_HANDLE);
        let stdout = GetStdHandle(STD_OUTPUT_HANDLE);
        let stderr = GetStdHandle(STD_ERROR_HANDLE);
        let stdin_missing = !valid(stdin);
        let stdout_missing = !valid(stdout);
        let stderr_missing = !valid(stderr);
        if !(stdin_missing || stdout_missing || stderr_missing) {
            return;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return;
        }
        if !stdin_missing {
            SetStdHandle(STD_INPUT_HANDLE, stdin);
        }
        if !stdout_missing {
            SetStdHandle(STD_OUTPUT_HANDLE, stdout);
        }
        if !stderr_missing {
            SetStdHandle(STD_ERROR_HANDLE, stderr);
        }
        if stdout_missing || stderr_missing {
            let output = open_console("CONOUT$", GENERIC_READ | GENERIC_WRITE);
            if valid(output) {
                if stdout_missing {
                    SetStdHandle(STD_OUTPUT_HANDLE, output);
                }
                if stderr_missing {
                    SetStdHandle(STD_ERROR_HANDLE, output);
                }
            }
        }
        if stdin_missing {
            let input = open_console("CONIN$", GENERIC_READ | GENERIC_WRITE);
            if valid(input) {
                SetStdHandle(STD_INPUT_HANDLE, input);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_verify_exit_codes_follow_the_chain_state() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            run_audit_in(dir.path(), &args::AuditCommand::Verify { json: true }),
            0,
            "an empty audit directory verifies"
        );
        assert_eq!(run_audit_in(dir.path(), &args::AuditCommand::Path), 0);
        let log = rchamber_trust::AuditLog::new(dir.path());
        log.append(rchamber_trust::AuditEntry::new(
            "test", "agent", "hello", "allowed",
        ))
        .unwrap();
        assert_eq!(
            run_audit_in(dir.path(), &args::AuditCommand::Verify { json: false }),
            0
        );
        let record = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("audit-"))
                    && path
                        .extension()
                        .is_some_and(|extension| extension == "jsonl")
            })
            .expect("audit month file");
        let text = std::fs::read_to_string(&record).unwrap();
        std::fs::write(&record, &text[..text.len() / 2]).unwrap();
        assert_eq!(
            run_audit_in(dir.path(), &args::AuditCommand::Verify { json: true }),
            1,
            "a truncated record breaks the chain"
        );
    }
}
