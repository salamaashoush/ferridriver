import { afterAll, beforeAll, describe, expect, it } from "bun:test";
import { type Browser } from "../index.js";
import { launchForBackend } from "./_helpers.js";

const BACKENDS: string[] = process.env.FERRIDRIVER_BACKEND
  ? [process.env.FERRIDRIVER_BACKEND]
  : ["cdp-pipe", "cdp-raw", "bidi", "webkit"];

const SCRIPT = "self.answer = 42; self.addEventListener('install', () => self.skipWaiting());";

for (const backend of BACKENDS) {
  describe(`a live context [${backend}]`, () => {
    let browser: Browser;
    let server: ReturnType<typeof Bun.serve>;

    beforeAll(async () => {
      browser = await launchForBackend(backend);
      server = Bun.serve({
        port: 0,
        fetch: (request) =>
          request.url.endsWith("/worker.js")
            ? new Response(SCRIPT, { headers: { "content-type": "text/javascript" } })
            : new Response(request.headers.get("user-agent")),
      });
    });
    afterAll(async () => {
      await browser.close();
      await server.stop(true);
    });

    it("changes its user agent, and not the browser's", async () => {
      const own = browser.userAgent();
      const context = browser.newContext();
      const page = await context.newPage();
      await page.goto(server.url.href);
      expect(await page.textContent("body")).toBe(own);
      await context.setUserAgent("acme-updated");
      await page.goto(server.url.href);
      expect(await page.textContent("body")).toBe("acme-updated");
      expect(browser.userAgent()).toBe(own);
      await context.close();
    });

    it("lists its service workers", async () => {
      const context = browser.newContext();
      const page = await context.newPage();
      await page.goto(server.url.href);
      expect(context.serviceWorkers()).toEqual([]);
      if (backend.startsWith("cdp")) {
        const started = context.waitForEvent("serviceworker");
        await page.evaluate("navigator.serviceWorker.register('/worker.js').then(() => null)");
        const worker = (await started) as any;
        expect(worker.url()).toBe(`${server.url.href}worker.js`);
        expect(context.serviceWorkers().length).toBe(1);
        expect(await worker.evaluate("self.answer")).toBe(42);
      }
      await context.close();
    });
  });
}
