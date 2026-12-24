import { test, expect } from '@ferridriver/test';

test('disposing an init script leaves the ones added after it', async ({ page }) => {
  const add = (name: string) => page.addInitScript(`window.ran = [...(window.ran || []), '${name}']`);
  const ran = async () => {
    await page.goto('/fx/inner');
    return page.evaluate(() => (window as unknown as { ran?: string[] }).ran ?? []);
  };
  const first = await add('first');
  const second = await add('second');
  await first.dispose();
  const third = await add('third');
  expect(await ran()).toEqual(['second', 'third']);
  await second.dispose();
  expect(await ran()).toEqual(['third']);
  await third.dispose();
  expect(await ran()).toEqual([]);
});
