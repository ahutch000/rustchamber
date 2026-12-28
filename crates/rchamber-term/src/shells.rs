//! Shell discovery, selection and launch options for terminal tabs.
//!
//! The picker lists shells that actually exist on this machine. Stored
//! selections are validated against that catalog (or an existing executable
//! path) so an invalid shell is rejected instead of failing when a tab opens.

use std::path::Path;

/// One selectable shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellOption {
    pub path: String,
    pub label: String,
}

/// Available shells and the platform default on this machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellCatalog {
    /// Shell used when no explicit shell is configured.
    pub default: String,
    pub shells: Vec<ShellOption>,
}

/// Per-tab launch options. Settings are read when a tab is created so changes
/// apply to new tabs only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalOptions {
    pub shell: Option<String>,
    pub login: bool,
}

impl TerminalOptions {
    /// Resolves the program and arguments for a new shell process. An invalid
    /// stored shell falls back to the platform default; the Settings page
    /// reports it inline and new selections are validated before saving.
    pub fn command(&self) -> Result<(String, Vec<String>), String> {
        let shell = resolve_shell(self.shell.as_deref())
            .ok()
            .flatten()
            .unwrap_or_else(current_shell);
        let args = shell_arguments(&shell, self.login);
        Ok((shell, args))
    }
}

/// Arguments passed before the interactive shell starts. Login shells get
/// `-l` on Unix; Windows shells are always started the same way.
pub fn shell_arguments(shell: &str, login: bool) -> Vec<String> {
    if !login || cfg!(windows) {
        return Vec::new();
    }
    let name = Path::new(shell)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if matches!(
        name.as_str(),
        "bash" | "zsh" | "fish" | "sh" | "dash" | "ksh"
    ) {
        vec!["-l".to_string()]
    } else {
        Vec::new()
    }
}

/// Validates a stored shell selection. `None`/blank means "platform default".
/// A selection is accepted when it appears in the detected catalog or when it
/// is an absolute path to an existing executable file.
pub fn resolve_shell(requested: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw) = requested else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().any(|ch| ch.is_control()) {
        return Err("Shell path is invalid.".into());
    }
    let catalog = catalog();
    if let Some(option) = catalog
        .shells
        .iter()
        .find(|option| same_shell(&option.path, trimmed))
    {
        return Ok(Some(option.path.clone()));
    }
    if same_shell(&catalog.default, trimmed) {
        return Ok(Some(catalog.default));
    }
    if looks_like_executable_path(trimmed) && executable_exists(trimmed) {
        return Ok(Some(trimmed.to_string()));
    }
    Err(format!(
        "\"{trimmed}\" is not an available shell on this machine."
    ))
}

fn same_shell(left: &str, right: &str) -> bool {
    if cfg!(windows) {
        left.eq_ignore_ascii_case(right)
    } else {
        left == right
    }
}

fn looks_like_executable_path(path: &str) -> bool {
    let candidate = Path::new(path);
    if !candidate.is_absolute() {
        return false;
    }
    if cfg!(windows) {
        candidate
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                matches!(
                    extension.to_ascii_lowercase().as_str(),
                    "exe" | "cmd" | "bat" | "com"
                )
            })
    } else {
        true
    }
}

