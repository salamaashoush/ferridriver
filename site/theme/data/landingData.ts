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
  links: Array<{
    label: string;
    href: string;
  }>;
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
        text: '  Rolldown + QuickJS · 1 passed · no Node or Bun required',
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
    And I click the button "Apply"
    Then the element "[data-testid='cart-total']" should have text "$49.00"
    And the element "[role='status']" should be visible`,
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
    value: '4 Protocols',
    label: 'One Dispatch Core',
    detail: 'CDP · WebKit · BiDi · WebDriver across 6 desktop + mobile targets',
  },
  {
    value: '1 Binary',
    label: 'Zero Runtime Sprawl',
    detail: 'Zero Node or Bun required for TS specs, BDD, MCP, or trace viewer',
  },
  {
    value: '1.6–2.4×',
    label: 'Suite Throughput',
    detail: 'Faster suite wall-time vs Playwright · 58% lower peak RSS',
  },
  {
    value: '281 Crates',
    label: 'Lean Rust Graph',
    detail: 'Lean default Rust dep graph for fast cargo builds',
  },
  {
    value: '13 MCP Tools',
    label: 'Agent-Native',
    detail: 'llms.txt + run_script + WebMCP native for coding agents',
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
      'Rolldown bundles TypeScript specs in milliseconds and QuickJS workers execute them directly on top of the Rust engine. Keep your familiar test(), expect(), fixtures, and page.route() API — or import @ferridriver/node via NAPI-RS.',
    highlights: [
      'Drop-in @ferridriver/test and Playwright-compatible spec execution',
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

[[projects]]
name = "chromium"
backend = "cdp-pipe"

[[projects]]
name = "webkit"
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
      '163 built-in steps plus Rust, JS/TS, and playwright-bdd step bodies.',
    description:
      'Execute .feature files directly from the ferridriver binary with zero Cucumber runtime boilerplate. Start immediately with 163 built-in browser steps, then layer custom TypeScript or Rust step definitions as flows grow.',
    highlights: [
      'Supports Given/When/Then hooks, Scenario Outlines, DataTables, and tag filters',
      'Native TypeScript step bodies compiled once to QuickJS bytecode',
      'Compatible with playwright-bdd style createBdd() step authoring',
    ],
    cliCommand: 'ferridriver bdd features/ --tags "@smoke and not @wip"',
    filename: 'steps/cart.steps.ts',
    language: 'ts',
    code: `import { Given, When, Then, expect } from '@ferridriver/bdd';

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
    links: [
      { label: 'BDD overview', href: '/bdd/overview' },
      { label: 'JS / TS step API', href: '/bdd/javascript-api' },
      { label: 'Built-in steps', href: '/bdd/steps' },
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
  heapNodes: snapshot.nodeCount,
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

export const BENCHMARK_SUITES: BenchmarkRow[] = [
  {
    label: 'Runner dispatch (96 tests, no fixtures)',
    note: 'M5 Max · 4 workers · pure discovery, dispatch & reporting',
    ferriDisplay: '23 ms',
    pwDisplay: '634 ms',
    ferriValue: 23,
    pwValue: 634,
    ratioBadge: '27.6× faster',
  },
  {
    label: '96 hermetic DOM tests (4 workers)',
    note: 'M5 Max · same chrome-headless-shell · contextPrewarm = 0',
    ferriDisplay: '1,411 ms',
    pwDisplay: '2,259 ms',
    ferriValue: 1411,
    pwValue: 2259,
    ratioBadge: '1.60× faster',
  },
  {
    label: '96 hermetic DOM tests (12 workers)',
    note: 'M3 Pro 12-core · Playwright regresses at 12 Node workers',
    ferriDisplay: '2,227 ms',
    pwDisplay: '5,391 ms',
    ferriValue: 2227,
    pwValue: 5391,
    ratioBadge: '2.42× faster',
  },
  {
    label: 'Peak process-tree RSS (workload D)',
    note: 'Runner + workers + browsers summed every 100ms (4w)',
    ferriDisplay: '1.1 GB',
    pwDisplay: '2.6 GB',
    ferriValue: 1.1,
    pwValue: 2.6,
    ratioBadge: '58% less RAM',
  },
];

export const BENCHMARK_PER_OP: BenchmarkRow[] = [
  {
    label: 'locator.boundingBox()',
    note: 'Median of 15 runs · Linux · cdp-pipe vs Playwright 1.60',
    ferriDisplay: '0.11 ms',
    pwDisplay: '0.66 ms',
    ferriValue: 0.11,
    pwValue: 0.66,
    ratioBadge: '6.0× faster',
  },
  {
    label: 'locator.allTextContents()',
    note: 'Driver-bound DOM read across matching nodes',
    ferriDisplay: '0.13 ms',
    pwDisplay: '0.45 ms',
    ferriValue: 0.13,
    pwValue: 0.45,
    ratioBadge: '3.5× faster',
  },
  {
    label: 'locator.textContent()',
    note: 'Single-locator text extraction over CDP pipe',
    ferriDisplay: '0.09 ms',
    pwDisplay: '0.30 ms',
    ferriValue: 0.09,
    pwValue: 0.3,
    ratioBadge: '3.3× faster',
  },
  {
    label: 'locator.fill({ force: true })',
    note: 'Identical force: true flag on both sides',
    ferriDisplay: '0.34 ms',
    pwDisplay: '0.85 ms',
    ferriValue: 0.34,
    pwValue: 0.85,
    ratioBadge: '2.5× faster',
  },
  {
    label: 'page.screenshot()',
    note: 'Browser-bound PNG encode — honest parity',
    ferriDisplay: '33.2 ms',
    pwDisplay: '33.3 ms',
    ferriValue: 33.2,
    pwValue: 33.3,
    ratioBadge: '1.0× parity',
    isParity: true,
  },
];

export const TRADEOFF_WINS: string[] = [
  'Single native binary runs Rust tests, TypeScript specs, Gherkin BDD, trace viewer, and MCP server with zero Node.js required.',
  '16–27× faster test runner dispatch and 58% lower peak memory because QuickJS threads replace per-worker Node processes.',
  'First-class Rust E2E ergonomics: shared domain DTOs, in-process AppServer on ephemeral ports, and cargo test CI simplicity.',
  'Compact 13-tool MCP surface with sandboxed run_script, WebMCP, axe-core audits, and 19 DevTools performance insights.',
];

export const TRADEOFF_LIMITS: string[] = [
  'Pre-1.0 (0.8.x): APIs are settling rapidly; pick Playwright if you require strict 1.x semver stability guarantees today.',
  'Rust and Node/Bun (NAPI-RS) bindings only — no first-party Python, Java, or .NET SDKs.',
  'Playwright WebKit runs on Linux and macOS only (no Windows WebKit support yet).',
  'HAR recording (recordHar) works on CDP and WebKit, but is not yet supported on the Firefox BiDi backend.',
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
    label: 'Cursor / Claude Desktop',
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
    label: 'Windsurf / Antigravity',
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
    label: 'HTTP Remote',
    filename: 'terminal',
    language: 'bash',
    code: `# Localhost HTTP endpoint (http://127.0.0.1:8080/mcp)
ferridriver mcp --transport http --port 8080

# Multi-client remote host (bearer token required off-loopback)
FERRIDRIVER_MCP_TOKEN="$TOKEN" \\
  ferridriver mcp --transport http --host 0.0.0.0 --port 8080`,
  },
];
