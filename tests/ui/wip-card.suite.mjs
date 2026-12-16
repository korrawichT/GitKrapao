// The WIP card stays through a sync: a sync reloads the stash list, whose
// refreshCard once took the WIP card for a pull request it could not find
// and emptied the detail panel. Fake __TAURI__; the poll sees a new
// fingerprint and syncs.
export const prodSafe = true;
export const budget = 30000;
export const setup = () => `<script>
(() => {
  const A = 'a'.repeat(40), B = 'b'.repeat(40);
  const refs = { refs: [[A, 'refs/heads/main']], headRef: 'refs/heads/main', headSha: A };
  const log = A + '\\x1f' + B + '\\x1fT\\x1ft@t\\x1f1700000100\\x1f1700000100\\x1f\\x1ftwo\\x1e\\n'
            + B + '\\x1f\\x1fT\\x1ft@t\\x1f1700000000\\x1f1700000000\\x1f\\x1fone\\x1e';
  const f = window.__fake = { calls: [], fp: 'fp1' };
  const answers = {
    open_repo: a => ({ path: a.path, name: 'demo', lockKey: a.path }),
    start_history: () => ({ gen: 1, remotes: [], fingerprint: f.fp, refs }),
    history_page: () => ({ log, more: false, capped: false }),
    repo_fingerprint: () => f.fp,
    branch_tracking: () => [],
    list_stashes: () => [],
    pull_requests: () => ({ repo: null, items: [] }),
    work_status: () => ({ files: [{ path: 'a.txt', oldPath: null, staged: '', unstaged: 'M', conflict: false, unmerged: '' }], total: 1, inProgress: null }),
    sync_history: () => ({ fingerprintBefore: f.fp, fingerprintAfter: f.fp, refs, log: '', over: false }),
    list_remotes: () => [],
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
  const f = window.__fake, $ = s => document.querySelector(s);
  const count = c => f.calls.filter(x => x === c).length;
  await wait(500);
  $('.wip-row').click(); await wait(100);
  ok($('.wip-row').classList.contains('sel') && $('#detail .d-subject').textContent === 'Uncommitted changes', 'the WIP card is shown');
  const syncs = count('sync_history'), stashes = count('list_stashes');
  f.fp = 'fp2';
  await wait(4000);
  ok(count('sync_history') > syncs && count('list_stashes') > stashes, 'a sync ran and reloaded the stashes');
  ok($('.wip-row').classList.contains('sel') && $('#detail .d-subject') && $('#detail .d-subject').textContent === 'Uncommitted changes',
    'the WIP card is still there', $('#detail').innerHTML.slice(0, 80));
});`;
