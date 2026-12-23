import { afterAll, beforeAll, describe, expect, it } from "bun:test";
import { type Browser } from "../index.js";
import { launchForBackend } from "./_helpers.js";

const BACKENDS: string[] = process.env.FERRIDRIVER_BACKEND
  ? [process.env.FERRIDRIVER_BACKEND]
  : ["cdp-pipe", "cdp-raw", "juggler", "bidi", "webkit"];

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

    it("chains and orders the listeners of a CDP session", async () => {
      if (!backend.startsWith("cdp")) return;
      const context = browser.newContext();
      const page = await context.newPage();
      const session = await context.newCDPSession(page);
      await session.send("Runtime.enable");
      const heard: string[] = [];
      const event = "Runtime.consoleAPICalled";
      const chained = session.on(event, () => heard.push("kept")).prependListener(event, () => heard.push("first"));
      expect(chained).toBe(session);
      await page.evaluate("console.log(1)");
      for (let i = 0; i < 50 && heard.length < 2; i++) await Bun.sleep(20);
      expect(heard).toEqual(["first", "kept"]);
      session.off(event);
      await page.evaluate("console.log(2)");
      await session.send("Runtime.evaluate", { expression: "1" });
      await Bun.sleep(50);
      expect(heard).toHaveLength(2);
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
