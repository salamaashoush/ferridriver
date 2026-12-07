export type CodeLanguage = 'rust' | 'ts' | 'gherkin' | 'json' | 'bash' | 'toml';

export interface InstallMethod {
  id: string;
  label: string;
  command: string;
  note: string;
}

export interface HeroCodeTab {
  id: string;
  label: string;
  filename: string;
  language: CodeLanguage;
  code: string;
  terminalCmd: string;
  terminalLines: Array<{
    text: string;
    tone?: 'pass' | 'muted' | 'accent';
  }>;
}

export interface ProofMetric {
  value: string;
  label: string;
  detail: string;
}

export interface SurfaceCodeTab {
  id: string;
  label: string;
  filename: string;
  language: CodeLanguage;
  cliCommand: string;
  code: string;
}

export interface SurfaceItem {
  id: string;
  eyebrow: string;
  title: string;
  tagline: string;
  description: string;
  highlights: string[];
  cliCommand: string;
  filename: string;
  language: CodeLanguage;
  code: string;
  codeTabs?: SurfaceCodeTab[];
  links: Array<{
    label: string;
    href: string;
  }>;
}

export type BrowserBadgeTone = 'default' | 'stable' | 'experimental' | 'mobile';

export interface BrowserTarget {
  id:
    | 'chromium'
    | 'firefox'
    | 'webkit'
    | 'safari'
    | 'lightpanda'
    | 'ladybird'
    | 'android'
    | 'ios';
  name: string;
  badge: string;
  tone: BrowserBadgeTone;
  protocol: string;
  description: string;
}

export interface DiagnosticTab {
  id: 'perf' | 'quality' | 'a11y' | 'heap';
  label: string;
  badge: string;
  filename: string;
  language: CodeLanguage;
  code: string;
}

export interface DevtoolsStripItem {
  eyebrow: string;
  title: string;
  description: string;
}

export interface McpPowerhouseItem {
  eyebrow: string;
  title: string;
  description: string;
}

export interface RustFrameworkCard {
  name: string;
  category: string;
  summary: string;
  href: string;
  badge: string;
}

export interface BenchmarkRow {
  label: string;
  note: string;
  ferriDisplay: string;
  pwDisplay: string;
  ferriValue: number;
  pwValue: number;
  ratioBadge: string;
  isParity?: boolean;
}

export interface McpSetupTab {
  id: string;
  label: string;
  filename: string;
  language: CodeLanguage;
  code: string;
}

export const INSTALL_METHODS: InstallMethod[] = [
  {
    id: 'curl',
    label: 'curl',
    command:
      'curl -fsSL https://raw.githubusercontent.com/salamaashoush/ferridriver/main/install.sh | bash',
    note: 'macOS & Linux · installs the ferridriver binary and Chromium for Testing',
  },
  {
    id: 'cargo',
    label: 'cargo',
    command: 'cargo install ferridriver-cli && ferridriver install chromium',
    note: 'From crates.io · add ferridriver-test = "0.8" in [dev-dependencies] for Rust E2E',
  },
  {
    id: 'npm',
    label: 'npm / bun',
    command: 'npm install @ferridriver/node',
    note: 'NAPI-RS bindings for Node.js & Bun (or bun add @ferridriver/node)',
  },
];

