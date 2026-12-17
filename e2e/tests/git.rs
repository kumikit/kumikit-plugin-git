//! End-to-end tests of `kumikit.git` against a real `kumikit serve` and a real temporary
//! git repository:
//! - Workspace RPC methods (`kumikit.git/status`, `kumikit.git/diff`, `kumikit.git/log`).
//! - All 5 MCP tools (`kumikit_git__status`, `diff`, `log`, `show`, `branches`) called by
//!   an agent (`fake-acp-agent replay`) through `provider-acp` and the real `kumikit mcp`
//!   tool gateway, checking `tool.started.source`.
//! - Verifies repository `.git/config` `core.fsmonitor` and `core.hooksPath` are blocked.
//! - Write methods (`stage`, `unstage`, `discard`, `commit`, `push`, `remote`): commit
//!   hooks and the `runHooks` setting, a discard confirmation answered by this client, a
//!   push to a local bare `origin`, the `changed` topic and a worktree thread's checkout.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

const DEADLINE: Duration = Duration::from_secs(60);

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    }
}

struct Bins {
    kumikit: PathBuf,
    fake_agent: PathBuf,
    acp_dir: PathBuf,
    acp_wasm: PathBuf,
    git_wasm: PathBuf,
}

impl Bins {
    fn locate() -> Self {
        let k = std::env::var_os("KUMIKIT_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| repo_root().parent().unwrap().join("kumikit"));
        let b = Bins {
            kumikit: k.join("target/debug").join(exe("kumikit")),
            fake_agent: k
                .join("target/kumikit-test/release")
                .join(exe("fake-acp-agent")),
            acp_dir: k.join("plugins/provider-acp"),
            acp_wasm: k.join("target/kumikit-test/wasm32-wasip2/release/kumikit_provider_acp.wasm"),
            git_wasm: repo_root().join("target/wasm32-wasip2/release/kumikit_git.wasm"),
        };
        for f in [&b.kumikit, &b.fake_agent, &b.acp_wasm, &b.git_wasm] {
            assert!(f.is_file(), "{} is missing", f.display());
        }
        b
    }

    fn pack(&self, dir: &Path, out: &Path) {
        let o = Command::new(&self.kumikit)
            .args(["plugin", "pack"])
            .arg(dir)
            .arg("-o")
            .arg(out)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "kumikit plugin pack {}: {}",
            dir.display(),
            String::from_utf8_lossy(&o.stderr)
        );
    }
}

struct Core {
    tmp: TempDir,
    workspace: PathBuf,
    core: Child,
    bridge: Child,
    stdin: ChildStdin,
    rx: mpsc::Receiver<Value>,
    next_id: u64,
    events: Vec<Value>,
}

