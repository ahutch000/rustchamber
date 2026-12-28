//! Change walkthroughs: model-ordered review steps over the current diff.
//!
//! A walkthrough is a small structured document (chapters -> stops) generated
//! by one explicit model call. Every stop points at real hunks of the current
//! diff by a content-addressed hunk id, so the UI can preview the hunks, jump
//! to them in the Changes view and detect when an edit made a stop outdated.
//!
//! Generated walkthroughs are cached per target + model + language + diff
//! content hash in `walkthroughs/` under the RustChamber config folder with
//! private permissions. The cache is rebuildable and never included in exports.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rchamber_api::models::{Model, ModelRef};
use rchamber_git::{HunkLineKind, parse_file_patch};
use serde::de::{self, Deserializer};
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Version written into cached walkthrough files.
pub const WALKTHROUGH_VERSION: u32 = 1;
/// Default language for generated prose.
pub const DEFAULT_LANGUAGE: &str = "en";
/// Upper bound for the prompt built from the diff. Larger diffs are blocked
/// with a clear "too large" state instead of being silently truncated.
pub const MAX_PROMPT_BYTES: usize = 192 * 1024;
/// Maximum number of stops accepted from one reply.
pub const MAX_STOPS: usize = 120;
/// Timeout for the one model call that writes a walkthrough.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(180);

const MAX_TITLE_CHARS: usize = 160;
const MAX_PROSE_CHARS: usize = 4_000;
const MAX_OBSERVATION_CHARS: usize = 600;
const MAX_OBSERVATIONS_PER_STOP: usize = 8;

// --- document model --------------------------------------------------------

/// Whether a stop drives the change or is background context.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Importance {
    Critical,
    Context,
}

impl Importance {
    /// Short tag shown on the stop. Text, not colour, carries the meaning.
    pub fn tag(self) -> &'static str {
        match self {
            Importance::Critical => "Key change",
            Importance::Context => "Context",
        }
    }

    /// One-line explanation shown as a tooltip.
    pub fn hint(self) -> &'static str {
        match self {
            Importance::Critical => {
                "This step drives the rest of the change, so read it closely. It is not a problem found in your code."
            }
            Importance::Context => "Background that helps explain the surrounding change.",
        }
    }
}

/// Kind of a short observation attached to a stop. Unknown kinds are kept as
/// free text so a model can still surface something outside the common set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObservationKind {
    Decision,
    Cost,
    Limitation,
    Untested,
    Difference,
    Other(String),
}

impl ObservationKind {
    pub fn from_text(text: &str) -> Self {
        let trimmed = text.trim();
        match trimmed.to_ascii_lowercase().as_str() {
            "decision" => Self::Decision,
            "cost" => Self::Cost,
            "limitation" => Self::Limitation,
            "untested" => Self::Untested,
            "difference" => Self::Difference,
            _ => Self::Other(trimmed.to_string()),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Decision => "Decision".into(),
            Self::Cost => "Cost".into(),
            Self::Limitation => "Limitation".into(),
            Self::Untested => "Untested".into(),
            Self::Difference => "Difference".into(),
            Self::Other(text) => text.clone(),
        }
    }

    pub fn hint(&self) -> &'static str {
        match self {
            Self::Decision => "A choice made here that shapes the rest of the change.",
            Self::Cost => "Something this change makes slower, larger or more expensive.",
            Self::Limitation => "Something this change cannot do or does not cover.",
            Self::Untested => "Behaviour that no test in this change exercises.",
            Self::Difference => "An asymmetry between paths that look like they should match.",
            Self::Other(_) => "An additional note from the walkthrough.",
        }
    }
}

impl fmt::Display for ObservationKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label())
    }
}

impl Serialize for ObservationKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Decision => serializer.serialize_str("decision"),
            Self::Cost => serializer.serialize_str("cost"),
            Self::Limitation => serializer.serialize_str("limitation"),
            Self::Untested => serializer.serialize_str("untested"),
            Self::Difference => serializer.serialize_str("difference"),
            Self::Other(text) => serializer.serialize_str(text),
        }
    }
}

impl<'de> Deserialize<'de> for ObservationKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        if text.trim().is_empty() {
            return Err(de::Error::custom("observation kind is empty"));
        }
        Ok(Self::from_text(&text))
    }
}

/// One observation attached to a stop.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Observation {
    pub kind: ObservationKind,
    pub text: String,
}

/// One review stop: a titled, prose explanation tied to real hunks.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Stop {
    pub title: String,
    pub prose: String,
    pub file: String,
    #[serde(default)]
    pub hunk_ids: Vec<String>,
    pub importance: Importance,
    #[serde(default)]
    pub observations: Vec<Observation>,
}

/// A group of related stops.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Chapter {
    pub title: String,
    pub stops: Vec<Stop>,
}

/// The document written by the model.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Walkthrough {
    pub chapters: Vec<Chapter>,
}

impl Walkthrough {
    /// Total number of stops across every chapter.
    pub fn stop_count(&self) -> usize {
        self.chapters
            .iter()
            .map(|chapter| chapter.stops.len())
            .sum()
    }

    /// Files referenced by at least one stop, in first-seen order.
    pub fn referenced_files(&self) -> Vec<String> {
        let mut files = Vec::new();
        for chapter in &self.chapters {
            for stop in &chapter.stops {
                if !files.iter().any(|existing| existing == &stop.file) {
                    files.push(stop.file.clone());
                }
            }
        }
        files
    }
}

/// Parses and strictly validates a model reply against the indexed diff.
pub fn parse_reply(reply: &str, index: &HunkIndex) -> Result<Walkthrough, String> {
    let value = crate::oneshot::json_from_reply(reply)
        .ok_or_else(|| "The reply did not contain a JSON walkthrough object.".to_string())?;
    let walkthrough: Walkthrough = serde_json::from_value(value)
        .map_err(|error| format!("The reply did not match the walkthrough format: {error}"))?;
    validate(&walkthrough, index)?;
    Ok(walkthrough)
}