export const HERO_CODE_TABS: HeroCodeTab[] = [
  {
    id: 'rust',
    label: 'Rust E2E',
    filename: 'tests/e2e.rs',
    language: 'rust',
    code: `use ferridriver_test::prelude::*;
use my_app::{AppState, Todo};

#[ferritest]
async fn creates_todo_end_to_end(
    page: &Page,
    request: &HttpClient,
    state: &AppState,
) -> ferridriver_test::Result<()> {
    page.goto("/").await?;
    page.locator("#todo-title").fill("Ship v0.8").await?;
    page.get_by_role("button").name("Add").click().await?;
    expect(page.locator("#todo-list li"))
        .to_have_text("Ship v0.8")
        .await?;

    let resp = request.get("/api/todos").await?;
    expect(&resp).to_have_status(200)?;
    let todos: Vec<Todo> = resp.json()?;
    assert_eq!(state.todo_count().await, todos.len());
    Ok(())
}`,
    terminalCmd: 'cargo test --test e2e',
    terminalLines: [
      {
        text: '  ✓  creates_todo_end_to_end  (cdp-pipe · 127.0.0.1:0)   84ms',
        tone: 'pass',
      },
      {
        text: '  1 passed · 0 failed · zero Node.js processes spawned',
        tone: 'muted',
      },
    ],
  },
  {
    id: 'ts',
    label: 'TypeScript',
    filename: 'tests/checkout.spec.ts',
    language: 'ts',
    code: `import { test, expect } from '@ferridriver/test';

test('applies promo code with mocked pricing API', async ({ page }) => {
  await page.route('**/api/cart', (route) =>
    route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({ total: '$49.00', discount: '20%' }),
    }),
  );

  await page.goto('/checkout');
  await page.getByLabel('Promo code').fill('FORGE20');
  await page.getByRole('button', { name: 'Apply' }).click();

  await expect(page.getByTestId('cart-total')).toHaveText('$49.00');
  await expect(page.getByRole('status')).toContainText('20%');
});`,
    terminalCmd: 'ferridriver test --workers 4',
    terminalLines: [
      {
        text: '  ✓  tests/checkout.spec.ts › applies promo code          62ms',
        tone: 'pass',
      },
      {
        text: '  Oxc + QuickJS · 1 passed · no Node or Bun required',
        tone: 'muted',
      },
    ],
  },
  {
    id: 'bdd',
    label: 'BDD / Gherkin',
    filename: 'features/checkout.feature',
    language: 'gherkin',
    code: `Feature: Cart checkout
  Scenario: Apply a valid discount code
    Given I navigate to "/checkout"
    When I fill "#promo-code" with "FORGE20"
    And I click the "Apply" button
    Then "[data-testid='cart-total']" should have text "$49.00"
    And "[role='status']" should be visible`,
    terminalCmd: 'ferridriver bdd features/checkout.feature',
    terminalLines: [
      {
        text: '  ✓  Scenario: Apply a valid discount code (5/5 steps)    71ms',
        tone: 'pass',
      },
      {
        text: '  163 built-in steps · native TS/JS & playwright-bdd step bodies',
        tone: 'muted',
      },
    ],
  },
  {
    id: 'mcp',
    label: 'MCP Agent',
    filename: 'run_script (MCP tool call)',
    language: 'ts',
    code: `// One MCP turn: navigate, discover WebMCP tools, audit accessibility
await page.goto('https://app.example.com/settings');

const webmcpTools = await page.webmcp.tools();
const a11y = await page.checkAccessibility();

return {
  url: page.url(),
  webmcpCount: webmcpTools.length,
  violations: a11y.violations.map((v) => ({
    id: v.id,
    impact: v.impact,
    nodes: v.nodes.length,
  })),
};`,
    terminalCmd: 'ferridriver mcp --headless',
    terminalLines: [
      {
        text: '  ●  MCP stdio ready · 13 tools registered · session default',
        tone: 'accent',
      },
      {
        text: '  →  run_script returned JSON in 1 LLM turn (axe-core + WebMCP)',
        tone: 'pass',
      },
    ],
  },
];

export const PROOF_METRICS: ProofMetric[] = [
  {
    value: '8 Targets',
    label: 'Every Engine & Device',
    detail:
      'Chromium, Firefox, WebKit, Safari, Lightpanda, Ladybird, Android & iOS',
  },
  {
    value: '1 Binary',
    label: 'Zero Runtime Sprawl',
    detail: 'Pure-Rust Oxc + QuickJS for TS specs, BDD, audits, traces & MCP',
  },
  {
    value: '58× / 4.4×',
    label: 'Speed & Efficiency',
    detail:
      'Up to 58× faster dispatch · 1.5–1.9× DOM suites · 4.4× less RAM (77%)',
  },
  {
    value: '19 + 10 + 67',
    label: 'Built-In Audits',
    detail:
      'DevTools perf insights, Lighthouse quality, axe-core a11y & heap diffs',
  },
  {
    value: '13 MCP Tools',
    label: 'Low Context Tax',
    detail:
      'Low context tax · Hot-reloadable extensions, fd 3/4 sidecars & WebMCP',
  },
];

