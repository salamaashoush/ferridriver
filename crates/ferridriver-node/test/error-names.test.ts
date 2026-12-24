/**
 * What a method fails with is told apart by `error.name`, as with Playwright's
 * error classes, and its message has no name in front.
 */
import { describe, it, expect, beforeAll, afterAll } from "bun:test";
import { type Browser, type Worker } from "../index.js";
import { launchForBackend } from "./_helpers.js";

const backend = process.env.FERRIDRIVER_BACKEND ?? "cdp-pipe";
const failure = (call: Promise<unknown>) => call.then(() => null, (error: Error) => error);

describe(`[${backend}] error names`, () => {
  let browser: Browser;

  beforeAll(async () => {
    browser = await launchForBackend(backend);
  });

  afterAll(async () => {
    await browser.close();
  });

  it("a timeout is a TimeoutError", async () => {
    const page = await browser.newPage();
    for (const call of [
      () => page.locator("#none").click({ timeout: 200 }),
      () => page.waitForSelector("#none", { timeout: 200 }),
      () => page.waitForEvent("console", 200),
      () => page.waitForRequest("**/none", 200),
    ]) {
      const error = await failure(call());
      expect(error).toBeInstanceOf(Error);
      expect(error?.name).toBe("TimeoutError");
      expect(error?.message).toStartWith("Timeout 200ms exceeded");
      expect(String(error)).toStartWith("TimeoutError: Timeout 200ms exceeded");
      expect(error?.stack ?? "").not.toContain("Error: TimeoutError");
    }
    await page.close();
  });

  it("what closed under a call is a TargetClosedError", async () => {
    const page = await browser.newPage();
    const started = page.waitForEvent("worker");
    await page.evaluate(`window.worker = new Worker(URL.createObjectURL(new Blob([""], { type: "application/javascript" }))); null`);
    const wait = failure(((await started) as Worker).waitForEvent("console"));
    await page.evaluate("window.worker.terminate()");
    const error = await wait;
    expect(error?.name).toBe("TargetClosedError");
    expect(error?.message).toStartWith("Target page, context or browser has been closed");
    await page.close();
  });

  it("any other failure keeps its name and message", async () => {
    const page = await browser.newPage();
    const error = await failure(page.evaluate("(() => { throw new Error('plain'); })()"));
    expect(error?.name).toBe("Error");
    expect(error?.message).toContain("plain");
    await page.close();
  });
});
