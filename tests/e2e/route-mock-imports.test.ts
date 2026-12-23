// The mocking library's entry points are all served natively, and what
// they export is one registry whichever path it came from.
import { test, expect } from '@ferridriver/test';

const ORIGIN = 'http://127.0.0.1:47831';

test('handlers from each entry point answer the page', async ({ page }) => {
  const main: any = await import('ferrimock' as any);
  const { http, HttpResponse } = await import('ferrimock/http' as any);
  const { graphql } = await import('ferrimock/graphql' as any);
  const { delay } = await import('ferrimock/utils/delay' as any);
  expect(http).toBe(main.http);
  for (const path of ['ws', 'sse', 'utils/bypass', 'utils/passthrough'])
    expect(typeof (await import(`ferrimock/${path}`))).toBe('object');

  http.get(`${ORIGIN}/mocked/:name`, async ({ params }: any) => {
    await delay(5);
    return HttpResponse.json({ hello: params.name });
  });
  graphql.query('Cart', () => HttpResponse.json({ data: { items: 3 } }));
  await page.routeMock();

  await page.goto(`${ORIGIN}/fx/landed`);
  const got = await page.evaluate(async () => [
    await (await fetch('/mocked/acme')).json(),
    await (await fetch('/graphql', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ query: 'query Cart { items }', operationName: 'Cart' }) })).json(),
  ]);
  expect(got).toEqual([{ hello: 'acme' }, { data: { items: 3 } }]);
});

test('the handle says what was answered, and takes the mocks away', async ({ page, context, browser }) => {
  const { http, HttpResponse } = await import('ferrimock' as any);
  http.get(`${ORIGIN}/orders/:id`, ({ params }: any) => HttpResponse.json({ id: params.id }));
  const mocks = await context.routeMock({ url: `${ORIGIN}/orders/**`, notFound: { status: 501, body: 'none' }, trackUnmatched: true });

  await page.goto(`${ORIGIN}/fx/landed`);
  const status = (path: string) => page.evaluate(async (path: string) => (await fetch(path)).status, path);
  expect([await status('/orders/7'), await status('/orders/7/lines'), await status('/fx/landed')]).toEqual([200, 501, 200]);

  expect(mocks.mockCount()).toBe(1);
  expect(mocks.stats()).toEqual({ hits: 1, misses: 1, networkErrors: 0, upstreamPatches: 0, canariesApplied: 0 });
  const [served] = mocks.coverage().served;
  expect(mocks.verify(served.mockId, 'once')).toBe(1);
  expect(() => mocks.verify(served.mockId, 'never')).toThrow();
  expect(mocks.unmatched().requests.map(({ method, path }) => `${method} ${path}`)).toEqual(['GET /orders/7/lines']);
  expect(context.activeMocks()).toHaveLength(1);
  const elsewhere = await browser.newContext();
  expect(elsewhere.activeMocks()).toEqual([]);
  expect(await elsewhere.clearMocks()).toBe(0);
  await elsewhere.close();
  expect(context.activeMocks()).toHaveLength(1);

  await mocks.dispose();
  expect(context.activeMocks()).toEqual([]);
  expect(await status('/orders/7')).toBe(404);
});
