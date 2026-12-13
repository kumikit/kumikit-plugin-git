//! Pure Git argument builders and porcelain output parsers, tested natively.

use serde::Serialize;

/// Parsed result of `git status --porcelain=v2 -z --branch`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitStatus {
    /// Current branch name (`"(detached)"` when detached, or `None` if unreported).
    pub branch: Option<String>,
    /// Current HEAD commit hash, or `"(initial)"`.
    pub oid: Option<String>,
    /// Upstream tracking branch, if any.
    pub upstream: Option<String>,
    /// Commits ahead of upstream.
    pub ahead: u32,
    /// Commits behind upstream.
    pub behind: u32,
    /// Changed, staged, unmerged or untracked files.
    pub files: Vec<FileChange>,
}

/// One file entry from `git status --porcelain=v2 -z`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChange {
    /// Repository-relative path.
    pub path: String,
    /// Previous path for renames/copies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orig_path: Option<String>,
    /// Index (staged) status character (`'.'`, `'M'`, `'A'`, `'D'`, `'R'`, `'C'`, `'?'`, `'U'`).
    pub index: String,
    /// Worktree (unstaged) status character.
    pub worktree: String,
    /// Short human-readable status label (`"modified"`, `"added"`, `"deleted"`, `"renamed"`,
    /// `"untracked"`, `"conflict"`, etc.).
    pub status: String,
}

/// One commit from `git log -z`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Commit {
    /// Full 40-char hash.
    pub hash: String,
    /// Abbreviated hash.
    pub short_hash: String,
    /// Author name.
    pub author: String,
    /// Author date (strict ISO 8601).
    pub date: String,
    /// First line of commit message.
    pub subject: String,
}

/// One local branch from `git branch --format=...`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Branch {
    /// Branch name.
    pub name: String,
    /// Whether this branch is currently checked out.
    pub current: bool,
    /// Abbreviated commit hash.
    pub short_hash: String,
    /// Upstream branch name, if configured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
}

/// Safe base flags prepended to every `git` invocation so repository config cannot run
/// fsmonitor or hooks (`docs/spec/11-security.md`).
pub fn base_args() -> Vec<String> {
    vec![
        "-c".into(),
        "core.fsmonitor=false".into(),
        "-c".into(),
        "core.hooksPath=".into(),
        "--no-pager".into(),
    ]
}

/// Safe environment variables for every `git` invocation.
pub fn base_env() -> Vec<(String, String)> {
    vec![
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ("GIT_OPTIONAL_LOCKS".into(), "0".into()),
    ]
}

/// Validates a user-supplied revision string, refusing leading dashes and NUL bytes.
pub fn validate_rev(rev: &str) -> Result<&str, String> {
    let trimmed = rev.trim();
    if trimmed.is_empty() {
        return Err("rev must not be empty".into());
    }
    if trimmed.starts_with('-') {
        return Err("rev must not start with `-`".into());
    }
    if trimmed.contains('\0') {
        return Err("rev must not contain NUL bytes".into());
    }
    Ok(trimmed)
}

/// Validates a user-supplied repository-relative path, refusing NUL bytes and empty strings.
pub fn validate_path(path: &str) -> Result<&str, String> {
    if path.is_empty() {
        return Err("path must not be empty".into());
    }
    if path.contains('\0') {
        return Err("path must not contain NUL bytes".into());
    }
    Ok(path)
}

/// Builds arguments for `git status --porcelain=v2 -z --branch`.
pub fn status_args() -> Vec<String> {
    let mut args = base_args();
    args.extend([
        "status".into(),
        "--porcelain=v2".into(),
        "-z".into(),
        "--branch".into(),
    ]);
    args
}

/// Builds arguments for `git diff` (with `--no-ext-diff` and `--no-textconv`).
pub fn diff_args(path: Option<&str>, staged: bool) -> Result<Vec<String>, String> {
    let mut args = base_args();
    args.extend([
        "diff".into(),
        "--no-ext-diff".into(),
        "--no-textconv".into(),
    ]);
    if staged {
        args.push("--cached".into());
    }
    if let Some(p) = path {
        let p = validate_path(p)?;
        args.push("--".into());
        args.push(p.to_owned());
    }
    Ok(args)
}

