//! Static gitmoji table, searchable popover data and cursor insertion.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gitmoji {
    pub emoji: &'static str,
    pub code: &'static str,
    pub name: &'static str,
    pub keywords: &'static [&'static str],
}

pub const GITMOJIS: &[Gitmoji] = &[
    Gitmoji {
        emoji: "✨",
        code: ":sparkles:",
        name: "Introduce new features",
        keywords: &["feature", "new", "add"],
    },
    Gitmoji {
        emoji: "🐛",
        code: ":bug:",
        name: "Fix a bug",
        keywords: &["bug", "fix"],
    },
    Gitmoji {
        emoji: "🚑️",
        code: ":ambulance:",
        name: "Critical hotfix",
        keywords: &["hotfix", "urgent", "fix"],
    },
    Gitmoji {
        emoji: "♻️",
        code: ":recycle:",
        name: "Refactor code",
        keywords: &["refactor", "cleanup", "simplify"],
    },
    Gitmoji {
        emoji: "📝",
        code: ":memo:",
        name: "Add or update documentation",
        keywords: &["docs", "documentation", "readme"],
    },
    Gitmoji {
        emoji: "✅",
        code: ":white_check_mark:",
        name: "Add or update tests",
        keywords: &["test", "tests", "coverage"],
    },
    Gitmoji {
        emoji: "🎨",
        code: ":art:",
        name: "Improve structure or format",
        keywords: &["style", "format", "formatting"],
    },
    Gitmoji {
        emoji: "⚡️",
        code: ":zap:",
        name: "Improve performance",
        keywords: &["perf", "performance", "speed"],
    },
    Gitmoji {
        emoji: "🔒️",
        code: ":lock:",
        name: "Fix security or privacy issues",
        keywords: &["security", "privacy", "auth"],
    },
    Gitmoji {
        emoji: "🔐",
        code: ":closed_lock_with_key:",
        name: "Add or update secrets",
        keywords: &["secrets", "keychain", "credentials"],
    },
    Gitmoji {
        emoji: "🔧",
        code: ":wrench:",
        name: "Add or update configuration files",
        keywords: &["config", "configuration", "settings"],
    },
    Gitmoji {
        emoji: "🔥",
        code: ":fire:",
        name: "Remove code or files",
        keywords: &["remove", "delete", "fire"],
    },
    Gitmoji {
        emoji: "🚚",
        code: ":truck:",
        name: "Move or rename resources",
        keywords: &["move", "rename", "files"],
    },
    Gitmoji {
        emoji: "✏️",
        code: ":pencil2:",
        name: "Fix typos",
        keywords: &["typo", "spelling"],
    },
    Gitmoji {
        emoji: "💚",
        code: ":green_heart:",
        name: "Fix continuous integration build",
        keywords: &["ci", "build", "pipeline"],
    },
    Gitmoji {
        emoji: "👷",
        code: ":construction_worker:",
        name: "Add or update CI build system",
        keywords: &["ci", "workflow", "build"],
    },
    Gitmoji {
        emoji: "📦️",
        code: ":package:",
        name: "Add or update compiled files or packages",
        keywords: &["build", "package", "release"],
    },
    Gitmoji {
        emoji: "➕",
        code: ":heavy_plus_sign:",
        name: "Add a dependency",
        keywords: &["dependency", "deps", "add"],
    },
    Gitmoji {
        emoji: "➖",
        code: ":heavy_minus_sign:",
        name: "Remove a dependency",
        keywords: &["dependency", "deps", "remove"],
    },
    Gitmoji {
        emoji: "🌱",
        code: ":seedling:",
        name: "Add or update seed files",
        keywords: &["seed", "fixture", "data"],
    },
    Gitmoji {
        emoji: "🚨",
        code: ":rotating_light:",
        name: "Fix compiler or linter warnings",
        keywords: &["lint", "warning", "clippy"],
    },
    Gitmoji {
        emoji: "🩹",
        code: ":adhesive_bandage:",
        name: "Simple fix for a non-critical issue",
        keywords: &["fix", "minor", "patch"],
    },
    Gitmoji {
        emoji: "🥅",
        code: ":goal_net:",
        name: "Catch errors",
        keywords: &["error", "errors", "handling"],
    },
    Gitmoji {
        emoji: "💥",
        code: ":boom:",
        name: "Introduce breaking changes",
        keywords: &["breaking", "change", "api"],
    },
    Gitmoji {
        emoji: "♿️",
        code: ":wheelchair:",
        name: "Improve accessibility",
        keywords: &["accessibility", "a11y", "screen reader"],
    },
    Gitmoji {
        emoji: "🌐",
        code: ":globe_with_meridians:",
        name: "Internationalization or localization",
        keywords: &["i18n", "locale", "translation"],
    },
    Gitmoji {
        emoji: "🔈",
        code: ":speaker:",
        name: "Add or update logging",
        keywords: &["log", "logging", "trace"],
    },
    Gitmoji {
        emoji: "🔇",
        code: ":mute:",
        name: "Remove logging",
        keywords: &["log", "remove", "quiet"],
    },
    Gitmoji {
        emoji: "🚧",
        code: ":construction:",
        name: "Work in progress",
        keywords: &["wip", "progress", "draft"],
    },
    Gitmoji {
        emoji: "⏪️",
        code: ":rewind:",
        name: "Revert changes",
        keywords: &["revert", "undo"],
    },
    Gitmoji {
        emoji: "🏗️",
        code: ":building_construction:",
        name: "Make architectural changes",
        keywords: &["architecture", "structure"],
    },
    Gitmoji {
        emoji: "💄",
        code: ":lipstick:",
        name: "Add or update the UI or style",
        keywords: &["ui", "style", "design"],
    },
    Gitmoji {
        emoji: "🎉",
        code: ":tada:",
        name: "Begin a project",
        keywords: &["init", "initial", "start"],
    },
    Gitmoji {
        emoji: "🔖",
        code: ":bookmark:",
        name: "Release or version tags",
        keywords: &["release", "version", "tag"],
    },
    Gitmoji {
        emoji: "🧪",
        code: ":test_tube:",
        name: "Add a failing test",
        keywords: &["test", "experiment", "failing"],
    },
    Gitmoji {
        emoji: "🧹",
        code: ":broom:",
        name: "Clean up code",
        keywords: &["cleanup", "chore", "tidy"],
    },
    Gitmoji {
        emoji: "🗑️",
        code: ":wastebasket:",
        name: "Deprecate code that needs cleanup",
        keywords: &["deprecate", "remove", "obsolete"],
    },
    Gitmoji {
        emoji: "🚸",
        code: ":children_crossing:",
        name: "Improve user experience",
        keywords: &["ux", "experience", "usable"],
    },
    Gitmoji {
        emoji: "🩺",
        code: ":stethoscope:",
        name: "Add or update health checks",
        keywords: &["health", "diagnostics"],
    },
    Gitmoji {
        emoji: "🧱",
        code: ":bricks:",
        name: "Infrastructure-related changes",
        keywords: &["infra", "infrastructure", "ci"],
    },
];