export const SURFACE_ITEMS: SurfaceItem[] = [
  {
    id: 'rust-e2e',
    eyebrow: 'Surface 01',
    title: 'Rust-Native E2E',
    tagline: '#[ferritest], AppServer, and shared domain DTOs.',
    description:
      'Write browser tests alongside your Axum, Actix-web, Loco, or Leptos crate. Spawn your router on 127.0.0.1:0, assert UI state and HTTP API responses together, and compile-check every DTO with cargo test.',
    highlights: [
      'DAG-resolved #[fixture] dependency injection with global/worker/test scopes',
      'In-process AppServer::spawn_tcp and AppServer::spawn_std_tcp with graceful shutdown',
      '68+ Rust expect() matchers plus Playwright-compatible ZIP traces',
    ],
    cliCommand: 'cargo test --test e2e',
    filename: 'tests/auth.rs',
    language: 'rust',
    code: `#[fixture(scope = "test")]
async fn seeded_user(
    request: &HttpClient,
) -> ferridriver_test::Result<String> {
    let res = request.post("/api/test/seed").await?;
    expect(&res).to_have_status(201)?;
    Ok("ada@example.com".into())
}

#[ferritest(retries = 2, tag = "smoke")]
async fn signs_in(
    page: &Page,
    seeded_user: &String,
) -> ferridriver_test::Result<()> {
    page.goto("/login").await?;
    page.get_by_label("Email").fill(seeded_user).await?;
    page.get_by_role("button").name("Continue").click().await?;
    expect(page).to_have_url("/dashboard").await?;
    Ok(())
}`,
    links: [
      { label: 'Rust test runner', href: '/test-runner/rust' },
      { label: 'Web framework guides', href: '/test-runner/frameworks' },
      { label: 'Rust API (docs.rs)', href: '/api/rust' },
    ],
  },
  {
    id: 'ts-runner',
    eyebrow: 'Surface 02',
    title: 'Playwright / TypeScript',
    tagline: 'Run Playwright-authored specs with zero Node.js in the loop.',
    description:
      'Oxc compiles TypeScript specs in milliseconds and QuickJS workers execute them directly on top of the Rust engine. Ferridriver auto-discovers playwright.config.ts and resolves @playwright/test imports natively with zero config rewrites — or use @ferridriver/node via NAPI-RS.',
    highlights: [
      'Auto-discovered playwright.config.ts & native @playwright/test imports with zero rewrites',
      'Thread + QuickJS workers avoid Node.js per-worker memory overhead',
      'Built-in HTML, JUnit, JSON reporters, sharding, and embedded trace viewer',
    ],
    cliCommand: 'ferridriver test --workers 8 --shard 1/2',
    filename: 'ferridriver.toml',
    language: 'toml',
    code: `[test]
testDir = "tests/e2e"
workers = 8
retries = 1
trace = "on-first-retry"

[[test.projects]]
name = "chromium"
[test.projects.browser]
browser = "chromium"
backend = "cdp"
transport = "pipe"

[[test.projects]]
name = "webkit"
[test.projects.browser]
browser = "webkit"
backend = "webkit"`,
    links: [
      { label: 'TypeScript & JS tests', href: '/test-runner/typescript' },
      {
        label: 'Migrate from Playwright',
        href: '/concepts/migrating-from-playwright',
      },
      { label: 'Configuration', href: '/test-runner/config' },
    ],
  },
  {
    id: 'bdd',
    eyebrow: 'Surface 03',
    title: 'Native BDD / Gherkin',
    tagline:
      'Compiled Rust #[given], drop-in playwright-bdd, Cucumber & WDIO migration.',
    description:
      'Execute .feature files directly on the parallel Rust runner with zero Cucumber boilerplate. Start with 163 built-in steps, write compiled Rust #[given]/#[when]/#[then] handlers, auto-discover playwright.config.ts (defineBddConfig/defineBddProject, zero bddgen), or drop in @cucumber/cucumber and WebdriverIO 7 Cucumber (ferridriver-wdio) suites.',
    highlights: [
      'Auto-discovered playwright.config.ts (defineBddConfig/defineBddProject, zero bddgen) & @cucumber/cucumber',
      'Drop-in WebdriverIO 7 Cucumber migration via ferridriver-wdio with zero step rewrites',
      'Hybrid Rust #[given]/#[when]/#[then] + TS/JS + 163 built-in steps merged in one run',
    ],
    cliCommand: 'cargo test --test bdd',
    filename: 'tests/steps.rs',
    language: 'rust',
    code: `use ferridriver_bdd::prelude::*;
use ferridriver_expect::expect;

#[given("I open the store catalog")]
async fn open_catalog(
    world: &mut BrowserWorld,
) -> Result<(), StepError> {
    world.page()?.goto("/catalog").await?;
    Ok(())
}

#[when("I add {string} to the cart")]
async fn add_to_cart(
    world: &mut BrowserWorld,
    item: String,
) -> Result<(), StepError> {
    world.page()?
        .get_by_role("article").name(&item)
        .get_by_role("button").name("Add to cart")
        .click().await?;
    Ok(())
}

#[then("the cart badge shows {int}")]
async fn check_badge(
    world: &mut BrowserWorld,
    count: i64,
) -> Result<(), StepError> {
    let badge = world.page()?.get_by_test_id("cart-count");
    expect(&badge).to_have_text(count.to_string()).await?;
    Ok(())
}`,
    codeTabs: [
      {
        id: 'rust-bdd',
        label: 'Rust #[given]',
        filename: 'tests/steps.rs',
        language: 'rust',
        cliCommand: 'cargo test --test bdd',
        code: `use ferridriver_bdd::prelude::*;
use ferridriver_expect::expect;

#[given("I open the store catalog")]
async fn open_catalog(
    world: &mut BrowserWorld,
) -> Result<(), StepError> {
    world.page()?.goto("/catalog").await?;
    Ok(())
}

#[when("I add {string} to the cart")]
async fn add_to_cart(
    world: &mut BrowserWorld,
    item: String,
) -> Result<(), StepError> {
    world.page()?
        .get_by_role("article").name(&item)
        .get_by_role("button").name("Add to cart")
        .click().await?;
    Ok(())
}

#[then("the cart badge shows {int}")]
async fn check_badge(
    world: &mut BrowserWorld,
    count: i64,
) -> Result<(), StepError> {
    let badge = world.page()?.get_by_test_id("cart-count");
    expect(&badge).to_have_text(count.to_string()).await?;
    Ok(())
}`,
      },
      {
        id: 'ts-bdd',
        label: 'TS / playwright-bdd',
        filename: 'steps/cart.steps.ts',
        language: 'ts',
        cliCommand: 'ferridriver bdd features/',
        code: `import { expect } from '@ferridriver/test';
import { createBdd } from 'playwright-bdd';

const { Given, When, Then } = createBdd();

Given('I open the store catalog', async ({ page }) => {
  await page.goto('/catalog');
});

When('I add {string} to the cart', async ({ page }, item: string) => {
  await page.getByRole('article', { name: item })
    .getByRole('button', { name: 'Add to cart' })
    .click();
});

Then('the cart badge shows {int}', async ({ page }, count: number) => {
  await expect(page.getByTestId('cart-count')).toHaveText(String(count));
});`,
      },
      {
        id: 'hybrid-feature',
        label: 'Hybrid .feature',
        filename: 'features/checkout.feature',
        language: 'gherkin',
        cliCommand: 'ferridriver bdd features/ --workers 4',
        code: `@smoke
Feature: Hybrid cart checkout
  # Built-in, compiled Rust, and TS steps in the same scenario
  Scenario: Apply promo code and verify receipt
    Given I navigate to "/catalog"
    And a seeded promo code "FORGE20" exists in Rust state
    When I add "Titanium Anvil" to the cart
    And I fill "#promo-code" with "FORGE20"
    And I click the "Apply" button
    Then the cart badge shows 1
    And "[data-testid='total']" should have text "$49.00"`,
      },
    ],
    links: [
      { label: 'BDD overview', href: '/bdd/overview' },
      { label: 'JS / TS step API', href: '/bdd/javascript-api' },
      { label: 'Built-in steps', href: '/bdd/steps' },
      {
        label: 'WebdriverIO migration',
        href: '/concepts/migrating-from-webdriverio',
      },
    ],
  },
  {
    id: 'mcp',
    eyebrow: 'Surface 04',
    title: 'AI & MCP Server',
    tagline: '13 compact tools, sandboxed run_script, WebMCP, and diagnostics.',
    description:
      'Instead of flooding agent context windows with 60+ micro-tools, ferridriver exposes 13 sharp tools anchored by run_script — letting Claude, Cursor, or Windsurf execute multi-step browser flows, axe-core checks, and 19 DevTools perf insights in a single turn.',
    highlights: [
      'Stdio and authenticated HTTP transports (--transport http + bearer tokens)',
      'First-class WebMCP discovery & execution (page.webmcp.tools())',
      'Hot-reloadable custom server extensions via ferridriver_extensions',
    ],
    cliCommand: 'ferridriver mcp --backend cdp-pipe --headless',
    filename: 'diagnostics-turn.js',
    language: 'ts',
    code: `// Executed via MCP run_script against the active named session
const snapshot = await page.takeHeapSnapshot();
const quality = await page.checkPageQuality();
const devTools = await page.developerTools();

return {
  heapNodes: snapshot.nodeCount(),
  qualityChecks: quality.audits.length,
  pageTools: devTools.map((t) => t.name),
};`,
    links: [
      { label: 'MCP server overview', href: '/mcp/overview' },
      { label: '13 tools reference', href: '/mcp/tools' },
      { label: 'run_script reference', href: '/scripting/run-script' },
    ],
  },
];

