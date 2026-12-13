import { describe, expect, it } from 'vitest';

import type { FileChange, GitStatus } from '../src/diff';
import {
  actionPaths,
  commitBox,
  commitSummary,
  fileActions,
  groupButtons,
  groupFiles,
  isCommitShortcut,
  pushButton,
  turnEnded,
} from '../src/model';

const file = (path: string, index: string, worktree: string, status: string, origPath?: string): FileChange => ({
  path,
  index,
  worktree,
  status,
  ...(origPath ? { origPath } : {}),
});

const modified = file('src/a.ts', '.', 'M', 'modified');
const stagedAdd = file('new.ts', 'A', '.', 'added');
const both = file('both.ts', 'M', 'M', 'modified');
const untracked = file('notes.txt', '?', '?', 'untracked');
const conflict = file('c.txt', 'U', 'U', 'conflict');
const renamed = file('to.ts', 'R', '.', 'renamed', 'from.ts');

describe('grouping', () => {
  it('splits files into Staged and Changes, a file changed in both places in both', () => {
    const { staged, changes } = groupFiles([modified, stagedAdd, both, untracked, conflict, renamed]);
    expect(staged.map((f) => f.path)).toEqual(['new.ts', 'both.ts', 'to.ts']);
    expect(changes.map((f) => f.path)).toEqual(['src/a.ts', 'both.ts', 'notes.txt', 'c.txt']);
  });

  it('is empty for a clean tree', () => {
    expect(groupFiles([])).toEqual({ staged: [], changes: [] });
  });
});

describe('buttons per state', () => {
  it('offers Unstage for staged files and Stage / Discard for changes; conflicts only Stage', () => {
    expect(fileActions(stagedAdd, 'staged')).toEqual(['unstage']);
    expect(fileActions(modified, 'changes')).toEqual(['stage', 'discard']);
    expect(fileActions(untracked, 'changes')).toEqual(['stage', 'discard']);
    expect(fileActions(conflict, 'changes')).toEqual(['stage']);
  });

  it('unstages both sides of a staged rename', () => {
    expect(actionPaths(renamed, 'unstage')).toEqual(['to.ts', 'from.ts']);
    expect(actionPaths(renamed, 'stage')).toEqual(['to.ts']);
    expect(actionPaths(modified, 'discard')).toEqual(['src/a.ts']);
  });

  it('shows Stage all / Unstage all without a selection, never Discard all', () => {
    expect(groupButtons('changes', [modified, untracked], new Set())).toEqual([
      { action: 'stage', label: 'Stage all', paths: ['src/a.ts', 'notes.txt'] },
    ]);
    expect(groupButtons('staged', [stagedAdd, renamed], new Set())).toEqual([
      { action: 'unstage', label: 'Unstage all', paths: ['new.ts', 'to.ts', 'from.ts'] },
    ]);
    expect(groupButtons('changes', [], new Set())).toEqual([]);
  });

  it('acts on the checked files when any are checked', () => {
    const changes = [modified, untracked, conflict];
    expect(groupButtons('changes', changes, new Set(['notes.txt', 'c.txt']))).toEqual([
      { action: 'stage', label: 'Stage (2)', paths: ['notes.txt', 'c.txt'] },
      { action: 'discard', label: 'Discard (1)', paths: ['notes.txt'] },
    ]);
    expect(groupButtons('changes', changes, new Set(['c.txt']))).toEqual([
      { action: 'stage', label: 'Stage (1)', paths: ['c.txt'] },
    ]);
    expect(groupButtons('staged', [stagedAdd, both], new Set(['both.ts']))).toEqual([
      { action: 'unstage', label: 'Unstage (1)', paths: ['both.ts'] },
    ]);
  });
});

