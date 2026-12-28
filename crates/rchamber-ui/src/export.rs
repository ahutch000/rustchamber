//! Pure Markdown export for a session transcript plus the save dialog that
//! wraps it. The exporter takes a session and its messages and produces a
//! stable Markdown document with title, metadata, turns and tool summaries.

use eframe::egui::{self, Context, RichText};
use rchamber_api::models::{Message, Part, Session, ToolPart, ToolState};
use rchamber_app::ToastKind;

use crate::app::RustChamber;
use crate::theme;

/// Whether a transcript contains at least one exportable turn. Empty sessions
/// (or sessions with only idle/switch notices) disable the export action.
pub fn has_exportable_content(messages: &[Message]) -> bool {
    messages.iter().any(|message| match message {
        Message::User(user) => !user.text.trim().is_empty() || !user.files.is_empty(),
        Message::Assistant(assistant) => assistant.content.iter().any(|part| match part {
            Part::Text(text) => !text.text.trim().is_empty(),
            Part::Reasoning(reasoning) => !reasoning.text.trim().is_empty(),
            Part::Tool(_) => true,
            Part::Unknown => false,
        }),
        Message::System(system) => !system.text.trim().is_empty(),
        Message::Compaction(compaction) => compaction
            .summary
            .as_deref()
            .or(compaction.text.as_deref())
            .is_some_and(|text| !text.trim().is_empty()),
        Message::Shell(shell) => !shell.command.trim().is_empty(),
        _ => false,
    })
}