/// Strict structural validation. Rejects empty documents, blank text, unknown
/// hunk ids and oversized collections so malformed output is never stored.
pub fn validate(walkthrough: &Walkthrough, index: &HunkIndex) -> Result<(), String> {
    if walkthrough.chapters.is_empty() {
        return Err("The walkthrough has no chapters.".into());
    }
    let mut stops = 0usize;
    for (chapter_index, chapter) in walkthrough.chapters.iter().enumerate() {
        let chapter_no = chapter_index + 1;
        check_text(
            &chapter.title,
            MAX_TITLE_CHARS,
            &format!("Chapter {chapter_no} has an empty or oversized title."),
        )?;
        if chapter.stops.is_empty() {
            return Err(format!("Chapter {chapter_no} has no stops."));
        }
        for (stop_index, stop) in chapter.stops.iter().enumerate() {
            let stop_no = stop_index + 1;
            stops += 1;
            if stops > MAX_STOPS {
                return Err(format!(
                    "The walkthrough has more than {MAX_STOPS} stops; split the change instead."
                ));
            }
            let label = format!("Chapter {chapter_no}, stop {stop_no}");
            check_text(
                &stop.title,
                MAX_TITLE_CHARS,
                &format!("{label} has an empty or oversized title."),
            )?;
            check_text(
                &stop.prose,
                MAX_PROSE_CHARS,
                &format!("{label} has empty or oversized prose."),
            )?;
            if stop.file.trim().is_empty() || stop.file.chars().any(|c| c.is_control()) {
                return Err(format!("{label} has an invalid file path."));
            }
            if stop.hunk_ids.is_empty() {
                return Err(format!("{label} does not reference any hunks."));
            }
            let mut seen = BTreeSet::new();
            for id in &stop.hunk_ids {
                if !seen.insert(id.as_str()) {
                    return Err(format!("{label} repeats hunk `{id}`."));
                }
                if !index.ids.contains(id) {
                    return Err(format!(
                        "{label} references hunk `{id}`, which is not in this diff."
                    ));
                }
            }
            if stop.observations.len() > MAX_OBSERVATIONS_PER_STOP {
                return Err(format!(
                    "{label} has more than {MAX_OBSERVATIONS_PER_STOP} observations."
                ));
            }
            for observation in &stop.observations {
                if observation.kind.label().trim().is_empty() {
                    return Err(format!("{label} has an observation with an empty kind."));
                }
                check_text(
                    &observation.text,
                    MAX_OBSERVATION_CHARS,
                    &format!("{label} has an empty or oversized observation."),
                )?;
            }
        }
    }
    Ok(())
}

fn check_text(value: &str, max_chars: usize, message: &str) -> Result<(), String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(message.to_string());
    }
    if value.chars().count() > max_chars {
        return Err(message.to_string());
    }
    Ok(())
}

// --- hunk indexing ---------------------------------------------------------

/// One file's patch as shown in the Changes workbench.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceFile {
    pub path: String,
    pub patch: String,
    pub binary: bool,
}

/// One indexed hunk with its content-addressed id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HunkEntry {
    pub id: String,
    pub file: String,
    pub hunk_index: usize,
    pub header: String,
    /// Complete raw hunk text (header + lines), ready to re-parse for preview.
    pub patch: String,
    pub additions: u32,
    pub deletions: u32,
}

/// Hunks of the current diff, indexed by file and content-addressed id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HunkIndex {
    /// Every file in the diff, including binary files without textual hunks.
    pub files: BTreeSet<String>,
    pub hunks: Vec<HunkEntry>,
    /// All hunk ids currently present.
    pub ids: BTreeSet<String>,
    by_id: BTreeMap<String, usize>,
}

impl HunkIndex {
    pub fn hunk(&self, id: &str) -> Option<&HunkEntry> {
        self.by_id.get(id).and_then(|index| self.hunks.get(*index))
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.hunks.is_empty()
    }
}

fn parse_source_patch(path: &str, patch: &str) -> Option<rchamber_git::FilePatch> {
    if patch.lines().any(|line| line.starts_with("diff --git ")) {
        parse_file_patch(patch)
    } else if !patch.trim().is_empty() {
        let wrapped = format!("diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n{patch}");
        parse_file_patch(&wrapped)
    } else {
        None
    }
}

/// Content-addressed id of one hunk: the file path plus a short hash of the
/// hunk header and lines. Editing the hunk changes its id; editing another
/// hunk in the same file leaves this id intact.
pub fn hunk_id(file: &str, hunk: &rchamber_git::Hunk) -> String {
    let mut hasher = Sha256::new();
    hasher.update(file.as_bytes());
    hasher.update(b"\n");
    hasher.update(hunk.header.as_bytes());
    hasher.update(b"\n");
    for line in &hunk.lines {
        let marker = match line.kind {
            HunkLineKind::Context => b' ',
            HunkLineKind::Added => b'+',
            HunkLineKind::Removed => b'-',
            HunkLineKind::NoNewline => b'\\',
            HunkLineKind::Other => b'?',
        };
        hasher.update([marker]);
        hasher.update(line.text.trim_end_matches('\r').as_bytes());
        hasher.update(b"\n");
    }
    let digest = hex(&hasher.finalize());
    format!("{file}#{}", &digest[..12])
}

/// Builds the hunk index (and ids) for a list of source files.
pub fn index_files(files: &[SourceFile]) -> HunkIndex {
    let mut index = HunkIndex::default();
    for file in files {
        index.files.insert(file.path.clone());
        if file.binary {
            continue;
        }
        let Some(parsed) = parse_source_patch(&file.path, &file.patch) else {
            continue;
        };
        let mut occurrences: BTreeMap<String, usize> = BTreeMap::new();
        for (hunk_index, hunk) in parsed.hunks.iter().enumerate() {
            let base = hunk_id(&file.path, hunk);
            let count = occurrences.entry(base.clone()).or_insert(0);
            *count += 1;
            let id = if *count == 1 {
                base
            } else {
                format!("{base}~{}", *count)
            };
            let mut additions = 0u32;
            let mut deletions = 0u32;
            for line in &hunk.lines {
                match line.kind {
                    HunkLineKind::Added => additions += 1,
                    HunkLineKind::Removed => deletions += 1,
                    _ => {}
                }
            }
            let position = index.hunks.len();
            index.hunks.push(HunkEntry {
                id: id.clone(),
                file: file.path.clone(),
                hunk_index,
                header: hunk.header.clone(),
                patch: hunk.raw.clone(),
                additions,
                deletions,
            });
            index.ids.insert(id.clone());
            index.by_id.insert(id, position);
        }
    }
    index
}

