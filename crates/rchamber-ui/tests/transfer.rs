use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rchamber_app::workspace::{SessionFolder, normalize_path};
use rchamber_app::{
    CONNECTIONS_VERSION, ConnectionKind, ConnectionsStore, ProjectEntry, SavedConnection,
    WORKSPACE_VERSION, WorkspaceStore,
};
use rchamber_trust::{Availability, SecretError, SecretStore};
use rchamber_ui::persist::Settings;
use rchamber_ui::transfer as tr;
use rchamber_ui::transfer::{
    ApplyOutcome, ApplyTargets, CliExportRequest, CliImportRequest, CurrentState, ExportOptions,
    ExportOutcome, ExportRequest, ImportOptions, ImportPlan, SourceKind, SourceSnippet, apply_plan,
    cli_export, cli_import, detect_source, export_bundle, load_local_state, load_source,
    plan as preview_plan,
};

fn empty_current() -> CurrentState {
    CurrentState::default()
}

fn targets(root: &Path) -> ApplyTargets {
    ApplyTargets {
        config_root: root.join("rustchamber"),
        snippets_dir: root.join("opencode").join("snippets"),
    }
}

fn apply_to(plan: &ImportPlan, targets: &ApplyTargets, state: &mut CurrentState) -> ApplyOutcome {
    let outcome = apply_plan(
        plan,
        targets,
        &mut state.settings,
        &mut state.workspace,
        &mut state.connections,
        &mut state.drafts,
    )
    .expect("import should apply");
    state.existing_snippets = tr::existing_snippet_names(&targets.snippets_dir);
    outcome
}

fn read_tree(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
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
            files.push((path.clone(), std::fs::read(&path).unwrap_or_default()));
        }
    }
    files
}

fn assert_tree_lacks(dir: &Path, secret: &str) {
    for (path, bytes) in read_tree(dir) {
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            !text.contains(secret),
            "{} leaked secret {secret}",
            path.display()
        );
    }
}

fn write_json(path: &Path, value: &serde_json::Value) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, serde_json::to_string_pretty(value).unwrap()).unwrap();
}

fn bundle_manifest(version: u32) -> serde_json::Value {
    serde_json::json!({
        "format": "rustchamber-export",
        "version": version,
        "exported_at_ms": 1,
        "app_version": "0.0.0"
    })
}

fn project(id: &str, canonical: &str, name: &str) -> ProjectEntry {
    ProjectEntry {
        id: id.into(),
        canonical: canonical.into(),
        name: name.into(),
        name_override: None,
        color: None,
        hidden: false,
        added_at: 10.0,
        server: None,
    }
}

fn sample_connection(
    id: &str,
    name: &str,
    endpoint: &str,
    password: Option<&str>,
) -> SavedConnection {
    SavedConnection {
        id: id.into(),
        name: name.into(),
        kind: ConnectionKind::Endpoint,
        endpoint: endpoint.into(),
        ssh: String::new(),
        remote_directory: String::new(),
        password: password.map(str::to_string),
        created_at: 100.0,
        last_used: 200.0,
    }
}

fn find_group<'a>(plan: &'a ImportPlan, group: &str) -> Vec<&'a tr::PlanItem> {
    plan.items
        .iter()
        .filter(|item| item.group == group)
        .collect()
}

// ---------------------------------------------------------------------------
// Detection
// ---------------------------------------------------------------------------

#[test]
fn detection_recognizes_each_source_kind_and_unknown_folders() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // Export bundle.
    let bundle = root.join("bundle");
    std::fs::create_dir_all(&bundle).unwrap();
    write_json(&bundle.join("manifest.json"), &bundle_manifest(1));
    assert_eq!(detect_source(&bundle), SourceKind::Bundle);

    // Existing RustChamber config folder (by file name and by settings shape).
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    write_json(
        &config.join("workspace.json"),
        &serde_json::json!({"version": 3}),
    );
    assert_eq!(detect_source(&config), SourceKind::RustChamberConfig);
    let config_named = root.join("rustchamber");
    std::fs::create_dir_all(&config_named).unwrap();
    assert_eq!(detect_source(&config_named), SourceKind::RustChamberConfig);
    let settings_only = root.join("settings-only");
    std::fs::create_dir_all(&settings_only).unwrap();
    write_json(
        &settings_only.join("settings.json"),
        &serde_json::json!({"draft_starters": ["command:deploy"]}),
    );
    assert_eq!(detect_source(&settings_only), SourceKind::RustChamberConfig);

    // OpenCode config folder.
    let opencode = root.join("opencode");
    std::fs::create_dir_all(&opencode).unwrap();
    std::fs::write(opencode.join("opencode.jsonc"), "{ /* comment */ }").unwrap();
    assert_eq!(detect_source(&opencode), SourceKind::OpenCode);
    let snippets_only = root.join("snippets-only");
    std::fs::create_dir_all(snippets_only.join("snippets")).unwrap();
    std::fs::write(snippets_only.join("snippets/review.md"), "Review").unwrap();
    assert_eq!(detect_source(&snippets_only), SourceKind::OpenCode);

    // OpenChamber install/data folders.
    let openchamber = root.join("OpenChamber");
    std::fs::create_dir_all(openchamber.join("resources").join("opencode-cli")).unwrap();
    assert_eq!(detect_source(&openchamber), SourceKind::OpenChamber);
    let openchamber_data = root.join("openchamber-data");
    std::fs::create_dir_all(&openchamber_data).unwrap();
    std::fs::write(openchamber_data.join("openchamber.db"), "db").unwrap();
    assert_eq!(detect_source(&openchamber_data), SourceKind::OpenChamber);

    // Unrecognized folder, and a missing folder.
    let unknown = root.join("random");
    std::fs::create_dir_all(&unknown).unwrap();
    std::fs::write(unknown.join("notes.txt"), "hello").unwrap();
    assert_eq!(detect_source(&unknown), SourceKind::Unknown);
    assert_eq!(detect_source(&root.join("missing")), SourceKind::Unknown);

    let loaded = load_source(&unknown).unwrap();
    assert_eq!(loaded.kind, SourceKind::Unknown);
    assert!(!loaded.warnings.is_empty());
}

#[test]
fn discovery_filters_missing_and_duplicate_candidates() {
    let temp = tempfile::tempdir().unwrap();
    let opencode = temp.path().join("opencode");
    std::fs::create_dir_all(&opencode).unwrap();
    let missing = temp.path().join("missing");
    let random = temp.path().join("random");
    std::fs::create_dir_all(&random).unwrap();
    let found = tr::discover_in(&[
        opencode.clone(),
        opencode.clone(),
        missing,
        random.clone(),
        random,
    ]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].kind, SourceKind::OpenCode);
    assert_eq!(found[0].path, opencode);
}

// ---------------------------------------------------------------------------
// Export → import roundtrip
// ---------------------------------------------------------------------------