fn executable_exists(path: &str) -> bool {
    let candidate = Path::new(path);
    let is_file = std::fs::metadata(candidate).is_ok_and(|metadata| metadata.is_file());
    if !is_file {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(candidate)
            .is_ok_and(|metadata| metadata.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        is_file
    }
}

/// The shell used when no explicit shell is configured.
pub fn current_shell() -> String {
    if let Some(shell) = flatpak_shell() {
        return shell;
    }
    if let Ok(value) = std::env::var("SHELL") {
        let value = value.trim();
        if !value.is_empty() && Path::new(value).is_file() {
            return value.to_string();
        }
    }
    if cfg!(target_os = "windows") {
        "powershell.exe".into()
    } else if cfg!(target_os = "macos") {
        "/bin/zsh".into()
    } else {
        // Minimal and non-FHS distributions may not ship bash.
        for candidate in ["/bin/bash", "/bin/sh"] {
            if Path::new(candidate).is_file() {
                return candidate.into();
            }
        }
        "sh".into()
    }
}

#[cfg(target_os = "linux")]
fn flatpak_shell() -> Option<String> {
    std::env::var_os("FLATPAK_ID")?;
    let wrapper = "/app/bin/host-shell";
    Path::new(wrapper).is_file().then(|| wrapper.to_string())
}

#[cfg(not(target_os = "linux"))]
fn flatpak_shell() -> Option<String> {
    None
}

/// Detects shells available on this machine, default first.
pub fn catalog() -> ShellCatalog {
    let default = current_shell();
    let mut shells: Vec<ShellOption> = Vec::new();
    for candidate in platform_candidates() {
        if candidate.path.is_empty() {
            continue;
        }
        if !executable_exists(&candidate.path) {
            continue;
        }
        if shells
            .iter()
            .any(|existing| same_shell(&existing.path, &candidate.path))
        {
            continue;
        }
        shells.push(candidate);
    }
    if !shells
        .iter()
        .any(|option| same_shell(&option.path, &default))
    {
        shells.insert(
            0,
            ShellOption {
                label: label_for(&default),
                path: default.clone(),
            },
        );
    }
    // Keep the platform default at the top.
    if let Some(index) = shells
        .iter()
        .position(|option| same_shell(&option.path, &default))
        && index != 0
    {
        let option = shells.remove(index);
        shells.insert(0, option);
    }
    ShellCatalog { default, shells }
}

fn push(shells: &mut Vec<ShellOption>, path: String) {
    if path.trim().is_empty() {
        return;
    }
    let label = label_for(&path);
    shells.push(ShellOption { path, label });
}

#[cfg(target_os = "windows")]
fn find_in_path(names: &[&str]) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for name in names {
            let candidate = dir.join(name);
            if executable_exists(&candidate.to_string_lossy()) {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn platform_candidates() -> Vec<ShellOption> {
    let mut shells = Vec::new();
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let system32 = Path::new(&root).join("System32");
    // PowerShell 7 first, then Windows PowerShell, then the command prompt.
    if let Some(pwsh) = find_in_path(&["pwsh.exe", "pwsh"]) {
        push(&mut shells, pwsh);
    }
    let win_ps = system32
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    push(&mut shells, win_ps.to_string_lossy().into_owned());
    if let Some(ps) = find_in_path(&["powershell.exe"]) {
        push(&mut shells, ps);
    }
    if let Ok(comspec) = std::env::var("COMSPEC")
        && !comspec.trim().is_empty()
    {
        push(&mut shells, comspec);
    }
    push(
        &mut shells,
        system32.join("cmd.exe").to_string_lossy().into_owned(),
    );
    if let Some(cmd) = find_in_path(&["cmd.exe"]) {
        push(&mut shells, cmd);
    }
    for base in [
        r"C:\Program Files\Git",
        r"C:\Program Files (x86)\Git",
        r"C:\Program Files\Git\mingw64",
        r"C:\Program Files\Git\usr",
    ] {
        for relative in [
            "bin/bash.exe",
            "usr/bin/bash.exe",
            "bin/sh.exe",
            "usr/bin/sh.exe",
            "bin/zsh.exe",
        ] {
            let candidate = Path::new(base).join(relative);
            if candidate.is_file() {
                push(&mut shells, candidate.to_string_lossy().into_owned());
            }
        }
    }
    shells
}

#[cfg(target_os = "macos")]
fn platform_candidates() -> Vec<ShellOption> {
    let mut shells = Vec::new();
    if let Ok(shell) = std::env::var("SHELL") {
        push(&mut shells, shell);
    }
    for path in [
        "/bin/zsh",
        "/bin/bash",
        "/bin/sh",
        "/opt/homebrew/bin/bash",
        "/usr/local/bin/bash",
        "/opt/homebrew/bin/fish",
        "/usr/local/bin/fish",
        "/opt/homebrew/bin/zsh",
        "/usr/local/bin/zsh",
        "/opt/homebrew/bin/nu",
        "/usr/local/bin/nu",
    ] {
        if executable_exists(path) {
            push(&mut shells, path.to_string());
        }
    }
    shells
}

#[cfg(all(unix, not(target_os = "macos")))]
fn platform_candidates() -> Vec<ShellOption> {
    let mut shells = Vec::new();
    if let Ok(shell) = std::env::var("SHELL") {
        push(&mut shells, shell);
    }
    for path in [
        "/bin/bash",
        "/usr/bin/bash",
        "/bin/zsh",
        "/usr/bin/zsh",
        "/bin/fish",
        "/usr/bin/fish",
        "/bin/sh",
        "/usr/bin/sh",
        "/bin/dash",
        "/usr/bin/dash",
        "/bin/ksh",
        "/bin/tcsh",
        "/bin/nu",
        "/usr/bin/nu",
    ] {
        if executable_exists(path) {
            push(&mut shells, path.to_string());
        }
    }
    shells
}

/// Pretty name for a shell executable.
pub fn label_for(path: &str) -> String {
    let trimmed = path.trim();
    if flatpak_shell().is_some_and(|wrapper| same_shell(&wrapper, trimmed)) {
        return "Host shell".into();
    }
    let file_name = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    let stem = file_name
        .rsplit_once('.')
        .map(|(name, _)| name)
        .unwrap_or(file_name)
        .to_ascii_lowercase();
    match stem.as_str() {
        "powershell" => "Windows PowerShell".into(),
        "pwsh" => "PowerShell".into(),
        "cmd" => "Command Prompt".into(),
        "bash" => "Bash".into(),
        "zsh" => "Zsh".into(),
        "fish" => "Fish".into(),
        "sh" => "sh".into(),
        "dash" => "dash".into(),
        "ksh" => "ksh".into(),
        "tcsh" => "tcsh".into(),
        "nu" => "Nushell".into(),
        _ => {
            if stem.is_empty() {
                trimmed.to_string()
            } else {
                stem
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_selection_is_the_platform_shell() {
        let catalog = catalog();
        assert!(!catalog.default.trim().is_empty());
        assert!(
            catalog
                .shells
                .iter()
                .any(|option| same_shell(&option.path, &catalog.default)),
            "default shell must be listed: {catalog:?}"
        );
        assert_eq!(
            catalog.shells[0].path, catalog.default,
            "default should be first"
        );
        assert_eq!(resolve_shell(None).unwrap(), None);
        assert_eq!(resolve_shell(Some("   ")).unwrap(), None);
        assert_eq!(
            resolve_shell(Some(&catalog.default)).unwrap(),
            Some(catalog.default.clone())
        );
        let options = TerminalOptions::default();
        assert_eq!(options.command().unwrap().0, catalog.default);
    }

    #[test]
    fn unavailable_or_malformed_shell_selections_are_rejected() {
        for bad in [
            "definitely-not-a-real-shell-xyz",
            "/no/such/path/to/shell",
            "bash",
            "C:\\Windows\\System32\\notepad.txt",
            "/bin/sh\n--evil",
        ] {
            let error = resolve_shell(Some(bad)).unwrap_err();
            assert!(
                error.contains("not an available shell") || error.contains("invalid"),
                "{bad}: {error}"
            );
        }
    }

    #[test]
    fn login_arguments_apply_only_to_unix_shells() {
        assert_eq!(shell_arguments("/bin/bash", false), Vec::<String>::new());
        if cfg!(windows) {
            assert!(shell_arguments(r"C:\Program Files\Git\bin\bash.exe", true).is_empty());
        } else {
            assert_eq!(shell_arguments("/bin/bash", true), vec!["-l".to_string()]);
            assert_eq!(shell_arguments("/bin/zsh", true), vec!["-l".to_string()]);
            assert_eq!(shell_arguments("/bin/fish", true), vec!["-l".to_string()]);
            assert!(shell_arguments("/usr/bin/host-shell", true).is_empty());
        }
        assert_eq!(
            TerminalOptions {
                shell: Some(current_shell()),
                login: false
            }
            .command()
            .unwrap()
            .1,
            Vec::<String>::new()
        );
        // A stale or hand-edited shell falls back to the platform default
        // instead of failing to open a tab; Settings reports it inline.
        assert_eq!(
            TerminalOptions {
                shell: Some("definitely-not-a-real-shell-xyz".into()),
                login: true
            }
            .command()
            .unwrap()
            .0,
            current_shell()
        );
    }

    #[test]
    fn labels_are_human_readable() {
        assert_eq!(label_for("/bin/bash"), "Bash");
        assert_eq!(
            label_for(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"),
            "Windows PowerShell"
        );
        assert_eq!(label_for("/usr/bin/pwsh"), "PowerShell");
        assert_eq!(label_for("/bin/cmd.exe"), "Command Prompt");
    }
}
