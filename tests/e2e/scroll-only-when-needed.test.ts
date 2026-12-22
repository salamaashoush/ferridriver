// An action scrolls to its element only when it has to. Anything that compares positions before and
// after relies on it.

import { test, expect } from '@ferridriver/test';
import type { Page } from '@ferridriver/test';

test.beforeEach(({ page }) => page.setViewportSize({ width: 800, height: 600 }));

const scroll = (page: Page) => page.evaluate(() => [scrollX, scrollY]);

test('an element in view stays where it is', async ({ page }) => {
  await page.setContent(`<body style="margin:0;height:3000px;width:3000px">
    <button style="position:absolute;top:400px;left:20px;height:30px">x</button>`);
  const button = page.locator('button');
  await button.scrollIntoViewIfNeeded();
  await button.click();
  await button.click({ force: true });
  await button.hover();
  await button.click({ button: 'right' });
  expect(await scroll(page)).toEqual([0, 0]);
  await page.evaluate(() => scrollTo(0, 100));
  await button.click();
  expect(await scroll(page)).toEqual([0, 100]);
});

test('an element out of view is brought to the middle', async ({ page }) => {
  await page.setContent(`<body style="margin:0;height:5000px">
    <button style="position:absolute;top:2000px;left:0;height:100px">x</button>`);
  await page.locator('button').scrollIntoViewIfNeeded();
  expect(await scroll(page)).toEqual([0, 1750]);
});

test('an element cut off is moved only as far as it takes', async ({ page }) => {
  await page.setContent(`<body style="margin:0;height:5000px">
    <button style="position:absolute;top:550px;left:0;height:100px">x</button>`);
  await page.locator('button').scrollIntoViewIfNeeded();
  expect(await scroll(page)).toEqual([0, 50]);
});

test('an element hidden in a scrolled box is found there', async ({ page }) => {
  await page.setContent(`<body style="margin:0;height:3000px">
    <div id="box" style="position:absolute;top:100px;height:200px;width:200px;overflow:auto">
      <div style="height:1000px"></div><button style="display:block;height:20px">x</button><div style="height:1000px"></div>
    </div>`);
  await page.locator('button').click();
  expect(await scroll(page)).toEqual([0, 0]);
  const top = await page.evaluate(() => document.querySelector('#box')!.scrollTop);
  expect(top).toBeGreaterThan(850);
  expect(top).toBeLessThan(950);
  await page.locator('button').click();
  expect(await page.evaluate(() => document.querySelector('#box')!.scrollTop)).toBe(top);
});

test('an element in a frame out of view is reached', async ({ page }) => {
  await page.setContent(`<body style="margin:0;height:5000px">
    <iframe style="position:absolute;top:2500px;border:0;width:300px;height:300px"
      srcdoc="<body style='margin:0'><button onclick='this.textContent=1' style='position:absolute;top:50px'>x</button>"></iframe>`);
  const button = page.frameLocator('iframe').locator('button');
  await button.click();
  await expect(button).toHaveText('1');
});