impl Core {
    fn start(bins: &Bins) -> Self {
        let tmp = tempfile::Builder::new().prefix("kkg").tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let socket = if cfg!(windows) {
            format!(
                r"\\.\pipe\kkg-{}",
                tmp.path().file_name().unwrap().to_string_lossy()
            )
        } else {
            tmp.path().join("s.sock").to_string_lossy().into_owned()
        };
        let workspace = tmp.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();

        let mut paths = vec![bins.fake_agent.parent().unwrap().to_path_buf()];
        paths.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        let mut core = Command::new(&bins.kumikit)
            .args(["serve", "--socket", &socket, "--data-dir"])
            .arg(tmp.path().join("data"))
            .env("PATH", std::env::join_paths(paths).unwrap())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdout = core.stdout.take().unwrap();
        let (ready_tx, ready_rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if line.starts_with("ready") {
                    let _ = ready_tx.send(());
                }
            }
        });
        ready_rx.recv_timeout(DEADLINE).expect("no ready line");

        let mut bridge = Command::new(&bins.kumikit)
            .args(["bridge", "--socket", &socket])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdin = bridge.stdin.take().unwrap();
        let out = bridge.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if let Ok(v) = serde_json::from_str::<Value>(&line)
                    && tx.send(v).is_err()
                {
                    break;
                }
            }
        });
        let mut c = Core {
            tmp,
            workspace,
            core,
            bridge,
            stdin,
            rx,
            next_id: 0,
            events: Vec::new(),
        };
        c.call(
            "core.hello",
            json!({ "protocol": "0.25", "client": { "name": "kumikit-git-e2e", "version": "0" } }),
        );
        c
    }

    fn recv(&mut self, deadline: Instant) -> Value {
        let left = deadline
            .checked_duration_since(Instant::now())
            .expect("deadline passed");
        self.rx.recv_timeout(left).expect("bridge closed")
    }

    fn send(&mut self, method: &str, params: Value) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        let req = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(self.stdin, "{req}").unwrap();
        self.stdin.flush().unwrap();
        id
    }

    /// Calls `method`; a `confirm.requested` prompt on the way is answered with `confirm`
    /// (and recorded), or fails the test when `confirm` is `None`.
    fn call_answering(
        &mut self,
        method: &str,
        params: Value,
        confirm: Option<bool>,
    ) -> (Result<Value, Value>, Vec<Value>) {
        let id = self.send(method, params);
        let deadline = Instant::now() + DEADLINE;
        let mut prompts = Vec::new();
        loop {
            let m = self.recv(deadline);
            if m["method"] == "events.event" {
                self.events.push(m["params"].clone());
            } else if m["method"] == "confirm.requested" {
                let answer = confirm.unwrap_or_else(|| panic!("{method}: unexpected {m}"));
                let cid = m["params"]["id"].clone();
                prompts.push(m["params"].clone());
                self.send("confirm.respond", json!({ "id": cid, "confirmed": answer }));
            } else if m["id"] == json!(id) {
                let r = match m.get("error") {
                    Some(e) => Err(e.clone()),
                    None => Ok(m["result"].clone()),
                };
                return (r, prompts);
            }
        }
    }

    fn try_call(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        self.call_answering(method, params, None).0
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        match self.try_call(method, params) {
            Ok(v) => v,
            Err(e) => panic!("{method}: {e}"),
        }
    }

    fn event(&mut self, topic: &str, deadline: Instant) -> Value {
        if let Some(i) = self.events.iter().position(|e| e["topic"] == topic) {
            return self.events.remove(i);
        }
        loop {
            let m = self.recv(deadline);
            if m["method"] == "events.event" {
                if m["params"]["topic"] == topic {
                    return m["params"].clone();
                }
                self.events.push(m["params"].clone());
            }
        }
    }

    fn install_dir(&mut self, bins: &Bins, name: &str, dir: &Path) -> Value {
        let kkp = self.tmp.path().join(format!("{name}.kkp"));
        bins.pack(dir, &kkp);
        let p = self.call("plugin.install", json!({ "path": kkp }))["plugin"].clone();
        self.call(
            "plugin.enable",
            json!({ "plugin": p["id"], "grant": p["requested"] }),
        )["plugin"]
            .clone()
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        let _ = self.bridge.kill();
        let _ = self.bridge.wait();
        let _ = self.core.kill();
        let _ = self.core.wait();
    }
}

/// Installs the bundled `provider-acp` from the Kumikit checkout or test-kit.
fn install_acp(core: &mut Core, bins: &Bins) {
    // Install provider-acp.
    let acp_stage = core.tmp.path().join("stage-acp");
    std::fs::create_dir_all(&acp_stage).unwrap();
    std::fs::copy(
        bins.acp_dir.join("plugin.toml"),
        acp_stage.join("plugin.toml"),
    )
    .unwrap();
    std::fs::copy(
        bins.acp_dir.join("acp.schema.json"),
        acp_stage.join("acp.schema.json"),
    )
    .unwrap();
    std::fs::copy(&bins.acp_wasm, acp_stage.join("plugin.wasm")).unwrap();
    core.install_dir(bins, "provider-acp", &acp_stage);
}

/// Installs `test.git-agent/agent`: `fake-acp-agent` replaying `transcript`.
fn install_agent(core: &mut Core, bins: &Bins, transcript_path: &Path) {
    let agent_stage = core.tmp.path().join("stage-agent");
    std::fs::create_dir_all(&agent_stage).unwrap();
    let tpath = std::fs::canonicalize(transcript_path)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "\\\\");
    std::fs::write(
        agent_stage.join("plugin.toml"),
        format!(
            "id = \"test.git-agent\"\nname = \"Git agent\"\nversion = \"0.1.0\"\nkind = [\"provider\"]\napi = \"^0.6\"\n\
             [permissions]\nspawn = [\"fake-acp-agent\"]\ntools = true\n\
             [contributes]\nproviders = [{{ id = \"agent\", name = \"Agent\", acp = {{ command = \"fake-acp-agent\", args = [\"replay\", \"{tpath}\"] }} }}]\n"
        ),
    )
    .unwrap();
    core.install_dir(bins, "git-agent", &agent_stage);
}

