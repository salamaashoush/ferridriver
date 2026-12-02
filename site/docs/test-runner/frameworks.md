---
title: Testing Rust web apps
description: Copy-paste E2E browser testing guides for Axum, Ferro, Kit, Cot, Loco.rs, Actix-web, Leptos, Dioxus, and HTMX in native Rust without Node.js.
---

# Testing Rust Web Apps

Test your Rust web application end-to-end in a real browser — Chromium, Firefox, or WebKit — without Node.js, npm, or a second language. (Prefer Playwright-style TypeScript specs? See [TypeScript & JS specs](/test-runner/typescript).)

## Why E2E test Rust apps in Rust?

- **Zero Node.js toolchain.** One `Cargo.toml`, one `cargo test --test e2e`, one CI environment. No `package.json`, no TypeScript test harness drifting behind your Rust backend.
- **Shared Rust domain types.** Import your app's own `Todo`, `User`, and request/response DTOs directly inside E2E tests. A field rename in your backend fails `cargo test` at compile time.
- **In-process servers on ephemeral ports.** `AppServer::spawn_tcp` and `AppServer::spawn_std_tcp` bind `127.0.0.1:0`, spawn your router on the test Tokio runtime, and trigger graceful shutdown automatically.
- **Direct DB and application-state assertions.** Drive the real UI in Chromium, assert HTTP API responses with `expect(&resp).to_have_status(200)?`, and query your SQLx / SeaORM pool or in-memory state in the very same test function.

Add `ferridriver-test` to `[dev-dependencies]` and declare a `harness = false` integration test binary:

```toml title="Cargo.toml"
[dev-dependencies]
ferridriver-test = "0.8"
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }

[[test]]
name = "e2e"
harness = false
```