/// Stable hash of the diff content. Independent of file ordering; changes
/// whenever any path, patch or binary flag changes.
pub fn content_hash(files: &[SourceFile]) -> String {
    let mut entries: Vec<(&str, &str, bool)> = files
        .iter()
        .map(|file| (file.path.as_str(), file.patch.as_str(), file.binary))
        .collect();
    entries.sort_unstable();
    let mut hasher = Sha256::new();
    for (path, patch, binary) in entries {
        hasher.update(path.as_bytes());
        hasher.update(b"\0");
        hasher.update([u8::from(binary)]);
        hasher.update(b"\0");
        hasher.update(patch.as_bytes());
        hasher.update(b"\0");
    }
    hex(&hasher.finalize())
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

// --- staleness -------------------------------------------------------------

/// Per-stop staleness derived from the live diff.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Staleness {
    pub total_stops: usize,
    pub stale_stops: usize,
    /// `stale[chapter][stop]`.
    pub stale: Vec<Vec<bool>>,
}

impl Staleness {
    pub fn is_stale(&self, chapter: usize, stop: usize) -> bool {
        self.stale
            .get(chapter)
            .and_then(|stops| stops.get(stop))
            .copied()
            .unwrap_or(false)
    }
}

/// A stop is outdated when its file left the diff or any hunk it references is
/// no longer present (edited, staged away or removed).
pub fn stop_is_stale(stop: &Stop, current: &HunkIndex) -> bool {
    if !current.files.contains(&stop.file) {
        return true;
    }
    stop.hunk_ids.iter().any(|id| !current.ids.contains(id))
}

/// Recomputes hunk membership for every stop of a walkthrough.
pub fn staleness(walkthrough: &Walkthrough, current: &HunkIndex) -> Staleness {
    let mut stale = Vec::with_capacity(walkthrough.chapters.len());
    let mut stale_stops = 0usize;
    let mut total_stops = 0usize;
    for chapter in &walkthrough.chapters {
        let mut row = Vec::with_capacity(chapter.stops.len());
        for stop in &chapter.stops {
            total_stops += 1;
            let outdated = stop_is_stale(stop, current);
            if outdated {
                stale_stops += 1;
            }
            row.push(outdated);
        }
        stale.push(row);
    }
    Staleness {
        total_stops,
        stale_stops,
        stale,
    }
}

// --- prompt builder --------------------------------------------------------

/// Current diff scope a walkthrough is generated for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WalkthroughSource {
    /// Uncommitted working tree changes (staged and unstaged).
    WorkingTree,
    /// Read-only branch comparison (`base...HEAD`).
    Branch { base: String },
    /// Server-side session diff, optionally narrowed to the last turn's paths.
    Session {
        session_id: String,
        paths: Vec<String>,
    },
}

impl WalkthroughSource {
    /// Stable cache target label for this scope.
    pub fn target(&self) -> String {
        match self {
            WalkthroughSource::WorkingTree => "working".into(),
            WalkthroughSource::Branch { base } => format!("branch:{base}"),
            WalkthroughSource::Session { session_id, .. } => format!("session:{session_id}"),
        }
    }
}

/// A bounded prompt plus the hunk index of the diff it describes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub text: String,
    pub index: HunkIndex,
}

fn language_name(language: &str) -> String {
    match language.trim().to_ascii_lowercase().as_str() {
        "" | "en" => "English".into(),
        "ro" => "Romanian".into(),
        "de" => "German".into(),
        "fr" => "French".into(),
        "es" => "Spanish".into(),
        "pt" => "Portuguese".into(),
        "it" => "Italian".into(),
        "nl" => "Dutch".into(),
        "pl" => "Polish".into(),
        "ru" => "Russian".into(),
        "uk" => "Ukrainian".into(),
        "ja" => "Japanese".into(),
        "zh" => "Chinese".into(),
        "ko" => "Korean".into(),
        other => other.to_string(),
    }
}

/// Parses a file patch into normalized source files (used by tests and
/// callers that already have raw patches).
pub fn source_from_patch(path: &str, patch: &str, binary: bool) -> SourceFile {
    SourceFile {
        path: path.to_string(),
        patch: patch.to_string(),
        binary,
    }
}

