import assert from 'node:assert/strict';
import { spawn, execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const cache = process.env.PLAYWRIGHT_BROWSERS_PATH ?? join(homedir(), '.cache/ms-playwright');
const shell = existsSync(cache) && readdirSync(cache).find(dir => dir.startsWith('chromium_headless_shell-'));
const browserPath = process.env.DIFF_CLARIFY_CHROMIUM ?? (shell && join(cache, shell, 'chrome-headless-shell-linux64/chrome-headless-shell'));
assert(browserPath && existsSync(browserPath), 'Set DIFF_CLARIFY_CHROMIUM to a Chromium headless shell');

const scratch = mkdtempSync(join(process.env.DIFF_CLARIFY_TEST_TMP ?? tmpdir(), 'diff-clarify-browser-'));
const preview = process.argv[2] === '--preview';
const reportArg = process.argv[preview ? 3 : 2];
const screenshotArg = process.argv[preview ? 4 : 3];
const report = reportArg ? resolve(reportArg) : join(scratch, 'report.html');
const screenshots = screenshotArg && resolve(screenshotArg);
const git = (...args) => execFileSync('git', args, { cwd: scratch, encoding: 'utf8' });

function fixture() {
  git('init', '-q', '-b', 'main');
  git('config', 'user.name', 'Fixture');
  git('config', 'user.email', 'fixture@example.invalid');
  const source = `fn target() -> &'static str {
    "old"
}

fn direct() -> &'static str {
    target()
}

fn middle() -> &'static str {
    direct()
}

fn top() -> &'static str {
    middle()
}

fn another() -> i32 {
    1
}
`;
  const path = join(scratch, 'demo.rs');
  writeFileSync(path, source);
  git('add', 'demo.rs');
  git('commit', '-qm', 'base');
  const longName = 'readExtremelyLongNavigationLabelsWithoutBreakingWords_atUnderscoreBoundaries';
  writeFileSync(path, source.replace('"old"', '"</script><!-- <script>window.diffClarifyInjected = true</script> & <tag>"').replace('    1\n', '    10 // 日本語のコメント\n') + `\nfn ${longName}() {}\n`);
  execFileSync(resolve(process.env.DIFF_CLARIFY_BIN ?? 'target/debug/diff-clarify'), ['HEAD', '-o', report], { cwd: scratch });
}

async function connect() {
  const pending = new Map();
  const errors = [];
  const requests = [];
  const proc = spawn(browserPath, ['--no-sandbox', '--disable-dev-shm-usage', '--remote-debugging-pipe', '--user-data-dir=' + join(scratch, 'profile'), 'about:blank'], {
    stdio: ['ignore', 'ignore', 'inherit', 'pipe', 'pipe'],
  });
  let id = 0;
  let sessionId;
  let buffer = Buffer.alloc(0);
  proc.once('exit', (code) => {
    for (const item of pending.values()) item.reject(new Error(`Chromium exited (${code})`));
  });
  proc.stdio[4].on('data', data => {
    buffer = Buffer.concat([buffer, data]);
    for (let end; (end = buffer.indexOf(0)) >= 0;) {
      const message = JSON.parse(buffer.subarray(0, end));
      buffer = buffer.subarray(end + 1);
      const item = pending.get(message.id);
      if (item) {
        pending.delete(message.id);
        clearTimeout(item.timeout);
        if (message.error) item.reject(new Error(JSON.stringify(message.error)));
        else item.resolve(message.result);
      }
      if (message.method === 'Runtime.exceptionThrown') errors.push(message.params.exceptionDetails);
      if (message.method === 'Network.requestWillBeSent') requests.push(message.params.request.url);
    }
  });
  function send(method, params = {}) {
    return new Promise((resolve, reject) => {
      const call = ++id;
      const timeout = setTimeout(() => { pending.delete(call); reject(new Error(`Timed out: ${method}`)); }, 15_000);
      pending.set(call, { resolve, reject, timeout });
      proc.stdio[3].write(JSON.stringify({ id: call, method, params, sessionId }) + '\0');
    });
  }
  const { targetInfos } = await send('Target.getTargets');
  ({ sessionId } = await send('Target.attachToTarget', { targetId: targetInfos[0].targetId, flatten: true }));
  await send('Page.enable');
  await send('Runtime.enable');
  await send('Network.enable');
  const evaluate = async expression => {
    const { result, exceptionDetails } = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
    assert(!exceptionDetails, JSON.stringify(exceptionDetails));
    return result.value;
  };
  const ready = async () => {
    for (let attempt = 0; attempt < 80; attempt++) {
      const complete = await evaluate('document.readyState === "complete" && !!document.querySelector("main")').catch(() => false);
      if (complete) return;
      await new Promise(resolve => setTimeout(resolve, 25));
    }
    throw new Error('Report did not finish loading');
  };
  return {
    send, evaluate, errors, requests,
    async visit() {
      await send('Page.navigate', { url: 'about:blank' });
      await send('Page.navigate', { url: pathToFileURL(report).href });
      await ready();
    },
    size: (width, height) => send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: false }),
    async key(key) {
      const code = { Tab: 9, Enter: 13 }[key];
      for (const type of ['keyDown', 'keyUp']) {
        await send('Input.dispatchKeyEvent', { type, key, code: key, windowsVirtualKeyCode: code, ...(type === 'keyDown' && key === 'Enter' ? { text: '\r' } : {}) });
      }
    },
    async shot(name) {
      if (screenshots) {
        const png = await send('Page.captureScreenshot', { format: 'png' });
        writeFileSync(`${screenshots}-${name}.png`, Buffer.from(png.data, 'base64'));
      }
    },
    async close() {
      proc.kill();
      await new Promise(resolve => proc.once('exit', resolve));
    },
  };
}

