// Headless Edge UI tests. Builds a test bundle (window.__gitkrapao exposed) and a
// production bundle, then for each suite writes a page (built index.html +
// optional setup before app.js + helpers + probe after it), opens it in Edge
// with a fresh profile, and reads the PASS/FAIL lines from <pre id="result">.
//   pnpm run test:ui [filter]          run suites whose file name contains filter
//   pnpm run test:ui -- --write-baseline   also save the layout snapshot
// Edge is driven over the DevTools protocol, not --dump-dom: msedge.exe can start
// a browser process of its own and exit at once (seen with Edge 159 on Windows),
// and --dump-dom then printed nothing. Needs Node 22+ (built-in WebSocket).
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url)), root = join(here, '..', '..');
const args = process.argv.slice(2), writeBaseline = args.includes('--write-baseline');
const filter = args.find(a => !a.startsWith('--'));
if (typeof WebSocket !== 'function') { console.error(`The UI tests need Node.js 22 or later (built-in WebSocket); this is ${process.version}`); process.exit(2); }
const edge = process.env.EDGE_PATH || ['C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
  'C:/Program Files/Microsoft/Edge/Application/msedge.exe'].find(existsSync);
if (!edge) { console.error('Microsoft Edge not found; set EDGE_PATH'); process.exit(2); }

// Wall-clock limits, so a page that hangs fails its suite instead of the whole run.
const START_LIMIT = 20000, STEP_LIMIT = 30000, RUN_SLACK = 60000;

const builds = { test: join(here, '.build', 'test'), prod: join(here, '.build', 'prod') };
for (const [kind, dir] of Object.entries(builds)) {
  const r = spawnSync(process.execPath, [join(root, 'scripts', 'web.mjs'), ...(kind === 'test' ? ['--test'] : []), '--out', dir], { stdio: 'inherit' });
  if (r.error || r.status !== 0) process.exit(r.status || 1);
}
const capture = readFileSync(join(here, 'capture.js'), 'utf8'), helpers = readFileSync(join(here, 'helpers.js'), 'utf8');

class StartError extends Error {}

// Starts headless Edge on the profile with DevTools on a free port. Edge writes
// that port into DevToolsActivePort in the profile, which also shows it took the
// profile. msedge.exe may stay as the browser or exit 0 at once (see the top).
async function launch(prof) {
  const proc = spawn(edge, ['--headless=new', '--disable-gpu', '--allow-file-access-from-files', `--user-data-dir=${prof}`,
    '--window-size=1400,900', '--remote-debugging-port=0', 'about:blank'], { stdio: 'ignore' });
  let gone = null;
  proc.on('error', e => { gone = `could not start Edge (${e.message})`; });
  proc.on('exit', code => { if (code) gone ??= `Edge exited with code ${code}`; });
  const file = join(prof, 'DevToolsActivePort');
  for (const end = Date.now() + START_LIMIT; !gone && Date.now() < end; await sleep(50)) {
    let text = '';
    try { text = existsSync(file) ? readFileSync(file, 'utf8') : ''; } catch { /* still being written */ }
    const m = /^(\d+)\r?\n(\/devtools\/browser\/\S+)/.exec(text);
    if (m) return { proc, url: `ws://127.0.0.1:${m[1]}${m[2]}` };
  }
  throw Object.assign(new StartError(gone || `Edge opened no DevTools port within ${START_LIMIT / 1000} s`), { proc });
}