#[test]
fn export_then_import_roundtrips_without_secrets_and_second_import_is_a_noop() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // Source workspace with real local folders so missing-path filtering keeps them.
    let alpha_dir = root.join("work").join("alpha");
    let beta_dir = root.join("work").join("beta");
    std::fs::create_dir_all(&alpha_dir).unwrap();
    std::fs::create_dir_all(&beta_dir).unwrap();

    let mut workspace = WorkspaceStore::default();
    let alpha_id = workspace.add_local_project(&alpha_dir.to_string_lossy(), Some("Alpha"));
    let beta_id = workspace.add_local_project(&beta_dir.to_string_lossy(), Some("Beta"));
    let gamma_id = workspace.add_remote_project("/srv/gamma", Some("Gamma"), "conn:remote:1");
    {
        let alpha = workspace
            .projects
            .iter_mut()
            .find(|project| project.id == alpha_id)
            .unwrap();
        alpha.name_override = Some("Alpha Prime".into());
        alpha.color = Some("#ff8800".into());
        alpha.added_at = 1234.0;
    }
    let folder_id = workspace.create_folder(&alpha_id, "Inbox");
    workspace.assign_session(&folder_id, "ses_1");
    workspace.set_folder_collapsed(&folder_id, true);
    workspace
        .new_session_drafts
        .insert(alpha_id.clone(), "draft alpha".into());
    workspace
        .new_session_drafts
        .insert("chats".into(), "chats draft".into());
    workspace
        .new_session_drafts
        .insert(gamma_id.clone(), "draft gamma".into());
    workspace.order = vec![beta_id.clone(), alpha_id.clone(), gamma_id.clone()];
    workspace.mark_active_project(&alpha_id);

    let mut settings = Settings::default();
    settings.appearance.dark_theme = "dracula-dark".into();
    settings.appearance.light_theme = "github-light".into();
    settings.appearance.brightness = 0.42;
    settings.appearance.ui_scale = 1.1;
    settings.appearance.spacing_scale = 1.05;
    settings.appearance.code_size = 15.0;
    settings.appearance.terminal_size = 16.0;
    settings.appearance.animated = false;
    settings.appearance.ui_font = "mono".into();
    settings.appearance.language = "pt-BR".into();
    settings.accent = Some("#3b82f6".into());
    settings.sidebar_width = 300.0;
    settings.zone_width = 420.0;
    settings.bottom_height = 260.0;
    settings.draft_starters = vec!["command:deploy".into(), "skill:review".into()];
    settings.hidden_providers = vec!["openai".into(), "anthropic".into()];
    settings
        .keybindings
        .insert("palette".into(), "Mod+Shift+K".into());
    // Machine-specific / secret settings that must never travel.
    settings.workspace = Some("C:\\old\\machine\\workspace".into());
    settings.endpoint = Some("http://127.0.0.1:9999".into());
    settings.password = Some("LEGACY_SETTINGS_SECRET".into());

    let connections = ConnectionsStore {
        version: CONNECTIONS_VERSION,
        active: Some("conn:remote:1".into()),
        connections: vec![
            sample_connection(
                "conn:remote:1",
                "Remote Prod",
                "https://example.com:8443",
                Some("CONN_PASSWORD_SECRET"),
            ),
            SavedConnection {
                id: "conn:ssh:1".into(),
                name: "SSH Box".into(),
                kind: ConnectionKind::Ssh,
                endpoint: String::new(),
                ssh: "me@example.com".into(),
                remote_directory: "/srv/project".into(),
                password: Some("SSH_SECRET".into()),
                created_at: 50.0,
                last_used: 60.0,
            },
        ],
        read_only: false,
    };

    let mut drafts = HashMap::new();
    drafts.insert("ses_1".into(), "unsent draft text".into());
    drafts.insert("  ".into(), "blank key".into());

    let snippets = vec![SourceSnippet {
        name: "release".into(),
        content: "---\naliases: [ship]\n---\nShip it\n".into(),
    }];

    let request = ExportRequest {
        settings: &settings,
        workspace: &workspace,
        connections: &connections,
        drafts: &drafts,
        snippets: &snippets,
    };
    let export_dest = root.join("exports");
    let export = export_bundle(
        &export_dest,
        &request,
        &ExportOptions {
            include_drafts: true,
            include_snippets: true,
        },
    )
    .expect("export succeeds");
    assert!(export.dir.is_dir());
    assert_eq!(export.dir.parent(), Some(export_dest.as_path()));
    assert_eq!(export.manifest.format, tr::EXPORT_FORMAT);
    assert_eq!(export.manifest.version, tr::EXPORT_VERSION);
    assert_eq!(export.report.projects, 3);
    assert_eq!(export.report.folders, 1);
    assert_eq!(export.report.connections, 2);
    assert_eq!(export.report.passwords_removed, 2);
    assert_eq!(export.report.snippets, 1);
    assert_eq!(export.report.drafts, 1);
    assert!(!export.report.contains_secrets);

    // Bundle files never contain secrets or machine-specific paths.
    assert_tree_lacks(&export.dir, "CONN_PASSWORD_SECRET");
    assert_tree_lacks(&export.dir, "SSH_SECRET");
    assert_tree_lacks(&export.dir, "LEGACY_SETTINGS_SECRET");
    let bundled_settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(export.dir.join("settings.json")).unwrap())
            .unwrap();
    assert!(bundled_settings["workspace"].is_null());
    assert!(bundled_settings["endpoint"].is_null());
    assert!(bundled_settings["password"].is_null());
    assert!(
        !std::fs::read_to_string(export.dir.join("settings.json"))
            .unwrap()
            .contains("theme_migrated")
    );
    let bundled_connections: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(export.dir.join("connections.json")).unwrap(),
    )
    .unwrap();
    assert!(bundled_connections["active"].is_null());
    for connection in bundled_connections["connections"].as_array().unwrap() {
        assert!(connection["password"].is_null());
    }
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(export.dir.join("manifest.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["format"], "rustchamber-export");
    assert_eq!(manifest["version"], 1);
    assert!(
        manifest["excluded"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry == "connections[].password")
    );

    // Load and plan against an empty local state.
    let source = load_source(&export.dir).unwrap();
    assert_eq!(source.kind, SourceKind::Bundle);
    let mut state = empty_current();
    let import_targets = targets(&root.join("target"));
    let options = ImportOptions {
        replace_appearance: true,
        include_drafts: true,
        copy_snippets: true,
        keep_missing_paths: false,
    };
    let first_plan = preview_plan(&source, &state, &options);
    assert!(first_plan.has_changes());
    assert!(first_plan.additions() > 0);
    assert!(first_plan.replacements() > 0);
    assert!(
        first_plan
            .warnings
            .iter()
            .any(|warning| warning.contains("without a password")),
        "warnings: {:?}",
        first_plan.warnings
    );
    let outcome = apply_to(&first_plan, &import_targets, &mut state);
    assert!(outcome.report.changed);
    assert!(
        outcome
            .report
            .files_written
            .contains(&"settings.json".to_string())
    );
    assert!(
        outcome
            .report
            .files_written
            .contains(&"workspace.json".to_string())
    );
    assert!(
        outcome
            .report
            .files_written
            .contains(&"connections.json".to_string())
    );
    assert!(
        outcome
            .report
            .files_written
            .contains(&"drafts.json".to_string())
    );
    assert_eq!(outcome.report.snippets_copied, vec!["release".to_string()]);
    let backup = outcome.backup_dir.as_ref().expect("backup directory");
    assert!(backup.is_dir());
    assert!(backup.join("report.json").is_file());
    let report_text = std::fs::read_to_string(backup.join("report.json")).unwrap();
    assert!(!report_text.contains("CONN_PASSWORD_SECRET"));
    assert!(!report_text.contains("SSH_SECRET"));
    assert!(!report_text.contains("LEGACY_SETTINGS_SECRET"));

    // Workspace: projects union, order, active project, folders, drafts.
    assert_eq!(state.workspace.projects.len(), 3);
    let alpha = state
        .workspace
        .projects
        .iter()
        .find(|project| project.name == "Alpha")
        .expect("alpha imported");
    assert_eq!(alpha.name_override.as_deref(), Some("Alpha Prime"));
    assert_eq!(alpha.color.as_deref(), Some("#ff8800"));
    assert_eq!(alpha.added_at, 1234.0);
    assert_eq!(alpha.id, alpha_id);
    assert_eq!(
        alpha.canonical,
        normalize_path(&alpha_dir.to_string_lossy())
    );
    assert!(alpha.server.is_none());
    let beta = state
        .workspace
        .projects
        .iter()
        .find(|project| project.name == "Beta")
        .unwrap();
    let gamma = state
        .workspace
        .projects
        .iter()
        .find(|project| project.name == "Gamma")
        .unwrap();
    assert_eq!(gamma.server.as_deref(), Some("conn:remote:1"));
    assert_eq!(gamma.id, gamma_id);
    assert_eq!(
        state.workspace.order,
        vec![beta.id.clone(), alpha.id.clone(), gamma.id.clone()],
        "new projects follow the source order"
    );
    assert_eq!(
        state.workspace.active_project_id.as_deref(),
        Some(alpha_id.as_str())
    );
    assert_eq!(state.workspace.folders.len(), 1);
    let folder = &state.workspace.folders[0];
    assert_eq!(folder.name, "Inbox");
    assert_eq!(folder.project_id, alpha.id);
    assert!(folder.collapsed);
    assert_eq!(
        state.workspace.folder_sessions.get(&folder.id),
        Some(&vec!["ses_1".to_string()])
    );
    assert_eq!(
        state
            .workspace
            .new_session_drafts
            .get(&alpha.id)
            .map(String::as_str),
        Some("draft alpha")
    );
    assert_eq!(
        state
            .workspace
            .new_session_drafts
            .get("chats")
            .map(String::as_str),
        Some("chats draft")
    );
    assert_eq!(
        state
            .workspace
            .new_session_drafts
            .get(&gamma.id)
            .map(String::as_str),
        Some("draft gamma")
    );

    // Settings: appearance group, accent, sizes, prompts and shortcuts.
    assert_eq!(state.settings.appearance, settings.appearance);
    assert_eq!(state.settings.accent.as_deref(), Some("#3b82f6"));
    assert_eq!(state.settings.sidebar_width, 300.0);
    assert_eq!(state.settings.zone_width, 420.0);
    assert_eq!(state.settings.bottom_height, 260.0);
    assert_eq!(state.settings.draft_starters, settings.draft_starters);
    assert_eq!(state.settings.hidden_providers, settings.hidden_providers);
    assert_eq!(
        state
            .settings
            .keybindings
            .get("palette")
            .map(String::as_str),
        Some("Mod+Shift+K")
    );
    // Machine-specific and legacy secrets are not imported.
    assert!(state.settings.workspace.is_none());
    assert!(state.settings.endpoint.is_none());
    assert!(state.settings.password.is_none());

    // Connections: union, passwords stripped, never active, recency reset.
    assert!(state.connections.active.is_none());
    assert_eq!(state.connections.connections.len(), 2);
    let remote = state
        .connections
        .connections
        .iter()
        .find(|connection| connection.id == "conn:remote:1")
        .unwrap();
    assert_eq!(remote.name, "Remote Prod");
    assert_eq!(remote.endpoint, "https://example.com:8443");
    assert!(remote.password.is_none());
    assert_eq!(remote.created_at, 100.0);
    assert_eq!(remote.last_used, 0.0);
    let ssh = state
        .connections
        .connections
        .iter()
        .find(|connection| connection.id == "conn:ssh:1")
        .unwrap();
    assert_eq!(ssh.kind, ConnectionKind::Ssh);
    assert_eq!(ssh.ssh, "me@example.com");
    assert_eq!(ssh.remote_directory, "/srv/project");
    assert!(ssh.password.is_none());

    // Drafts and snippets.
    assert_eq!(
        state.drafts.get("ses_1").map(String::as_str),
        Some("unsent draft text")
    );
    assert!(!state.drafts.contains_key("  "));
    let snippet_path = import_targets.snippets_dir.join("release.md");
    assert_eq!(
        std::fs::read_to_string(&snippet_path).unwrap(),
        "---\naliases: [ship]\n---\nShip it\n"
    );
    // No secrets were written anywhere in the target tree.
    assert_tree_lacks(&import_targets.config_root, "CONN_PASSWORD_SECRET");
    assert_tree_lacks(&import_targets.config_root, "SSH_SECRET");
    assert_tree_lacks(&import_targets.config_root, "LEGACY_SETTINGS_SECRET");
    assert_tree_lacks(&import_targets.snippets_dir, "CONN_PASSWORD_SECRET");

    // Importing the same bundle again changes nothing and creates no new backup.
    let second_plan = preview_plan(&source, &state, &options);
    assert!(!second_plan.has_changes(), "items: {:?}", second_plan.items);
    assert_eq!(second_plan.additions(), 0);
    assert_eq!(second_plan.replacements(), 0);
    let backup_count_before = std::fs::read_dir(import_targets.config_root.join("backups"))
        .unwrap()
        .count();
    let second_outcome = apply_to(&second_plan, &import_targets, &mut state);
    assert!(!second_outcome.report.changed);
    assert!(second_outcome.backup_dir.is_none());
    assert!(second_outcome.message.contains("Nothing to import"));
    let backup_count_after = std::fs::read_dir(import_targets.config_root.join("backups"))
        .unwrap()
        .count();
    assert_eq!(backup_count_before, backup_count_after);
}

// ---------------------------------------------------------------------------
// Opt-in defaults, missing paths, dedupe
// ---------------------------------------------------------------------------

#[test]
fn defaults_skip_drafts_snippets_appearance_and_missing_paths_until_toggled() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let existing_dir = root.join("present");
    std::fs::create_dir_all(&existing_dir).unwrap();
    let missing_dir = root.join("missing-folder");

    let mut source_workspace = WorkspaceStore::default();
    let present_id =
        source_workspace.add_local_project(&existing_dir.to_string_lossy(), Some("Present"));
    let gone_id = source_workspace.add_local_project(&missing_dir.to_string_lossy(), Some("Gone"));
    let gone_folder = source_workspace.create_folder(&gone_id, "Orphan folder");
    source_workspace.assign_session(&gone_folder, "ses_gone");
    source_workspace
        .new_session_drafts
        .insert(gone_id.clone(), "orphan draft".into());
    source_workspace
        .new_session_drafts
        .insert(present_id.clone(), "present draft".into());

    let mut settings = Settings::default();
    settings.appearance.dark_theme = "nord-dark".into();
    settings.accent = Some("#112233".into());

    let mut source_connections = ConnectionsStore::default();
    source_connections.connections.push(sample_connection(
        "conn:a",
        "Dev",
        "http://127.0.0.1:4100",
        None,
    ));

    let dir = root.join("source-config");
    std::fs::create_dir_all(&dir).unwrap();
    write_json(
        &dir.join("settings.json"),
        &serde_json::to_value(&settings).unwrap(),
    );
    write_json(
        &dir.join("workspace.json"),
        &serde_json::to_value(&source_workspace).unwrap(),
    );
    write_json(
        &dir.join("connections.json"),
        &serde_json::to_value(&source_connections).unwrap(),
    );

    let source = load_source(&dir).unwrap();
    assert_eq!(source.kind, SourceKind::RustChamberConfig);
    let state = empty_current();
    let default_plan = preview_plan(&source, &state, &ImportOptions::default());

    // Present project and connection are added; appearance, drafts and missing
    // project are skipped by default.
    let project_items = find_group(&default_plan, "Projects");
    assert!(
        project_items
            .iter()
            .any(|item| item.label.contains("Present") && item.action == tr::PlanAction::Add)
    );
    assert!(project_items.iter().any(|item| {
        item.label.contains("Gone")
            && matches!(&item.action, tr::PlanAction::Skip(reason) if reason.contains("Path not found"))
    }));
    let appearance_items = find_group(&default_plan, "Appearance");
    assert!(appearance_items.iter().any(|item| {
        matches!(&item.action, tr::PlanAction::Skip(reason) if reason.contains("Replace appearance"))
    }));
    let prompt_items = find_group(&default_plan, "Prompts");
    assert!(prompt_items.iter().any(|item| {
        matches!(&item.action, tr::PlanAction::Skip(reason) if reason.contains("Include drafts"))
    }));
    // Folders/drafts for the skipped project never appear.
    assert!(
        !default_plan.items.iter().any(
            |item| item.label.contains("Orphan folder") || item.label.contains("present draft")
        )
    );
    let connection_items = find_group(&default_plan, "Connections");
    assert!(
        connection_items
            .iter()
            .any(|item| item.label.contains("Dev") && item.action == tr::PlanAction::Add)
    );
    assert!(
        connection_items
            .iter()
            .any(|item| item.label == "Active server" && !item.action.is_change())
    );
    let extensions_items = find_group(&default_plan, "Extensions");
    assert!(
        extensions_items.is_empty(),
        "no extensions folder in this source"
    );

    // Apply defaults.
    let mut state = empty_current();
    let target = targets(&root.join("target-default"));
    let outcome = apply_to(&default_plan, &target, &mut state);
    assert!(outcome.report.changed);
    assert_eq!(state.workspace.projects.len(), 1);
    assert_eq!(state.workspace.projects[0].name, "Present");
    assert!(state.workspace.folders.is_empty());
    assert!(state.workspace.new_session_drafts.is_empty());
    assert_eq!(
        serde_json::to_value(&state.settings).unwrap(),
        serde_json::to_value(Settings::default()).unwrap(),
        "appearance stays local by default"
    );
    assert_eq!(state.connections.connections.len(), 1);

    // Toggle everything on against the original empty state.
    let mut state = empty_current();
    let all_on = ImportOptions {
        replace_appearance: true,
        include_drafts: true,
        copy_snippets: true,
        keep_missing_paths: true,
    };
    let full_plan = preview_plan(&source, &state, &all_on);
    assert!(
        full_plan
            .items
            .iter()
            .any(|item| item.label.contains("Orphan folder") && item.action == tr::PlanAction::Add)
    );
    let outcome = apply_to(&full_plan, &targets(&root.join("target-all")), &mut state);
    assert!(outcome.report.changed);
    assert_eq!(state.workspace.projects.len(), 2);
    assert_eq!(state.settings.appearance.dark_theme, "nord-dark");
    assert_eq!(state.settings.accent.as_deref(), Some("#112233"));
    // The folder and draft survive with the previously missing project.
    let gone = state
        .workspace
        .projects
        .iter()
        .find(|project| project.name == "Gone")
        .unwrap();
    assert_eq!(
        state
            .workspace
            .folders_for_project(&gone.id)
            .first()
            .map(|folder| folder.name.as_str()),
        Some("Orphan folder")
    );
    assert_eq!(
        state
            .workspace
            .sessions_in_folder(&state.workspace.folders[0].id),
        ["ses_gone".to_string()]
    );
    assert_eq!(
        state
            .workspace
            .new_session_drafts
            .get(&gone.id)
            .map(String::as_str),
        Some("orphan draft")
    );
    assert!(
        full_plan
            .warnings
            .iter()
            .any(|warning| warning.contains("does not exist on this machine"))
    );

    // Duplicate project, folder and connection are skipped when re-imported.
    let again = preview_plan(&source, &state, &all_on);
    assert!(!again.has_changes(), "items: {:?}", again.items);
    assert!(again.items.iter().any(|item| {
        item.label.contains("Present")
            && matches!(&item.action, tr::PlanAction::Skip(reason) if reason.contains("Already"))
    }));
    assert!(again.items.iter().any(|item| {
        item.label.contains("Dev")
            && matches!(&item.action, tr::PlanAction::Skip(reason) if reason.contains("Already saved"))
    }));
}

