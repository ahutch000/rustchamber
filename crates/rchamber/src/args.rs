//! Pure command-line parser for the RustChamber binary.

use rchamber_ext::{parse_connect_link, parse_install_link, parse_session_link};

pub const IMPORT_USAGE: &str = "usage: rchamber import <path> [--apply] [--replace] [--merge] [--include-drafts] [--copy-snippets] [--keep-missing] [--json]";
pub const EXPORT_USAGE: &str = "usage: rchamber export <dir> [--json]";
pub const AUDIT_USAGE: &str = "usage: rchamber audit <verify [--json] | path>";
pub const CREDENTIAL_HELPER_USAGE: &str = "usage: rchamber credential-helper <get|store|erase>";

pub const HELP: &str = "\
RustChamber - native workspace for OpenCode agents

Usage:
  rchamber [OPTIONS] [rchamber://...]
  rchamber ext check <folder>
  rchamber import <path> [OPTIONS]
  rchamber export <dir> [--json]
  rchamber audit verify [--json]
  rchamber audit path
  rchamber credential-helper <get|store|erase>
  rchamber --version
  rchamber --help

Options:
  --open-session <id>   Open a session in the running window, or at launch
  --workspace <dir>     Start with this project folder
  --summon              Show and focus the running window
  --quake               Drop the running window from the top of the display, or hide it again
  --quick-chat          Open the compact Quick Chat window for the active session
  --new-instance        Start another window as a separate process
  -V, --version         Print the version
  -h, --help            Print this help

Import options (dry run by default; no window is opened):
  --apply               Write the plan after backing up existing files
  --replace             Replace the appearance group (theme, accent, fonts, density)
  --merge               Keep the local appearance (default)
  --include-drafts      Include new-session drafts and unsent chat drafts
  --copy-snippets       Copy prompt snippets into OpenCode's global snippets folder
  --keep-missing        Keep projects whose local folder is missing
  --json                Print the plan or result as JSON on stdout

Export options (no window is opened):
  --json                Print the result as JSON on stdout
                        Bundles omit drafts (drafts.json and new-session drafts)

Audit options (no window is opened):
  verify                Check audit hashes, sequence continuity and head checkpoint
  path                  Print the audit log directory
  --json                Print the verify result as JSON on stdout

Credential helper (no window is opened; repo-local opt-in only):
  get | store | erase   Git credential-helper protocol for the GitHub token in the OS keychain

Links:
  rchamber://session/<id>                      Open a session
  rchamber://extensions/install?path=<folder>  Review an extension folder
  rchamber://extensions/install?url=<https>    Review an extension archive
  rchamber://connect?url=<https-url>[&label=<name>][&token=<secret>]
                                               Review a server link (never auto-connects;
                                               http is limited to loopback/private hosts)
";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchArgs {
    pub open_session: Option<String>,
    pub new_instance: bool,
    pub summon: bool,
    pub quake: bool,
    pub quick_chat: bool,
    pub workspace: Option<String>,
    pub links: Vec<String>,
}

impl LaunchArgs {
    /// Deep link for `--open-session`, shaped like a session link so the
    /// running instance can consume it through the normal link path.
    pub fn session_link(&self) -> Option<String> {
        self.open_session
            .as_ref()
            .map(|id| format!("rchamber://session/{id}"))
    }

    /// Every link to open, with `--open-session` first.
    pub fn links_with_session(&self) -> Vec<String> {
        let mut links = Vec::new();
        if let Some(link) = self.session_link() {
            links.push(link);
        }
        links.extend(self.links.iter().cloned());
        links
    }
}

/// Arguments for `rchamber import <path>`. Dry run unless `apply` is set.
/// `merge` is the default; `replace` and `merge` are mutually exclusive.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportArgs {
    pub path: String,
    pub apply: bool,
    pub replace: bool,
    pub merge: bool,
    pub include_drafts: bool,
    pub copy_snippets: bool,
    pub keep_missing: bool,
    pub json: bool,
}

/// Arguments for `rchamber export <dir>`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExportArgs {
    pub dir: String,
    pub json: bool,
}

/// Subcommands for `rchamber audit`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuditCommand {
    Verify { json: bool },
    Path,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Version,
    Help,
    ExtCheck(String),
    Import(ImportArgs),
    Export(ExportArgs),
    Audit(AuditCommand),
    CredentialHelper(String),
    Launch(LaunchArgs),
}