/// Builds arguments for `git log -z`.
pub fn log_args(count: u32, path: Option<&str>) -> Result<Vec<String>, String> {
    let count = count.clamp(1, 100);
    let mut args = base_args();
    args.extend([
        "log".into(),
        "--no-ext-diff".into(),
        "--no-textconv".into(),
        "-z".into(),
        "-n".into(),
        count.to_string(),
        "--format=%H%x1f%h%x1f%an%x1f%aI%x1f%s".into(),
    ]);
    if let Some(p) = path {
        let p = validate_path(p)?;
        args.push("--".into());
        args.push(p.to_owned());
    }
    Ok(args)
}

/// Builds arguments for `git show` (with `--no-ext-diff` and `--no-textconv`).
pub fn show_args(rev: &str, path: Option<&str>) -> Result<Vec<String>, String> {
    let rev = validate_rev(rev)?;
    let mut args = base_args();
    args.extend([
        "show".into(),
        "--no-ext-diff".into(),
        "--no-textconv".into(),
    ]);
    match path {
        Some(p) => {
            let p = validate_path(p)?;
            args.push(format!("{rev}:{p}"));
        }
        None => {
            args.push("--stat".into());
            args.push("--patch".into());
            args.push(rev.to_owned());
        }
    }
    Ok(args)
}

/// Builds arguments for `git branch`.
pub fn branches_args() -> Vec<String> {
    let mut args = base_args();
    args.extend([
        "branch".into(),
        "--format=%(HEAD)\t%(refname:short)\t%(objectname:short)\t%(upstream:short)".into(),
    ]);
    args
}

/// Base flags for a write. `fsmonitor` stays off; hooks stay off unless `hooks` is true
/// (only `commit` runs them, and only when the `runHooks` setting allows it). Pathspecs
/// are literal so a path like `*` or `:(top)` names one file, never a pattern.
pub fn write_base_args(hooks: bool) -> Vec<String> {
    let mut args = vec!["-c".into(), "core.fsmonitor=false".into()];
    if !hooks {
        args.extend(["-c".into(), "core.hooksPath=".into()]);
    }
    args.extend(["--no-pager".into(), "--literal-pathspecs".into()]);
    args
}

/// Validates a repository-relative path for a write: not empty, no NUL, not absolute and
/// no `..` component, so a write never reaches outside the checkout.
pub fn validate_write_path(path: &str) -> Result<&str, String> {
    let path = validate_path(path)?;
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if path.starts_with('/') || path.starts_with('\\') || drive {
        return Err(format!("path must be relative to the checkout: {path}"));
    }
    if path.split(['/', '\\']).any(|c| c == "..") {
        return Err(format!("path must not contain `..`: {path}"));
    }
    Ok(path)
}

/// Validates a non-empty list of write paths.
pub fn validate_write_paths(paths: &[String]) -> Result<Vec<String>, String> {
    if paths.is_empty() {
        return Err("paths must not be empty".into());
    }
    paths
        .iter()
        .map(|p| validate_write_path(p).map(str::to_owned))
        .collect()
}

fn with_paths(mut args: Vec<String>, paths: &[String]) -> Result<Vec<String>, String> {
    let paths = validate_write_paths(paths)?;
    args.push("--".into());
    args.extend(paths);
    Ok(args)
}

/// `git add -- <paths>` (also stages deletions of the named paths).
pub fn stage_args(paths: &[String]) -> Result<Vec<String>, String> {
    let mut args = write_base_args(false);
    args.push("add".into());
    with_paths(args, paths)
}

/// `git restore --staged -- <paths>`, or `git rm --cached` on an unborn branch (no `HEAD`
/// to restore from).
pub fn unstage_args(paths: &[String], unborn: bool) -> Result<Vec<String>, String> {
    let mut args = write_base_args(false);
    if unborn {
        args.extend(["rm".into(), "--cached".into(), "-r".into(), "-q".into()]);
    } else {
        args.extend(["restore".into(), "--staged".into()]);
    }
    with_paths(args, paths)
}

/// `git restore --worktree -- <tracked>`: drops unstaged changes to tracked files.
pub fn restore_worktree_args(paths: &[String]) -> Result<Vec<String>, String> {
    let mut args = write_base_args(false);
    args.extend(["restore".into(), "--worktree".into()]);
    with_paths(args, paths)
}

/// `git clean -f -d -- <untracked>`: deletes untracked files (and untracked folders git
/// reports as `dir/`). Never `-x`: ignored files are not shown, so never removed.
pub fn clean_args(paths: &[String]) -> Result<Vec<String>, String> {
    let mut args = write_base_args(false);
    args.extend(["clean".into(), "-f".into(), "-d".into()]);
    with_paths(args, paths)
}

