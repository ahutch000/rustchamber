//! Session goal state, durable store, evaluator prompt and reducer.
//!
//! Goals live in `<config dir>/goals.json`, keyed by session id. A goal is
//! armed explicitly by the user (or by a scheduled task with "Run as goal").
//! While active, after every successful turn a small evaluator model is asked
//! whether the objective is done, should continue, or needs the user. The
//! evaluator is the only automatic model call in RustChamber and only runs for
//! an explicitly armed goal.
//!
//! State machine:
//!
//! ```text
//! Armed --(turn starts / prompt sent)--> Active
//! Active --(turn succeeded)--> Evaluating --(done)--> Complete
//!                                         --(continue, under budget)--> Active
//!                                         --(needs user)--> Blocked
//!                                         --(error)--> Paused
//! Active/Evaluating --(user message, permission ask, failure, Pause)--> Paused
//! Paused/Blocked --(Resume)--> Active
//! Active/Evaluating --(budget or turn limit)--> BudgetReached / Paused
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rchamber_api::models::ModelRef;
use serde::{Deserialize, Serialize};

pub const GOALS_VERSION: u32 = 1;
/// Default evaluator budget when the user leaves the field empty.
pub const DEFAULT_TOKEN_BUDGET: u64 = 100_000;
/// Hard cap on evaluator continuations per goal.
pub const MAX_CONTINUATION_TURNS: u32 = 12;
/// Longest transcript excerpt sent to the evaluator.
pub const MAX_EVAL_TRANSCRIPT_CHARS: usize = 24_000;
/// Longest objective kept when sent to the evaluator.
pub const MAX_OBJECTIVE_CHARS: usize = 4_000;

fn default_version() -> u32 {
    GOALS_VERSION
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    Armed,
    Active,
    Evaluating,
    Paused,
    Blocked,
    BudgetReached,
    Complete,
}

impl GoalStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Armed => "Armed",
            Self::Active => "Active",
            Self::Evaluating => "Evaluating",
            Self::Paused => "Paused",
            Self::Blocked => "Blocked",
            Self::BudgetReached => "Budget reached",
            Self::Complete => "Complete",
        }
    }

    /// True while the goal may still send continuations.
    pub fn is_live(self) -> bool {
        matches!(self, Self::Armed | Self::Active | Self::Evaluating)
    }

    pub fn is_running(self) -> bool {
        matches!(self, Self::Active | Self::Evaluating)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Goal {
    pub objective: String,
    pub token_budget: u64,
    pub eval_model: Option<ModelRef>,
    pub status: GoalStatus,
    /// Continuations sent so far.
    pub turns: u32,
    /// Session tokens reported at the last evaluation.
    pub used_tokens: u64,
    /// Visible explanation for Paused / Blocked / Complete / Budget states.
    pub reason: Option<String>,
    /// The goal starts when the next queued message is sent.
    pub arm_with_next_message: bool,
    /// Scheduled task that armed this goal, when any.
    pub source_task: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    /// Incremented whenever a pending evaluation must be discarded.
    pub epoch: u64,
}

impl Default for Goal {
    fn default() -> Self {
        Self {
            objective: String::new(),
            token_budget: DEFAULT_TOKEN_BUDGET,
            eval_model: None,
            status: GoalStatus::Armed,
            turns: 0,
            used_tokens: 0,
            reason: None,
            arm_with_next_message: false,
            source_task: None,
            created_at: 0,
            updated_at: 0,
            epoch: 0,
        }
    }
}

impl Goal {
    /// A newly armed goal for `objective`.
    pub fn armed(
        objective: impl Into<String>,
        token_budget: Option<u64>,
        eval_model: Option<ModelRef>,
        now_ms: i64,
    ) -> Self {
        Self {
            objective: objective.into().trim().to_string(),
            token_budget: token_budget
                .filter(|budget| *budget > 0)
                .unwrap_or(DEFAULT_TOKEN_BUDGET),
            eval_model,
            status: GoalStatus::Armed,
            created_at: now_ms,
            updated_at: now_ms,
            ..Self::default()
        }
    }

    pub fn budget_label(&self) -> String {
        format!("{}/{} tokens", self.used_tokens, self.token_budget)
    }

    pub fn turns_label(&self) -> String {
        if self.turns == 1 {
            "1 continuation".to_string()
        } else {
            format!("{} continuations", self.turns)
        }
    }

    /// True when an evaluation started at `epoch` is still current.
    pub fn evaluation_current(&self, epoch: u64) -> bool {
        self.status == GoalStatus::Evaluating && self.epoch == epoch
    }
}

/// User commands for an existing goal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoalCommand {
    Pause,
    Resume,
    MarkComplete,
    Remove,
}

/// Evaluator verdict for one finished turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EvalVerdict {
    Done { summary: String },
    Continue { prompt: String },
    NeedsUser { reason: String },
    Error(String),
}

