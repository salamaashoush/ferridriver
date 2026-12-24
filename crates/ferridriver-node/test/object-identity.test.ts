/**
 * One JS object per page and per frame, as Playwright's client gives.
 */
import { describe, it, expect, beforeAll, afterAll } from "bun:test";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { type Browser, type Page, type Request, type Response } from "../index.js";
import { launchForBackend } from "./_helpers.js";

const backend = process.env.FERRIDRIVER_BACKEND ?? "cdp-pipe";

describe(`[${backend}] object identity`, () => {
  let browser: Browser;
  let page: Page;
  let server: Server;
  let origin: string;

  beforeAll(async () => {
    server = createServer((req, res) => {
      if (req.url === "/redirect") res.writeHead(302, { location: "/landed" }).end();
      else res.writeHead(200, { "content-type": "text/html" }).end("landed");
    });
    await new Promise<void>(resolve => server.listen(0, "127.0.0.1", resolve));
    origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
    browser = await launchForBackend(backend);
    page = await browser.newPage();
  });

  afterAll(async () => {
    await browser.close();
    server.close();
  });

  it("pages and frames keep their identity", async () => {
    await page.setContent('<iframe srcdoc="<p>child</p>"></iframe>');
    await page.frameLocator("iframe").locator("p").waitFor();
    const main = page.mainFrame();
    const [first, child] = page.frames();
    expect(main === page.mainFrame()).toBe(true);
    expect(first === main).toBe(true);
    expect(child.parentFrame() === main).toBe(true);
    expect(main.page() === page).toBe(true);
    expect(page.locator("iframe").page() === page).toBe(true);
    const iframe = await page.locator("iframe").elementHandle();
    expect((await iframe.contentFrame()) === child).toBe(true);
  });

  it("a request and its response are the same objects wherever they come from", async () => {
    const started: Request[] = [];
    const finished: Request[] = [];
    const responses: Response[] = [];
    const ofContext: Request[] = [];
    page.on("request", request => started.push(request as Request));
    page.on("response", response => responses.push(response as Response));
    page.on("requestfinished", request => finished.push(request as Request));
    page.context().on("request", request => ofContext.push(request as Request));
    await page.goto(`${origin}/landed`);
    const sending = page.waitForRequest("**/redirect");
    const answering = page.waitForResponse(candidate => candidate.ok() && candidate.request().redirectedFrom() !== null);
    await page.evaluate("fetch('/redirect').then(answer => answer.text())");
    const [sent, response] = await Promise.all([sending, answering]);
    const landed = response.request();
    while (!finished.includes(sent) || !finished.includes(landed)) await Bun.sleep(10);
    expect(finished.every(request => started.includes(request))).toBe(true);
    expect(new Set(started).size).toBe(started.length);
    expect(ofContext.length).toBe(started.length);
    expect(ofContext.every((request, index) => request === started[index])).toBe(true);
    expect(responses.includes(response)).toBe(true);
    expect(landed.redirectedFrom() === sent).toBe(true);
    expect(sent.redirectedTo() === landed).toBe(true);
    expect((await landed.response()) === response).toBe(true);
    expect((await page.requests()).includes(landed)).toBe(true);
  });

  it("context.browser() is the browser the context came from", () => {
    expect(page.context().browser() === browser).toBe(true);
  });
});
