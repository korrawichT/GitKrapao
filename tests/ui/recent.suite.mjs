// Recent repositories: lanes.recent keeps RECENT_MAX (20), newest first, and the empty
// page and the repo name's menu list them all. A list taller than the window scrolls:
// the empty page from the logo down (nothing pushed above the top), the menu inside
// itself with "Open another repository…" kept in view. A short list stays centred.
export const prodSafe = true;
export const setup = `<script>
(() => {
  const A = 'C:/fake/a';
  const h = n => 'a'.repeat(39) + n;
  const rec = (hash, parent, subj, t) => hash + '\\x1f' + parent + '\\x1fT\\x1ft@t\\x1f' + t + '\\x1f' + t + '\\x1f\\x1f' + subj + '\\x1e';
  const refs = { refs: [[h('2'), 'refs/heads/main']], headRef: 'refs/heads/main', headSha: h('2') };
  let gen = 0;
  const answers = {
    open_repo: async a => {
      if (a.path !== A) throw a.path + ' is not inside a Git repository.';
      return { path: A, name: 'a', lockKey: A };
    },
    start_history: async () => ({ gen: ++gen, remotes: [], fingerprint: 'fp', refs }),
    history_page: async a => (a.start ? { log: '', more: false, capped: false }
      : { log: rec(h('2'), h('1'), 'a-two', 1700000200) + rec(h('1'), '', 'a-one', 1700000100), more: false, capped: false }),
    sync_history: () => ({ fingerprintBefore: 'fp', fingerprintAfter: 'fp', refs, log: '', over: false }),
    repo_fingerprint: () => 'fp',
    branch_tracking: () => [],
    list_stashes: () => [],
    pull_requests: () => ({ repo: null, items: [] }),
    work_status: () => ({ files: [], total: 0 }),
    stop_history: () => null,
    list_remotes: () => [],
  };
  window.__TAURI__ = { core: { invoke: (cmd, args) => {
    const a = answers[cmd];
    return a ? Promise.resolve().then(() => a(args || {})) : new Promise(() => {});
  } } };
})();
</script>`;
export const probe = `
run(async () => {
  const $ = s => document.querySelector(s), $$ = s => [...document.querySelectorAll(s)];
  const A = 'C:/fake/a';
  const key = (k, o = {}) => document.dispatchEvent(new KeyboardEvent('keydown', { key: k, bubbles: true, cancelable: true, ...o }));
  const box = el => el.getBoundingClientRect();
  const es = $('#emptyState'), logo = $('#emptyState .empty-logo'), list = $('#emptyRecent');
  // run() cleared localStorage after the boot; a new tab lists what is seeded here.
  const seed = l => localStorage.setItem('lanes.recent', JSON.stringify(l));
  const many = n => Array.from({ length: n }, (_, i) => ({ path: 'C:/fake/r' + i, name: 'r' + i }));
  const shown = () => $$('#emptyRecent .recent-item').map(b => b.dataset.path);
  const stored = () => (JSON.parse(localStorage.getItem('lanes.recent')) || []).map(r => r.path);

  // A short list fits: centred as before, nothing to scroll.
  seed(many(3));
  key('t', { ctrlKey: true }); await wait(100);
  ok(!es.hidden && shown().length === 3, 'new tab: three recents', shown().join());
  const above = box(logo).top - box(es).top, below = box(es).bottom - box(list).bottom;
  ok(es.scrollHeight <= es.clientHeight && Math.abs(above - below) <= 2, 'a short list stays centred',
    JSON.stringify([es.scrollHeight, es.clientHeight, above, below]));

  // 25 stored (by hand, say): the first 20 are listed, a the last of them.
  const l25 = many(25); l25[19] = { path: A, name: 'a' };
  seed(l25);
  key('t', { ctrlKey: true }); await wait(100);
  ok(shown().length === 20 && shown()[19] === A, 'the empty page lists 20', shown().length + ' | ' + shown()[19]);
  ok(es.scrollHeight > es.clientHeight, 'the list is taller than the window here', es.scrollHeight + ' vs ' + es.clientHeight);
  ok(es.scrollTop === 0 && box(logo).top >= box(es).top && box($('#emptyOpen')).top >= box(es).top,
    'the logo and the Open button sit at the top, not above it', JSON.stringify([es.scrollTop, box(logo).top, box(es).top]));
  ok(Math.round(box(logo).height) === 72 && Math.round(box($('#emptyOpen')).height) > 20, 'nothing shrinks to make room',
    box(logo).height + ' | ' + box($('#emptyOpen')).height);
  es.scrollTop = es.scrollHeight; await wait(50);
  const lastItem = $$('#emptyRecent .recent-item').pop();
  ok(es.scrollTop > 0 && box(lastItem).bottom <= box(es).bottom + 1, 'scrolled down, the last entry shows in full',
    JSON.stringify([es.scrollTop, box(lastItem).bottom, box(es).bottom]));

  // The repo name's menu: the same 20, scrolling inside a menu that stays in the window.
  $('#repoBtn').click(); await wait(50);
  const menu = $('#recentMenu'), scroller = $('#recentMenu .menu-scroll'), openBtn = $('#recentMenu [data-action="open"]');
  ok(!menu.hidden && $$('#recentMenu .menu-scroll [data-path]').length === 20, 'the menu lists the same 20', $$('#recentMenu [data-path]').length);
  ok(!!scroller && box(menu).bottom <= innerHeight && scroller.scrollHeight > scroller.clientHeight,
    'the menu stays in the window and its list scrolls',
    JSON.stringify([box(menu).bottom, innerHeight, scroller && scroller.scrollHeight, scroller && scroller.clientHeight]));
  ok(!!openBtn && box(openBtn).top >= box(scroller).bottom - 1 && box(openBtn).bottom <= box(menu).bottom + 1,
    '"Open another repository…" stays in view below the list',
    JSON.stringify([box(openBtn).top, box(openBtn).bottom, box(scroller).bottom, box(menu).bottom]));
  $('#repoBtn').click(); await wait(50);
  ok(menu.hidden, 'the menu closes');

  // Opening the last one listed puts it first; the list stays at 20.
  lastItem.click(); await wait(400);
  ok(es.hidden && $('#body').textContent.includes('a-two'), 'a opens', es.hidden + ' | ' + $('#body').textContent);
  const s = stored();
  ok(s.length === 20 && s[0] === A && s[19] === 'C:/fake/r18' && !s.includes('C:/fake/r20'), 'stored: newest first, 20 at most', JSON.stringify(s));

  // The empty page was left scrolled down: a new tab shows it from the top again.
  key('t', { ctrlKey: true }); await wait(100);
  ok(!es.hidden && es.scrollTop === 0 && shown()[0] === A, 'a new tab starts at the top, a first', es.scrollTop + ' | ' + shown()[0]);
});`;