pub fn export_file_name(title: &str) -> String {
    let name: String = title
        .chars()
        .map(|character| {
            if character.is_alphanumeric() || character == '-' || character == '_' {
                character
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = name.trim_matches('-');
    if trimmed.is_empty() {
        "session".into()
    } else {
        let short: String = trimmed.chars().take(60).collect();
        short.trim_matches('-').to_string()
    }
}

fn timestamp_label(ms: f64) -> String {
    if ms <= 0.0 {
        return String::new();
    }
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms as i64)
        .map(|datetime| datetime.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_default()
}

fn model_label(session: &Session) -> String {
    match &session.model {
        Some(reference) => match reference.variant.as_deref() {
            Some(variant) if !variant.is_empty() && variant != "default" => {
                format!("{} ({variant})", reference.key())
            }
            _ => reference.key(),
        },
        None => "Default".into(),
    }
}

fn tool_status_label(state: &ToolState) -> &'static str {
    match state {
        ToolState::Streaming(_) => "streaming",
        ToolState::Running(_) => "running",
        ToolState::Completed(_) => "completed",
        ToolState::Error(_) => "failed",
        ToolState::Unknown => "unknown",
    }
}

fn tool_input_hint(tool: &ToolPart) -> String {
    let Some(input) = tool.state.input() else {
        return String::new();
    };
    let Some(object) = input.as_object() else {
        return String::new();
    };
    for key in [
        "command",
        "filePath",
        "path",
        "pattern",
        "query",
        "url",
        "description",
    ] {
        if let Some(value) = object.get(key).and_then(|value| value.as_str()) {
            let trimmed = value.trim().replace('\n', " ");
            if !trimmed.is_empty() {
                let short: String = trimmed.chars().take(100).collect();
                return short;
            }
        }
    }
    String::new()
}

/// One-line summary for a tool call: name, status and (when available) its
/// primary input such as a command or file path.
pub fn tool_summary(tool: &ToolPart) -> String {
    let name = if tool.name.trim().is_empty() {
        "tool"
    } else {
        tool.name.trim()
    };
    let status = tool_status_label(&tool.state);
    let hint = tool_input_hint(tool);
    if hint.is_empty() {
        format!("`{name}` — {status}")
    } else {
        format!("`{name}` ({hint}) — {status}")
    }
}

fn quote_block(text: &str) -> String {
    text.lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn session_markdown(
    session: &Session,
    messages: &[Message],
    include_reasoning: bool,
) -> String {
    let mut out = format!("# {}\n\n", session.title());
    out.push_str(&format!("- Session: `{}`\n", session.id));
    if let Some(directory) = session.directory() {
        out.push_str(&format!("- Directory: `{directory}`\n"));
    }
    out.push_str(&format!("- Model: {}\n", model_label(session)));
    let created = timestamp_label(session.time.created);
    if !created.is_empty() {
        out.push_str(&format!("- Created: {created}\n"));
    }
    let updated = timestamp_label(session.time.updated);
    if !updated.is_empty() && updated != created {
        out.push_str(&format!("- Updated: {updated}\n"));
    }
    out.push_str("\n---\n\n");

    for message in messages {
        match message {
            Message::User(user) if !user.text.trim().is_empty() || !user.files.is_empty() => {
                out.push_str("## User\n\n");
                if !user.text.trim().is_empty() {
                    out.push_str(user.text.trim());
                    out.push_str("\n\n");
                }
                for file in &user.files {
                    let label = file
                        .name
                        .as_deref()
                        .or(file.path.as_deref())
                        .or(file.url.as_deref())
                        .unwrap_or("attachment");
                    out.push_str(&format!("- Attachment: {label}\n"));
                }
                if !user.files.is_empty() {
                    out.push('\n');
                }
            }
            Message::Assistant(assistant) => {
                if include_reasoning {
                    for part in &assistant.content {
                        if let Part::Reasoning(reasoning) = part {
                            let text = reasoning.text.trim();
                            if !text.is_empty() {
                                out.push_str("### Reasoning\n\n");
                                out.push_str(&quote_block(text));
                                out.push_str("\n\n");
                            }
                        }
                    }
                }
                let tools: Vec<String> = assistant
                    .content
                    .iter()
                    .filter_map(|part| match part {
                        Part::Tool(tool) => Some(format!("- {}", tool_summary(tool))),
                        _ => None,
                    })
                    .collect();
                let text = assistant
                    .content
                    .iter()
                    .filter_map(|part| match part {
                        Part::Text(text) => Some(text.text.trim()),
                        _ => None,
                    })
                    .filter(|text| !text.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n\n");
                if !tools.is_empty() {
                    out.push_str("**Tools**\n\n");
                    out.push_str(&tools.join("\n"));
                    out.push_str("\n\n");
                }
                if !text.is_empty() {
                    out.push_str("## Assistant\n\n");
                    out.push_str(&text);
                    out.push_str("\n\n");
                }
            }
            Message::System(system) if !system.text.trim().is_empty() => {
                out.push_str("## System\n\n");
                out.push_str(system.text.trim());
                out.push_str("\n\n");
            }
            Message::Compaction(compaction) => {
                if let Some(text) = compaction
                    .summary
                    .as_deref()
                    .or(compaction.text.as_deref())
                    .filter(|text| !text.trim().is_empty())
                {
                    out.push_str("## Compaction\n\n");
                    out.push_str(text.trim());
                    out.push_str("\n\n");
                }
            }
            Message::Shell(shell) if !shell.command.trim().is_empty() => {
                out.push_str("## Shell\n\n");
                out.push_str(&format!("`{}`\n\n", shell.command.trim()));
                if let Some(output) = shell.output.as_ref()
                    && !output.output.trim().is_empty()
                {
                    out.push_str("```\n");
                    out.push_str(output.output.trim_end());
                    out.push_str("\n```\n\n");
                }
            }
            _ => {}
        }
    }
    out
}

/// Opens the export dialog for a session, or explains why export is disabled.
pub fn request_export(app: &mut RustChamber, session: &Session) {
    let Some(chat) = app
        .model
        .active
        .as_ref()
        .filter(|chat| chat.session.id == session.id)
    else {
        app.model
            .toast(ToastKind::Info, "Open the session to export it");
        return;
    };
    if !has_exportable_content(&chat.messages) {
        app.model.toast(
            ToastKind::Info,
            "Nothing to export yet — send a message first",
        );
        return;
    }
    app.ui.export_dialog = Some(session.id.clone());
    app.ui.export_include_reasoning = false;
}

pub fn dialog(ctx: &Context, app: &mut RustChamber) {
    let Some(session_id) = app.ui.export_dialog.clone() else {
        return;
    };
    let Some((session, messages)) = app
        .model
        .active
        .as_ref()
        .filter(|chat| chat.session.id == session_id)
        .map(|chat| (chat.session.clone(), chat.messages.clone()))
    else {
        app.ui.export_dialog = None;
        return;
    };
    if !has_exportable_content(&messages) {
        app.ui.export_dialog = None;
        return;
    }
    let p = app.palette.clone();
    let id = egui::Id::unique("export-markdown-modal");
    let mut export = false;
    let mut cancel = false;
    let outcome = crate::overlay::Modal::new(id, "Export session as Markdown")
        .width(440.0)
        .show(ctx, |ui| {
            ui.label(
                RichText::new(session.title())
                    .font(theme::font_semibold(15.0))
                    .color(p.fg),
            );
            ui.label(
                RichText::new("Writes title, model and time metadata, turns, and tool summaries.")
                    .font(theme::font(theme::TEXT_META))
                    .color(p.fg_muted),
            );
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let _ = crate::widgets::checkbox(ui, &mut app.ui.export_include_reasoning, &p);
                ui.label(
                    RichText::new("Include reasoning")
                        .font(theme::font(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                );
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if crate::widgets::primary_button(
                    ui,
                    "Export…",
                    Some(crate::icons::Icon::Download),
                    &p,
                )
                .clicked()
                {
                    export = true;
                }
                if crate::widgets::ghost_button(ui, "Cancel", None, &p).clicked() {
                    cancel = true;
                }
            });
        });
    if outcome.result.cancel_reason().is_some() || cancel {
        app.ui.export_dialog = None;
        crate::overlay::restore_focus(ctx, id);
        return;
    }
    if !export {
        return;
    }
    let markdown = session_markdown(&session, &messages, app.ui.export_include_reasoning);
    let default_name = format!("{}.md", export_file_name(session.title()));
    let Some(path) = rfd::FileDialog::new()
        .set_file_name(default_name)
        .save_file()
    else {
        app.ui.export_dialog = None;
        crate::overlay::restore_focus(ctx, id);
        return;
    };
    match std::fs::write(&path, markdown) {
        Ok(()) => {
            app.model.toast(
                ToastKind::Success,
                format!("Exported to {}", path.display()),
            );
            app.ui.export_dialog = None;
        }
        Err(error) => {
            app.model
                .toast(ToastKind::Error, format!("Could not export: {error}"));
            app.ui.export_dialog = None;
        }
    }
    crate::overlay::restore_focus(ctx, id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchamber_api::models::{
        AssistantMessage, ModelRef, Part, ReasoningPart, SessionTime, TextPart, ToolPart,
        ToolState, UserMessage,
    };

    fn session() -> Session {
        Session {
            id: "ses_1".into(),
            parent_id: None,
            project_id: "p1".into(),
            slug: None,
            agent: None,
            model: Some(ModelRef {
                id: "deepseek-v4.1-flash".into(),
                provider_id: "opencode-go".into(),
                variant: Some("high".into()),
            }),
            cost: 0.0,
            tokens: Default::default(),
            outcome: None,
            time: SessionTime {
                created: 1_700_000_000_000.0,
                updated: 1_700_000_060_000.0,
                busy: None,
                idle: None,
                viewed: None,
                archived: None,
            },
            title: Some("Fix the tests".into()),
            subpath: None,
            metadata: None,
            permissions: None,
            revert: None,
            location: None,
            fork: None,
        }
    }

    fn tool(name: &str, status: ToolState) -> Part {
        Part::Tool(Box::new(ToolPart {
            id: "tool_1".into(),
            name: name.into(),
            executed: true,
            state: status,
            time: Default::default(),
            native: None,
        }))
    }

    fn transcript() -> Vec<Message> {
        vec![
            Message::User(Box::new(UserMessage {
                id: "m1".into(),
                time: Default::default(),
                text: "Run the tests".into(),
                files: Vec::new(),
                agents: Vec::new(),
                skills: Vec::new(),
                metadata: None,
            })),
            Message::Assistant(Box::new(AssistantMessage {
                id: "m2".into(),
                time: Default::default(),
                agent: None,
                model: None,
                content: vec![
                    Part::Reasoning(ReasoningPart {
                        text: "Check the failing suite first.".into(),
                        time: None,
                        native: None,
                    }),
                    tool(
                        "bash",
                        ToolState::Completed(rchamber_api::models::CompletedTool {
                            input: serde_json::json!({"command": "cargo test"}),
                            content: Vec::new(),
                            metadata: None,
                        }),
                    ),
                    Part::Text(TextPart {
                        text: "All tests pass.".into(),
                        native: None,
                    }),
                ],
                snapshot: None,
                finish: Some("stop".into()),
                raw_finish: None,
                cost: 0.0,
                tokens: None,
                error: None,
                retry: None,
            })),
        ]
    }

    #[test]
    fn exporter_writes_title_metadata_turns_and_tool_summaries() {
        let markdown = session_markdown(&session(), &transcript(), false);
        assert!(markdown.starts_with("# Fix the tests\n"));
        assert!(markdown.contains("- Session: `ses_1`"));
        assert!(markdown.contains("- Model: opencode-go/deepseek-v4.1-flash (high)"));
        assert!(markdown.contains("- Created: 2023-11-14 22:13 UTC"));
        assert!(markdown.contains("- Updated: 2023-11-14 22:14 UTC"));
        assert!(markdown.contains("## User\n\nRun the tests"));
        assert!(markdown.contains("**Tools**"));
        assert!(markdown.contains("`bash` (cargo test) — completed"));
        assert!(markdown.contains("## Assistant\n\nAll tests pass."));
        assert!(!markdown.contains("Reasoning"));
        assert!(!markdown.contains("Check the failing suite first."));
    }

    #[test]
    fn reasoning_is_included_only_when_requested() {
        let markdown = session_markdown(&session(), &transcript(), true);
        assert!(markdown.contains("### Reasoning"));
        assert!(markdown.contains("> Check the failing suite first."));
    }

    #[test]
    fn tool_summaries_report_failures_and_names() {
        let failed = ToolPart {
            id: "t".into(),
            name: "edit".into(),
            executed: true,
            state: ToolState::Error(rchamber_api::models::ErrorTool {
                input: serde_json::json!({"filePath": "src/lib.rs"}),
                error: None,
                content: Vec::new(),
                metadata: None,
            }),
            time: Default::default(),
            native: None,
        };
        assert_eq!(tool_summary(&failed), "`edit` (src/lib.rs) — failed");
    }

    #[test]
    fn empty_transcripts_are_not_exportable() {
        assert!(!has_exportable_content(&[]));
        assert!(!has_exportable_content(&[Message::Idle(
            rchamber_api::models::IdleMessage {
                id: "m".into(),
                time: Default::default(),
                outcome: None,
                error: None,
            }
        )]));
        assert!(has_exportable_content(&transcript()));
    }

    #[test]
    fn export_file_names_are_sanitised() {
        assert_eq!(export_file_name("Fix the tests"), "Fix-the-tests");
        assert_eq!(export_file_name("  "), "session");
        assert_eq!(export_file_name("a/b:c"), "a-b-c");
    }

    #[test]
    fn model_label_falls_back_to_default() {
        let mut s = session();
        s.model = None;
        assert_eq!(model_label(&s), "Default");
    }
}
