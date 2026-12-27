use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use rchamber_app::{ConnectionKind, ConnectionsStore, SavedConnection, WorkspaceStore};
use rchamber_ui::persist::Settings;

fn run(config_root: &Path, opencode_dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rchamber"))
        .args(args)
        .env("RCHAMBER_CONFIG_DIR", config_root)
        .env("OPENCODE_CONFIG_DIR", opencode_dir)
        .env_remove("RCHAMBER_SCREENSHOT")
        .env_remove("RCHAMBER_OPEN_SETTINGS")
        .env_remove("RCHAMBER_THEME")
        .env_remove("RCHAMBER_WORKSPACE")
        .env_remove("RCHAMBER_NO_SINGLE_INSTANCE")
        .env_remove("RCHAMBER_ZONE")
        .env_remove("RCHAMBER_SURFACE")
        .env_remove("RCHAMBER_OPEN_PALETTE")
        .output()
        .expect("rchamber binary should start")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn json_stdout(output: &Output) -> serde_json::Value {
    let text = stdout(output);
    serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("stdout should be pure JSON ({error}): {text:?}"))
}

fn write_json(path: &Path, value: &serde_json::Value) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, serde_json::to_string_pretty(value).unwrap()).unwrap();
}

fn read_tree(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return files;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            files.extend(read_tree(&path));
        } else if path.is_file() {
            files.push((
                path.clone(),
                std::fs::read_to_string(&path).unwrap_or_default(),
            ));
        }
    }
    files
}

fn assert_tree_lacks(dir: &Path, secret: &str) {
    for (path, text) in read_tree(dir) {
        assert!(
            !text.contains(secret),
            "{} leaked secret {secret}",
            path.display()
        );
    }
}

fn connection(endpoint: &str, password: Option<&str>) -> SavedConnection {
    SavedConnection {
        id: "conn:1".into(),
        name: "Prod".into(),
        kind: ConnectionKind::Endpoint,
        endpoint: endpoint.into(),
        ssh: String::new(),
        remote_directory: String::new(),
        password: password.map(str::to_string),
        created_at: 100.0,
        last_used: 200.0,
    }
}

#[test]
fn version_and_help_still_work_headlessly_and_document_import_export() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config/rustchamber");
    let opencode = temp.path().join("config/opencode");

    let output = run(&config, &opencode, &["--version"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("RustChamber "));
    assert!(!config.exists(), "version must not touch the config folder");

    let output = run(&config, &opencode, &["-V"]);
    assert!(output.status.success());
    assert!(stdout(&output).contains("RustChamber "));

    let output = run(&config, &opencode, &["--help"]);
    assert!(output.status.success());
    let help = stdout(&output);
    for needle in [
        "rchamber import <path>",
        "rchamber export <dir>",
        "--apply",
        "--replace",
        "--merge",
        "--include-drafts",
        "--copy-snippets",
        "--keep-missing",
        "--json",
        "rchamber ext check <folder>",
        "--open-session",
        "--workspace",
        "--summon",
        "--new-instance",
        "rchamber://session/<id>",
    ] {
        assert!(help.contains(needle), "help is missing {needle:?}:\n{help}");
    }
    assert!(!config.exists());
    assert!(!config.join("instance.json").exists());
}

