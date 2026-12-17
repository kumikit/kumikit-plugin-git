// Sandboxed Changes panel (`kumikit.ui-git`): shows the tab thread's checkout (the bridge
// adds the tab's `thread` to every `kumikit.git/*` call, so a worktree thread shows and
// changes its worktree), with Staged and Changes groups, per-file Stage / Unstage /
// Discard, a commit box and Push. Text is rendered with textContent only. It refreshes on
// mount, on Refresh, on a `bus.message` of `plugin:kumikit.git/changed/<workspace>` (not
// retained, so subscribing alone never refreshes), when the tab thread's turn ends and when
// the panel gets focus (never on a timer).
import { connectPanel, PanelError } from '@kumikit/ui-sdk/panel';

import { formatBranch, parseUnifiedDiff, statusBadge, type Commit, type FileChange, type GitStatus } from './diff';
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
  type FileAction,
  type GroupId,
  type RemoteState,
} from './model';

const $ = (id: string) => document.getElementById(id)!;
const branchEl = $('branch');
const refreshBtn = $('refresh') as HTMLButtonElement;
const pushBtn = $('push') as HTMLButtonElement;
const pushErrorEl = $('push-error');
const messageEl = $('message') as HTMLTextAreaElement;
const amendEl = $('amend') as HTMLInputElement;
const counterEl = $('counter');
const commitBtn = $('commit') as HTMLButtonElement;
const commitStatusEl = $('commit-status');
const actionErrorEl = $('action-error');
const lists: Record<GroupId, { list: HTMLElement; title: HTMLElement; buttons: HTMLElement; section: HTMLElement }> = {
  staged: { list: $('staged'), title: $('staged-title'), buttons: $('staged-actions'), section: $('staged-section') },
  changes: { list: $('changes'), title: $('changes-title'), buttons: $('changes-actions'), section: $('changes-section') },
};
const diffTitleEl = $('diff-title');
const diffEl = $('diff');
const commitsEl = $('commits');

const ACTION_LABEL: Record<FileAction, string> = { stage: 'Stage', unstage: 'Unstage', discard: 'Discard' };

function clear(el: Element): void {
  while (el.firstChild) el.removeChild(el.firstChild);
}

function emptyItem(el: Element, text: string, cls = 'empty'): void {
  clear(el);
  const node = document.createElement(el.tagName === 'UL' ? 'li' : 'p');
  node.className = cls;
  node.textContent = text;
  el.appendChild(node);
}

function showMessage(el: HTMLElement, text: string | null, tone: 'error' | 'info' = 'error'): void {
  el.textContent = text ?? '';
  el.className = `message message-${tone}`;
  el.hidden = !text;
}

const errorText = (e: unknown) => (e instanceof PanelError ? e.message : String(e));

const ctx = await connectPanel();
const call = <T>(method: string, params: Record<string, unknown> = {}) =>
  ctx.connection.call(`kumikit.git/${method}`, params) as Promise<T>;

let status: GitStatus | null = null;
let remote: RemoteState | null = null;
let commits: Commit[] = [];
let selected: { group: GroupId; path: string } | null = null;
const checked: Record<GroupId, Set<string>> = { staged: new Set(), changes: new Set() };
let busy = false;
let prefilled: string | null = null;

// ---- diff ----

async function showDiff(): Promise<void> {
  const file = selected && status?.files.find((f) => f.path === selected!.path);
  if (!selected || !file) {
    diffTitleEl.textContent = 'Diff';
    emptyItem(diffEl, 'Select a changed file to inspect its diff.');
    return;
  }
  const staged = selected.group === 'staged';
  diffTitleEl.textContent = `Diff — ${file.path}${staged ? ' (staged)' : ''}`;
  if (!staged && file.status === 'untracked') {
    emptyItem(diffEl, 'Untracked file (no git diff yet).');
    return;
  }
  try {
    const res = await call<{ diff: string }>('diff', { path: file.path, staged });
    const lines = parseUnifiedDiff(res.diff);
    if (lines.length === 0) {
      emptyItem(diffEl, 'No textual diff.');
      return;
    }
    clear(diffEl);
    for (const line of lines) {
      const p = document.createElement('p');
      p.className = `diff-line diff-${line.kind}`;
      p.textContent = line.text || ' ';
      diffEl.appendChild(p);
    }
  } catch (e) {
    emptyItem(diffEl, errorText(e), 'error');
  }
}

// ---- actions ----

