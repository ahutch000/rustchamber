//! Parallel run-group schema and pure prompt helpers.
//!
//! Sessions launched together carry a single top-level metadata key,
//! [`METADATA_KEY`], whose value is a [`MultiRunMeta`]. The metadata is the
//! source of truth for grouping so groups survive restarts and session list
//! refreshes.

use rchamber_api::models::Session;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Top-level session metadata key for run-group membership.
pub const METADATA_KEY: &str = "rustchamber.multirun";

/// Warning shown in the launch dialog whenever runs share one folder.
pub const SHARED_FOLDER_WARNING: &str =
    "All runs share this folder. Changes from different runs can overwrite each other.";

/// Maximum characters kept per run answer when building a fusion prompt.
pub const MAX_ANSWER_CHARS: usize = 16_000;

/// Maximum total characters of answers included in a fusion prompt.
pub const MAX_FUSION_PROMPT_CHARS: usize = 48_000;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MultiRunMeta {
    /// Run group identifier shared by every session in the group.
    pub group: String,
    /// `"run"` for parallel candidates, `"fused"` for a merged session.
    #[serde(default)]
    pub role: String,
    /// Model index within the launch order.
    #[serde(default)]
    pub index: usize,
    #[serde(default)]
    pub total: usize,
    /// Model key (`provider/id`).
    #[serde(default)]
    pub model: String,
    /// Prompt variant index (0 = the shared prompt).
    #[serde(default)]
    pub variant: usize,
    /// Worktree directory when the run has its own worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    /// Base branch used for a per-run worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// User-facing title for the group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Source run session ids for a fused session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    /// Judge model key for a fused session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judge: Option<String>,
    /// Billing note shown with the fused session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_note: Option<String>,
    /// Merged answer text stored on the fused session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged: Option<String>,
}

impl MultiRunMeta {
    pub fn is_fused(&self) -> bool {
        self.role == "fused"
    }
}

/// Reads run-group metadata from a session, if present and valid.
pub fn meta_from_session(session: &Session) -> Option<MultiRunMeta> {
    meta_from_value(session.metadata.as_ref())
}

/// Reads run-group metadata directly from a metadata value.
pub fn meta_from_value(metadata: Option<&Value>) -> Option<MultiRunMeta> {
    let value = metadata?;
    let raw = value.get(METADATA_KEY).or_else(|| {
        value
            .get("rustchamber")
            .and_then(|namespace| namespace.get("multirun"))
    })?;
    serde_json::from_value::<MultiRunMeta>(raw.clone()).ok()
}

/// Inserts run-group metadata without dropping any other metadata keys.
pub fn with_meta(existing: Option<&Value>, meta: &MultiRunMeta) -> Value {
    let mut root = match existing {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };
    root.insert(
        METADATA_KEY.to_string(),
        serde_json::to_value(meta).unwrap_or(Value::Null),
    );
    Value::Object(root)
}

/// A final answer contributed to a fusion request.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct FusedAnswer {
    /// Source session id.
    pub session_id: String,
    /// Model label shown in the prompt (`provider/id`).
    pub model: String,
    /// Final assistant text of the run (never reasoning or tool output).
    pub text: String,
}

/// One-line excerpt of an assistant answer for cards and previews.
pub fn excerpt(text: &str, max_chars: usize) -> String {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if max_chars == 0 {
        return String::new();
    }
    if clean.chars().count() <= max_chars {
        return clean;
    }
    let take = max_chars.saturating_sub(1);
    let mut out: String = clean.chars().take(take).collect();
    out.push('…');
    out
}

fn truncated_answer(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let count = trimmed.chars().count();
    if count <= max_chars {
        return trimmed.to_string();
    }
    let keep = max_chars.saturating_sub(24);
    let mut out: String = trimmed.chars().take(keep).collect();
    out.push_str("\n… [answer truncated for fusion]");
    out
}

/// Builds the judge prompt from final answers only. No tool output, reasoning
/// steps or session transcripts are included.
pub fn fuse_prompt(answers: &[FusedAnswer]) -> String {
    let mut prompt = String::from(
        "You are merging the final answers of several parallel model runs into one answer for the user.\n\
         Rules:\n\
         - Use only the final answers below. Do not invent files, commands or results that are not present.\n\
         - Keep everything correct and useful from each answer.\n\
         - When answers conflict, choose the best-supported result and briefly say what you chose.\n\
         - Do not mention internal run numbers unless you need them to explain a conflict.\n\
         - Return the merged answer only, in Markdown.\n\n",
    );
    let per_answer = if answers.is_empty() {
        MAX_ANSWER_CHARS
    } else {
        (MAX_FUSION_PROMPT_CHARS / answers.len()).min(MAX_ANSWER_CHARS)
    };
    for (index, answer) in answers.iter().enumerate() {
        let model = if answer.model.trim().is_empty() {
            "unknown model".to_string()
        } else {
            answer.model.trim().to_string()
        };
        prompt.push_str(&format!("## Run {} — {model}\n", index + 1));
        let body = truncated_answer(&answer.text, per_answer.max(256));
        if body.is_empty() {
            prompt.push_str("(no final answer)\n");
        } else {
            prompt.push_str(&body);
            prompt.push('\n');
        }
        prompt.push('\n');
    }
    prompt
}