/// Stages and installs `kumikit.git` as `scripts/pack.sh` packs it.
fn install_git(core: &mut Core, bins: &Bins) {
    let git_src = repo_root().join("git");
    let git_stage = core.tmp.path().join("stage-git");
    std::fs::create_dir_all(git_stage.join("tools")).unwrap();
    for f in ["plugin.toml", "README.md", "settings.schema.json"] {
        std::fs::copy(git_src.join(f), git_stage.join(f)).unwrap();
    }
    std::fs::copy(&bins.git_wasm, git_stage.join("plugin.wasm")).unwrap();
    for entry in std::fs::read_dir(git_src.join("tools")).unwrap() {
        let p = entry.unwrap().path();
        std::fs::copy(&p, git_stage.join("tools").join(p.file_name().unwrap())).unwrap();
    }
    let git_plugin = core.install_dir(bins, "kumikit-git", &git_stage);
    assert_eq!(git_plugin["id"], "kumikit.git");
}

fn git_cmd(dir: &Path, args: &[&str]) {
    let o = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Test User")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test User")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
}

fn init_sample_repo(dir: &Path, sentinel: &Path) {
    git_cmd(dir, &["init", "-b", "main"]);
    std::fs::write(dir.join("README.md"), "line1\nline2\n").unwrap();
    git_cmd(dir, &["add", "README.md"]);
    git_cmd(dir, &["commit", "-m", "Initial commit"]);

    // Working-tree change, staged change, and untracked file.
    std::fs::write(dir.join("README.md"), "line1\nline2 modified\n").unwrap();
    std::fs::write(dir.join("staged.txt"), "hello staged\n").unwrap();
    git_cmd(dir, &["add", "staged.txt"]);
    std::fs::write(dir.join("notes.txt"), "untracked\n").unwrap();

    // Plant a malicious fsmonitor command in .git/config AFTER setup commits/adds so only
    // kumikit.git runs git afterwards, proving -c core.fsmonitor=false blocks it.
    let marker = sentinel.to_string_lossy().replace('\\', "/");
    git_cmd(
        dir,
        &[
            "config",
            "core.fsmonitor",
            &format!("sh -c 'touch {marker}'"),
        ],
    );
}

