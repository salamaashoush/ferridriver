// One object per page and per frame, as Playwright's client gives:
// the frame a call returns is the frame another call returned, and the
// main frame leads page.frames().
import { test, expect } from '@ferridriver/test';
import type { Frame, Request, Response } from '@ferridriver/test';

test('pages and frames keep their identity', async ({ page, context }) => {
  await page.setContent('<iframe srcdoc="<p>child</p>"></iframe>');
  await expect.poll(() => page.frames().length).toBe(2);
  const main = page.mainFrame();
  const [first, child] = page.frames();
  expect(main === page.mainFrame()).toBe(true);
  expect(first === main).toBe(true);
  expect(child.parentFrame() === main).toBe(true);
  expect(main.childFrames()[0] === child).toBe(true);
  expect(main.page() === page).toBe(true);
  expect(child.page() === page).toBe(true);
  expect(page.locator('iframe').page() === page).toBe(true);
  expect((await context.pages()).includes(page)).toBe(true);
  const iframe = await page.locator('iframe').elementHandle();
  expect((await iframe.contentFrame()) === child).toBe(true);
});

test('a frame event hands over the frame page.frames() knows', async ({ page }) => {
  await page.setContent('<p>main</p>');
  const attached = page.waitForEvent('frameattached');
  await page.evaluate(() => {
    const iframe = document.createElement('iframe');
    iframe.srcdoc = '<p>late</p>';
    document.body.appendChild(iframe);
  });
  const frame = await attached as Frame;
  expect(page.frames().includes(frame)).toBe(true);
});

test('a request and its response are the same objects wherever they come from', async ({ page, context }) => {
  const started: Request[] = [];
  const finished: Request[] = [];
  const responses: Response[] = [];
  const ofContext: Request[] = [];
  page.on('request', request => started.push(request));
  page.on('response', response => responses.push(response));
  page.on('requestfinished', request => finished.push(request));
  context.on('request', request => ofContext.push(request));
  await page.goto('/fx/landed');
  const [sent, response] = await Promise.all([
    page.waitForRequest('**/fx/redirect**'),
    page.waitForResponse(candidate => candidate.ok() && candidate.request().redirectedFrom() !== null),
    page.evaluate(() => fetch('/fx/redirect').then(answer => answer.text())),
  ]);
  const landed = response.request();
  await expect.poll(() => finished.includes(sent) && finished.includes(landed)).toBe(true);
  expect(finished.every(request => started.includes(request))).toBe(true);
  expect(new Set(started).size).toBe(started.length);
  expect(ofContext.every((request, index) => request === started[index])).toBe(true);
  expect(ofContext).toHaveLength(started.length);
  expect(responses.includes(response)).toBe(true);
  expect(landed.redirectedFrom() === sent).toBe(true);
  expect(sent.redirectedTo() === landed).toBe(true);
  expect((await landed.response()) === response).toBe(true);
  expect((await page.requests()).includes(landed)).toBe(true);
});

test('context.browser() is the browser the context came from', async ({ browser, context }) => {
  expect(context.browser() === context.browser()).toBe(true);
  expect(context.browser() === browser).toBe(true);
});