/// Inputs to the reducer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GoalEvent {
    /// A prompt was sent to the session. `continuation` is true only for a
    /// message generated by the goal loop itself.
    PromptSent {
        continuation: bool,
    },
    /// The session finished a turn successfully.
    TurnSucceeded,
    /// The session turn failed or was interrupted.
    TurnFailed(String),
    /// The agent asked for a permission decision.
    PermissionAsked(String),
    /// Evaluator result for the pending evaluation.
    Evaluation {
        verdict: EvalVerdict,
        used_tokens: u64,
    },
    Pause,
    Resume,
    MarkComplete,
}

/// What the runtime should do after a reducer step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GoalEffect {
    None,
    /// Start an evaluator request tagged with this epoch.
    Evaluate {
        epoch: u64,
    },
    /// Send a visible continuation prompt tagged with this epoch.
    SendContinuation {
        prompt: String,
        epoch: u64,
    },
}

fn set_status(goal: &mut Goal, status: GoalStatus, reason: Option<String>, now_ms: i64) {
    goal.status = status;
    goal.reason = reason;
    goal.updated_at = now_ms;
}

/// Pure goal state reducer.
pub fn reduce(goal: &mut Goal, event: GoalEvent, now_ms: i64) -> GoalEffect {
    match event {
        GoalEvent::PromptSent { continuation } => {
            if continuation {
                if goal.status == GoalStatus::Active {
                    goal.turns = goal.turns.saturating_add(1);
                    goal.updated_at = now_ms;
                }
                GoalEffect::None
            } else {
                match goal.status {
                    GoalStatus::Armed => {
                        goal.arm_with_next_message = false;
                        set_status(goal, GoalStatus::Active, None, now_ms);
                    }
                    GoalStatus::Active | GoalStatus::Evaluating => {
                        goal.epoch = goal.epoch.wrapping_add(1);
                        set_status(
                            goal,
                            GoalStatus::Paused,
                            Some("You sent a message while the goal was running.".into()),
                            now_ms,
                        );
                    }
                    GoalStatus::Blocked => {
                        goal.epoch = goal.epoch.wrapping_add(1);
                        set_status(
                            goal,
                            GoalStatus::Paused,
                            Some(
                                "You replied. Resume the goal when you want it to continue.".into(),
                            ),
                            now_ms,
                        );
                    }
                    GoalStatus::Paused | GoalStatus::BudgetReached | GoalStatus::Complete => {}
                }
                GoalEffect::None
            }
        }
        GoalEvent::TurnSucceeded => {
            if goal.status != GoalStatus::Active {
                return GoalEffect::None;
            }
            if goal.used_tokens >= goal.token_budget {
                set_status(
                    goal,
                    GoalStatus::BudgetReached,
                    Some(format!(
                        "Token budget reached ({} / {}).",
                        goal.used_tokens, goal.token_budget
                    )),
                    now_ms,
                );
                return GoalEffect::None;
            }
            if goal.turns >= MAX_CONTINUATION_TURNS {
                set_status(
                    goal,
                    GoalStatus::Paused,
                    Some(format!(
                        "Stopped after the maximum of {MAX_CONTINUATION_TURNS} continuations."
                    )),
                    now_ms,
                );
                return GoalEffect::None;
            }
            set_status(goal, GoalStatus::Evaluating, None, now_ms);
            GoalEffect::Evaluate { epoch: goal.epoch }
        }
        GoalEvent::TurnFailed(reason) => {
            if goal.status.is_running() {
                goal.epoch = goal.epoch.wrapping_add(1);
                set_status(goal, GoalStatus::Paused, Some(reason), now_ms);
            }
            GoalEffect::None
        }
        GoalEvent::PermissionAsked(action) => {
            if goal.status.is_running() {
                goal.epoch = goal.epoch.wrapping_add(1);
                set_status(
                    goal,
                    GoalStatus::Paused,
                    Some(format!(
                        "Waiting on a permission decision: {action}. Answer it and resume the goal."
                    )),
                    now_ms,
                );
            }
            GoalEffect::None
        }
        GoalEvent::Evaluation {
            verdict,
            used_tokens,
        } => {
            if goal.status != GoalStatus::Evaluating {
                // Stale result (goal was paused, removed, completed or resumed).
                return GoalEffect::None;
            }
            goal.used_tokens = used_tokens;
            match verdict {
                EvalVerdict::Done { summary } => {
                    let summary = summary.trim();
                    set_status(
                        goal,
                        GoalStatus::Complete,
                        Some(if summary.is_empty() {
                            "The evaluator marked the goal done.".into()
                        } else {
                            summary.to_string()
                        }),
                        now_ms,
                    );
                    GoalEffect::None
                }
                EvalVerdict::NeedsUser { reason } => {
                    let reason = reason.trim();
                    set_status(
                        goal,
                        GoalStatus::Blocked,
                        Some(if reason.is_empty() {
                            "The evaluator needs your input before continuing.".into()
                        } else {
                            reason.to_string()
                        }),
                        now_ms,
                    );
                    GoalEffect::None
                }
                EvalVerdict::Error(message) => {
                    goal.epoch = goal.epoch.wrapping_add(1);
                    set_status(
                        goal,
                        GoalStatus::Paused,
                        Some(format!("Evaluator failed: {message}")),
                        now_ms,
                    );
                    GoalEffect::None
                }
                EvalVerdict::Continue { prompt } => {
                    if used_tokens >= goal.token_budget {
                        set_status(
                            goal,
                            GoalStatus::BudgetReached,
                            Some(format!(
                                "Token budget reached ({used_tokens} / {}).",
                                goal.token_budget
                            )),
                            now_ms,
                        );
                        return GoalEffect::None;
                    }
                    if goal.turns >= MAX_CONTINUATION_TURNS {
                        set_status(
                            goal,
                            GoalStatus::Paused,
                            Some(format!(
                                "Stopped after the maximum of {MAX_CONTINUATION_TURNS} continuations."
                            )),
                            now_ms,
                        );
                        return GoalEffect::None;
                    }
                    let prompt = continuation_prompt(&goal.objective, &prompt);
                    set_status(goal, GoalStatus::Active, None, now_ms);
                    GoalEffect::SendContinuation {
                        prompt,
                        epoch: goal.epoch,
                    }
                }
            }
        }
        GoalEvent::Pause => {
            if goal.status.is_live() {
                goal.epoch = goal.epoch.wrapping_add(1);
                set_status(
                    goal,
                    GoalStatus::Paused,
                    Some("Paused by you.".into()),
                    now_ms,
                );
            }
            GoalEffect::None
        }
        GoalEvent::Resume => {
            if matches!(goal.status, GoalStatus::Paused | GoalStatus::Blocked) {
                goal.epoch = goal.epoch.wrapping_add(1);
                set_status(goal, GoalStatus::Active, None, now_ms);
            }
            GoalEffect::None
        }
        GoalEvent::MarkComplete => {
            if goal.status != GoalStatus::Complete {
                goal.epoch = goal.epoch.wrapping_add(1);
                set_status(
                    goal,
                    GoalStatus::Complete,
                    Some("Marked complete by you.".into()),
                    now_ms,
                );
            }
            GoalEffect::None
        }
    }
}

