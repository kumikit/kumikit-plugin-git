//! `kumikit.git`: read-only Git tools (via Kumikit's MCP tool gateway), and workspace
//! RPC methods for the `kumikit.ui-git` Changes panel: reads (`status`, `diff`, `log`,
//! `remote`) and writes (`stage`, `unstage`, `discard`, `commit`, `push`).
//!
//! Built solely with the public `kumikit-plugin` SDK (plugin API 0.6): tool calls arrive at
//! `Plugin::handle` as `tool/<name>`, next to the RPC methods. Every `git` invocation
//! disables `core.fsmonitor`, interactive prompts and optional locks; reads also disable
//! hooks, external diff drivers and textconv filters. Of the writes, only `commit` runs
//! hooks (unless the `runHooks` setting is off).
//!
//! Methods act for the caller's checkout: the kernel resolves the optional `thread`
//! param to the thread's worktree (checkout context), so the plugin needs no code for it.

pub mod parse;

use kumikit_plugin::events::{self, Answer, AskRequest};
use kumikit_plugin::{
    CallContext, Error, ErrorCode, Plugin, SpawnRequest, ToolResult, bus, log, process, settings,
};
use serde_json::{Value, json};

const MAX_OUTPUT_BYTES: usize = 1024 * 1024;
const MAX_STDERR_BYTES: usize = 64 * 1024;
/// Files listed by name in the discard confirmation; the rest are counted.
const MAX_LISTED_FILES: usize = 40;
/// The topic every write publishes on (clients add the workspace).
const CHANGED_TOPIC: &str = "plugin:kumikit.git/changed";

struct Git;

fn err(code: ErrorCode, msg: impl Into<String>) -> Error {
    Error::new(code, msg)
}

fn invalid(msg: impl Into<String>) -> Error {
    err(ErrorCode::InvalidArgument, msg)
}

/// What a finished `git` run produced.
struct Output {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    truncated: bool,
}

/// Runs `git` (in the acting checkout: the spawn's default cwd) with `stdin` written and
/// closed first, collecting stdout (capped at 1 MiB) and stderr (capped at 64 KiB).
fn spawn_git(args: Vec<String>, stdin: Option<&[u8]>) -> Result<Output, Error> {
    let child = process::spawn(&SpawnRequest {
        program: "git".into(),
        args,
        cwd: None,
        env: parse::base_env(),
        secret_env: Vec::new(),
    })?;
    if let Some(data) = stdin {
        child.write_stdin(data)?;
    }
    child.close_stdin();
    let mut stdout = Vec::new();
    let mut truncated = false;
    while let Some(chunk) = child.read_stdout(64 * 1024)? {
        if stdout.len() + chunk.len() > MAX_OUTPUT_BYTES {
            let left = MAX_OUTPUT_BYTES.saturating_sub(stdout.len());
            stdout.extend_from_slice(&chunk[..left]);
            truncated = true;
        } else {
            stdout.extend_from_slice(&chunk);
        }
    }
    let status = child.wait()?;
    let mut stderr = Vec::new();
    while stderr.len() < MAX_STDERR_BYTES {
        match child.read_stderr(16 * 1024) {
            Ok(Some(chunk)) => stderr.extend_from_slice(&chunk),
            _ => break,
        }
    }
    stderr.truncate(MAX_STDERR_BYTES);
    Ok(Output {
        code: status.code,
        stdout,
        stderr,
        truncated,
    })
}

fn run_git(args: Vec<String>) -> Result<Vec<u8>, Error> {
    let o = spawn_git(args, None)?;
    if o.code != Some(0) {
        let msg = String::from_utf8_lossy(&o.stderr).trim().to_owned();
        let fallback = format!("git exited with status {:?}", o.code);
        return Err(err(
            ErrorCode::Io,
            if msg.is_empty() { fallback } else { msg },
        ));
    }
    let mut out = o.stdout;
    if o.truncated {
        out.extend_from_slice(b"\n[output truncated at 1 MiB]\n");
    }
    Ok(out)
}