#[test]
fn folders_dedupe_by_name_and_session_ids_stay_unique() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let dir = root.join("project");
    std::fs::create_dir_all(&dir).unwrap();

    let mut source_ws = WorkspaceStore::default();
    let source_project = source_ws.add_local_project(&dir.to_string_lossy(), Some("Project"));
    let shared_folder = source_ws.create_folder(&source_project, "Bugs");
    source_ws.assign_session(&shared_folder, "ses_dup");
    source_ws.assign_session(&shared_folder, "ses_new");

    let source_dir = root.join("source");
    std::fs::create_dir_all(&source_dir).unwrap();
    write_json(
        &source_dir.join("workspace.json"),
        &serde_json::to_value(&source_ws).unwrap(),
    );

    let mut state = empty_current();
    state
        .workspace
        .add_local_project(&dir.to_string_lossy(), Some("Project"));
    state.workspace.assign_session("folder:existing", "ses_dup");
    // Simulate an existing local folder with the same name under the project.
    let local_project_id = state.workspace.projects[0].id.clone();
    state.workspace.folders.push(SessionFolder {
        id: "folder:existing".into(),
        project_id: local_project_id,
        name: "Bugs".into(),
        collapsed: false,
    });
    state
        .workspace
        .folder_sessions
        .insert("folder:existing".into(), vec!["ses_dup".into()]);

    let source = load_source(&source_dir).unwrap();
    let plan = preview_plan(&source, &state, &ImportOptions::default());
    // Project already exists; folder name already exists; no changes.
    assert!(!plan.has_changes(), "items: {:?}", plan.items);
    assert_eq!(state.workspace.folders.len(), 1);
}

// ---------------------------------------------------------------------------
// Versions and corrupt input
// ---------------------------------------------------------------------------

#[test]
fn future_bundle_manifest_version_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("future-bundle");
    std::fs::create_dir_all(&dir).unwrap();
    write_json(&dir.join("manifest.json"), &bundle_manifest(2));
    write_json(&dir.join("settings.json"), &serde_json::json!({}));
    assert_eq!(detect_source(&dir), SourceKind::Bundle);
    let error = load_source(&dir).unwrap_err();
    assert!(error.contains("format version 2"), "{error}");
    assert!(error.contains("only supports version 1"), "{error}");
}

#[test]
fn future_workspace_and_connections_versions_are_refused() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // Existing RustChamber config folder: future workspace refuses the whole source.
    let config = root.join("config-future-ws");
    std::fs::create_dir_all(&config).unwrap();
    write_json(
        &config.join("workspace.json"),
        &serde_json::json!({"version": WORKSPACE_VERSION + 1, "projects": []}),
    );
    write_json(&config.join("settings.json"), &serde_json::json!({}));
    let error = load_source(&config).unwrap_err();
    assert!(error.contains("newer RustChamber"), "{error}");
    assert!(
        error.contains(&format!("version {}", WORKSPACE_VERSION + 1)),
        "{error}"
    );

    let config = root.join("config-future-conn");
    std::fs::create_dir_all(&config).unwrap();
    write_json(
        &config.join("connections.json"),
        &serde_json::json!({"version": CONNECTIONS_VERSION + 1, "connections": []}),
    );
    let error = load_source(&config).unwrap_err();
    assert!(error.contains("newer RustChamber"), "{error}");

    // Export bundle with a future workspace inside is refused as well.
    let bundle = root.join("bundle-future-ws");
    std::fs::create_dir_all(&bundle).unwrap();
    write_json(&bundle.join("manifest.json"), &bundle_manifest(1));
    write_json(
        &bundle.join("workspace.json"),
        &serde_json::json!({"version": WORKSPACE_VERSION + 1, "projects": []}),
    );
    let error = load_source(&bundle).unwrap_err();
    assert!(error.contains("workspace.json"), "{error}");
    assert!(error.contains("newer RustChamber"), "{error}");
}

#[test]
fn corrupt_json_is_reported_and_never_moves_source_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    // Corrupt settings.json in a config folder: reported, other files still usable.
    let config = root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("settings.json"), "{ not json").unwrap();
    std::fs::write(config.join("workspace.json"), "]]]").unwrap();
    let project_dir = root.join("project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let mut workspace = WorkspaceStore::default();
    workspace.add_local_project(&project_dir.to_string_lossy(), Some("Project"));
    write_json(
        &config.join("drafts.json"),
        &serde_json::json!({"drafts": {"s": "d"}}),
    );

    let source = load_source(&config).unwrap();
    assert_eq!(source.kind, SourceKind::RustChamberConfig);
    assert!(
        source
            .warnings
            .iter()
            .any(|warning| warning.contains("settings.json"))
    );
    assert!(
        source
            .warnings
            .iter()
            .any(|warning| warning.contains("workspace.json"))
    );
    // Corrupt files stay where they were: the source folder is read-only for us.
    assert_eq!(
        std::fs::read_to_string(config.join("workspace.json")).unwrap(),
        "]]]"
    );
    assert_eq!(
        std::fs::read_to_string(config.join("settings.json")).unwrap(),
        "{ not json"
    );
    let entries: Vec<String> = std::fs::read_dir(&config)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !entries
            .iter()
            .any(|name| name.contains("corrupt") || name.contains("future"))
    );

    // A workspace file saved under another name still parses for the drafts check.
    let valid_config = root.join("config-valid-ws");
    std::fs::create_dir_all(&valid_config).unwrap();
    write_json(
        &valid_config.join("workspace.json"),
        &serde_json::to_value(&workspace).unwrap(),
    );
    let valid_source = load_source(&valid_config).unwrap();
    assert!(valid_source.warnings.is_empty());
    let plan = preview_plan(&valid_source, &empty_current(), &ImportOptions::default());
    assert!(plan.has_changes());
    assert!(plan.items.iter().any(|item| item.label.contains("Project")));

    // Corrupt bundle workspace refuses the bundle with a clear message.
    let bundle = root.join("bundle-corrupt");
    std::fs::create_dir_all(&bundle).unwrap();
    write_json(&bundle.join("manifest.json"), &bundle_manifest(1));
    std::fs::write(bundle.join("workspace.json"), "not json").unwrap();
    let error = load_source(&bundle).unwrap_err();
    assert!(error.contains("workspace.json"), "{error}");
    assert!(error.contains("not valid JSON"), "{error}");

    // Corrupt manifest: unrecognized source whose report names manifest.json.
    let corrupt_manifest = root.join("corrupt-manifest");
    std::fs::create_dir_all(&corrupt_manifest).unwrap();
    std::fs::write(corrupt_manifest.join("manifest.json"), "not json").unwrap();
    assert_eq!(detect_source(&corrupt_manifest), SourceKind::Unknown);
    let loaded = load_source(&corrupt_manifest).unwrap();
    assert_eq!(loaded.kind, SourceKind::Unknown);
    assert!(
        loaded
            .warnings
            .iter()
            .any(|warning| warning.contains("manifest.json"))
    );
    let plan = preview_plan(&loaded, &empty_current(), &ImportOptions::default());
    assert!(!plan.has_changes());
    assert!(plan.items.is_empty());
}

// ---------------------------------------------------------------------------
// Connections, passwords, keybindings, themes
// ---------------------------------------------------------------------------

#[test]
fn source_config_passwords_are_stripped_and_never_written() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let config = root.join("other-machine-config");
    std::fs::create_dir_all(&config).unwrap();
    let mut connections = ConnectionsStore::default();
    connections.connections.push(sample_connection(
        "conn:1",
        "Prod",
        "https://prod.example.com",
        Some("TOP_SECRET_PASSWORD"),
    ));
    connections.active = Some("conn:1".into());
    write_json(
        &config.join("settings.json"),
        &serde_json::json!({
            "endpoint": "http://127.0.0.1:5555",
            "password": "LEGACY_SECRET_PASSWORD"
        }),
    );
    write_json(
        &config.join("connections.json"),
        &serde_json::to_value(&connections).unwrap(),
    );
    let before = std::fs::read_to_string(config.join("connections.json")).unwrap();

    let source = load_source(&config).unwrap();
    let mut state = empty_current();
    let plan = preview_plan(&source, &state, &ImportOptions::default());
    assert!(
        plan.warnings
            .iter()
            .any(|warning| warning.contains("password"))
    );
    assert!(
        plan.warnings
            .iter()
            .any(|warning| warning.contains("legacy server endpoint"))
    );
    assert!(
        plan.items
            .iter()
            .any(|item| item.label == "Active server" && !item.action.is_change())
    );

    let target = targets(&root.join("target"));
    let outcome = apply_to(&plan, &target, &mut state);
    assert!(
        state.connections.active.is_none(),
        "imported connection never becomes active"
    );
    assert_eq!(state.connections.connections.len(), 1);
    assert!(state.connections.connections[0].password.is_none());
    assert!(state.settings.endpoint.is_none());
    assert!(state.settings.password.is_none());
    assert_tree_lacks(&target.config_root, "TOP_SECRET_PASSWORD");
    assert_tree_lacks(&target.config_root, "LEGACY_SECRET_PASSWORD");
    let report =
        std::fs::read_to_string(outcome.backup_dir.as_ref().unwrap().join("report.json")).unwrap();
    assert!(!report.contains("TOP_SECRET_PASSWORD"));
    assert!(!report.contains("LEGACY_SECRET_PASSWORD"));
    // The source file itself was never modified.
    assert_eq!(
        std::fs::read_to_string(config.join("connections.json")).unwrap(),
        before
    );

    // Re-importing the same connection dedupes by kind + endpoint.
    let again = preview_plan(&source, &state, &ImportOptions::default());
    assert!(!again.has_changes());
    assert!(again.items.iter().any(|item| {
        item.label.contains("Prod")
            && matches!(&item.action, tr::PlanAction::Skip(reason) if reason.contains("Already saved"))
    }));
}