// ---------------------------------------------------------------------------
// Evaluator prompt and reply parsing
// ---------------------------------------------------------------------------

/// Caps text at `max_chars` on a char boundary, keeping the newest part.
fn tail_chars(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let skip = count - max_chars;
    let start = text
        .char_indices()
        .nth(skip)
        .map(|(index, _)| index)
        .unwrap_or(0);
    format!("…{}", &text[start..])
}

/// Builds the three-way evaluator rubric prompt.
pub fn evaluation_prompt(
    objective: &str,
    transcript: &str,
    turns: u32,
    used_tokens: u64,
    token_budget: u64,
) -> String {
    let objective = objective.trim();
    let objective = if objective.chars().count() > MAX_OBJECTIVE_CHARS {
        objective
            .chars()
            .take(MAX_OBJECTIVE_CHARS)
            .collect::<String>()
    } else {
        objective.to_string()
    };
    let transcript = tail_chars(transcript.trim(), MAX_EVAL_TRANSCRIPT_CHARS);
    format!(
        "You are evaluating whether an agent session has finished its goal.\n\
         Answer with one JSON object only, no prose:\n\
         {{\"verdict\":\"done\"|\"continue\"|\"needs_user\",\"reason\":\"short explanation\",\"prompt\":\"next instruction when continuing\"}}\n\n\
         Rules:\n\
         - \"done\": the objective is fully achieved and verified in the transcript.\n\
         - \"continue\": the objective is not finished but the agent can keep working without the user. Put one concrete next step in \"prompt\".\n\
         - \"needs_user\": progress is blocked on a decision, secret, permission or missing information only the user can provide. Explain it in \"reason\".\n\
         - Base the verdict only on the transcript. Never invent completed work.\n\
         - Do not use \"done\" just because the agent claims success; check the objective.\n\n\
         Objective:\n{objective}\n\n\
         Progress: {turns} continuations sent, {used_tokens} of {token_budget} tokens used.\n\n\
         Transcript (most recent turns):\n{transcript}\n"
    )
}

/// Parses the evaluator reply into a verdict. Invalid replies become
/// [`EvalVerdict::Error`] so the goal pauses instead of looping blindly.
pub fn parse_evaluation(reply: &str) -> EvalVerdict {
    let trimmed = reply.trim();
    if let Some(value) = crate::oneshot::json_from_reply(trimmed) {
        let verdict = value
            .get("verdict")
            .or_else(|| value.get("status"))
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let reason = value
            .get("reason")
            .or_else(|| value.get("summary"))
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        let prompt = value
            .get("prompt")
            .or_else(|| value.get("next"))
            .or_else(|| value.get("instructions"))
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        return match verdict.as_str() {
            "done" | "complete" | "completed" => EvalVerdict::Done { summary: reason },
            "continue" | "keep_going" | "in_progress" => EvalVerdict::Continue { prompt },
            "needs_user" | "needs user" | "blocked" | "blocked_on_user" => {
                EvalVerdict::NeedsUser { reason }
            }
            _ => EvalVerdict::Error("The evaluator returned an unknown verdict.".into()),
        };
    }
    let lower = trimmed.to_ascii_lowercase();
    let first = lower
        .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        .find(|word| !word.is_empty())
        .unwrap_or("");
    match first {
        "done" | "complete" => EvalVerdict::Done {
            summary: trimmed.to_string(),
        },
        "continue" => EvalVerdict::Continue {
            prompt: trimmed.to_string(),
        },
        "needs_user" | "blocked" => EvalVerdict::NeedsUser {
            reason: trimmed.to_string(),
        },
        _ => EvalVerdict::Error("The evaluator reply was not valid JSON.".into()),
    }
}