/// Runs a write; on failure the error carries git's output (hook output included).
fn run_write(args: Vec<String>, stdin: Option<&[u8]>) -> Result<Output, Error> {
    let o = spawn_git(args, stdin)?;
    if o.code != Some(0) {
        let msg = parse::write_error(
            &String::from_utf8_lossy(&o.stdout),
            &String::from_utf8_lossy(&o.stderr),
        );
        let fallback = format!("git exited with status {:?}", o.code);
        return Err(err(
            ErrorCode::Io,
            if msg.is_empty() { fallback } else { msg },
        ));
    }
    Ok(o)
}

/// Tells open panels that the checkout changed, in the acting workspace. Not retained: a
/// panel reads the status when it opens.
fn publish_changed(action: &str) {
    let message = bus::Message {
        topic: CHANGED_TOPIC.into(),
        scope: None,
        kind: "changed".into(),
        key: None,
        data: json!({ "action": action }).to_string(),
    };
    if let Err(e) = bus::publish(&message) {
        log::log(
            log::Level::Warn,
            &format!("publishing kumikit.git/changed failed: {}", e.message),
        );
    }
}

/// The `runHooks` setting (default on).
fn run_hooks() -> bool {
    settings::get()
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("runHooks").and_then(Value::as_bool))
        .unwrap_or(true)
}

fn paths_param(input: &Value) -> Result<Vec<String>, Error> {
    let Some(list) = input.get("paths").and_then(Value::as_array) else {
        return Err(invalid("paths must be a list of repository-relative paths"));
    };
    list.iter()
        .map(|p| {
            p.as_str()
                .map(str::to_owned)
                .ok_or_else(|| invalid("paths must be strings"))
        })
        .collect()
}

fn do_status() -> Result<parse::GitStatus, Error> {
    let bytes = run_git(parse::status_args())?;
    Ok(parse::parse_status_v2_z(&bytes))
}

