//! Stash list parsing and push/apply/pop/drop helpers.

use std::path::Path;

use crate::GitError;
use crate::repo::run;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StashEntry {
    pub index: usize,
    pub selector: String,
    pub message: String,
    pub branch: String,
    pub file_count: usize,
}

/// Parses lines formatted as `%gd%x1f%gs%x1f%H` (selector, subject, sha).
pub fn parse_stash_list(text: &str) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    for line in text.lines() {
        let mut parts = line.split('\u{1f}');
        let Some(selector) = parts.next() else {
            continue;
        };
        let Some(subject) = parts.next() else {
            continue;
        };
        let selector = selector.trim();
        if selector.is_empty() {
            continue;
        }
        entries.push((selector.to_string(), subject.trim().to_string()));
    }
    entries
}

/// Parses `git stash show --numstat` output into a file count.
pub fn parse_numstat_file_count(text: &str) -> usize {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .filter(|line| line.split('\t').count() >= 3 || line.contains("=>"))
        .count()
}

fn describe_message(subject: &str) -> (String, String) {
    // `git stash list` subjects look like `WIP on main: 1a2b3c4 message` or
    // `On main: message` / `On (no branch): message`.
    let Some(rest) = subject.strip_prefix("WIP on ") else {
        if let Some(rest) = subject.strip_prefix("On ")
            && let Some((branch, message)) = rest.split_once(": ")
        {
            return (branch.trim().to_string(), message.trim().to_string());
        }
        return (String::new(), subject.to_string());
    };
    let Some((branch, after)) = rest.split_once(':') else {
        return (String::new(), subject.to_string());
    };
    let after = after.trim();
    let message = after
        .split_once(' ')
        .map(|(_, message)| message.trim().to_string())
        .unwrap_or_default();
    (branch.trim().to_string(), message)
}

pub fn list(repo: &Path) -> Result<Vec<StashEntry>, GitError> {
    let output = run(repo, &["stash", "list", "--format=%gd%x1f%gs%x1f%H"])?;
    let mut entries = Vec::new();
    for (index, (selector, subject)) in parse_stash_list(&output).into_iter().enumerate() {
        let (branch, message) = describe_message(&subject);
        let count_text = run(
            repo,
            &[
                "stash",
                "show",
                "--numstat",
                "--include-untracked",
                selector.as_str(),
            ],
        )
        .unwrap_or_default();
        let file_count = parse_numstat_file_count(&count_text);
        entries.push(StashEntry {
            index,
            selector,
            message: if message.is_empty() { subject } else { message },
            branch,
            file_count,
        });
    }
    Ok(entries)
}

/// Creates a stash. Returns `false` when there was nothing to save.
pub fn push(repo: &Path, message: &str, include_untracked: bool) -> Result<bool, GitError> {
    let message = message.trim();
    let message = if message.is_empty() {
        "RustChamber stash"
    } else {
        message
    };
    let mut args = vec!["stash", "push"];
    if include_untracked {
        args.push("--include-untracked");
    }
    args.push("-m");
    args.push(message);
    let output = run(repo, &args)?;
    let nothing = output.contains("No local changes to save");
    Ok(!nothing)
}

fn selector(index: usize) -> String {
    format!("stash@{{{index}}}")
}

pub fn apply(repo: &Path, index: usize) -> Result<(), GitError> {
    run(repo, &["stash", "apply", &selector(index)]).map(|_| ())
}

pub fn pop(repo: &Path, index: usize) -> Result<(), GitError> {
    run(repo, &["stash", "pop", &selector(index)]).map(|_| ())
}

pub fn drop(repo: &Path, index: usize) -> Result<(), GitError> {
    run(repo, &["stash", "drop", &selector(index)]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(repo: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).to_string()
    }

    #[test]
    fn parses_porcelain_fixture_list() {
        let fixture = "stash@{0}\u{1f}WIP on main: 1a2b3c4 work in progress\nstash@{1}\u{1f}On feature: saved fix\nstash@{2}\u{1f}On (no branch): detached work\n";
        let entries = parse_stash_list(fixture);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].0, "stash@{0}");
        let (branch, message) = describe_message(&entries[0].1);
        assert_eq!(branch, "main");
        assert_eq!(message, "work in progress");
        let (branch, message) = describe_message(&entries[1].1);
        assert_eq!(branch, "feature");
        assert_eq!(message, "saved fix");
        let (_, message) = describe_message(&entries[2].1);
        assert_eq!(message, "detached work");
    }

    #[test]
    fn parses_numstat_counts_including_binary() {
        let fixture = "1\t0\tsrc/a.rs\n-\t-\timage.png\n3\t2\tsrc/b.rs\n";
        assert_eq!(parse_numstat_file_count(fixture), 3);
        assert_eq!(parse_numstat_file_count(""), 0);
    }

    #[test]
    fn stash_roundtrip_in_a_temp_repo() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init", "--quiet", "-b", "main"]);
        git(repo, &["config", "user.name", "Tester"]);
        git(repo, &["config", "user.email", "tester@example.com"]);
        std::fs::write(repo.join("tracked.txt"), "base\n").unwrap();
        git(repo, &["add", "tracked.txt"]);
        git(repo, &["commit", "-m", "base"]);
        assert!(
            !push(repo, "", false).unwrap(),
            "clean tree creates no stash"
        );
        std::fs::write(repo.join("tracked.txt"), "changed\n").unwrap();
        std::fs::write(repo.join("new.txt"), "untracked\n").unwrap();

        assert!(push(repo, "save both", true).unwrap());
        assert_eq!(
            std::fs::read_to_string(repo.join("tracked.txt"))
                .unwrap()
                .trim(),
            "base"
        );
        assert!(!repo.join("new.txt").exists());

        let entries = list(repo).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].message, "save both");
        assert_eq!(entries[0].file_count, 2);

        apply(repo, 0).unwrap();
        assert_eq!(list(repo).unwrap().len(), 1);
        drop(repo, 0).unwrap();
        assert!(list(repo).unwrap().is_empty());

        std::fs::write(repo.join("tracked.txt"), "changed again\n").unwrap();
        push(repo, "again", false).unwrap();
        pop(repo, 0).unwrap();
        assert!(list(repo).unwrap().is_empty());
        assert_eq!(
            std::fs::read_to_string(repo.join("tracked.txt"))
                .unwrap()
                .trim(),
            "changed again"
        );
    }
}
