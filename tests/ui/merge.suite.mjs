// Merge: "Merge <branch> into <current>" second in a branch's menus (panel
// and graph label), then a merge that stopped on conflicts finished in the
// WIP card: per file Use ours / Use theirs / Resolved, the conflict diff with
// a note naming the sides, the message box (kept across WIP polls), Commit
// merge and Abort merge. Fake __TAURI__: every merge command stays pending
// until the probe resolves it; work_status answers from f.status.
export const prodSafe = true;
export const budget = 60000;
export const setup = () => `<script>
(() => {
  const A = 'a'.repeat(40), B = 'b'.repeat(40), C = 'c'.repeat(40);
  const refs = { refs: [[A, 'refs/heads/main'], [A, 'refs/remotes/origin/main'], [C, 'refs/heads/feat'], [B, 'refs/remotes/origin/only']],
                 headRef: 'refs/heads/main', headSha: A };
  const rec = (h, p, t, s) => h + '\\x1f' + p + '\\x1fT\\x1ft@t\\x1f' + t + '\\x1f' + t + '\\x1f\\x1f' + s + '\\x1e\\n';
  const log = rec(C, B, 1700000300, 'feat work') + rec(A, B, 1700000200, 'main work') + rec(B, '', 1700000000, 'root');
  const clean = { files: [], total: 0, inProgress: null };
  const f = window.__fake = { calls: [], args: [], status: clean, clean, pending: {} };
  const later = cmd => () => new Promise(res => { f.pending[cmd] = res; });
  const answers = {
    open_repo: a => ({ path: a.path, name: 'demo', lockKey: a.path }),
    start_history: () => ({ gen: 1, remotes: ['origin'], fingerprint: 'fp', refs }),
    history_page: () => ({ log, more: false, capped: false }),
    repo_fingerprint: () => 'fp',
    branch_tracking: () => [],
    list_stashes: () => [],
    pull_requests: () => ({ repo: null, items: [] }),
    work_status: () => f.status,
    sync_history: () => ({ fingerprintBefore: 'fp', fingerprintAfter: 'fp', refs, log: '', over: false }),
    list_remotes: () => ['origin'],
    stop_history: () => null,
    commit_detail: () => ({ body: 'x', files: [], totalFiles: 0, add: 0, del: 0 }),
    file_diff: () => ({ patch: 'diff --git a/d.txt b/d.txt\\n--- a/d.txt\\n+++ b/d.txt\\n@@ -1 +1 @@\\n-d\\n+feat edit\\n', truncated: false }),
    merge_branch: later('merge_branch'),
    resolve_conflict: later('resolve_conflict'),
    commit_merge: later('commit_merge'),
    abort_merge: later('abort_merge'),
  };
  window.__TAURI__ = { core: { invoke: (cmd, args) => {
    f.calls.push(cmd); f.args.push([cmd, args]);
    const a = answers[cmd];
    return a ? Promise.resolve(a(args || {})) : new Promise(() => {});
  } } };
  localStorage.setItem('lanes.last', JSON.stringify({ path: 'C:/fake/demo', name: 'demo' }));
})();
</script>`;
export const probe = `
run(async () => {
  const f = window.__fake, $ = s => document.querySelector(s), $$ = s => [...document.querySelectorAll(s)];
  const count = c => f.calls.filter(x => x === c).length;
  const last = c => { const a = f.args.filter(([x]) => x === c).pop(); return a && a[1]; };
  const ctx = el => { const r = el.getBoundingClientRect(); el.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, button: 2, clientX: r.left + 5, clientY: r.top + 5 })); };
  const esc = () => document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
  const items = () => $$('#ctxMenu .menu-item');
  const leaf = ref => $('#sideList [data-kind="branch"][data-ref="' + ref + '"]');
  const res = (extra = {}) => ({ ok: true, timedOut: false, cancelled: false, durationMs: 300, exitCode: 0, command: 'git merge', stdout: '', stderr: '', summary: 'done', ...extra });
  const poll = async () => { window.dispatchEvent(new Event('focus')); await wait(150); };   // focus forces a WIP poll
  const file = (path, xy) => ({ path, oldPath: null, staged: '', unstaged: '', conflict: true, unmerged: xy });
  const merging = files => ({ files, total: files.length, inProgress: { kind: 'merge', theirs: 'feat', head: 'c'.repeat(40), message: "Merge branch 'feat'" } });
  await wait(300);

  // 1: the menus. Second item, after "Switch to"; off for the checked-out branch.
  ctx(leaf('refs/heads/feat')); await wait(30);
  ok(items()[0].textContent.startsWith('Switch to feat') && items()[1].textContent === 'Merge feat into main' && !items()[1].disabled,
    'panel: "Merge feat into main" second', items().map(b => b.textContent).join(' | '));
  esc(); await wait(20);
  ctx(leaf('refs/heads/main')); await wait(30);
  const self = items().find(b => b.textContent.startsWith('Merge main'));
  ok(self && self.disabled && self.textContent.includes('Already checked out'), 'the checked-out branch: Merge is off', self && self.textContent);
  esc(); await wait(20);
  ctx(leaf('refs/remotes/origin/only')); await wait(30);
  ok(items()[1].textContent === 'Merge origin/only into main' && !items()[1].disabled, 'a remote branch can be merged', items()[1].textContent);
  esc(); await wait(20);
  const pill = $$('#body .pill').find(p => p.textContent.includes('feat'));
  ctx(pill); await wait(30);
  ok(items()[1] && items()[1].textContent === 'Merge feat into main', 'graph label: Merge second', items().map(b => b.textContent).join(' | '));

  // 2: merging. The backend asks; meanwhile the operation is on.
  items()[1].click(); await wait(30);
  ok(count('merge_branch') === 1 && last('merge_branch').target === 'refs/heads/feat' && last('merge_branch').path === 'C:/fake/demo', 'merge_branch with the full ref', JSON.stringify(last('merge_branch')));
  ok($('#fetchBtn').title === 'Merging…' && $('#headName').textContent === 'main', 'busy: Merging…, the branch name stays', $('#fetchBtn').title);

  // 3: it stopped on conflicts: banner, and the WIP card opens on the merge.
  f.status = merging([file('a.txt', 'UU'), file('d.txt', 'DU'), { path: 'b.txt', oldPath: null, staged: 'M', unstaged: '', conflict: false, unmerged: '' }]);
  f.pending.merge_branch(res({ ok: false, exitCode: 1, summary: 'Merging feat into main stopped: 2 files have conflicts. Resolve them in the WIP row, then commit the merge (or abort it).' }));
  await wait(400);
  ok(!$('#banner').hidden && $('#bannerMsg').textContent.startsWith('Merging feat into main stopped'), 'banner says it stopped');
  ok(!$('.wip-row').hidden && $('.wip-row .wip-label').textContent === '// Merging feat', 'WIP row: // Merging feat', $('.wip-row .wip-label').textContent);
  ok($('.wip-row').classList.contains('sel') && $('#detail .d-subject').textContent === 'Merging feat into main', 'its card is shown', $('#detail .d-subject') && $('#detail .d-subject').textContent);
  const rows = () => $$('#detail .m-conf');
  ok(rows().length === 2 && rows()[0].querySelectorAll('[data-resolve]').length === 3, 'two conflicts, three choices each');
  const acts = rows()[1].querySelectorAll('[data-resolve]');
  ok(acts[0].textContent === 'Use main' && acts[1].textContent === 'Use feat' && acts[2].textContent === 'Resolved', 'choices name the sides', [...acts].map(b => b.textContent).join(','));
  ok(acts[0].title === 'main deleted this file: delete it' && acts[1].title === "Take feat's version of this file", 'tooltips say what each does (DU)', acts[0].title + ' | ' + acts[1].title);
  const msg = $('#mMsg'), commit = $('#mCommit');
  ok(msg.value === "Merge branch 'feat'" && commit.getAttribute('aria-disabled') === 'true' && commit.title === 'Resolve the 2 conflicts first', 'message from MERGE_MSG; Commit off until resolved', commit.title);
  ctx(leaf('refs/heads/feat')); await wait(30);
  ok(items()[1].disabled && items()[1].textContent.includes('Finish the merge in progress first'), 'no second merge meanwhile', items()[1].textContent);
  esc(); await wait(20);
  ok($('#pullBtn').getAttribute('aria-disabled') === 'true' && $('#pullBtn').title === 'Finish the merge in progress first', 'no pull meanwhile', $('#pullBtn').title);

  // 4: the conflict diff: the base against the side that kept the file, and a note.
  rows()[1].querySelector('.fp').click(); await wait(200);
  ok(!$('#diff').hidden && last('file_diff').kind === 'conflict' && last('file_diff').file === 'd.txt', 'conflict diff asked for', JSON.stringify(last('file_diff')));
  ok($('#dfBody .df-sides') && $('#dfBody .df-sides').textContent === 'main deleted this file. Shown: what feat changed since the common base.', 'a note names the sides',
    $('#dfBody .df-sides') && $('#dfBody .df-sides').textContent);
  esc(); await wait(50);

  // 5: typing survives a WIP poll that redraws the card.
  msg.focus(); msg.value = 'Merge feat: done'; msg.setSelectionRange(5, 9); msg.dispatchEvent(new Event('input', { bubbles: true }));
  f.status = merging([file('a.txt', 'UU'), file('d.txt', 'DU'), { path: 'z.txt', oldPath: null, staged: 'A', unstaged: '', conflict: false, unmerged: '' }]);
  await poll();
  const m2 = $('#mMsg');
  ok(m2.value === 'Merge feat: done' && document.activeElement === m2 && m2.selectionStart === 5 && m2.selectionEnd === 9, 'draft, focus and selection kept', m2.value + ' ' + m2.selectionStart);

  // 6: Use main on a.txt; the choices are off while it runs.
  rows()[0].querySelector('[data-resolve="ours"]').click(); await wait(30);
  ok(count('resolve_conflict') === 1 && last('resolve_conflict').file === 'a.txt' && last('resolve_conflict').how === 'ours', 'resolve_conflict(a.txt, ours)', JSON.stringify(last('resolve_conflict')));
  ok($$('#detail [data-resolve]').every(b => b.getAttribute('aria-disabled') === 'true') && $('#mAbort').getAttribute('aria-disabled') === 'true', 'every choice off meanwhile');
  rows()[1].querySelector('[data-resolve="theirs"]').click(); await wait(30);
  ok(count('resolve_conflict') === 1, 'no second operation while one runs');
  f.status = merging([file('d.txt', 'DU')]);
  f.pending.resolve_conflict(res({ summary: 'a.txt: kept the version from main.' }));
  await wait(300);
  ok(rows().length === 1 && $('#mMsg').value === 'Merge feat: done', 'one conflict left; the draft stays');

  // 7: the last one; then Commit needs a message.
  rows()[0].querySelector('[data-resolve="theirs"]').click(); await wait(30);
  f.status = merging([]);
  f.pending.resolve_conflict(res({ summary: 'd.txt: took the version from feat.' }));
  await wait(300);
  ok(!$('.wip-row').hidden && $('#detail .d-subject').textContent === 'Merging feat into main', 'nothing changed but still merging: the row stays');
  ok($('#mCommit').getAttribute('aria-disabled') === 'false' && $('#mCommit').title === 'Commit the merge with this message', 'Commit on', $('#mCommit').title);
  const m3 = $('#mMsg');
  m3.value = '  '; m3.dispatchEvent(new Event('input', { bubbles: true }));
  ok($('#mCommit').getAttribute('aria-disabled') === 'true' && $('#mCommit').title === 'Write a commit message', 'an empty message turns it off');
  $('#mCommit').click(); await wait(30);
  ok(!count('commit_merge'), 'off: no commit');
  m3.value = 'Merge feat: done'; m3.dispatchEvent(new Event('input', { bubbles: true }));
  $('#mCommit').click(); await wait(30);
  ok(count('commit_merge') === 1 && last('commit_merge').message === 'Merge feat: done', 'commit_merge with the message', JSON.stringify(last('commit_merge')));
  ok($('#fetchBtn').title === 'Committing merge…', 'busy: Committing merge…', $('#fetchBtn').title);
  f.status = f.clean;
  f.pending.commit_merge(res({ summary: 'Committed the merge of feat into main (1234567).' }));
  await wait(400);
  ok($('.wip-row').hidden && !$('.wip-row').classList.contains('sel'), 'merged: the WIP row goes away');

  // 8: a merge in progress (started in a terminal) with nothing changed: Abort.
  f.status = merging([]);
  await poll();
  ok(!$('.wip-row').hidden, 'a merge with no changes still shows the row');
  $('.wip-row').click(); await wait(100);
  ok($('#mMsg').value === "Merge branch 'feat'", 'a new merge starts from its own message (the old draft was committed)', $('#mMsg').value);
  $('#mAbort').click(); await wait(30);
  ok(count('abort_merge') === 1 && $('#fetchBtn').title === 'Aborting merge…', 'abort_merge', $('#fetchBtn').title);
  f.status = f.clean;
  f.pending.abort_merge(res({ summary: 'Aborted the merge; main is as it was before.' }));
  await wait(400);
  ok($('.wip-row').hidden, 'aborted: the row goes away');

  // 9: a rebase in progress: no choices (ours and theirs mean other things there), a note instead.
  window.__pwned = false;
  f.status = { files: [file('a.txt', 'UU')], total: 1, inProgress: { kind: 'rebase', theirs: null, head: null, message: '' } };
  await poll();
  $('.wip-row').click(); await wait(100);
  ok($('.wip-row .wip-label').textContent === '// Rebase in progress' && !$('#detail [data-resolve]') && !$('#mCommit'), 'rebase: no choices, no commit box');
  ok($$('#detail .note').some(p => p.textContent.startsWith('A rebase is in progress.')), 'rebase: a note says where to finish it');
  ctx(leaf('refs/heads/feat')); await wait(30);
  ok(items()[1].disabled && items()[1].textContent.includes('Finish the rebase in progress first'), 'no merge during a rebase', items()[1].textContent);
  esc(); await wait(20);
  const diffs = count('file_diff');
  $('#detail .d-file').click(); await wait(150);
  ok(count('file_diff') === diffs && $('#dfBody .df-note').textContent === 'This file has a conflict. Resolve it in your editor or a terminal.', 'rebase conflict: a note, no diff');
  esc(); await wait(50);

  // 10: names from git are text, never markup.
  f.status = { files: [file('x.txt', 'UU')], total: 1, inProgress: { kind: 'merge', theirs: '<img src=x onerror="window.__pwned=true">', head: 'd'.repeat(40), message: '</textarea><b>x</b>' } };
  await poll();
  $('.wip-row').click(); await wait(100);
  ok(!document.querySelector('#detail img, #detail b, .wip-row img') && !window.__pwned && $('#mMsg').value === '</textarea><b>x</b>', 'git text stays text');
});`;
