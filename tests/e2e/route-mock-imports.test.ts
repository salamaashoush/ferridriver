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
  await (page as any).routeMock();

  await page.goto(`${ORIGIN}/fx/landed`);
  const got = await page.evaluate(async () => [
    await (await fetch('/mocked/acme')).json(),
    await (await fetch('/graphql', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ query: 'query Cart { items }', operationName: 'Cart' }) })).json(),
  ]);
  expect(got).toEqual([{ hello: 'acme' }, { data: { items: 3 } }]);
});
