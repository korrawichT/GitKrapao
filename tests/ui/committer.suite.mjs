// The commit card names the committer under the author ("Committed by X",
// email and date in the tooltip) only when the committer is another person:
// neither the name (letter case and spacing aside) nor the email (letter case
// aside) matches the author's, as after a squash or cherry-pick by someone
// else. Markup in the committer's name or email stays text. An answer without
// the committer fields (an older backend, the other suites' fakes) shows
// nothing. Fake __TAURI__.
export const prodSafe = true;
export const setup = () => `<script>
(() => {
  const h = n => String(n).repeat(40);
  const rec = (n, p, an, ae, t) => h(n) + '\\x1f' + (p ? h(p) : '') + '\\x1f' + an + '\\x1f' + ae + '\\x1f' + t + '\\x1f' + t + '\\x1f\\x1fc' + n + '\\x1e';
  const log = rec(1, 2, 'Alice', 'alice@example.com', 1700000500)
    + rec(2, 3, 'T', 't@t', 1700000400)
    + rec(3, 4, 'Bob Lee', 'work@example.com', 1700000300)
    + rec(4, 5, 'A', 'same@example.com', 1700000200)
    + rec(5, 6, 'Somchai', 's@example.com', 1700000100)
    + rec(6, 0, 'Old', 'old@example.com', 1700000000);
  // sha -> [committer, committerEmail, committerTime]; commit 6 gets an answer without them.
  const who = {
    [h(1)]: ['Bob Lee', 'bob@example.com', 1700000560],
    [h(2)]: ['T', 't@t', 1700000400],
    [h(3)]: ['  BOB  LEE ', 'home@example.com', 1700000300],
    [h(4)]: ['B', 'SAME@Example.com', 1700000200],
    [h(5)]: ['<img src=x onerror="window.__xss=1">', '"><b id=bad>x</b>', 1700000100],
  };
  const f = window.__fake = { calls: [] };
  const refs = { refs: [[h(1), 'refs/heads/main']], headRef: 'refs/heads/main', headSha: h(1) };
  const answers = {
    open_repo: a => ({ path: a.path, name: 'demo', lockKey: a.path }),
    start_history: () => ({ gen: 1, remotes: [], fingerprint: 'fp', refs }),
    history_page: () => ({ log, more: false, capped: false }),
    repo_fingerprint: () => 'fp',
    branch_tracking: () => [],
    list_stashes: () => [],
    pull_requests: () => ({ repo: null, items: [] }),
    work_status: () => ({ files: [], total: 0 }),
    list_remotes: () => [],
    stop_history: () => null,
    commit_detail: a => {
      f.calls.push('detail ' + a.sha.slice(0, 1));
      const d = { body: 'c', files: [], totalFiles: 0, add: 0, del: 0 }, w = who[a.sha];
      return w ? { ...d, committer: w[0], committerEmail: w[1], committerTime: w[2] } : d;
    },
  };
  window.__TAURI__ = { core: { invoke: (cmd, args) => {
    const a = answers[cmd];
    return a ? Promise.resolve(a(args || {})) : new Promise(() => {});
  } } };
  localStorage.setItem('lanes.last', JSON.stringify({ path: 'C:/fake/demo', name: 'demo' }));
})();
</script>`;
export const probe = `
run(async () => {
  const $ = s => document.querySelector(s);
  const pick = async i => { $('#body .row[data-i="' + i + '"]').click(); await wait(400); };
  const line = () => $('#detail .d-committer');
  ok(document.querySelectorAll('#body .row[data-i]').length === 6, 'the repo loaded', document.querySelectorAll('#body .row[data-i]').length);

  await pick(0);
  let l = line();
  ok(l && l.textContent.trim() === 'Committed by Bob Lee', 'a commit squashed by someone else names the committer', l ? l.textContent : 'no line');
  ok(l && l.closest('.d-person'), 'under the author', l && l.parentElement && l.parentElement.className);
  ok(l && l.title.includes('Bob Lee <bob@example.com>') && /20\\d\\d-\\d\\d-\\d\\d \\d\\d:\\d\\d:\\d\\d/.test(l.title),
    'the tooltip has the email and the commit date', l && l.title);

  await pick(1);
  ok(!line(), 'the author committed it: no line', line() && line().textContent);
  await pick(2);
  ok(!line(), 'the same name in another letter case and spacing, another email: no line', line() && line().textContent);
  await pick(3);
  ok(!line(), 'the same email in another letter case, another name: no line', line() && line().textContent);

  await pick(4);
  l = line();
  ok(l && l.textContent.includes('<img src=x') && !$('#detail .d-person img') && !window.__xss, 'markup in the name is text', l ? l.innerHTML : 'no line');
  ok(l && l.title.includes('"><b id=bad>x</b>') && !$('#bad'), 'markup in the email is text in the tooltip', l && l.title);

  await pick(5);
  ok(!line() && $('#detail .d-name').textContent === 'Old', 'an answer without the committer fields: no line', line() && line().textContent);

  const asked = window.__fake.calls.length;
  await pick(0);
  ok(line() && line().textContent.trim() === 'Committed by Bob Lee' && window.__fake.calls.length === asked,
    'a cached answer shows it too', window.__fake.calls.length - asked);
});`;
