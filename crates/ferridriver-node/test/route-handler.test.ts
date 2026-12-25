/**
 * What a `route` handler is given and may answer with, which routes `unroute`
 * takes away, and what becomes of a request whose handler fails.
 */
import { describe, it, expect, beforeAll, beforeEach, afterAll, afterEach } from "bun:test";
import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { type Browser, type Page, type Request, type Route } from "../index.js";
import { launchForBackend } from "./_helpers.js";

const backend = process.env.FERRIDRIVER_BACKEND ?? "cdp-pipe";

describe(`[${backend}] route handlers`, () => {
  let browser: Browser;
  let page: Page;
  let server: Server;

  // Answers with the headers and the body it was sent.
  beforeAll(async () => {
    server = createServer((req, res) => {
      const chunks: Buffer[] = [];
      req.on("data", chunk => chunks.push(chunk));
      req.on("end", () => {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify({ path: req.url, headers: req.headers, body: Buffer.concat(chunks).toString() }));
      });
    });
    await new Promise<void>(resolve => server.listen(0, "127.0.0.1", resolve));
    browser = await launchForBackend(backend);
  });

  beforeEach(async () => {
    page = await browser.newPage();
    await page.goto(`http://127.0.0.1:${(server.address() as AddressInfo).port}/start`);
  });

  afterEach(async () => {
    await page.close();
  });

  afterAll(async () => {
    await browser.close();
    server.close();
  });

  const post = (path: string, body = "{}") =>
    page.evaluate(
      `fetch(${JSON.stringify(path)}, { method: 'POST', body: ${JSON.stringify(body)} }).then(answer => answer.text(), () => 'failed')`,
    ) as Promise<string>;

  it("page.route and context.route hand over the route and its request", async () => {
    const seen: string[] = [];
    const handler = (from: string) => (route: Route, request: Request) => {
      seen.push(`${from} ${request.method()} ${new URL(request.url()).pathname} ${request === route.request()}`);
      return route.fulfill({ body: from });
    };
    await page.route("**/of-page", handler("page"));
    await page.context().route("**/of-context", handler("context"));
    expect(await post("/of-page")).toBe("page");
    expect(await post("/of-context")).toBe("context");
    expect(seen).toEqual(["page POST /of-page true", "context POST /of-context true"]);
  });

  it("the request of a route is the one of the request event, with what was overridden", async () => {
    const told: Request[] = [];
    page.on("request", request => told.push(request));
    const routed: [Request, boolean, boolean][] = [];
    const take = (route: Route, request: Request) => {
      routed.push([request, request.isNavigationRequest(), request.frame() === page.mainFrame()]);
      return route.fulfill({ contentType: "text/html", body: "routed" });
    };
    await page.route("**/of-page", take);
    await page.context().route("**/document", take);
    await page.route("**/of-page", route => route.fallback({ method: "PUT", postData: "changed" }));
    await post("/of-page");
    const response = await page.goto(new URL("/document", page.url()).href);

    expect(routed.map(([, ...told]) => told)).toEqual([
      [false, true],
      [true, true],
    ]);
    for (const [request] of routed) expect(told.includes(request)).toBe(true);
    expect(response!.request() === routed[1][0]).toBe(true);
    expect([routed[0][0].method(), routed[0][0].postData()]).toEqual(["PUT", "changed"]);
  });

  it("every answer is a promise, and a second one is refused", async () => {
    const refused: string[] = [];
    const answered = Promise.withResolvers<string>();
    await page.route("**/twice", async route => {
      await route.fulfill({ body: "once" });
      for (const again of [() => route.continue(), () => route.fallback(), () => route.abort(), () => route.fulfill()]) {
        await again().catch((error: Error) => refused.push(error.message));
      }
      answered.resolve(`${route.request().method()} ${new URL(route.request().url()).pathname}`);
    });
    expect(await post("/twice")).toBe("once");
    expect(await answered.promise).toBe("POST /twice");
    expect(refused).toHaveLength(4);
    for (const message of refused) expect(message).toContain("already handled");
  });

  for (const answer of ["continue", "fallback"] as const) {
    it(`route.${answer} takes a body of bytes along with the other overrides`, async () => {
      await page.route("**/rewritten-from", (route, request) =>
        route[answer]({
          url: request.url().replace("/rewritten-from", "/rewritten-to"),
          headers: { ...request.headers(), "x-rewritten": "yes", "x-dropped": undefined as unknown as string },
          postData: Buffer.from("as bytes"),
        }),
      );
      const echoed = JSON.parse(await post("/rewritten-from", "as text"));
      expect(echoed.body).toBe("as bytes");
      expect(echoed.path).toBe("/rewritten-to");
      expect(echoed.headers["x-rewritten"]).toBe("yes");
      expect(echoed.headers).not.toHaveProperty("x-dropped");
    });
  }

  it("unroute takes away the registration of the given url, not another of the same handler", async () => {
    for (const owner of [page, page.context()]) {
      const handler = (route: Route) => route.fulfill({ body: "mocked" });
      const paths = ["/shared-a", "/shared-b", "/shared-c"];
      for (const path of paths) await owner.route(`**${path}`, handler);
      await owner.unroute("**/shared-b", handler);
      const mocked: boolean[] = [];
      for (const path of paths) mocked.push((await post(path)) === "mocked");
      expect(mocked).toEqual([true, false, true]);
      await owner.unrouteAll();
    }
  });

  it("unroute leaves the other handlers of a predicate in place", async () => {
    for (const owner of [page, page.context()]) {
      const predicate = async (url: URL) => url.pathname === "/by-predicate";
      const older = (route: Route) => route.fulfill({ body: "older" });
      const newer = (route: Route) => route.fulfill({ body: "newer" });
      await owner.route(predicate, older);
      await owner.route(predicate, newer);
      expect(await post("/by-predicate")).toBe("newer");
      await owner.unroute(predicate, newer);
      expect(await post("/by-predicate")).toBe("older");
      expect(await post("/not-by-predicate")).toContain("/not-by-predicate");
      await owner.unroute(predicate);
      expect(await post("/by-predicate")).toContain("/by-predicate");
    }
  });

  it("a handler that fails leaves the error unhandled and does not let the request through", async () => {
    const script = `
      const { launchForBackend } = await import(${JSON.stringify(`${import.meta.dir}/_helpers.ts`)});
      const told = [];
      process.on('unhandledRejection', error => told.push(error.message));
      const browser = await launchForBackend(${JSON.stringify(backend)});
      const page = await browser.newPage();
      await page.goto(${JSON.stringify(page.url())});
      await page.route('**/throws', () => { throw new Error('thrown'); });
      await page.route('**/rejects', async () => { throw new Error('rejected'); });
      await page.route(url => { if (url.pathname === '/asks') throw new Error('asked'); return false; }, () => {});
      const outcomes = [];
      for (const path of ['/throws', '/rejects', '/asks', '/none']) {
        outcomes.push(await page.evaluate("fetch('" + path + "').then(() => 'sent', () => 'failed')"));
      }
      await browser.close();
      console.log(JSON.stringify({ told, outcomes }));
    `;
    const run = Bun.spawn([process.execPath, "-e", script], { stdout: "pipe", stderr: "pipe", timeout: 30_000 });
    const [out, err] = await Promise.all([new Response(run.stdout).text(), new Response(run.stderr).text()]);
    expect(err).toBe("");
    expect(JSON.parse(out)).toEqual({
      told: ["thrown", "rejected", "asked"],
      outcomes: ["failed", "failed", "failed", "sent"],
    });
  }, 40_000);
});