async function act(action: FileAction, paths: string[]): Promise<void> {
  if (busy || paths.length === 0) return;
  setBusy(true);
  showMessage(actionErrorEl, null);
  try {
    // `discard` asks the user in a core confirmation dialog; declining changes nothing.
    await call(action, { paths });
    for (const p of paths) {
      checked.staged.delete(p);
      checked.changes.delete(p);
    }
  } catch (e) {
    if (!(e instanceof PanelError && e.code === 'cancelled')) showMessage(actionErrorEl, errorText(e));
  } finally {
    setBusy(false);
    await refresh();
  }
}

async function commit(): Promise<void> {
  const staged = status ? groupFiles(status.files).staged.length : 0;
  if (!commitBox(messageEl.value, staged, amendEl.checked, busy).canCommit) return;
  setBusy(true);
  showMessage(commitStatusEl, null);
  try {
    const res = await call<{ commit: string; summary?: string }>('commit', {
      message: messageEl.value,
      amend: amendEl.checked,
    });
    messageEl.value = '';
    amendEl.checked = false;
    prefilled = null;
    showMessage(commitStatusEl, commitSummary(res), 'info');
  } catch (e) {
    // A failing hook's output is the error text; keep the message so it can be fixed.
    showMessage(commitStatusEl, errorText(e));
  } finally {
    setBusy(false);
    await refresh();
  }
}

async function push(): Promise<void> {
  if (pushButton(status, remote, busy).disabled) return;
  setBusy(true);
  showMessage(pushErrorEl, null);
  try {
    await call('push');
  } catch (e) {
    showMessage(pushErrorEl, errorText(e));
  } finally {
    setBusy(false);
    await refresh();
  }
}

// ---- rendering ----

function setBusy(b: boolean): void {
  busy = b;
  document.body.toggleAttribute('data-busy', b);
  renderControls();
  for (const btn of document.querySelectorAll<HTMLButtonElement>('.action-btn')) btn.disabled = b;
}

function renderControls(): void {
  const staged = status ? groupFiles(status.files).staged.length : 0;
  const box = commitBox(messageEl.value, staged, amendEl.checked, busy);
  commitBtn.disabled = !box.canCommit;
  commitBtn.title = box.reason ?? (amendEl.checked ? 'Amend the last commit (Ctrl+Enter)' : 'Commit staged changes (Ctrl+Enter)');
  commitBtn.textContent = amendEl.checked ? 'Amend' : 'Commit';
  counterEl.textContent = box.counter ?? '';
  counterEl.hidden = box.counter === null;

  const p = pushButton(status, remote, busy);
  pushBtn.textContent = p.label;
  pushBtn.disabled = p.disabled;
  pushBtn.title = p.title;
  refreshBtn.disabled = busy;
}

function actionButton(label: string, action: FileAction, paths: string[], cls: string): HTMLButtonElement {
  const b = document.createElement('button');
  b.type = 'button';
  b.className = `btn action-btn ${cls}`;
  b.textContent = label;
  b.dataset.action = action;
  b.disabled = busy;
  b.addEventListener('click', () => void act(action, paths));
  return b;
}

function renderGroup(group: GroupId, files: FileChange[]): void {
  const { list, title, buttons, section } = lists[group];
  title.textContent = `${group === 'staged' ? 'Staged' : 'Changes'} (${files.length})`;
  section.hidden = group === 'staged' && files.length === 0;
  const present = new Set(files.map((f) => f.path));
  for (const p of [...checked[group]]) if (!present.has(p)) checked[group].delete(p);

  clear(buttons);
  for (const g of groupButtons(group, files, checked[group])) {
    buttons.appendChild(actionButton(g.label, g.action, g.paths, g.action === 'discard' ? 'btn-danger' : ''));
  }

  if (files.length === 0) {
    emptyItem(list, group === 'staged' ? 'Nothing staged.' : 'No changes.');
    return;
  }
  clear(list);
  for (const f of files) {
    const li = document.createElement('li');
    li.className = 'file-row';

    const box = document.createElement('input');
    box.type = 'checkbox';
    box.className = 'file-check';
    box.checked = checked[group].has(f.path);
    box.setAttribute('aria-label', `Select ${f.path}`);
    box.addEventListener('change', () => {
      if (box.checked) checked[group].add(f.path);
      else checked[group].delete(f.path);
      render();
    });

    const btn = document.createElement('button');
    btn.type = 'button';
    btn.className = 'file-btn';
    btn.setAttribute('aria-selected', String(selected?.group === group && selected.path === f.path));
    const badge = document.createElement('span');
    const letter = group === 'staged' ? f.index : statusBadge(f);
    badge.className = `badge badge-${f.status}`;
    badge.textContent = letter;
    const pathSpan = document.createElement('span');
    pathSpan.className = 'path';
    pathSpan.textContent = f.origPath ? `${f.origPath} -> ${f.path}` : f.path;
    pathSpan.title = f.path;
    btn.append(badge, pathSpan);
    btn.addEventListener('click', () => {
      selected = { group, path: f.path };
      render();
      void showDiff();
    });

    const actions = document.createElement('span');
    actions.className = 'file-actions';
    for (const a of fileActions(f, group)) {
      actions.appendChild(actionButton(ACTION_LABEL[a], a, actionPaths(f, a), a === 'discard' ? 'btn-danger' : ''));
    }
    li.append(box, btn, actions);
    list.appendChild(li);
  }
}

