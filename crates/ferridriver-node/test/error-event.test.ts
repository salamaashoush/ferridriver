// `page.on('error')` and `context.on('error')` take what a listener or a route
// handler of the same page or context fails with.

import { afterAll, beforeAll, expect, it } from "bun:test";
import type { Browser } from "../index.js";
import { launchForBackend } from "./_helpers.js";

let browser: Browser;
beforeAll(async () => {
  browser = await launchForBackend("cdp-pipe");
});
afterAll(async () => {
  await browser.close();
});

const until = async (done: () => boolean) => {
  for (let tries = 0; tries < 100 && !done(); tries++) await Bun.sleep(20);
};

it("a failed listener goes to the error listeners of its page", async () => {
  const page = await browser.newPage();
  const heard: string[] = [];
  const hear = (error: Error) => heard.push(error.message);
  page.on("error", hear);
  page.once("error", (error: Error) => heard.push(`once ${error.message}`));
  page.once("console", () => {
    throw new Error("thrown");
  });
  await page.evaluate(() => console.log("one"));
  await until(() => heard.length === 2);
  const rejects = async () => {
    throw new Error("rejected");
  };
  page.on("console", rejects);
  await page.evaluate(() => console.log("two"));
  await until(() => heard.length === 3);
  expect(heard).toEqual(["thrown", "once thrown", "rejected"]);
  expect(page.listenerCount("error")).toBe(1);

  page.off("console", rejects);
  expect(page.listenerCount("console")).toBe(0);
  page.off("error", hear);
  expect(page.listenerCount("error")).toBe(0);
  await page.close();
});

it("a failed route handler aborts its request and tells its owner", async () => {
  const context = await browser.newContext();
  const page = await context.newPage();
  const heard: string[] = [];
  page.on("error", (error: Error) => heard.push(`page ${error.message}`));
  context.on("error", (error: Error) => heard.push(`context ${error.message}`));
  await page.route("http://acme.test/", (route) => route.fulfill({ contentType: "text/html", body: "<p>" }));
  await page.goto("http://acme.test/");
  const fails = () => {
    throw new Error("a");
  };
  await page.route("**/of-page", fails);
  await context.route("**/of-context", async () => {
    throw new Error("b");
  });
  const load = (path: string) => page.evaluate((path: string) => fetch(path).then(() => "loaded", () => "refused"), path);
  expect(await load("/of-page")).toBe("refused");
  expect(await load("/of-context")).toBe("refused");
  await until(() => heard.length === 2);
  expect(heard).toEqual(["page a", "context b"]);
  await page.unroute("**/of-page", fails);
  await load("/of-page");
  expect(heard).toHaveLength(2);
  await context.close();
});
