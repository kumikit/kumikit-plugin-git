# kumikit-plugin-git

First-party Git plugins for [Kumikit](https://github.com/kumikit/kumikit):

- **`kumikit.git`** (`git/`): WASM core plugin (`kumikit:tool/plugin@0.1.0`) offering read-only
  MCP tools (`status`, `diff`, `log`, `show`, `branches`) and workspace RPC methods: reads
  (`status`, `diff`, `log`, `remote`) and writes (`stage`, `unstage`, `discard`, `commit`,
  `push`). See [git/README.md](git/README.md).
- **`kumikit.ui-git`** (`ui-git/`): Level 2 sandboxed panel (`inspector.tab` "Changes")
  for the tab thread's checkout (its worktree, for a worktree thread): Staged and Changes
  groups with per-file Stage / Unstage / Discard, a commit box (Ctrl/Cmd+Enter, Amend, a
  counter past 72 characters in the subject), Push with ahead/behind, unified diffs and
  recent commits. It refreshes on `kumikit.git`'s `changed` topic, when the thread's turn
  ends and on focus.

## Build and test

Core plugin:

```sh
cargo test -p kumikit-git
cargo build --target wasm32-wasip2 --release -p kumikit-git
KUMIKIT_DIR=../kumikit cargo test -p kumikit-git-e2e
```

`KUMIKIT_DIR` holds the core and test binaries the e2e tests run: the extracted
`kumikit-test-kit` of the pinned release (what CI's `setup-kumikit` sets), or a built
Kumikit checkout. The tests also need `git` and `sh`.

UI panel:

```sh
cd ui-git
npm ci
npm run check
npm test
KUMIKIT_UI_SDK=../../kumikit/web/sdk npm run build
```