describe('commit box', () => {
  it('needs staged files and a subject', () => {
    expect(commitBox('Fix it', 1, false, false)).toMatchObject({ canCommit: true, reason: null, subject: 'Fix it' });
    expect(commitBox('Fix it', 0, false, false)).toMatchObject({ canCommit: false, reason: 'Stage changes to commit' });
    expect(commitBox('', 2, false, false)).toMatchObject({ canCommit: false, reason: 'Write a commit message' });
    expect(commitBox('   \nbody only', 2, false, false).canCommit).toBe(false);
    expect(commitBox('Fix it', 2, false, true)).toMatchObject({ canCommit: false, reason: 'Working…' });
  });

  it('lets Amend reword without staged files', () => {
    expect(commitBox('Reworded', 0, true, false).canCommit).toBe(true);
    expect(commitBox('', 0, true, false).canCommit).toBe(false);
  });

  it('counts only the first line and shows the counter past 72 characters', () => {
    const at = 'x'.repeat(72);
    expect(commitBox(`${at}\n${'y'.repeat(200)}`, 1, false, false)).toMatchObject({ length: 72, counter: null });
    const over = commitBox(`${'x'.repeat(78)}\nbody`, 1, false, false);
    expect(over).toMatchObject({ length: 78, counter: '78/72', canCommit: true });
    // Characters, not UTF-16 units.
    expect(commitBox('é'.repeat(72) + '😀', 1, false, false).counter).toBe('73/72');
  });

  it('commits on Ctrl+Enter or Cmd+Enter, never during IME composition', () => {
    const k = (o: Partial<KeyboardEvent>) => ({ key: 'Enter', ctrlKey: false, metaKey: false, isComposing: false, keyCode: 13, ...o });
    expect(isCommitShortcut(k({ ctrlKey: true }))).toBe(true);
    expect(isCommitShortcut(k({ metaKey: true }))).toBe(true);
    expect(isCommitShortcut(k({}))).toBe(false);
    expect(isCommitShortcut(k({ ctrlKey: true, isComposing: true }))).toBe(false);
    expect(isCommitShortcut(k({ ctrlKey: true, keyCode: 229 }))).toBe(false);
    expect(isCommitShortcut(k({ ctrlKey: true, key: 'a' }))).toBe(false);
  });

  it('summarises a commit', () => {
    expect(commitSummary({ commit: 'abcdef0123', summary: '[main abcdef0] Fix it' })).toBe('[main abcdef0] Fix it');
    expect(commitSummary({ commit: 'abcdef0123', summary: '' })).toBe('Committed abcdef0');
  });
});

describe('push button', () => {
  const st = (o: Partial<GitStatus>): GitStatus => ({ branch: 'main', oid: 'abc', ahead: 0, behind: 0, files: [], ...o });

  it('publishes a branch without upstream', () => {
    expect(pushButton(st({}), { upstream: null, ahead: 0, behind: 0 }, false)).toEqual({
      label: 'Publish branch',
      disabled: false,
      title: 'Push main to origin and track it',
    });
  });

  it('shows ahead/behind and is enabled only with commits to push', () => {
    expect(pushButton(st({}), { upstream: 'origin/main', ahead: 2, behind: 1 }, false)).toEqual({
      label: 'Push ↑2 ↓1',
      disabled: false,
      title: 'Push 2 commits to origin/main',
    });
    expect(pushButton(st({}), { upstream: 'origin/main', ahead: 0, behind: 3 }, false)).toMatchObject({
      label: 'Push ↑0 ↓3',
      disabled: true,
    });
    expect(pushButton(st({}), { upstream: 'origin/main', ahead: 1, behind: 0 }, true).disabled).toBe(true);
  });

  it('is disabled while loading, detached or before the first commit', () => {
    const r = { upstream: null, ahead: 0, behind: 0 };
    expect(pushButton(null, r, false).disabled).toBe(true);
    expect(pushButton(st({}), null, false).disabled).toBe(true);
    expect(pushButton(st({ branch: '(detached)' }), r, false)).toMatchObject({ disabled: true, title: 'Check out a branch to push' });
    expect(pushButton(st({ oid: '(initial)' }), r, false)).toMatchObject({ disabled: true, title: 'Commit before pushing' });
  });
});

describe('refresh on turn end', () => {
  it('fires when a running or waiting turn ends, not on the first view or while running', () => {
    expect(turnEnded(undefined, 'idle')).toBe(false);
    expect(turnEnded('idle', 'running')).toBe(false);
    expect(turnEnded('running', 'awaiting_approval')).toBe(false);
    expect(turnEnded('running', 'idle')).toBe(true);
    expect(turnEnded('awaiting_approval', 'failed')).toBe(true);
    expect(turnEnded('running', 'limited')).toBe(true);
    expect(turnEnded('idle', 'idle')).toBe(false);
  });
});
