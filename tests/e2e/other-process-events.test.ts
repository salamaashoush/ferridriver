// What a frame of another site and a worker do happens outside the page's own
// process, and the page tells of it all the same.
import { test as base, expect } from '@ferridriver/test';

const test = base.extend<{ page: any }>({
  // Chromium keeps two loopback sites in one process unless told not to.
  page: async ({ page, browserName, baseURL }, use, testInfo) => {
    if (browserName !== 'chromium') return use(page);
    const transport = testInfo.project.name.endsWith('ws') ? 'ws' : 'pipe';
    const browser = await chromium({ transport }).launch({ headless: true, args: ['--site-per-process'] });
    const context = await browser.newContext({ baseURL });
    await use(await context.newPage());
    await browser.close();
  },
});

const OTHER_SITE = 'http://localhost:47831';

async function otherSite(page: any) {
  await page.goto('/fx/inner');
  await page.evaluate(async (url: string) => {
    const frame = document.createElement('iframe');
    frame.src = url;
    const loaded = new Promise(done => (frame.onload = done));
    document.body.append(frame);
    await loaded;
  }, `${OTHER_SITE}/fx/inner?frame`);
  const frame = page.frames().find((frame: any) => frame.url().startsWith(OTHER_SITE));
  await frame.waitForLoadState();
  return frame;
}

test('requests of a frame of another site are told of once', async ({ page }) => {
  const seen: string[] = [];
  const note = (what: string) => (subject: any) => {
    const url = new URL(subject.url());
    if (url.hostname === 'localhost') seen.push(`${what} ${url.pathname}${url.search}`);
  };
  page.on('request', note('request'));
  page.on('response', note('response'));
  page.on('requestfinished', note('finished'));
  const frame = await otherSite(page);
  const [response] = await Promise.all([
    page.waitForResponse('**/fx/late-body**'),
    frame.evaluate(() => fetch('/fx/late-body?ms=1&bytes=10').then(answer => answer.text())),
  ]);
  expect(await response.text()).toBe('xxxxxxxxxx');
  expect(response.request().frame().url()).toBe(frame.url());
  const each = (path: string) => [`request ${path}`, `response ${path}`, `finished ${path}`];
  await expect.poll(() => seen.length).toBeGreaterThanOrEqual(6);
  expect(seen).toEqual([...each('/fx/inner?frame'), ...each('/fx/late-body?ms=1&bytes=10')]);
});

test('console messages and errors of a frame of another site are the page\'s', async ({ page }) => {
  const frame = await otherSite(page);
  const [message, error] = await Promise.all([
    page.waitForEvent('console'),
    page.waitForEvent('pageerror'),
    frame.evaluate(() => {
      console.log('from afar', 42);
      setTimeout(() => {
        throw new Error('thrown afar');
      });
    }),
  ]);
  expect(message.text()).toBe('from afar 42');
  expect(await message.args()[1].jsonValue()).toBe(42);
  expect(error.message).toBe('thrown afar');
});

test('a file chooser opened in a frame of another site takes files', async ({ page }) => {
  const frame = await otherSite(page);
  await frame.evaluate(() => {
    document.body.innerHTML = '<input type="file">';
  });
  const [chooser] = await Promise.all([page.waitForEvent('filechooser'), frame.locator('input').click()]);
  await chooser.setFiles({ name: 'far.txt', mimeType: 'text/plain', buffer: Buffer.from('far') });
  expect(await frame.evaluate(() => document.querySelector('input')!.files![0].name)).toBe('far.txt');
});

test('requests of a dedicated worker are told of', async ({ page }) => {
  await page.goto('/fx/inner');
  const [response] = await Promise.all([
    page.waitForResponse('**/fx/late-body**'),
    page.evaluate(() => {
      const script = `fetch('${location.origin}/fx/late-body?ms=1&bytes=7').then(answer => answer.text()).then(postMessage)`;
      const worker = new Worker(URL.createObjectURL(new Blob([script], { type: 'text/javascript' })));
      return new Promise(done => (worker.onmessage = done as any));
    }).then(() => null),
  ]);
  expect(await response.text()).toBe('xxxxxxx');
  expect(response.request().resourceType()).toBe('fetch');
});