#[test]
fn connection_id_collision_gets_a_fresh_id_and_remote_projects_are_remapped() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project_dir = root.join("local-project");
    std::fs::create_dir_all(&project_dir).unwrap();

    let mut source_ws = WorkspaceStore::default();
    // Remote project on a connection present in the source.
    let _on_conn = source_ws.add_remote_project("/srv/on-conn", Some("On Conn"), "conn:1");
    // Remote project whose connection is missing from the source.
    let _on_missing =
        source_ws.add_remote_project("/srv/missing-conn", Some("Missing Conn"), "conn:gone");
    // Local project.
    let _local = source_ws.add_local_project(&project_dir.to_string_lossy(), Some("Local"));

    let mut source_connections = ConnectionsStore::default();
    source_connections.connections.push(sample_connection(
        "conn:1",
        "Source One",
        "https://one.example.com",
        None,
    ));
    // Invalid entries are skipped and reported.
    source_connections.connections.push(SavedConnection {
        id: "conn:bad".into(),
        name: "Bad Endpoint".into(),
        kind: ConnectionKind::Endpoint,
        endpoint: "http://plain.example.com".into(),
        ..Default::default()
    });
    source_connections.connections.push(SavedConnection {
        id: "conn:dup".into(),
        name: "Duplicate One".into(),
        kind: ConnectionKind::Endpoint,
        endpoint: "https://one.example.com".into(),
        ..Default::default()
    });

    let source_dir = root.join("source");
    std::fs::create_dir_all(&source_dir).unwrap();
    write_json(
        &source_dir.join("workspace.json"),
        &serde_json::to_value(&source_ws).unwrap(),
    );
    write_json(
        &source_dir.join("connections.json"),
        &serde_json::to_value(&source_connections).unwrap(),
    );

    // Local state already uses id "conn:1" for a different server.
    let mut state = empty_current();
    state.connections.connections.push(sample_connection(
        "conn:1",
        "Local One",
        "http://127.0.0.1:4200",
        Some("local-password"),
    ));
    state.connections.active = Some("conn:1".into());

    let source = load_source(&source_dir).unwrap();
    // Keep the remapped remote project even though its path is not a local folder.
    let source_plan_options = ImportOptions {
        keep_missing_paths: true,
        ..ImportOptions::default()
    };
    let plan = preview_plan(&source, &state, &source_plan_options);
    assert!(plan.items.iter().any(|item| {
        item.label.contains("Bad Endpoint")
            && matches!(&item.action, tr::PlanAction::Skip(reason) if reason.contains("Invalid server URL"))
    }));
    assert!(plan.items.iter().any(|item| {
        item.label.contains("Duplicate One")
            && matches!(&item.action, tr::PlanAction::Skip(reason) if reason.contains("Duplicate in source"))
    }));
    assert!(
        plan.warnings
            .iter()
            .any(|warning| warning.contains("Missing Conn"))
    );

    let outcome = apply_to(&plan, &targets(&root.join("target")), &mut state);
    assert!(outcome.report.changed);
    // Local connection and active server are untouched (including its password).
    assert_eq!(state.connections.active.as_deref(), Some("conn:1"));
    let local = state.connections.find("conn:1").unwrap();
    assert_eq!(local.endpoint, "http://127.0.0.1:4200");
    assert_eq!(local.password.as_deref(), Some("local-password"));
    // The imported connection got a fresh id.
    let imported = state
        .connections
        .connections
        .iter()
        .find(|connection| connection.name == "Source One")
        .unwrap();
    assert_ne!(imported.id, "conn:1");
    assert!(imported.password.is_none());
    // Project on the imported connection points at the fresh id.
    let on_conn = state
        .workspace
        .projects
        .iter()
        .find(|project| project.name == "On Conn")
        .unwrap();
    assert_eq!(on_conn.server.as_deref(), Some(imported.id.as_str()));
    // Project whose connection was missing is remapped to the local server (None).
    let missing = state
        .workspace
        .projects
        .iter()
        .find(|project| project.name == "Missing Conn")
        .unwrap();
    assert!(missing.server.is_none());
    assert_eq!(missing.canonical, "/srv/missing-conn");
    assert_eq!(state.workspace.projects.len(), 3);
}

#[test]
fn keybinding_conflicts_and_invalid_entries_keep_local_shortcuts() {
    let mut source_settings = Settings::default();
    source_settings
        .keybindings
        .insert("palette".into(), "Mod+Shift+P".into()); // free -> add
    source_settings
        .keybindings
        .insert("new-session".into(), "Mod+K".into()); // conflicts with default palette
    source_settings
        .keybindings
        .insert("search".into(), "Mod+Alt+S".into()); // free -> add
    source_settings
        .keybindings
        .insert("terminal".into(), "Nope+Q".into()); // invalid
    source_settings
        .keybindings
        .insert("not-a-command".into(), "Mod+Q".into()); // unknown id
    source_settings
        .keybindings
        .insert("toggle-sidebar".into(), "Mod+Alt+B".into()); // local override exists -> keep local

    let mut local = Settings::default();
    local
        .keybindings
        .insert("toggle-sidebar".into(), "Mod+Shift+B".into());

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("source");
    std::fs::create_dir_all(&dir).unwrap();
    write_json(
        &dir.join("settings.json"),
        &serde_json::to_value(&source_settings).unwrap(),
    );

    let source = load_source(&dir).unwrap();
    let mut state = empty_current();
    state.settings = local.clone();
    let plan = preview_plan(&source, &state, &ImportOptions::default());

    let palette_item = plan
        .items
        .iter()
        .find(|item| item.label.starts_with("Shortcut: Open command palette"))
        .unwrap();
    assert!(palette_item.action == tr::PlanAction::Add);
    let kept_item = plan
        .items
        .iter()
        .find(|item| item.label == "Shortcut: Toggle sidebar")
        .unwrap();
    assert!(matches!(&kept_item.action, tr::PlanAction::Skip(reason) if reason.contains("local")));
    let new_session = plan
        .items
        .iter()
        .find(|item| item.label == "Shortcut: New session")
        .unwrap();
    assert!(
        matches!(&new_session.action, tr::PlanAction::Skip(reason) if reason.contains("Conflicts"))
    );
    let search = plan
        .items
        .iter()
        .find(|item| item.label.starts_with("Shortcut: Search sessions"))
        .unwrap();
    assert!(search.action == tr::PlanAction::Add);
    let terminal = plan
        .items
        .iter()
        .find(|item| item.label == "Shortcut: Toggle terminal")
        .unwrap();
    assert!(matches!(&terminal.action, tr::PlanAction::Skip(reason) if reason.contains("Invalid")));
    let unknown = plan
        .items
        .iter()
        .find(|item| item.label.contains("not-a-command"))
        .unwrap();
    assert!(matches!(&unknown.action, tr::PlanAction::Skip(reason) if reason.contains("Unknown")));
    assert!(
        plan.warnings
            .iter()
            .any(|warning| warning.contains("conflicts with"))
    );
    assert!(
        plan.warnings
            .iter()
            .any(|warning| warning.contains("not a RustChamber command"))
    );

    let outcome = apply_to(&plan, &targets(&temp.path().join("target")), &mut state);
    assert!(outcome.report.changed);
    // Local override kept, conflicting/invalid entries dropped, free ones added.
    assert_eq!(
        state
            .settings
            .keybindings
            .get("toggle-sidebar")
            .map(String::as_str),
        Some("Mod+Shift+B")
    );
    assert_eq!(
        state
            .settings
            .keybindings
            .get("palette")
            .map(String::as_str),
        Some("Mod+Shift+P")
    );
    assert!(!state.settings.keybindings.contains_key("new-session"));
    assert_eq!(
        state.settings.keybindings.get("search").map(String::as_str),
        Some("Mod+Alt+S")
    );
    assert!(!state.settings.keybindings.contains_key("terminal"));
    assert!(!state.settings.keybindings.contains_key("not-a-command"));
}

#[test]
fn unknown_theme_ids_are_skipped_and_local_themes_are_kept() {
    let mut source_settings = Settings::default();
    source_settings.appearance.dark_theme = "not-a-builtin-dark".into();
    source_settings.appearance.light_theme = "github-light".into();
    source_settings.appearance.ui_scale = 1.15;
    source_settings.accent = Some("not-a-color".into());

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("source");
    std::fs::create_dir_all(&dir).unwrap();
    write_json(
        &dir.join("settings.json"),
        &serde_json::to_value(&source_settings).unwrap(),
    );

    let mut state = empty_current();
    state.settings.appearance.dark_theme = "dracula-dark".into();
    state.settings.accent = Some("#123456".into());

    let source = load_source(&dir).unwrap();
    let options = ImportOptions {
        replace_appearance: true,
        ..ImportOptions::default()
    };
    let plan = preview_plan(&source, &state, &options);
    assert!(
        plan.warnings
            .iter()
            .any(|warning| warning.contains("not-a-builtin-dark"))
    );
    assert!(
        plan.warnings
            .iter()
            .any(|warning| warning.contains("not a valid #RRGGBB color"))
    );
    assert!(
        plan.items
            .iter()
            .any(|item| item.label == "Accent color" && !item.action.is_change())
    );

    let outcome = apply_to(&plan, &targets(&temp.path().join("target")), &mut state);
    assert!(outcome.report.changed);
    // Unknown dark theme falls back to the local dark theme; valid light theme applies.
    assert_eq!(state.settings.appearance.dark_theme, "dracula-dark");
    assert_eq!(state.settings.appearance.light_theme, "github-light");
    assert_eq!(state.settings.appearance.ui_scale, 1.15);
    // Invalid accent keeps the local one.
    assert_eq!(state.settings.accent.as_deref(), Some("#123456"));
}

#[test]
fn opencode_maps_only_builtin_theme_ids_and_copies_snippets_only_on_opt_in() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let opencode = root.join("opencode");
    std::fs::create_dir_all(opencode.join("snippets")).unwrap();
    std::fs::create_dir_all(opencode.join("themes")).unwrap();
    std::fs::write(
        opencode.join("opencode.jsonc"),
        r#"{
            // OpenCode settings with comments and a trailing comma
            "theme": "nord-dark",
            "provider": { "openai": { "apiKey": "sk-never-imported" } },
        }"#,
    )
    .unwrap();
    std::fs::write(opencode.join("themes/custom.json"), "{}").unwrap();
    std::fs::write(
        opencode.join("snippets/release.md"),
        "---\naliases: [ship]\n---\nShip it",
    )
    .unwrap();
    std::fs::write(opencode.join("snippets/new-one.md"), "Fresh snippet").unwrap();

    // A second config with a non-builtin theme id.
    let unknown_theme_dir = root.join("opencode-unknown");
    std::fs::create_dir_all(&unknown_theme_dir).unwrap();
    std::fs::write(
        unknown_theme_dir.join("opencode.json"),
        r#"{"theme": "opencode"}"#,
    )
    .unwrap();

    let source = load_source(&opencode).unwrap();
    assert_eq!(source.kind, SourceKind::OpenCode);

    // Target snippets folder already has release.md, which must never be overwritten.
    let target = targets(&root.join("target"));
    std::fs::create_dir_all(&target.snippets_dir).unwrap();
    std::fs::write(target.snippets_dir.join("release.md"), "OLD LOCAL SNIPPET").unwrap();

    let mut state = empty_current();
    let mut current = state.clone();
    current.existing_snippets = tr::existing_snippet_names(&target.snippets_dir);
    let default_plan = preview_plan(&source, &current, &ImportOptions::default());
    assert!(default_plan.items.iter().any(|item| {
        item.label.contains("Theme") && matches!(&item.action, tr::PlanAction::Skip(reason) if reason.contains("Replace appearance"))
    }));
    assert!(default_plan.items.iter().any(|item| {
        item.label == "Snippet \"#new-one\"" && matches!(&item.action, tr::PlanAction::Skip(reason) if reason.contains("Copy snippets"))
    }));
    assert!(!default_plan.has_changes());

    let all_on = ImportOptions {
        replace_appearance: true,
        copy_snippets: true,
        ..ImportOptions::default()
    };
    let plan = preview_plan(&source, &current, &all_on);
    assert!(plan.has_changes());
    assert!(plan.items.iter().any(|item| {
        item.label == "Snippet \"#release\""
            && matches!(&item.action, tr::PlanAction::Skip(reason) if reason.contains("already exists"))
    }));
    let outcome = apply_to(&plan, &target, &mut state);
    assert!(outcome.report.changed);
    assert_eq!(state.settings.appearance.dark_theme, "nord-dark");
    // Existing snippet untouched, new snippet copied, never writes opencode.json.
    assert_eq!(
        std::fs::read_to_string(target.snippets_dir.join("release.md")).unwrap(),
        "OLD LOCAL SNIPPET"
    );
    assert_eq!(
        std::fs::read_to_string(target.snippets_dir.join("new-one.md")).unwrap(),
        "Fresh snippet"
    );
    assert_eq!(outcome.report.snippets_copied, vec!["new-one".to_string()]);
    assert!(outcome.report.snippets_skipped.is_empty());
    assert!(!root.join("target/opencode/opencode.json").exists());
    // OpenCode source folder is untouched.
    assert!(opencode.join("opencode.jsonc").is_file());
    assert!(!opencode.join("opencode.json").exists());
    // Provider credentials were never part of the plan or report.
    assert_tree_lacks(&target.config_root, "sk-never-imported");

    // Non-builtin theme id is skipped with a warning.
    let unknown_source = load_source(&unknown_theme_dir).unwrap();
    let plan = preview_plan(
        &unknown_source,
        &empty_current(),
        &ImportOptions {
            replace_appearance: true,
            ..ImportOptions::default()
        },
    );
    assert!(!plan.has_changes());
    assert!(
        plan.warnings
            .iter()
            .any(|warning| warning.contains("\"opencode\""))
    );
    assert!(plan.items.iter().any(|item| {
        item.label == "Theme \"opencode\""
            && matches!(&item.action, tr::PlanAction::Skip(reason) if reason.contains("Not a built-in"))
    }));
}