Run it like any Cargo integration test, or launch the interactive UI with `ferridriver rust-test --ui` (works out of the box with `ferridriver-test`'s lean `default = []` features):

```bash
ferridriver install chromium
cargo test --test e2e
cargo test --test e2e creates_todo -- --headed
ferridriver rust-test --test e2e --ui
```

---

## Axum

Two patterns cover almost every Axum codebase: a **shared global server** for fast read-mostly suites, and a **per-test isolated server** when every test needs a clean database.

### Shared global server with `Harness`

Start one in-process Axum server in `ferridriver_test::main!(|harness| ...)`, wire its ephemeral address as the default `base_url`, and seed shared state into the global fixture pool:

```rust title="tests/e2e.rs"
use ferridriver_test::prelude::*;
use my_app::{AppState, CreateTodo, Todo, router};

#[ferritest]
async fn creates_todo_through_ui_and_api(
    page: &Page,
    request: &HttpClient,
    state: &AppState,
) -> ferridriver_test::Result<()> {
    // 1. Drive the real browser against the in-process Axum server.
    page.goto("/").await?;
    page.locator("#todo-title").fill("Ship v1.0").await?;
    page.get_by_role("button").name("Add").click().await?;
    expect(page.locator("#todo-list li")).to_have_text("Ship v1.0").await?;

    // 2. Verify the JSON API using the shared Rust domain type.
    let resp = request.get("/api/todos").await?;
    expect(&resp).to_have_status(200)?;
    let todos: Vec<Todo> = resp.json()?;
    assert_eq!(todos.len(), 1);
    assert_eq!(todos[0].title, "Ship v1.0");

    // 3. Assert directly against the in-process application state.
    assert_eq!(state.todo_count().await, 1);

    // 4. Create via API using the same CreateTodo DTO, verify in the browser.
    let created = request
        .post("/api/todos")
        .json_body(&CreateTodo { title: "Write docs".into() })?
        .await?;
    expect(&created).to_have_status(201)?;
    page.reload().await?;
    expect(page.locator("#todo-list li")).to_have_count(2).await?;
    Ok(())
}

ferridriver_test::main!(|harness| async move {
    let state = AppState::in_memory();
    let app = router(state.clone());

    let server = AppServer::spawn_tcp(|listener, shutdown| async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown)
            .await
    })
    .await?;

    let code = harness
        .base_url(server.base_url())
        .fixture("state", state)
        .run()
        .await;

    server.shutdown().await;
    Ok::<_, TestFailure>(code)
});
```

### Per-test isolated server + fresh SQLite/SQLx DB

When tests mutate database state in parallel, spawn a fresh server and in-memory SQLite (or per-test Postgres schema) inside a test-scoped `#[fixture]`. Override the built-in `base_url` fixture so `page.goto("/...")` and `request.get("/...")` automatically resolve against that test's server:

```rust title="tests/isolated_e2e.rs"
use ferridriver_test::prelude::*;
use sqlx::SqlitePool;

struct TestApp {
    server: AppServer,
    db: SqlitePool,
}

#[fixture(scope = "test")]
async fn app() -> ferridriver_test::Result<Fixture<TestApp>> {
    let db = SqlitePool::connect("sqlite::memory:").await?;
    sqlx::migrate!().run(&db).await?;

    let router = my_app::router(db.clone());
    let server = AppServer::spawn_tcp(|listener, shutdown| async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(shutdown)
            .await
    })
    .await?;

    Ok(Fixture::new(TestApp { server, db }).on_teardown(|app| async move {
        app.server.shutdown().await;
        app.db.close().await;
    }))
}

/// Built-in `page` and `request` fixtures check for a user-defined `base_url`
/// fixture automatically — relative URLs resolve against this test's server.
#[fixture(scope = "test")]
fn base_url(app: &TestApp) -> String {
    app.server.base_url().to_owned()
}

#[ferritest]
async fn signup_persists_user_row(page: &Page, app: &TestApp) -> ferridriver_test::Result<()> {
    page.goto("/signup").await?;
    page.locator("#email").fill("ada@example.com").await?;
    page.get_by_role("button").name("Create account").click().await?;
    expect(page).to_have_url("/welcome").await?;

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users WHERE email = ?")
        .bind("ada@example.com")
        .fetch_one(&app.db)
        .await?;
    assert_eq!(count, 1);
    Ok(())
}

ferridriver_test::main!();
```

Every parallel worker runs each test against its own ephemeral port and its own isolated SQLite pool, with automatic LIFO teardown when the test finishes.

---

## Full-Stack Rust Frameworks (Ferro, Kit, Cot & Laravel-inspired stacks)

Modern batteries-included Rust web frameworks — such as **Ferro**, **Kit**, **Cot**, and custom Laravel-inspired stacks built on Axum + Tokio + SeaORM + Inertia.js / Askama / HTMX — expose an application router or test-server builder directly in Rust.

With `ferridriver-test`, you test the full stack (migrations, middleware, CSRF tokens, session cookies, Inertia/SSR rendering, and SeaORM models) inside a single Rust binary:

```rust title="tests/fullstack_e2e.rs"
use ferridriver_test::prelude::*;
use sea_orm::{Database, DatabaseConnection, EntityTrait};

struct FullStackApp {
    server: AppServer,
    db: DatabaseConnection,
}

#[fixture(scope = "test")]
async fn app() -> ferridriver_test::Result<Fixture<FullStackApp>> {
    let db = Database::connect("sqlite::memory:").await?;
    my_app::migrator::Migrator::up(&db, None).await?;

    // Build your framework's Axum / Tower router with the test DB handle.
    let router = my_app::build_router(db.clone()).await?;
    let server = AppServer::spawn_tcp(|listener, shutdown| async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(shutdown)
            .await
    })
    .await?;

    Ok(Fixture::new(FullStackApp { server, db }).on_teardown(|app| async move {
        app.server.shutdown().await;
    }))
}

#[fixture(scope = "test")]
fn base_url(app: &FullStackApp) -> String {
    app.server.base_url().to_owned()
}

#[ferritest]
async fn inertia_or_ssr_dashboard_flow(
    page: &Page,
    app: &FullStackApp,
) -> ferridriver_test::Result<()> {
    page.goto("/login").await?;
    page.get_by_label("Email").fill("founder@example.com").await?;
    page.get_by_label("Password").fill("hunter2").await?;
    page.get_by_role("button").name("Sign in").click().await?;

    expect(page).to_have_url("/dashboard").await?;
    expect(page.get_by_role("heading")).to_have_text("Dashboard").await?;

    // Inspect SeaORM entities directly in the same test.
    let sessions = my_app::entities::session::Entity::find().all(&app.db).await?;
    assert_eq!(sessions.len(), 1);
    Ok(())
}
```

:::tip Pairing E2E tests with `ferridriver mcp` and `--debug`
During development, run `ferridriver mcp` alongside your dev server so coding agents can inspect live DOM/ARIA snapshots and network errors, or pause a failing Rust test with `ferridriver rust-test --debug=fail` to inspect the live page over a [named session](/scripting/named-sessions). Both share the exact same browser engine and locator semantics. Using `--debug` or `--debug=fail` in a Rust harness binary requires adding `ferridriver-script` to `[dev-dependencies]` and linking it in your test file with `use ferridriver_script as _;`.
:::

---

## Loco.rs

Loco.rs apps boot cleanly in-process via `loco_rs::boot::create_app`. Bind its router with `AppServer::spawn_tcp` and expose Loco's `AppContext` as a fixture so tests can assert against SeaORM and Loco's stub mailer directly:

```rust title="tests/loco_e2e.rs"
use ferridriver_test::prelude::*;
use loco_rs::{
    app::AppContext,
    boot::{StartMode, create_app},
    config::Config,
    environment::Environment,
};
use my_loco_app::app::App;
use migration::Migrator;

struct LocoTestApp {
    server: AppServer,
    ctx: AppContext,
}

#[fixture(scope = "global")]
async fn loco_app() -> ferridriver_test::Result<Fixture<LocoTestApp>> {
    let env = Environment::Test;
    let config = Config::new(&env)?;
    let boot = create_app::<App, Migrator>(StartMode::ServerOnly, &env, config).await?;
    let router = boot.router.ok_or_else(|| TestFailure::msg("Loco router missing"))?;
    let ctx = boot.app_context;

    let server = AppServer::spawn_tcp(|listener, shutdown| async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(shutdown)
            .await
    })
    .await?;

    Ok(Fixture::new(LocoTestApp { server, ctx }).on_teardown(|app| async move {
        app.server.shutdown().await;
    }))
}

#[fixture(scope = "global")]
fn base_url(loco_app: &LocoTestApp) -> String {
    loco_app.server.base_url().to_owned()
}

#[ferritest]
async fn password_reset_sends_email(
    page: &Page,
    loco_app: &LocoTestApp,
) -> ferridriver_test::Result<()> {
    page.goto("/forgot-password").await?;
    page.locator("input[name=email]").fill("user@example.com").await?;
    page.get_by_role("button").name("Send reset link").click().await?;

    expect(page.get_by_text("Check your inbox")).to_be_visible().await?;

    // Inspect Loco's in-memory test mailer or SeaORM connection via `loco_app.ctx`.
    let deliveries = loco_app
        .ctx
        .mailer
        .as_ref()
        .ok_or_else(|| TestFailure::msg("test mailer"))?
        .deliveries();
    assert_eq!(deliveries.len(), 1);
    Ok(())
}

ferridriver_test::main!();
```

---

## Actix-web

Actix-web's `HttpServer::listen` takes a `std::net::TcpListener`. Use `AppServer::spawn_std_tcp` and forward the `ShutdownSignal` to Actix's `ServerHandle::stop(true)`:

```rust title="tests/actix_e2e.rs"
use actix_web::{App, HttpResponse, HttpServer, web};
use ferridriver_test::prelude::*;

async fn index() -> HttpResponse {
    HttpResponse::Ok()
        .content_type("text/html; charset=utf-8")
        .body("<h1>Actix Todo</h1><button id='ping'>Ping</button>")
}

ferridriver_test::main!(|harness| async move {
    let server = AppServer::spawn_std_tcp(|listener, shutdown| async move {
        let srv = HttpServer::new(|| App::new().route("/", web::get().to(index)))
            .workers(1)
            .listen(listener)?
            .run();

        let handle = srv.handle();
        tokio::spawn(async move {
            shutdown.await;
            handle.stop(true).await;
        });

        srv.await
    })
    .await?;

    let code = harness.base_url(server.base_url()).run().await;
    server.shutdown().await;
    Ok::<_, TestFailure>(code)
});
```

`AppServer::spawn_std_tcp` binds `127.0.0.1:0` synchronously before spawning the server task, so `server.base_url()` is ready immediately with zero port conflicts across parallel runs.

---

## Leptos & Dioxus

### SSR + Wasm hydration

Full-stack Leptos (Axum/Actix) and Dioxus Fullstack apps serve SSR HTML first and then attach event listeners once the WebAssembly bundle hydrates. Start the SSR server in-process with `AppServer::spawn_tcp` (just like the Axum section above), and follow these hydration practices so tests are never flaky:

1. **Never use `page.wait_for_timeout(...)` for hydration.** Rely on auto-retrying web-first assertions or an explicit hydration marker.
2. **Expose a hydration attribute in dev/test builds** (for example, set `data-hydrated="true"` on `<body>` inside a root `Effect` / `use_effect`):

   ```rust title="tests/hydration_e2e.rs"
   #[ferritest]
   async fn counter_increments_after_hydration(page: &Page) -> ferridriver_test::Result<()> {
       page.goto("/").await?;
       // Wait for Wasm hydration before clicking interactive controls.
       expect(page.locator("body"))
           .to_have_attribute("data-hydrated", "true")
           .await?;

       page.get_by_role("button").name("+1").click().await?;
       expect(page.locator("#count")).to_have_text("1").await?;
       Ok(())
   }
   ```

3. **Retry idempotent interactions with `to_pass`** when you cannot add a hydration marker to a third-party widget:

   ```rust
   use ferridriver_test::expect::AssertionFailure;

   to_pass(Duration::from_secs(5), || async {
       page.get_by_role("button")
           .name("Open menu")
           .click()
           .await
           .map_err(|e| AssertionFailure::new(e.to_string(), None))?;
       expect(page.get_by_role("menu")).timeout(500).to_be_visible().await?;
       Ok(())
   })
   .await?;
   ```

### Client-side Wasm (CSR) apps

A CSR app (Leptos CSR, Dioxus Web, Yew) compiles for `wasm32-unknown-unknown`, while the E2E harness runs on your host target. Gate `ferridriver-test` under host-only `dev-dependencies` and enable the `ui-server` feature so the built-in static file server is compiled in for `[[test.webServer]] staticDir`:

```toml title="Cargo.toml"
[target.'cfg(not(target_arch = "wasm32"))'.dev-dependencies]
ferridriver-test = { version = "0.8", features = ["ui-server"] }
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

Build the static bundle first (`trunk build` or `dx build --platform web`) and let `ferridriver.toml` serve the built files with SPA fallback:

```toml title="ferridriver.toml"
[[test.webServer]]
staticDir = "dist"   # Trunk; for Dioxus: "target/dx/<app>/debug/web/public"
spa = true           # Fallback client-side routes to index.html
```

:::tip Prefer pre-built `staticDir` over live dev servers
Dev servers like `trunk serve` or `dx serve` often answer HTTP requests while Wasm is still compiling, causing early tests to hit a build-progress screen.
:::

---

## HTMX + Askama / Maud

Server-rendered HTML templates (Askama, Maud, Tera, MiniJinja) paired with HTMX need **zero JavaScript build step** — and with `ferridriver-test`, your E2E suite needs zero JavaScript too.

Because `expect(...)` auto-retries on Playwright's polling schedule, HTMX DOM swaps require no manual sleeps:

```rust title="tests/htmx_e2e.rs"
#[ferritest]
async fn htmx_adds_and_deletes_item(
    page: &Page,
    state: &AppState,
) -> ferridriver_test::Result<()> {
    page.goto("/todos").await?;

    // Fill the form and trigger hx-post="/todos" hx-target="#todo-list" hx-swap="beforeend".
    page.locator("input[name=title]").fill("Zero-JS full-stack").await?;
    let waiter = page.wait_for_response(UrlMatcher::glob("**/todos")?, None);
    page.get_by_role("button").name("Add").click().await?;
    let resp = waiter.await?;
    assert_eq!(resp.status(), 200);

    // Auto-waits until HTMX finishes swapping the returned <li> fragment into the DOM.
    let item = page.locator("#todo-list li").filter().has_text("Zero-JS full-stack");
    expect(&item).to_be_visible().await?;

    // Delete via hx-delete and verify both the DOM and the Rust backend state.
    item.get_by_role("button").name("Delete").click().await?;
    expect(&item).to_be_hidden().await?;
    assert_eq!(state.todo_count().await, 0);
    Ok(())
}
```

---

## CI Workflow (GitHub Actions)

No `actions/setup-node`, no `npm ci`, no Playwright JavaScript package. Install the `ferridriver` CLI, cache the browser binary, and run `cargo test --test e2e`:

```yaml title=".github/workflows/e2e.yml"
name: E2E Tests

on:
  push:
    branches: [main]
  pull_request:

jobs:
  e2e:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4

      - uses: dtolnay/rust-toolchain@stable

      - uses: Swatinem/rust-cache@v2

      - name: Install ferridriver CLI
        run: |
          curl -fsSL https://github.com/salamaashoush/ferridriver/releases/latest/download/ferridriver-x86_64-unknown-linux-gnu.tar.gz \
            | tar xz -C ~/.cargo/bin

      - name: Cache Chromium browser
        uses: actions/cache@v4
        with:
          path: ~/.cache/ferridriver
          key: ferridriver-chromium-${{ runner.os }}

      - name: Install Chromium + Linux system libs
        run: ferridriver install --with-deps chromium

      - name: Run Rust E2E suite
        run: cargo test --test e2e -- --reporter terminal,html,junit=test-results/junit.xml --trace retain-on-failure

      - name: Upload E2E report and traces on failure
        if: failure()
        uses: actions/upload-artifact@v4
        with:
          name: ferridriver-report
          path: |
            playwright-report/
            test-results/
```

See [Rust tests](/test-runner/rust) for the full `#[ferritest]` reference and [Fixtures and hooks](/test-runner/fixtures-and-hooks) for scoped lifecycle management.
