import { test, expect } from '@ferridriver/test';

const TYPES: Record<string, string> = {
  '/fx/resources': 'document',
  '/fx/resources/style.css': 'stylesheet',
  '/fx/resources/script.js': 'script',
  '/fx/resources/image.svg': 'image',
  '/fx/resources/xhr': 'xhr',
  '/fx/resources/fetch': 'fetch',
};

test('a request names its resource type as Playwright does', async ({ page }) => {
  const seen: Record<string, string> = {};
  page.on('request', request => {
    const path = new URL(request.url()).pathname;
    if (path in TYPES) seen[path] = request.resourceType();
  });
  await page.goto('/fx/resources');
  await expect.poll(() => Object.keys(seen).length).toBe(Object.keys(TYPES).length);
  expect(seen).toEqual(TYPES);
});
