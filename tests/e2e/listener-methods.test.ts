import { test, expect, type Page } from '@ferridriver/test';

const METHODS = ['on', 'once', 'addListener', 'prependListener', 'off', 'removeListener'];

const check = async (target: any, event: string, fire: () => Promise<unknown>) => {
  for (const method of METHODS) expect(typeof target[method], method).toBe('function');
  const heard: string[] = [];
  const kept = () => heard.push('kept');
  const removed = () => heard.push('removed');
  const chained = target.on(event, kept).addListener(event, removed).prependListener(event, () => heard.push('first'));
  expect(chained).toBe(target);
  expect(target.off(event, removed)).toBe(target);
  await fire();
  await expect.poll(() => heard.slice(0, 2)).toEqual(['first', 'kept']);
  target.off(event);
  heard.length = 0;
  await fire();
  expect(heard).toEqual([]);
};

test('a worker has the listener methods of Playwright', async ({ page }) => {
  const [worker] = await Promise.all([
    page.waitForEvent('worker'),
    page.evaluate(() => {
      (window as any).worker = new Worker(URL.createObjectURL(
        new Blob(["onmessage = () => console.log('x');"], { type: 'application/javascript' })));
    }),
  ]);
  await check(worker, 'console', () => Promise.all([
    page.waitForEvent('console'),
    page.evaluate(() => (window as any).worker.postMessage(0)),
  ]));
});

test('a CDP session has them, for one method and for all', async ({ page, context, browserName }) => {
  test.skip(browserName !== 'chromium', 'CDP sessions exist on Chromium only');
  const session = await context.newCDPSession(page);
  await session.send('Runtime.enable');
  const fire = async () => {
    await page.evaluate(() => console.log('x'));
    await session.send('Runtime.evaluate', { expression: '1' });
  };
  await check(session, 'Runtime.consoleAPICalled', fire);
  await check(session, 'event', fire);
});

test('the debugger has them', async ({ context }) => {
  const paused = context.debugger;
  for (const method of METHODS) expect(typeof (paused as any)[method], method).toBe('function');
  const listener = () => {};
  expect(paused.on('pausedstatechanged', listener).prependListener('pausedstatechanged', listener).off('pausedstatechanged')).toBe(paused);
});

test('removeAllListeners waits for the listeners that are running', async ({ page, context }) => {
  for (const emitter of [page, context as unknown as Page]) {
    let heard = () => {};
    const running = new Promise<void>(resolve => (heard = resolve));
    let finish = () => {};
    let finished = false;
    emitter.on('console', async () => {
      heard();
      await new Promise<void>(resolve => (finish = resolve));
      finished = true;
    });
    await page.evaluate(() => console.log('x'));
    await running;
    let waited = false;
    const removed = emitter.removeAllListeners('console', { behavior: 'wait' }).then(() => (waited = true));
    await page.evaluate(() => 0);
    expect(waited).toBe(false);
    finish();
    await removed;
    expect(finished).toBe(true);
  }
});