/// Parse arguments after the program name.
pub fn parse(args: &[String]) -> Result<Command, String> {
    if let Some(first) = args.first() {
        match first.as_str() {
            "--version" | "-V" => return Ok(Command::Version),
            "--help" | "-h" => return Ok(Command::Help),
            "import" => return parse_import(&args[1..]),
            "export" => return parse_export(&args[1..]),
            "audit" => return parse_audit(&args[1..]),
            "credential-helper" => return parse_credential_helper(&args[1..]),
            "ext" => {
                if args.get(1).is_some_and(|arg| arg == "check") {
                    let Some(path) = args.get(2) else {
                        return Err("usage: rchamber ext check <folder>".to_string());
                    };
                    return Ok(Command::ExtCheck(path.clone()));
                }
                return Err("usage: rchamber ext check <folder>".to_string());
            }
            _ => {}
        }
    }

    let mut launch = LaunchArgs::default();
    let mut index = 0;
    let mut positional_only = false;
    while index < args.len() {
        let arg = &args[index];
        index += 1;
        if !positional_only && arg == "--" {
            positional_only = true;
            continue;
        }
        if !positional_only {
            if arg == "--help" || arg == "-h" {
                return Ok(Command::Help);
            }
            if arg == "--version" || arg == "-V" {
                return Ok(Command::Version);
            }
            if arg == "--new-instance" {
                launch.new_instance = true;
                continue;
            }
            if arg == "--summon" {
                launch.summon = true;
                continue;
            }
            if arg == "--quake" {
                launch.quake = true;
                continue;
            }
            if arg == "--quick-chat" {
                launch.quick_chat = true;
                continue;
            }
            if let Some(inline) = option_inline(arg, "--open-session") {
                let value = match inline {
                    Some(value) => value.to_string(),
                    None => {
                        let Some(value) = args.get(index) else {
                            return Err("--open-session needs a session id.".to_string());
                        };
                        index += 1;
                        value.clone()
                    }
                };
                launch.open_session = Some(validate_session_id(&value)?);
                continue;
            }
            if let Some(inline) = option_inline(arg, "--workspace") {
                let value = match inline {
                    Some(value) => value.to_string(),
                    None => {
                        let Some(value) = args.get(index) else {
                            return Err("--workspace needs a folder path.".to_string());
                        };
                        index += 1;
                        value.clone()
                    }
                };
                if value.trim().is_empty() {
                    return Err("--workspace needs a folder path.".to_string());
                }
                if value.chars().any(char::is_control) {
                    return Err("--workspace path contains control characters.".to_string());
                }
                launch.workspace = Some(value);
                continue;
            }
            if arg.starts_with('-') && arg != "-" {
                return Err(format!(
                    "Unknown option \"{arg}\". Run 'rchamber --help' for usage."
                ));
            }
        }
        if arg.to_ascii_lowercase().starts_with("rchamber://") {
            validate_link(arg)?;
            launch.links.push(arg.clone());
        } else {
            return Err(format!(
                "Unexpected argument \"{arg}\". Only rchamber:// links are accepted. Run 'rchamber --help' for usage."
            ));
        }
    }
    Ok(Command::Launch(launch))
}

fn parse_import(args: &[String]) -> Result<Command, String> {
    let mut parsed = ImportArgs::default();
    let mut path: Option<String> = None;
    let mut positional_only = false;
    for arg in args {
        if !positional_only {
            if arg == "--" {
                positional_only = true;
                continue;
            }
            match arg.as_str() {
                "--help" | "-h" => return Ok(Command::Help),
                "--version" | "-V" => return Ok(Command::Version),
                "--apply" => {
                    parsed.apply = true;
                    continue;
                }
                "--replace" => {
                    if parsed.merge {
                        return Err("Choose either --replace or --merge, not both.".to_string());
                    }
                    parsed.replace = true;
                    continue;
                }
                "--merge" => {
                    if parsed.replace {
                        return Err("Choose either --replace or --merge, not both.".to_string());
                    }
                    parsed.merge = true;
                    continue;
                }
                "--include-drafts" => {
                    parsed.include_drafts = true;
                    continue;
                }
                "--copy-snippets" => {
                    parsed.copy_snippets = true;
                    continue;
                }
                "--keep-missing" => {
                    parsed.keep_missing = true;
                    continue;
                }
                "--json" => {
                    parsed.json = true;
                    continue;
                }
                _ => {}
            }
            if arg.starts_with('-') && arg != "-" {
                return Err(format!(
                    "Unknown option \"{arg}\" for 'rchamber import'. Run 'rchamber --help' for usage."
                ));
            }
        }
        if path.is_some() {
            return Err(format!("Unexpected argument \"{arg}\". {IMPORT_USAGE}"));
        }
        path = Some(arg.clone());
    }
    let Some(path) = path else {
        return Err(IMPORT_USAGE.to_string());
    };
    if path.trim().is_empty() || path.chars().any(char::is_control) {
        return Err(
            "Import path must be a non-empty folder path without control characters.".to_string(),
        );
    }
    parsed.path = path;
    Ok(Command::Import(parsed))
}