#[test]
fn openchamber_is_best_effort_with_an_honest_report() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let dir = root.join("openchamber");
    std::fs::create_dir_all(dir.join("prompts")).unwrap();
    std::fs::write(dir.join("openchamber.db"), "sqlite-bytes").unwrap();
    std::fs::write(
        dir.join("settings.json"),
        serde_json::to_string(&serde_json::json!({
            "darkTheme": "dracula-dark",
            "theme": "dracula-dark",
            "draftStarters": ["command:deploy", "  "],
            "hiddenProviders": ["openai"],
            "keybindings": {"palette": "Mod+Shift+K"},
            "unknownFeature": true
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(dir.join("prompts/review.md"), "Review this").unwrap();

    let source = load_source(&dir).unwrap();
    assert_eq!(source.kind, SourceKind::OpenChamber);
    assert!(
        source
            .warnings
            .iter()
            .any(|warning| warning.contains("best effort"))
    );
    assert!(
        source
            .warnings
            .iter()
            .any(|warning| warning.contains("openchamber.db"))
    );

    let plan = preview_plan(
        &source,
        &empty_current(),
        &ImportOptions {
            replace_appearance: true,
            ..ImportOptions::default()
        },
    );
    assert!(
        plan.items
            .iter()
            .any(|item| item.label.contains("Theme") && item.action == tr::PlanAction::Replace)
    );
    assert!(plan.items.iter().any(|item| item.label.contains("Draft starters") && item.action == tr::PlanAction::Add));
    assert!(
        plan.items
            .iter()
            .any(|item| item.label.contains("Hidden providers")
                && item.action == tr::PlanAction::Add)
    );
    assert!(plan.items.iter().any(
        |item| item.label.starts_with("Shortcut: Open command palette")
            && item.action == tr::PlanAction::Add
    ));
    assert!(plan.items.iter().any(|item| {
        item.label == "Snippet \"#review\"" && matches!(&item.action, tr::PlanAction::Skip(reason) if reason.contains("Copy snippets"))
    }));

    let mut state = empty_current();
    let outcome = apply_to(&plan, &targets(&root.join("target")), &mut state);
    assert!(outcome.report.changed);
    assert_eq!(state.settings.appearance.dark_theme, "dracula-dark");
    assert_eq!(
        state.settings.draft_starters,
        vec!["command:deploy".to_string()]
    );
    assert_eq!(state.settings.hidden_providers, vec!["openai".to_string()]);
    assert!(
        outcome
            .report
            .warnings
            .iter()
            .any(|warning| warning.contains("not understood"))
    );
}

// ---------------------------------------------------------------------------
// Backup, permissions, path helpers
// ---------------------------------------------------------------------------

#[test]
fn backup_is_written_before_overwriting_and_preserves_previous_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let target = targets(&root.join("target"));
    std::fs::create_dir_all(&target.config_root).unwrap();
    let old_workspace = WorkspaceStore::default();
    write_json(
        &target.config_root.join("workspace.json"),
        &serde_json::to_value(&old_workspace).unwrap(),
    );
    let mut old_settings = Settings::default();
    old_settings.appearance.dark_theme = "dracula-dark".into();
    write_json(
        &target.config_root.join("settings.json"),
        &serde_json::to_value(&old_settings).unwrap(),
    );
    let mut old_connections = ConnectionsStore::default();
    old_connections.connections.push(sample_connection(
        "conn:local",
        "Local",
        "http://127.0.0.1:4100",
        Some("LOCAL_SECRET_IN_BACKUP"),
    ));
    write_json(
        &target.config_root.join("connections.json"),
        &serde_json::to_value(&old_connections).unwrap(),
    );

    let project_dir = root.join("project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let mut source_ws = WorkspaceStore::default();
    source_ws.add_local_project(&project_dir.to_string_lossy(), Some("Project"));
    let source_dir = root.join("source");
    std::fs::create_dir_all(&source_dir).unwrap();
    write_json(
        &source_dir.join("workspace.json"),
        &serde_json::to_value(&source_ws).unwrap(),
    );
    let mut source_settings = Settings::default();
    source_settings.appearance.dark_theme = "nord-dark".into();
    write_json(
        &source_dir.join("settings.json"),
        &serde_json::to_value(&source_settings).unwrap(),
    );

    let source = load_source(&source_dir).unwrap();
    let mut state = empty_current();
    state.settings = old_settings.clone();
    state.workspace = old_workspace.clone();
    state.connections = old_connections.clone();
    let options = ImportOptions {
        replace_appearance: true,
        ..ImportOptions::default()
    };
    let plan = preview_plan(&source, &state, &options);
    let outcome = apply_to(&plan, &target, &mut state);
    let backup = outcome.backup_dir.expect("backup folder");
    assert!(backup.starts_with(target.config_root.join("backups")));
    let name = backup.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with("import-"), "{name}");
    // Backups contain the pre-import files.
    let backed_settings: Settings =
        serde_json::from_str(&std::fs::read_to_string(backup.join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(backed_settings.appearance.dark_theme, "dracula-dark");
    let backed_workspace: WorkspaceStore =
        serde_json::from_str(&std::fs::read_to_string(backup.join("workspace.json")).unwrap())
            .unwrap();
    assert!(
        backed_workspace.projects.is_empty(),
        "backup has the pre-import workspace"
    );
    let backed_connections: ConnectionsStore =
        serde_json::from_str(&std::fs::read_to_string(backup.join("connections.json")).unwrap())
            .unwrap();
    assert_eq!(
        backed_connections.connections[0].password.as_deref(),
        Some("LOCAL_SECRET_IN_BACKUP")
    );
    assert!(backup.join("report.json").is_file());
    // Report has no secrets.
    let report = std::fs::read_to_string(backup.join("report.json")).unwrap();
    assert!(!report.contains("LOCAL_SECRET_IN_BACKUP"));
    let report_json: serde_json::Value = serde_json::from_str(&report).unwrap();
    assert_eq!(report_json["changed"], true);
    assert_eq!(report_json["backup"], serde_json::json!(name));
    assert_eq!(report_json["format"], "rustchamber-import-report");
    // Target now holds the imported state; local connection + password survive.
    assert_eq!(state.settings.appearance.dark_theme, "nord-dark");
    assert_eq!(state.connections.connections.len(), 1);
    assert_eq!(
        state.connections.connections[0].password.as_deref(),
        Some("LOCAL_SECRET_IN_BACKUP")
    );

    // A second import in the same millisecond gets its own backup folder name.
    let second_source_dir = root.join("source2");
    std::fs::create_dir_all(&second_source_dir).unwrap();
    let mut second_ws = WorkspaceStore::default();
    let second_dir = root.join("project2");
    std::fs::create_dir_all(&second_dir).unwrap();
    second_ws.add_local_project(&second_dir.to_string_lossy(), Some("Second"));
    write_json(
        &second_source_dir.join("workspace.json"),
        &serde_json::to_value(&second_ws).unwrap(),
    );
    let second_source = load_source(&second_source_dir).unwrap();
    let second_plan = preview_plan(&second_source, &state, &ImportOptions::default());
    let second_outcome = apply_to(&second_plan, &target, &mut state);
    assert_ne!(second_outcome.backup_dir.unwrap(), backup);
    let backups = std::fs::read_dir(target.config_root.join("backups"))
        .unwrap()
        .count();
    assert_eq!(backups, 2);
}

#[test]
fn workspace_and_connections_path_helpers_roundtrip() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();

    let mut workspace = WorkspaceStore::default();
    let project_dir = root.join("project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let id = workspace.add_local_project(&project_dir.to_string_lossy(), Some("Project"));
    let folder = workspace.create_folder(&id, "Folder");
    workspace.assign_session(&folder, "ses_1");
    let workspace_path = root.join("custom/workspace.json");
    assert!(workspace.save_to(&workspace_path));
    let restored = WorkspaceStore::load_from(&workspace_path);
    assert_eq!(restored.projects.len(), 1);
    assert_eq!(restored.projects[0].id, id);
    assert_eq!(restored.sessions_in_folder(&folder), ["ses_1".to_string()]);
    // Missing path yields defaults.
    assert!(
        WorkspaceStore::load_from(&root.join("absent/workspace.json"))
            .projects
            .is_empty()
    );

    let mut connections = ConnectionsStore::default();
    let conn_id = connections.upsert(
        rchamber_app::ConnectionDraft {
            id: None,
            name: "Dev".into(),
            kind: ConnectionKind::Endpoint,
            value: "http://127.0.0.1:4100".into(),
            remote_directory: String::new(),
            password: Some("secret".into()),
        },
        10.0,
    );
    connections.set_active(Some(conn_id.clone()), 11.0);
    let connections_path = root.join("custom/connections.json");
    assert!(connections.save_to(&connections_path));
    let restored = ConnectionsStore::load_from(&connections_path);
    assert_eq!(restored.connections.len(), 1);
    assert_eq!(restored.connections[0].id, conn_id);
    assert_eq!(restored.connections[0].password.as_deref(), Some("secret"));
    assert_eq!(restored.active_id(), Some(conn_id.as_str()));
    assert!(
        ConnectionsStore::load_from(&root.join("absent/connections.json"))
            .connections
            .is_empty()
    );
}

#[test]
fn extensions_are_reported_not_imported() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let config = root.join("config");
    std::fs::create_dir_all(config.join("extensions/one")).unwrap();
    std::fs::create_dir_all(config.join("extensions/two")).unwrap();
    std::fs::write(config.join("extensions/one/rchamber.json"), "{}").unwrap();
    let project_dir = root.join("project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let mut workspace = WorkspaceStore::default();
    workspace.add_local_project(&project_dir.to_string_lossy(), Some("Project"));
    write_json(
        &config.join("workspace.json"),
        &serde_json::to_value(&workspace).unwrap(),
    );

    let source = load_source(&config).unwrap();
    let mut state = empty_current();
    let plan = preview_plan(&source, &state, &ImportOptions::default());
    let extension_items = find_group(&plan, "Extensions");
    assert_eq!(extension_items.len(), 1);
    assert_eq!(extension_items[0].label, "Extensions (2)");
    assert!(!extension_items[0].action.is_change());
    assert!(
        plan.warnings
            .iter()
            .any(|warning| warning.contains("extensions"))
    );
    assert!(
        plan.warnings
            .iter()
            .any(|warning| warning.contains("Extensions were not imported"))
    );
    let target = targets(&root.join("target"));
    let outcome = apply_to(&plan, &target, &mut state);
    assert!(outcome.report.changed);
    assert!(!target.config_root.join("extensions").exists());
}

#[test]
fn key_surfaces_are_not_imported_and_source_settings_do_not_leak_into_target() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source_dir = root.join("source");
    std::fs::create_dir_all(&source_dir).unwrap();
    let mut source_settings = Settings {
        sidebar_width: 99999.0, // clamped into the shell range
        zone_width: 420.0,
        bottom_height: -5.0, // invalid, skipped
        ..Settings::default()
    };
    source_settings
        .key_surfaces
        .entry("session".into())
        .or_default()
        .insert("search".into(), "Mod+Shift+F".into());
    write_json(
        &source_dir.join("settings.json"),
        &serde_json::to_value(&source_settings).unwrap(),
    );

    let source = load_source(&source_dir).unwrap();
    let mut state = empty_current();
    let plan = preview_plan(&source, &state, &ImportOptions::default());
    assert!(
        plan.warnings
            .iter()
            .any(|warning| warning.contains("adjusted"))
    );
    assert!(
        plan.warnings
            .iter()
            .any(|warning| warning.contains("Bottom panel height"))
    );
    let outcome = apply_to(&plan, &targets(&root.join("target")), &mut state);
    assert!(outcome.report.changed);
    assert_eq!(state.settings.sidebar_width, 420.0);
    assert_eq!(state.settings.zone_width, 420.0);
    assert_eq!(
        state.settings.bottom_height,
        Settings::default().bottom_height
    );
    assert!(state.settings.key_surfaces.is_empty());
}

#[cfg(unix)]
#[test]
fn imported_and_exported_files_are_private() {
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project_dir = root.join("project");
    std::fs::create_dir_all(&project_dir).unwrap();
    let mut workspace = WorkspaceStore::default();
    workspace.add_local_project(&project_dir.to_string_lossy(), Some("Project"));
    let mut settings = Settings::default();
    settings.appearance.dark_theme = "nord-dark".into();
    let mut connections = ConnectionsStore::default();
    connections.connections.push(sample_connection(
        "conn:1",
        "Dev",
        "http://127.0.0.1:4100",
        Some("EXPORTED_SECRET"),
    ));
    let drafts = HashMap::from([("ses_1".to_string(), "draft".to_string())]);
    let snippets = vec![SourceSnippet {
        name: "review".into(),
        content: "Review".into(),
    }];
    let export = export_bundle(
        &root.join("exports"),
        &ExportRequest {
            settings: &settings,
            workspace: &workspace,
            connections: &connections,
            drafts: &drafts,
            snippets: &snippets,
        },
        &ExportOptions {
            include_drafts: true,
            include_snippets: true,
        },
    )
    .unwrap();
    assert_eq!(mode(&export.dir), 0o700);
    for (path, _) in read_tree(&export.dir) {
        assert_eq!(mode(&path), 0o600, "{}", path.display());
    }

    let source = load_source(&export.dir).unwrap();
    let mut state = empty_current();
    let target = targets(&root.join("target"));
    let plan = preview_plan(
        &source,
        &state,
        &ImportOptions {
            replace_appearance: true,
            include_drafts: true,
            copy_snippets: true,
            keep_missing_paths: false,
        },
    );
    let outcome = apply_to(&plan, &target, &mut state);
    assert_eq!(mode(&target.config_root), 0o700);
    for name in [
        "settings.json",
        "workspace.json",
        "connections.json",
        "drafts.json",
    ] {
        assert_eq!(mode(&target.config_root.join(name)), 0o600, "{name}");
    }
    assert_eq!(mode(&target.snippets_dir.join("review.md")), 0o600);
    let backup = outcome.backup_dir.unwrap();
    assert_eq!(mode(&backup), 0o700);
    assert_eq!(mode(&backup.join("report.json")), 0o600);
}

#[test]
fn export_is_deterministic_about_counts_and_never_marks_secrets_present() {
    let temp = tempfile::tempdir().unwrap();
    let settings = Settings::default();
    let workspace = WorkspaceStore::default();
    let connections = ConnectionsStore::default();
    let drafts = HashMap::new();
    let request = ExportRequest {
        settings: &settings,
        workspace: &workspace,
        connections: &connections,
        drafts: &drafts,
        snippets: &[],
    };
    let ExportOutcome {
        dir,
        manifest,
        report,
        warnings,
    } = export_bundle(
        temp.path(),
        &request,
        &ExportOptions {
            include_drafts: true,
            include_snippets: true,
        },
    )
    .unwrap();
    assert!(warnings.is_empty());
    assert_eq!(manifest.files.len(), 3);
    assert_eq!(report.projects, 0);
    assert_eq!(report.connections, 0);
    assert!(!report.contains_secrets);
    assert!(
        !dir.join("drafts.json").exists(),
        "no drafts file when empty"
    );
    assert!(
        !dir.join("snippets").exists(),
        "no snippets folder when empty"
    );
    // Exported settings are safe defaults.
    let exported: Settings =
        serde_json::from_str(&std::fs::read_to_string(dir.join("settings.json")).unwrap()).unwrap();
    assert_eq!(exported.appearance, settings.appearance);
    assert!(exported.workspace.is_none());
    assert!(exported.endpoint.is_none());
    assert!(exported.password.is_none());
    // Manifest is re-loadable.
    let loaded = load_source(&dir).unwrap();
    assert_eq!(loaded.kind, SourceKind::Bundle);
    let plan = preview_plan(&loaded, &empty_current(), &ImportOptions::default());
    assert!(!plan.has_changes());
    assert_eq!(plan.source().kind, SourceKind::Bundle);
}

#[test]
fn invalid_snippet_names_and_nested_snippet_paths_are_ignored() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let opencode = root.join("opencode");
    std::fs::create_dir_all(opencode.join("snippets/nested")).unwrap();
    std::fs::write(opencode.join("snippets/good.md"), "Good").unwrap();
    std::fs::write(opencode.join("snippets/bad name!.md"), "Bad").unwrap();
    std::fs::write(opencode.join("snippets/nested/evil.md"), "Evil").unwrap();

    let source = load_source(&opencode).unwrap();
    assert_eq!(source.kind, SourceKind::OpenCode);
    assert!(
        source
            .warnings
            .iter()
            .any(|warning| warning.contains("bad name!.md"))
    );
    let plan = preview_plan(
        &source,
        &empty_current(),
        &ImportOptions {
            copy_snippets: true,
            ..ImportOptions::default()
        },
    );
    assert!(plan.has_changes());
    assert!(
        plan.items
            .iter()
            .any(|item| item.label == "Snippet \"#good\"" && item.action == tr::PlanAction::Add)
    );
    assert!(!plan.items.iter().any(|item| item.label.contains("evil")));
    let target = targets(&root.join("target"));
    let mut state = empty_current();
    let outcome = apply_to(&plan, &target, &mut state);
    assert_eq!(outcome.report.snippets_copied, vec!["good".to_string()]);
    assert!(target.snippets_dir.join("good.md").is_file());
    assert!(!target.snippets_dir.join("bad name!.md").exists());
    assert!(!target.snippets_dir.join("nested").exists());
    assert!(!target.snippets_dir.join("evil.md").exists());

    // Export refuses unsafe snippet names as well.
    let settings = Settings::default();
    let workspace = WorkspaceStore::default();
    let connections = ConnectionsStore::default();
    let drafts = HashMap::new();
    let snippets = vec![
        SourceSnippet {
            name: "../evil".into(),
            content: "Evil".into(),
        },
        SourceSnippet {
            name: "safe".into(),
            content: "Safe".into(),
        },
    ];
    let export = export_bundle(
        &root.join("exports"),
        &ExportRequest {
            settings: &settings,
            workspace: &workspace,
            connections: &connections,
            drafts: &drafts,
            snippets: &snippets,
        },
        &ExportOptions {
            include_drafts: false,
            include_snippets: true,
        },
    )
    .unwrap();
    assert!(!export.warnings.is_empty());
    assert_eq!(export.report.snippets, 1);
    assert!(export.dir.join("snippets/safe.md").is_file());
    assert!(!root.join("exports/evil.md").exists());
    assert!(!export.dir.join("snippets/evil.md").exists());
}

#[test]
fn plan_items_keep_their_data_private_and_warnings_deduplicate() {
    let mut source_ws = WorkspaceStore::default();
    source_ws.projects.push(project("dir:/x", "/x", "X"));
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("config");
    std::fs::create_dir_all(&dir).unwrap();
    write_json(
        &dir.join("workspace.json"),
        &serde_json::to_value(&source_ws).unwrap(),
    );
    let source = load_source(&dir).unwrap();
    let mut current = empty_current();
    let keep_on = ImportOptions {
        keep_missing_paths: true,
        ..ImportOptions::default()
    };
    let plan = preview_plan(&source, &current, &keep_on);
    assert!(
        plan.items
            .iter()
            .any(|item| item.label.contains("X") && item.action == tr::PlanAction::Add)
    );
    // An empty source is a no-op.
    let empty = load_source(temp.path()).unwrap();
    assert_eq!(empty.kind, SourceKind::Unknown);
    let empty_plan = preview_plan(&empty, &current, &ImportOptions::default());
    assert!(!empty_plan.has_changes());
    // Applying a no-op leaves state and files untouched.
    current.settings.sidebar_width = 333.0;
    let before = current.settings.clone();
    let target = targets(&temp.path().join("target"));
    let outcome = apply_to(&empty_plan, &target, &mut current);
    assert!(!outcome.report.changed);
    assert!(!target.config_root.exists(), "no files written for a no-op");
    assert_eq!(current.settings.sidebar_width, before.sidebar_width);
    // One project plus its order entry.
    assert_eq!(plan.additions(), 2);
    assert_eq!(plan.source().kind, SourceKind::RustChamberConfig);
}

// ---------------------------------------------------------------------------
// Headless CLI entry points (used by `rchamber import` / `rchamber export`)
// ---------------------------------------------------------------------------

#[test]
fn cli_import_dry_run_apply_and_merge_share_the_engine_and_roundtrip_export() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let project_dir = root.join("work/alpha");
    std::fs::create_dir_all(&project_dir).unwrap();

    let source_config = root.join("source/rustchamber");
    std::fs::create_dir_all(&source_config).unwrap();
    let source_settings = Settings {
        appearance: rchamber_ui::theme_store::ThemeSettings {
            dark_theme: "dracula-dark".into(),
            light_theme: "github-light".into(),
            ..Default::default()
        },
        accent: Some("#224466".into()),
        sidebar_width: 300.0,
        draft_starters: vec!["command:deploy".into()],
        ..Settings::default()
    };
    write_json(
        &source_config.join("settings.json"),
        &serde_json::to_value(&source_settings).unwrap(),
    );

    let mut source_ws = WorkspaceStore::default();
    let alpha_id = source_ws.add_local_project(&project_dir.to_string_lossy(), Some("Alpha"));
    let folder = source_ws.create_folder(&alpha_id, "Inbox");
    source_ws.assign_session(&folder, "ses_1");
    source_ws
        .new_session_drafts
        .insert(alpha_id.clone(), "new session draft".into());
    source_ws
        .new_session_drafts
        .insert("chats".into(), "chats draft".into());
    source_ws.mark_active_project(&alpha_id);
    write_json(
        &source_config.join("workspace.json"),
        &serde_json::to_value(&source_ws).unwrap(),
    );

    let mut source_connections = ConnectionsStore::default();
    source_connections.connections.push(sample_connection(
        "conn:remote",
        "Prod",
        "https://prod.example.com",
        Some("CLI_SECRET_PW"),
    ));
    source_connections.active = Some("conn:remote".into());
    write_json(
        &source_config.join("connections.json"),
        &serde_json::to_value(&source_connections).unwrap(),
    );
    write_json(
        &source_config.join("drafts.json"),
        &serde_json::json!({"drafts": {"ses_1": "chat draft"}}),
    );

    let source_snippets = root.join("source/opencode/snippets");
    std::fs::create_dir_all(&source_snippets).unwrap();
    std::fs::write(source_snippets.join("review.md"), "Review it").unwrap();

    // CLI export writes directly into a fresh folder.
    let bundle = root.join("bundle");
    let export = cli_export(&CliExportRequest {
        destination: &bundle,
        config_root: &source_config,
        options: ExportOptions {
            include_drafts: true,
            include_snippets: true,
        },
        snippets_dir: Some(&source_snippets),
    })
    .expect("cli export should succeed");
    assert_eq!(export.dir, bundle);
    assert!(bundle.join("manifest.json").is_file());
    assert_eq!(export.report.passwords_removed, 1);
    assert_tree_lacks(&bundle, "CLI_SECRET_PW");
    assert_eq!(
        std::fs::read_to_string(bundle.join("snippets/review.md")).unwrap(),
        "Review it"
    );

    // Dry run by default: plan only, nothing written to the target.
    let target_config = root.join("target/rustchamber");
    let target_snippets = root.join("target/opencode/snippets");
    let dry = cli_import(&CliImportRequest {
        source: &bundle,
        apply: false,
        options: ImportOptions::default(),
        config_root: &target_config,
        snippets_dir: Some(&target_snippets),
    })
    .expect("dry run should succeed");
    assert!(dry.outcome().is_none());
    let dry_plan = dry.plan();
    assert!(dry_plan.has_changes());
    assert!(
        dry_plan
            .items
            .iter()
            .any(|item| item.label.contains("Alpha") && item.action == tr::PlanAction::Add)
    );
    assert!(dry_plan.items.iter().any(|item| {
        item.group == "Prompts"
            && matches!(&item.action, tr::PlanAction::Skip(reason) if reason.contains("Include drafts"))
    }));
    assert!(dry_plan.items.iter().any(|item| {
        item.label == "Snippet \"#review\""
            && matches!(&item.action, tr::PlanAction::Skip(reason) if reason.contains("Copy snippets"))
    }));
    assert!(
        !target_config.exists(),
        "dry run must not create config files"
    );
    assert!(!target_snippets.exists(), "dry run must not copy snippets");

    // Apply: writes files, backup, settings and snippets; strips source password.
    let applied = cli_import(&CliImportRequest {
        source: &bundle,
        apply: true,
        options: ImportOptions {
            replace_appearance: true,
            include_drafts: true,
            copy_snippets: true,
            keep_missing_paths: false,
        },
        config_root: &target_config,
        snippets_dir: Some(&target_snippets),
    })
    .expect("apply should succeed");
    let outcome = applied.outcome().expect("apply outcome");
    assert!(outcome.report.changed);
    let backup = outcome.backup_dir.as_ref().expect("backup directory");
    assert!(backup.starts_with(target_config.join("backups")));
    assert!(backup.join("report.json").is_file());
    for name in [
        "settings.json",
        "workspace.json",
        "connections.json",
        "drafts.json",
    ] {
        assert!(
            outcome.report.files_written.contains(&name.to_string()),
            "missing {name} in {:?}",
            outcome.report.files_written
        );
        assert!(target_config.join(name).is_file(), "{name} not written");
    }
    assert_eq!(outcome.report.snippets_copied, vec!["review".to_string()]);

    let state = load_local_state(&target_config, &target_snippets).unwrap();
    assert_eq!(state.settings.appearance, source_settings.appearance);
    assert_eq!(state.settings.accent.as_deref(), Some("#224466"));
    assert_eq!(state.settings.sidebar_width, 300.0);
    assert_eq!(
        state.settings.draft_starters,
        vec!["command:deploy".to_string()]
    );
    assert_eq!(state.workspace.projects.len(), 1);
    assert_eq!(state.workspace.projects[0].name, "Alpha");
    assert_eq!(state.workspace.projects[0].id, alpha_id);
    assert_eq!(state.workspace.folders.len(), 1);
    assert_eq!(
        state
            .workspace
            .folder_sessions
            .get(&state.workspace.folders[0].id),
        Some(&vec!["ses_1".to_string()])
    );
    assert_eq!(
        state
            .workspace
            .new_session_drafts
            .get(&alpha_id)
            .map(String::as_str),
        Some("new session draft")
    );
    assert_eq!(
        state
            .workspace
            .new_session_drafts
            .get("chats")
            .map(String::as_str),
        Some("chats draft")
    );
    assert_eq!(
        state.workspace.active_project_id.as_deref(),
        Some(alpha_id.as_str())
    );
    assert_eq!(
        state.drafts.get("ses_1").map(String::as_str),
        Some("chat draft")
    );
    assert_eq!(state.connections.connections.len(), 1);
    assert!(state.connections.connections[0].password.is_none());
    assert!(state.connections.active.is_none());
    assert_tree_lacks(&target_config, "CLI_SECRET_PW");
    assert_eq!(
        std::fs::read_to_string(target_snippets.join("review.md")).unwrap(),
        "Review it"
    );

    // Applying the same bundle again is a clean no-op with no new backup.
    let again = cli_import(&CliImportRequest {
        source: &bundle,
        apply: true,
        options: ImportOptions {
            replace_appearance: true,
            include_drafts: true,
            copy_snippets: true,
            keep_missing_paths: false,
        },
        config_root: &target_config,
        snippets_dir: Some(&target_snippets),
    })
    .expect("second apply should succeed");
    assert!(!again.plan().has_changes());
    let again_outcome = again.outcome().expect("apply outcome");
    assert!(!again_outcome.report.changed);
    assert!(again_outcome.backup_dir.is_none());
    assert_eq!(
        std::fs::read_dir(target_config.join("backups"))
            .unwrap()
            .count(),
        1,
        "a no-op apply creates no backup"
    );

    // Default merge keeps local appearance, drafts off, snippets off, and keeps
    // existing local connections (including their passwords and active server).
    let merge_config = root.join("merge/rustchamber");
    std::fs::create_dir_all(&merge_config).unwrap();
    let local_settings = Settings {
        appearance: rchamber_ui::theme_store::ThemeSettings {
            dark_theme: "nord-dark".into(),
            ..Default::default()
        },
        ..Settings::default()
    };
    write_json(
        &merge_config.join("settings.json"),
        &serde_json::to_value(&local_settings).unwrap(),
    );
    let mut local_connections = ConnectionsStore::default();
    local_connections.connections.push(sample_connection(
        "conn:local",
        "Local",
        "http://127.0.0.1:4100",
        Some("LOCAL_KEEP_PW"),
    ));
    local_connections.active = Some("conn:local".into());
    write_json(
        &merge_config.join("connections.json"),
        &serde_json::to_value(&local_connections).unwrap(),
    );
    let merge_snippets = root.join("merge/opencode/snippets");
    let merged = cli_import(&CliImportRequest {
        source: &bundle,
        apply: true,
        options: ImportOptions::default(),
        config_root: &merge_config,
        snippets_dir: Some(&merge_snippets),
    })
    .expect("merge apply should succeed");
    assert!(merged.outcome().expect("apply outcome").report.changed);
    let state = load_local_state(&merge_config, &merge_snippets).unwrap();
    assert_eq!(
        state.settings.appearance.dark_theme, "nord-dark",
        "--merge keeps the local appearance"
    );
    assert_eq!(state.workspace.projects.len(), 1);
    assert!(state.workspace.new_session_drafts.is_empty());
    assert!(state.drafts.is_empty());
    assert_eq!(state.connections.connections.len(), 2);
    assert_eq!(state.connections.active.as_deref(), Some("conn:local"));
    let local = state.connections.find("conn:local").unwrap();
    assert_eq!(local.password.as_deref(), Some("LOCAL_KEEP_PW"));
    let imported = state
        .connections
        .connections
        .iter()
        .find(|connection| connection.id == "conn:remote")
        .unwrap();
    assert!(imported.password.is_none());
    assert!(!merge_snippets.join("review.md").exists());
    assert_tree_lacks(&merge_config, "CLI_SECRET_PW");
}

#[test]
fn cli_import_refuses_unknown_future_and_corrupt_sources_and_targets() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let target = root.join("target/rustchamber");
    let snippets = root.join("target/opencode/snippets");
    let options = ImportOptions::default();

    // Unrecognized source folder is refused instead of reporting an empty plan.
    let unknown = root.join("random");
    std::fs::create_dir_all(&unknown).unwrap();
    std::fs::write(unknown.join("notes.txt"), "hi").unwrap();
    let error = cli_import(&CliImportRequest {
        source: &unknown,
        apply: false,
        options: options.clone(),
        config_root: &target,
        snippets_dir: Some(&snippets),
    })
    .unwrap_err();
    assert!(
        error.contains("not a recognized import source") || error.contains("does not contain"),
        "{error}"
    );
    assert!(!target.exists());

    // Future manifest version.
    let future_bundle = root.join("future-bundle");
    std::fs::create_dir_all(&future_bundle).unwrap();
    write_json(&future_bundle.join("manifest.json"), &bundle_manifest(99));
    let error = cli_import(&CliImportRequest {
        source: &future_bundle,
        apply: false,
        options: options.clone(),
        config_root: &target,
        snippets_dir: Some(&snippets),
    })
    .unwrap_err();
    assert!(error.contains("format version 99"), "{error}");
    assert!(!target.exists());

    // Future workspace version inside a config source folder.
    let future_config = root.join("future-config");
    std::fs::create_dir_all(&future_config).unwrap();
    write_json(
        &future_config.join("workspace.json"),
        &serde_json::json!({"version": WORKSPACE_VERSION + 1, "projects": []}),
    );
    let error = cli_import(&CliImportRequest {
        source: &future_config,
        apply: false,
        options: options.clone(),
        config_root: &target,
        snippets_dir: Some(&snippets),
    })
    .unwrap_err();
    assert!(error.contains("newer RustChamber"), "{error}");

    // A valid but empty bundle for target-state corruption checks.
    let empty = export_bundle(
        &root.join("export-tmp"),
        &ExportRequest {
            settings: &Settings::default(),
            workspace: &WorkspaceStore::default(),
            connections: &ConnectionsStore::default(),
            drafts: &HashMap::new(),
            snippets: &[],
        },
        &ExportOptions::default(),
    )
    .unwrap();

    // Corrupt target files are refused without being moved or overwritten.
    std::fs::create_dir_all(&target).unwrap();
    for (name, contents, expected) in [
        (
            "workspace.json",
            "not json",
            "workspace.json could not be read",
        ),
        ("settings.json", "{bad", "settings.json could not be read"),
        (
            "connections.json",
            "nope",
            "connections.json could not be read",
        ),
    ] {
        std::fs::write(target.join(name), contents).unwrap();
        let error = cli_import(&CliImportRequest {
            source: &empty.dir,
            apply: false,
            options: options.clone(),
            config_root: &target,
            snippets_dir: Some(&snippets),
        })
        .unwrap_err();
        assert!(error.contains(expected), "{name}: {error}");
        assert_eq!(
            std::fs::read_to_string(target.join(name)).unwrap(),
            contents
        );
        std::fs::remove_file(target.join(name)).unwrap();
    }
    // Drafts are only read/unsealed when drafts are opted in. A corrupt
    // drafts.json is ignored without --include-drafts and refused with it.
    std::fs::write(target.join("drafts.json"), "nope").unwrap();
    let ignored = cli_import(&CliImportRequest {
        source: &empty.dir,
        apply: false,
        options: options.clone(),
        config_root: &target,
        snippets_dir: Some(&snippets),
    })
    .unwrap();
    assert!(!ignored.plan().has_changes());
    let error = cli_import(&CliImportRequest {
        source: &empty.dir,
        apply: false,
        options: ImportOptions {
            include_drafts: true,
            ..options.clone()
        },
        config_root: &target,
        snippets_dir: Some(&snippets),
    })
    .unwrap_err();
    assert!(error.contains("drafts.json could not be read"), "{error}");
    assert_eq!(
        std::fs::read_to_string(target.join("drafts.json")).unwrap(),
        "nope"
    );
    std::fs::remove_file(target.join("drafts.json")).unwrap();
    // Future target workspace is refused and left byte-for-byte untouched.
    let future_workspace = serde_json::json!({"version": WORKSPACE_VERSION + 1}).to_string();
    std::fs::write(target.join("workspace.json"), &future_workspace).unwrap();
    let error = cli_import(&CliImportRequest {
        source: &empty.dir,
        apply: false,
        options: options.clone(),
        config_root: &target,
        snippets_dir: Some(&snippets),
    })
    .unwrap_err();
    assert!(error.contains("newer RustChamber"), "{error}");
    assert_eq!(
        std::fs::read_to_string(target.join("workspace.json")).unwrap(),
        future_workspace
    );
    std::fs::remove_file(target.join("workspace.json")).unwrap();

    // With a clean target the valid empty bundle plans no changes and writes nothing.
    let clean = cli_import(&CliImportRequest {
        source: &empty.dir,
        apply: false,
        options,
        config_root: &target,
        snippets_dir: Some(&snippets),
    })
    .unwrap();
    assert!(!clean.plan().has_changes());
    assert!(clean.outcome().is_none());
    assert!(!snippets.exists());
}