/// Builds the walkthrough prompt from the current diff. Returns `NoChanges`
/// when there are no files, `TooLarge` when the bounded prompt would exceed
/// [`MAX_PROMPT_BYTES`], and `Unavailable` when only non-textual changes exist.
pub fn build_prompt(files: &[SourceFile], language: &str) -> Result<Prompt, WalkthroughError> {
    if files.is_empty() {
        return Err(WalkthroughError::NoChanges);
    }
    let index = index_files(files);
    if index.hunks.is_empty() {
        return Err(WalkthroughError::Unavailable {
            message: "This change has no textual hunks to explain.".into(),
            remedy: "Choose a scope with text changes, or review binary and renamed files in the Changes view.".into(),
        });
    }
    let language = language_name(language);
    let mut text = String::new();
    text.push_str(
        "You are writing a guided code-review walkthrough for the diff below.\n\
         Explain the change in the order a reviewer should read it, not in file order.\n\n\
         Rules:\n\
         - Return ONLY a JSON object, with no prose before or after it.\n\
         - Shape: {\"chapters\":[{\"title\":\"...\",\"stops\":[{\"title\":\"...\",\"prose\":\"...\",\"file\":\"...\",\"hunk_ids\":[\"...\"],\"importance\":\"critical|context\",\"observations\":[{\"kind\":\"decision|cost|limitation|untested|difference|<free text>\",\"text\":\"...\"}]}]}]}\n\
         - Group stops into a few chapters. Each stop must reference at least one hunk id copied exactly from the list below and use the exact file path shown for that hunk.\n\
         - \"importance\": use \"critical\" only for the one or two stops that drive the rest of the change (Key change); use \"context\" for everything else.\n\
         - \"prose\": plain sentences, no markdown lists or headings, at most a short paragraph per stop.\n\
         - \"observations\": optional and rare; add only when there is a real decision, cost, limitation, untested behaviour or asymmetry to call out.\n\
         - Do not invent files, hunks or behaviour that is not visible in the diff.\n",
    );
    text.push_str(&format!("- Write every title and text in {language}.\n\n"));
    text.push_str("Changed files and hunks:\n");
    let mut digest = String::new();
    let mut current_file = "";
    for file in files {
        let parsed = parse_source_patch(&file.path, &file.patch);
        if current_file != file.path {
            digest.push_str(&format!("\n### File: {}\n", file.path));
            current_file = &file.path;
        }
        let binary = file.binary
            || parsed
                .as_ref()
                .is_some_and(|patch| patch.binary || patch.hunks.is_empty());
        if binary {
            digest.push_str("(binary or non-textual change, no hunks)\n");
            continue;
        }
        let mut any = false;
        for hunk in index.hunks.iter().filter(|entry| entry.file == file.path) {
            any = true;
            digest.push_str(&format!("Hunk id: {}\n", hunk.id));
            digest.push_str(hunk.patch.trim_end_matches('\n'));
            digest.push('\n');
        }
        if !any {
            digest.push_str("(no textual hunks)\n");
        }
    }
    let bytes = text.len() + digest.len();
    if bytes > MAX_PROMPT_BYTES {
        return Err(WalkthroughError::TooLarge {
            bytes,
            limit: MAX_PROMPT_BYTES,
        });
    }
    text.push_str(&digest);
    Ok(Prompt { text, index })
}

// --- model resolution ------------------------------------------------------

/// Model chosen for a walkthrough call, with display name and pricing.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedModel {
    pub reference: ModelRef,
    pub name: String,
    /// Input/output price per million tokens when the catalog lists one.
    pub price: Option<(f64, f64)>,
}

impl ResolvedModel {
    /// Plain-language cost note shown next to the generate action.
    pub fn cost_note(&self) -> String {
        match self.price {
            Some((input, output)) if input > 0.0 || output > 0.0 => format!(
                "Uses {} — one model call per generation; priced at ${input}/${output} per million tokens.",
                self.name
            ),
            _ => format!(
                "Uses {} — one model call per generation; may cost tokens.",
                self.name
            ),
        }
    }
}

fn resolve_against<'a>(
    reference: &ModelRef,
    enabled: &[&'a Model],
) -> Option<(ModelRef, &'a Model)> {
    enabled
        .iter()
        .copied()
        .find(|model| model.provider_id == reference.provider_id && model.id == reference.id)
        .map(|model| (reference.clone(), model))
}

/// Enabled, non-hidden models in catalog order as `(reference, label)` pairs
/// for the walkthrough model picker.
pub fn enabled_model_options(
    models: &[Model],
    hidden_providers: &[String],
) -> Vec<(ModelRef, String)> {
    models
        .iter()
        .filter(|model| {
            model.enabled
                && !hidden_providers
                    .iter()
                    .any(|hidden| hidden == &model.provider_id)
        })
        .map(|model| {
            let reference = ModelRef {
                id: model.id.clone(),
                provider_id: model.provider_id.clone(),
                variant: model.variants.last().map(|variant| variant.id.clone()),
            };
            let name = if model.display_name().trim().is_empty() {
                reference.key()
            } else {
                format!("{} ({})", model.display_name(), model.provider_id)
            };
            (reference, name)
        })
        .collect()
}

/// Resolves the walkthrough model: explicit pick, then the housekeeping model
/// from settings, then the active session's model, then the first enabled
/// model. Hidden providers and disabled models are skipped.
pub fn resolve_model(
    explicit: Option<&ModelRef>,
    housekeeping: Option<&ModelRef>,
    active: Option<&ModelRef>,
    models: &[Model],
    hidden_providers: &[String],
) -> Result<ResolvedModel, String> {
    let enabled: Vec<&Model> = models
        .iter()
        .filter(|model| {
            model.enabled
                && !hidden_providers
                    .iter()
                    .any(|hidden| hidden == &model.provider_id)
        })
        .collect();
    if enabled.is_empty() {
        return Err("No model is enabled for this connection.".into());
    }
    let chosen = explicit
        .and_then(|reference| resolve_against(reference, &enabled))
        .or_else(|| housekeeping.and_then(|reference| resolve_against(reference, &enabled)))
        .or_else(|| active.and_then(|reference| resolve_against(reference, &enabled)))
        .unwrap_or_else(|| {
            let model = enabled[0];
            let reference = ModelRef {
                id: model.id.clone(),
                provider_id: model.provider_id.clone(),
                variant: model.variants.last().map(|variant| variant.id.clone()),
            };
            (reference, model)
        });
    let (reference, model) = chosen;
    let name = if model.display_name().trim().is_empty() {
        reference.key()
    } else {
        model.display_name().to_string()
    };
    let price = model.cost.first().map(|cost| (cost.input, cost.output));
    Ok(ResolvedModel {
        reference,
        name,
        price,
    })
}

// --- cache store -----------------------------------------------------------

/// Identity of one cached walkthrough.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheKey {
    pub target: String,
    pub model: String,
    pub language: String,
    pub content_hash: String,
}