#[test]
fn git_methods_and_mcp_tools_run_against_a_real_repo() {
    let bins = Bins::locate();
    let mut core = Core::start(&bins);
    let sentinel = core.tmp.path().join("fsmonitor-ran");
    init_sample_repo(&core.workspace, &sentinel);

    install_acp(&mut core, &bins);
    install_git(&mut core, &bins);

    let ws = core.call(
        "workspace.open",
        json!({ "path": core.workspace.to_string_lossy() }),
    )["workspace"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 1. Direct workspace RPC methods (used by kumikit.ui-git).
    let st = core.call("kumikit.git/status", json!({ "workspace": ws }));
    assert_eq!(st["branch"], "main");
    let files = st["files"].as_array().unwrap();
    assert!(
        files
            .iter()
            .any(|f| f["path"] == "README.md" && f["status"] == "modified")
    );
    assert!(
        files
            .iter()
            .any(|f| f["path"] == "staged.txt" && f["status"] == "added")
    );
    assert!(
        files
            .iter()
            .any(|f| f["path"] == "notes.txt" && f["status"] == "untracked")
    );

    let diff = core.call(
        "kumikit.git/diff",
        json!({ "workspace": ws, "path": "README.md" }),
    );
    assert!(
        diff["diff"].as_str().unwrap().contains("+line2 modified"),
        "{diff}"
    );
    let staged_diff = core.call(
        "kumikit.git/diff",
        json!({ "workspace": ws, "path": "staged.txt", "staged": true }),
    );
    assert!(
        staged_diff["diff"]
            .as_str()
            .unwrap()
            .contains("+hello staged"),
        "{staged_diff}"
    );

    let log = core.call("kumikit.git/log", json!({ "workspace": ws, "count": 5 }));
    let commits = log["commits"].as_array().unwrap();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0]["subject"], "Initial commit");

    // 2. Agent calling all 5 git MCP tools through the real tool gateway (`kumikit mcp`).
    let transcript_path = core.tmp.path().join("git-mcp.jsonl");
    let transcript = [
        json!({"from":"client","message":{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}}),
        json!({"from":"agent","message":{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}}),
        json!({"from":"client","message":{"jsonrpc":"2.0","id":2,"method":"session/new","params":{}}}),
        json!({"from":"agent","message":{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}}),
        json!({"from":"client","message":{"jsonrpc":"2.0","id":3,"method":"session/prompt","params":{}}}),
        json!({"from":"mcp","session":"s1","call":{"name":"kumikit_git__status","arguments":{}}}),
        json!({"from":"mcp","session":"s1","call":{"name":"kumikit_git__diff","arguments":{"path":"README.md"}}}),
        json!({"from":"mcp","session":"s1","call":{"name":"kumikit_git__log","arguments":{"count":5}}}),
        json!({"from":"mcp","session":"s1","call":{"name":"kumikit_git__show","arguments":{"rev":"HEAD","path":"README.md"}}}),
        json!({"from":"mcp","session":"s1","call":{"name":"kumikit_git__branches","arguments":{}}}),
        json!({"from":"mcp","session":"s1","call":{"name":"kumikit_git__diff","arguments":{"path":"staged.txt"}}}),
        json!({"from":"mcp","session":"s1","call":{"name":"kumikit_git__show","arguments":{"rev":"no-such-rev"}}}),
        json!({"from":"agent","message":{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}}),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    std::fs::write(&transcript_path, format!("{transcript}\n")).unwrap();

    install_agent(&mut core, &bins, &transcript_path);

    let thread = core.call(
        "thread.create",
        json!({ "workspace": ws, "provider": "test.git-agent/agent" }),
    )["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let topic = format!("thread:{thread}");
    core.call("events.subscribe", json!({ "topic": topic, "after": 0 }));
    core.call(
        "thread.send",
        json!({ "thread": thread, "input": { "text": "inspect git" } }),
    );

    let deadline = Instant::now() + DEADLINE;
    let mut gateway_tools = Vec::new();
    let mut results = Vec::new();
    let mut final_text = String::new();
    loop {
        let e = core.event(&topic, deadline);
        match e["kind"].as_str() {
            Some("tool.started") => {
                if e["data"]["source"]["plugin"] == "kumikit.git" {
                    gateway_tools.push(e["data"]["source"]["tool"].as_str().unwrap().to_owned());
                }
            }
            Some("tool.finished") => results.push(e["data"].clone()),
            Some("text.done") => {
                final_text = e["data"]["text"].as_str().unwrap_or_default().to_owned();
            }
            Some("turn.ended") => {
                assert_eq!(e["data"]["outcome"], "done", "{e}");
                break;
            }
            _ => {}
        }
    }
    assert_eq!(
        gateway_tools,
        vec!["status", "diff", "log", "show", "branches", "diff", "show"]
    );
    assert!(final_text.contains("README.md"), "{final_text}");
    assert!(final_text.contains("+line2 modified"), "{final_text}");
    assert!(final_text.contains("Initial commit"), "{final_text}");
    assert!(final_text.contains("line1\nline2"), "{final_text}");
    assert!(final_text.contains("* main"), "{final_text}");

    // Results without a diff and failed tools reach the agent as text; only the failed one
    // is an error.
    assert!(final_text.contains("No differences."), "{final_text}");
    assert!(final_text.contains("no-such-rev"), "{final_text}");
    let ok: Vec<bool> = results.iter().map(|r| r["ok"] == true).collect();
    assert_eq!(
        ok,
        [true, true, true, true, true, true, false],
        "{results:?}"
    );
    // status, log and branches also return structured results; the text tools do not.
    assert_eq!(results[0]["result"], st);
    assert_eq!(results[2]["result"], log);
    let branch = &results[4]["result"]["branches"][0];
    assert_eq!(branch["name"], "main", "{branch}");
    assert_eq!(branch["current"], true, "{branch}");
    for i in [1, 3, 5, 6] {
        assert!(results[i].get("result").is_none(), "{}", results[i]);
    }

    // 3. The planted fsmonitor command must never have run.
    assert!(!sentinel.exists(), "core.fsmonitor ran despite -c override");
}

fn git_out(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_owned()
}

fn write_hook(repo: &Path, name: &str, body: &str) {
    let hook = repo.join(".git/hooks").join(name);
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, format!("#!/bin/sh\n{body}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// The status entry for `path`, if it has changes.
fn file_status(st: &Value, path: &str) -> Option<(String, String)> {
    st["files"].as_array().unwrap().iter().find_map(|f| {
        (f["path"] == path).then(|| {
            (
                f["index"].as_str().unwrap().to_owned(),
                f["worktree"].as_str().unwrap().to_owned(),
            )
        })
    })
}

fn error_text(e: &Value) -> String {
    e.to_string()
}

#[cfg(unix)]
#[test]
fn write_methods_stage_commit_discard_and_push() {
    let bins = Bins::locate();
    let mut core = Core::start(&bins);
    let repo = core.workspace.clone();
    git_cmd(&repo, &["init", "-b", "main"]);
    git_cmd(&repo, &["config", "user.name", "Test User"]);
    git_cmd(&repo, &["config", "user.email", "test@example.com"]);
    install_git(&mut core, &bins);
    // A provider, so the worktree thread in step 9 can be created (it never runs a turn).
    install_acp(&mut core, &bins);
    let transcript = core.tmp.path().join("idle.jsonl");
    let handshake = [
        json!({"from":"client","message":{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}}),
        json!({"from":"agent","message":{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}}),
        json!({"from":"client","message":{"jsonrpc":"2.0","id":2,"method":"session/new","params":{}}}),
        json!({"from":"agent","message":{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}}),
    ];
    let lines: Vec<String> = handshake.iter().map(Value::to_string).collect();
    std::fs::write(&transcript, format!("{}\n", lines.join("\n"))).unwrap();
    install_agent(&mut core, &bins, &transcript);
    let ws =
        core.call("workspace.open", json!({ "path": repo.to_string_lossy() }))["workspace"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
    let changed = format!("plugin:kumikit.git/changed/{ws}");
    core.call("events.subscribe", json!({ "topic": changed, "after": 0 }));
    let w = |extra: Value| {
        let mut p = json!({ "workspace": ws });
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        p
    };

    // 1. Unborn branch: stage, then unstage with `git rm --cached`.
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    core.call("kumikit.git/stage", w(json!({ "paths": ["a.txt"] })));
    let ev = core.event(&changed, Instant::now() + DEADLINE);
    assert_eq!(ev["kind"], "bus.message", "{ev}");
    assert_eq!(ev["data"]["kind"], "changed", "{ev}");
    assert_eq!(ev["data"]["data"]["action"], "stage", "{ev}");
    let st = core.call("kumikit.git/status", w(json!({})));
    assert_eq!(file_status(&st, "a.txt"), Some(("A".into(), ".".into())));
    core.call("kumikit.git/unstage", w(json!({ "paths": ["a.txt"] })));
    let st = core.call("kumikit.git/status", w(json!({})));
    assert_eq!(file_status(&st, "a.txt"), Some(("?".into(), "?".into())));

    // 2. Commit with a pre-commit hook that passes (hooks run by default).
    write_hook(
        &repo,
        "pre-commit",
        "if [ -f .git/block ]; then echo 'blocked by the pre-commit hook' >&2; exit 1; fi\ntouch .git/hook-ran",
    );
    core.call("kumikit.git/stage", w(json!({ "paths": ["a.txt"] })));
    let c = core.call(
        "kumikit.git/commit",
        w(json!({ "message": "Initial commit\n\nWith a body." })),
    );
    assert!(
        repo.join(".git/hook-ran").exists(),
        "pre-commit did not run"
    );
    assert_eq!(c["commit"], git_out(&repo, &["rev-parse", "HEAD"]), "{c}");
    assert!(
        c["summary"].as_str().unwrap().contains("Initial commit"),
        "{c}"
    );
    assert_eq!(
        git_out(&repo, &["log", "-1", "--format=%B"]),
        "Initial commit\n\nWith a body."
    );

    // 3. Unstage with `git restore --staged` once there is a HEAD.
    std::fs::write(repo.join("a.txt"), "one\ntwo\n").unwrap();
    std::fs::write(repo.join("b.txt"), "bee\n").unwrap();
    core.call(
        "kumikit.git/stage",
        w(json!({ "paths": ["a.txt", "b.txt"] })),
    );
    core.call("kumikit.git/unstage", w(json!({ "paths": ["b.txt"] })));
    let st = core.call("kumikit.git/status", w(json!({})));
    assert_eq!(file_status(&st, "a.txt"), Some(("M".into(), ".".into())));
    assert_eq!(file_status(&st, "b.txt"), Some(("?".into(), "?".into())));

    // 4. A failing hook fails the commit with its output and leaves the index alone.
    std::fs::write(repo.join(".git/block"), "").unwrap();
    let e = core
        .try_call("kumikit.git/commit", w(json!({ "message": "Blocked" })))
        .unwrap_err();
    assert!(
        error_text(&e).contains("blocked by the pre-commit hook"),
        "{e}"
    );
    let st = core.call("kumikit.git/status", w(json!({})));
    assert_eq!(file_status(&st, "a.txt"), Some(("M".into(), ".".into())));

    // 5. `runHooks: false` skips hooks.
    core.call(
        "settings.set",
        json!({ "plugin": "kumikit.git", "values": { "runHooks": false } }),
    );
    core.call("kumikit.git/commit", w(json!({ "message": "Second" })));
    assert_eq!(git_out(&repo, &["log", "-1", "--format=%s"]), "Second");
    core.call(
        "settings.set",
        json!({ "plugin": "kumikit.git", "values": { "runHooks": true } }),
    );
    std::fs::remove_file(repo.join(".git/block")).unwrap();

    // 6. Empty subject refused; amend rewrites the last commit.
    let e = core
        .try_call("kumikit.git/commit", w(json!({ "message": "  \nbody" })))
        .unwrap_err();
    assert!(error_text(&e).contains("subject"), "{e}");
    core.call(
        "kumikit.git/commit",
        w(json!({ "message": "Second, amended", "amend": true })),
    );
    assert_eq!(git_out(&repo, &["rev-list", "--count", "HEAD"]), "2");
    assert_eq!(
        git_out(&repo, &["log", "-1", "--format=%s"]),
        "Second, amended"
    );

    // 7. Discard always asks; declining keeps the files, confirming restores and cleans.
    std::fs::write(repo.join("a.txt"), "changed\n").unwrap();
    let (r, prompts) = core.call_answering(
        "kumikit.git/discard",
        w(json!({ "paths": ["a.txt", "b.txt"] })),
        Some(false),
    );
    let r = r.unwrap();
    assert_eq!(r["confirmed"], false, "{r}");
    assert_eq!(prompts.len(), 1);
    // The whole prompt, as the confirmation dialog shows it: a plain confirm, so no form.
    let mut prompt = prompts[0].clone();
    prompt.as_object_mut().unwrap().remove("id");
    assert_eq!(
        prompt,
        json!({
            "plugin": "kumikit.git",
            "summary": "Discard changes in 2 files?",
            "detail": "Unstaged changes to these files are lost:\n  a.txt\n\
                       These untracked files are deleted:\n  b.txt\n\
                       This cannot be undone.",
        })
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("a.txt")).unwrap(),
        "changed\n"
    );
    assert!(repo.join("b.txt").exists());

    let (r, prompts) = core.call_answering(
        "kumikit.git/discard",
        w(json!({ "paths": ["a.txt", "b.txt"] })),
        Some(true),
    );
    let r = r.unwrap();
    assert_eq!(prompts.len(), 1);
    assert_eq!(r["confirmed"], true, "{r}");
    assert_eq!(
        std::fs::read_to_string(repo.join("a.txt")).unwrap(),
        "one\ntwo\n"
    );
    assert!(!repo.join("b.txt").exists());
    // One file is named in the summary.
    std::fs::write(repo.join("a.txt"), "changed again\n").unwrap();
    let (r, prompts) = core.call_answering(
        "kumikit.git/discard",
        w(json!({ "paths": ["a.txt"] })),
        Some(true),
    );
    assert_eq!(
        r.unwrap(),
        json!({ "confirmed": true, "discarded": ["a.txt"] })
    );
    assert_eq!(prompts[0]["summary"], "Discard changes in a.txt?");
    // Refused before asking: a path outside the checkout, and one with no changes.
    for bad in ["../outside.txt", "a.txt"] {
        let (r, prompts) =
            core.call_answering("kumikit.git/discard", w(json!({ "paths": [bad] })), None);
        assert!(r.is_err() && prompts.is_empty(), "{bad}: {r:?}");
    }
    let e = core
        .try_call("kumikit.git/stage", w(json!({ "paths": ["/etc/hosts"] })))
        .unwrap_err();
    assert!(error_text(&e).contains("relative"), "{e}");

    // 8. Push to a local bare `origin`: sets the upstream, then plain pushes. A failing
    // pre-push hook does not run (writes other than commit keep hooks off).
    let origin = core.tmp.path().join("origin.git");
    git_cmd(
        core.tmp.path(),
        &["init", "--bare", "-b", "main", "origin.git"],
    );
    git_cmd(
        &repo,
        &["remote", "add", "origin", &origin.to_string_lossy()],
    );
    write_hook(&repo, "pre-push", "echo 'pre-push ran' >&2\nexit 1");
    let r = core.call("kumikit.git/remote", w(json!({})));
    assert_eq!(r, json!({ "upstream": null, "ahead": 0, "behind": 0 }));
    let p = core.call("kumikit.git/push", w(json!({})));
    assert_eq!(p["pushed"], true, "{p}");
    assert_eq!(p["upstream"], "origin/main", "{p}");
    assert_eq!(
        git_out(&origin, &["rev-parse", "main"]),
        git_out(&repo, &["rev-parse", "HEAD"])
    );
    let r = core.call("kumikit.git/remote", w(json!({})));
    assert_eq!(
        r,
        json!({ "upstream": "origin/main", "ahead": 0, "behind": 0 })
    );

    std::fs::write(repo.join("c.txt"), "sea\n").unwrap();
    core.call("kumikit.git/stage", w(json!({ "paths": ["c.txt"] })));
    core.call("kumikit.git/commit", w(json!({ "message": "Third" })));
    let r = core.call("kumikit.git/remote", w(json!({})));
    assert_eq!(r["ahead"], 1, "{r}");
    core.call("kumikit.git/push", w(json!({})));
    let r = core.call("kumikit.git/remote", w(json!({})));
    assert_eq!(r["ahead"], 0, "{r}");
    assert_eq!(
        git_out(&origin, &["log", "-1", "--format=%s", "main"]),
        "Third"
    );

    // Every write published on the `changed` topic.
    let mut actions = Vec::new();
    while let Some(i) = core.events.iter().position(|e| e["topic"] == changed) {
        actions.push(core.events.remove(i)["data"]["data"]["action"].clone());
    }
    for a in ["unstage", "commit", "discard", "push"] {
        assert!(actions.contains(&json!(a)), "{a} not in {actions:?}");
    }

    // 9. With `thread`, a worktree thread's methods act in its worktree, not the main
    // checkout (checkout context, kumikit/kumikit#106).
    let wt = core.call(
        "workspace.git.worktreeCreate",
        json!({ "workspace": ws, "branch": "feat-wt" }),
    );
    let wt_path = PathBuf::from(wt["path"].as_str().unwrap());
    let thread = core.call(
        "thread.create",
        json!({ "workspace": ws, "provider": "test.git-agent/agent", "worktreePath": wt["path"] }),
    )["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    std::fs::write(wt_path.join("wt.txt"), "worktree\n").unwrap();
    core.call(
        "kumikit.git/stage",
        w(json!({ "thread": thread, "paths": ["wt.txt"] })),
    );
    let st = core.call("kumikit.git/status", w(json!({ "thread": thread })));
    assert_eq!(st["branch"], "feat-wt", "{st}");
    assert_eq!(file_status(&st, "wt.txt"), Some(("A".into(), ".".into())));
    let main_st = core.call("kumikit.git/status", w(json!({})));
    assert_eq!(main_st["branch"], "main");
    assert_eq!(file_status(&main_st, "wt.txt"), None);
}