export const RUST_FRAMEWORKS: RustFrameworkCard[] = [
  {
    name: 'Axum',
    category: 'Async HTTP',
    badge: 'axum',
    summary:
      'In-process AppServer::spawn_tcp with shared AppState or per-test SQLx SQLite/Postgres isolation.',
    href: '/test-runner/frameworks#axum',
  },
  {
    name: 'Actix-web',
    category: 'Actor HTTP',
    badge: 'actix',
    summary:
      'Bind an ephemeral std::net::TcpListener via spawn_std_tcp and stop cleanly on server handle shutdown.',
    href: '/test-runner/frameworks#actix-web',
  },
  {
    name: 'Loco.rs',
    category: 'Rails-style Rust',
    badge: 'loco',
    summary:
      'Boot your Loco app context, run migrations, and verify full-stack flows in cargo test.',
    href: '/test-runner/frameworks#locors',
  },
  {
    name: 'Ferro',
    category: 'Full-Stack MVC',
    badge: 'ferro',
    summary:
      'Test controllers, sessions, and server-rendered views in Chromium without a Node sidecar.',
    href: '/test-runner/frameworks#full-stack-rust-frameworks-ferro-kit-cot--laravel-inspired-stacks',
  },
  {
    name: 'Kit',
    category: 'Full-Stack MVC',
    badge: 'kit',
    summary:
      'Laravel-inspired Rust web apps verified end-to-end with shared request/response DTOs.',
    href: '/test-runner/frameworks#full-stack-rust-frameworks-ferro-kit-cot--laravel-inspired-stacks',
  },
  {
    name: 'Cot',
    category: 'Full-Stack MVC',
    badge: 'cot',
    summary:
      'Drive real browser forms and inspect ORM/database state inside the same #[ferritest].',
    href: '/test-runner/frameworks#full-stack-rust-frameworks-ferro-kit-cot--laravel-inspired-stacks',
  },
  {
    name: 'Leptos',
    category: 'SSR + Wasm',
    badge: 'leptos',
    summary:
      'Verify SSR markup, Wasm hydration readiness, server functions, and reactive DOM updates.',
    href: '/test-runner/frameworks#leptos--dioxus',
  },
  {
    name: 'Dioxus',
    category: 'Full-Stack UI',
    badge: 'dioxus',
    summary:
      'Test Dioxus fullstack SSR or client-side Wasm apps with auto-waiting locators and traces.',
    href: '/test-runner/frameworks#leptos--dioxus',
  },
  {
    name: 'HTMX',
    category: 'Hypermedia',
    badge: 'htmx',
    summary:
      'Combine Askama or Maud templates with HTMX partial swaps, network mocks, and strict locators.',
    href: '/test-runner/frameworks#htmx--askama--maud',
  },
];

