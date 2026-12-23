import { afterAll, beforeAll, describe, expect, it } from "bun:test";
import { type Browser } from "../index.js";
import { launchForBackend } from "./_helpers.js";

describe("locateOnlyVisible", () => {
  let browser: Browser;
  beforeAll(async () => {
    browser = await launchForBackend(process.env.FERRIDRIVER_BACKEND ?? "cdp-pipe");
  });
  afterAll(async () => {
    await browser.close();
  });

  it("limits locators to visible elements, and nothing else", async () => {
    for (const [locateOnlyVisible, count] of [[false, 2], [true, 1]] as const) {
      const context = browser.newContext({ locateOnlyVisible });
      const page = await context.newPage();
      await page.setContent("<button hidden>one</button><button>two</button>");
      expect(await page.locator("button").count()).toBe(count);
      expect(await page.locator("button").first().textContent()).toBe(locateOnlyVisible ? "two" : "one");
      expect(await page.textContent("button")).toBe("one");
      await context.close();
    }
  });
});