/// Checks a commit message: its first line (the subject) must not be blank.
pub fn validate_commit_message(message: &str) -> Result<(), String> {
    if message.contains('\0') {
        return Err("message must not contain NUL bytes".into());
    }
    if message.lines().next().is_none_or(|s| s.trim().is_empty()) {
        return Err("the commit subject (first line) must not be empty".into());
    }
    Ok(())
}

/// `git commit -F -` (the message comes on stdin). Hooks run when `hooks` is true.
pub fn commit_args(amend: bool, hooks: bool) -> Vec<String> {
    let mut args = write_base_args(hooks);
    args.extend(["commit".into(), "-F".into(), "-".into()]);
    if amend {
        args.push("--amend".into());
    }
    args
}

/// `git push` to the upstream, or `git push --set-upstream origin <branch>` when the
/// branch has none. Never `--force`; hooks stay off.
pub fn push_args(has_upstream: bool, branch: Option<&str>) -> Result<Vec<String>, String> {
    let mut args = write_base_args(false);
    args.push("push".into());
    if !has_upstream {
        let branch = match branch {
            None | Some("(detached)") => {
                return Err("cannot push a detached HEAD: check out a branch first".into());
            }
            Some(b) if b.is_empty() || b.starts_with('-') || b.contains('\0') => {
                return Err(format!("not a branch name: {b}"));
            }
            Some(b) => b,
        };
        args.extend([
            "--set-upstream".into(),
            "origin".into(),
            format!("HEAD:refs/heads/{branch}"),
        ]);
    }
    Ok(args)
}

/// `git rev-parse --abbrev-ref --symbolic-full-name @{u}`: the upstream's name.
pub fn upstream_args() -> Vec<String> {
    let mut args = base_args();
    args.extend([
        "rev-parse".into(),
        "--abbrev-ref".into(),
        "--symbolic-full-name".into(),
        "@{u}".into(),
    ]);
    args
}

/// `git rev-list --count --left-right @{u}...HEAD`: behind (left) and ahead (right).
pub fn ahead_behind_args() -> Vec<String> {
    let mut args = base_args();
    args.extend([
        "rev-list".into(),
        "--count".into(),
        "--left-right".into(),
        "@{u}...HEAD".into(),
    ]);
    args
}

/// `git rev-parse --verify -q HEAD`: fails on an unborn branch.
pub fn head_args() -> Vec<String> {
    let mut args = base_args();
    args.extend([
        "rev-parse".into(),
        "--verify".into(),
        "-q".into(),
        "HEAD".into(),
    ]);
    args
}

/// Parses `rev-list --count --left-right` output (`<behind>\t<ahead>`) as
/// `(ahead, behind)`.
pub fn parse_ahead_behind(text: &str) -> Option<(u32, u32)> {
    let mut it = text.split_whitespace();
    let behind = it.next()?.parse().ok()?;
    let ahead = it.next()?.parse().ok()?;
    if it.next().is_some() {
        return None;
    }
    Some((ahead, behind))
}

/// Splits the paths to discard into tracked (restored) and untracked (cleaned), using
/// the current status. A path with no change is refused so nothing unexpected is deleted.
pub fn split_discard(
    paths: &[String],
    status: &GitStatus,
) -> Result<(Vec<String>, Vec<String>), String> {
    let paths = validate_write_paths(paths)?;
    let mut tracked = Vec::new();
    let mut untracked = Vec::new();
    for p in paths {
        match status.files.iter().find(|f| f.path == p) {
            Some(f) if f.status == "untracked" => untracked.push(p),
            Some(f) if f.worktree != "." => tracked.push(p),
            _ => return Err(format!("no unstaged changes to discard in {p}")),
        }
    }
    Ok((tracked, untracked))
}

