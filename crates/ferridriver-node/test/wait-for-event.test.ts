// `page.waitForEvent` / `page.waitForResponse` take their limit from the
// page unless told otherwise, and keep to it whatever the predicate says.

import { describe, it, expect, beforeAll, beforeEach, afterAll, afterEach } from "bun:test";
import { type Browser, type Page, type WebSocket, type Worker } from "../index.js";
import { launchForBackend } from "./_helpers.js";

const BACKENDS: string[] = process.env.FERRIDRIVER_BACKEND
  ? [process.env.FERRIDRIVER_BACKEND]
  : ["cdp-pipe"];

// Settles with "still waiting" where a wait runs on past `ms`.
const within = (ms: number, wait: Promise<unknown>) =>
  Promise.race([
    wait.then(
      () => "resolved",
      (error: Error) => error.message,
    ),
    new Promise<string>(resolve => setTimeout(() => resolve("still waiting"), ms)),
  ]);

for (const backend of BACKENDS) {
  describe(`waitForEvent limits [${backend}]`, () => {
    let browser: Browser;
    let page: Page;

    beforeAll(async () => {
      browser = await launchForBackend(backend);
    });

    beforeEach(async () => {
      page = await browser.newPage();
    });

    afterEach(async () => {
      await page.close();
    });

    afterAll(async () => {
      await browser.close();
    });

    it("setDefaultTimeout limits a wait without a timeout", async () => {
      page.setDefaultTimeout(300);
      expect(await within(5000, page.waitForEvent("console"))).toContain("Timeout 300ms exceeded");
      expect(await within(5000, page.waitForEvent("dialog"))).toContain("Timeout 300ms exceeded");
      expect(await within(5000, page.waitForEvent("console", () => false))).toContain("Timeout 300ms exceeded");
    });

    it("a predicate that turns every event down does not outlast the timeout", async () => {
      const wait = within(5000, page.waitForEvent("console", { predicate: () => false, timeout: 500 }));
      await page.evaluate("const chatter = setInterval(() => console.log('tick'), 5); setTimeout(() => clearInterval(chatter), 1000)");
      expect(await wait).toContain("Timeout 500ms exceeded");
    });

    it("a predicate that never settles does not outlast the timeout", async () => {
      const wait = within(5000, page.waitForEvent("console", { predicate: () => new Promise<boolean>(() => {}), timeout: 500 }));
      await page.evaluate("console.log('heard')");
      expect(await wait).toContain("Timeout 500ms exceeded");
    });

    it("setDefaultTimeout limits context.waitForEvent", async () => {
      const context = page.context();
      context.setDefaultTimeout(300);
      try {
        expect(await within(5000, context.waitForEvent("dialog"))).toContain("Timeout 300ms exceeded");
      } finally {
        context.setDefaultTimeout(30_000);
      }
    });

    it("what the predicate throws rejects the wait", async () => {
      for (const predicate of [
        () => { throw new Error("thrown by the predicate"); },
        () => Promise.reject(new Error("thrown by the predicate")),
      ]) {
        const wait = within(5000, page.waitForEvent("console", { predicate, timeout: 2000 }));
        await page.evaluate("console.log('heard')");
        expect(await wait).toContain("thrown by the predicate");
      }
    });

    it("a timeout of 0 waits without a limit", async () => {
      const wait = within(5000, page.waitForEvent("console", { predicate: message => (message as any).text() === "second", timeout: 0 }));
      await page.evaluate("console.log('first'); setTimeout(() => console.log('second'), 200)");
      expect(await wait).toBe("resolved");
    });

    it("a timeout of 0 waits for a response without a limit", async () => {
      await page.route("**/late", route => route.fulfill({ status: 200, body: "late" }));
      const wait = within(5000, page.waitForResponse("**/late", 0));
      setTimeout(() => page.goto("http://late.test/late").catch(() => {}), 200);
      expect(await wait).toBe("resolved");
    });

    it("a signal ends every wait", async () => {
      const context = page.context();
      for (const wait of [
        (signal: AbortSignal) => page.waitForRequest("**/never", { signal }),
        (signal: AbortSignal) => page.waitForResponse(() => false, { signal }),
        (signal: AbortSignal) => context.waitForEvent("dialog", { signal }),
        (signal: AbortSignal) => browser.waitForEvent("disconnected", { signal, predicate: () => true }),
      ]) {
        const controller = new AbortController();
        const refused = wait(controller.signal).then(() => null, (error: Error) => error);
        setTimeout(() => controller.abort("enough"), 100);
        const error = await refused;
        expect(error?.name).toBe("AbortError");
        expect(error?.cause).toBe("enough");
      }
    });

    it("waitForRequest and waitForResponse take Playwright's options", async () => {
      expect(await within(5000, page.waitForRequest("**/never", { timeout: 300 }))).toContain("Timeout 300ms exceeded");
      expect(await within(5000, page.waitForResponse("**/never", { timeout: 300 }))).toContain("Timeout 300ms exceeded");
    });

    it("context.waitForEvent and browser.waitForEvent ask a predicate", async () => {
      const heard = page.context().waitForEvent("console", {
        predicate: async message => (message as any).text() === "second",
        timeout: 5000,
      });
      await page.evaluate("console.log('first'); console.log('second')");
      expect(((await heard) as any).text()).toBe("second");
      const asked: unknown[] = [];
      const second = browser.waitForEvent("context", context => asked.push(context) === 2);
      const contexts = [browser.newContext(), browser.newContext()];
      expect(await second).toBe(contexts[1]);
      expect(asked[0]).toBe(contexts[0]);
      for (const context of contexts) await context.close();
    });

    it("a worker wait takes a predicate and a signal", async () => {
      const started = page.waitForEvent("worker");
      await page.evaluate(`window.worker = new Worker(URL.createObjectURL(
        new Blob(["onmessage = event => console.log(event.data)"], { type: "application/javascript" }))); null`);
      const worker = (await started) as Worker;
      const controller = new AbortController();
      const refused = worker.waitForEvent("console", { signal: controller.signal }).then(() => null, (error: Error) => error);
      setTimeout(() => controller.abort("enough"), 100);
      expect((await refused)?.name).toBe("AbortError");
      const second = worker.waitForEvent("console", message => (message as any).text() === "second");
      await page.evaluate("window.worker.postMessage('first'); window.worker.postMessage('second')");
      expect(((await second) as any).text()).toBe("second");
    });

    it("a socket wait takes its limit from the page, and a predicate that throws", async () => {
      if (backend === "bidi") return;
      const server = Bun.serve({
        port: 0,
        hostname: "127.0.0.1",
        fetch: (request, server) => (server.upgrade(request) ? undefined : new Response("<body>", { headers: { "content-type": "text/html" } })),
        websocket: { message: (socket, message) => void socket.send(message) },
      });
      try {
        await page.goto(`http://127.0.0.1:${server.port}/`);
        const opened = page.waitForEvent("websocket");
        await page.evaluate(`window.socket = new WebSocket('ws://127.0.0.1:${server.port}/');
          new Promise(resolve => (window.socket.onopen = resolve)).then(() => null)`);
        const socket = (await opened) as WebSocket;
        page.setDefaultTimeout(300);
        const late = await socket.waitForEvent("framereceived").then(() => null, (error: Error) => error);
        expect(late?.name).toBe("TimeoutError");
        expect(late?.message).toContain("Timeout 300ms exceeded");
        page.setDefaultTimeout(10_000);
        const wait = within(5000, socket.waitForEvent("framereceived", () => Promise.reject(new Error("thrown by the predicate"))));
        await page.evaluate("window.socket.send('ping')");
        expect(await wait).toContain("thrown by the predicate");
        const ended = within(5000, socket.waitForEvent("framereceived"));
        await page.evaluate("window.socket.close()");
        expect(await ended).toContain("Socket closed");
      } finally {
        server.stop(true);
      }
    });
  });
}
