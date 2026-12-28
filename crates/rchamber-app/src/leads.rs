//! Lead-lite: local lead briefs, child-session mapping and digest generation.
//!
//! A *lead* is an ordinary session the user flagged as leading a direction of
//! work. RustChamber stores the brief (objective + notes) and the list of child
//! sessions handed to it in `leads.json` under the config folder (honoring
//! `RCHAMBER_CONFIG_DIR`, private permissions, never exported, never uploaded).
//! Child sessions remain normal sessions: marking one as a child changes only
//! this local mapping, and "Stop leading" keeps the brief and the mapping so
//! leading can be resumed.
//!
//! ## No hidden prompt injection
//!
//! The digest is computed purely from local signals (pending permissions,
//! running sessions, unread completions) and never calls a model. RustChamber
//! does not inject a hidden system prompt or tool into the lead session: the
//! brief is not part of the model's context unless the user sends it. Every
//! reply the digest sends is an ordinary, visible user message through the
//! normal send path, so it appears in the transcript like anything the user
//! typed. "Send brief" is the explicit way to put the brief in front of the
//! lead.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rchamber_api::models::Session;
use serde::{Deserialize, Serialize};

use crate::connections::config_dir;

/// File name of the lead store inside the config folder.
pub const LEADS_FILE: &str = "leads.json";
/// Schema version of `leads.json`.
pub const LEADS_VERSION: u32 = 1;
/// Longest accepted brief (objective + notes) in characters.
pub const MAX_BRIEF_CHARS: usize = 4_000;
/// Newest completion is considered "recent" for this long.
pub const RECENT_COMPLETION_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;

fn default_version() -> u32 {
    LEADS_VERSION
}

/// Objective and working notes for a lead session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeadBrief {
    #[serde(default)]
    pub objective: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub updated_at: i64,
}

impl LeadBrief {
    pub fn is_empty(&self) -> bool {
        self.objective.trim().is_empty() && self.notes.trim().is_empty()
    }

    /// Character count used for the "n of limit" counter.
    pub fn len(&self) -> usize {
        self.objective.chars().count() + self.notes.chars().count()
    }

    /// Plain-text rendering sent when the user explicitly asks to send the brief.
    pub fn to_message(&self) -> String {
        let mut text = String::from("Lead brief");
        let objective = self.objective.trim();
        let notes = self.notes.trim();
        if !objective.is_empty() {
            text.push_str("\n\nObjective:\n");
            text.push_str(objective);
        }
        if !notes.is_empty() {
            text.push_str("\n\nNotes:\n");
            text.push_str(notes);
        }
        text
    }
}

/// One flagged lead session.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lead {
    pub session_id: String,
    /// Leading is active. Stopping keeps the brief, children and declined list.
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub brief: LeadBrief,
    /// Child sessions handed to this lead, in handoff order.
    #[serde(default)]
    pub children: Vec<String>,
    /// Suggestion ids the user declined, so they stay out of the digest.
    #[serde(default)]
    pub declined: Vec<String>,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
}

impl Lead {
    pub fn is_active(&self) -> bool {
        self.active
    }
}

/// Local lead mapping persisted as `leads.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeadStore {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub leads: BTreeMap<String, Lead>,
}

impl Default for LeadStore {
    fn default() -> Self {
        Self {
            version: LEADS_VERSION,
            leads: BTreeMap::new(),
        }
    }
}

impl LeadStore {
    pub fn path() -> Option<PathBuf> {
        Some(config_dir()?.join(LEADS_FILE))
    }

    pub fn load() -> Self {
        Self::path()
            .map(|path| Self::load_from(&path))
            .unwrap_or_default()
    }

