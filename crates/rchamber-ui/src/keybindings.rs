use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use eframe::egui::{self, Key, Modifiers};

use crate::surfaces::Surface;

/// Maximum number of chords in one binding.
pub const MAX_CHORDS: usize = 3;
/// How long a multi-chord sequence waits for the next chord.
pub const CHORD_TIMEOUT_MS: u64 = 1200;
const CHORD_TIMEOUT_SECONDS: f64 = CHORD_TIMEOUT_MS as f64 / 1000.0;

const FUNCTION_KEYS: [Key; 12] = [
    Key::F1,
    Key::F2,
    Key::F3,
    Key::F4,
    Key::F5,
    Key::F6,
    Key::F7,
    Key::F8,
    Key::F9,
    Key::F10,
    Key::F11,
    Key::F12,
];

/// Keymap scope: a command belongs to one scope and can be overridden for the
/// surface it belongs to before falling back to the global override and default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    #[default]
    Global,
    Session,
    Terminal,
    Files,
    Git,
    Changes,
    Extension,
}

impl Scope {
    pub const ALL: [Scope; 7] = [
        Scope::Global,
        Scope::Session,
        Scope::Terminal,
        Scope::Files,
        Scope::Git,
        Scope::Changes,
        Scope::Extension,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Scope::Global => "global",
            Scope::Session => "session",
            Scope::Terminal => "terminal",
            Scope::Files => "files",
            Scope::Git => "git",
            Scope::Changes => "changes",
            Scope::Extension => "extension",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Scope::Global => "Global",
            Scope::Session => "Session",
            Scope::Terminal => "Terminal",
            Scope::Files => "Files",
            Scope::Git => "Git",
            Scope::Changes => "Changes",
            Scope::Extension => "Extension",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|scope| scope.id().eq_ignore_ascii_case(id.trim()))
    }

    pub fn from_surface(surface: Surface) -> Self {
        match surface {
            Surface::Session | Surface::Context => Scope::Session,
            Surface::Terminal => Scope::Terminal,
            Surface::Files => Scope::Files,
            Surface::Git => Scope::Git,
            Surface::Changes => Scope::Changes,
            Surface::Extension => Scope::Extension,
        }
    }
}

pub fn scope_for_surface(surface: Surface) -> Scope {
    Scope::from_surface(surface)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Command {
    NewSession,
    Palette,
    Settings,
    ToggleSidebar,
    Terminal,
    Search,
    ModelMenu,
    PreviousSession,
    NextSession,
    QuickOpen,
    QuickFiles,
    QuickBranches,
    QuickActions,
    SurfaceSession,
    SurfaceFiles,
    SurfaceGit,
    SurfaceTerminal,
    SurfaceChanges,
    PermissionApprove,
    PermissionDeny,
    PendingNext,
    PendingPrevious,
    CycleModelForward,
    CycleModelBackward,
    Timeline,
    Overview,
    ReplayTour,
    QuickChat,
    Dictation,
    StopSpeaking,
}

impl Command {
    pub const ALL: [Command; 30] = [
        Command::NewSession,
        Command::Palette,
        Command::Settings,
        Command::ToggleSidebar,
        Command::Terminal,
        Command::Search,
        Command::ModelMenu,
        Command::PreviousSession,
        Command::NextSession,
        Command::QuickOpen,
        Command::QuickFiles,
        Command::QuickBranches,
        Command::QuickActions,
        Command::SurfaceSession,
        Command::SurfaceFiles,
        Command::SurfaceGit,
        Command::SurfaceTerminal,
        Command::SurfaceChanges,
        Command::PermissionApprove,
        Command::PermissionDeny,
        Command::PendingNext,
        Command::PendingPrevious,
        Command::CycleModelForward,
        Command::CycleModelBackward,
        Command::Timeline,
        Command::Overview,
        Command::ReplayTour,
        Command::QuickChat,
        Command::Dictation,
        Command::StopSpeaking,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Command::NewSession => "new-session",
            Command::Palette => "palette",
            Command::Settings => "settings",
            Command::ToggleSidebar => "toggle-sidebar",
            Command::Terminal => "terminal",
            Command::Search => "search",
            Command::ModelMenu => "model-menu",
            Command::PreviousSession => "previous-session",
            Command::NextSession => "next-session",
            Command::QuickOpen => "quick-open",
            Command::QuickFiles => "quick-files",
            Command::QuickBranches => "quick-branches",
            Command::QuickActions => "quick-actions",
            Command::SurfaceSession => "surface-session",
            Command::SurfaceFiles => "surface-files",
            Command::SurfaceGit => "surface-git",
            Command::SurfaceTerminal => "surface-terminal",
            Command::SurfaceChanges => "surface-changes",
            Command::PermissionApprove => "permission-approve",
            Command::PermissionDeny => "permission-deny",
            Command::PendingNext => "pending-next",
            Command::PendingPrevious => "pending-previous",
            Command::CycleModelForward => "cycle-model-forward",
            Command::CycleModelBackward => "cycle-model-backward",
            Command::Timeline => "timeline",
            Command::Overview => "overview",
            Command::ReplayTour => "replay-tour",
            Command::QuickChat => "quick-chat",
            Command::Dictation => "dictation",
            Command::StopSpeaking => "stop-speaking",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|command| command.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Command::NewSession => "New session",
            Command::Palette => "Open command palette",
            Command::Settings => "Open settings",
            Command::ToggleSidebar => "Toggle sidebar",
            Command::Terminal => "Toggle terminal",
            Command::Search => "Search sessions",
            Command::ModelMenu => "Open model selector",
            Command::PreviousSession => "Previous session",
            Command::NextSession => "Next session",
            Command::QuickOpen => "Quick open",
            Command::QuickFiles => "Quick open files",
            Command::QuickBranches => "Quick open branches",
            Command::QuickActions => "Quick open actions",
            Command::SurfaceSession => "Go to session",
            Command::SurfaceFiles => "Go to files",
            Command::SurfaceGit => "Go to git",
            Command::SurfaceTerminal => "Go to terminal",
            Command::SurfaceChanges => "Go to changes",
            Command::PermissionApprove => "Approve pending permission",
            Command::PermissionDeny => "Deny pending permission",
            Command::PendingNext => "Next pending request",
            Command::PendingPrevious => "Previous pending request",
            Command::CycleModelForward => "Cycle favourite model forward",
            Command::CycleModelBackward => "Cycle favourite model backward",
            Command::Timeline => "Open message timeline",
            Command::Overview => "Open overview",
            Command::ReplayTour => "Replay tour",
            Command::QuickChat => "Open Quick Chat",
            Command::Dictation => "Start or stop dictation",
            Command::StopSpeaking => "Stop reading aloud",
        }
    }

    pub fn scope(self) -> Scope {
        match self {
            Command::Search
            | Command::ModelMenu
            | Command::PreviousSession
            | Command::NextSession
            | Command::PermissionApprove
            | Command::PermissionDeny
            | Command::PendingNext
            | Command::PendingPrevious
            | Command::Timeline => Scope::Session,
            Command::Terminal => Scope::Terminal,
            Command::QuickFiles => Scope::Files,
            Command::QuickBranches => Scope::Git,
            _ => Scope::Global,
        }
    }

    /// Whether the command may run while a text field or the terminal has focus.
    pub fn allow_in_text(self) -> bool {
        matches!(
            self,
            Command::Palette
                | Command::QuickOpen
                | Command::QuickFiles
                | Command::QuickBranches
                | Command::QuickActions
                | Command::QuickChat
                | Command::Dictation
                | Command::StopSpeaking
        )
    }

    pub fn default_binding(self) -> Binding {
        let chord = |key, command, ctrl, shift, alt| {
            Binding::from_chord(KeyChord::new(key, command, ctrl, shift, alt))
        };
        match self {
            Command::NewSession => chord(Key::N, true, false, false, false),
            Command::Palette => chord(Key::K, true, false, false, false),
            Command::Settings => chord(Key::Comma, true, false, false, false),
            Command::ToggleSidebar => chord(Key::B, true, false, false, false),
            Command::Terminal => chord(Key::J, true, false, false, false),
            Command::Search => chord(Key::F, true, false, false, false),
            Command::ModelMenu => chord(Key::M, true, false, true, false),
            Command::PreviousSession => chord(Key::ArrowLeft, true, false, false, true),
            Command::NextSession => chord(Key::ArrowRight, true, false, false, true),
            Command::QuickOpen => chord(Key::P, true, false, false, false),
            Command::QuickFiles => chord(Key::O, true, false, true, false),
            Command::QuickBranches => chord(Key::B, true, false, true, false),
            Command::QuickActions => chord(Key::A, true, false, true, false),
            Command::SurfaceSession => chord(Key::Num1, true, false, true, false),
            Command::SurfaceFiles => chord(Key::Num2, true, false, true, false),
            Command::SurfaceGit => chord(Key::Num3, true, false, true, false),
            Command::SurfaceTerminal => chord(Key::Num4, true, false, true, false),
            Command::SurfaceChanges => chord(Key::Num5, true, false, true, false),
            Command::PermissionApprove => chord(Key::Enter, true, false, true, false),
            Command::PermissionDeny => chord(Key::Backspace, true, false, true, false),
            Command::PendingNext => chord(Key::Period, true, false, true, false),
            Command::PendingPrevious => chord(Key::Comma, true, false, true, false),
            Command::CycleModelForward => chord(Key::Period, true, false, false, true),
            Command::CycleModelBackward => chord(Key::Comma, true, false, false, true),
            Command::Timeline => chord(Key::L, true, false, true, false),
            Command::QuickChat => chord(Key::Q, true, false, true, false),
            Command::Dictation => chord(Key::D, true, false, true, false),
            // Overview, replay and stop-speaking are available from the palette;
            // the commands exist so users can bind optional chords themselves.
            Command::Overview | Command::ReplayTour | Command::StopSpeaking => {
                Binding { chords: Vec::new() }
            }
        }
    }
}