export const BENCHMARK_RUST: BenchmarkRow[] = [
  {
    label: 'Runner dispatch (96 tests, no fixtures, 4w)',
    note: 'M5 Max 18-core · compiled #[ferritest] binary vs Playwright 1.65.2',
    ferriDisplay: '11.6 ms',
    pwDisplay: '672 ms',
    ferriValue: 11.6,
    pwValue: 672,
    ratioBadge: '57.9× faster',
  },
  {
    label: '96 hermetic DOM tests (4 workers)',
    note: 'M5 Max 18-core · identical chrome-headless-shell-1255 · fullyParallel',
    ferriDisplay: '1,567 ms',
    pwDisplay: '2,439 ms',
    ferriValue: 1567,
    pwValue: 2439,
    ratioBadge: '1.56× faster',
  },
  {
    label: '96 hermetic DOM tests (12 workers)',
    note: 'M5 Max 18-core · 12 parallel workers · identical chrome-headless-shell-1255',
    ferriDisplay: '1,195 ms',
    pwDisplay: '2,149 ms',
    ferriValue: 1195,
    pwValue: 2149,
    ratioBadge: '1.80× faster',
  },
  {
    label: 'Peak process-tree RSS (96 DOM tests, 4w)',
    note: '4.40× less RAM · native Rust harness + browsers summed',
    ferriDisplay: '584 MB',
    pwDisplay: '2.57 GB',
    ferriValue: 584,
    pwValue: 2570,
    ratioBadge: '77% less RAM',
  },
];