    pub fn load_from(path: &Path) -> Self {
        let mut store = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<Self>(&text).ok())
            .unwrap_or_default();
        store.version = LEADS_VERSION;
        store.sanitize();
        store
    }

    /// Drops inconsistent entries (empty ids, duplicate children, self-hands).
    fn sanitize(&mut self) {
        let ids: Vec<String> = self.leads.keys().cloned().collect();
        for id in ids {
            let mut seen = std::collections::HashSet::new();
            if let Some(lead) = self.leads.get_mut(&id) {
                lead.session_id = id.clone();
                lead.children
                    .retain(|child| child != &id && seen.insert(child.clone()));
                lead.declined.sort();
                lead.declined.dedup();
                if lead.brief.len() > MAX_BRIEF_CHARS {
                    lead.brief.objective = truncate_chars(&lead.brief.objective, MAX_BRIEF_CHARS);
                    lead.brief.notes.clear();
                }
            }
        }
    }

    pub fn save(&self) -> bool {
        Self::path().is_some_and(|path| self.save_to(&path))
    }

    pub fn save_to(&self, path: &Path) -> bool {
        let Some(parent) = path.parent() else {
            return false;
        };
        if create_private_dir(parent).is_err() {
            return false;
        }
        let Ok(text) = serde_json::to_string_pretty(self) else {
            return false;
        };
        let temp = path.with_extension("json.tmp");
        if std::fs::write(&temp, text).is_err() {
            return false;
        }
        ensure_private_file(&temp);
        if std::fs::rename(&temp, path).is_err() {
            let _ = std::fs::remove_file(&temp);
            return false;
        }
        ensure_private_file(path);
        true
    }

    pub fn is_lead(&self, session_id: &str) -> bool {
        self.leads.contains_key(session_id)
    }

    pub fn is_active_lead(&self, session_id: &str) -> bool {
        self.leads.get(session_id).is_some_and(Lead::is_active)
    }

    pub fn lead(&self, session_id: &str) -> Option<&Lead> {
        self.leads.get(session_id)
    }

    /// The lead a session is handed to, if any.
    pub fn lead_for_child(&self, session_id: &str) -> Option<&Lead> {
        self.leads
            .values()
            .find(|lead| lead.children.iter().any(|child| child == session_id))
    }

    /// Flag a session as a lead, or resume leading when it already is one.
    /// Returns `true` when the store changed.
    pub fn make_lead(&mut self, session_id: &str, now: i64) -> bool {
        if session_id.trim().is_empty() {
            return false;
        }
        // A session cannot be its own lead's child or another lead's child and
        // a lead at the same time; detach it first so the mapping stays single.
        self.detach_child(session_id);
        let lead = self
            .leads
            .entry(session_id.to_string())
            .or_insert_with(|| Lead {
                session_id: session_id.to_string(),
                active: false,
                brief: LeadBrief::default(),
                children: Vec::new(),
                declined: Vec::new(),
                created_at: now,
                updated_at: now,
            });
        let changed = !lead.active;
        lead.active = true;
        if changed {
            lead.updated_at = now;
        }
        changed
    }

    /// Stops leading. The brief, children and declined suggestions are kept so
    /// leading can be resumed; child sessions are untouched and never archived.
    pub fn stop_leading(&mut self, session_id: &str, now: i64) -> bool {
        let Some(lead) = self.leads.get_mut(session_id) else {
            return false;
        };
        if !lead.active {
            return false;
        }
        lead.active = false;
        lead.updated_at = now;
        true
    }

    /// Resumes leading for an existing lead. Never creates a new lead entry.
    pub fn resume_leading(&mut self, session_id: &str, now: i64) -> bool {
        let Some(lead) = self.leads.get_mut(session_id) else {
            return false;
        };
        if lead.active {
            return false;
        }
        lead.active = true;
        lead.updated_at = now;
        true
    }

    /// Removes the lead marker entirely and detaches its children. The brief is
    /// gone afterwards; use [`LeadStore::stop_leading`] to keep it.
    pub fn forget_lead(&mut self, session_id: &str) -> bool {
        self.leads.remove(session_id).is_some()
    }

    /// Saves the brief for an existing lead. Rejects non-leads and text longer
    /// than [`MAX_BRIEF_CHARS`].
    pub fn set_brief(
        &mut self,
        session_id: &str,
        objective: &str,
        notes: &str,
        now: i64,
    ) -> Result<(), String> {
        let Some(lead) = self.leads.get_mut(session_id) else {
            return Err("Flag this session as a lead before writing a brief.".into());
        };
        let objective = objective.trim_end_matches(['\r', '\n']).to_string();
        let notes = notes.trim_end_matches(['\r', '\n']).to_string();
        let total = objective.chars().count() + notes.chars().count();
        if total > MAX_BRIEF_CHARS {
            return Err(format!(
                "Brief is too long ({total} of {MAX_BRIEF_CHARS} characters)."
            ));
        }
        if lead.brief.objective == objective && lead.brief.notes == notes {
            return Ok(());
        }
        lead.brief = LeadBrief {
            objective,
            notes,
            updated_at: now,
        };
        lead.updated_at = now;
        Ok(())
    }

    /// Hands a child session to a lead. The target must already be a lead and
    /// cannot be the child itself; a child belongs to at most one lead.
    pub fn handoff(&mut self, child_id: &str, lead_id: &str, now: i64) -> Result<(), String> {
        if child_id == lead_id {
            return Err("A session cannot be its own child.".into());
        }
        if !self.leads.contains_key(lead_id) {
            return Err("Flag the target session as a lead first.".into());
        }
        self.detach_child(child_id);
        if let Some(lead) = self.leads.get_mut(lead_id) {
            lead.children.push(child_id.to_string());
            lead.updated_at = now;
        }
        Ok(())
    }

    /// Detaches a child session from its lead, returning the previous lead id.
    pub fn detach_child(&mut self, child_id: &str) -> Option<String> {
        let mut previous = None;
        for lead in self.leads.values_mut() {
            let before = lead.children.len();
            lead.children.retain(|child| child != child_id);
            if lead.children.len() != before {
                previous = Some(lead.session_id.clone());
            }
        }
        previous
    }

    /// Remembers a declined suggestion for a lead.
    pub fn decline_suggestion(&mut self, lead_id: &str, suggestion_id: &str) -> bool {
        let Some(lead) = self.leads.get_mut(lead_id) else {
            return false;
        };
        if lead.declined.iter().any(|id| id == suggestion_id) {
            return false;
        }
        lead.declined.push(suggestion_id.to_string());
        lead.declined.sort();
        true
    }

    /// Child sessions of `lead_id` that currently exist, in handoff order.
    pub fn children_sessions<'a>(&self, lead_id: &str, all: &'a [Session]) -> Vec<&'a Session> {
        let Some(lead) = self.leads.get(lead_id) else {
            return Vec::new();
        };
        lead.children
            .iter()
            .filter_map(|child| all.iter().find(|session| &session.id == child))
            .collect()
    }
}

