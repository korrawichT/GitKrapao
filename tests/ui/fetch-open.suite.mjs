// Fetch on open: the first load that opens a repository in this session
// fetches it once (`fetch` with quiet), only where fetching was allowed before
// (StreamInfo.fetchOnOpen). A failure or a skipped fetch is only logged (no
// banner, no drawer, no tab mark); a refresh or coming back to the tab does
// not fetch again; at the cap of 3 operations it waits for the next load
// that opens the repo. The Fetch button stays as it was. Fake __TAURI__
// whose fetches stay pending until the probe answers them.
export const prodSafe = true;
export const budget = 90000;
export const setup = () => `<script>
(() => {
  const P = n => 'C:/fake/' + n;
  const h = (ch, n) => ch.repeat(39) + n;
  const rec = (hash, parent, subj, t) => hash + '\\x1f' + parent + '\\x1fT\\x1ft@t\\x1f' + t + '\\x1f' + t + '\\x1f\\x1f' + subj + '\\x1e';
  const repo = ch => ({
    refs: { refs: [[h(ch, '2'), 'refs/heads/' + ch + '-main'], [h(ch, '2'), 'refs/remotes/origin/' + ch + '-main']], headRef: 'refs/heads/' + ch + '-main', headSha: h(ch, '2') },
    log: rec(h(ch, '2'), h(ch, '1'), ch + '-two', 1700000200) + rec(h(ch, '1'), '', ch + '-one', 1700000100) });
  const repos = { [P('a')]: repo('a'), [P('b')]: repo('b'), [P('c')]: repo('c'), [P('e')]: repo('e') };
  // e was never fetched in (nor picked in the folder dialog).
  const allowed = { [P('a')]: true, [P('b')]: true, [P('c')]: true };
  // fetching[path]: the pending fetch there; the backend answers 'busy' meanwhile.
  const f = window.__fake = { calls: [], fetching: {}, gen: 0, gens: {} };
  f.done = (p, r) => { const res = f.fetching[p]; delete f.fetching[p]; if (res) res(r); };
  const answers = {
    open_repo: a => ({ path: a.path, name: a.path.slice(-1), lockKey: a.path }),
    start_history: a => {
      if (f.fetching[a.path]) throw 'busy';
      const gen = ++f.gen;
      f.gens[gen] = repos[a.path];
      return { gen, remotes: ['origin'], fingerprint: 'fp', refs: repos[a.path].refs, fetchOnOpen: !!allowed[a.path] };
    },
    history_page: a => ({ log: f.gens[a.gen].log, more: false, capped: false }),
    sync_history: a => ({ fingerprintBefore: 'fp', fingerprintAfter: 'fp', refs: repos[a.path].refs, log: '', over: false }),
    fetch: a => {
      if (f.fetching[a.path]) throw 'busy';
      return new Promise(res => { f.fetching[a.path] = res; });
    },
    repo_fingerprint: a => (f.fetching[a.path] ? null : 'fp'),
    branch_tracking: () => [],
    list_stashes: () => [],
    pull_requests: () => ({ repo: null, items: [] }),
    work_status: () => ({ files: [], total: 0 }),
    list_remotes: () => ['origin'],
    stop_history: () => null,
    commit_detail: () => ({ body: 'x', files: [], totalFiles: 0, add: 0, del: 0 }),
  };
  window.__TAURI__ = { core: { invoke: (cmd, args) => {
    const a0 = args || {};
    f.calls.push([cmd, a0.path, a0.quiet]);
    const a = answers[cmd];
    return a ? Promise.resolve().then(() => a(a0)) : new Promise(() => {});
  } } };
  localStorage.setItem('lanes.tabs', JSON.stringify({ tabs: ['a', 'b', 'c', 'e'].map(n => ({ path: P(n), name: n })), active: 0 }));
})();
</script>`;
export const probe = `
run(async () => {
  const f = window.__fake, $ = s => document.querySelector(s), $$ = s => [...document.querySelectorAll(s)];
  const P = n => 'C:/fake/' + n;
  const SKIPPED = 'Fetch on open skipped: GitKrapao has to ask you about this repository first. Press Fetch to answer.';
  const tabs = () => $$('#tabs [role=tab]'), items = () => $$('#tabs .tab-item');
  const rows = () => $('#body').textContent;
  const spin = i => !!items()[i] && items()[i].classList.contains('running');
  const dot = i => !!items()[i] && !!items()[i].querySelector('.tab-dot');
  const fetches = () => f.calls.filter(c => c[0] === 'fetch');
  const fx = () => JSON.stringify(fetches().map(c => [c[1].slice(-1), c[2]]));
  const count = c => f.calls.filter(x => x[0] === c).length;
  const btn = $('#fetchBtn'), last = () => $('#outList .out-item:last-child');
  const res = (extra = {}) => ({ ok: true, timedOut: false, cancelled: false, durationMs: 5, exitCode: 0,
    command: 'git fetch --all --prune', stdout: '', stderr: '', summary: 'Fetched: already up to date.', ...extra });
  const open = async i => { tabs()[i].click(); await wait(400); };
  const fetchHere = async () => { btn.click(); await wait(150); };

  // Opening a: one quiet fetch, shown as the Fetch button's.
  ok(rows().includes('a-two') && fetches().length === 1 && fetches()[0][1] === P('a') && fetches()[0][2] === true, 'opening a fetches it once, quietly', fx());
  ok(btn.classList.contains('running') && btn.getAttribute('aria-busy') === 'true' && btn.title === 'Fetching all remotes…' && spin(0),
    'it runs as the Fetch button does', btn.title);

  // It fails: only logged.
  const sy = count('sync_history');
  f.done(P('a'), res({ ok: false, exitCode: 128, summary: 'Authentication failed. Sign in to the remote, then fetch again.', stderr: 'fatal: Authentication failed' }));
  await wait(300);
  ok($('#banner').hidden, 'a failed fetch on open shows no banner', $('#bannerMsg').textContent);
  ok(!$('#out').hidden && $('#outList').hidden, 'the Output drawer gets it but stays closed');
  ok(last() && last().classList.contains('fail') && last().querySelector('.out-st').textContent === 'exit 128', 'logged as a failure', last() ? last().outerHTML.slice(0, 200) : 'none');
  ok(!dot(0) && !btn.classList.contains('running') && btn.getAttribute('aria-disabled') === 'false', 'no failure mark on the tab; the button is back');
  ok(count('sync_history') === sy + 1, 'the graph syncs once afterwards', count('sync_history') - sy);

  // Refresh reloads without fetching.
  const st = count('start_history');
  $('#refreshBtn').click(); await wait(400);
  ok(count('start_history') === st + 1 && fetches().length === 1, 'Refresh does not fetch again', fx());

  // b opens: its own fetch. A skipped one is logged as cancelled.
  await open(1);
  ok(rows().includes('b-two') && fetches().length === 2 && fetches()[1][1] === P('b') && fetches()[1][2] === true, 'opening b fetches b', fx());
  f.done(P('b'), res({ ok: false, cancelled: true, exitCode: null, durationMs: 0, summary: SKIPPED }));
  await wait(300);
  ok($('#banner').hidden && last().querySelector('.out-st').textContent === 'cancelled' && last().querySelector('.out-sum').textContent === SKIPPED,
    'a skipped fetch on open is logged as cancelled');

  // Back to a (a full reload): nothing more this session.
  await open(0);
  ok(rows().includes('a-two') && fetches().length === 2, 'coming back to a does not fetch again', fx());

  // e was never fetched in: no fetch on open. The Fetch button is not quiet.
  await open(3);
  ok(rows().includes('e-two') && fetches().length === 2, 'a repo never fetched in is not fetched on open', fx());
  await fetchHere();
  ok(fetches().length === 3 && fetches()[2][1] === P('e') && fetches()[2][2] === undefined, 'the Fetch button is not quiet', fx());
  f.done(P('e'), res({ ok: false, exitCode: 128, summary: 'boom' }));
  await wait(300);
  ok(!$('#banner').hidden && $('#bannerMsg').textContent === 'boom' && !$('#outList').hidden, 'a failed Fetch button still shows the banner and opens the drawer');

  // With fetches running in a, b and e (the cap), c opens without its fetch on
  // open; the next load that opens c runs it.
  await open(0); await fetchHere();
  await open(1); await fetchHere();
  await open(3); await fetchHere();
  ok(Object.keys(f.fetching).length === 3 && fetches().length === 6, 'three fetches running', fx());
  await open(2);
  ok(rows().includes('c-two') && fetches().length === 6, 'at the cap c opens without fetching', fx());
  f.done(P('a'), res()); await wait(300);
  await open(0); await open(2);
  ok(rows().includes('c-two') && fetches().length === 7 && fetches()[6][1] === P('c') && fetches()[6][2] === true, 'the next time c opens, it fetches', fx());
});`;