/// Builds the goal a "Run as goal" task arms after its prompt was sent.
///
/// * `Queued` runs arm the goal for the queued message (starts on delivery).
/// * `Success` runs start it immediately because the prompt was just sent.
/// * Any other status (skipped, error, cancelled) or a task without
///   "Run as goal" arms nothing.
pub fn goal_from_task(
    task: &crate::scheduled::ScheduledTask,
    status: crate::scheduled::TaskRunStatus,
    now_ms: i64,
) -> Option<Goal> {
    if !task.run_as_goal {
        return None;
    }
    if !matches!(
        status,
        crate::scheduled::TaskRunStatus::Success | crate::scheduled::TaskRunStatus::Queued
    ) {
        return None;
    }
    let queued = status == crate::scheduled::TaskRunStatus::Queued;
    let mut goal = Goal::armed(task.prompt.clone(), task.token_budget, None, now_ms);
    goal.source_task = Some(task.id.clone());
    goal.arm_with_next_message = queued;
    // Armed until the run's turn starts (or its queued message is delivered);
    // the backend activates it from execution events.
    goal.status = GoalStatus::Armed;
    // Epoch 1 so it never collides with a replaced goal's results.
    goal.epoch = 1;
    Some(goal)
}

/// Wraps the evaluator's next step into a visible user message.
pub fn continuation_prompt(objective: &str, instructions: &str) -> String {
    let objective = objective.trim();
    let instructions = instructions.trim();
    let step = if instructions.is_empty() {
        "Review the goal, find what is still missing, and continue working on the next concrete step."
    } else {
        instructions
    };
    format!(
        "Continue toward the session goal.\n\nGoal: {objective}\n\nNext step: {step}\n\nIf the goal is already complete, say so and stop."
    )
}