export const BENCHMARK_SUITES: BenchmarkRow[] = [
  {
    label: 'Runner dispatch (96 tests, no fixtures, 4w)',
    note: 'M5 Max 18-core · 4 workers · pure discovery, dispatch & reporting',
    ferriDisplay: '29 ms',
    pwDisplay: '672 ms',
    ferriValue: 29,
    pwValue: 672,
    ratioBadge: '23.2× faster',
  },
  {
    label: '96 hermetic DOM tests (4 workers)',
    note: 'M5 Max 18-core · identical chrome-headless-shell-1255 · fullyParallel',
    ferriDisplay: '1,616 ms',
    pwDisplay: '2,439 ms',
    ferriValue: 1616,
    pwValue: 2439,
    ratioBadge: '1.51× faster',
  },
  {
    label: '96 hermetic DOM tests (12 workers)',
    note: 'M5 Max 18-core · identical chrome-headless-shell-1255 · fullyParallel',
    ferriDisplay: '1,160 ms',
    pwDisplay: '2,149 ms',
    ferriValue: 1160,
    pwValue: 2149,
    ratioBadge: '1.85× faster',
  },
  {
    label: 'Peak process-tree RSS (96 DOM tests, 4w)',
    note: '4.25× less RAM · runner + workers + browsers summed',
    ferriDisplay: '604 MB',
    pwDisplay: '2.57 GB',
    ferriValue: 604,
    pwValue: 2570,
    ratioBadge: '76% less RAM',
  },
];

export const BENCHMARK_PER_OP: BenchmarkRow[] = [
  {
    label: 'locator.boundingBox()',
    note: 'Median of 25 runs · M5 Max · chrome-headless-shell-1255',
    ferriDisplay: '0.11 ms',
    pwDisplay: '1.86 ms',
    ferriValue: 0.11,
    pwValue: 1.86,
    ratioBadge: '16.6× faster',
  },
  {
    label: 'locator.textContent()',
    note: 'Single-locator text extraction over CDP pipe',
    ferriDisplay: '0.08 ms',
    pwDisplay: '0.55 ms',
    ferriValue: 0.08,
    pwValue: 0.55,
    ratioBadge: '6.5× faster',
  },
  {
    label: 'locator.fill({ force: true })',
    note: 'Identical force: true flag on both sides',
    ferriDisplay: '0.19 ms',
    pwDisplay: '1.25 ms',
    ferriValue: 0.19,
    pwValue: 1.25,
    ratioBadge: '6.5× faster',
  },
  {
    label: 'locator.allTextContents() (20 rows)',
    note: 'Driver-bound DOM read across 20 matching rows',
    ferriDisplay: '0.28 ms',
    pwDisplay: '0.88 ms',
    ferriValue: 0.28,
    pwValue: 0.88,
    ratioBadge: '3.2× faster',
  },
  {
    label: 'page.screenshot()',
    note: 'PNG capture over CDP pipe vs Playwright 1.65.2',
    ferriDisplay: '16.7 ms',
    pwDisplay: '33.3 ms',
    ferriValue: 16.7,
    pwValue: 33.3,
    ratioBadge: '2.0× faster',
  },
];

export interface SwitchReason {
  title: string;
  detail: string;
}

export const WHY_TEAMS_SWITCH: SwitchReason[] = [
  {
    title: 'One native binary, zero Node sprawl',
    detail:
      'Run Rust tests, TypeScript specs, Gherkin BDD, codegen, trace viewer, and an MCP server from a single executable.',
  },
  {
    title: 'Up to 58× faster dispatch & 77% less RAM',
    detail:
      'Compiled #[ferritest] binaries hit 11.6 ms dispatch (58×) and thread-pooled QuickJS TS hits 29 ms (23×) with 4× lower peak memory.',
  },
  {
    title: 'Zero-rewrite Playwright, BDD & WDIO migration',
    detail:
      'Run Playwright, playwright-bdd, @cucumber/cucumber, and WebdriverIO 7 Cucumber suites natively with auto-discovered configs and zero rewrite required.',
  },
  {
    title: 'First-class for Rust web apps',
    detail:
      'Boot Axum, Loco, Actix-web, or Leptos in-process on 127.0.0.1:0 and share real domain DTOs right inside cargo test.',
  },
  {
    title: 'Built-in diagnostics & audits',
    detail:
      'Ship offline trace viewing, axe-core accessibility audits, V8 heap diffs, and 19 DevTools performance insights out of the box.',
  },
  {
    title: 'AI-native in 13 focused MCP tools',
    detail:
      'Sandboxed run_script and native WebMCP collapse multi-turn agent loops into a single fast call.',
  },
];

