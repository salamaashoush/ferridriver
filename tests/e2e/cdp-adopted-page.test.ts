import { test, expect } from '@ferridriver/test';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { runOnceAcrossProjects } from './helpers/projects';

for (const hostname of ['127.0.0.1', 'localhost']) {
test(`attaching an existing ${hostname === 'localhost' ? 'cross-process' : 'same-process'} frame retains its document and ownership`, async ({}, info) => {
  runOnceAcrossProjects();
  // A persistent context is the browser's default context, the one a
  // connection adopts pages from; a page of a context another client
  // created stays that client's.
  const profile = info.outputPath('profile');
  const owner = await chromium({transport: 'ws'}).launchPersistentContext(profile, {headless: true});
  try {
    const existing = await owner.newPage();
    await existing.goto('http://127.0.0.1:47831/fx/landed');
    await existing.evaluate((hostname: string) => {
      const frame = document.createElement('iframe');
      frame.name = 'existing-remote';
      frame.src = `http://${hostname}:47831/fx/landed`;
      document.body.appendChild(frame);
      return new Promise(resolve => frame.onload = resolve);
    }, hostname);
    const [port] = (await readFile(join(profile, 'DevToolsActivePort'), 'utf8')).split('\n');
    const attached = await chromium().connectOverCDP(`http://127.0.0.1:${port}`);
    try {
      const pages = await attached.contexts()[0].pages();
      const page = pages.find(page => page.url() === existing.url());
      expect(Boolean(page)).toBe(true);
      const frame = page!.frame('existing-remote');
      expect(Boolean(frame)).toBe(true);
      expect(await frame!.evaluate(() => location.hostname)).toBe(hostname);
      expect(frame!.parentFrame()!.url()).toBe(page!.url());
    } finally {
      await attached.close();
    }
    expect(existing.isClosed()).toBe(false);
    expect(await existing.frame('existing-remote')!.evaluate(() => location.hostname)).toBe(hostname);
  } finally {
    await owner.close();
  }
});

}

test('an attached existing tab has a main frame and completes navigation', async () => {
  runOnceAcrossProjects();
  const owner = await chromium({ transport: 'ws' }).launch({ headless: true });
  try {
    await owner.newPage();
    const protocol = await owner.newBrowserCDPSession();
    const commandLine = await protocol.send('Browser.getBrowserCommandLine') as { arguments: string[] };
    const profileArg = commandLine.arguments.find(arg => arg.startsWith('--user-data-dir='));
    expect(profileArg).toBeTruthy();
    const profile = profileArg!.slice('--user-data-dir='.length);
    const [port] = (await readFile(join(profile, 'DevToolsActivePort'), 'utf8')).split('\n');
    await protocol.detach();
    const browser = await chromium().connectOverCDP(`http://127.0.0.1:${port}`);
    try {
      const [page] = await browser.contexts()[0].pages();
      expect(page).toBeTruthy();
      expect(await page.locator('body').count()).toBe(1);
      const html = '<input id="name"><button onclick="document.title=document.querySelector(\'#name\').value">Save</button>';
      await page.goto(`data:text/html,${encodeURIComponent(html)}`, { timeout: 2000 });
      await page.locator('#name').fill('sashoush');
      await page.getByRole('button', { name: 'Save' }).click();
      expect(await page.title()).toBe('sashoush');
    } finally {
      await browser.close();
    }
  } finally {
    await owner.close();
  }
});

test('an attached existing tab gets the media emulation a new page would', async () => {
  runOnceAcrossProjects();
  // The switch makes Chromium report a host that prefers reduced motion,
  // which the owner's page shows once its own emulation is cleared.
  const owner = await chromium({ transport: 'ws' }).launch({ headless: true, args: ['--force-prefers-reduced-motion'] });
  try {
    const existing = await owner.newPage();
    await existing.emulateMedia({ reducedMotion: null });
    await existing.setContent('<p>existing</p>');
    const reduced = () => matchMedia('(prefers-reduced-motion: reduce)').matches;
    expect(await existing.evaluate(reduced)).toBe(true);
    const protocol = await owner.newBrowserCDPSession();
    const commandLine = await protocol.send('Browser.getBrowserCommandLine') as { arguments: string[] };
    const profile = commandLine.arguments.find(arg => arg.startsWith('--user-data-dir='))!.slice('--user-data-dir='.length);
    const [port] = (await readFile(join(profile, 'DevToolsActivePort'), 'utf8')).split('\n');
    await protocol.detach();
    const attached = await chromium().connectOverCDP(`http://127.0.0.1:${port}`);
    try {
      const [page] = await attached.contexts()[0].pages();
      expect(await page.evaluate(reduced)).toBe(false);
      expect(await page.evaluate(() => matchMedia('(prefers-color-scheme: light)').matches)).toBe(true);
    } finally {
      await attached.close();
    }
  } finally {
    await owner.close();
  }
});

test('frames without scripts stay usable after another client left the page', async () => {
  runOnceAcrossProjects();
  const server = await chromium().launchServer({ headless: true });
  const stays = await chromium().connectOverCDP(server.wsEndpoint());
  const leaves = await chromium().connectOverCDP(server.wsEndpoint());
  try {
    const page = await stays.contexts()[0].newPage();
    await page.addInitScript(() => ((window as any).seeded = true));
    await expect.poll(async () => (await leaves.contexts()[0].pages()).length).toBeGreaterThan(1);
    await leaves.close();

    const started = Date.now();
    await page.setContent('<iframe name="quiet" srcdoc="<button>Inside</button>"></iframe>');
    const frame = page.frame('quiet')!;
    expect(await frame.evaluate(() => (window as any).seeded)).toBe(true);
    await page.screenshot();
    // Each frame used to cost two seconds, several times over.
    expect(Date.now() - started).toBeLessThan(2000);
  } finally {
    await stays.close();
    await server.close();
  }
});
