// Push button between Pull and Create branch, against a fake __TAURI__ whose
// `push` stays pending until the probe resolves it. Off without a branch or
// a remote; a branch without an upstream can still be pushed (the backend
// asks before publishing it). While a push runs nothing polls and Fetch and
// Pull are off; afterwards the graph syncs once. A rejected push goes to the
// banner; a cancel does not.
export const prodSafe = true;
export const budget = 60000;
export const variants = [{ name: 'tracked' }, { name: 'untracked' }, { name: 'detached' }, { name: 'noremote' }];
export const setup = v => `<script>
(() => {
  const A = 'a'.repeat(40), B = 'b'.repeat(40);
  const refs = { refs: [[A, 'refs/heads/main'], [A, 'refs/remotes/origin/main']], headRef: ${v.name === 'detached' ? 'null' : "'refs/heads/main'"}, headSha: A };
  const log = A + '\\x1f' + B + '\\x1fT\\x1ft@t\\x1f1700000100\\x1f1700000100\\x1f\\x1ftwo\\x1e\\n'
            + B + '\\x1f\\x1fT\\x1ft@t\\x1f1700000000\\x1f1700000000\\x1f\\x1fone\\x1e';
  const remotes = ${v.name === 'noremote' ? '[]' : "['origin']"};
  const f = window.__fake = { variant: '${v.name}', calls: [], args: [], push: null, fetch: null };
  const answers = {
    open_repo: a => ({ path: a.path, name: 'demo', lockKey: a.path }),
    start_history: () => ({ gen: 1, remotes, fingerprint: 'fp', refs }),
    history_page: () => ({ log, more: false, capped: false }),
    repo_fingerprint: () => 'fp',
    branch_tracking: () => ${v.name === 'untracked' ? '[]' : "[{ name: 'main', upstream: 'refs/remotes/origin/main', ahead: 2, behind: 0, gone: false }]"},
    list_stashes: () => [],
    pull_requests: () => ({ repo: null, items: [] }),
    work_status: () => ({ files: [], total: 0 }),
    sync_history: () => ({ fingerprintBefore: 'fp', fingerprintAfter: 'fp', refs, log: '', over: false }),
    list_remotes: () => remotes,
    stop_history: () => null,
    commit_detail: () => ({ body: 'x', files: [], totalFiles: 0, add: 0, del: 0 }),
    push: () => new Promise(res => { f.push = res; }),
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
  const btn = $('#pushBtn'), count = c => f.calls.filter(x => x === c).length;
  const key = () => {
    const e = new KeyboardEvent('keydown', { key: 'P', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true });
    document.dispatchEvent(e);
    return e.defaultPrevented;
  };
  const done = (extra = {}) => ({ ok: true, timedOut: false, cancelled: false, durationMs: 700, exitCode: 0,
    command: 'git push --porcelain --no-signed --no-recurse-submodules -- origin refs/heads/main:refs/heads/main', stdout: '', stderr: '',
    summary: 'Pushed 2 commits from main to origin/main.', ...extra });
  await wait(300);
  ok(!btn.hidden && $('.tb-mid').contains(btn), 'push button shown in the middle of the toolbar');
  const mid = [...$('.tb-mid').children].map(e => e.id);
  ok(mid.join(',') === 'fetchBtn,pullBtn,pushBtn,branchBtn', 'after Pull, before Create branch', mid.join(','));
  const bs = getComputedStyle(btn);
  ok(btn.textContent.trim() === '' && btn.getAttribute('aria-label') === 'Push' && bs.backgroundColor === 'rgba(0, 0, 0, 0)',
    'icon only, no background', JSON.stringify([btn.textContent, btn.getAttribute('aria-label'), bs.backgroundColor]));

  if (f.variant === 'detached' || f.variant === 'noremote') {
    const want = f.variant === 'detached' ? 'No branch checked out' : 'No remotes';
    ok(btn.getAttribute('aria-disabled') === 'true' && btn.title === want, 'off with the reason', btn.title);
    btn.click();
    ok(key(), 'Ctrl+Shift+P is still kept from the WebView');
    await wait(50);
    ok(!count('push'), 'off: neither click nor Ctrl+Shift+P pushes');
    return;
  }
  if (f.variant === 'untracked') {
    ok(btn.getAttribute('aria-disabled') === 'false' && btn.title === 'Publish main: push it and track it (Ctrl/⌘ Shift P)',
      'no upstream: on, and the tooltip says it publishes', btn.title);
    btn.click(); await wait(20);
    ok(count('push') === 1, 'click pushes (the backend asks before publishing)');
    f.push(done({ summary: 'Pushed main to origin as a new branch. main now tracks origin/main.' }));
    await wait(200);
    ok($('#banner').hidden && $('#outLast').textContent.includes('as a new branch'), 'published: no banner', $('#outLast').textContent);
    return;
  }

  ok(btn.title === 'Push main (Ctrl/⌘ Shift P)', 'tooltip names the branch and the shortcut', btn.title);

  // 1: click. Spinner, Fetch and Pull off, no polling; one sync afterwards.
  btn.click(); await wait(20);
  const a = f.args.filter(([c]) => c === 'push').pop();
  ok(count('push') === 1 && JSON.stringify(a[1]) === '{"path":"C:/fake/demo"}', 'click pushes the active repo', JSON.stringify(a));
  ok(btn.classList.contains('running') && btn.getAttribute('aria-busy') === 'true' && btn.getAttribute('aria-disabled') === 'true'
    && btn.getAttribute('aria-label') === 'Pushing' && btn.title === 'Pushing…', 'spinner and off while running', btn.title);
  ok($('#fetchBtn').getAttribute('aria-disabled') === 'true' && $('#fetchBtn').title === 'Pushing…', 'Fetch is off during a push', $('#fetchBtn').title);
  ok($('#pullBtn').getAttribute('aria-disabled') === 'true' && $('#pullBtn').title === 'Pushing…', 'Pull is off during a push', $('#pullBtn').title);
  ok($('#headName').textContent === 'main', 'the branch name stays (a push never switches)', $('#headName').textContent);
  const fp = count('repo_fingerprint'), sync = count('sync_history');
  await wait(9000);
  ok(count('repo_fingerprint') === fp, 'no polling during the push');
  btn.click(); key(); await wait(20);
  ok(count('push') === 1, 'no second push while one runs');
  f.push(done());
  await wait(200);
  ok(!btn.classList.contains('running') && btn.getAttribute('aria-disabled') === 'false', 'button back after the push');
  ok(count('sync_history') === sync + 1, 'graph syncs once after the push', count('sync_history') - sync);
  ok($('#banner').hidden && !$('#out').hidden && $('#outList').hidden, 'success: no banner, drawer collapsed');
  ok($('#outLast').textContent.includes('Pushed 2 commits from main to origin/main.'), 'drawer bar shows the summary', $('#outLast').textContent);

  // 2: Ctrl+Shift+P. Rejected by git: banner, drawer opens, exit code logged; git text stays text.
  ok(key(), 'Ctrl+Shift+P is kept from the WebView');
  await wait(20);
  ok(count('push') === 2, 'Ctrl+Shift+P pushes');
  window.__pwned = false;
  f.push(done({ ok: false, exitCode: 1, summary: 'origin refused the push (pre-receive hook declined): <img src=x onerror="window.__pwned=true">' }));
  await wait(200);
  ok(!$('#banner').hidden && $('#bannerMsg').textContent.startsWith('origin refused the push (pre-receive hook declined): <img'), 'rejected: banner as text');
  ok(!$('#outList').hidden && $('#outList .out-item:last-child .out-st').textContent === 'exit 1', 'drawer opens; logged with the exit code');
  ok(!document.querySelector('#banner img, #outList img') && !window.__pwned, 'git text never becomes markup');

  // 3: a cancelled question adds no banner (the stale one is left alone).
  $('#bannerClose').click();
  btn.click(); await wait(20);
  f.push(done({ ok: false, cancelled: true, exitCode: null, summary: 'Push cancelled: nothing was pushed.' }));
  await wait(200);
  ok($('#banner').hidden && $('#outList .out-item:last-child .out-st').textContent === 'cancelled', 'cancel: no banner, logged');

  // 4: a fetch running turns Push off, with the reason.
  $('#fetchBtn').click(); await wait(20);
  ok(btn.getAttribute('aria-disabled') === 'true' && btn.title === 'Fetching all remotes…' && !btn.classList.contains('running'),
    'Push is off during a fetch', btn.title);
  btn.click(); key(); await wait(20);
  ok(count('push') === 3, 'no push while the fetch runs');
  f.fetch({ ...done(), command: 'git fetch --all', summary: 'Fetched: already up to date.' });
  await wait(200);
  ok(btn.getAttribute('aria-disabled') === 'false', 'Push is back after the fetch');
});`;