export const MCP_SETUP_TABS: McpSetupTab[] = [
  {
    id: 'claude-code',
    label: 'Claude Code',
    filename: 'terminal',
    language: 'bash',
    code: `# Add ferridriver MCP server to Claude Code
claude mcp add ferridriver -- ferridriver mcp

# Or pin WebKit / custom flags
claude mcp add ferridriver -- ferridriver mcp --backend webkit --headless`,
  },
  {
    id: 'cursor',
    label: 'Cursor / Desktop',
    filename: 'mcp.json / claude_desktop_config.json',
    language: 'json',
    code: `{
  "mcpServers": {
    "ferridriver": {
      "command": "ferridriver",
      "args": ["mcp", "--headless"]
    }
  }
}`,
  },
  {
    id: 'windsurf',
    label: 'Windsurf',
    filename: 'mcp_config.json',
    language: 'json',
    code: `{
  "mcpServers": {
    "ferridriver": {
      "command": "ferridriver",
      "args": ["mcp", "--backend", "cdp-pipe", "--headless"]
    }
  }
}`,
  },
  {
    id: 'http',
    label: 'HTTP',
    filename: 'terminal',
    language: 'bash',
    code: `# Localhost HTTP endpoint (http://127.0.0.1:8080/mcp)
ferridriver mcp --transport http --port 8080

# Multi-client remote host (bearer token required off-loopback)
FERRIDRIVER_MCP_TOKEN="$TOKEN" \\
  ferridriver mcp --transport http --host 0.0.0.0 --port 8080`,
  },
  {
    id: 'extension',
    label: 'Extension',
    filename: 'extensions/release-gate.ts',
    language: 'ts',
    code: `// Dev loop: ferridriver ext dev ./extensions
// Live reload: ferridriver_extensions({ action: "reload" })
defineTool({
  name: 'acme.release_gate',
  description: 'Audit accessibility & Lighthouse page quality',
  exposeAsMcpTool: true,
  inputSchema: {
    type: 'object',
    properties: { url: { type: 'string' } },
    required: ['url'],
  },
  async handler({ page, args }) {
    await page.goto(args.url as string);
    const [a11y, quality] = await Promise.all([
      page.checkAccessibility({ tags: ['wcag2a', 'wcag2aa'] }),
      page.checkPageQuality(),
    ]);
    return {
      violations: a11y.violations.length,
      failedAudits: quality.audits.filter((a) => !a.passed).map((a) => a.id),
    };
  },
});`,
  },
];

export const BROWSER_TARGETS: BrowserTarget[] = [
  {
    id: 'chromium',
    name: 'Chromium',
    badge: 'DEFAULT',
    tone: 'default',
    protocol: 'CDP Pipe / WS',
    description:
      'chrome-headless-shell over CDP Pipe/WS. Default for maximum speed, performance tracing, and V8 heap snapshots.',
  },
  {
    id: 'firefox',
    name: 'Firefox',
    badge: 'STABLE',
    tone: 'stable',
    protocol: 'WebDriver BiDi',
    description:
      'Native WebDriver BiDi with full recordHar, downloads, network interception, and accessibility snapshots.',
  },
  {
    id: 'webkit',
    name: 'WebKit',
    badge: 'STABLE',
    tone: 'stable',
    protocol: 'WebKit Inspector',
    description:
      'Cross-platform Playwright WebKit across Linux, macOS, and Windows (Playwright.exe / pw_run.sh).',
  },
  {
    id: 'safari',
    name: 'Real Safari',
    badge: 'STABLE',
    tone: 'stable',
    protocol: 'W3C WebDriver',
    description:
      'Native macOS safaridriver W3C WebDriver for authentic Apple WebKit verification.',
  },
  {
    id: 'lightpanda',
    name: 'Lightpanda',
    badge: 'EXPERIMENTAL',
    tone: 'experimental',
    protocol: 'CDP WebSocket',
    description:
      'Ultra-fast Zig headless browser over CDP WebSocket. SHA-256 verified install via ferridriver install lightpanda.',
  },
  {
    id: 'ladybird',
    name: 'Ladybird',
    badge: 'EXPERIMENTAL',
    tone: 'experimental',
    protocol: 'WebDriver / BiDi',
    description:
      'Independent, from-scratch web engine over WebDriver / BiDi. SHA-256 verified install via ferridriver install ladybird.',
  },
  {
    id: 'android',
    name: 'Android & WebView',
    badge: 'MOBILE',
    tone: 'mobile',
    protocol: 'Rust ADB · API 35',
    description:
      'Pure-Rust ferridriver-adb TCP wire protocol, managed API 35 emulator, auto 10.0.2.2 loopback, Chrome + WebView + native UI Automator.',
  },
  {
    id: 'ios',
    name: 'iOS Simulator',
    badge: 'MOBILE',
    tone: 'mobile',
    protocol: 'CoreSimulator',
    description:
      'Real Mobile Safari on CoreSimulator with isolated Appium/XCUITest orchestration.',
  },
];

