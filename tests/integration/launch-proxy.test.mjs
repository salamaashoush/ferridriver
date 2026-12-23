import assert from 'node:assert/strict';
import { release } from 'node:os';
import { join } from 'node:path';
import { test } from '@ferridriver/test';
import { observation, repo, runtimeProbe } from './support.mjs';

async function recordingProxy(body) {
  await commands.start('fixtures', { binary: join(repo, 'target/debug/ferridriver-fixtures') });
  try {
    const ready = await commands.waitForOutput('fixtures', '\n');
    const match = ready.match(/serving (http:\/\/127\.0\.0\.1:\d+) \(proxy (http:\/\/127\.0\.0\.1:\d+)\)/);
    assert.ok(match, ready);
    await body({ baseURL: match[1], proxy: { server: match[2], bypass: '127.0.0.1,localhost' } });
  } finally {
    await commands.stop('fixtures');
  }
}

async function assertRouted(request, baseURL) {
  const response = await request.get(`${baseURL}/fx/proxy-log`);
  const recorded = await response.json();
  assert.ok(recorded.lines.some(line => line.includes('proxy-probe.invalid')), JSON.stringify(recorded));
}

for (const [backend, browserType] of [
  ['cdp-pipe', () => chromium()],
  ['cdp-raw', () => chromium({ transport: 'ws' })],
  ['juggler', () => firefox()],
  ['webkit', () => webkit()],
]) {
  test(`${backend}: browser launch routes HTTPS requests through its proxy`, async ({ request }) => {
    await recordingProxy(async ({ baseURL, proxy }) => {
      const browser = await browserType().launch({ headless: true, proxy });
      try {
        const page = await browser.newPage();
        try { await page.goto('https://proxy-probe.invalid/', { timeout: 5000 }); } catch {}
        await assertRouted(request, baseURL);
      } finally {
        await browser.close();
      }
    });
  });
}

test('a standalone script routes through its launch proxy without poisoning its VM', async ({ request }) => {
  await recordingProxy(async ({ baseURL, proxy }) => {
    const { results } = await runtimeProbe([
      { op: 'execute-script', source: `
        const browser = await chromium().launch({ headless: true, proxy: ${JSON.stringify(proxy)} });
        try {
          const page = await browser.newPage();
          try { await page.goto('https://proxy-probe.invalid/', { timeout: 5000 }); } catch {}
        } finally { await browser.close(); }
        return true;
      ` },
      { op: 'session-state' },
    ]);
    const outcome = observation(results[0]);
    assert.equal(outcome.status, 'ok', JSON.stringify(outcome));
    assert.equal(observation(results[1]).poisoned, false);
    await assertRouted(request, baseURL);
  });
});

// A launch proxy that wants credentials: the fixture server's forwarding
// proxies resolve `*.test` to loopback and nothing else does, so reaching
// one of those hosts means the credentials were accepted.
for (const [backend, browserType] of [
  ['cdp-pipe', () => chromium()],
  ['cdp-raw', () => chromium({ transport: 'ws' })],
  ['juggler', () => firefox()],
  ['webkit', () => webkit()],
]) {
  for (const kind of ['authProxy', 'socksProxy']) {
    test(`${backend}: a ${kind === 'authProxy' ? 'http' : 'socks5'} launch proxy is sent its credentials`, async ({ request }) => {
      await recordingProxy(async ({ baseURL }) => {
        const endpoints = await (await request.get(`${baseURL}/fx/endpoints`)).json();
        const browser = await browserType().launch({
          headless: true,
          proxy: { server: endpoints[kind], username: endpoints.proxyUser, password: endpoints.proxyPassword },
        });
        try {
          const page = await browser.newPage();
          const key = crypto.randomUUID();
          const port = new URL(baseURL).port;
          const response = await page.goto(`http://${key}.proxied.test:${port}/fx/landed`);
          assert.equal(response?.status(), 200);
          assert.match(await page.textContent('body'), /landed/);
          const log = await (await request.get(`${baseURL}/fx/forward-log?key=${key}`)).json();
          assert.ok(log.hits >= 1, JSON.stringify(log));
        } finally {
          await browser.close();
        }
      });
    });
  }
}

// A launch proxy carries loopback like any other host unless its bypass
// names it. The key in the query keeps this test's log entries its own.
for (const [backend, browserType] of [
  ['cdp-pipe', () => chromium()],
  ['cdp-raw', () => chromium({ transport: 'ws' })],
  ['juggler', () => firefox()],
  ['webkit', () => webkit()],
]) {
  for (const bypass of [undefined, 'elsewhere.example.com', '127.0.0.1']) {
    const proxied = bypass !== '127.0.0.1';
    test(`${backend}: a launch proxy ${proxied ? 'carries' : 'bypassed for'} loopback${bypass ? ` (bypass ${bypass})` : ''}`, async ({ request }) => {
      test.skip(proxied && bypass !== undefined && backend === 'webkit' && process.platform === 'darwin', 'macOS WebKit does not proxy loopback when bypass rules are set');
      // WebKit on macOS 26 and later (Darwin 25+) sends loopback direct even
      // without bypass rules; Playwright's WebKit build fails the same way.
      test.skip(proxied && backend === 'webkit' && process.platform === 'darwin' && Number(release().split('.')[0]) >= 25, 'macOS 26+ WebKit sends loopback direct, past the proxy');
      await recordingProxy(async ({ baseURL }) => {
        const endpoints = await (await request.get(`${baseURL}/fx/endpoints`)).json();
        const browser = await browserType().launch({
          headless: true,
          proxy: { server: endpoints.authProxy, bypass, username: endpoints.proxyUser, password: endpoints.proxyPassword },
        });
        try {
          const page = await browser.newPage();
          const key = crypto.randomUUID();
          const url = `${baseURL}/fx/landed?loopback=${key}`;
          const response = await page.goto(url);
          assert.equal(response?.status(), 200);
          assert.match(await page.textContent('body'), /landed/);
          const log = await (await request.get(`${baseURL}/fx/forward-log?key=${key}`)).json();
          assert.deepEqual(log.lines, proxied ? [`http GET ${url}`] : [], JSON.stringify(log));
        } finally {
          await browser.close();
        }
      });
    });
  }
}