// A small DevTools client: `send` resolves with a command's result, `until` with
// the next matching event; both fail at once if Edge closes the connection.
async function connect(url) {
  const ws = new WebSocket(url);
  await new Promise((res, rej) => {
    const fail = () => { clearTimeout(t); ws.onopen = ws.onerror = null; rej(new Error('could not connect to Edge DevTools')); };
    const t = setTimeout(() => { fail(); ws.close(); }, STEP_LIMIT);
    ws.onopen = () => { clearTimeout(t); res(); };
    ws.onerror = fail;
  });
  let id = 0, gone = null;
  const calls = new Map(), waits = new Set();
  const settle = (w, err, value) => { clearTimeout(w.timer); waits.delete(w); calls.delete(w.id); err ? w.rej(err) : w.res(value); };
  ws.onmessage = ({ data }) => {
    const m = JSON.parse(data);
    if (m.id !== undefined) { const w = calls.get(m.id); if (w) settle(w, m.error && new Error(`${w.what}: ${m.error.message}`), m.result); }
    else for (const w of waits) if (w.what === m.method && w.sessionId === m.sessionId && w.test(m.params)) settle(w, null, m.params);
  };
  const closed = new Promise(res => {
    ws.onclose = () => {
      gone = new Error('Edge closed the DevTools connection');
      for (const w of [...calls.values(), ...waits]) settle(w, gone);
      res();
    };
  });
  return {
    send(method, params = {}, sessionId, ms = STEP_LIMIT) {
      return new Promise((res, rej) => {
        if (gone) return rej(gone);
        const w = { id: ++id, what: method, res, rej };
        if (ms) w.timer = setTimeout(() => settle(w, new Error(`no answer to ${method} within ${ms / 1000} s`)), ms);
        calls.set(w.id, w);
        ws.send(JSON.stringify({ id: w.id, method, params, ...(sessionId ? { sessionId } : {}) }));
      });
    },
    // A wait created before the step that may throw is marked handled, so its later
    // rejection (timeout, closed connection) is never an unhandled one.
    until(method, sessionId, ms, test = () => true, late = `no ${method}`) {
      const p = new Promise((res, rej) => {
        if (gone) return rej(gone);
        const w = { what: method, sessionId, test, res, rej };
        if (ms) w.timer = setTimeout(() => settle(w, new Error(`${late} within ${ms / 1000} s`)), ms);
        waits.add(w);
      });
      p.catch(() => {});
      return p;
    },
    closed,
    close: () => ws.close(),
  };
}

// Opens the page as --virtual-time-budget did: virtual time runs, waiting while a
// fetch is pending, until the budget is spent. Returns #result's text, or null.
async function runPage(url, budget, cdp) {
  const pages = (await cdp.send('Target.getTargets')).targetInfos.filter(t => t.type === 'page' && t.url === 'about:blank');
  const targetId = pages.length ? pages[0].targetId : (await cdp.send('Target.createTarget', { url: 'about:blank' })).targetId;
  const { sessionId } = await cdp.send('Target.attachToTarget', { targetId, flatten: true });
  // A crashed page answers no command, so every step below also ends when it crashes.
  const crashed = cdp.until('Inspector.targetCrashed', sessionId, 0).then(() => { throw new Error('the page crashed'); });
  crashed.catch(() => {});
  const step = p => Promise.race([p, crashed]);
  await cdp.send('Inspector.enable', {}, sessionId);
  await step(cdp.send('Page.enable', {}, sessionId));
  // Set the budget once the page's own document has committed: set on about:blank, it is spent there at once.
  const committed = cdp.until('Page.frameNavigated', sessionId, STEP_LIMIT, p => !p.frame.parentId && p.frame.url.startsWith('file:'), 'the page did not load');
  const nav = await step(cdp.send('Page.navigate', { url }, sessionId));
  if (nav.errorText) throw new Error(`could not open the page (${nav.errorText})`);
  await step(committed);
  const spent = cdp.until('Emulation.virtualTimeBudgetExpired', sessionId, budget + RUN_SLACK, undefined, `the page did not reach the end of its ${budget / 1000} s budget`);
  await step(cdp.send('Emulation.setVirtualTimePolicy', { policy: 'pauseIfNetworkFetchesPending', budget }, sessionId));
  await step(spent);
  const { result } = await step(cdp.send('Runtime.evaluate', { expression: "document.getElementById('result')?.textContent ?? null", returnByValue: true }, sessionId));
  return result.value;
}