function render(): void {
  if (!status) return;
  const { staged, changes } = groupFiles(status.files);
  if (selected && !(selected.group === 'staged' ? staged : changes).some((f) => f.path === selected!.path)) {
    selected = null;
  }
  if (!selected) {
    const first = changes[0] ?? staged[0];
    if (first) selected = { group: changes[0] ? 'changes' : 'staged', path: first.path };
  }
  branchEl.textContent = formatBranch(status);
  renderGroup('staged', staged);
  renderGroup('changes', changes);
  renderControls();
}

function renderCommits(): void {
  if (commits.length === 0) {
    emptyItem(commitsEl, 'No commits yet.');
    return;
  }
  clear(commitsEl);
  for (const c of commits) {
    const li = document.createElement('li');
    li.className = 'commit-row';
    const hash = document.createElement('span');
    hash.className = 'commit-hash';
    hash.textContent = c.shortHash;
    const subj = document.createElement('span');
    subj.className = 'commit-subject';
    subj.textContent = c.subject;
    const author = document.createElement('span');
    author.className = 'commit-author';
    author.textContent = c.author;
    li.append(hash, subj, author);
    commitsEl.appendChild(li);
  }
}

// ---- refresh ----

let loading = false;
let again = false;

/** Reloads status, remote and log; a refresh asked for while one runs runs once after. */
async function refresh(): Promise<void> {
  if (loading) {
    again = true;
    return;
  }
  loading = true;
  try {
    do {
      again = false;
      try {
        const [st, rem, log] = await Promise.all([
          call<GitStatus>('status'),
          call<RemoteState>('remote'),
          call<{ commits: Commit[] }>('log', { count: 20 }),
        ]);
        status = st;
        remote = rem;
        commits = log.commits;
        render();
        renderCommits();
        await showDiff();
      } catch (e) {
        status = null;
        remote = null;
        branchEl.textContent = 'Unavailable';
        emptyItem(lists.changes.list, errorText(e), 'error');
        clear(lists.staged.list);
        emptyItem(diffEl, '');
        emptyItem(commitsEl, '');
        renderControls();
      }
    } while (again);
  } finally {
    loading = false;
    document.body.dataset.ready = '1';
  }
}

// ---- wiring ----

refreshBtn.addEventListener('click', () => void refresh());
pushBtn.addEventListener('click', () => void push());
commitBtn.addEventListener('click', () => void commit());
messageEl.addEventListener('input', () => {
  showMessage(commitStatusEl, null);
  renderControls();
});
messageEl.addEventListener('keydown', (e) => {
  if (isCommitShortcut(e)) {
    e.preventDefault();
    void commit();
  }
});
amendEl.addEventListener('change', () => {
  // Amend starts from the last commit's subject when the box is empty.
  if (amendEl.checked && messageEl.value.trim() === '' && commits[0]) {
    messageEl.value = commits[0].subject;
    prefilled = messageEl.value;
  } else if (!amendEl.checked && prefilled !== null && messageEl.value === prefilled) {
    messageEl.value = '';
    prefilled = null;
  }
  renderControls();
});
window.addEventListener('focus', () => void refresh());

const address = ctx.address;
if (address?.workspace) {
  void ctx.connection.subscribe(`plugin:kumikit.git/changed/${address.workspace}`, 0, () => void refresh());
  if (address.thread) {
    let last: string | undefined;
    void ctx.threads.watch({ connection: address.connection, workspace: address.workspace, thread: address.thread }, (view) => {
      if (turnEnded(last, view.status)) void refresh();
      last = view.status;
    });
  }
}

renderControls();
await refresh();