/// The title given to a fused session so it is clearly labelled as merged.
pub fn fused_title(group_title: &str) -> String {
    let title = group_title.trim();
    if title.is_empty() {
        "LLM-merged — parallel runs".to_string()
    } else {
        format!("LLM-merged — {title}")
    }
}

/// Billing note shown next to the judge picker and on the fused card.
pub fn cost_note(model_key: &str) -> String {
    let model = if model_key.trim().is_empty() {
        "the selected judge model"
    } else {
        model_key.trim()
    };
    format!(
        "Fusion sends one extra request to {model}. Normal provider rates apply on top of the runs already started."
    )
}

/// Builds a filesystem- and branch-safe identifier for a run group and its
/// per-run worktrees.
pub fn worktree_slug(group_id: &str, index: usize, total: usize) -> String {
    let mut base = String::new();
    for ch in group_id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            base.push(ch);
        } else if ch == '/' || ch == ' ' || ch == '.' {
            base.push('-');
        }
        if base.len() >= 24 {
            break;
        }
    }
    let base = if base.is_empty() {
        "runs".to_string()
    } else {
        base
    };
    let width = total.to_string().len().max(2);
    format!("{base}-run-{:0width$}", index + 1, width = width)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn metadata_round_trips_without_dropping_other_keys() {
        let existing = json!({
            "rustchamber": { "pinned": { "at": 1.0 } },
            "custom": 7
        });
        let meta = MultiRunMeta {
            group: "multi-1".into(),
            role: "run".into(),
            index: 1,
            total: 3,
            model: "openai/gpt".into(),
            variant: 2,
            worktree: Some("/tmp/wt".into()),
            base: Some("main".into()),
            title: Some("Compare".into()),
            ..MultiRunMeta::default()
        };
        let value = with_meta(Some(&existing), &meta);
        assert_eq!(value["custom"], 7);
        assert_eq!(value["rustchamber"]["pinned"]["at"], 1.0);
        let decoded = meta_from_value(Some(&value)).expect("decoded");
        assert_eq!(decoded, meta);
        let session: Session = serde_json::from_value(json!({
            "id": "ses_1",
            "projectID": "p1",
            "time": { "created": 1.0, "updated": 2.0 },
            "metadata": value
        }))
        .expect("session");
        assert_eq!(meta_from_session(&session), Some(meta));
        assert!(meta_from_value(None).is_none());
    }

    #[test]
    fn fused_prompt_uses_only_final_answers_and_is_bounded() {
        let answers = vec![
            FusedAnswer {
                session_id: "s1".into(),
                model: "openai/a".into(),
                text: "Answer A".into(),
            },
            FusedAnswer {
                session_id: "s2".into(),
                model: "anthropic/b".into(),
                text: "Answer B".into(),
            },
        ];
        let prompt = fuse_prompt(&answers);
        assert!(prompt.contains("## Run 1 — openai/a"));
        assert!(prompt.contains("Answer A"));
        assert!(prompt.contains("## Run 2 — anthropic/b"));
        assert!(prompt.contains("Answer B"));
        assert!(!prompt.contains("tool"));
        assert!(prompt.len() < MAX_FUSION_PROMPT_CHARS + 2048);

        let huge = vec![
            FusedAnswer {
                session_id: "s1".into(),
                model: "m".into(),
                text: "x".repeat(MAX_ANSWER_CHARS * 2),
            };
            4
        ];
        let prompt = fuse_prompt(&huge);
        assert!(prompt.len() <= MAX_FUSION_PROMPT_CHARS + 4096);
        assert!(prompt.contains("truncated for fusion"));
        assert!(fuse_prompt(&[]).contains("merging"));
    }

    #[test]
    fn titles_cost_note_and_worktree_slugs_are_stable() {
        assert_eq!(fused_title("Compare"), "LLM-merged — Compare");
        assert!(fused_title("  ").starts_with("LLM-merged"));
        assert!(cost_note("openai/gpt").contains("openai/gpt"));
        assert_eq!(worktree_slug("multi 12/3", 0, 3), "multi-12-3-run-01");
        assert_eq!(worktree_slug("", 9, 12), "runs-run-10");
        assert_eq!(excerpt("a  b   c", 10), "a b c");
        assert_eq!(excerpt("abcdefghij", 5), "abcd…");
    }
}
