// What a `page.route` handler is given and what it may answer with. A handler
// that fails is in tests/integration/uncaught-errors.test.mjs.

import { describe, expect, test } from '@ferridriver/test';
import type { Page, Request, Route } from '@ferridriver/test';

const post = (page: Page, path: string, body: string) =>
  page.evaluate(
    ([to, text]: string[]) =>
      fetch(to, { method: 'POST', body: text, headers: { 'content-type': 'application/json' } }).then(
        response => response.text(),
        () => 'failed',
      ),
    [path, body],
  );

describe('route handler arguments', () => {
  test.beforeEach(async ({ page }) => {
    await page.goto('/fx/landed');
  });

  test('page.route and context.route hand over the route and its request', async ({ page, context }) => {
    const seen: string[] = [];
    const handler = (from: string) => (route: Route, request: Request) => {
      seen.push(`${from} ${request.method()} ${new URL(request.url()).pathname} ${request === route.request()}`);
      return route.fulfill({ body: from });
    };
    await page.route('**/fx/of-page', handler('page'));
    await context.route('**/fx/of-context', handler('context'));
    expect(await post(page, '/fx/of-page', '{}')).toBe('page');
    expect(await post(page, '/fx/of-context', '{}')).toBe('context');
    expect(seen).toEqual(['page POST /fx/of-page true', 'context POST /fx/of-context true']);
  });

  test('the request of a route is the one of the request event', async ({ page, context }) => {
    const told: Request[] = [];
    page.on('request', request => told.push(request));
    const routed: Request[] = [];
    const take = (route: Route, request: Request) => {
      routed.push(request);
      return route.fulfill({ contentType: 'text/html', body: 'routed' });
    };
    await page.route('**/fx/of-page', take);
    await context.route('**/fx/of-context', take);
    await post(page, '/fx/of-page', '{}');
    await post(page, '/fx/of-context', '{}');
    for (const path of ['/fx/of-page', '/fx/of-context']) {
      const [request] = routed.filter(it => it.url().endsWith(path));
      expect(request, path).toBeTruthy();
      expect(told.includes(request), path).toBe(true);
      expect(request.isNavigationRequest(), path).toBe(false);
      expect(request.frame() === page.mainFrame(), path).toBe(true);
    }
  });

  test('a document that is routed is a navigation of its frame', async ({ page, context }) => {
    const told: Request[] = [];
    page.on('request', request => told.push(request));
    const routed: Request[] = [];
    const seen: unknown[] = [];
    await context.route('**/document*', (route, request) => {
      routed.push(request);
      seen.push([request.isNavigationRequest(), request.frame() === page.mainFrame(), request.resourceType()]);
      return route.fulfill({ contentType: 'text/html', body: 'routed' });
    });
    // The second is another site's, for which the browser may change process.
    for (const url of ['/fx/document', 'http://other.example.com/document']) {
      const response = await page.goto(url);
      expect(response!.request() === routed.at(-1), url).toBe(true);
      expect(told.includes(routed.at(-1)!), url).toBe(true);
    }
    expect(seen).toEqual([
      [true, true, 'document'],
      [true, true, 'document'],
    ]);
  });

  test('what a handler overrides shows on the request', async ({ page }) => {
    const told: Request[] = [];
    page.on('request', request => told.push(request));
    const seen: unknown[] = [];
    const read = (request: Request) => ({
      method: request.method(),
      path: new URL(request.url()).pathname,
      body: request.postData(),
      header: request.headers()['x-by'] ?? null,
    });
    await page.route('**/fx/*', (route, request) => {
      seen.push(read(request));
      return route.fulfill({ body: 'last' });
    });
    await page.route('**/fx/*', (route, request) => {
      seen.push(read(request));
      return route.fallback({ headers: { 'X-By': 'second' }, postData: 'changed' });
    });
    await page.route('**/fx/asked', (route, request) => {
      seen.push(read(request));
      return route.fallback({ method: 'PUT', url: request.url().replace('asked', 'moved') });
    });
    expect(await post(page, '/fx/asked', 'sent')).toBe('last');
    const last = { method: 'PUT', path: '/fx/moved', body: 'changed', header: 'second' };
    expect(seen).toEqual([
      { method: 'POST', path: '/fx/asked', body: 'sent', header: null },
      { method: 'PUT', path: '/fx/moved', body: 'sent', header: null },
      last,
    ]);
    expect(read(told.at(-1)!)).toEqual(last);
    expect((await told.at(-1)!.allHeaders())['x-by']).toBe('second');
  });

  test('continue leaves the headers only a browser may set', async ({ page, context }) => {
    await context.addCookies([{ name: 'sid', value: 'sashoush', url: new URL(page.url()).origin }]);
    await page.route('**/_api/sent', route =>
      route.continue({ headers: { 'x-by': 'handler', cookie: 'sid=forged' } }),
    );
    const { headers } = JSON.parse(await post(page, '/_api/sent', '{}')) as { headers: Record<string, string> };
    expect(headers).toMatchObject({ 'x-by': 'handler', cookie: 'sid=sashoush', host: new URL(page.url()).host });
  });

  test('the request of a route is a whole Request', async ({ page }) => {
    let read: Record<string, unknown> = {};
    await page.route('**/fx/whole', async (route, request) => {
      read = {
        json: request.postDataJSON(),
        buffer: request.postDataBuffer()?.toString('utf8'),
        header: await request.headerValue('content-type'),
        listed: (await request.headersArray()).some(({ name }) => name.toLowerCase() === 'content-type'),
        all: (await request.allHeaders())['content-type'],
        redirectedFrom: request.redirectedFrom(),
        failure: request.failure(),
      };
      await route.fulfill({ body: 'read' });
    });
    expect(await post(page, '/fx/whole', '{"save":7}')).toBe('read');
    expect(read).toEqual({
      json: { save: 7 },
      buffer: '{"save":7}',
      header: 'application/json',
      listed: true,
      all: 'application/json',
      redirectedFrom: null,
      failure: null,
    });
  });

  test('the request can still be read once the route is answered', async ({ page }) => {
    let after = '';
    await page.route('**/fx/answered', async route => {
      await route.fulfill({ body: 'done' });
      after = `${route.request().method()} ${new URL(route.request().url()).pathname}`;
    });
    expect(await post(page, '/fx/answered', '{}')).toBe('done');
    await expect.poll(() => after).toBe('POST /fx/answered');
  });

  test('every answer is a promise, and a second one is refused', async ({ page }) => {
    const refused: string[] = [];
    await page.route('**/fx/twice', async route => {
      const first = route.fulfill({ body: 'once' });
      expect(first).toBeInstanceOf(Promise);
      await first;
      for (const again of [() => route.continue(), () => route.fallback(), () => route.abort(), () => route.fulfill()]) {
        await again().catch((error: Error) => refused.push(error.message));
      }
    });
    expect(await post(page, '/fx/twice', '{}')).toBe('once');
    await expect.poll(() => refused).toHaveLength(4);
    for (const message of refused) expect(message).toContain('already handled');
  });
});

