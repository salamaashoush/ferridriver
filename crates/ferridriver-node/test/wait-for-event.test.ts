// `page.waitForEvent` / `page.waitForResponse` take their limit from the
// page unless told otherwise, and keep to it whatever the predicate says.

import { describe, it, expect, beforeAll, beforeEach, afterAll, afterEach } from "bun:test";
import { type Browser, type Page } from "../index.js";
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
  });
}