/// Git's stderr then stdout, trimmed, without empty parts.
pub fn combine_output(stdout: &str, stderr: &str) -> String {
    [stderr.trim(), stdout.trim()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The text of a failed write for the user: git's own output, made readable when the
/// cause is missing credentials (prompts are disabled, so git cannot ask for them).
pub fn write_error(stdout: &str, stderr: &str) -> String {
    let mut msg = combine_output(stdout, stderr);
    let lower = msg.to_ascii_lowercase();
    if lower.contains("terminal prompts disabled")
        || lower.contains("could not read username")
        || lower.contains("could not read password")
        || lower.contains("authentication failed")
        || lower.contains("permission denied (publickey")
    {
        msg = format!(
            "Git could not authenticate with the remote. Set up a credential helper or an SSH key that works without a prompt, then try again.\n\n{msg}"
        );
    }
    msg
}

fn status_label(index: char, worktree: char) -> &'static str {
    match (index, worktree) {
        ('?', '?') => "untracked",
        ('U', _) | (_, 'U') | ('A', 'A') | ('D', 'D') => "conflict",
        ('R', _) => "renamed",
        ('C', _) => "copied",
        ('A', _) => "added",
        ('D', _) | (_, 'D') => "deleted",
        ('M', _) | (_, 'M') => "modified",
        ('T', _) | (_, 'T') => "typechange",
        _ => "changed",
    }
}

/// Parses `git status --porcelain=v2 -z --branch` bytes.
pub fn parse_status_v2_z(bytes: &[u8]) -> GitStatus {
    let mut out = GitStatus::default();
    let mut parts = bytes.split(|&b| b == 0);
    while let Some(raw) = parts.next() {
        if raw.is_empty() {
            continue;
        }
        let rec = String::from_utf8_lossy(raw);
        if let Some(rest) = rec.strip_prefix("# ") {
            if let Some(v) = rest.strip_prefix("branch.head ") {
                out.branch = Some(v.to_owned());
            } else if let Some(v) = rest.strip_prefix("branch.oid ") {
                out.oid = Some(v.to_owned());
            } else if let Some(v) = rest.strip_prefix("branch.upstream ") {
                out.upstream = Some(v.to_owned());
            } else if let Some(v) = rest.strip_prefix("branch.ab ") {
                let mut ab = v.split_whitespace();
                if let Some(a) = ab.next().and_then(|s| s.strip_prefix('+')) {
                    out.ahead = a.parse().unwrap_or(0);
                }
                if let Some(b) = ab.next().and_then(|s| s.strip_prefix('-')) {
                    out.behind = b.parse().unwrap_or(0);
                }
            }
        } else if let Some(rest) = rec.strip_prefix("1 ") {
            // `1 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <path>`
            let mut fields = rest.splitn(8, ' ');
            let xy = fields.next().unwrap_or("..");
            let path = fields.nth(6).unwrap_or_default();
            if !path.is_empty() {
                let idx = xy.chars().next().unwrap_or('.');
                let wt = xy.chars().nth(1).unwrap_or('.');
                out.files.push(FileChange {
                    path: path.to_owned(),
                    orig_path: None,
                    index: idx.to_string(),
                    worktree: wt.to_string(),
                    status: status_label(idx, wt).to_owned(),
                });
            }
        } else if let Some(rest) = rec.strip_prefix("2 ") {
            // `2 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <X><score> <path>\0<origPath>`
            let mut fields = rest.splitn(9, ' ');
            let xy = fields.next().unwrap_or("..");
            let path = fields.nth(7).unwrap_or_default();
            let orig = parts
                .next()
                .map(|b| String::from_utf8_lossy(b).into_owned());
            if !path.is_empty() {
                let idx = xy.chars().next().unwrap_or('.');
                let wt = xy.chars().nth(1).unwrap_or('.');
                out.files.push(FileChange {
                    path: path.to_owned(),
                    orig_path: orig.filter(|s| !s.is_empty()),
                    index: idx.to_string(),
                    worktree: wt.to_string(),
                    status: status_label(idx, wt).to_owned(),
                });
            }
        } else if let Some(rest) = rec.strip_prefix("u ") {
            // `u <XY> <sub> <m1> <m2> <m3> <mW> <h1> <h2> <h3> <path>`
            let mut fields = rest.splitn(10, ' ');
            let xy = fields.next().unwrap_or("UU");
            let path = fields.nth(8).unwrap_or_default();
            if !path.is_empty() {
                let idx = xy.chars().next().unwrap_or('U');
                let wt = xy.chars().nth(1).unwrap_or('U');
                out.files.push(FileChange {
                    path: path.to_owned(),
                    orig_path: None,
                    index: idx.to_string(),
                    worktree: wt.to_string(),
                    status: "conflict".to_owned(),
                });
            }
        } else if let Some(path) = rec.strip_prefix("? ") {
            out.files.push(FileChange {
                path: path.to_owned(),
                orig_path: None,
                index: "?".into(),
                worktree: "?".into(),
                status: "untracked".into(),
            });
        }
    }
    out
}

/// Parses `git log -z --format=%H%x1f%h%x1f%an%x1f%aI%x1f%s`.
pub fn parse_log_z(bytes: &[u8]) -> Vec<Commit> {
    let mut out = Vec::new();
    for raw in bytes.split(|&b| b == 0) {
        if raw.is_empty() {
            continue;
        }
        let rec = String::from_utf8_lossy(raw);
        let mut fields = rec.splitn(5, '\x1f');
        let (Some(hash), Some(short_hash), Some(author), Some(date), Some(subject)) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            continue;
        };
        out.push(Commit {
            hash: hash.to_owned(),
            short_hash: short_hash.to_owned(),
            author: author.to_owned(),
            date: date.to_owned(),
            subject: subject.to_owned(),
        });
    }
    out
}

