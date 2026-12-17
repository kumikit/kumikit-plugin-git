# Git (`kumikit.git`)

Read-only Git tools (`status`, `diff`, `log`, `show`, `branches`) exposed through
Kumikit's MCP tool gateway, plus workspace RPC methods for the `kumikit.ui-git` Changes
panel. Agents get no write tools: they have their own shell and edit tools.

## Workspace methods

Every method is workspace-scoped and accepts an optional `thread`: for a thread in a
linked worktree, the kernel runs the method in that worktree (checkout context).

| Method | Params | Runs | Result |
|---|---|---|---|
| `status` | | `git status --porcelain=v2 -z --branch` | branch, upstream, ahead/behind, files |
| `diff` | `path?`, `staged?` | `git diff [--cached] -- <path>` | `{ diff }` |
| `log` | `count?`, `path?` | `git log -z -n <count>` | `{ commits }` |
| `remote` | | `git rev-list --count --left-right @{u}...HEAD` | `{ upstream, ahead, behind }` (`upstream: null` without one) |
| `stage` | `paths` | `git add -- <paths>` | `{ paths }` |
| `unstage` | `paths` | `git restore --staged -- <paths>` (`git rm --cached` before the first commit) | `{ paths }` |
| `discard` | `paths` | asks the user first, then `git restore --worktree -- <tracked>` and `git clean -f -d -- <untracked>` | `{ confirmed, discarded }` |
| `commit` | `message`, `amend?` | `git commit -F -` with the message on stdin | `{ commit, summary }`; a failing hook's output is the error |
| `push` | | `git push`, or `git push --set-upstream origin HEAD:refs/heads/<branch>` without an upstream; never `--force` | `{ pushed, upstream, output }` |

- `discard` always asks with `events.ask` (a plain confirmation, no form), listing the files; declining returns
  `confirmed: false` and changes nothing. A path without unstaged changes is refused.
- `commit` refuses a message whose first line (the subject) is blank.
- After each write the plugin publishes on `plugin:kumikit.git/changed` for the workspace
  (a `bus.message` of kind `changed`, data `{ action }`, not retained), so open panels
  refresh.

## Settings

| Setting | Default | Meaning |
|---|---|---|
| `runHooks` | `true` | Run the repository's hooks on `commit`, as `git commit` does in a terminal. |

## Security

- Every `git` invocation runs with `-c core.fsmonitor=false --no-pager`,
  `GIT_TERMINAL_PROMPT=0` and `GIT_OPTIONAL_LOCKS=0`. Reads add `-c core.hooksPath=`,
  `--no-ext-diff` and `--no-textconv`, so repository configuration cannot launch hooks,
  fsmonitor, or external diff/textconv helpers.
- Writes keep hooks off (`-c core.hooksPath=`), except `commit` while `runHooks` is on.
  They use `--literal-pathspecs` and pass paths after `--`; absolute paths and paths with
  a `..` component are refused.
- `push` never forces. Prompts are off, so a remote that needs credentials fails with a
  readable error instead of waiting: use a credential helper or an SSH key that works
  without a prompt.
