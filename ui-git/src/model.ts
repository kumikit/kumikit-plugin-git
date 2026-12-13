/** Pure rules of the Changes panel: grouping, per-file and group actions, the commit box,
 * the push button and when to refresh. The DOM code in `panel.ts` only renders these. */

import type { FileChange, GitStatus } from './diff';

/** `kumikit.git/remote`. */
export interface RemoteState {
  upstream: string | null;
  ahead: number;
  behind: number;
}

export type GroupId = 'staged' | 'changes';
export type FileAction = 'stage' | 'unstage' | 'discard';

/** Git's longest conventional subject line. */
export const SUBJECT_LIMIT = 72;

const unchanged = (c: string) => c === '.' || c === ' ';

/** Whether the file has changes in the index (shown under Staged). */
export function isStaged(f: FileChange): boolean {
  return f.status !== 'conflict' && f.index !== '?' && !unchanged(f.index);
}

/** Whether the file has changes in the working tree, untracked or unmerged (shown under
 * Changes). */
export function hasWorktreeChanges(f: FileChange): boolean {
  return f.status === 'conflict' || f.worktree === '?' || !unchanged(f.worktree);
}

/** Splits the status into the Staged and Changes groups; a file changed in both the
 * index and the working tree is in both, as in `git status`. */
export function groupFiles(files: readonly FileChange[]): { staged: FileChange[]; changes: FileChange[] } {
  return {
    staged: files.filter(isStaged),
    changes: files.filter(hasWorktreeChanges),
  };
}

/** The buttons a file has in a group. Conflicts can only be staged (marking them
 * resolved): `git restore` refuses unmerged paths. */
export function fileActions(f: FileChange, group: GroupId): FileAction[] {
  if (group === 'staged') return ['unstage'];
  return f.status === 'conflict' ? ['stage'] : ['stage', 'discard'];
}

/** The paths an action sends for a file: unstaging a staged rename also restores its old
 * path, so the index does not keep a half rename. */
export function actionPaths(f: FileChange, action: FileAction): string[] {
  if (action === 'unstage' && f.origPath) return [f.path, f.origPath];
  return [f.path];
}

/** A group header button. */
export interface GroupButton {
  action: FileAction;
  label: string;
  paths: string[];
}

/** The header buttons of a group: for the checked files when any are checked (`Stage (2)`), otherwise
 * Stage all / Unstage all. Discard is never offered for all files at once. */
export function groupButtons(group: GroupId, files: readonly FileChange[], checked: ReadonlySet<string>): GroupButton[] {
  if (files.length === 0) return [];
  const picked = files.filter((f) => checked.has(f.path));
  const paths = (list: readonly FileChange[], action: FileAction) => [...new Set(list.flatMap((f) => actionPaths(f, action)))];
  if (group === 'staged') {
    return picked.length > 0
      ? [{ action: 'unstage', label: `Unstage (${picked.length})`, paths: paths(picked, 'unstage') }]
      : [{ action: 'unstage', label: 'Unstage all', paths: paths(files, 'unstage') }];
  }
  if (picked.length === 0) return [{ action: 'stage', label: 'Stage all', paths: paths(files, 'stage') }];
  const out: GroupButton[] = [{ action: 'stage', label: `Stage (${picked.length})`, paths: paths(picked, 'stage') }];
  const discardable = picked.filter((f) => fileActions(f, 'changes').includes('discard'));
  if (discardable.length > 0) {
    out.push({ action: 'discard', label: `Discard (${discardable.length})`, paths: paths(discardable, 'discard') });
  }
  return out;
}

/** The commit box's derived state. */
export interface CommitBox {
  subject: string;
  /** Length of the subject line. */
  length: number;
  /** The counter text, shown only past the limit (`78/72`). */
  counter: string | null;
  /** Whether Commit is enabled, and if not, why. */
  canCommit: boolean;
  reason: string | null;
}

/** Commit box rules: the first line is the subject; Commit needs a subject and staged
 * files (or Amend, which may only reword), and nothing in flight. */
export function commitBox(message: string, stagedCount: number, amend: boolean, busy: boolean): CommitBox {
  const subject = message.split('\n', 1)[0] ?? '';
  const length = [...subject].length;
  const counter = length > SUBJECT_LIMIT ? `${length}/${SUBJECT_LIMIT}` : null;
  let reason: string | null = null;
  if (busy) reason = 'Working…';
  else if (stagedCount === 0 && !amend) reason = 'Stage changes to commit';
  else if (subject.trim() === '') reason = 'Write a commit message';
  return { subject, length, counter, canCommit: reason === null, reason };
}

/** Whether a key event in the commit box is the commit shortcut (Ctrl+Enter, or Cmd+Enter
 * on macOS). IME composition never commits. */
export function isCommitShortcut(e: Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'metaKey' | 'isComposing' | 'keyCode'>): boolean {
  if (e.isComposing || e.keyCode === 229) return false;
  return e.key === 'Enter' && (e.ctrlKey || e.metaKey);
}

/** The push button's derived state. */
export interface PushButton {
  label: string;
  disabled: boolean;
  title: string;
}

/** Push button rules: Publish a branch without upstream, Push with ahead/behind counts
 * otherwise; disabled without a branch or commits, while busy, or with nothing to push. */
export function pushButton(status: GitStatus | null, remote: RemoteState | null, busy: boolean): PushButton {
  const counts = remote && remote.upstream ? ` ↑${remote.ahead} ↓${remote.behind}` : '';
  const label = remote && !remote.upstream ? 'Publish branch' : `Push${counts}`;
  const branch = status?.branch ?? null;
  let title: string;
  let disabled = busy;
  if (!status || !remote) {
    title = 'Loading…';
    disabled = true;
  } else if (!branch || branch === '(detached)') {
    title = 'Check out a branch to push';
    disabled = true;
  } else if (!status.oid || status.oid === '(initial)') {
    title = 'Commit before pushing';
    disabled = true;
  } else if (!remote.upstream) {
    title = `Push ${branch} to origin and track it`;
  } else if (remote.ahead === 0) {
    title = `Nothing to push to ${remote.upstream}`;
    disabled = true;
  } else {
    title = `Push ${remote.ahead} commit${remote.ahead === 1 ? '' : 's'} to ${remote.upstream}`;
  }
  return { label, disabled, title };
}

/** Statuses during which a turn is in progress. */
const IN_TURN = new Set(['running', 'awaiting_approval']);

/** Whether a thread's status change means a turn just ended (the agent may have
 * changed files). */
export function turnEnded(prev: string | undefined, next: string): boolean {
  return prev !== undefined && IN_TURN.has(prev) && !IN_TURN.has(next);
}

/** The line shown after a commit: git's summary, or the short hash. */
export function commitSummary(res: { commit: string; summary?: string }): string {
  return res.summary && res.summary.length > 0 ? res.summary : `Committed ${res.commit.slice(0, 7)}`;
}