/// Parses `git branch --format=%(HEAD)\t%(refname:short)\t%(objectname:short)\t%(upstream:short)`.
pub fn parse_branches(text: &str) -> Vec<Branch> {
    let mut out = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut fields = line.splitn(4, '\t');
        let head = fields.next().unwrap_or_default();
        let name = fields.next().unwrap_or_default();
        let short_hash = fields.next().unwrap_or_default();
        let upstream = fields.next().unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        out.push(Branch {
            name: name.to_owned(),
            current: head.trim() == "*",
            short_hash: short_hash.to_owned(),
            upstream: (!upstream.is_empty()).then(|| upstream.to_owned()),
        });
    }
    out
}

/// Human-readable status text for MCP tool responses.
pub fn format_status_text(st: &GitStatus) -> String {
    let mut lines = Vec::new();
    if let Some(b) = &st.branch {
        let mut head = format!("On branch {b}");
        if st.ahead > 0 || st.behind > 0 {
            head.push_str(&format!(" (ahead {}, behind {})", st.ahead, st.behind));
        }
        lines.push(head);
    }
    if st.files.is_empty() {
        lines.push("Working tree clean.".into());
    } else {
        for f in &st.files {
            match &f.orig_path {
                Some(orig) => {
                    lines.push(format!("{}{} {} -> {}", f.index, f.worktree, orig, f.path))
                }
                None => lines.push(format!("{}{} {}", f.index, f.worktree, f.path)),
            }
        }
    }
    lines.join("\n")
}