// Closes Edge and removes its profile. Edge can keep files in the profile for a
// moment after it closes the connection, so removing is retried for a while.
async function quit(proc, cdp, prof) {
  if (cdp) { cdp.send('Browser.close').catch(() => {}); await Promise.race([cdp.closed, sleep(10000)]); cdp.close(); }
  if (proc && proc.exitCode === null && proc.signalCode === null) {
    await Promise.race([new Promise(res => proc.once('exit', res)), sleep(5000)]);
    if (proc.exitCode === null && proc.signalCode === null)
      process.platform === 'win32' ? spawnSync('taskkill', ['/T', '/F', '/PID', String(proc.pid)], { stdio: 'ignore' }) : proc.kill('SIGKILL');
  }
  for (let i = 0; ; i++) {
    try { rmSync(prof, { recursive: true, force: true }); return; }
    catch (e) { if (i >= 60) { console.log(`  warning: could not remove ${prof} (${e.code})`); return; } await sleep(250); }
  }
}

let failed = 0, started = false;
for (const file of readdirSync(here).filter(f => f.endsWith('.suite.mjs') && (!filter || f.includes(filter)))) {
  const s = await import(pathToFileURL(join(here, file)).href);
  const kinds = s.prodSafe ? ['test', 'prod'] : ['test'];
  for (const kind of kinds) for (const v of s.variants || [{}]) {
    const name = `${file.replace('.suite.mjs', '')}${v.name ? ':' + v.name : ''}${kind === 'prod' ? ' [prod]' : ''}`;
    const dir = builds[kind];
    const html = readFileSync(join(dir, 'index.html'), 'utf8')
      .replace('<head>', () => `<head><base href="${pathToFileURL(dir).href}/">`)
      .replace('<html lang="en">', () => `<html lang="en"${v.theme ? ` data-theme="${v.theme}"` : ''}>`)
      .replace('<script src="app.js"></script>', () => `<script>${capture}</script>${typeof s.setup === 'function' ? s.setup(v) : s.setup || ''}<script src="app.js"></script><script>${helpers}</script><script>${s.probe}</script>`);
    const page = join(dir, `${name.replace(/\W+/g, '_')}.html`);
    writeFileSync(page, html);
    const prof = mkdtempSync(join(tmpdir(), 'gitkrapao-ui-'));
    let lines, proc = null, cdp = null;
    try {
      const e = await launch(prof);
      proc = e.proc; started = true;
      cdp = await connect(e.url);
      const budget = s.budget || 20000, text = await runPage(pathToFileURL(page).href, budget, cdp);
      lines = text !== null ? text.split('\n').filter(Boolean) : [`FAIL no result within the ${budget / 1000} s budget`];
    } catch (e) {
      proc ??= e.proc || null;
      lines = [`FAIL ${e.message}`];
      // Edge never came up: every other suite would fail (and wait) the same way.
      if (e instanceof StartError && !started) { await quit(proc, cdp, prof); console.error(`${e.message} (${edge})`); process.exit(2); }
    }
    await quit(proc, cdp, prof);
    for (const l of lines.filter(l => l.startsWith('SNAPSHOT ')))
      if (writeBaseline) writeFileSync(join(here, 'fixtures', 'layout-baseline.json'), JSON.stringify(JSON.parse(l.slice(9)), null, 1));
    const bad = lines.filter(l => /^(FAIL|ERR)/.test(l)), pass = lines.filter(l => l.startsWith('PASS')).length;
    failed += bad.length;
    console.log(`${bad.length ? '✗' : '✓'} ${name}: ${pass} passed${bad.length ? `, ${bad.length} failed` : ''}`);
    bad.forEach(l => console.log('    ' + l));
  }
}
process.exit(failed ? 1 : 0);