fn truncate_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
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

// ---------------------------------------------------------------------------
// Digest
// ---------------------------------------------------------------------------

/// Local signals for one child session of a lead.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChildSignal {
    pub id: String,
    pub title: String,
    pub busy: bool,
    /// Pending permission request or other input gate on that session.
    pub needs_input: bool,
    /// Unread and idle: the session likely finished work to review.
    pub unread: bool,
    pub updated_at: f64,
}

/// Signals the digest is computed from. Everything here comes from local app
/// state; no model is called.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DigestInput {
    pub lead_id: String,
    pub lead_title: String,
    pub lead_busy: bool,
    pub lead_needs_input: bool,
    pub children: Vec<ChildSignal>,
    pub now: f64,
}

/// Section an item is shown under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DigestKind {
    NeedsYou,
    Active,
    Completed,
    Suggestion,
}

/// One digest row.
#[derive(Clone, Debug, PartialEq)]
pub struct DigestItem {
    pub id: String,
    pub kind: DigestKind,
    /// Session the item is about (for "Open session" / "From ...").
    pub session_id: Option<String>,
    /// Short headline, e.g. a child session title.
    pub title: String,
    /// Status line ("Waiting for your decision", "Working", ...).
    pub detail: String,
    /// For suggestions: the visible reply Accept sends to the lead.
    pub prompt: Option<String>,
    pub recommended: bool,
}

/// Computed digest for one lead.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Digest {
    pub needs_you: Vec<DigestItem>,
    pub active: Vec<DigestItem>,
    pub completed: Vec<DigestItem>,
    pub suggestions: Vec<DigestItem>,
}

impl Digest {
    pub fn total(&self) -> usize {
        self.needs_you.len() + self.active.len() + self.completed.len() + self.suggestions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.total() == 0
    }
}