/// Billing note shown when a goal is armed.
pub fn cost_note(model_label: &str) -> String {
    format!(
        "While this goal is active, {model_label} is called once after each turn to check progress (done / continue / needs user). Normal provider rates apply to each evaluation call."
    )
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn write_atomic(path: &Path, body: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent).map_err(|error| format!("could not create folder: {error}"))?;
    }
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, body).map_err(|error| format!("could not write goals: {error}"))?;
    if std::fs::rename(&temp, path).is_err() {
        let _ = std::fs::remove_file(path);
        std::fs::rename(&temp, path).map_err(|error| {
            let _ = std::fs::remove_file(&temp);
            format!("could not store goals: {error}")
        })?;
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct GoalsStore {
    #[serde(default = "default_version")]
    pub version: u32,
    pub goals: BTreeMap<String, Goal>,
}

impl Default for GoalsStore {
    fn default() -> Self {
        Self {
            version: GOALS_VERSION,
            goals: BTreeMap::new(),
        }
    }
}

impl GoalsStore {
    pub fn dir() -> Option<PathBuf> {
        crate::connections::config_dir()
    }

    pub fn path_in(dir: &Path) -> PathBuf {
        dir.join("goals.json")
    }

    pub fn load() -> Self {
        Self::dir()
            .map(|dir| Self::load_from(&dir))
            .unwrap_or_default()
    }

    pub fn load_from(dir: &Path) -> Self {
        let path = Self::path_in(dir);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(_) => return Self::default(),
        };
        match serde_json::from_str::<GoalsStore>(&text) {
            Ok(mut store) => {
                store.version = GOALS_VERSION;
                store
            }
            Err(error) => {
                tracing::warn!(%error, "goals file was unreadable; starting empty");
                Self::default()
            }
        }
    }

    pub fn save(&self) -> bool {
        match Self::dir() {
            Some(dir) => self.save_to(&dir),
            None => false,
        }
    }

    pub fn save_to(&self, dir: &Path) -> bool {
        match serde_json::to_vec_pretty(self) {
            Ok(body) => write_atomic(&Self::path_in(dir), &body).is_ok(),
            Err(error) => {
                tracing::warn!(%error, "could not encode goals");
                false
            }
        }
    }

    pub fn get(&self, session_id: &str) -> Option<&Goal> {
        self.goals.get(session_id)
    }

    pub fn get_mut(&mut self, session_id: &str) -> Option<&mut Goal> {
        self.goals.get_mut(session_id)
    }

    /// Stores a goal for `session_id`, preserving existing runtime counters
    /// when re-arming the same objective? A fresh goal always replaces it.
    pub fn set(&mut self, session_id: &str, goal: Goal) {
        self.goals.insert(session_id.to_string(), goal);
    }

    /// Removes a goal. Returns true when one existed.
    pub fn remove(&mut self, session_id: &str) -> bool {
        self.goals.remove(session_id).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    fn goal() -> Goal {
        Goal::armed("Ship the feature", Some(1_000), None, 10)
    }

    #[test]
    fn reducer_covers_every_state() {
        let mut g = goal();
        assert_eq!(g.status, GoalStatus::Armed);
        // A user prompt arms and starts the goal.
        assert_eq!(
            reduce(
                &mut g,
                GoalEvent::PromptSent {
                    continuation: false
                },
                20
            ),
            GoalEffect::None
        );
        assert_eq!(g.status, GoalStatus::Active);

        // Finishing a turn starts an evaluation.
        assert_eq!(
            reduce(&mut g, GoalEvent::TurnSucceeded, 30),
            GoalEffect::Evaluate { epoch: 0 }
        );
        assert_eq!(g.status, GoalStatus::Evaluating);

        // Continue sends a continuation and returns to Active.
        let effect = reduce(
            &mut g,
            GoalEvent::Evaluation {
                verdict: EvalVerdict::Continue {
                    prompt: "Add tests".into(),
                },
                used_tokens: 100,
            },
            40,
        );
        assert_eq!(g.status, GoalStatus::Active);
        assert_eq!(g.used_tokens, 100);
        match effect {
            GoalEffect::SendContinuation { prompt, epoch } => {
                assert!(prompt.contains("Ship the feature"));
                assert!(prompt.contains("Add tests"));
                assert_eq!(epoch, 0);
            }
            other => panic!("expected continuation, got {other:?}"),
        }
        // Sending the continuation counts a turn.
        reduce(&mut g, GoalEvent::PromptSent { continuation: true }, 41);
        assert_eq!(g.turns, 1);
        assert_eq!(g.status, GoalStatus::Active);

        // Done completes.
        reduce(&mut g, GoalEvent::TurnSucceeded, 50);
        reduce(
            &mut g,
            GoalEvent::Evaluation {
                verdict: EvalVerdict::Done {
                    summary: "All tests pass".into(),
                },
                used_tokens: 200,
            },
            51,
        );
        assert_eq!(g.status, GoalStatus::Complete);
        assert_eq!(g.reason.as_deref(), Some("All tests pass"));
        // Terminal states ignore further turns and prompts.
        let epoch = g.epoch;
        reduce(&mut g, GoalEvent::TurnSucceeded, 60);
        reduce(
            &mut g,
            GoalEvent::PromptSent {
                continuation: false,
            },
            61,
        );
        assert_eq!(g.status, GoalStatus::Complete);
        assert_eq!(g.epoch, epoch);

        // Pause / resume / mark complete / remove semantics.
        let mut g = goal();
        reduce(
            &mut g,
            GoalEvent::PromptSent {
                continuation: false,
            },
            20,
        );
        reduce(&mut g, GoalEvent::Pause, 21);
        assert_eq!(g.status, GoalStatus::Paused);
        let paused_epoch = g.epoch;
        // Evaluation results from before the pause are stale.
        assert_eq!(
            reduce(
                &mut g,
                GoalEvent::Evaluation {
                    verdict: EvalVerdict::Continue {
                        prompt: String::new()
                    },
                    used_tokens: 1,
                },
                22
            ),
            GoalEffect::None
        );
        assert_eq!(g.status, GoalStatus::Paused);
        reduce(&mut g, GoalEvent::Resume, 23);
        assert_eq!(g.status, GoalStatus::Active);
        assert!(g.epoch > paused_epoch);
        reduce(&mut g, GoalEvent::MarkComplete, 24);
        assert_eq!(g.status, GoalStatus::Complete);
        assert!(!g.status.is_live());

        // Blocked carries a visible reason and can be resumed.
        let mut g = goal();
        reduce(
            &mut g,
            GoalEvent::PromptSent {
                continuation: false,
            },
            20,
        );
        reduce(&mut g, GoalEvent::TurnSucceeded, 21);
        reduce(
            &mut g,
            GoalEvent::Evaluation {
                verdict: EvalVerdict::NeedsUser {
                    reason: "Which database should I use?".into(),
                },
                used_tokens: 50,
            },
            22,
        );
        assert_eq!(g.status, GoalStatus::Blocked);
        assert_eq!(g.reason.as_deref(), Some("Which database should I use?"));
        // Evaluation results while blocked are ignored.
        reduce(
            &mut g,
            GoalEvent::Evaluation {
                verdict: EvalVerdict::Done {
                    summary: String::new(),
                },
                used_tokens: 60,
            },
            23,
        );
        assert_eq!(g.status, GoalStatus::Blocked);
        reduce(&mut g, GoalEvent::Resume, 24);
        assert_eq!(g.status, GoalStatus::Active);
        assert_eq!(g.reason, None);

        // Armed ignores turn completion until a prompt starts it.
        let mut g = goal();
        assert_eq!(
            reduce(&mut g, GoalEvent::TurnSucceeded, 20),
            GoalEffect::None
        );
        assert_eq!(g.status, GoalStatus::Armed);
        reduce(
            &mut g,
            GoalEvent::PromptSent {
                continuation: false,
            },
            21,
        );
        assert_eq!(g.status, GoalStatus::Active);
    }

    #[test]
    fn queued_message_arming_starts_on_next_prompt() {
        let mut g = goal();
        g.arm_with_next_message = true;
        assert_eq!(g.status, GoalStatus::Armed);
        // Turn endings of the current busy work do not start it.
        reduce(&mut g, GoalEvent::TurnSucceeded, 20);
        assert_eq!(g.status, GoalStatus::Armed);
        // The queued message is sent: the goal starts.
        reduce(
            &mut g,
            GoalEvent::PromptSent {
                continuation: false,
            },
            30,
        );
        assert_eq!(g.status, GoalStatus::Active);
        assert!(!g.arm_with_next_message);
    }

    #[test]
    fn scripted_evaluator_budget_stops_loop() {
        let mut g = Goal::armed("Finish everything", Some(500), None, 0);
        reduce(
            &mut g,
            GoalEvent::PromptSent {
                continuation: false,
            },
            1,
        );
        let mut evaluator = VecDeque::from(vec![
            (
                EvalVerdict::Continue {
                    prompt: "Step 1".into(),
                },
                100,
            ),
            (
                EvalVerdict::Continue {
                    prompt: "Step 2".into(),
                },
                250,
            ),
            (
                EvalVerdict::Continue {
                    prompt: "Step 3".into(),
                },
                500,
            ),
            (
                EvalVerdict::Continue {
                    prompt: "Step 4".into(),
                },
                900,
            ),
        ]);
        let mut sent = 0;
        for _ in 0..10 {
            let GoalEffect::Evaluate { epoch } = reduce(&mut g, GoalEvent::TurnSucceeded, 2) else {
                break;
            };
            assert_eq!(epoch, g.epoch);
            let (verdict, tokens) = evaluator.pop_front().expect("evaluator called too often");
            let effect = reduce(
                &mut g,
                GoalEvent::Evaluation {
                    verdict,
                    used_tokens: tokens,
                },
                3,
            );
            match effect {
                GoalEffect::SendContinuation { .. } => {
                    sent += 1;
                    reduce(&mut g, GoalEvent::PromptSent { continuation: true }, 4);
                }
                GoalEffect::None => break,
                GoalEffect::Evaluate { .. } => unreachable!(),
            }
        }
        assert_eq!(g.status, GoalStatus::BudgetReached);
        assert_eq!(g.used_tokens, 500);
        assert!(g.reason.as_deref().unwrap_or("").contains("budget"));
        // 250 -> sends step 3; at 500 the budget stops before step 4? Step 3 is
        // sent after the 250 evaluation, then its turn reports 500 -> stop.
        assert_eq!(sent, 2);
        // Further turn endings do nothing.
        assert_eq!(
            reduce(&mut g, GoalEvent::TurnSucceeded, 5),
            GoalEffect::None
        );
    }

    #[test]
    fn scripted_evaluator_permission_ask_pauses_and_preempts() {
        let mut g = goal();
        reduce(
            &mut g,
            GoalEvent::PromptSent {
                continuation: false,
            },
            1,
        );
        let GoalEffect::Evaluate { epoch } = reduce(&mut g, GoalEvent::TurnSucceeded, 2) else {
            panic!("expected evaluation");
        };
        assert!(g.evaluation_current(epoch));
        // A permission request pauses the goal and invalidates the evaluation.
        reduce(&mut g, GoalEvent::PermissionAsked("bash rm -rf".into()), 3);
        assert_eq!(g.status, GoalStatus::Paused);
        assert!(g.reason.as_deref().unwrap_or("").contains("permission"));
        assert!(!g.evaluation_current(epoch));
        // The late evaluator result is ignored and never sends a continuation.
        let effect = reduce(
            &mut g,
            GoalEvent::Evaluation {
                verdict: EvalVerdict::Continue {
                    prompt: "keep going".into(),
                },
                used_tokens: 10,
            },
            4,
        );
        assert_eq!(effect, GoalEffect::None);
        assert_eq!(g.status, GoalStatus::Paused);
        assert_eq!(g.turns, 0);
    }

    #[test]
    fn scripted_evaluator_user_message_preempts() {
        let mut g = goal();
        reduce(
            &mut g,
            GoalEvent::PromptSent {
                continuation: false,
            },
            1,
        );
        reduce(&mut g, GoalEvent::TurnSucceeded, 2);
        assert_eq!(g.status, GoalStatus::Evaluating);
        // User types while evaluating: paused, pending evaluation discarded.
        reduce(
            &mut g,
            GoalEvent::PromptSent {
                continuation: false,
            },
            3,
        );
        assert_eq!(g.status, GoalStatus::Paused);
        assert!(
            g.reason
                .as_deref()
                .unwrap_or("")
                .contains("You sent a message")
        );
        assert_eq!(
            reduce(
                &mut g,
                GoalEvent::Evaluation {
                    verdict: EvalVerdict::Continue {
                        prompt: "auto".into()
                    },
                    used_tokens: 5,
                },
                4
            ),
            GoalEffect::None
        );
        // While simply Active, a user message also pauses.
        reduce(&mut g, GoalEvent::Resume, 5);
        assert_eq!(g.status, GoalStatus::Active);
        reduce(
            &mut g,
            GoalEvent::PromptSent {
                continuation: false,
            },
            6,
        );
        assert_eq!(g.status, GoalStatus::Paused);
        assert_eq!(g.turns, 0);
    }

    #[test]
    fn scripted_evaluator_needs_user_blocks_with_visible_reason() {
        let mut g = goal();
        reduce(
            &mut g,
            GoalEvent::PromptSent {
                continuation: false,
            },
            1,
        );
        reduce(&mut g, GoalEvent::TurnSucceeded, 2);
        reduce(
            &mut g,
            GoalEvent::Evaluation {
                verdict: EvalVerdict::NeedsUser {
                    reason: "Please provide the API key".into(),
                },
                used_tokens: 12,
            },
            3,
        );
        assert_eq!(g.status, GoalStatus::Blocked);
        assert_eq!(g.reason.as_deref(), Some("Please provide the API key"));
        assert_eq!(
            reduce(&mut g, GoalEvent::TurnSucceeded, 4),
            GoalEffect::None
        );
        // A user reply moves it to Paused, then Resume continues.
        reduce(
            &mut g,
            GoalEvent::PromptSent {
                continuation: false,
            },
            5,
        );
        assert_eq!(g.status, GoalStatus::Paused);
        reduce(&mut g, GoalEvent::Resume, 6);
        assert_eq!(g.status, GoalStatus::Active);
        assert_eq!(g.reason, None);
    }

    #[test]
    fn scripted_evaluator_error_pauses_and_turn_failure_pauses() {
        let mut g = goal();
        reduce(
            &mut g,
            GoalEvent::PromptSent {
                continuation: false,
            },
            1,
        );
        reduce(&mut g, GoalEvent::TurnSucceeded, 2);
        reduce(
            &mut g,
            GoalEvent::Evaluation {
                verdict: EvalVerdict::Error("timed out".into()),
                used_tokens: 5,
            },
            3,
        );
        assert_eq!(g.status, GoalStatus::Paused);
        assert!(g.reason.as_deref().unwrap_or("").contains("timed out"));

        let mut g = goal();
        reduce(
            &mut g,
            GoalEvent::PromptSent {
                continuation: false,
            },
            1,
        );
        reduce(
            &mut g,
            GoalEvent::TurnFailed("The model request failed".into()),
            2,
        );
        assert_eq!(g.status, GoalStatus::Paused);
        assert!(
            g.reason
                .as_deref()
                .unwrap_or("")
                .contains("model request failed")
        );
    }

    #[test]
    fn turn_limit_stops_continuations() {
        let mut g = Goal::armed("Loop", Some(1_000_000), None, 0);
        reduce(
            &mut g,
            GoalEvent::PromptSent {
                continuation: false,
            },
            1,
        );
        for _ in 0..MAX_CONTINUATION_TURNS {
            let GoalEffect::Evaluate { .. } = reduce(&mut g, GoalEvent::TurnSucceeded, 2) else {
                panic!("expected evaluation under limit");
            };
            let effect = reduce(
                &mut g,
                GoalEvent::Evaluation {
                    verdict: EvalVerdict::Continue {
                        prompt: "again".into(),
                    },
                    used_tokens: 10,
                },
                3,
            );
            assert!(matches!(effect, GoalEffect::SendContinuation { .. }));
            reduce(&mut g, GoalEvent::PromptSent { continuation: true }, 4);
        }
        assert_eq!(g.turns, MAX_CONTINUATION_TURNS);
        assert_eq!(
            reduce(&mut g, GoalEvent::TurnSucceeded, 5),
            GoalEffect::None
        );
        assert_eq!(g.status, GoalStatus::Paused);
        assert!(g.reason.as_deref().unwrap_or("").contains("maximum"));
    }

    #[test]
    fn parse_evaluation_handles_json_fences_and_plain_words() {
        assert_eq!(
            parse_evaluation("```json\n{\"verdict\":\"done\",\"reason\":\"All green\"}\n```"),
            EvalVerdict::Done {
                summary: "All green".into()
            }
        );
        assert_eq!(
            parse_evaluation("{\"verdict\":\"continue\",\"prompt\":\"Fix the build\"}"),
            EvalVerdict::Continue {
                prompt: "Fix the build".into()
            }
        );
        assert_eq!(
            parse_evaluation("{\"verdict\":\"needs_user\",\"reason\":\"Need credentials\"}"),
            EvalVerdict::NeedsUser {
                reason: "Need credentials".into()
            }
        );
        assert_eq!(
            parse_evaluation("needs_user: which branch?"),
            EvalVerdict::NeedsUser {
                reason: "needs_user: which branch?".into()
            }
        );
        assert!(matches!(
            parse_evaluation("{\"verdict\":\"maybe\"}"),
            EvalVerdict::Error(_)
        ));
        assert!(matches!(parse_evaluation(""), EvalVerdict::Error(_)));
        assert!(matches!(
            parse_evaluation("I think we are done"),
            EvalVerdict::Error(_)
        ));
    }

    #[test]
    fn prompt_is_three_way_rubric_and_bounded() {
        let huge = "x".repeat(MAX_EVAL_TRANSCRIPT_CHARS * 2);
        let prompt = evaluation_prompt("Ship it", &huge, 2, 50, 1000);
        assert!(prompt.contains("done"));
        assert!(prompt.contains("continue"));
        assert!(prompt.contains("needs_user"));
        assert!(prompt.contains("Ship it"));
        assert!(prompt.contains("2 continuations"));
        assert!(prompt.len() < MAX_EVAL_TRANSCRIPT_CHARS + 4000);
        assert!(prompt.contains("most recent turns"));
    }

    #[test]
    fn store_persists_across_restart_and_tolerates_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = GoalsStore::default();
        let mut g = goal();
        reduce(
            &mut g,
            GoalEvent::PromptSent {
                continuation: false,
            },
            20,
        );
        store.set("ses_1", g);
        assert!(store.save_to(dir.path()));
        let loaded = GoalsStore::load_from(dir.path());
        let restored = loaded.get("ses_1").expect("goal restored");
        assert_eq!(restored.status, GoalStatus::Active);
        assert_eq!(restored.objective, "Ship the feature");
        assert_eq!(restored.token_budget, 1_000);
        assert_eq!(loaded.version, GOALS_VERSION);

        let mut loaded = loaded;
        assert!(loaded.remove("ses_1"));
        assert!(!loaded.remove("ses_1"));
        assert!(loaded.get("ses_1").is_none());
        assert!(loaded.save_to(dir.path()));
        assert!(GoalsStore::load_from(dir.path()).goals.is_empty());

        std::fs::write(GoalsStore::path_in(dir.path()), b"{oops").unwrap();
        assert!(GoalsStore::load_from(dir.path()).goals.is_empty());
    }

    #[test]
    fn removing_goal_cancels_pending_evaluation() {
        let mut g = goal();
        reduce(
            &mut g,
            GoalEvent::PromptSent {
                continuation: false,
            },
            1,
        );
        let GoalEffect::Evaluate { epoch } = reduce(&mut g, GoalEvent::TurnSucceeded, 2) else {
            panic!("expected evaluation");
        };
        assert!(g.evaluation_current(epoch));
        // Removal drops the goal entirely; a late result has nowhere to land.
        let mut store = GoalsStore::default();
        store.set("ses_1", g.clone());
        assert!(store.remove("ses_1"));
        assert!(store.get("ses_1").is_none());
        // Even if the goal object were kept, bumping its epoch invalidates it.
        g.epoch += 1;
        assert!(!g.evaluation_current(epoch));
        // Pausing also invalidates a pending evaluation.
        let mut g = goal();
        reduce(
            &mut g,
            GoalEvent::PromptSent {
                continuation: false,
            },
            1,
        );
        let GoalEffect::Evaluate { epoch } = reduce(&mut g, GoalEvent::TurnSucceeded, 2) else {
            panic!("expected evaluation");
        };
        reduce(&mut g, GoalEvent::Pause, 3);
        assert!(!g.evaluation_current(epoch));
    }

    #[test]
    fn scheduled_task_arms_goal_only_when_run_as_goal_and_delivered() {
        use crate::scheduled::{Schedule, ScheduledTask, TaskRunStatus};
        let mut task = ScheduledTask {
            id: "task-goal".into(),
            name: "Nightly".into(),
            prompt: "Make all tests pass".into(),
            schedule: Schedule::Daily {
                times: vec!["09:00".into()],
            },
            run_as_goal: true,
            token_budget: Some(42_000),
            ..ScheduledTask::default()
        };
        // New-session success: goal is armed and starts when the sent prompt's
        // turn begins (or immediately if that turn already ended).
        let goal = goal_from_task(&task, TaskRunStatus::Success, 100).expect("armed");
        assert_eq!(goal.status, GoalStatus::Armed);
        assert_eq!(goal.objective, "Make all tests pass");
        assert_eq!(goal.token_budget, 42_000);
        assert_eq!(goal.source_task.as_deref(), Some("task-goal"));
        assert!(!goal.arm_with_next_message);
        // Busy existing session: queued run arms the goal for that message.
        let goal = goal_from_task(&task, TaskRunStatus::Queued, 100).expect("armed queued");
        assert_eq!(goal.status, GoalStatus::Armed);
        assert!(goal.arm_with_next_message);
        // Skipped / failed / cancelled runs never arm a goal.
        for status in [
            TaskRunStatus::Skipped,
            TaskRunStatus::Error,
            TaskRunStatus::Cancelled,
            TaskRunStatus::Running,
        ] {
            assert!(goal_from_task(&task, status, 100).is_none());
        }
        // Clearing "Run as goal" on the task clears the arm.
        task.run_as_goal = false;
        assert!(goal_from_task(&task, TaskRunStatus::Success, 100).is_none());
        assert!(goal_from_task(&task, TaskRunStatus::Queued, 100).is_none());
    }

    #[test]
    fn cost_note_names_evaluator_and_extra_calls() {
        let note = cost_note("small-model (openai)");
        assert!(note.contains("small-model (openai)"));
        assert!(note.contains("each turn"));
        assert!(note.contains("Normal provider rates"));
    }
}