/// One chord: modifiers plus a key. Modifiers are canonicalised so `Ctrl+K` and
/// `Mod+K` mean the same physical chord on Windows/Linux, while macOS keeps
/// Control and Command distinct.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyChord {
    pub key: Key,
    pub command: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl KeyChord {
    pub const fn new(key: Key, command: bool, ctrl: bool, shift: bool, alt: bool) -> Self {
        Self {
            key,
            command,
            ctrl,
            shift,
            alt,
        }
        .canonical()
    }

    pub const fn canonical(self) -> Self {
        if cfg!(target_os = "macos") {
            self
        } else if self.command || self.ctrl {
            Self {
                key: self.key,
                command: true,
                ctrl: false,
                shift: self.shift,
                alt: self.alt,
            }
        } else {
            self
        }
    }

    pub fn from_modifiers(modifiers: Modifiers, key: Key) -> Self {
        Self::new(
            key,
            modifiers.command,
            modifiers.ctrl,
            modifiers.shift,
            modifiers.alt,
        )
    }

    pub fn modifiers(self) -> Modifiers {
        Modifiers {
            command: self.command,
            ctrl: self.ctrl,
            shift: self.shift,
            alt: self.alt,
            mac_cmd: false,
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        if text.chars().any(char::is_whitespace) {
            return None;
        }
        let mut key = None;
        let mut command = false;
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        for part in text.split('+') {
            let token = part.trim();
            if token.is_empty() {
                continue;
            }
            match token.to_ascii_lowercase().as_str() {
                "mod" | "cmd" | "command" => command = true,
                "ctrl" | "control" => ctrl = true,
                "shift" => shift = true,
                "alt" | "option" | "opt" => alt = true,
                other => {
                    if key.is_some() {
                        return None;
                    }
                    key = Some(key_from_token(other)?);
                }
            }
        }
        Some(Self::new(key?, command, ctrl, shift, alt))
    }

    pub fn text(self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.command {
            parts.push("Mod".into());
        }
        if self.ctrl {
            parts.push("Ctrl".into());
        }
        if self.shift {
            parts.push("Shift".into());
        }
        if self.alt {
            parts.push("Alt".into());
        }
        parts.push(self.key.name().to_string());
        parts.join("+")
    }
}

/// Resolve a single key token. Lowercasing alone breaks named keys such as
/// `ArrowLeft` and `Enter`, so aliases are matched explicitly first.
pub fn key_from_token(token: &str) -> Option<Key> {
    let token = token.trim();
    if token.is_empty() {
        return None;
    }
    let lower = token.to_ascii_lowercase();
    let key = match lower.as_str() {
        "left" | "arrowleft" => Key::ArrowLeft,
        "right" | "arrowright" => Key::ArrowRight,
        "up" | "arrowup" => Key::ArrowUp,
        "down" | "arrowdown" => Key::ArrowDown,
        "enter" | "return" => Key::Enter,
        "escape" | "esc" => Key::Escape,
        "space" | "spacebar" => Key::Space,
        "tab" => Key::Tab,
        "backspace" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "insert" | "ins" => Key::Insert,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" | "pgup" => Key::PageUp,
        "pagedown" | "pgdn" => Key::PageDown,
        "comma" | "," => Key::Comma,
        "period" | "dot" | "." => Key::Period,
        "slash" | "/" => Key::Slash,
        "backslash" | "\\" => Key::Backslash,
        "minus" | "-" => Key::Minus,
        "plus" | "+" => Key::Plus,
        "equals" | "equal" | "=" => Key::Equals,
        "semicolon" | ";" => Key::Semicolon,
        "quote" | "'" => Key::Quote,
        "backtick" | "backquote" | "grave" | "`" => Key::Backtick,
        "openbracket" | "[" => Key::OpenBracket,
        "closebracket" | "]" => Key::CloseBracket,
        "pipe" | "|" => Key::Pipe,
        "colon" | ":" => Key::Colon,
        "questionmark" | "?" => Key::Questionmark,
        "exclamationmark" | "!" => Key::Exclamationmark,
        "opencurlybracket" | "{" => Key::OpenCurlyBracket,
        "closecurlybracket" | "}" => Key::CloseCurlyBracket,
        other => {
            if let Some(rest) = other.strip_prefix('f')
                && !rest.starts_with('0')
                && let Ok(index) = rest.parse::<usize>()
                && (1..=FUNCTION_KEYS.len()).contains(&index)
            {
                return Some(FUNCTION_KEYS[index - 1]);
            }
            if token.chars().count() != 1
                || !token
                    .chars()
                    .next()
                    .is_some_and(|ch| ch.is_ascii_alphanumeric())
            {
                return None;
            }
            Key::from_name(&token.to_ascii_uppercase())?
        }
    };
    Some(key)
}

/// True for bare modifier keys (Shift, Control, Alt, Super, Fn) that egui emits
/// as physical key presses. They are never chords on their own.
pub fn is_modifier_key(key: Key) -> bool {
    matches!(
        key,
        Key::ShiftLeft
            | Key::ShiftRight
            | Key::ControlLeft
            | Key::ControlRight
            | Key::AltLeft
            | Key::AltRight
            | Key::SuperLeft
            | Key::SuperRight
            | Key::Fn
    )
}

/// Human key label used inside keycaps and palette shortcut labels.
pub fn key_display(key: Key) -> String {
    match key {
        Key::ArrowLeft => "←".into(),
        Key::ArrowRight => "→".into(),
        Key::ArrowUp => "↑".into(),
        Key::ArrowDown => "↓".into(),
        Key::Comma => ",".into(),
        Key::Period => ".".into(),
        Key::Slash => "/".into(),
        Key::Backslash => "\\".into(),
        Key::Minus => "-".into(),
        Key::Plus => "+".into(),
        Key::Equals => "=".into(),
        Key::Semicolon => ";".into(),
        Key::Quote => "'".into(),
        Key::Backtick => "`".into(),
        Key::OpenBracket => "[".into(),
        Key::CloseBracket => "]".into(),
        Key::Space => "Space".into(),
        Key::Enter => "Enter".into(),
        Key::Escape => "Esc".into(),
        Key::Backspace => "Backspace".into(),
        Key::Tab => "Tab".into(),
        other => other.name().to_string(),
    }
}

/// Platform keycaps for one chord, e.g. `["Ctrl", "Shift", "M"]` or `["⌘", "⇧", "M"]`.
pub fn chord_caps(chord: KeyChord) -> Vec<String> {
    let mut caps = Vec::new();
    if cfg!(target_os = "macos") {
        if chord.command {
            caps.push("⌘".into());
        }
        if chord.ctrl {
            caps.push("⌃".into());
        }
        if chord.shift {
            caps.push("⇧".into());
        }
        if chord.alt {
            caps.push("⌥".into());
        }
    } else {
        if chord.command || chord.ctrl {
            caps.push("Ctrl".into());
        }
        if chord.shift {
            caps.push("Shift".into());
        }
        if chord.alt {
            caps.push("Alt".into());
        }
    }
    caps.push(key_display(chord.key));
    caps
}

pub fn chord_label(chord: KeyChord) -> String {
    if cfg!(target_os = "macos") {
        chord_caps(chord).concat()
    } else {
        chord_caps(chord).join("+")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Binding {
    pub chords: Vec<KeyChord>,
}

impl Binding {
    pub fn from_chord(chord: KeyChord) -> Self {
        Self {
            chords: vec![chord],
        }
    }

    pub fn new(key: Key, command: bool, ctrl: bool, shift: bool, alt: bool) -> Self {
        Self::from_chord(KeyChord::new(key, command, ctrl, shift, alt))
    }

    pub fn from_chords(chords: Vec<KeyChord>) -> Option<Self> {
        if chords.is_empty() || chords.len() > MAX_CHORDS {
            return None;
        }
        let mut seen = BTreeSet::new();
        if chords.iter().any(|chord| !seen.insert(*chord)) {
            return None;
        }
        Some(Self { chords })
    }

    pub fn parse(text: &str) -> Option<Self> {
        let chords = text
            .split_whitespace()
            .map(KeyChord::parse)
            .collect::<Option<Vec<_>>>()?;
        Self::from_chords(chords)
    }

    pub fn text(&self) -> String {
        self.chords
            .iter()
            .map(|chord| chord.text())
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn label(&self) -> String {
        self.chords
            .iter()
            .map(|chord| chord_label(*chord))
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn matches_chord(&self, chord: KeyChord) -> bool {
        self.chords.len() == 1 && self.chords[0] == chord
    }

    pub fn matches(&self, ctx: &egui::Context) -> bool {
        if self.chords.len() != 1 {
            return false;
        }
        let expected = self.chords[0];
        ctx.input(|input| {
            input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } if *key == expected.key
                        && KeyChord::from_modifiers(*modifiers, *key) == expected
                )
            })
        })
    }

    pub fn from_modifiers(modifiers: Modifiers, key: Key) -> Self {
        Self::from_chord(KeyChord::from_modifiers(modifiers, key))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingSource {
    Default,
    Global,
    Scope,
}

impl BindingSource {
    pub fn priority(self) -> u8 {
        match self {
            BindingSource::Scope => 0,
            BindingSource::Global => 1,
            BindingSource::Default => 2,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub binding: Binding,
    pub source: BindingSource,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub command: Command,
    pub label: &'static str,
    pub inherited: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Keymap {
    overrides: BTreeMap<String, String>,
    surfaces: BTreeMap<String, BTreeMap<String, String>>,
    scope: Scope,
}

impl Keymap {
    pub fn from_settings(
        settings: &BTreeMap<String, String>,
        surfaces: &BTreeMap<String, BTreeMap<String, String>>,
    ) -> Self {
        let surfaces = surfaces
            .iter()
            .filter_map(|(key, map)| {
                let scope = Scope::from_id(key)?;
                (scope != Scope::Global).then(|| (scope.id().to_string(), map.clone()))
            })
            .collect();
        Self {
            overrides: settings.clone(),
            surfaces,
            scope: Scope::Global,
        }
    }

    pub fn with_scope(mut self, scope: Scope) -> Self {
        self.scope = scope;
        self
    }

    pub fn active_scope(&self) -> Scope {
        self.scope
    }

    pub fn resolve(&self, command: Command) -> Resolved {
        self.resolve_in(command, self.scope)
    }

    pub fn resolve_in(&self, command: Command, scope: Scope) -> Resolved {
        let owner = command.scope();
        if owner != Scope::Global
            && owner == scope
            && let Some(text) = self
                .surfaces
                .get(scope.id())
                .and_then(|map| map.get(command.id()))
            && let Some(binding) = Binding::parse(text)
        {
            return Resolved {
                binding,
                source: BindingSource::Scope,
            };
        }
        if let Some(text) = self.overrides.get(command.id())
            && let Some(binding) = Binding::parse(text)
        {
            return Resolved {
                binding,
                source: BindingSource::Global,
            };
        }
        Resolved {
            binding: command.default_binding(),
            source: BindingSource::Default,
        }
    }

    pub fn binding(&self, command: Command) -> Binding {
        self.resolve(command).binding
    }

    pub fn binding_in(&self, command: Command, scope: Scope) -> Binding {
        self.resolve_in(command, scope).binding
    }

    /// Raw override text stored for `command` in `scope`'s own override table.
    pub fn override_text(&self, command: Command, scope: Scope) -> Option<&str> {
        if scope == Scope::Global {
            return self.overrides.get(command.id()).map(String::as_str);
        }
        if command.scope() != scope {
            return None;
        }
        self.surfaces
            .get(scope.id())
            .and_then(|map| map.get(command.id()))
            .map(String::as_str)
    }

    pub fn shortcut_label(&self, command: Command) -> Option<String> {
        let label = self.binding(command).label();
        (!label.is_empty()).then_some(label)
    }

    pub fn matches(&self, ctx: &egui::Context, command: Command) -> bool {
        self.binding(command).matches(ctx)
    }

    pub fn set(&mut self, command: Command, binding: Option<Binding>) {
        match binding {
            Some(binding) => {
                self.overrides
                    .insert(command.id().to_string(), binding.text());
            }
            None => {
                self.overrides.remove(command.id());
            }
        }
    }

    pub fn set_in(&mut self, command: Command, scope: Scope, binding: Option<Binding>) {
        if scope == Scope::Global {
            self.set(command, binding);
            return;
        }
        if command.scope() != scope {
            return;
        }
        match binding {
            Some(binding) => {
                self.surfaces
                    .entry(scope.id().to_string())
                    .or_default()
                    .insert(command.id().to_string(), binding.text());
            }
            None => {
                if let Some(map) = self.surfaces.get_mut(scope.id()) {
                    map.remove(command.id());
                    if map.is_empty() {
                        self.surfaces.remove(scope.id());
                    }
                }
            }
        }
    }

    /// Conflicts for `binding` on `command` when `scope` is the active scope.
    pub fn conflicts_with(
        &self,
        command: Command,
        scope: Scope,
        binding: &Binding,
    ) -> Vec<Conflict> {
        let mut conflicts = Vec::new();
        if binding.chords.is_empty() {
            // Unbound commands never collide with each other.
            return conflicts;
        }
        for other in Command::ALL {
            if other == command {
                continue;
            }
            if &self.resolve_in(other, scope).binding == binding {
                conflicts.push(Conflict {
                    command: other,
                    label: other.label(),
                    inherited: other.scope() != scope,
                });
            }
        }
        conflicts
    }

    /// Conflicts of `command`'s effective binding in `scope`.
    pub fn conflicts_for(&self, command: Command, scope: Scope) -> Vec<Conflict> {
        let binding = self.binding_in(command, scope);
        self.conflicts_with(command, scope, &binding)
    }

    fn candidates(&self, scope: Scope, focus: Focus) -> Vec<Candidate> {
        Command::ALL
            .iter()
            .enumerate()
            .filter(|(_, command)| focus.allows(**command))
            .map(|(order, command)| {
                let resolved = self.resolve_in(*command, scope);
                Candidate {
                    command: *command,
                    binding: resolved.binding,
                    tier: resolved.source.priority(),
                    order,
                }
            })
            .collect()
    }
}

pub fn commands_in_scope(scope: Scope) -> Vec<Command> {
    Command::ALL
        .into_iter()
        .filter(|command| command.scope() == scope)
        .collect()
}

#[derive(Clone, Debug)]
struct Candidate {
    command: Command,
    binding: Binding,
    tier: u8,
    order: usize,
}

fn best_exact(candidates: &[Candidate], sequence: &[KeyChord]) -> Option<Command> {
    candidates
        .iter()
        .filter(|candidate| candidate.binding.chords.as_slice() == sequence)
        .min_by_key(|candidate| (candidate.tier, candidate.order))
        .map(|candidate| candidate.command)
}

fn is_prefix(candidates: &[Candidate], sequence: &[KeyChord]) -> bool {
    candidates.iter().any(|candidate| {
        candidate.binding.chords.len() > sequence.len()
            && candidate.binding.chords.starts_with(sequence)
    })
}

/// One key press with the modifiers captured on the egui event itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyEvent {
    pub key: Key,
    pub modifiers: Modifiers,
    pub repeat: bool,
}

impl KeyEvent {
    pub fn new(key: Key, modifiers: Modifiers) -> Self {
        Self {
            key,
            modifiers,
            repeat: false,
        }
    }

    pub fn repeated(key: Key, modifiers: Modifiers) -> Self {
        Self {
            key,
            modifiers,
            repeat: true,
        }
    }

    pub fn chord(self) -> KeyChord {
        KeyChord::from_modifiers(self.modifiers, self.key)
    }

    pub fn from_egui(event: &egui::Event) -> Option<Self> {
        let egui::Event::Key {
            key,
            pressed: true,
            repeat,
            modifiers,
            ..
        } = event
        else {
            return None;
        };
        Some(Self {
            key: *key,
            modifiers: *modifiers,
            repeat: *repeat,
        })
    }
}

/// Where keyboard input is going this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Focus {
    pub text: bool,
    pub terminal: bool,
    pub overlay: bool,
}

impl Focus {
    pub fn allows(self, command: Command) -> bool {
        if self.overlay {
            return false;
        }
        if self.text || self.terminal {
            command.allow_in_text()
        } else {
            true
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyOutcome {
    /// Leave the event for widgets.
    Ignored,
    /// Consumed; waiting for the next chord of a longer binding.
    Pending,
    /// Consumed with no command (cancelled or failed sequence).
    Consumed,
    /// Consumed and matched a command.
    Run(Command),
}

impl KeyOutcome {
    pub fn is_consumed(&self) -> bool {
        !matches!(self, KeyOutcome::Ignored)
    }
}

/// Pure chord-sequence state machine. Holds at most one pending prefix.
#[derive(Clone, Debug, Default)]
pub struct KeyState {
    pending: Vec<KeyChord>,
    pending_at: Option<f64>,
    pending_focus: Focus,
    pending_scope: Scope,
}

impl KeyState {
    pub fn pending(&self) -> &[KeyChord] {
        &self.pending
    }

    pub fn is_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn reset(&mut self) {
        self.pending.clear();
        self.pending_at = None;
        self.pending_focus = Focus::default();
        self.pending_scope = Scope::Global;
    }

    pub fn remaining(&self, now: f64) -> Option<Duration> {
        let at = self.pending_at?;
        let left = (CHORD_TIMEOUT_SECONDS - (now - at)).max(0.0);
        Some(Duration::from_secs_f64(left))
    }

    /// Expire a pending sequence. Runs the exact match when one exists.
    pub fn poll_timeout(
        &mut self,
        keymap: &Keymap,
        scope: Scope,
        focus: Focus,
        now: f64,
    ) -> Option<Command> {
        let at = self.pending_at?;
        if now - at < CHORD_TIMEOUT_SECONDS {
            return None;
        }
        let sequence = std::mem::take(&mut self.pending);
        self.pending_at = None;
        self.pending_focus = Focus::default();
        self.pending_scope = Scope::Global;
        if focus.overlay {
            return None;
        }
        let candidates = keymap.candidates(scope, focus);
        best_exact(&candidates, &sequence)
    }

    pub fn on_key(
        &mut self,
        keymap: &Keymap,
        scope: Scope,
        focus: Focus,
        event: KeyEvent,
        now: f64,
    ) -> KeyOutcome {
        if event.repeat || is_modifier_key(event.key) {
            return KeyOutcome::Ignored;
        }
        self.on_chord(keymap, scope, focus, event.chord(), now)
    }

    pub fn on_chord(
        &mut self,
        keymap: &Keymap,
        scope: Scope,
        focus: Focus,
        chord: KeyChord,
        now: f64,
    ) -> KeyOutcome {
        if focus.overlay {
            self.reset();
            return KeyOutcome::Ignored;
        }
        if self.is_pending()
            && (self.pending_scope != scope
                || self.pending_focus.text != focus.text
                || self.pending_focus.terminal != focus.terminal)
        {
            self.reset();
        }
        let was_pending = self.is_pending();
        let candidates = keymap.candidates(scope, focus);
        let mut sequence = self.pending.clone();
        sequence.push(chord);
        let exact = best_exact(&candidates, &sequence);
        let prefix = is_prefix(&candidates, &sequence);

        if let Some(command) = exact {
            if prefix {
                self.pending = sequence;
                self.pending_at = Some(now);
                self.pending_focus = focus;
                self.pending_scope = scope;
                return KeyOutcome::Pending;
            }
            self.reset();
            return KeyOutcome::Run(command);
        }
        if prefix {
            self.pending = sequence;
            self.pending_at = Some(now);
            self.pending_focus = focus;
            self.pending_scope = scope;
            return KeyOutcome::Pending;
        }
        if was_pending {
            self.reset();
            return KeyOutcome::Consumed;
        }
        KeyOutcome::Ignored
    }
}

/// Live capture buffer for the Shortcuts settings page.
#[derive(Clone, Debug, Default)]
pub struct Capturer {
    chords: Vec<KeyChord>,
    updated_at: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureStep {
    Ignored,
    Updated,
    Done(Capture),
}

impl Capturer {
    pub fn chords(&self) -> &[KeyChord] {
        &self.chords
    }

    pub fn reset(&mut self) {
        self.chords.clear();
        self.updated_at = None;
    }

    pub fn remaining(&self, now: f64) -> Option<Duration> {
        let at = self.updated_at?;
        if self.chords.is_empty() {
            return None;
        }
        let left = (CHORD_TIMEOUT_SECONDS - (now - at)).max(0.0);
        Some(Duration::from_secs_f64(left))
    }

    fn finish(&mut self) -> CaptureStep {
        let chords = std::mem::take(&mut self.chords);
        self.updated_at = None;
        match Binding::from_chords(chords) {
            Some(binding) => CaptureStep::Done(Capture::Binding(binding)),
            None => CaptureStep::Ignored,
        }
    }

    pub fn tick(&mut self, now: f64) -> CaptureStep {
        let Some(at) = self.updated_at else {
            return CaptureStep::Ignored;
        };
        if self.chords.is_empty() {
            return CaptureStep::Ignored;
        }
        if now - at >= CHORD_TIMEOUT_SECONDS {
            return self.finish();
        }
        CaptureStep::Ignored
    }

    pub fn on_key(&mut self, event: KeyEvent, now: f64) -> CaptureStep {
        if event.repeat || is_modifier_key(event.key) {
            return CaptureStep::Ignored;
        }
        let chord = event.chord();
        let bare = !chord.command && !chord.ctrl && !chord.shift && !chord.alt;
        if bare && chord.key == Key::Escape {
            self.reset();
            return CaptureStep::Done(Capture::Cancel);
        }
        if bare && chord.key == Key::Delete {
            self.reset();
            return CaptureStep::Done(Capture::Clear);
        }
        if bare && chord.key == Key::Backspace {
            if self.chords.is_empty() {
                self.reset();
                return CaptureStep::Done(Capture::Clear);
            }
            self.chords.pop();
            self.updated_at = Some(now);
            return CaptureStep::Updated;
        }
        if bare && chord.key == Key::Enter {
            if self.chords.is_empty() {
                return CaptureStep::Ignored;
            }
            return self.finish();
        }
        if bare && chord.key == Key::Space {
            if self.chords.is_empty() {
                return CaptureStep::Ignored;
            }
            self.updated_at = Some(now);
            return CaptureStep::Updated;
        }
        if self.chords.len() >= MAX_CHORDS || self.chords.contains(&chord) {
            self.updated_at = Some(now);
            return CaptureStep::Updated;
        }
        self.chords.push(chord);
        self.updated_at = Some(now);
        CaptureStep::Updated
    }

    pub fn press(&mut self, chord: KeyChord, now: f64) -> CaptureStep {
        self.on_key(
            KeyEvent {
                key: chord.key,
                modifiers: chord.modifiers(),
                repeat: false,
            },
            now,
        )
    }

    /// Bare Space separates chords: keep what has been captured and wait for the next.
    pub fn separator(&mut self, now: f64) -> CaptureStep {
        self.on_key(
            KeyEvent {
                key: Key::Space,
                modifiers: Modifiers::NONE,
                repeat: false,
            },
            now,
        )
    }
}

/// Result of a capture interaction in the Shortcuts page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Capture {
    Binding(Binding),
    Clear,
    Cancel,
}

/// Read the frame's key events into `capturer`. Non-modifier key presses are
/// consumed while capturing so they do not leak into a focused text field.
pub fn capture(ctx: &egui::Context, capturer: &mut Capturer, now: f64) -> Option<Capture> {
    if let CaptureStep::Done(capture) = capturer.tick(now) {
        return Some(capture);
    }
    let events = ctx.input(|input| input.events.clone());
    let mut consumed = Vec::new();
    let mut result = None;
    for (index, event) in events.iter().enumerate() {
        if matches!(event, egui::Event::Text(_)) {
            consumed.push(index);
            continue;
        }
        let Some(key_event) = KeyEvent::from_egui(event) else {
            continue;
        };
        if is_modifier_key(key_event.key) {
            continue;
        }
        consumed.push(index);
        match capturer.on_key(key_event, now) {
            CaptureStep::Ignored | CaptureStep::Updated => {}
            CaptureStep::Done(capture) => {
                result = Some(capture);
                break;
            }
        }
    }
    if !consumed.is_empty() {
        ctx.input_mut(|input| {
            for index in consumed.into_iter().rev() {
                if index < input.events.len() {
                    input.events.remove(index);
                }
            }
        });
    }
    result
}

/// Read one non-modifier key press from the frame for simple capture helpers.
pub fn capture_binding(ctx: &egui::Context) -> Option<Binding> {
    ctx.input(|input| {
        input.events.iter().find_map(|event| {
            let event = KeyEvent::from_egui(event)?;
            if event.repeat || is_modifier_key(event.key) {
                return None;
            }
            Some(Binding::from_chord(event.chord()))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: Key, modifiers: Modifiers) -> KeyEvent {
        KeyEvent::new(key, modifiers)
    }

    fn keymap_with(global: &[(&str, &str)], surfaces: &[(&str, &[(&str, &str)])]) -> Keymap {
        let overrides = global
            .iter()
            .map(|(id, text)| (id.to_string(), text.to_string()))
            .collect();
        let surfaces = surfaces
            .iter()
            .map(|(scope, entries)| {
                (
                    scope.to_string(),
                    entries
                        .iter()
                        .map(|(id, text)| (id.to_string(), text.to_string()))
                        .collect(),
                )
            })
            .collect();
        Keymap::from_settings(&overrides, &surfaces)
    }

    #[test]
    fn parses_and_formats_bindings() {
        let binding = Binding::parse("Cmd+Shift+M").unwrap();
        assert_eq!(binding.chords.len(), 1);
        assert_eq!(binding.chords[0].key, Key::M);
        assert!(binding.chords[0].command);
        assert!(binding.chords[0].shift);
        assert!(binding.text().contains('M'));
        assert!(Binding::parse("Nope+Q").is_none());
    }

    #[test]
    fn grammar_is_case_insensitive_and_roundtrips_legacy_strings() {
        for text in [
            "Cmd+Shift+M",
            "cmd+shift+m",
            "MOD+SHIFT+M",
            "Ctrl+ArrowLeft",
            "Alt+Enter",
            "Shift+Escape",
            "Option+Space",
            "Tab",
            "Ctrl+Shift+F12",
            "Ctrl+Comma",
            "Ctrl+/",
            "Ctrl+Plus",
            "Mod+Alt+ArrowRight",
        ] {
            let binding = Binding::parse(text).unwrap_or_else(|| panic!("{text}"));
            assert_eq!(
                Binding::parse(&binding.text()).as_ref(),
                Some(&binding),
                "roundtrip {text} -> {}",
                binding.text()
            );
        }
        let chord = KeyChord::parse("Ctrl+ArrowLeft").unwrap();
        assert_eq!(chord.key, Key::ArrowLeft);
        let enter = KeyChord::parse("Enter").unwrap();
        assert_eq!(enter.key, Key::Enter);
        let escape = KeyChord::parse("Escape").unwrap();
        assert_eq!(escape.key, Key::Escape);
        let f5 = KeyChord::parse("F5").unwrap();
        assert_eq!(f5.key, Key::F5);
        assert!(KeyChord::parse("Ctrl+Nope").is_none());
        assert!(KeyChord::parse("F0").is_none());
        assert!(KeyChord::parse("F13").is_none());
    }

    #[test]
    fn grammar_accepts_one_to_three_chords_and_rejects_invalid_sequences() {
        let binding = Binding::parse("mod+k mod+t").unwrap();
        assert_eq!(binding.chords.len(), 2);
        assert_eq!(binding.chords[0].key, Key::K);
        assert_eq!(binding.chords[1].key, Key::T);
        let three = Binding::parse("mod+k mod+t mod+w").unwrap();
        assert_eq!(three.chords.len(), 3);
        assert_eq!(Binding::parse(&three.text()).unwrap(), three);

        assert!(Binding::parse("").is_none());
        assert!(Binding::parse("   ").is_none());
        assert!(Binding::parse("mod+k mod+t mod+w mod+x").is_none());
        assert!(Binding::parse("mod+k mod+k").is_none());
        assert!(Binding::parse("mod+k nope").is_none());
        assert!(Binding::from_chords(Vec::new()).is_none());
        assert!(
            Binding::from_chords(vec![
                KeyChord::new(Key::K, true, false, false, false),
                KeyChord::new(Key::K, true, false, false, false),
                KeyChord::new(Key::T, true, false, false, false),
                KeyChord::new(Key::W, true, false, false, false),
            ])
            .is_none()
        );
    }

    #[test]
    fn legacy_control_and_mod_parse_to_the_same_physical_chord_off_macos() {
        let ctrl = KeyChord::parse("Ctrl+K").unwrap();
        let moderation = KeyChord::parse("Mod+K").unwrap();
        if cfg!(target_os = "macos") {
            assert!(ctrl.ctrl && !ctrl.command);
            assert!(moderation.command && !moderation.ctrl);
        } else {
            assert_eq!(ctrl, moderation);
            assert!(ctrl.command && !ctrl.ctrl);
            assert_eq!(ctrl.text(), "Mod+K");
        }
    }

    #[test]
    fn defaults_are_stable() {
        let keymap = Keymap::default();
        let binding = keymap.binding(Command::NewSession);
        assert_eq!(binding.chords.len(), 1);
        assert_eq!(binding.chords[0].key, Key::N);
        assert!(binding.chords[0].command);
        assert!(
            keymap.binding(Command::ModelMenu).chords[0].shift,
            "legacy Ctrl+Shift+M default"
        );
        assert!(!keymap.binding(Command::ModelMenu).chords[0].alt);
        assert!(keymap.binding(Command::PreviousSession).chords[0].alt);
        assert_eq!(
            keymap.binding(Command::PreviousSession).chords[0].key,
            Key::ArrowLeft
        );
        for command in Command::ALL {
            let binding = command.default_binding();
            if matches!(
                command,
                Command::ReplayTour | Command::Overview | Command::StopSpeaking
            ) {
                assert!(
                    binding.chords.is_empty(),
                    "{} is unbound by default",
                    command.id()
                );
                continue;
            }
            assert!(Binding::parse(&binding.text()).is_some());
        }
    }

    #[test]
    fn default_bindings_do_not_conflict() {
        let keymap = Keymap::default();
        for scope in Scope::ALL {
            for command in commands_in_scope(scope) {
                let conflicts = keymap.conflicts_for(command, scope);
                assert!(
                    conflicts.is_empty(),
                    "{} conflicts with {:?}",
                    command.id(),
                    conflicts
                );
            }
        }
    }

    #[test]
    fn scope_precedence_prefers_surface_then_global_then_default() {
        let keymap = keymap_with(
            &[
                ("previous-session", "Mod+Shift+P"),
                ("new-session", "Mod+Shift+N"),
            ],
            &[
                (
                    "session",
                    &[
                        ("previous-session", "Mod+Shift+1"),
                        ("new-session", "Mod+Shift+2"),
                    ],
                ),
                ("bogus", &[("search", "Mod+Shift+S")]),
            ],
        );

        let session = keymap.clone().with_scope(Scope::Session);
        let resolved = session.resolve(Command::PreviousSession);
        assert_eq!(resolved.source, BindingSource::Scope);
        assert_eq!(resolved.binding, Binding::parse("Mod+Shift+1").unwrap());

        // Global-scope commands ignore surface tables.
        let new_session = session.resolve(Command::NewSession);
        assert_eq!(new_session.source, BindingSource::Global);
        assert_eq!(new_session.binding, Binding::parse("Mod+Shift+N").unwrap());

        // Another scope falls through to the global override.
        let files = keymap.clone().with_scope(Scope::Files);
        let inherited = files.resolve(Command::PreviousSession);
        assert_eq!(inherited.source, BindingSource::Global);
        assert_eq!(inherited.binding, Binding::parse("Mod+Shift+P").unwrap());

        // Unknown scope ids are ignored and defaults apply.
        let fresh = keymap_with(&[], &[("bogus", &[("search", "Mod+Shift+S")])]);
        let search = fresh.resolve_in(Command::Search, Scope::Session);
        assert_eq!(search.source, BindingSource::Default);
        assert_eq!(search.binding, Command::Search.default_binding());
    }

    #[test]
    fn migration_reads_legacy_keybindings_and_ignores_unknown_scope_ids() {
        let legacy: crate::persist::Settings = serde_json::from_str(
            r#"{
                "keybindings": {
                    "new-session": "Cmd+Shift+N",
                    "palette": "Alt+Space",
                    "previous-session": "Ctrl+Alt+Left"
                }
            }"#,
        )
        .unwrap();
        assert!(legacy.key_surfaces.is_empty());
        let keymap = Keymap::from_settings(&legacy.keybindings, &legacy.key_surfaces);
        let new_session = keymap.binding(Command::NewSession);
        assert_eq!(new_session.chords[0].key, Key::N);
        assert!(new_session.chords[0].command && new_session.chords[0].shift);
        let palette = keymap.binding(Command::Palette);
        assert_eq!(palette.chords[0].key, Key::Space);
        assert!(palette.chords[0].alt);
        let previous = keymap.binding_in(Command::PreviousSession, Scope::Session);
        assert_eq!(previous.chords[0].key, Key::ArrowLeft);
        assert!(previous.chords[0].alt);

        let modern: crate::persist::Settings = serde_json::from_str(
            r#"{
                "keybindings": {},
                "key_surfaces": {
                    "session": { "search": "Mod+K Mod+T" },
                    "unknown": { "search": "Mod+X" }
                }
            }"#,
        )
        .unwrap();
        assert_eq!(modern.key_surfaces["session"]["search"], "Mod+K Mod+T");
        let keymap = Keymap::from_settings(&modern.keybindings, &modern.key_surfaces);
        let resolved = keymap.resolve_in(Command::Search, Scope::Session);
        assert_eq!(resolved.source, BindingSource::Scope);
        assert_eq!(resolved.binding.chords.len(), 2);

        // Unknown scope ids are dropped when the keymap is built.
        let serialized_unknown: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::from([(
            "renamed-scope".to_string(),
            BTreeMap::from([("search".to_string(), "Mod+Y".to_string())]),
        )]);
        let keymap = Keymap::from_settings(&BTreeMap::new(), &serialized_unknown);
        assert_eq!(
            keymap.binding_in(Command::Search, Scope::Session),
            Command::Search.default_binding()
        );
    }

    #[test]
    fn conflict_detection_reports_same_scope_and_inherited_conflicts() {
        // Same scope: Search reuses Previous session's default inside Session.
        let keymap = keymap_with(&[], &[("session", &[("search", "Mod+Alt+Left")])]);
        let search_conflicts = keymap.conflicts_for(Command::Search, Scope::Session);
        assert_eq!(search_conflicts.len(), 1);
        assert_eq!(search_conflicts[0].command, Command::PreviousSession);
        assert!(!search_conflicts[0].inherited);

        // Cross scope: Previous session reuses the global Palette default.
        let keymap = keymap_with(&[], &[("session", &[("previous-session", "Mod+K")])]);
        let previous_conflicts = keymap.conflicts_for(Command::PreviousSession, Scope::Session);
        assert!(
            previous_conflicts
                .iter()
                .any(|conflict| conflict.command == Command::Palette && conflict.inherited)
        );
        assert!(
            !previous_conflicts
                .iter()
                .any(|conflict| !conflict.inherited)
        );

        // Saving is not blocked: the proposed binding still reports the conflict.
        let candidate = Binding::parse("Mod+Shift+1").unwrap();
        let conflicts = keymap.conflicts_with(Command::PreviousSession, Scope::Session, &candidate);
        assert!(
            conflicts.iter().any(|conflict| {
                conflict.command == Command::SurfaceSession && conflict.inherited
            })
        );
    }

    #[test]
    fn exact_binding_runs_immediately() {
        let keymap = Keymap::default();
        let mut state = KeyState::default();
        let outcome = state.on_key(
            &keymap,
            Scope::Global,
            Focus::default(),
            press(Key::N, Modifiers::COMMAND),
            0.0,
        );
        assert_eq!(outcome, KeyOutcome::Run(Command::NewSession));
        assert!(!state.is_pending());
    }

    #[test]
    fn multi_chord_sequence_runs_after_the_last_chord() {
        let keymap = keymap_with(&[("palette", "Mod+K Mod+T")], &[]);
        let mut state = KeyState::default();
        let first = state.on_key(
            &keymap,
            Scope::Global,
            Focus::default(),
            press(Key::K, Modifiers::COMMAND),
            0.0,
        );
        assert_eq!(first, KeyOutcome::Pending);
        assert!(first.is_consumed());
        let second = state.on_key(
            &keymap,
            Scope::Global,
            Focus::default(),
            press(Key::T, Modifiers::COMMAND),
            0.2,
        );
        assert_eq!(second, KeyOutcome::Run(Command::Palette));
        assert!(!state.is_pending());
    }

    #[test]
    fn prefix_waits_for_timeout_and_runs_exact_match() {
        let keymap = keymap_with(&[("quick-actions", "Mod+K Mod+T")], &[]);
        let mut state = KeyState::default();
        let outcome = state.on_key(
            &keymap,
            Scope::Global,
            Focus::default(),
            press(Key::K, Modifiers::COMMAND),
            0.0,
        );
        assert_eq!(outcome, KeyOutcome::Pending);
        assert_eq!(
            state.poll_timeout(&keymap, Scope::Global, Focus::default(), 0.6),
            None
        );
        assert!(state.is_pending());
        assert_eq!(
            state.poll_timeout(&keymap, Scope::Global, Focus::default(), 1.3),
            Some(Command::Palette)
        );
        assert!(!state.is_pending());
    }

    #[test]
    fn prefix_without_exact_match_clears_on_timeout() {
        let keymap = keymap_with(
            &[("palette", ""), ("quick-actions", "Mod+Shift+K Mod+T")],
            &[],
        );
        let mut state = KeyState::default();
        let outcome = state.on_key(
            &keymap,
            Scope::Global,
            Focus::default(),
            press(Key::K, Modifiers::COMMAND | Modifiers::SHIFT),
            0.0,
        );
        assert_eq!(outcome, KeyOutcome::Pending);
        assert_eq!(
            state.poll_timeout(&keymap, Scope::Global, Focus::default(), 1.4),
            None
        );
        assert!(!state.is_pending());
        let after = state.on_key(
            &keymap,
            Scope::Global,
            Focus::default(),
            press(Key::T, Modifiers::COMMAND),
            1.5,
        );
        assert_eq!(after, KeyOutcome::Ignored);
    }

    #[test]
    fn escape_cancels_pending_and_is_consumed_but_passes_through_when_idle() {
        let keymap = keymap_with(&[("quick-actions", "Mod+K Mod+T")], &[]);
        let mut state = KeyState::default();
        state.on_key(
            &keymap,
            Scope::Global,
            Focus::default(),
            press(Key::K, Modifiers::COMMAND),
            0.0,
        );
        let cancelled = state.on_key(
            &keymap,
            Scope::Global,
            Focus::default(),
            press(Key::Escape, Modifiers::NONE),
            0.1,
        );
        assert_eq!(cancelled, KeyOutcome::Consumed);
        assert!(!state.is_pending());
        let idle = state.on_key(
            &keymap,
            Scope::Global,
            Focus::default(),
            press(Key::Escape, Modifiers::NONE),
            0.2,
        );
        assert_eq!(idle, KeyOutcome::Ignored);
    }

    #[test]
    fn mismatched_key_clears_pending_then_unbound_keys_pass_through() {
        let keymap = keymap_with(&[("quick-actions", "Mod+K Mod+T")], &[]);
        let mut state = KeyState::default();
        state.on_key(
            &keymap,
            Scope::Global,
            Focus::default(),
            press(Key::K, Modifiers::COMMAND),
            0.0,
        );
        let mismatch = state.on_key(
            &keymap,
            Scope::Global,
            Focus::default(),
            press(Key::X, Modifiers::NONE),
            0.1,
        );
        assert_eq!(mismatch, KeyOutcome::Consumed);
        assert!(!state.is_pending());
        let typed = state.on_key(
            &keymap,
            Scope::Global,
            Focus::default(),
            press(Key::X, Modifiers::NONE),
            0.2,
        );
        assert_eq!(typed, KeyOutcome::Ignored);
    }

    #[test]
    fn repeats_and_pure_modifiers_are_ignored() {
        let keymap = Keymap::default();
        let mut state = KeyState::default();
        let repeated = state.on_key(
            &keymap,
            Scope::Global,
            Focus::default(),
            KeyEvent::repeated(Key::N, Modifiers::COMMAND),
            0.0,
        );
        assert_eq!(repeated, KeyOutcome::Ignored);
        assert!(!state.is_pending());

        let chord = state.on_key(
            &keymap,
            Scope::Global,
            Focus::default(),
            press(Key::K, Modifiers::COMMAND),
            0.0,
        );
        assert_eq!(chord, KeyOutcome::Run(Command::Palette));

        let keymap = keymap_with(&[("quick-actions", "Mod+K Mod+T")], &[]);
        let mut state = KeyState::default();
        state.on_key(
            &keymap,
            Scope::Global,
            Focus::default(),
            press(Key::K, Modifiers::COMMAND),
            0.0,
        );
        let modifier = state.on_key(
            &keymap,
            Scope::Global,
            Focus::default(),
            press(Key::ControlLeft, Modifiers::CTRL),
            0.1,
        );
        assert_eq!(modifier, KeyOutcome::Ignored);
        assert!(state.is_pending());
        let finish = state.on_key(
            &keymap,
            Scope::Global,
            Focus::default(),
            press(Key::T, Modifiers::COMMAND),
            0.2,
        );
        assert_eq!(finish, KeyOutcome::Run(Command::QuickActions));
    }

    #[test]
    fn text_and_terminal_focus_gate_commands_without_allow_in_text() {
        let keymap = Keymap::default();
        let text = Focus {
            text: true,
            terminal: false,
            overlay: false,
        };
        let mut state = KeyState::default();
        assert_eq!(
            state.on_key(
                &keymap,
                Scope::Global,
                text,
                press(Key::N, Modifiers::COMMAND),
                0.0
            ),
            KeyOutcome::Ignored
        );
        assert_eq!(
            state.on_key(
                &keymap,
                Scope::Global,
                text,
                press(Key::K, Modifiers::COMMAND),
                0.1
            ),
            KeyOutcome::Run(Command::Palette)
        );
        assert_eq!(
            state.on_key(
                &keymap,
                Scope::Global,
                Focus {
                    text: false,
                    terminal: true,
                    overlay: false
                },
                press(Key::N, Modifiers::COMMAND),
                0.2
            ),
            KeyOutcome::Ignored
        );
    }

    #[test]
    fn overlay_blocks_shortcuts_and_clears_pending() {
        let keymap = keymap_with(&[("quick-actions", "Mod+K Mod+T")], &[]);
        let mut state = KeyState::default();
        state.on_key(
            &keymap,
            Scope::Global,
            Focus::default(),
            press(Key::K, Modifiers::COMMAND),
            0.0,
        );
        let overlay = Focus {
            text: false,
            terminal: false,
            overlay: true,
        };
        let blocked = state.on_key(
            &keymap,
            Scope::Global,
            overlay,
            press(Key::T, Modifiers::COMMAND),
            0.1,
        );
        assert_eq!(blocked, KeyOutcome::Ignored);
        assert!(!state.is_pending());
        assert_eq!(
            state.on_key(
                &keymap,
                Scope::Global,
                overlay,
                press(Key::N, Modifiers::COMMAND),
                0.2
            ),
            KeyOutcome::Ignored
        );
    }

    #[test]
    fn scope_overrides_win_runtime_matching_but_only_in_their_surface() {
        let keymap = keymap_with(&[], &[("session", &[("previous-session", "Mod+K")])]);
        let mut session = KeyState::default();
        assert_eq!(
            session.on_key(
                &keymap,
                Scope::Session,
                Focus::default(),
                press(Key::K, Modifiers::COMMAND),
                0.0
            ),
            KeyOutcome::Run(Command::PreviousSession)
        );
        let mut files = KeyState::default();
        assert_eq!(
            files.on_key(
                &keymap,
                Scope::Files,
                Focus::default(),
                press(Key::K, Modifiers::COMMAND),
                0.0
            ),
            KeyOutcome::Run(Command::Palette)
        );
    }

    #[test]
    fn capture_builds_a_two_chord_binding_with_space_and_enter() {
        let mut capturer = Capturer::default();
        assert_eq!(
            capturer.on_key(press(Key::K, Modifiers::COMMAND), 1.0),
            CaptureStep::Updated
        );
        assert_eq!(
            capturer.on_key(press(Key::Space, Modifiers::NONE), 1.1),
            CaptureStep::Updated
        );
        assert_eq!(
            capturer.on_key(press(Key::T, Modifiers::COMMAND), 1.2),
            CaptureStep::Updated
        );
        assert_eq!(capturer.chords().len(), 2);
        let step = capturer.on_key(press(Key::Enter, Modifiers::NONE), 1.3);
        let CaptureStep::Done(Capture::Binding(binding)) = step else {
            panic!("expected binding, got {step:?}");
        };
        assert_eq!(binding.chords.len(), 2);
        assert_eq!(binding.text(), "Mod+K Mod+T");
        assert!(capturer.chords().is_empty());
    }

    #[test]
    fn capture_finalizes_on_timeout_and_ignores_repeats_and_modifiers() {
        let mut capturer = Capturer::default();
        assert_eq!(
            capturer.on_key(press(Key::K, Modifiers::COMMAND), 0.0),
            CaptureStep::Updated
        );
        assert_eq!(
            capturer.on_key(KeyEvent::repeated(Key::K, Modifiers::COMMAND), 0.2),
            CaptureStep::Ignored
        );
        assert_eq!(
            capturer.on_key(press(Key::ControlLeft, Modifiers::CTRL), 0.3),
            CaptureStep::Ignored
        );
        assert_eq!(capturer.tick(1.0), CaptureStep::Ignored);
        let step = capturer.tick(1.3);
        let CaptureStep::Done(Capture::Binding(binding)) = step else {
            panic!("expected timeout binding, got {step:?}");
        };
        assert_eq!(binding.text(), "Mod+K");
    }

    #[test]
    fn capture_backspace_pops_chords_then_clears() {
        let mut capturer = Capturer::default();
        capturer.on_key(press(Key::K, Modifiers::COMMAND), 0.0);
        capturer.on_key(press(Key::Space, Modifiers::NONE), 0.1);
        capturer.on_key(press(Key::T, Modifiers::COMMAND), 0.2);
        assert_eq!(
            capturer.on_key(press(Key::Backspace, Modifiers::NONE), 0.3),
            CaptureStep::Updated
        );
        assert_eq!(capturer.chords().len(), 1);
        assert_eq!(
            capturer.on_key(press(Key::Backspace, Modifiers::NONE), 0.4),
            CaptureStep::Updated
        );
        assert!(capturer.chords().is_empty());
        assert_eq!(
            capturer.on_key(press(Key::Backspace, Modifiers::NONE), 0.5),
            CaptureStep::Done(Capture::Clear)
        );
    }

    #[test]
    fn capture_escape_cancels_and_duplicate_chords_are_ignored() {
        let mut capturer = Capturer::default();
        assert_eq!(
            capturer.on_key(press(Key::K, Modifiers::COMMAND), 0.0),
            CaptureStep::Updated
        );
        assert_eq!(
            capturer.on_key(press(Key::K, Modifiers::COMMAND), 0.1),
            CaptureStep::Updated
        );
        assert_eq!(capturer.chords().len(), 1);
        assert_eq!(
            capturer.on_key(press(Key::Escape, Modifiers::NONE), 0.2),
            CaptureStep::Done(Capture::Cancel)
        );
        assert!(capturer.chords().is_empty());
    }

    #[test]
    fn capture_consumes_key_and_text_events_from_the_context() {
        use eframe::egui::{Context, Event, RawInput};

        let key_event = |key, modifiers, repeat| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat,
            modifiers,
        };
        let ctx = Context::default();
        let clone = ctx.clone();
        let mut capturer = Capturer::default();
        let mut outcome = None;
        let input = RawInput {
            events: vec![
                key_event(Key::ControlLeft, Modifiers::CTRL, false),
                key_event(Key::K, Modifiers::COMMAND, false),
                Event::Text("k".into()),
                key_event(Key::T, Modifiers::COMMAND, true),
                key_event(Key::T, Modifiers::COMMAND, false),
            ],
            ..Default::default()
        };
        let first = ctx.run_ui(input, |_ui| {
            outcome = capture(&clone, &mut capturer, 0.5);
            let leftovers = clone.input(|input| input.events.clone());
            assert!(leftovers.iter().all(|event| match event {
                Event::Key {
                    key, pressed: true, ..
                } => is_modifier_key(*key),
                Event::Text(_) => false,
                _ => true,
            }));
        });
        first.drop_without_applying_deltas();
        assert!(outcome.is_none());
        assert_eq!(capturer.chords().len(), 2);

        let input = RawInput {
            events: vec![key_event(Key::Enter, Modifiers::NONE, false)],
            ..Default::default()
        };
        let second = ctx.run_ui(input, |_ui| {
            outcome = capture(&clone, &mut capturer, 0.6);
        });
        second.drop_without_applying_deltas();
        let Some(Capture::Binding(binding)) = outcome else {
            panic!("expected capture to finish on Enter");
        };
        assert_eq!(binding.text(), "Mod+K Mod+T");
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn windows_style_events_with_ctrl_and_command_set_match_mod_or_ctrl_bindings() {
        let event_modifiers = Modifiers {
            command: true,
            ctrl: true,
            ..Modifiers::NONE
        };
        let pressed = KeyChord::from_modifiers(event_modifiers, Key::K);
        assert_eq!(pressed, KeyChord::parse("Mod+K").unwrap());
        assert_eq!(pressed, KeyChord::parse("Ctrl+K").unwrap());
        let keymap = Keymap::default();
        let mut state = KeyState::default();
        assert_eq!(
            state.on_key(
                &keymap,
                Scope::Global,
                Focus::default(),
                KeyEvent::new(Key::K, event_modifiers),
                0.0
            ),
            KeyOutcome::Run(Command::Palette)
        );
    }
}