/// Case-insensitive search over code, name and keywords. Every whitespace
/// token must match a prefix of at least one word; an empty query returns the
/// full table in display order.
pub fn search(needle: &str) -> Vec<&'static Gitmoji> {
    let tokens: Vec<String> = needle
        .trim()
        .to_lowercase()
        .split(|character: char| !character.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .collect();
    GITMOJIS
        .iter()
        .filter(|entry| {
            if tokens.is_empty() {
                return true;
            }
            let mut haystack = String::new();
            haystack.push_str(entry.code);
            haystack.push(' ');
            haystack.push_str(entry.name);
            haystack.push(' ');
            for keyword in entry.keywords {
                haystack.push_str(keyword);
                haystack.push(' ');
            }
            let words: Vec<String> = haystack
                .to_lowercase()
                .split(|character: char| !character.is_alphanumeric())
                .filter(|word| !word.is_empty())
                .map(str::to_string)
                .collect();
            tokens
                .iter()
                .all(|token| words.iter().any(|word| word.starts_with(token.as_str())))
        })
        .collect()
}

pub fn insert_text(text: &mut String, char_index: usize, insertion: &str) -> usize {
    let char_count = text.chars().count();
    let index = char_index.min(char_count);
    let byte_index = text
        .char_indices()
        .nth(index)
        .map(|(byte, _)| byte)
        .unwrap_or(text.len());
    text.insert_str(byte_index, insertion);
    index + insertion.chars().count()
}

/// Inserts `✨ ` (or the chosen emoji plus a trailing space) at the caret.
pub fn insert_gitmoji(text: &mut String, char_index: usize, entry: &Gitmoji) -> usize {
    let insertion = format!("{} ", entry.emoji);
    insert_text(text, char_index, &insertion)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_matches_name_keywords_and_code() {
        assert_eq!(search("bug")[0].emoji, "🐛");
        assert!(
            search("accessibility")
                .iter()
                .any(|entry| entry.emoji == "♿️")
        );
        assert!(search(":lock:").iter().any(|entry| entry.emoji == "🔒️"));
        assert_eq!(search("").len(), GITMOJIS.len());
        assert!(search("zzzz-no-match").is_empty());
        assert!(search("fix bug").iter().any(|entry| entry.emoji == "🐛"));
    }

    #[test]
    fn insert_places_emoji_at_cursor_and_advances_past_it() {
        let mut text = "fix tests".to_string();
        let sparkles = &GITMOJIS[0];
        let cursor = insert_gitmoji(&mut text, 0, sparkles);
        assert_eq!(text, "✨ fix tests");
        assert_eq!(cursor, 2);
        let mut text = "update docs".to_string();
        let cursor = insert_gitmoji(&mut text, 7, &GITMOJIS[4]);
        assert_eq!(text, "update 📝 docs");
        assert_eq!(cursor, 9);
        // Out-of-range indices clamp to the end.
        let mut text = "done".to_string();
        insert_gitmoji(&mut text, 99, &GITMOJIS[0]);
        assert_eq!(text, "done✨ ");
    }
}