export const DIAGNOSTIC_TABS: DiagnosticTab[] = [
  {
    id: 'perf',
    label: 'DevTools Perf',
    badge: '19 Insights + Lantern',
    filename: 'tests/perf.rs',
    language: 'rust',
    code: `// Also available in TS (page.startTracing / stopTracing)
// and MCP: diagnostics({ type: "trace_start" | "trace_stop" })
page.start_tracing(None).await?;
page.goto("https://app.example.com").await?;
let events = page.stop_tracing().await?;

let report = ferridriver_perf::analyze_values(&events);
let lcp = report.metrics.largest_contentful_paint.unwrap();

assert!(lcp < 2500.0, "LCP regression: {lcp:.0} ms");
assert!(report.metrics.cumulative_layout_shift < 0.1);`,
  },
  {
    id: 'quality',
    label: 'Lighthouse Quality',
    badge: '10 Audits',
    filename: 'tests/quality.spec.ts',
    language: 'ts',
    code: `// Rust: let report = page.check_page_quality().await?;
import { test, expect } from '@ferridriver/test';

test('passes all 10 Lighthouse SEO & Best-Practices audits', async ({ page }) => {
  await page.goto('https://app.example.com');

  const report = await page.checkPageQuality();
  const failed = report.audits.filter((a) => !a.passed);
  expect(failed).toEqual([]);
});`,
  },
  {
    id: 'a11y',
    label: 'axe-core A11y',
    badge: '67 Lighthouse Rules',
    filename: 'tests/a11y.spec.ts',
    language: 'ts',
    code: `// Powered by axe-core/4.12.1 + 28 LIGHTHOUSE_ENABLED_RULES
const a11y = await page.checkAccessibility({
  include: ['main'],
  tags: ['wcag2a', 'wcag2aa'],
});

const blocking = a11y.violations.filter(
  (v) => v.impact === 'critical' || v.impact === 'serious',
);
expect(blocking).toEqual([]);`,
  },
  {
    id: 'heap',
    label: 'V8 Heap Diffs',
    badge: 'Leak Detection',
    filename: 'tests/heap-leak.spec.ts',
    language: 'ts',
    code: `const before = await page.takeHeapSnapshot();

for (let i = 0; i < 10; i++) {
  await page.getByRole('button', { name: 'Open modal' }).click();
  await page.keyboard.press('Escape');
}

const after = await page.takeHeapSnapshot();
const diff = after.diffSince(before);
const leaker = diff.find((d) => d.countDelta > 0)!;
const paths = after.retainingPaths(leaker.addedIds[0]);`,
  },
];

export const DEVTOOLS_STRIP_ITEMS: DevtoolsStripItem[] = [
  {
    eyebrow: 'Offline HTML Viewer',
    title: 'Embedded Trace Viewer',
    description:
      '100% offline HTML trace viewer with timeline, filmstrip, network waterfall, DOM snapshots, and console.',
  },
  {
    eyebrow: 'Live Watch Workbench',
    title: 'Interactive --ui Mode',
    description:
      'Live WebSocket test workbench with Inspector, Speedboard, Timeline, 1:1 pixel zoom loupe, and embedded traces for Rust, TypeScript, and BDD suites.',
  },
  {
    eyebrow: 'Record & Pick',
    title: 'Multi-Language Codegen',
    description:
      'Record flows or --pick-locator directly into Rust, TypeScript, or Gherkin BDD steps.',
  },
];

export const MCP_POWERHOUSE_ITEMS: McpPowerhouseItem[] = [
  {
    eyebrow: 'Low Context Tax',
    title: '13 Tools vs 58–69',
    description:
      'Agents spend tokens reasoning instead of parsing massive tool schemas, collapsing multi-step flows into one turn.',
  },
  {
    eyebrow: 'Live Iteration',
    title: 'Hot-Reloadable Extensions',
    description:
      'Author custom TypeScript tools with defineTool, iterate live with ferridriver ext dev, and reload mid-session with ferridriver_extensions({ action: "reload" }).',
  },
  {
    eyebrow: 'Dedicated Pipes',
    title: 'fd 3/4 Sidecars',
    description:
      'Spawn long-lived helper processes over dedicated NUL-delimited pipes without polluting MCP stdio.',
  },
  {
    eyebrow: 'Multi-Turn State',
    title: 'Named Sessions',
    description:
      'Persist isolated browser contexts across agent turns, parallel tabs, and multi-step workflows.',
  },
  {
    eyebrow: 'Page-Exposed Tools',
    title: 'WebMCP Support',
    description:
      'Discover and invoke page-exposed webmcp_tools and webmcp_call directly across every frame.',
  },
  {
    eyebrow: 'Automatic Scrubbing',
    title: 'Secrets Redaction',
    description:
      'Multi-encoding <secret>NAME</secret> scrubbing across URLs, JSON escapes, Base64, and <credential> headers.',
  },
];