fn parse_export(args: &[String]) -> Result<Command, String> {
    let mut parsed = ExportArgs::default();
    let mut dir: Option<String> = None;
    let mut positional_only = false;
    for arg in args {
        if !positional_only {
            if arg == "--" {
                positional_only = true;
                continue;
            }
            match arg.as_str() {
                "--help" | "-h" => return Ok(Command::Help),
                "--version" | "-V" => return Ok(Command::Version),
                "--json" => {
                    parsed.json = true;
                    continue;
                }
                _ => {}
            }
            if arg.starts_with('-') && arg != "-" {
                return Err(format!(
                    "Unknown option \"{arg}\" for 'rchamber export'. Run 'rchamber --help' for usage."
                ));
            }
        }
        if dir.is_some() {
            return Err(format!("Unexpected argument \"{arg}\". {EXPORT_USAGE}"));
        }
        dir = Some(arg.clone());
    }
    let Some(dir) = dir else {
        return Err(EXPORT_USAGE.to_string());
    };
    if dir.trim().is_empty() || dir.chars().any(char::is_control) {
        return Err(
            "Export folder must be a non-empty path without control characters.".to_string(),
        );
    }
    parsed.dir = dir;
    Ok(Command::Export(parsed))
}

fn parse_audit(args: &[String]) -> Result<Command, String> {
    let Some(subcommand) = args.first() else {
        return Err(AUDIT_USAGE.to_string());
    };
    match subcommand.as_str() {
        "--help" | "-h" => Ok(Command::Help),
        "--version" | "-V" => Ok(Command::Version),
        "verify" => {
            let mut json = false;
            for arg in &args[1..] {
                match arg.as_str() {
                    "--json" => json = true,
                    "--help" | "-h" => return Ok(Command::Help),
                    "--version" | "-V" => return Ok(Command::Version),
                    other => {
                        return Err(format!(
                            "Unknown option or argument \"{other}\" for 'rchamber audit verify'. {AUDIT_USAGE}"
                        ));
                    }
                }
            }
            Ok(Command::Audit(AuditCommand::Verify { json }))
        }
        "path" => {
            if let Some(arg) = args.get(1) {
                match arg.as_str() {
                    "--help" | "-h" => return Ok(Command::Help),
                    "--version" | "-V" => return Ok(Command::Version),
                    other => {
                        return Err(format!(
                            "Unknown option or argument \"{other}\" for 'rchamber audit path'. {AUDIT_USAGE}"
                        ));
                    }
                }
            }
            Ok(Command::Audit(AuditCommand::Path))
        }
        other => Err(format!("Unknown audit command \"{other}\". {AUDIT_USAGE}")),
    }
}

fn parse_credential_helper(args: &[String]) -> Result<Command, String> {
    let Some(action) = args.first() else {
        return Err(CREDENTIAL_HELPER_USAGE.to_string());
    };
    match action.as_str() {
        "--help" | "-h" => Ok(Command::Help),
        "--version" | "-V" => Ok(Command::Version),
        "get" | "store" | "erase" => {
            if args.len() > 1 {
                return Err(format!(
                    "Unknown argument \"{}\" for 'rchamber credential-helper'. {CREDENTIAL_HELPER_USAGE}",
                    args[1]
                ));
            }
            Ok(Command::CredentialHelper(action.clone()))
        }
        other => Err(format!(
            "Unknown credential helper action \"{other}\". {CREDENTIAL_HELPER_USAGE}"
        )),
    }
}

/// Returns `Some(None)` for `--name`, `Some(Some(value))` for `--name=value`,
/// and `None` when the argument is a different option.
fn option_inline<'a>(arg: &'a str, name: &str) -> Option<Option<&'a str>> {
    if arg == name {
        return Some(None);
    }
    let rest = arg.strip_prefix(name)?;
    rest.strip_prefix('=').map(Some)
}