impl CacheKey {
    pub fn file_name(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.target.as_bytes());
        hasher.update(b"\0");
        hasher.update(self.model.as_bytes());
        hasher.update(b"\0");
        hasher.update(self.language.as_bytes());
        hasher.update(b"\0");
        hasher.update(self.content_hash.as_bytes());
        format!("{}.json", hex(&hasher.finalize()))
    }
}

/// A generated walkthrough plus the identity needed to cache and display it.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StoredWalkthrough {
    #[serde(default)]
    pub version: u32,
    pub target: String,
    pub model: String,
    pub language: String,
    pub content_hash: String,
    pub generated_at: i64,
    pub walkthrough: Walkthrough,
}

impl StoredWalkthrough {
    pub fn key(&self) -> CacheKey {
        CacheKey {
            target: self.target.clone(),
            model: self.model.clone(),
            language: self.language.clone(),
            content_hash: self.content_hash.clone(),
        }
    }
}

/// Result of a lookup or generation request sent to the backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WalkthroughPayload {
    /// Cached or freshly generated entry; `None` on a cache miss.
    pub entry: Option<StoredWalkthrough>,
    /// True when the entry was just generated by a model call.
    pub generated: bool,
    pub target: String,
    pub model: String,
    pub language: String,
    pub content_hash: String,
}

/// Default cache folder: `<config>/walkthroughs`.
pub fn store_dir() -> Option<PathBuf> {
    Some(crate::connections::config_dir()?.join("walkthroughs"))
}

fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn ensure_private_file(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Loads one cached walkthrough from `dir`. Corrupt, stale-version or
/// mismatched entries are ignored so the cache stays rebuildable.
pub fn load_cached_in(dir: &Path, key: &CacheKey) -> Option<StoredWalkthrough> {
    let path = dir.join(key.file_name());
    let text = std::fs::read_to_string(&path).ok()?;
    let entry: StoredWalkthrough = serde_json::from_str(&text).ok()?;
    if entry.version != WALKTHROUGH_VERSION {
        return None;
    }
    if entry.target != key.target
        || entry.model != key.model
        || entry.language != key.language
        || entry.content_hash != key.content_hash
    {
        return None;
    }
    if entry.walkthrough.chapters.is_empty() {
        return None;
    }
    Some(entry)
}

/// Writes one cached walkthrough with private permissions.
pub fn save_cached_in(dir: &Path, entry: &StoredWalkthrough) -> Result<PathBuf, String> {
    ensure_private_dir(dir)
        .map_err(|error| format!("could not create the walkthrough cache: {error}"))?;
    let path = dir.join(entry.key().file_name());
    let body = serde_json::to_vec_pretty(entry)
        .map_err(|error| format!("could not encode the walkthrough: {error}"))?;
    let temp = dir.join(format!("{}.tmp", entry.key().file_name()));
    std::fs::write(&temp, body)
        .map_err(|error| format!("could not write the walkthrough: {error}"))?;
    ensure_private_file(&temp);
    if std::fs::rename(&temp, &path).is_err() {
        let _ = std::fs::remove_file(&path);
        std::fs::rename(&temp, &path).map_err(|error| {
            let _ = std::fs::remove_file(&temp);
            format!("could not store the walkthrough: {error}")
        })?;
    }
    ensure_private_file(&path);
    Ok(path)
}

/// Loads a cached walkthrough from the default config folder.
pub fn load_cached(key: &CacheKey) -> Option<StoredWalkthrough> {
    load_cached_in(&store_dir()?, key)
}

/// Saves a walkthrough into the default config folder.
pub fn save_cached(entry: &StoredWalkthrough) -> Result<PathBuf, String> {
    let dir = store_dir().ok_or_else(|| "No configuration folder is available.".to_string())?;
    save_cached_in(&dir, entry)
}

// --- blocked states --------------------------------------------------------

/// Why a walkthrough could not be produced. Every variant carries a short
/// title, message and remedy for the blocked state in the view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WalkthroughError {
    NoChanges,
    NoModel(String),
    TooLarge { bytes: usize, limit: usize },
    Unavailable { message: String, remedy: String },
    Model(String),
    InvalidOutput(String),
    Store(String),
    Cancelled,
}

impl WalkthroughError {
    pub fn title(&self) -> &'static str {
        match self {
            Self::NoChanges => "Nothing to review",
            Self::NoModel(_) => "No model available",
            Self::TooLarge { .. } => "Diff is too large for a walkthrough",
            Self::Unavailable { .. } => "Walkthrough unavailable",
            Self::Model(_) => "The model call did not finish",
            Self::InvalidOutput(_) => "The model reply could not be used",
            Self::Store(_) => "The walkthrough could not be cached",
            Self::Cancelled => "Generation cancelled",
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::NoChanges => "There are no changes in this scope.".into(),
            Self::NoModel(reason) => reason.clone(),
            Self::TooLarge { bytes, limit } => format!(
                "This diff needs {} KB of prompt, above the {} KB walkthrough limit.",
                bytes.div_ceil(1024),
                limit.div_ceil(1024)
            ),
            Self::Unavailable { message, .. } => message.clone(),
            Self::Model(message) => message.clone(),
            Self::InvalidOutput(message) => message.clone(),
            Self::Store(message) => message.clone(),
            Self::Cancelled => "The walkthrough request was cancelled.".into(),
        }
    }

    pub fn remedy(&self) -> String {
        match self {
            Self::NoChanges => "Edit files or switch the scope above, then generate again.".into(),
            Self::NoModel(_) => {
                "Enable a model in Settings, pick one in the walkthrough header, or set a housekeeping model in Settings.".into()
            }
            Self::TooLarge { .. } => {
                "Narrow the scope (branch comparison or last turn) or split the change into smaller pieces, then generate again.".into()
            }
            Self::Unavailable { remedy, .. } => remedy.clone(),
            Self::Model(_) => "Try again, or pick another model in the walkthrough header.".into(),
            Self::InvalidOutput(_) => {
                "Generate again; replies must be JSON that references hunks from this diff.".into()
            }
            Self::Store(_) => {
                "Check that the RustChamber config folder is writable, then generate again.".into()
            }
            Self::Cancelled => "Generate again when you are ready.".into(),
        }
    }
}