/// Formats an elapsed duration ("4m", "2h 10m", "3d") for digest rows.
pub fn format_elapsed(ms: f64) -> String {
    if !ms.is_finite() || ms <= 0.0 {
        return "now".into();
    }
    let minutes = (ms / 60_000.0).floor() as i64;
    if minutes < 1 {
        return "under a minute".into();
    }
    let days = minutes / 1_440;
    let hours = (minutes % 1_440) / 60;
    let mins = minutes % 60;
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else {
        format!("{mins}m")
    }
}

/// Computes the digest from local signals. Deterministic and side-effect free.
/// Suggestions are suppressed while leading is stopped, and suggestions the
/// user declined are left out.
pub fn build_digest(lead: &Lead, input: &DigestInput) -> Digest {
    let mut digest = Digest::default();

    if input.lead_needs_input {
        digest.needs_you.push(DigestItem {
            id: format!("need:{}", lead.session_id),
            kind: DigestKind::NeedsYou,
            session_id: Some(lead.session_id.clone()),
            title: if input.lead_title.trim().is_empty() {
                "Lead session".into()
            } else {
                input.lead_title.clone()
            },
            detail: "Waiting for your permission decision".into(),
            prompt: None,
            recommended: false,
        });
    }
    if input.lead_busy && lead.active {
        digest.active.push(DigestItem {
            id: format!("work:{}", lead.session_id),
            kind: DigestKind::Active,
            session_id: Some(lead.session_id.clone()),
            title: if input.lead_title.trim().is_empty() {
                "Lead session".into()
            } else {
                input.lead_title.clone()
            },
            detail: "Lead is working".into(),
            prompt: None,
            recommended: false,
        });
    }
    for child in &input.children {
        let title = if child.title.trim().is_empty() {
            "Child session".into()
        } else {
            child.title.clone()
        };
        if child.needs_input {
            digest.needs_you.push(DigestItem {
                id: format!("need:{}", child.id),
                kind: DigestKind::NeedsYou,
                session_id: Some(child.id.clone()),
                title: title.clone(),
                detail: "Waiting for your permission decision".into(),
                prompt: None,
                recommended: false,
            });
        }
        if child.busy {
            digest.active.push(DigestItem {
                id: format!("work:{}", child.id),
                kind: DigestKind::Active,
                session_id: Some(child.id.clone()),
                title: title.clone(),
                detail: if child.needs_input {
                    "Waiting on you".into()
                } else {
                    "Working".into()
                },
                prompt: None,
                recommended: false,
            });
        } else if child.unread && input.now - child.updated_at <= RECENT_COMPLETION_MS {
            digest.completed.push(DigestItem {
                id: format!("done:{}", child.id),
                kind: DigestKind::Completed,
                session_id: Some(child.id.clone()),
                title: title.clone(),
                detail: format!("Finished {}", format_elapsed(input.now - child.updated_at)),
                prompt: None,
                recommended: false,
            });
        }
    }

    if lead.active {
        let declined = |id: &str| lead.declined.iter().any(|declined| declined == id);
        let mut suggestions = Vec::new();
        for child in &input.children {
            let title = if child.title.trim().is_empty() {
                "Child session".into()
            } else {
                child.title.clone()
            };
            if child.needs_input {
                suggestions.push(DigestItem {
                    id: format!("suggest:explain:{}", child.id),
                    kind: DigestKind::Suggestion,
                    session_id: Some(child.id.clone()),
                    title: format!("Ask the lead to explain the pending request in {title}"),
                    detail: "The request stays untouched until you answer it yourself.".into(),
                    prompt: Some(format!(
                        "A permission request is waiting in \"{title}\". Explain what it will do before I approve it."
                    )),
                    recommended: true,
                });
            }
            if !child.busy && child.unread && input.now - child.updated_at <= RECENT_COMPLETION_MS {
                suggestions.push(DigestItem {
                    id: format!("suggest:review:{}", child.id),
                    kind: DigestKind::Suggestion,
                    session_id: Some(child.id.clone()),
                    title: format!("Ask the lead to review the finished work in {title}"),
                    detail: "Sends a visible message to the lead.".into(),
                    prompt: Some(format!(
                        "Review the finished work in \"{title}\" and report what changed."
                    )),
                    recommended: true,
                });
            }
        }
        let any_busy_child = input.children.iter().any(|child| child.busy);
        if !input.lead_busy && any_busy_child {
            suggestions.push(DigestItem {
                id: "suggest:progress".into(),
                kind: DigestKind::Suggestion,
                session_id: Some(lead.session_id.clone()),
                title: "Ask the lead for a progress check".into(),
                detail: "Sends a visible message to the lead.".into(),
                prompt: Some("Check progress on the active tasks and report back briefly.".into()),
                recommended: suggestions.is_empty(),
            });
        }
        if input.children.is_empty() && !lead.brief.is_empty() {
            suggestions.push(DigestItem {
                id: "suggest:split".into(),
                kind: DigestKind::Suggestion,
                session_id: Some(lead.session_id.clone()),
                title: "Ask the lead how it would split the objective".into(),
                detail: "Sends a visible message to the lead.".into(),
                prompt: Some("Suggest how to split this objective into child sessions.".into()),
                recommended: suggestions.is_empty(),
            });
        }
        if !input.lead_busy && suggestions.is_empty() {
            suggestions.push(DigestItem {
                id: "suggest:summary".into(),
                kind: DigestKind::Suggestion,
                session_id: Some(lead.session_id.clone()),
                title: "Ask the lead to summarise progress and next steps".into(),
                detail: "Sends a visible message to the lead.".into(),
                prompt: Some("Summarise what you have done so far and what is next.".into()),
                recommended: true,
            });
        }
        digest.suggestions = suggestions
            .into_iter()
            .filter(|item| !declined(&item.id))
            .collect();
    }
    digest
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchamber_api::models::{Session as ApiSession, SessionTime};

    fn session(id: &str, parent: Option<&str>) -> ApiSession {
        ApiSession {
            id: id.into(),
            parent_id: parent.map(str::to_string),
            project_id: "proj".into(),
            slug: None,
            agent: None,
            model: None,
            cost: 0.0,
            tokens: Default::default(),
            outcome: None,
            time: SessionTime {
                created: 0.0,
                updated: 0.0,
                busy: None,
                idle: None,
                viewed: None,
                archived: None,
            },
            title: Some(id.into()),
            subpath: None,
            metadata: None,
            permissions: None,
            revert: None,
            location: None,
            fork: None,
        }
    }

    fn child(
        id: &str,
        title: &str,
        busy: bool,
        needs_input: bool,
        unread: bool,
        updated_at: f64,
    ) -> ChildSignal {
        ChildSignal {
            id: id.into(),
            title: title.into(),
            busy,
            needs_input,
            unread,
            updated_at,
        }
    }

    #[test]
    fn make_stop_resume_lead_keeps_brief_and_children() {
        let mut store = LeadStore::default();
        let mut all = vec![session("lead", None), session("child", None)];
        all[0].title = Some("Lead".into());
        all[1].title = Some("Child".into());

        assert!(store.make_lead("lead", 100));
        assert!(!store.make_lead("lead", 101), "already leading");
        assert!(store.is_active_lead("lead"));
        store
            .set_brief("lead", "Ship the usage page", "Keep it local", 102)
            .unwrap();
        store.handoff("child", "lead", 103).unwrap();

        assert!(store.stop_leading("lead", 200));
        assert!(!store.stop_leading("lead", 201), "already stopped");
        assert!(store.is_lead("lead"));
        assert!(!store.is_active_lead("lead"));
        let lead = store.lead("lead").unwrap();
        assert_eq!(lead.brief.objective, "Ship the usage page");
        assert_eq!(lead.brief.notes, "Keep it local");
        assert_eq!(lead.children, vec!["child".to_string()]);
        assert_eq!(store.children_sessions("lead", &all).len(), 1);
        // Child sessions remain normal sessions with no extra flags.
        assert_eq!(all[1].id, "child");

        // Resuming keeps everything and is reversible.
        assert!(store.resume_leading("lead", 300));
        assert!(store.is_active_lead("lead"));
        assert_eq!(
            store.lead("lead").unwrap().children,
            vec!["child".to_string()]
        );
        assert!(!store.resume_leading("lead", 301));

        // Forgetting removes the marker and detaches children.
        assert!(store.forget_lead("lead"));
        assert!(store.lead_for_child("child").is_none());
    }

    #[test]
    fn brief_requires_a_lead_and_respects_length_limit() {
        let mut store = LeadStore::default();
        assert!(store.set_brief("nope", "x", "", 1).is_err());
        store.make_lead("lead", 1);
        let long = "a".repeat(MAX_BRIEF_CHARS + 1);
        let error = store.set_brief("lead", &long, "", 2).unwrap_err();
        assert!(error.contains("too long"));
        assert!(store.lead("lead").unwrap().brief.is_empty());
        store.set_brief("lead", "Objective", "Notes", 3).unwrap();
        let brief = &store.lead("lead").unwrap().brief;
        assert_eq!(brief.len(), "Objective".len() + "Notes".len());
        assert!(brief.to_message().contains("Objective:\nObjective"));
        assert!(brief.to_message().contains("Notes:\nNotes"));
    }

    #[test]
    fn handoff_mapping_is_single_and_reversible() {
        let mut store = LeadStore::default();
        store.make_lead("lead-a", 1);
        store.make_lead("lead-b", 2);
        assert!(store.handoff("chat-1", "lead-a", 3).is_ok());
        assert_eq!(store.lead_for_child("chat-1").unwrap().session_id, "lead-a");
        // Handing to another lead moves the mapping instead of duplicating it.
        assert!(store.handoff("chat-1", "lead-b", 4).is_ok());
        assert_eq!(store.lead_for_child("chat-1").unwrap().session_id, "lead-b");
        assert!(store.lead("lead-a").unwrap().children.is_empty());
        assert_eq!(
            store.lead("lead-b").unwrap().children,
            vec!["chat-1".to_string()]
        );
        // Self-handoff and unknown leads are rejected.
        assert!(store.handoff("lead-a", "lead-a", 5).is_err());
        assert!(store.handoff("chat-1", "missing", 5).is_err());
        // Detaching is reversible: the child is a plain session again and can be
        // handed back.
        assert_eq!(store.detach_child("chat-1").as_deref(), Some("lead-b"));
        assert!(store.lead_for_child("chat-1").is_none());
        assert!(store.handoff("chat-1", "lead-a", 6).is_ok());
        assert_eq!(store.lead_for_child("chat-1").unwrap().session_id, "lead-a");
        // Making a child a lead detaches it from its previous lead.
        assert!(store.make_lead("chat-1", 7));
        assert!(store.lead_for_child("chat-1").is_none());
    }

    #[test]
    fn store_persists_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("leads.json");
        let mut store = LeadStore::default();
        store.make_lead("lead", 10);
        store.set_brief("lead", "Objective", "Notes", 11).unwrap();
        store.handoff("child-1", "lead", 12).unwrap();
        store.handoff("child-2", "lead", 13).unwrap();
        store.decline_suggestion("lead", "suggest:summary");
        store.stop_leading("lead", 14);
        assert!(store.save_to(&path));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let restored = LeadStore::load_from(&path);
        assert_eq!(restored, store);
        let lead = restored.lead("lead").unwrap();
        assert!(!lead.active);
        assert_eq!(lead.brief.objective, "Objective");
        assert_eq!(
            lead.children,
            vec!["child-1".to_string(), "child-2".to_string()]
        );
        assert_eq!(lead.declined, vec!["suggest:summary".to_string()]);
    }

    #[test]
    fn corrupt_store_loads_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("leads.json");
        std::fs::write(&path, "not json").unwrap();
        let store = LeadStore::load_from(&path);
        assert!(store.leads.is_empty());
    }

    #[test]
    fn sanitize_drops_self_and_duplicate_children() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("leads.json");
        std::fs::write(
            &path,
            r#"{"version":1,"leads":{"a":{"session_id":"a","active":true,"children":["a","b","b","c"]}}}"#,
        )
        .unwrap();
        let store = LeadStore::load_from(&path);
        assert_eq!(
            store.lead("a").unwrap().children,
            vec!["b".to_string(), "c".to_string()]
        );
    }

    #[test]
    fn digest_collects_local_signals() {
        let mut store = LeadStore::default();
        store.make_lead("lead", 1);
        store.set_brief("lead", "Objective", "", 2).unwrap();
        store.handoff("busy", "lead", 3).unwrap();
        store.handoff("waiting", "lead", 4).unwrap();
        store.handoff("done", "lead", 5).unwrap();
        let lead = store.lead("lead").unwrap();
        let now = 10_000_000.0;
        let input = DigestInput {
            lead_id: "lead".into(),
            lead_title: "Lead".into(),
            lead_busy: false,
            lead_needs_input: false,
            children: vec![
                child("busy", "Worker A", true, false, false, now - 60_000.0),
                child("waiting", "Worker B", true, true, false, now - 120_000.0),
                child("done", "Worker C", false, false, true, now - 5.0 * 60_000.0),
                child(
                    "old",
                    "Old worker",
                    false,
                    false,
                    true,
                    now - 48.0 * 3_600_000.0,
                ),
            ],
            now,
        };
        let digest = build_digest(lead, &input);
        assert_eq!(digest.needs_you.len(), 1);
        assert_eq!(digest.needs_you[0].session_id.as_deref(), Some("waiting"));
        assert_eq!(
            digest.needs_you[0].detail,
            "Waiting for your permission decision"
        );
        // Active: busy + waiting (reported as "Waiting on you").
        assert_eq!(digest.active.len(), 2);
        assert!(
            digest
                .active
                .iter()
                .any(|item| item.id == "work:busy" && item.detail == "Working")
        );
        assert!(
            digest
                .active
                .iter()
                .any(|item| item.id == "work:waiting" && item.detail == "Waiting on you")
        );
        // Completed: only the recent unread child; "old" is outside the window.
        assert_eq!(digest.completed.len(), 1);
        assert_eq!(digest.completed[0].id, "done:done");
        assert!(digest.completed[0].detail.starts_with("Finished "));
        // Suggestions: explain pending request + review finished work + progress.
        let ids: Vec<&str> = digest
            .suggestions
            .iter()
            .map(|item| item.id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec![
                "suggest:explain:waiting",
                "suggest:review:done",
                "suggest:progress"
            ]
        );
        assert!(digest.suggestions[0].recommended);
        assert!(
            digest.suggestions[0]
                .prompt
                .as_deref()
                .unwrap()
                .contains("Worker B")
        );
        assert_eq!(digest.total(), 7);
        assert!(!digest.is_empty());
    }

    #[test]
    fn declined_suggestions_stay_out_and_stop_leading_hides_suggestions() {
        let mut store = LeadStore::default();
        store.make_lead("lead", 1);
        let now = 2_000_000.0;
        let input = DigestInput {
            lead_id: "lead".into(),
            lead_title: "Lead".into(),
            lead_busy: true,
            lead_needs_input: true,
            children: Vec::new(),
            now,
        };
        let digest = build_digest(store.lead("lead").unwrap(), &input);
        // Busy lead: no suggestion except when idle; needs-you still reported.
        assert_eq!(digest.needs_you.len(), 1);
        assert_eq!(digest.active.len(), 1);
        assert!(digest.suggestions.is_empty());

        let idle = DigestInput {
            lead_busy: false,
            lead_needs_input: false,
            now,
            ..input.clone()
        };
        let digest = build_digest(store.lead("lead").unwrap(), &idle);
        assert_eq!(digest.suggestions.len(), 1);
        assert_eq!(digest.suggestions[0].id, "suggest:summary");
        assert!(digest.suggestions[0].prompt.is_some());

        // Declining remembers it.
        assert!(store.decline_suggestion("lead", "suggest:summary"));
        assert!(!store.decline_suggestion("lead", "suggest:summary"));
        let digest = build_digest(store.lead("lead").unwrap(), &idle);
        assert!(digest.suggestions.is_empty());

        // Stopped lead: no suggestions, but signals still show and brief stays.
        store.stop_leading("lead", 3);
        let digest = build_digest(store.lead("lead").unwrap(), &input);
        assert!(digest.suggestions.is_empty());
        assert_eq!(digest.needs_you.len(), 1);
        assert!(digest.active.is_empty(), "lead not working while stopped");
    }

    #[test]
    fn digest_elapsed_formatting() {
        assert_eq!(format_elapsed(30_000.0), "under a minute");
        assert_eq!(format_elapsed(5.0 * 60_000.0), "5m");
        assert_eq!(
            format_elapsed(2.0 * 3_600_000.0 + 10.0 * 60_000.0),
            "2h 10m"
        );
        assert_eq!(format_elapsed(3.0 * 86_400_000.0), "3d 0h");
        assert_eq!(format_elapsed(0.0), "now");
    }
}