/// Session ids accepted on the command line. They must round-trip through
/// `rchamber://session/<id>`, so they start with `ses` and use a conservative
/// character set.
pub fn validate_session_id(value: &str) -> Result<String, String> {
    if value.is_empty() {
        return Err("--open-session needs a session id.".to_string());
    }
    let valid = value.starts_with("ses")
        && value.len() <= 128
        && value.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '_' || character == '-'
        });
    if valid {
        Ok(value.to_string())
    } else {
        Err(format!(
            "Invalid session id \"{value}\": use an OpenCode session id that starts with \"ses\" and contains only letters, digits, \"_\" or \"-\"."
        ))
    }
}

/// Deep links must be a session link, an extension install link, or a
/// connect link. Connect links may carry a token, so never echo the full link
/// on error (it could contain a secret).
pub fn validate_link(link: &str) -> Result<(), String> {
    if parse_install_link(link).is_some() || parse_session_link(link).is_some() {
        return Ok(());
    }
    match parse_connect_link(link) {
        Ok(_) => Ok(()),
        Err(error) if link.to_ascii_lowercase().starts_with("rchamber://connect") => Err(format!(
            "Invalid connect link: {error}"
        )),
        Err(_) => Err(
            "Invalid link: expected rchamber://session/<id>, rchamber://extensions/install?path=<folder>|url=<https-url>, or rchamber://connect?url=<https-url>[&label=<name>][&token=<secret>]."
                .to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_args(args: &[&str]) -> Result<Command, String> {
        let owned: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        parse(&owned)
    }

    fn launch(args: &[&str]) -> LaunchArgs {
        match parse_args(args) {
            Ok(Command::Launch(launch)) => launch,
            other => panic!("expected launch args, got {other:?}"),
        }
    }

    #[test]
    fn preserves_version_help_and_ext_check() {
        assert_eq!(parse_args(&["--version"]), Ok(Command::Version));
        assert_eq!(parse_args(&["-V"]), Ok(Command::Version));
        assert_eq!(parse_args(&["--help"]), Ok(Command::Help));
        assert_eq!(parse_args(&["-h"]), Ok(Command::Help));
        assert_eq!(
            parse_args(&["ext", "check", "D:\\ext"]),
            Ok(Command::ExtCheck("D:\\ext".to_string()))
        );
        assert_eq!(
            parse_args(&["ext", "check"]),
            Err("usage: rchamber ext check <folder>".to_string())
        );
        assert!(parse_args(&["ext"]).is_err());
        assert!(HELP.contains("--open-session"));
        assert!(HELP.contains("rchamber ext check <folder>"));
    }

    #[test]
    fn empty_arguments_launch_the_gui() {
        assert_eq!(launch(&[]), LaunchArgs::default());
    }

    #[test]
    fn parses_open_session_workspace_summon_and_new_instance() {
        let parsed = launch(&[
            "--open-session",
            "ses_abc123",
            "--workspace",
            "D:\\Projects\\demo",
            "--summon",
            "--new-instance",
        ]);
        assert_eq!(parsed.open_session.as_deref(), Some("ses_abc123"));
        assert_eq!(parsed.workspace.as_deref(), Some("D:\\Projects\\demo"));
        assert!(parsed.summon);
        assert!(parsed.new_instance);
        assert_eq!(
            parsed.session_link().as_deref(),
            Some("rchamber://session/ses_abc123")
        );
        assert_eq!(
            parsed.links_with_session(),
            vec!["rchamber://session/ses_abc123".to_string()]
        );
    }

    #[test]
    fn parses_quake_and_quick_chat_flags() {
        let parsed = launch(&["--quake", "--quick-chat"]);
        assert!(parsed.quake);
        assert!(parsed.quick_chat);
        assert!(!parsed.summon);
        assert!(parsed.links_with_session().is_empty());
        let plain = launch(&[]);
        assert!(!plain.quake);
        assert!(!plain.quick_chat);
    }

    #[test]
    fn accepts_inline_option_values() {
        let parsed = launch(&["--open-session=ses_inline", "--workspace=/tmp/project"]);
        assert_eq!(parsed.open_session.as_deref(), Some("ses_inline"));
        assert_eq!(parsed.workspace.as_deref(), Some("/tmp/project"));
    }

    #[test]
    fn accepts_valid_session_and_install_links_positionally() {
        let parsed = launch(&[
            "rchamber://session/ses_abc123",
            "rchamber://extensions/install?path=/Users/me/my%20ext",
            "rchamber://extensions/install?url=https%3A%2F%2Fexample.com%2Fa.zip",
        ]);
        assert_eq!(
            parsed.links_with_session(),
            vec![
                "rchamber://session/ses_abc123".to_string(),
                "rchamber://extensions/install?path=/Users/me/my%20ext".to_string(),
                "rchamber://extensions/install?url=https%3A%2F%2Fexample.com%2Fa.zip".to_string(),
            ]
        );
    }

    #[test]
    fn rejects_malformed_session_ids() {
        assert!(parse_args(&["--open-session"]).is_err());
        assert!(parse_args(&["--open-session", ""]).is_err());
        assert!(parse_args(&["--open-session", "abc"]).is_err());
        assert!(parse_args(&["--open-session", "ses_../evil"]).is_err());
        assert!(parse_args(&["--open-session", "ses_has space"]).is_err());
        assert!(parse_args(&["--open-session", &format!("ses_{}", "a".repeat(130))]).is_err());
    }

    #[test]
    fn accepts_connect_links_and_never_echoes_tokens_in_errors() {
        let link = "rchamber://connect?url=https%3A%2F%2Fexample.com&label=Team&token=topsecret";
        let parsed = launch(&[link]);
        assert_eq!(parsed.links, vec![link.to_string()]);
        assert!(
            parse_args(&["rchamber://connect?url=http%3A%2F%2Fexample.com&token=topsecret"])
                .is_err()
        );
        let error =
            parse_args(&["rchamber://connect?url=http%3A%2F%2Fexample.com&token=topsecret"])
                .unwrap_err();
        assert!(!error.contains("topsecret"), "{error}");
        let error =
            parse_args(&["rchamber://connect?header=Authorization&token=topsecret"]).unwrap_err();
        assert!(!error.contains("topsecret"), "{error}");
    }

    #[test]
    fn rejects_invalid_links_and_positional_arguments() {
        assert!(parse_args(&["rchamber://session/../../etc"]).is_err());
        assert!(parse_args(&["rchamber://unknown/thing"]).is_err());
        assert!(parse_args(&["rchamber://extensions/install?path=relative"]).is_err());
        assert!(
            parse_args(&["rchamber://extensions/install?url=http%3A%2F%2Fexample.com"]).is_err()
        );
        assert!(parse_args(&["https://example.com"]).is_err());
        assert!(parse_args(&["--bogus"]).is_err());
        assert!(parse_args(&["--workspace"]).is_err());
        assert!(parse_args(&["--workspace", "  "]).is_err());
    }

    #[test]
    fn version_and_help_win_anywhere_before_positionals() {
        assert_eq!(parse_args(&["--summon", "--help"]), Ok(Command::Help));
        assert_eq!(
            parse_args(&["--open-session", "ses_abc", "--version"]),
            Ok(Command::Version)
        );
    }

    #[test]
    fn double_dash_stops_option_parsing() {
        assert!(parse_args(&["--", "--summon"]).is_err());
        let parsed = launch(&["--", "rchamber://session/ses_abc"]);
        assert_eq!(parsed.links.len(), 1);
    }

    fn import(args: &[&str]) -> ImportArgs {
        match parse_args(args) {
            Ok(Command::Import(import)) => import,
            other => panic!("expected import args, got {other:?}"),
        }
    }

    fn export(args: &[&str]) -> ExportArgs {
        match parse_args(args) {
            Ok(Command::Export(export)) => export,
            other => panic!("expected export args, got {other:?}"),
        }
    }

    #[test]
    fn parses_import_defaults_as_a_dry_run_merge() {
        let parsed = import(&["import", "D:\\bundle"]);
        assert_eq!(parsed.path, "D:\\bundle");
        assert!(!parsed.apply);
        assert!(!parsed.replace);
        assert!(!parsed.merge);
        assert!(!parsed.include_drafts);
        assert!(!parsed.copy_snippets);
        assert!(!parsed.keep_missing);
        assert!(!parsed.json);
    }

    #[test]
    fn parses_import_flags_in_any_position() {
        let parsed = import(&[
            "import",
            "--json",
            "--apply",
            "folder with spaces",
            "--replace",
            "--include-drafts",
            "--copy-snippets",
            "--keep-missing",
        ]);
        assert_eq!(parsed.path, "folder with spaces");
        assert!(parsed.apply);
        assert!(parsed.replace);
        assert!(!parsed.merge);
        assert!(parsed.include_drafts);
        assert!(parsed.copy_snippets);
        assert!(parsed.keep_missing);
        assert!(parsed.json);

        let merged = import(&["import", "--merge", "src", "--json"]);
        assert!(merged.merge);
        assert!(!merged.replace);
        assert!(merged.json);
        assert_eq!(merged.path, "src");
    }

    #[test]
    fn double_dash_allows_import_and_export_paths_starting_with_a_dash() {
        let parsed = import(&["import", "--json", "--", "--odd-folder"]);
        assert_eq!(parsed.path, "--odd-folder");
        assert!(parsed.json);
        let parsed = export(&["export", "--", "--odd-folder"]);
        assert_eq!(parsed.dir, "--odd-folder");
    }

    #[test]
    fn parses_export_arguments() {
        let plain = export(&["export", "out"]);
        assert_eq!(plain.dir, "out");
        assert!(!plain.json);
        let json = export(&["export", "--json", "out"]);
        assert_eq!(json.dir, "out");
        assert!(json.json);
    }

    #[test]
    fn import_and_export_usage_errors_are_rejected() {
        assert_eq!(parse_args(&["import"]), Err(IMPORT_USAGE.to_string()));
        assert_eq!(parse_args(&["export"]), Err(EXPORT_USAGE.to_string()));
        assert!(parse_args(&["import", "src", "extra"]).is_err());
        assert!(parse_args(&["import", "src", "--replace", "--merge"]).is_err());
        assert!(parse_args(&["import", "src", "--bogus"]).is_err());
        assert!(parse_args(&["import", "  "]).is_err());
        assert!(parse_args(&["export", "out", "extra"]).is_err());
        assert!(parse_args(&["export", "out", "--json", "--json"]).is_ok());
        assert!(parse_args(&["export", "out", "--bogus"]).is_err());
        assert!(parse_args(&["export", "  "]).is_err());
    }

    #[test]
    fn parses_audit_verify_json_and_path() {
        assert_eq!(
            parse_args(&["audit", "verify"]),
            Ok(Command::Audit(AuditCommand::Verify { json: false }))
        );
        assert_eq!(
            parse_args(&["audit", "verify", "--json"]),
            Ok(Command::Audit(AuditCommand::Verify { json: true }))
        );
        assert_eq!(
            parse_args(&["audit", "path"]),
            Ok(Command::Audit(AuditCommand::Path))
        );
        assert_eq!(parse_args(&["audit", "--help"]), Ok(Command::Help));
        assert_eq!(parse_args(&["audit", "verify", "-V"]), Ok(Command::Version));
        assert_eq!(parse_args(&["audit"]), Err(AUDIT_USAGE.to_string()));
        assert!(parse_args(&["audit", "unknown"]).is_err());
        assert!(parse_args(&["audit", "verify", "extra"]).is_err());
        assert!(parse_args(&["audit", "path", "--json"]).is_err());
        assert!(HELP.contains("rchamber audit verify [--json]"));
        assert!(HELP.contains("rchamber audit path"));
    }

    #[test]
    fn help_and_version_win_inside_import_and_export() {
        assert_eq!(parse_args(&["import", "--help"]), Ok(Command::Help));
        assert_eq!(parse_args(&["import", "src", "-h"]), Ok(Command::Help));
        assert_eq!(parse_args(&["export", "--version"]), Ok(Command::Version));
        assert_eq!(parse_args(&["export", "out", "-V"]), Ok(Command::Version));
        assert!(HELP.contains("rchamber import <path>"));
        assert!(HELP.contains("rchamber export <dir>"));
        assert!(HELP.contains("--copy-snippets"));
        assert!(HELP.contains("--replace"));
    }

    #[test]
    fn parses_credential_helper_actions() {
        for action in ["get", "store", "erase"] {
            assert_eq!(
                parse_args(&["credential-helper", action]),
                Ok(Command::CredentialHelper(action.to_string()))
            );
        }
        assert_eq!(
            parse_args(&["credential-helper", "--help"]),
            Ok(Command::Help)
        );
        assert_eq!(
            parse_args(&["credential-helper"]),
            Err(CREDENTIAL_HELPER_USAGE.to_string())
        );
        assert!(parse_args(&["credential-helper", "bogus"]).is_err());
        assert!(parse_args(&["credential-helper", "get", "extra"]).is_err());
        assert!(HELP.contains("rchamber credential-helper <get|store|erase>"));
    }
}