// --- Markdown export -------------------------------------------------------

/// Renders a walkthrough as Markdown: every chapter, stop, prose, tag, hunk
/// reference and observation. Stale stops are marked when staleness is given.
pub fn to_markdown(walkthrough: &Walkthrough, stale: Option<&Staleness>) -> String {
    let mut out = String::from("# Change walkthrough\n");
    for (chapter_index, chapter) in walkthrough.chapters.iter().enumerate() {
        let chapter_no = chapter_index + 1;
        out.push_str(&format!("\n## {chapter_no}. {}\n", chapter.title.trim()));
        let mut stop_no = 0usize;
        for (stop_index, stop) in chapter.stops.iter().enumerate() {
            stop_no += 1;
            let outdated = stale.is_some_and(|value| value.is_stale(chapter_index, stop_index));
            out.push_str(&format!(
                "\n### {chapter_no}.{stop_no} {}\n",
                stop.title.trim()
            ));
            out.push_str(&format!(
                "**{}** · `{}` · {}",
                stop.importance.tag(),
                stop.file,
                stop.hunk_ids
                    .iter()
                    .map(|id| format!("`{id}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            if outdated {
                out.push_str(" · **Outdated**");
            }
            out.push_str("\n\n");
            out.push_str(stop.prose.trim());
            out.push('\n');
            if !stop.observations.is_empty() {
                out.push('\n');
                for observation in &stop.observations {
                    out.push_str(&format!(
                        "- **{}:** {}\n",
                        observation.kind.label(),
                        observation.text.trim()
                    ));
                }
            }
        }
    }
    out
}

/// Suggested file name for the Markdown export.
pub fn export_file_name(target: &str) -> String {
    let mut label = String::new();
    for ch in target.chars() {
        if ch.is_ascii_alphanumeric() {
            label.push(ch.to_ascii_lowercase());
        } else if !label.ends_with('-') {
            label.push('-');
        }
    }
    let label = label.trim_matches('-');
    if label.is_empty() {
        "walkthrough.md".into()
    } else {
        format!("walkthrough-{label}.md")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchamber_api::models::ModelVariant;

    fn patch_one() -> String {
        "diff --git a/src/a.rs b/src/a.rs\n\
         index 1111111..2222222 100644\n\
         --- a/src/a.rs\n\
         +++ b/src/a.rs\n\
         @@ -1,3 +1,4 @@\n\
          fn main() {\n\
         -    old();\n\
         +    new();\n\
         +    extra();\n\
          }\n"
        .to_string()
    }

    fn patch_two_hunks() -> String {
        "diff --git a/src/a.rs b/src/a.rs\n\
         index 1111111..2222222 100644\n\
         --- a/src/a.rs\n\
         +++ b/src/a.rs\n\
         @@ -1,3 +1,4 @@\n\
          fn main() {\n\
         -    old();\n\
         +    new();\n\
          }\n\
         @@ -20,3 +21,4 @@\n\
          fn other() {\n\
         -    one();\n\
         +    two();\n\
          }\n"
        .to_string()
    }

    fn files() -> Vec<SourceFile> {
        vec![
            source_from_patch("src/a.rs", &patch_two_hunks(), false),
            source_from_patch(
                "src/b.rs",
                "diff --git a/b.rs b/b.rs\nnew file mode 100644\n--- /dev/null\n+++ b/b.rs\n@@ -0,0 +1,2 @@\n+hello\n+world\n",
                false,
            ),
        ]
    }

    fn fixture_reply(index: &HunkIndex) -> String {
        let ids: Vec<String> = index.hunks.iter().map(|hunk| hunk.id.clone()).collect();
        let first_file = index.hunks[0].file.clone();
        let second_file = index.hunks[2].file.clone();
        serde_json::json!({
            "chapters": [
                {
                    "title": "Read the new flow first",
                    "stops": [
                        {
                            "title": "Replace the old call",
                            "prose": "The entry point now calls new() and adds extra().",
                            "file": first_file,
                            "hunk_ids": [ids[0]],
                            "importance": "critical",
                            "observations": [
                                { "kind": "decision", "text": "Keeps the old helper for callers." },
                                { "kind": "custom note", "text": "Free-text kind is allowed." }
                            ]
                        },
                        {
                            "title": "Other helper",
                            "prose": "The second helper now calls two().",
                            "file": index.hunks[1].file,
                            "hunk_ids": [ids[1]],
                            "importance": "context",
                            "observations": []
                        }
                    ]
                },
                {
                    "title": "New module",
                    "stops": [
                        {
                            "title": "Add hello world",
                            "prose": "A new helper prints a greeting.",
                            "file": second_file,
                            "hunk_ids": [index.hunks[2].id],
                            "importance": "context",
                            "observations": []
                        }
                    ]
                }
            ]
        })
        .to_string()
    }

    #[test]
    fn fixture_response_parses_and_validates() {
        let prompt = build_prompt(&files(), "en").unwrap();
        let reply = format!("```json\n{}\n```", fixture_reply(&prompt.index));
        let walkthrough = parse_reply(&reply, &prompt.index).unwrap();
        assert_eq!(walkthrough.chapters.len(), 2);
        assert_eq!(walkthrough.stop_count(), 3);
        assert_eq!(
            walkthrough.chapters[0].stops[0].importance,
            Importance::Critical
        );
        assert_eq!(
            walkthrough.chapters[0].stops[0].observations[1].kind,
            ObservationKind::Other("custom note".into())
        );
        assert_eq!(
            walkthrough.chapters[0].stops[0].observations[0].kind,
            ObservationKind::Decision
        );
    }

    #[test]
    fn malformed_replies_are_rejected() {
        let index = build_prompt(&files(), "en").unwrap().index;
        let reply = fixture_reply(&index);
        // Not JSON at all.
        assert!(parse_reply("I cannot help with that.", &index).is_err());
        // Missing chapters key.
        assert!(parse_reply("{}", &index).is_err());
        // Unknown top-level field.
        assert!(parse_reply(r#"{"chapters":[],"extra":1}"#, &index).is_err());
        // Empty chapters.
        assert!(parse_reply(r#"{"chapters":[]}"#, &index).is_err());
        // Unknown hunk id.
        let bad = reply.replace(&index.hunks[0].id, "src/a.rs#deadbeef0000");
        assert!(parse_reply(&bad, &index).is_err());
        // Bad importance value.
        let bad = reply.replacen("\"critical\"", "\"important\"", 1);
        assert!(parse_reply(&bad, &index).is_err());
        // Blank prose.
        let value: serde_json::Value = serde_json::from_str(&reply).unwrap();
        let mut blank = value.clone();
        blank["chapters"][0]["stops"][0]["prose"] = "   ".into();
        assert!(parse_reply(&blank.to_string(), &index).is_err());
        // Empty hunk ids.
        let mut no_hunks = value.clone();
        no_hunks["chapters"][0]["stops"][0]["hunk_ids"] = serde_json::json!([]);
        assert!(parse_reply(&no_hunks.to_string(), &index).is_err());
        // Unknown stop field.
        let mut unknown = value;
        unknown["chapters"][0]["stops"][0]["extra"] = true.into();
        assert!(parse_reply(&unknown.to_string(), &index).is_err());
    }

    #[test]
    fn prompt_is_bounded_and_lists_every_hunk_id() {
        let prompt = build_prompt(&files(), "en").unwrap();
        assert!(prompt.text.contains("Hunk id: "));
        assert!(prompt.text.contains("src/a.rs"));
        assert!(prompt.text.contains("src/b.rs"));
        for hunk in &prompt.index.hunks {
            assert!(prompt.text.contains(&hunk.id));
        }
        assert!(prompt.text.contains("English"));
        assert!(build_prompt(&[], "en").unwrap_err() == WalkthroughError::NoChanges);

        let huge = vec![
            source_from_patch(
                "src/big.rs",
                "diff --git a/src/big.rs b/src/big.rs\n--- a/src/big.rs\n+++ b/src/big.rs\n@@ -1,1 +1,1 @@\n-old\n+new\n",
                false,
            ),
            source_from_patch(
                "src/empty_big.txt",
                &format!(
                    "diff --git a/src/empty_big.txt b/src/empty_big.txt\n--- a/x\n+++ b/x\n@@ -1,1 +1,1 @@\n{}",
                    "+x".repeat(MAX_PROMPT_BYTES / 2)
                ),
                false,
            ),
        ];
        match build_prompt(&huge, "en") {
            Err(WalkthroughError::TooLarge { bytes, limit }) => {
                assert!(bytes > limit);
                assert_eq!(limit, MAX_PROMPT_BYTES);
            }
            other => panic!("expected too-large, got {other:?}"),
        }
    }

    #[test]
    fn hunk_ids_are_content_addressed_and_staleness_tracks_edits() {
        let original = files();
        let index = index_files(&original);
        assert_eq!(index.hunks.len(), 3);
        let parsed = parse_file_patch(&patch_two_hunks()).unwrap();
        let first_id = hunk_id("src/a.rs", &parsed.hunks[0]);
        let second_id = hunk_id("src/a.rs", &parsed.hunks[1]);
        assert_ne!(first_id, second_id);
        assert!(index.ids.contains(&first_id));
        assert!(index.ids.contains(&second_id));

        let prompt = build_prompt(&original, "en").unwrap();
        let walkthrough = parse_reply(&fixture_reply(&prompt.index), &prompt.index).unwrap();
        let fresh = staleness(&walkthrough, &index);
        assert_eq!(fresh.total_stops, 3);
        assert_eq!(fresh.stale_stops, 0);
        assert!(!fresh.is_stale(0, 0));

        // Edit only the second hunk of src/a.rs: the first stop stays fresh,
        // the stop that references the edited hunk becomes outdated.
        let mut edited = original.clone();
        edited[0].patch = patch_two_hunks().replace("two();", "three();");
        let edited_index = index_files(&edited);
        let stale = staleness(&walkthrough, &edited_index);
        assert_eq!(stale.stale_stops, 1);
        assert!(!stale.is_stale(0, 0));
        assert!(stale.is_stale(0, 1));
        assert!(!stale.is_stale(1, 0));

        // Removing the file makes every stop in it outdated.
        let remaining = vec![original[1].clone()];
        let stale = staleness(&walkthrough, &index_files(&remaining));
        assert_eq!(stale.stale_stops, 2);
        assert!(stale.is_stale(0, 0));
        assert!(stale.is_stale(0, 1));
    }

    #[test]
    fn content_hash_ignores_order_and_changes_with_edits() {
        let files = files();
        let mut reversed = files.clone();
        reversed.reverse();
        assert_eq!(content_hash(&files), content_hash(&reversed));
        let mut edited = files.clone();
        edited[0].patch = patch_one();
        assert_ne!(content_hash(&files), content_hash(&edited));
    }

    #[test]
    fn model_resolution_follows_documented_order() {
        let model = |provider: &str, id: &str, enabled: bool| Model {
            id: id.into(),
            model_id: id.into(),
            provider_id: provider.into(),
            name: id.into(),
            family: None,
            kind: None,
            variants: vec![ModelVariant {
                id: "high".into(),
                settings: serde_json::json!({}),
            }],
            cost: vec![rchamber_api::models::ModelCost {
                input: 0.5,
                output: 1.5,
                cache: None,
            }],
            status: None,
            enabled,
            limit: None,
            time: None,
            capabilities: None,
        };
        let reference = |provider: &str, id: &str| ModelRef {
            id: id.into(),
            provider_id: provider.into(),
            variant: None,
        };
        let models = vec![
            model("p", "disabled", false),
            model("hidden", "one", true),
            model("p", "house", true),
            model("p", "active", true),
            model("p", "first", true),
        ];
        let hidden = vec!["hidden".to_string()];

        let explicit = resolve_model(
            Some(&reference("p", "active")),
            Some(&reference("p", "house")),
            Some(&reference("p", "active")),
            &models,
            &hidden,
        )
        .unwrap();
        assert_eq!(explicit.reference.id, "active");

        let from_house = resolve_model(
            None,
            Some(&reference("p", "house")),
            Some(&reference("p", "active")),
            &models,
            &hidden,
        )
        .unwrap();
        assert_eq!(from_house.reference.id, "house");
        assert!(from_house.cost_note().contains("house"));
        assert!(from_house.cost_note().contains("$0.5/$1.5"));
        assert_eq!(from_house.price, Some((0.5, 1.5)));

        let from_active = resolve_model(
            None,
            Some(&reference("p", "gone")),
            Some(&reference("p", "active")),
            &models,
            &hidden,
        )
        .unwrap();
        assert_eq!(from_active.reference.id, "active");

        let fallback = resolve_model(None, None, None, &models, &hidden).unwrap();
        assert_eq!(fallback.reference.id, "house");
        assert_eq!(fallback.reference.variant.as_deref(), Some("high"));

        // A hidden explicit pick is skipped instead of being used silently.
        let skipped_hidden = resolve_model(
            Some(&reference("hidden", "one")),
            None,
            None,
            &models,
            &hidden,
        )
        .unwrap();
        assert_eq!(skipped_hidden.reference.provider_id, "p");

        let none_enabled = vec![model("p", "off", false)];
        assert!(resolve_model(None, None, None, &none_enabled, &[]).is_err());
    }

    fn stored(entry: &Walkthrough, key: &CacheKey) -> StoredWalkthrough {
        StoredWalkthrough {
            version: WALKTHROUGH_VERSION,
            target: key.target.clone(),
            model: key.model.clone(),
            language: key.language.clone(),
            content_hash: key.content_hash.clone(),
            generated_at: 42,
            walkthrough: entry.clone(),
        }
    }

    #[test]
    fn cache_round_trips_and_is_keyed_by_target_model_language_and_content() {
        let dir = tempfile::tempdir().unwrap();
        let prompt = build_prompt(&files(), "en").unwrap();
        let walkthrough = parse_reply(&fixture_reply(&prompt.index), &prompt.index).unwrap();
        let key = CacheKey {
            target: "working".into(),
            model: "p/one".into(),
            language: "en".into(),
            content_hash: content_hash(&files()),
        };
        let entry = stored(&walkthrough, &key);
        let path = save_cached_in(dir.path(), &entry).unwrap();
        assert!(path.exists());
        let loaded = load_cached_in(dir.path(), &key).unwrap();
        assert_eq!(loaded, entry);

        for other in [
            CacheKey {
                target: "branch:main".into(),
                ..key.clone()
            },
            CacheKey {
                model: "p/two".into(),
                ..key.clone()
            },
            CacheKey {
                language: "ro".into(),
                ..key.clone()
            },
            CacheKey {
                content_hash: "different".into(),
                ..key.clone()
            },
        ] {
            assert!(load_cached_in(dir.path(), &other).is_none());
        }

        // Corrupt entries are ignored rather than failing the lookup.
        std::fs::write(&path, "{not json").unwrap();
        assert!(load_cached_in(dir.path(), &key).is_none());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700);
            save_cached_in(dir.path(), &entry).unwrap();
            let file_mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600);
        }
    }

    #[test]
    fn markdown_export_contains_chapters_stops_prose_and_observations() {
        let prompt = build_prompt(&files(), "en").unwrap();
        let walkthrough = parse_reply(&fixture_reply(&prompt.index), &prompt.index).unwrap();
        let markdown = to_markdown(&walkthrough, None);
        assert!(markdown.starts_with("# Change walkthrough"));
        assert!(markdown.contains("## 1. Read the new flow first"));
        assert!(markdown.contains("## 2. New module"));
        assert!(markdown.contains("### 1.1 Replace the old call"));
        assert!(markdown.contains("**Key change**"));
        assert!(markdown.contains("**Context**"));
        assert!(markdown.contains("The entry point now calls new() and adds extra()."));
        assert!(markdown.contains("- **Decision:** Keeps the old helper for callers."));
        assert!(markdown.contains("- **custom note:** Free-text kind is allowed."));
        assert!(markdown.contains("`src/a.rs`"));
        assert!(!markdown.contains("Outdated"));

        let index = index_files(&files());
        let stale = Staleness {
            total_stops: 3,
            stale_stops: 1,
            stale: vec![vec![false, true], vec![false]],
        };
        let markdown = to_markdown(&walkthrough, Some(&stale));
        assert!(markdown.contains("**Outdated**"));
        let _ = index;

        assert_eq!(export_file_name("working"), "walkthrough-working.md");
        assert_eq!(
            export_file_name("branch:origin/main"),
            "walkthrough-branch-origin-main.md"
        );
    }

    #[test]
    fn blocked_states_explain_a_remedy() {
        let cases = [
            WalkthroughError::NoChanges,
            WalkthroughError::NoModel("No model is enabled.".into()),
            WalkthroughError::TooLarge {
                bytes: 400 * 1024,
                limit: MAX_PROMPT_BYTES,
            },
            WalkthroughError::Unavailable {
                message: "No local repo.".into(),
                remedy: "Use a local checkout.".into(),
            },
            WalkthroughError::Model("timed out".into()),
            WalkthroughError::InvalidOutput("bad json".into()),
            WalkthroughError::Store("disk full".into()),
            WalkthroughError::Cancelled,
        ];
        for error in cases {
            assert!(!error.title().is_empty());
            assert!(!error.message().is_empty());
            assert!(!error.remedy().is_empty());
        }
        let too_large = WalkthroughError::TooLarge {
            bytes: 400 * 1024,
            limit: MAX_PROMPT_BYTES,
        };
        assert!(too_large.message().contains("KB"));
        assert!(too_large.remedy().contains("Narrow"));
    }
}
