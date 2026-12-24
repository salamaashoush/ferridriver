import { test, expect } from '@ferridriver/test';

type Exposed = Record<string, (...args: unknown[]) => Promise<unknown>>;

test('an exposed function can wait for what a later call does', async ({ page }) => {
  let open!: () => void;
  const opened = new Promise<void>(resolve => { open = resolve; });
  await page.exposeFunction('waitUntilOpen', async () => {
    await opened;
    return 'opened';
  });
  await page.exposeFunction('open', () => open());
  await page.goto('/fx/inner');
  const answer = await page.evaluate(() => {
    const exposed = window as unknown as Exposed;
    const both = Promise.all([exposed.waitUntilOpen(), exposed.open()]).then(([first]) => first);
    const stuck = new Promise(resolve => setTimeout(() => resolve('stuck'), 5000));
    return Promise.race([both, stuck]);
  });
  expect(answer).toBe('opened');
});

test('calls of exposed functions start in the order they were made', async ({ page }) => {
  const started: number[] = [];
  await page.exposeFunction('start', async (index: number) => {
    started.push(index);
    await new Promise(resolve => setTimeout(resolve, index % 3));
    return index;
  });
  await page.goto('/fx/inner');
  const answers = await page.evaluate(() => {
    const exposed = window as unknown as Exposed;
    return Promise.all(Array.from({ length: 40 }, (_, index) => exposed.start(index)));
  });
  const inOrder = Array.from({ length: 40 }, (_, index) => index);
  expect(started).toEqual(inOrder);
  expect(answers).toEqual(inOrder);
});