#[test]
fn cli_export_refuses_non_empty_directories_and_strips_secrets() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let config = root.join("config/rustchamber");
    std::fs::create_dir_all(&config).unwrap();
    let settings = Settings {
        password: Some("LEGACY_CLI_SECRET".into()),
        appearance: rchamber_ui::theme_store::ThemeSettings {
            dark_theme: "nord-dark".into(),
            ..Default::default()
        },
        ..Settings::default()
    };
    write_json(
        &config.join("settings.json"),
        &serde_json::to_value(&settings).unwrap(),
    );
    let mut workspace = WorkspaceStore::default();
    workspace
        .new_session_drafts
        .insert("chats".into(), "draft".into());
    write_json(
        &config.join("workspace.json"),
        &serde_json::to_value(&workspace).unwrap(),
    );
    let mut connections = ConnectionsStore::default();
    connections.connections.push(sample_connection(
        "conn:1",
        "Dev",
        "http://127.0.0.1:4100",
        Some("EXPORT_CLI_SECRET"),
    ));
    write_json(
        &config.join("connections.json"),
        &serde_json::to_value(&connections).unwrap(),
    );
    write_json(
        &config.join("drafts.json"),
        &serde_json::json!({"drafts": {"ses_1": "unsent"}}),
    );

    let snippet_dir = root.join("snippets-src");
    std::fs::create_dir_all(&snippet_dir).unwrap();
    std::fs::write(snippet_dir.join("ship.md"), "Ship it").unwrap();
    std::fs::write(snippet_dir.join("bad name.md"), "bad").unwrap();

    // A fresh nested destination is created and written directly.
    let fresh = root.join("fresh/nested/bundle");
    let outcome = cli_export(&CliExportRequest {
        destination: &fresh,
        config_root: &config,
        options: ExportOptions::default(),
        snippets_dir: Some(&snippet_dir),
    })
    .expect("export should succeed");
    assert_eq!(outcome.dir, fresh);
    assert!(fresh.join("manifest.json").is_file());
    assert!(fresh.join("snippets/ship.md").is_file());
    assert!(!fresh.join("drafts.json").exists(), "drafts are opt-in");
    let default_workspace: WorkspaceStore =
        serde_json::from_str(&std::fs::read_to_string(fresh.join("workspace.json")).unwrap())
            .unwrap();
    assert!(
        default_workspace.new_session_drafts.is_empty(),
        "default exports omit new-session drafts too"
    );
    assert!(
        !std::fs::read_to_string(fresh.join("workspace.json"))
            .unwrap()
            .contains("\"chats\"")
    );
    assert_eq!(outcome.report.passwords_removed, 1);
    assert_eq!(outcome.report.snippets, 1);
    assert!(
        outcome
            .warnings
            .iter()
            .any(|warning| warning.contains("bad name.md"))
    );
    assert_tree_lacks(&fresh, "EXPORT_CLI_SECRET");
    assert_tree_lacks(&fresh, "LEGACY_CLI_SECRET");

    // An existing export folder (with manifest.json) is refused and left untouched.
    let manifest_before = std::fs::read_to_string(fresh.join("manifest.json")).unwrap();
    let error = cli_export(&CliExportRequest {
        destination: &fresh,
        config_root: &config,
        options: ExportOptions::default(),
        snippets_dir: Some(&snippet_dir),
    })
    .unwrap_err();
    assert!(error.contains("not empty"), "{error}");
    assert_eq!(
        std::fs::read_to_string(fresh.join("manifest.json")).unwrap(),
        manifest_before
    );

    // A non-empty folder that is not an export is also refused.
    let occupied = root.join("occupied");
    std::fs::create_dir_all(&occupied).unwrap();
    std::fs::write(occupied.join("notes.txt"), "keep").unwrap();
    let error = cli_export(&CliExportRequest {
        destination: &occupied,
        config_root: &config,
        options: ExportOptions::default(),
        snippets_dir: Some(&snippet_dir),
    })
    .unwrap_err();
    assert!(error.contains("not empty"), "{error}");
    assert_eq!(
        std::fs::read_to_string(occupied.join("notes.txt")).unwrap(),
        "keep"
    );

    // An existing empty folder is reused; include_drafts adds drafts.json and
    // workspace new-session drafts, and disabling snippets skips that folder.
    let empty_dir = root.join("empty-folder");
    std::fs::create_dir_all(&empty_dir).unwrap();
    let outcome = cli_export(&CliExportRequest {
        destination: &empty_dir,
        config_root: &config,
        options: ExportOptions {
            include_drafts: true,
            include_snippets: false,
        },
        snippets_dir: Some(&snippet_dir),
    })
    .unwrap();
    assert!(empty_dir.join("drafts.json").is_file());
    assert!(!empty_dir.join("snippets").exists());
    let included_workspace: WorkspaceStore =
        serde_json::from_str(&std::fs::read_to_string(empty_dir.join("workspace.json")).unwrap())
            .unwrap();
    assert_eq!(
        included_workspace
            .new_session_drafts
            .get("chats")
            .map(String::as_str),
        Some("draft")
    );
    assert_eq!(outcome.report.drafts, 1);
    assert_eq!(outcome.report.snippets, 0);

    // A file path is not a folder.
    let file = root.join("file.txt");
    std::fs::write(&file, "x").unwrap();
    let error = cli_export(&CliExportRequest {
        destination: &file,
        config_root: &config,
        options: ExportOptions::default(),
        snippets_dir: Some(&snippet_dir),
    })
    .unwrap_err();
    assert!(error.contains("not a folder"), "{error}");

    // Corrupt local config is refused before creating the destination.
    let corrupt = root.join("corrupt/rustchamber");
    std::fs::create_dir_all(&corrupt).unwrap();
    std::fs::write(corrupt.join("settings.json"), "{bad").unwrap();
    let never_created = root.join("never-created");
    let error = cli_export(&CliExportRequest {
        destination: &never_created,
        config_root: &corrupt,
        options: ExportOptions::default(),
        snippets_dir: Some(&snippet_dir),
    })
    .unwrap_err();
    assert!(error.contains("settings.json"), "{error}");
    assert!(!never_created.exists());

    // A missing config root exports safe defaults (and never reads real paths).
    let no_snippets = root.join("no-snippets");
    let defaults = root.join("defaults");
    let outcome = cli_export(&CliExportRequest {
        destination: &defaults,
        config_root: &root.join("missing/rustchamber"),
        options: ExportOptions::default(),
        snippets_dir: Some(&no_snippets),
    })
    .unwrap();
    assert_eq!(outcome.report.projects, 0);
    assert_eq!(outcome.report.connections, 0);
    assert!(defaults.join("manifest.json").is_file());
}

