// Graph labels in desktop mode take their kind from the full ref name, not
// from the remote list: a ref under refs/remotes/ of a remote that is not
// configured (fetched there by hand) is a remote label with the cloud, as the
// panel lists it; a local branch named origin/foo stays local; a "," in a
// branch name is one label. The same holds after a sync. Fake __TAURI__ with
// only origin configured.
export const prodSafe = true;
export const budget = 30000;
export const setup = () => `<script>
(() => {
  const h = n => String(n).repeat(40);
  const rec = (n, p, t) => h(n) + '\\x1f' + (p ? h(p) : '') + '\\x1fT\\x1ft@t\\x1f' + t + '\\x1f' + t + '\\x1f\\x1fc' + n + '\\x1e';
  const log = rec(1, 2, 1700000500) + rec(2, 3, 1700000400) + rec(3, 4, 1700000300) + rec(4, 5, 1700000200) + rec(5, 0, 1700000100);
  const f = window.__fake = { calls: [], fp: 'fp1', refs: { refs: [
    [h(1), 'refs/heads/main'], [h(1), 'refs/remotes/origin/main'], [h(2), 'refs/remotes/stray/x'],
    [h(3), 'refs/heads/origin/foo'], [h(4), 'refs/heads/a,b'], [h(5), 'refs/remotes/origin/feat'],
  ], headRef: 'refs/heads/main', headSha: h(1) } };
  const answers = {
    open_repo: a => ({ path: a.path, name: 'demo', lockKey: a.path }),
    start_history: () => ({ gen: 1, remotes: ['origin'], fingerprint: f.fp, refs: f.refs }),
    history_page: () => ({ log, more: false, capped: false }),
    repo_fingerprint: () => f.fp,
    sync_history: () => ({ fingerprintBefore: f.fp, fingerprintAfter: f.fp, refs: f.refs, log: '', over: false }),
    branch_tracking: () => [],
    list_stashes: () => [],
    pull_requests: () => ({ repo: null, items: [] }),
    work_status: () => ({ files: [], total: 0 }),
    list_remotes: () => ['origin'],
    stop_history: () => null,
    commit_detail: () => ({ body: 'x', files: [], totalFiles: 0, add: 0, del: 0 }),
  };
  window.__TAURI__ = { core: { invoke: (cmd, args) => {
    f.calls.push(cmd);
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
  const pills = () => $$('#body .row .pill');
  const pill = name => pills().find(p => p.querySelector('.name').textContent === name);
  const desc = p => p ? p.title + ' | ' + p.querySelector('.ic').innerHTML.length : 'missing; labels: ' + pills().map(p => p.querySelector('.name').textContent).join(', ');
  const cloud = $('[data-key="R"] > .sb-row .sb-ic').innerHTML, laptop = $('[data-key="L"] > .sb-row .sb-ic').innerHTML;
  const icons = p => p.querySelector('.ic').innerHTML;
  ok(cloud && laptop && cloud !== laptop, 'the panel icons are there to compare with');

  let p = pill('x');
  ok(p && p.title === 'stray/x' && icons(p) === cloud, 'a ref of a remote that is not configured is a remote label', desc(p));
  p = pill('origin/foo');
  ok(p && p.title === 'Local origin/foo' && icons(p) === laptop, 'a local branch named origin/foo stays local', desc(p));
  p = pill('a,b');
  ok(p && p.title === 'Local a,b' && icons(p) === laptop, 'a branch with "," in its name is one label', desc(p));
  p = pill('feat');
  ok(p && p.title === 'origin/feat' && icons(p) === cloud, 'a branch on origin', desc(p));
  p = pill('main');
  ok(p && p.title === 'HEAD, Local main, origin/main' && icons(p) === laptop + cloud, 'main and origin/main share one label', desc(p));
  ok(!!$('[data-key="R:stray"] .sb-leaf[data-key="refs/remotes/stray/x"]'), 'the panel lists it under Remote › stray');
  ok(!!$('[data-key="L"] .sb-leaf[data-key="refs/heads/origin/foo"]') && !$('[data-key="R"] .sb-leaf[data-key="refs/heads/origin/foo"]'),
    'the panel lists origin/foo as local');

  // A sync: origin/foo is deleted and stray gets another branch on that commit.
  const sh = count('start_history'), sy = count('sync_history');
  f.refs = { ...f.refs, refs: f.refs.refs.filter(([, n]) => n !== 'refs/heads/origin/foo').concat([['3'.repeat(40), 'refs/remotes/stray/z']]) };
  f.fp = 'fp2';
  await wait(4500);
  ok(count('sync_history') > sy && count('start_history') === sh, 'synced, not reloaded', (count('sync_history') - sy) + ' / ' + (count('start_history') - sh));
  p = pill('z');
  ok(p && p.title === 'stray/z' && icons(p) === cloud && !pill('origin/foo'), 'after the sync it is a remote label too', desc(p));
  ok(!!$('[data-key="R:stray"] .sb-leaf[data-key="refs/remotes/stray/z"]'), 'and the panel lists it under Remote › stray');
});`;
