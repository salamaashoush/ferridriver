import { afterAll, beforeAll, describe, expect, it } from "bun:test";
import { type Browser } from "../index.js";
import { launchForBackend } from "./_helpers.js";

const BACKENDS: string[] = process.env.FERRIDRIVER_BACKEND
  ? [process.env.FERRIDRIVER_BACKEND]
  : ["cdp-pipe", "cdp-raw", "juggler", "bidi", "webkit"];

const MOCKS = `
mocks:
  - id: order
    match: { method: GET, url: /orders/:id }
    response: { status: 200, headers: { content-type: application/json }, body: '{"ok":true}' }
`;

for (const backend of BACKENDS) {
  describe(`routeMock [${backend}]`, () => {
    let browser: Browser;
    let server: ReturnType<typeof Bun.serve>;
    beforeAll(async () => {
      browser = await launchForBackend(backend);
      server = Bun.serve({ port: 0, fetch: (r) => new Response("real", { status: new URL(r.url).pathname === "/" ? 200 : 404 }) });
    });
    afterAll(async () => {
      await browser.close();
      await server.stop(true);
    });

    it("answers from the mocks, counts it, and lets go", async () => {
      const context = browser.newContext();
      const page = await context.newPage();
      const mocks = await context.routeMock({ yaml: MOCKS, notFound: { status: 501 }, url: "**/orders/**", trackUnmatched: true });
      await page.goto(server.url.href);
      const status = (path: string) => page.evaluate(`fetch(${JSON.stringify(path)}).then(r => r.status)`);
      expect([await status("/orders/7"), await status("/orders/7/lines")]).toEqual([200, 501]);
      expect(mocks.stats()).toEqual({ hits: 1, misses: 1, networkErrors: 0, upstreamPatches: 0, canariesApplied: 0 });
      expect(mocks.verify("order", "once")).toBe(1);
      expect(mocks.unmatched().requests[0].path).toBe("/orders/7/lines");
      await mocks.dispose();
      expect(await status("/orders/7")).toBe(404);
      await context.close();
    });
  });
}
