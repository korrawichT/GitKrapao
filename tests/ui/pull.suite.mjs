// Pull button (fast-forward only) between Fetch and Create branch, against a
// fake __TAURI__ whose `pull` stays pending until the probe resolves it. Off
// without a branch or an upstream; while a pull runs nothing polls and Fetch
// is off; afterwards the graph syncs once. A pull that cannot fast-forward
// goes to the banner; a cancel does not.
export const prodSafe = true;
export const budget = 60000;
export const variants = [{ name: 'tracked' }, { name: 'untracked' }, { name: 'detached' }];
export const setup = v => `<script>
(() => {
  const A = 'a'.repeat(40), B = 'b'.repeat(40);
  const refs = { refs: [[A, 'refs/heads/main'], [A, 'refs/remotes/origin/main']], headRef: ${v.name === 'detached' ? 'null' : "'refs/heads/main'"}, headSha: A };
  const log = A + '\\x1f' + B + '\\x1fT\\x1ft@t\\x1f1700000100\\x1f1700000100\\x1f\\x1ftwo\\x1e\\n'
            + B + '\\x1f\\x1fT\\x1ft@t\\x1f1700000000\\x1f1700000000\\x1f\\x1fone\\x1e';
  const f = window.__fake = { variant: '${v.name}', calls: [], args: [], pull: null, fetch: null };
  const answers = {
    open_repo: a => ({ path: a.path, name: 'demo', lockKey: a.path }),
    start_history: () => ({ gen: 1, remotes: ['origin'], fingerprint: 'fp', refs }),
    history_page: () => ({ log, more: false, capped: false }),
    repo_fingerprint: () => 'fp',
    branch_tracking: () => ${v.name === 'untracked' ? '[]' : "[{ name: 'main', upstream: 'refs/remotes/origin/main', ahead: 0, behind: 3, gone: false }]"},
    list_stashes: () => [],
    pull_requests: () => ({ repo: null, items: [] }),
    work_status: () => ({ files: [], total: 0 }),
    sync_history: () => ({ fingerprintBefore: 'fp', fingerprintAfter: 'fp', refs, log: '', over: false }),
    list_remotes: () => ['origin'],
    stop_history: () => null,
    commit_detail: () => ({ body: 'x', files: [], totalFiles: 0, add: 0, del: 0 }),
    pull: () => new Promise(res => { f.pull = res; }),
    fetch: () => new Promise(res => { f.fetch = res; }),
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
  const f = window.__fake, $ = s => document.querySelector(s);
  const btn = $('#pullBtn'), count = c => f.calls.filter(x => x === c).length;
  const key = () => document.dispatchEvent(new KeyboardEvent('keydown', { key: 'L', ctrlKey: true, shiftKey: true, bubbles: true }));
  const done = (extra = {}) => ({ ok: true, timedOut: false, cancelled: false, durationMs: 900, exitCode: 0,
    command: 'git fetch --prune -- origin && git merge --ff-only refs/remotes/origin/main', stdout: '', stderr: '',
    summary: 'Pulled 3 commits from origin/main into main.', ...extra });
  await wait(300);
  ok(!btn.hidden && $('.tb-mid').contains(btn), 'pull button shown in the middle of the toolbar');
  const mid = [...$('.tb-mid').children].map(e => e.id);
  ok(mid.indexOf('fetchBtn') + 1 === mid.indexOf('pullBtn') && mid.indexOf('pullBtn') + 1 === mid.indexOf('branchBtn'),
    'between Fetch and Create branch', mid.join(','));
  const bs = getComputedStyle(btn);
  ok(btn.textContent.trim() === '' && btn.getAttribute('aria-label') === 'Pull' && bs.backgroundColor === 'rgba(0, 0, 0, 0)',
    'icon only, no background', JSON.stringify([btn.textContent, btn.getAttribute('aria-label'), bs.backgroundColor]));

  if (f.variant !== 'tracked') {
    const want = f.variant === 'detached' ? 'No branch checked out' : 'main has no upstream branch';
    ok(btn.getAttribute('aria-disabled') === 'true' && btn.title === want, 'off with the reason', btn.title);
    btn.click(); key(); await wait(50);
    ok(!count('pull'), 'off: neither click nor Ctrl+Shift+L pulls');
    ok($('#fetchBtn').getAttribute('aria-disabled') === 'false', 'Fetch is still on');
    return;
  }

  ok(btn.title === 'Pull origin/main into main, fast-forward only (Ctrl/⌘ Shift L)', 'tooltip names the upstream and the shortcut', btn.title);

  // 1: click. Spinner, Fetch off, no polling; one sync afterwards.
  btn.click(); await wait(20);
  const a = f.args.filter(([c]) => c === 'pull').pop();
  ok(count('pull') === 1 && a[1].path === 'C:/fake/demo', 'click pulls the active repo', JSON.stringify(a));
  ok(btn.classList.contains('running') && btn.getAttribute('aria-busy') === 'true' && btn.getAttribute('aria-disabled') === 'true'
    && btn.getAttribute('aria-label') === 'Pulling' && btn.title === 'Pulling…', 'spinner and off while running', btn.title);
  ok($('#fetchBtn').getAttribute('aria-disabled') === 'true' && $('#fetchBtn').title === 'Pulling…', 'Fetch is off during a pull', $('#fetchBtn').title);
  ok($('#headName').textContent === 'main', 'the branch name stays (a pull never switches)', $('#headName').textContent);
  const fp = count('repo_fingerprint'), sync = count('sync_history');
  await wait(9000);
  ok(count('repo_fingerprint') === fp, 'no polling during the pull');
  btn.click(); key(); await wait(20);
  ok(count('pull') === 1, 'no second pull while one runs');
  f.pull(done());
  await wait(200);
  ok(!btn.classList.contains('running') && btn.getAttribute('aria-disabled') === 'false', 'button back after the pull');
  ok(count('sync_history') === sync + 1, 'graph syncs once after the pull', count('sync_history') - sync);
  ok($('#banner').hidden && !$('#out').hidden && $('#outList').hidden, 'success: no banner, drawer collapsed');
  ok($('#outLast').textContent.includes('Pulled 3 commits from origin/main into main.'), 'drawer bar shows the summary', $('#outLast').textContent);

  // 2: Ctrl+Shift+L. A branch with commits of its own: banner, drawer opens, "not run".
  key(); await wait(20);
  ok(count('pull') === 2, 'Ctrl+Shift+L pulls');
  window.__pwned = false;
  f.pull(done({ ok: false, exitCode: null, summary: 'Cannot fast-forward main: <img src=x onerror="window.__pwned=true">' }));
  await wait(200);
  ok(!$('#banner').hidden && $('#bannerMsg').textContent.startsWith('Cannot fast-forward main: <img'), 'cannot fast-forward: banner as text');
  ok(!$('#outList').hidden && $('#outList .out-item:last-child .out-st').textContent === 'not run', 'drawer opens; logged as not run');
  ok(!document.querySelector('#banner img, #outList img') && !window.__pwned, 'git text never becomes markup');

  // 3: a cancelled stash question adds no banner (the stale one is left alone).
  $('#bannerClose').click();
  btn.click(); await wait(20);
  f.pull(done({ ok: false, cancelled: true, exitCode: null, summary: 'Pull cancelled: your uncommitted changes were left as they are, and main was not moved.' }));
  await wait(200);
  ok($('#banner').hidden && $('#outList .out-item:last-child .out-st').textContent === 'cancelled', 'cancel: no banner, logged');

  // 4: a fetch running turns Pull off, with the reason.
  $('#fetchBtn').click(); await wait(20);
  ok(btn.getAttribute('aria-disabled') === 'true' && btn.title === 'Fetching all remotes…' && !btn.classList.contains('running'),
    'Pull is off during a fetch', btn.title);
  btn.click(); key(); await wait(20);
  ok(count('pull') === 3, 'no pull while the fetch runs');
  f.fetch({ ...done(), command: 'git fetch --all', summary: 'Fetched: already up to date.' });
  await wait(200);
  ok(btn.getAttribute('aria-disabled') === 'false', 'Pull is back after the fetch');
});`;