/// Human-readable commit log for MCP tool responses.
pub fn format_log_text(commits: &[Commit]) -> String {
    if commits.is_empty() {
        return "No commits.".into();
    }
    commits
        .iter()
        .map(|c| format!("{} {} ({}, {})", c.short_hash, c.subject, c.author, c.date))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Human-readable branches list for MCP tool responses.
pub fn format_branches_text(branches: &[Branch]) -> String {
    if branches.is_empty() {
        return "No branches.".into();
    }
    branches
        .iter()
        .map(|b| {
            let mark = if b.current { "*" } else { " " };
            match &b.upstream {
                Some(u) => format!("{mark} {} {} [{}]", b.name, b.short_hash, u),
                None => format!("{mark} {} {}", b.name, b.short_hash),
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain_v2_status_with_branch_renames_conflicts_and_untracked() {
        let raw = b"# branch.oid 1234567890abcdef\0\
# branch.head main\0\
# branch.upstream origin/main\0\
# branch.ab +2 -1\0\
1 .M N... 100644 100644 100644 aaa bbb src/main.rs\0\
1 A. N... 000000 100644 100644 000 ccc added file.txt\0\
2 R. N... 100644 100644 100644 ddd eee R100 new name.rs\0old name.rs\0\
u UU N... 100644 100644 100644 100644 a b c conflict.txt\0\
? untracked.txt\0";
        let st = parse_status_v2_z(raw);
        assert_eq!(st.branch.as_deref(), Some("main"));
        assert_eq!(st.upstream.as_deref(), Some("origin/main"));
        assert_eq!(st.ahead, 2);
        assert_eq!(st.behind, 1);
        assert_eq!(st.files.len(), 5);
        assert_eq!(st.files[0].path, "src/main.rs");
        assert_eq!(st.files[0].status, "modified");
        assert_eq!(st.files[1].path, "added file.txt");
        assert_eq!(st.files[1].status, "added");
        assert_eq!(st.files[2].path, "new name.rs");
        assert_eq!(st.files[2].orig_path.as_deref(), Some("old name.rs"));
        assert_eq!(st.files[2].status, "renamed");
        assert_eq!(st.files[3].status, "conflict");
        assert_eq!(st.files[4].path, "untracked.txt");
        assert_eq!(st.files[4].status, "untracked");
    }

    #[test]
    fn parses_log_and_branches() {
        let raw = b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\x1faaaaaaa\x1fAda\x1f2026-11-20T10:00:00Z\x1fInitial commit\0\
bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\x1fbbbbbbb\x1fGrace\x1f2026-11-20T11:00:00Z\x1fAdd diff\0";
        let commits = parse_log_z(raw);
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].short_hash, "aaaaaaa");
        assert_eq!(commits[1].subject, "Add diff");

        let branches = parse_branches("*\tmain\taaaaaaa\torigin/main\n \tfeat\tbbbbbbb\t\n");
        assert_eq!(branches.len(), 2);
        assert!(branches[0].current);
        assert_eq!(branches[0].upstream.as_deref(), Some("origin/main"));
        assert!(!branches[1].current);
        assert_eq!(branches[1].upstream, None);
    }

    #[test]
    fn rejects_option_injection_in_rev_and_disables_hooks_and_fsmonitor() {
        assert!(validate_rev("--exec=sh").is_err());
        assert!(validate_rev("").is_err());
        assert!(validate_rev("HEAD~1").is_ok());

        let args = diff_args(Some("-weird"), true).unwrap();
        assert!(args.windows(2).any(|w| w == ["-c", "core.fsmonitor=false"]));
        assert!(args.windows(2).any(|w| w == ["-c", "core.hooksPath="]));
        assert!(args.contains(&"--no-ext-diff".to_owned()));
        assert!(args.contains(&"--no-textconv".to_owned()));
        assert!(args.windows(2).any(|w| w == ["--", "-weird"]));
    }

    fn strs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    /// The part of `args` after the global flags, from the subcommand on.
    fn tail(args: &[String], sub: &str) -> Vec<String> {
        let i = args.iter().position(|a| a == sub).unwrap();
        args[i..].to_vec()
    }

    #[test]
    fn writes_keep_hooks_off_and_paths_literal_after_the_double_dash() {
        let paths = strs(&["-rf", "a b.txt", "*"]);
        for args in [
            stage_args(&paths).unwrap(),
            unstage_args(&paths, false).unwrap(),
            unstage_args(&paths, true).unwrap(),
            restore_worktree_args(&paths).unwrap(),
            clean_args(&paths).unwrap(),
            push_args(true, Some("main")).unwrap(),
        ] {
            assert!(args.windows(2).any(|w| w == ["-c", "core.fsmonitor=false"]));
            assert!(args.windows(2).any(|w| w == ["-c", "core.hooksPath="]));
            assert!(args.contains(&"--literal-pathspecs".to_owned()));
        }
        assert_eq!(
            tail(&stage_args(&paths).unwrap(), "add"),
            strs(&["add", "--", "-rf", "a b.txt", "*"])
        );
        assert_eq!(
            tail(&unstage_args(&paths[1..2], false).unwrap(), "restore"),
            strs(&["restore", "--staged", "--", "a b.txt"])
        );
        assert_eq!(
            tail(&unstage_args(&paths[1..2], true).unwrap(), "rm"),
            strs(&["rm", "--cached", "-r", "-q", "--", "a b.txt"])
        );
        assert_eq!(
            tail(&restore_worktree_args(&paths[1..2]).unwrap(), "restore"),
            strs(&["restore", "--worktree", "--", "a b.txt"])
        );
        assert_eq!(
            tail(&clean_args(&paths[1..2]).unwrap(), "clean"),
            strs(&["clean", "-f", "-d", "--", "a b.txt"])
        );
    }

    #[test]
    fn write_paths_refuse_escapes_and_empty_lists() {
        for bad in [
            "",
            "/etc/passwd",
            "\\x",
            "C:\\x",
            "../x",
            "a/../../x",
            "a\\..\\x",
            "a\0b",
        ] {
            assert!(validate_write_path(bad).is_err(), "{bad:?}");
            assert!(stage_args(&strs(&[bad])).is_err(), "{bad:?}");
        }
        for ok in ["a.txt", "dir/", "..a/b", "a/b..c", ".hidden"] {
            assert!(validate_write_path(ok).is_ok(), "{ok:?}");
        }
        assert!(stage_args(&[]).is_err());
        assert!(clean_args(&[]).is_err());
    }

    #[test]
    fn commit_reads_the_message_from_stdin_and_runs_hooks_only_when_asked() {
        let with_hooks = commit_args(false, true);
        assert!(!with_hooks.iter().any(|a| a == "core.hooksPath="));
        assert!(
            with_hooks
                .windows(2)
                .any(|w| w == ["-c", "core.fsmonitor=false"])
        );
        assert_eq!(tail(&with_hooks, "commit"), strs(&["commit", "-F", "-"]));

        let amend_no_hooks = commit_args(true, false);
        assert!(
            amend_no_hooks
                .windows(2)
                .any(|w| w == ["-c", "core.hooksPath="])
        );
        assert_eq!(
            tail(&amend_no_hooks, "commit"),
            strs(&["commit", "-F", "-", "--amend"])
        );

        assert!(validate_commit_message("Fix it\n\nBody").is_ok());
        assert!(validate_commit_message("").is_err());
        assert!(validate_commit_message("   \nBody").is_err());
        assert!(validate_commit_message("\nBody").is_err());
        assert!(validate_commit_message("a\0").is_err());
    }

    #[test]
    fn push_sets_the_upstream_only_without_one_and_never_forces() {
        assert_eq!(
            tail(&push_args(true, Some("main")).unwrap(), "push"),
            strs(&["push"])
        );
        assert_eq!(
            tail(&push_args(false, Some("feat/x")).unwrap(), "push"),
            strs(&["push", "--set-upstream", "origin", "HEAD:refs/heads/feat/x"])
        );
        assert!(push_args(false, None).is_err());
        assert!(push_args(false, Some("(detached)")).is_err());
        assert!(push_args(false, Some("--force")).is_err());
        for args in [
            push_args(true, None).unwrap(),
            push_args(false, Some("main")).unwrap(),
        ] {
            assert!(!args.iter().any(|a| a.contains("force") || a == "-f"));
        }
    }

    #[test]
    fn parses_rev_list_counts_as_ahead_and_behind() {
        // Left (`@{u}` only) is behind, right (`HEAD` only) is ahead.
        assert_eq!(parse_ahead_behind("3\t5\n"), Some((5, 3)));
        assert_eq!(parse_ahead_behind("0\t0"), Some((0, 0)));
        assert_eq!(parse_ahead_behind(""), None);
        assert_eq!(parse_ahead_behind("1"), None);
        assert_eq!(parse_ahead_behind("x\t1"), None);
        assert_eq!(parse_ahead_behind("1\t2\t3"), None);
        assert_eq!(
            tail(&ahead_behind_args(), "rev-list"),
            strs(&["rev-list", "--count", "--left-right", "@{u}...HEAD"])
        );
    }

    #[test]
    fn discard_splits_tracked_and_untracked_and_refuses_unchanged_paths() {
        let st = parse_status_v2_z(
            b"1 .M N... 100644 100644 100644 a b mod.txt\0\
1 M. N... 100644 100644 100644 a b staged-only.txt\0\
? new.txt\0",
        );
        let (tracked, untracked) = split_discard(&strs(&["mod.txt", "new.txt"]), &st).unwrap();
        assert_eq!(tracked, strs(&["mod.txt"]));
        assert_eq!(untracked, strs(&["new.txt"]));
        assert!(split_discard(&strs(&["staged-only.txt"]), &st).is_err());
        assert!(split_discard(&strs(&["clean.txt"]), &st).is_err());
        assert!(split_discard(&strs(&["../mod.txt"]), &st).is_err());
        assert!(split_discard(&[], &st).is_err());
    }

    #[test]
    fn maps_write_errors_and_explains_missing_credentials() {
        assert_eq!(
            write_error("", "error: pre-commit hook failed\n"),
            "error: pre-commit hook failed"
        );
        assert_eq!(
            write_error("nothing to commit, working tree clean\n", ""),
            "nothing to commit, working tree clean"
        );
        assert_eq!(write_error("out", "err"), "err\nout");
        let auth = write_error(
            "",
            "fatal: could not read Username for 'https://example.com': terminal prompts disabled",
        );
        assert!(auth.starts_with("Git could not authenticate"), "{auth}");
        assert!(auth.contains("terminal prompts disabled"));
        assert!(
            write_error("", "git@example.com: Permission denied (publickey).")
                .starts_with("Git could not authenticate")
        );
    }
}