#[test]
fn export_bundle_omits_new_session_and_chat_drafts_unless_opted_in() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let settings = Settings::default();
    let mut workspace = WorkspaceStore::default();
    workspace
        .new_session_drafts
        .insert("chats".into(), "NEW_SESSION_DRAFT_TEXT".into());
    let mut drafts = HashMap::new();
    drafts.insert("ses_1".into(), "CHAT_DRAFT_TEXT".into());
    let connections = ConnectionsStore::default();
    let request = ExportRequest {
        settings: &settings,
        workspace: &workspace,
        connections: &connections,
        drafts: &drafts,
        snippets: &[],
    };

    let default_export = export_bundle(root, &request, &ExportOptions::default()).unwrap();
    assert!(!default_export.dir.join("drafts.json").exists());
    assert_eq!(default_export.report.drafts, 0);
    let exported_workspace: WorkspaceStore = serde_json::from_str(
        &std::fs::read_to_string(default_export.dir.join("workspace.json")).unwrap(),
    )
    .unwrap();
    assert!(
        exported_workspace.new_session_drafts.is_empty(),
        "default exports must not leak new-session drafts through workspace.json"
    );
    assert_tree_lacks(&default_export.dir, "NEW_SESSION_DRAFT_TEXT");
    assert_tree_lacks(&default_export.dir, "CHAT_DRAFT_TEXT");

    let with_drafts = export_bundle(
        root,
        &request,
        &ExportOptions {
            include_drafts: true,
            include_snippets: false,
        },
    )
    .unwrap();
    assert!(with_drafts.dir.join("drafts.json").is_file());
    assert_eq!(with_drafts.report.drafts, 1);
    let exported_workspace: WorkspaceStore = serde_json::from_str(
        &std::fs::read_to_string(with_drafts.dir.join("workspace.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        exported_workspace
            .new_session_drafts
            .get("chats")
            .map(String::as_str),
        Some("NEW_SESSION_DRAFT_TEXT")
    );
    let exported_drafts: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(with_drafts.dir.join("drafts.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(exported_drafts["drafts"]["ses_1"], "CHAT_DRAFT_TEXT");
}

struct UnavailableStore;

impl SecretStore for UnavailableStore {
    fn backend_label(&self) -> &'static str {
        "unavailable-test"
    }

    fn availability(&self) -> Availability {
        Availability::Unavailable("keychain locked in test".into())
    }

    fn get(&self, _: &str) -> Result<Option<String>, SecretError> {
        Err(SecretError::Unavailable {
            detail: "keychain locked in test".into(),
        })
    }

    fn set(&self, _: &str, _: &str) -> Result<(), SecretError> {
        Err(SecretError::Unavailable {
            detail: "keychain locked in test".into(),
        })
    }

    fn delete(&self, _: &str) -> Result<bool, SecretError> {
        Err(SecretError::Unavailable {
            detail: "keychain locked in test".into(),
        })
    }
}

#[test]
fn apply_plan_refuses_blocked_drafts_file_and_rolls_back_other_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source_dir = root.join("source");
    std::fs::create_dir_all(&source_dir).unwrap();
    write_json(
        &source_dir.join("drafts.json"),
        &serde_json::json!({"drafts": {"ses_new": "imported draft"}}),
    );
    let source_settings = Settings {
        sidebar_width: 300.0,
        ..Settings::default()
    };
    write_json(
        &source_dir.join("settings.json"),
        &serde_json::to_value(&source_settings).unwrap(),
    );
    let source = load_source(&source_dir).unwrap();

    let target = targets(&root.join("target"));
    std::fs::create_dir_all(&target.config_root).unwrap();
    let drafts_path = target.config_root.join("drafts.json");
    // An envelope-shaped drafts file that the vault policy cannot open marks the
    // path as blocked without touching the real OS keychain.
    let envelope =
        r#"{"cipher":"aes-256-gcm","kdf":"hkdf","ciphertext":"AAAA","nonce":"AAAA","salt":"AAAA"}"#;
    std::fs::write(&drafts_path, envelope).unwrap();
    let drafts_before = std::fs::read(&drafts_path).unwrap();
    let loaded = rchamber_app::vault::load_state(
        &drafts_path,
        &rchamber_app::vault::drafts_aad(),
        true,
        &UnavailableStore,
    );
    assert!(matches!(loaded, rchamber_app::vault::LoadedState::Failed));
    assert!(rchamber_app::vault::save_blocked(&drafts_path));

    let old_settings = Settings {
        sidebar_width: 270.0,
        ..Settings::default()
    };
    write_json(
        &target.config_root.join("settings.json"),
        &serde_json::to_value(&old_settings).unwrap(),
    );
    let old_settings_bytes = std::fs::read(target.config_root.join("settings.json")).unwrap();

    let mut current = CurrentState {
        settings: old_settings,
        ..CurrentState::default()
    };
    let options = ImportOptions {
        include_drafts: true,
        ..ImportOptions::default()
    };
    let plan = preview_plan(&source, &current, &options);
    assert!(plan.has_changes());
    let error = apply_plan(
        &plan,
        &target,
        &mut current.settings,
        &mut current.workspace,
        &mut current.connections,
        &mut current.drafts,
    )
    .unwrap_err();
    assert!(
        error.contains("Refusing to overwrite drafts.json"),
        "{error}"
    );
    assert!(error.contains("restored"), "{error}");
    // The blocked drafts file was left byte-for-byte untouched, earlier writes
    // (settings.json) were rolled back, and in-memory state was not mutated.
    assert_eq!(std::fs::read(&drafts_path).unwrap(), drafts_before);
    assert_eq!(
        std::fs::read(target.config_root.join("settings.json")).unwrap(),
        old_settings_bytes
    );
    assert_eq!(current.settings.sidebar_width, 270.0);
    assert!(current.drafts.is_empty());
    let _ = rchamber_app::vault::take_notices();
}
