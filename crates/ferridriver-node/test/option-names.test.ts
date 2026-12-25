// An enumerated option set to a value it does not have is refused in
// Playwright's words, not read as the option's default.

import { describe, it, expect, beforeAll, afterAll } from "bun:test";
import { type Browser, type Page } from "../index.js";
import { launchForBackend } from "./_helpers.js";

const BACKENDS: string[] = process.env.FERRIDRIVER_BACKEND
  ? [process.env.FERRIDRIVER_BACKEND]
  : ["cdp-pipe"];

const LOAD = "expected one of (load|domcontentloaded|networkidle|commit)";
const BUTTON = "button: expected one of (left|right|middle)";
const URL = "data:text/html,<p>names</p>";

const refused: [string, (page: any) => Promise<unknown>, string][] = [
  ["goto", page => page.goto(URL, { waitUntil: "loading" }), `waitUntil: ${LOAD}`],
  ["setContent", page => page.setContent("<p>hi</p>", { waitUntil: "loading" }), `waitUntil: ${LOAD}`],
  ["waitForURL", page => page.waitForURL("**", { waitUntil: "loading" }), `waitUntil: ${LOAD}`],
  ["waitForNavigation", page => page.waitForNavigation({ waitUntil: "loading", timeout: 1000 }), `waitUntil: ${LOAD}`],
  ["waitForLoadState", page => page.waitForLoadState("loading"), `state: ${LOAD}`],
  ["waitForSelector", page => page.waitForSelector("p", { state: "visibly" }), "state: expected one of (attached|detached|visible|hidden)"],
  ["locator.click", page => page.locator("p").click({ button: "rightly" }), BUTTON],
  ["mouse.down", page => page.mouse.down({ button: "rightly" }), BUTTON],
  ["mouse.click", page => page.mouse.click(1, 1, { button: "rightly" }), BUTTON],
  ["screenshot type", page => page.screenshot({ type: "jpg" }), "type: expected one of (png|jpeg|webp)"],
  ["screenshot animations", page => page.screenshot({ animations: "off" }), "animations: expected one of (disabled|allow)"],
  ["locator.screenshot scale", page => page.locator("p").screenshot({ scale: "csss" }), "scale: expected one of (css|device)"],
  ["emulateMedia", page => page.emulateMedia({ colorScheme: "bad" }), "colorScheme: expected one of (dark|light|no-preference|no-override)"],
  // `newContext` answers at once here, so it throws rather than rejects.
  ["newContext", async page => page.context().browser().newContext({ serviceWorkers: "blocks" }), "serviceWorkers: expected one of (allow|block)"],
];

for (const backend of BACKENDS) {
  describe(`misspelt option values [${backend}]`, () => {
    let browser: Browser;
    let page: Page;

    beforeAll(async () => {
      browser = await launchForBackend(backend);
      page = await browser.newPage();
      await page.goto(URL);
    });

    afterAll(async () => {
      await browser.close();
    });

    for (const [name, call, message] of refused) {
      it(`${name} is refused`, async () => {
        const said = await call(page).then(
          () => "nothing was refused",
          (error: Error) => error.message,
        );
        expect(said).toContain(message);
      });
    }
  });
}