const foreground = `new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)))`;
async function capturePreview(app) {
  await app.size(1200, 850);
  await app.visit();
  const candidate = await app.evaluate(`(() => {
    const summary = document.querySelector(".impact-card.active .cand > summary");
    if (!summary) return false;
    summary.click();
    return true;
  })()`);
  assert(candidate, 'The preview should show a possible usage');
  await app.evaluate(foreground);
  await app.shot('preview');
}

async function verify(app) {
  const { send, evaluate: js, key } = app;
  await app.size(1440, 960);
  await send('Network.emulateNetworkConditions', { offline: true, latency: 0, downloadThroughput: 0, uploadThroughput: 0 });
  await app.visit();
  assert.equal(await js('document.documentElement.lang'), 'en');
  assert(await js('document.documentElement.classList.contains("interactive")'), 'inline script must pass CSP');
  assert(await js('getComputedStyle(document.querySelector("aside")).position === "sticky"'));
  assert(await js('!document.querySelector("main .impact")'));
  assert(await js('document.querySelectorAll("aside .impact-card.active").length === 1'));
  assert(await js(`Array.from(document.querySelectorAll("main table.diff")).every(table => [0,1].every(col => {
    const ln = [...table.querySelectorAll("tr[id]")].map(r => +r.cells[col].textContent).filter(Boolean);
    return ln.every((n, i) => !i || n > ln[i - 1]);
  }))`));
  if (!process.argv[2]) {
    assert(await js('document.querySelector("main").textContent.includes("</script><!-- <script>window.diffClarifyInjected = true</script> & <tag>")'));
    assert(await js('window.diffClarifyInjected === undefined && document.scripts.length === 1 && !document.querySelector("main tag")'));
    assert(await js('document.querySelector("main").textContent.includes("日本語のコメント")'));
    assert(await js('[...document.querySelectorAll("[data-impact-link]")].some(link => /^1 confirmed usage(?!s)/.test(link.textContent))'));
    const actual = await js(`Array.from(document.querySelectorAll("main tr.a, main tr.d")).map(r => (r.classList.contains("a") ? "+" : "-") + r.cells[3].textContent)`);
    const expected = git('diff', '--unified=0', 'HEAD').split('\n').filter(line => /^[+-](?![+-])/.test(line));
    assert.deepEqual(actual, expected);
  }

  assert(await js(`[...document.querySelectorAll('.toc a[data-change], .toc .group-name')].every(row => {
    const top = row.getBoundingClientRect().top;
    const name = row.querySelector('.nm').getBoundingClientRect();
    const glyph = row.querySelector('.kd').getBoundingClientRect();
    const numbers = row.querySelector('.nums');
    return Math.abs(name.top - top) < 1 && Math.abs(glyph.top + glyph.height / 2 - top - 11) < 1
      && (!numbers || Math.abs(numbers.getBoundingClientRect().top - top) < 1);
  })`), 'navigation labels, symbols and counts share the first line');
  assert(await js(`[...document.querySelectorAll('.use-site .pl code')].every(code => code.textContent === code.textContent.trimStart())`));
  assert(await js(`[...document.querySelectorAll('.use-site .pl mark')].some(mark => mark.textContent.length > 0)`));
  const normalNameFits = `[...document.querySelectorAll('nav a[data-change] .nm')]
    .filter(node => node.textContent === 'another').every(node => node.getBoundingClientRect().height <= 22)`;
  assert(await js(normalNameFits));
  if (!process.argv[2]) {
    const parts = await js(`[...document.querySelectorAll('nav a[data-change] .nm[title^="readExtremely"] .name-part')]
      .map(node => node.textContent)`);
    assert.deepEqual(parts, ['read', 'Extremely', 'Long', 'Navigation', 'Labels', 'Without', 'Breaking', 'Words_', 'at', 'Underscore', 'Boundaries']);
  }
  const wordsStayWhole = `[...document.querySelectorAll('.toc .name-part')].every(part => {
    const range = document.createRange();
    range.selectNodeContents(part);
    return range.getClientRects().length === 1;
  })`;
  assert(await js(wordsStayWhole));
  assert(await js(`[...document.querySelectorAll('.toc .nums')].every(group =>
    [...group.children].every((cell, i) => Math.abs(cell.getBoundingClientRect().right
      - document.querySelector('.cols').children[i].getBoundingClientRect().right) < 1))`), 'counts align with their headers');
  await app.shot('wide');
  const firstImpact = await js('document.querySelector(".impact-card.active").id');
  const useTargets = await js(`Array.from(document.querySelectorAll("[data-change-heading]"))
    .filter(h => document.getElementById(h.dataset.impact).querySelector(".impact > .users > li")).map(h => h.id)`);
  assert(useTargets.length > 0);
  const jump = id => js(`(document.activeElement.blur(), document.getElementById(${JSON.stringify(id)}).scrollIntoView(), ${foreground})`);
  for (const [i, id] of (process.argv[2] ? [useTargets[0], useTargets[Math.floor(useTargets.length / 2)]] : useTargets.slice(0, 1)).entries()) {
    await jump(id);
    assert.equal(await js('document.querySelector(".impact-card.active").id'), 'impact:' + id);
    const viewportY = await js('document.querySelector("aside").getBoundingClientRect().top');
    assert(viewportY >= 0 && viewportY <= 30);
    await app.shot(`wide-scroll-${i + 1}`);
  }
  await js('document.querySelector(".impact-card.active").focus({ preventScroll: true })');
  const held = await js('document.querySelector(".impact-card.active").id');
  await js(`(window.scrollTo(0, document.body.scrollHeight), ${foreground})`);
  assert.equal(await js('document.querySelector(".impact-card.active").id'), held, 'right side keeps focus while diff scrolls');
  await js('document.activeElement.blur()');
  await js(`(window.scrollTo(0, 0), ${foreground})`);
  assert.equal(await js('document.querySelector(".impact-card.active").id'), firstImpact);

  await app.size(390, 844);
  await app.visit();
  await app.shot('narrow');
  assert(await js(wordsStayWhole));
  assert(await js(normalNameFits));
  assert(await js('document.documentElement.scrollWidth === document.documentElement.clientWidth'));
  assert(await js('document.querySelector("main").getBoundingClientRect().bottom <= document.querySelector("aside").getBoundingClientRect().top'));
  assert(await js('Array.from(document.querySelectorAll(".impact-card")).every(card => card.getClientRects().length)'));

  await send('Emulation.setScriptExecutionDisabled', { value: true });
  await app.visit();
  assert(await js('!document.documentElement.classList.contains("interactive") && document.querySelector(".tools").hidden'));
  assert(await js('Array.from(document.querySelectorAll("[data-impact-link]")).every(a => document.getElementById(decodeURIComponent(a.hash.slice(1)))?.getClientRects().length)'));
  await js(`Array.from(document.querySelectorAll("nav a[data-change]")).find(a => a.dataset.change === ${JSON.stringify(useTargets[0])}).focus()`);
  await key('Enter');
  assert.equal(await js('decodeURIComponent(location.hash.slice(1))'), useTargets[0]);
  await key('Tab');
  assert(await js('document.activeElement.matches("[data-impact-link]")'));
  await key('Enter');
  assert.equal(await js('decodeURIComponent(location.hash.slice(1))'), 'impact:' + useTargets[0]);
  const indirectCard = await js('document.querySelector(".impact-card:has(details.ind)").id');
  await js(`document.getElementById(${JSON.stringify(indirectCard)}).querySelector("details.ind > summary").focus()`);
  assert(await js('!document.activeElement.parentElement.open'));
  await key('Enter');
  assert(await js('document.activeElement.parentElement.open'));
  await app.shot('narrow-impact');
  assert(await js('document.documentElement.scrollWidth === document.documentElement.clientWidth'));

  await app.size(1440, 960);
  assert(await js('Array.from(document.querySelectorAll(".impact-card")).every(card => card.getClientRects().length)'));
  await app.size(794, 1123);
  await send('Emulation.setEmulatedMedia', { media: 'print' });
  assert(await js(wordsStayWhole));
  assert(await js(normalNameFits));
  assert(await js('document.documentElement.scrollWidth === document.documentElement.clientWidth'));
  assert(await js('getComputedStyle(document.querySelector("aside")).position === "static"'));
  const pdf = await send('Page.printToPDF', { printBackground: true, preferCSSPageSize: true });
  assert(pdf.data.startsWith('JVBER'));
  assert.deepEqual(app.requests.filter(url => /^https?:|^wss?:/i.test(url)), []);
  assert.deepEqual(app.errors, []);
  console.log('Chromium: diff order, no network, CSP, no-JS links, keyboard, panel switching, 390px, print OK');
}

let app;
try {
  if (!reportArg) fixture();
  app = await connect();
  if (preview) await capturePreview(app);
  else await verify(app);
} finally {
  if (app) await app.close();
  rmSync(scratch, { recursive: true, force: true });
}