#[test]
fn import_and_export_round_trip_runs_headless_without_single_instance() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project_dir = root.join("work/alpha");
    std::fs::create_dir_all(&project_dir).unwrap();

    // Source machine config.
    let config_a = root.join("source/rustchamber");
    let opencode_a = root.join("source/opencode");
    std::fs::create_dir_all(&config_a).unwrap();
    let settings = Settings {
        appearance: rchamber_ui::theme_store::ThemeSettings {
            dark_theme: "dracula-dark".into(),
            ..Default::default()
        },
        accent: Some("#335577".into()),
        sidebar_width: 300.0,
        draft_starters: vec!["command:deploy".into()],
        workspace: Some("C:\\old\\workspace".into()),
        endpoint: Some("http://127.0.0.1:9999".into()),
        password: Some("LEGACY_SETTINGS_SECRET".into()),
        ..Settings::default()
    };
    write_json(
        &config_a.join("settings.json"),
        &serde_json::to_value(&settings).unwrap(),
    );

    let mut workspace = WorkspaceStore::default();
    let alpha_id = workspace.add_local_project(&project_dir.to_string_lossy(), Some("Alpha"));
    let folder = workspace.create_folder(&alpha_id, "Inbox");
    workspace.assign_session(&folder, "ses_1");
    workspace
        .new_session_drafts
        .insert(alpha_id.clone(), "new session draft".into());
    workspace.mark_active_project(&alpha_id);
    write_json(
        &config_a.join("workspace.json"),
        &serde_json::to_value(&workspace).unwrap(),
    );

    let mut connections = ConnectionsStore::default();
    connections.connections.push(connection(
        "https://prod.example.com",
        Some("SPAWN_SECRET_PW"),
    ));
    connections.active = Some("conn:1".into());
    write_json(
        &config_a.join("connections.json"),
        &serde_json::to_value(&connections).unwrap(),
    );
    write_json(
        &config_a.join("drafts.json"),
        &serde_json::json!({"drafts": {"ses_1": "chat draft"}}),
    );
    let snippets_a = opencode_a.join("snippets");
    std::fs::create_dir_all(&snippets_a).unwrap();
    std::fs::write(
        snippets_a.join("release.md"),
        "---\naliases: [ship]\n---\nShip it",
    )
    .unwrap();

    // 1. Export with --json.
    let bundle = root.join("cli-bundle");
    let bundle_str = bundle.to_string_lossy().into_owned();
    let output = run(&config_a, &opencode_a, &["export", &bundle_str, "--json"]);
    assert!(
        output.status.success(),
        "export failed: {}\nstdout: {}",
        stderr(&output),
        stdout(&output)
    );
    let value = json_stdout(&output);
    assert_eq!(value["mode"], "export");
    assert_eq!(value["exported"], true);
    assert_eq!(value["dir"], bundle_str.as_str());
    assert_eq!(value["report"]["passwords_removed"], 1);
    assert_eq!(value["report"]["projects"], 1);
    assert_eq!(value["report"]["snippets"], 1);
    assert_eq!(value["manifest"]["format"], "rustchamber-export");
    let export_text = stdout(&output);
    assert!(!export_text.contains("SPAWN_SECRET_PW"));
    assert!(!export_text.contains("LEGACY_SETTINGS_SECRET"));
    assert!(bundle.join("manifest.json").is_file());
    assert!(bundle.join("snippets/release.md").is_file());
    assert!(!bundle.join("drafts.json").exists());
    let bundled_workspace: WorkspaceStore =
        serde_json::from_str(&std::fs::read_to_string(bundle.join("workspace.json")).unwrap())
            .unwrap();
    assert!(
        bundled_workspace.new_session_drafts.is_empty(),
        "CLI export must omit new-session drafts unless drafts are opted in"
    );
    assert_tree_lacks(&bundle, "new session draft");
    assert_tree_lacks(&bundle, "SPAWN_SECRET_PW");
    assert_tree_lacks(&bundle, "LEGACY_SETTINGS_SECRET");
    assert!(
        !config_a.join("instance.json").exists(),
        "CLI export must not start the single-instance listener"
    );

    // 2. Dry-run import into a fresh target with --json: plan only, no writes.
    let config_b = root.join("target/rustchamber");
    let opencode_b = root.join("target/opencode");
    let output = run(&config_b, &opencode_b, &["import", &bundle_str, "--json"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let value = json_stdout(&output);
    assert_eq!(value["mode"], "plan");
    assert_eq!(value["applied"], false);
    assert_eq!(value["has_changes"], true);
    assert_eq!(value["detected"], "bundle");
    assert!(
        value["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["group"] == "Projects"
                && item["action"] == "add"
                && item["label"].as_str().unwrap().contains("Alpha"))
    );
    assert!(value["items"].as_array().unwrap().iter().any(|item| {
        item["action"] == "skip"
            && item["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("Copy snippets"))
    }));
    assert!(!config_b.exists(), "dry run must not create target config");
    assert!(
        !opencode_b.exists(),
        "dry run must not create snippets folder"
    );

    // Human dry-run output lists Add/Replace/Skip items and warnings.
    let output = run(&config_b, &opencode_b, &["import", &bundle_str]);
    assert!(output.status.success());
    let text = stdout(&output);
    assert!(text.contains("Import plan for"), "{text}");
    assert!(text.contains("Add"), "{text}");
    assert!(text.contains("Skip"), "{text}");
    assert!(text.contains("Dry run"), "{text}");
    assert!(text.contains("Summary:"), "{text}");
    assert!(text.contains("without a password"), "{text}");
    assert!(!config_b.exists());

    // 3. Apply with --replace, drafts and snippets enabled.
    let output = run(
        &config_b,
        &opencode_b,
        &[
            "import",
            &bundle_str,
            "--apply",
            "--replace",
            "--include-drafts",
            "--copy-snippets",
            "--json",
        ],
    );
    assert!(
        output.status.success(),
        "apply failed: {}\nstdout: {}",
        stderr(&output),
        stdout(&output)
    );
    let value = json_stdout(&output);
    assert_eq!(value["mode"], "apply");
    assert_eq!(value["applied"], true);
    assert_eq!(value["changed"], true);
    assert_eq!(
        value["added"],
        value["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["action"] == "add")
            .count()
    );
    let backup = value["backup"].as_str().expect("backup path");
    assert!(Path::new(backup).join("report.json").is_file());
    assert_eq!(value["snippets_copied"], serde_json::json!(["release"]));
    for name in ["settings.json", "workspace.json", "connections.json"] {
        assert!(config_b.join(name).is_file(), "{name} was not written");
    }
    assert!(
        !config_b.join("drafts.json").exists(),
        "CLI export keeps drafts opt-in, so there is no drafts.json to import"
    );
    let imported_settings: Settings =
        serde_json::from_str(&std::fs::read_to_string(config_b.join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(imported_settings.appearance.dark_theme, "dracula-dark");
    assert_eq!(imported_settings.accent.as_deref(), Some("#335577"));
    assert!(imported_settings.workspace.is_none());
    assert!(imported_settings.endpoint.is_none());
    assert!(imported_settings.password.is_none());
    let imported_connections: ConnectionsStore =
        serde_json::from_str(&std::fs::read_to_string(config_b.join("connections.json")).unwrap())
            .unwrap();
    assert_eq!(imported_connections.connections.len(), 1);
    assert!(imported_connections.connections[0].password.is_none());
    assert!(imported_connections.active.is_none());
    let imported_workspace: WorkspaceStore =
        serde_json::from_str(&std::fs::read_to_string(config_b.join("workspace.json")).unwrap())
            .unwrap();
    assert_eq!(imported_workspace.projects.len(), 1);
    assert_eq!(imported_workspace.projects[0].name, "Alpha");
    assert_eq!(imported_workspace.folders.len(), 1);
    assert!(opencode_b.join("snippets/release.md").is_file());
    assert_tree_lacks(&config_b, "SPAWN_SECRET_PW");
    assert_tree_lacks(&config_b, "LEGACY_SETTINGS_SECRET");
    assert!(
        !config_b.join("instance.json").exists(),
        "CLI import must not start the single-instance listener"
    );

    // 4. Applying again is a successful no-op (exit 0) with no new backup.
    let backups_before = std::fs::read_dir(config_b.join("backups")).unwrap().count();
    let output = run(
        &config_b,
        &opencode_b,
        &[
            "import",
            &bundle_str,
            "--apply",
            "--replace",
            "--include-drafts",
            "--copy-snippets",
        ],
    );
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("Nothing to import"));
    assert_eq!(
        std::fs::read_dir(config_b.join("backups")).unwrap().count(),
        backups_before
    );

    // 5. --include-drafts imports drafts from another config folder.
    let drafts_source = root.join("drafts-source/rustchamber");
    std::fs::create_dir_all(&drafts_source).unwrap();
    write_json(
        &drafts_source.join("drafts.json"),
        &serde_json::json!({"drafts": {"ses_1": "draft from folder"}}),
    );
    let drafts_target = root.join("drafts-target/rustchamber");
    let drafts_opencode = root.join("drafts-target/opencode");
    let drafts_source_str = drafts_source.to_string_lossy().into_owned();
    let without_drafts = run(
        &drafts_target,
        &drafts_opencode,
        &["import", &drafts_source_str, "--apply", "--json"],
    );
    assert!(without_drafts.status.success());
    assert!(!drafts_target.join("drafts.json").exists());
    let with_drafts = run(
        &drafts_target,
        &drafts_opencode,
        &[
            "import",
            &drafts_source_str,
            "--apply",
            "--include-drafts",
            "--json",
        ],
    );
    assert!(
        with_drafts.status.success(),
        "stderr: {}",
        stderr(&with_drafts)
    );
    let value = json_stdout(&with_drafts);
    assert_eq!(value["mode"], "apply");
    assert_eq!(value["changed"], true);
    let imported_drafts: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(drafts_target.join("drafts.json")).unwrap())
            .unwrap();
    assert_eq!(imported_drafts["drafts"]["ses_1"], "draft from folder");
}

#[test]
fn future_and_corrupt_sources_exit_1_with_json_error() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let config = root.join("config/rustchamber");
    let opencode = root.join("config/opencode");

    // Future bundle manifest version.
    let future_bundle = root.join("future-bundle");
    std::fs::create_dir_all(&future_bundle).unwrap();
    write_json(
        &future_bundle.join("manifest.json"),
        &serde_json::json!({
            "format": "rustchamber-export",
            "version": 7,
            "exported_at_ms": 1,
            "app_version": "9.9.9"
        }),
    );
    let path = future_bundle.to_string_lossy().into_owned();
    let output = run(&config, &opencode, &["import", &path, "--json", "--apply"]);
    assert_eq!(output.status.code(), Some(1));
    let value = json_stdout(&output);
    let error = value["error"].as_str().expect("json error");
    assert!(error.contains("format version 7"), "{error}");
    assert!(!stderr(&output).trim().is_empty());
    assert!(
        !config.exists(),
        "refused import must not touch target config"
    );

    // Future workspace version inside a RustChamber config folder.
    let future_config = root.join("future-config");
    std::fs::create_dir_all(&future_config).unwrap();
    write_json(
        &future_config.join("workspace.json"),
        &serde_json::json!({"version": 99, "projects": []}),
    );
    let path = future_config.to_string_lossy().into_owned();
    let output = run(&config, &opencode, &["import", &path, "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let value = json_stdout(&output);
    let error = value["error"].as_str().unwrap();
    assert!(error.contains("newer RustChamber"), "{error}");
    assert!(error.contains("99"), "{error}");
    assert!(!config.exists());

    // Corrupt bundle workspace.
    let corrupt_bundle = root.join("corrupt-bundle");
    std::fs::create_dir_all(&corrupt_bundle).unwrap();
    write_json(
        &corrupt_bundle.join("manifest.json"),
        &serde_json::json!({"format": "rustchamber-export", "version": 1}),
    );
    std::fs::write(corrupt_bundle.join("workspace.json"), "not json").unwrap();
    let path = corrupt_bundle.to_string_lossy().into_owned();
    let output = run(&config, &opencode, &["import", &path, "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let value = json_stdout(&output);
    let error = value["error"].as_str().unwrap();
    assert!(error.contains("workspace.json"), "{error}");
    assert!(!config.exists());

    // Corrupt manifest and an unrecognized folder are refused as sources.
    let corrupt_manifest = root.join("corrupt-manifest");
    std::fs::create_dir_all(&corrupt_manifest).unwrap();
    std::fs::write(corrupt_manifest.join("manifest.json"), "{bad").unwrap();
    let path = corrupt_manifest.to_string_lossy().into_owned();
    let output = run(&config, &opencode, &["import", &path, "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let value = json_stdout(&output);
    assert!(value["error"].as_str().unwrap().contains("manifest.json"));

    let random = root.join("random");
    std::fs::create_dir_all(&random).unwrap();
    std::fs::write(random.join("notes.txt"), "hi").unwrap();
    let path = random.to_string_lossy().into_owned();
    let output = run(&config, &opencode, &["import", &path, "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let value = json_stdout(&output);
    let error = value["error"].as_str().unwrap();
    assert!(
        error.contains("not a recognized import source") || error.contains("does not contain"),
        "{error}"
    );

    // Human mode exits 1 and prints to stderr.
    let output = run(&config, &opencode, &["import", &path]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("Error:"));
    assert!(stdout(&output).is_empty());
}

#[test]
fn usage_errors_exit_2_and_preserve_existing_launch_errors() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let config = root.join("config/rustchamber");
    let opencode = root.join("config/opencode");
    let source = root.join("source");
    std::fs::create_dir_all(&source).unwrap();
    let source_path = source.to_string_lossy().into_owned();

    for (args, expected) in [
        (vec!["import"], "usage: rchamber import"),
        (vec!["export"], "usage: rchamber export"),
        (
            vec!["import", &source_path, "--replace", "--merge"],
            "--replace or --merge",
        ),
        (vec!["import", &source_path, "--bogus"], "Unknown option"),
        (vec!["import", &source_path, "extra"], "Unexpected argument"),
        (vec!["export", "--bogus", "out"], "Unknown option"),
        (vec!["export", "out", "extra"], "Unexpected argument"),
        (vec!["import", ""], "non-empty"),
        (vec!["--bogus"], "Unknown option"),
        (vec!["--open-session"], "needs a session id"),
    ] {
        let output = run(&config, &opencode, &args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "args {args:?} should exit 2; stderr: {}",
            stderr(&output)
        );
        assert!(
            stderr(&output).contains(expected),
            "args {args:?} stderr missing {expected:?}: {}",
            stderr(&output)
        );
        assert!(stdout(&output).is_empty(), "usage errors stay off stdout");
    }
    assert!(
        !config.exists(),
        "usage errors must not touch config or start GUI"
    );
}

#[test]
fn export_refuses_existing_manifest_and_creates_missing_dirs_safely() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let missing_config = root.join("missing/rustchamber");
    let opencode = root.join("missing/opencode");

    // Fresh nested destination is created; missing config exports safe defaults.
    let destination = root.join("exports/nested/bundle");
    let dest_str = destination.to_string_lossy().into_owned();
    let output = run(&missing_config, &opencode, &["export", &dest_str, "--json"]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let value = json_stdout(&output);
    assert_eq!(value["mode"], "export");
    assert_eq!(value["exported"], true);
    assert_eq!(value["report"]["projects"], 0);
    assert_eq!(value["report"]["connections"], 0);
    assert!(destination.join("manifest.json").is_file());
    assert!(
        !missing_config.exists(),
        "export must not create a config folder"
    );

    // Exporting again into the same folder fails cleanly and keeps the manifest.
    let manifest_before = std::fs::read_to_string(destination.join("manifest.json")).unwrap();
    let output = run(&missing_config, &opencode, &["export", &dest_str, "--json"]);
    assert_eq!(output.status.code(), Some(1));
    let value = json_stdout(&output);
    assert!(value["error"].as_str().unwrap().contains("not empty"));
    assert_eq!(
        std::fs::read_to_string(destination.join("manifest.json")).unwrap(),
        manifest_before
    );

    // Non-empty non-export folder is refused.
    let occupied = root.join("occupied");
    std::fs::create_dir_all(&occupied).unwrap();
    std::fs::write(occupied.join("notes.txt"), "keep").unwrap();
    let occupied_str = occupied.to_string_lossy().into_owned();
    let output = run(
        &missing_config,
        &opencode,
        &["export", &occupied_str, "--json"],
    );
    assert_eq!(output.status.code(), Some(1));
    let value = json_stdout(&output);
    assert!(value["error"].as_str().unwrap().contains("not empty"));
    assert_eq!(
        std::fs::read_to_string(occupied.join("notes.txt")).unwrap(),
        "keep"
    );

    // Existing empty folder is reused; human output prints a summary.
    let empty = root.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let empty_str = empty.to_string_lossy().into_owned();
    let output = run(&missing_config, &opencode, &["export", &empty_str]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("Exported RustChamber bundle to"), "{text}");
    assert!(text.contains("password(s) stripped"), "{text}");
    assert!(empty.join("manifest.json").is_file());
}