fn do_diff(path: Option<&str>, staged: bool) -> Result<String, Error> {
    let args = parse::diff_args(path, staged).map_err(|e| err(ErrorCode::InvalidArgument, e))?;
    let bytes = run_git(args)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn do_log(count: u32, path: Option<&str>) -> Result<Vec<parse::Commit>, Error> {
    let args = parse::log_args(count, path).map_err(|e| err(ErrorCode::InvalidArgument, e))?;
    match run_git(args) {
        Ok(bytes) => Ok(parse::parse_log_z(&bytes)),
        // Empty repository with no commits yet: return an empty list instead of failing.
        Err(e) if e.message.contains("does not have any commits yet") => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

fn do_show(rev: &str, path: Option<&str>) -> Result<String, Error> {
    let args = parse::show_args(rev, path).map_err(|e| err(ErrorCode::InvalidArgument, e))?;
    let bytes = run_git(args)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn do_branches() -> Result<Vec<parse::Branch>, Error> {
    let bytes = run_git(parse::branches_args())?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(parse::parse_branches(&text))
}

fn do_stage(paths: &[String]) -> Result<Value, Error> {
    run_write(parse::stage_args(paths).map_err(invalid)?, None)?;
    publish_changed("stage");
    Ok(json!({ "paths": paths }))
}

fn do_unstage(paths: &[String]) -> Result<Value, Error> {
    let unborn = run_git(parse::head_args()).is_err();
    run_write(parse::unstage_args(paths, unborn).map_err(invalid)?, None)?;
    publish_changed("unstage");
    Ok(json!({ "paths": paths }))
}

/// The confirmation text: what happens, then the files (the first ones by name).
fn discard_detail(tracked: &[String], untracked: &[String]) -> String {
    let mut lines = Vec::new();
    if !tracked.is_empty() {
        lines.push("Unstaged changes to these files are lost:".to_owned());
        lines.extend(
            tracked
                .iter()
                .take(MAX_LISTED_FILES)
                .map(|p| format!("  {p}")),
        );
        if tracked.len() > MAX_LISTED_FILES {
            lines.push(format!("  … and {} more", tracked.len() - MAX_LISTED_FILES));
        }
    }
    if !untracked.is_empty() {
        lines.push("These untracked files are deleted:".to_owned());
        lines.extend(
            untracked
                .iter()
                .take(MAX_LISTED_FILES)
                .map(|p| format!("  {p}")),
        );
        if untracked.len() > MAX_LISTED_FILES {
            lines.push(format!(
                "  … and {} more",
                untracked.len() - MAX_LISTED_FILES
            ));
        }
    }
    lines.push("This cannot be undone.".to_owned());
    lines.join("\n")
}

/// Asks the user a plain yes/no question in a dialog on the calling connection.
fn confirm(summary: String, detail: String) -> Result<bool, Error> {
    let answer = events::ask(&AskRequest {
        kind: "confirm".into(),
        summary,
        detail: Some(detail),
        form: None,
    })?;
    Ok(matches!(answer, Answer::Allow(_)))
}

fn do_discard(paths: &[String]) -> Result<Value, Error> {
    let status = do_status()?;
    let (tracked, untracked) = parse::split_discard(paths, &status).map_err(invalid)?;
    let n = tracked.len() + untracked.len();
    let summary = if n == 1 {
        format!("Discard changes in {}?", paths[0])
    } else {
        format!("Discard changes in {n} files?")
    };
    // Always ask (ADR 0040): discarding cannot be undone.
    if !confirm(summary, discard_detail(&tracked, &untracked))? {
        return Ok(json!({ "confirmed": false, "discarded": [] }));
    }
    if !tracked.is_empty() {
        run_write(
            parse::restore_worktree_args(&tracked).map_err(invalid)?,
            None,
        )?;
    }
    if !untracked.is_empty() {
        run_write(parse::clean_args(&untracked).map_err(invalid)?, None)?;
    }
    publish_changed("discard");
    let discarded: Vec<&String> = tracked.iter().chain(&untracked).collect();
    Ok(json!({ "confirmed": true, "discarded": discarded }))
}

fn do_commit(message: &str, amend: bool) -> Result<Value, Error> {
    parse::validate_commit_message(message).map_err(invalid)?;
    let out = run_write(
        parse::commit_args(amend, run_hooks()),
        Some(message.as_bytes()),
    )?;
    publish_changed("commit");
    let head = run_git(parse::head_args())?;
    let summary = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_owned();
    Ok(json!({
        "commit": String::from_utf8_lossy(&head).trim(),
        "summary": summary,
    }))
}

fn upstream() -> Option<String> {
    let out = run_git(parse::upstream_args()).ok()?;
    let name = String::from_utf8_lossy(&out).trim().to_owned();
    (!name.is_empty()).then_some(name)
}

fn do_remote() -> Result<Value, Error> {
    let Some(upstream) = upstream() else {
        return Ok(json!({ "upstream": null, "ahead": 0, "behind": 0 }));
    };
    let out = run_git(parse::ahead_behind_args())?;
    let text = String::from_utf8_lossy(&out);
    let (ahead, behind) = parse::parse_ahead_behind(&text).ok_or_else(|| {
        err(
            ErrorCode::Internal,
            format!("unexpected rev-list output: {text}"),
        )
    })?;
    Ok(json!({ "upstream": upstream, "ahead": ahead, "behind": behind }))
}

fn do_push() -> Result<Value, Error> {
    let status = do_status()?;
    let has_upstream = upstream().is_some();
    let args = parse::push_args(has_upstream, status.branch.as_deref()).map_err(invalid)?;
    let out = run_write(args, None)?;
    publish_changed("push");
    // Git reports a push on stderr.
    let output = parse::combine_output(
        &String::from_utf8_lossy(&out.stdout),
        &String::from_utf8_lossy(&out.stderr),
    );
    Ok(json!({ "pushed": true, "upstream": upstream(), "output": output }))
}

fn to_json(v: Value) -> Result<String, Error> {
    Ok(v.to_string())
}

/// A tool gateway call (`tool/<name>`). A failing `git` is a tool result the agent reads,
/// not an error of the call.
fn call_tool(name: &str, input: &Value) -> Result<ToolResult, Error> {
    match name {
        "status" => match do_status() {
            Ok(st) => Ok(ToolResult {
                text: parse::format_status_text(&st),
                structured: serde_json::to_string(&st).ok(),
                is_error: false,
            }),
            Err(e) => Ok(ToolResult::failed(e.message)),
        },
        "diff" => {
            let path = input.get("path").and_then(Value::as_str);
            let staged = input
                .get("staged")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            match do_diff(path, staged) {
                Ok(diff) if diff.is_empty() => Ok(ToolResult::text("No differences.")),
                Ok(diff) => Ok(ToolResult::text(diff)),
                Err(e) => Ok(ToolResult::failed(e.message)),
            }
        }
        "log" => {
            let count = input
                .get("count")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(20);
            let path = input.get("path").and_then(Value::as_str);
            match do_log(count, path) {
                Ok(commits) => Ok(ToolResult {
                    text: parse::format_log_text(&commits),
                    structured: Some(json!({ "commits": commits }).to_string()),
                    is_error: false,
                }),
                Err(e) => Ok(ToolResult::failed(e.message)),
            }
        }
        "show" => {
            let Some(rev) = input.get("rev").and_then(Value::as_str) else {
                return Ok(ToolResult::failed("rev is required"));
            };
            let path = input.get("path").and_then(Value::as_str);
            match do_show(rev, path) {
                Ok(text) => Ok(ToolResult::text(text)),
                Err(e) => Ok(ToolResult::failed(e.message)),
            }
        }
        "branches" => match do_branches() {
            Ok(branches) => Ok(ToolResult {
                text: parse::format_branches_text(&branches),
                structured: Some(json!({ "branches": branches }).to_string()),
                is_error: false,
            }),
            Err(e) => Ok(ToolResult::failed(e.message)),
        },
        other => Err(err(ErrorCode::NotFound, format!("unknown tool: {other}"))),
    }
}

impl Plugin for Git {
    fn activate() -> Result<(), Error> {
        Ok(())
    }

    fn deactivate() {}

    fn handle(method: String, params: String, _ctx: CallContext) -> Result<String, Error> {
        let input: Value = serde_json::from_str(&params).unwrap_or_else(|_| json!({}));
        if let Some(tool) = method.strip_prefix("tool/") {
            return call_tool(tool, &input)?.to_json();
        }
        match method.as_str() {
            "status" => {
                let st = do_status()?;
                serde_json::to_string(&st).map_err(|e| err(ErrorCode::Internal, e.to_string()))
            }
            "diff" => {
                let path = input.get("path").and_then(Value::as_str);
                let staged = input
                    .get("staged")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let diff = do_diff(path, staged)?;
                Ok(json!({ "diff": diff }).to_string())
            }
            "log" => {
                let count = input
                    .get("count")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(20);
                let path = input.get("path").and_then(Value::as_str);
                let commits = do_log(count, path)?;
                Ok(json!({ "commits": commits }).to_string())
            }
            "remote" => to_json(do_remote()?),
            "stage" => to_json(do_stage(&paths_param(&input)?)?),
            "unstage" => to_json(do_unstage(&paths_param(&input)?)?),
            "discard" => to_json(do_discard(&paths_param(&input)?)?),
            "commit" => {
                let Some(message) = input.get("message").and_then(Value::as_str) else {
                    return Err(invalid("message is required"));
                };
                let amend = input.get("amend").and_then(Value::as_bool).unwrap_or(false);
                to_json(do_commit(message, amend)?)
            }
            "push" => to_json(do_push()?),
            other => Err(err(ErrorCode::NotFound, format!("unknown method: {other}"))),
        }
    }
}

kumikit_plugin::export_plugin!(Git);