describe('route overrides', () => {
  test.beforeEach(async ({ page }) => {
    await page.goto('/fx/landed');
  });

  for (const answer of ['continue', 'fallback'] as const) {
    test(`route.${answer} takes a body of bytes along with the other overrides`, async ({ page }) => {
      await page.route('**/fx/rewritten-from', (route, request) =>
        route[answer]({
          url: request.url().replace('/fx/rewritten-from', '/_api/echo'),
          headers: { ...request.headers(), 'x-rewritten': 'yes', 'x-dropped': undefined as unknown as string },
          postData: Buffer.from('{"sent":"as bytes"}'),
        }),
      );
      const echoed = await post(page, '/fx/rewritten-from', '{"sent":"as text"}');
      expect(echoed).toContain('as bytes');
      expect(String(echoed).toLowerCase()).toContain('x-rewritten');
      expect(String(echoed).toLowerCase()).not.toContain('x-dropped');
    });
  }

  test('an override of the wrong type is refused rather than left out', async ({ page }) => {
    let refused = '';
    await page.route('**/fx/wrong-type', async route => {
      await route.continue({ method: 7 as unknown as string }).catch((error: Error) => {
        refused = error.name;
      });
      await route.fulfill({ body: 'mocked' });
    });
    expect(await post(page, '/fx/wrong-type', '{}')).toBe('mocked');
    expect(refused).toBe('TypeError');
  });
});

describe('unroute', () => {
  test.beforeEach(async ({ page }) => {
    await page.goto('/fx/landed');
  });

  test('takes away the registration of the given url, not another of the same handler', async ({ page, context }) => {
    for (const owner of [page, context]) {
      const handler = (route: Route) => route.fulfill({ body: 'mocked' });
      const paths = ['/fx/shared-a', '/fx/shared-b', '/fx/shared-c'];
      for (const path of paths) await owner.route(`**${path}`, handler);
      await owner.unroute('**/fx/shared-b', handler);
      const bodies = [];
      for (const path of paths) bodies.push((await post(page, path, '{}')) === 'mocked');
      expect(bodies).toEqual([true, false, true]);
      await owner.unrouteAll();
    }
  });

  test('leaves the other handlers of a predicate in place', async ({ page, context }) => {
    for (const owner of [page, context]) {
      const predicate = (url: URL) => url.pathname === '/fx/by-predicate';
      const older = (route: Route) => route.fulfill({ body: 'older' });
      const newer = (route: Route) => route.fulfill({ body: 'newer' });
      await owner.route(predicate, older);
      await owner.route(predicate, newer);
      expect(await post(page, '/fx/by-predicate', '{}')).toBe('newer');
      await owner.unroute(predicate, newer);
      expect(await post(page, '/fx/by-predicate', '{}')).toBe('older');
      await owner.unroute(predicate);
      expect(['older', 'newer']).not.toContain(await post(page, '/fx/by-predicate', '{}'));
    }
  });
});
