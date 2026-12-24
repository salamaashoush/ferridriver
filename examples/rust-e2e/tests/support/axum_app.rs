//! Full-stack in-process Axum SSR + JSON API Todo app tested end to end.
//!
//! Demonstrates the Rust-native full-stack E2E workflow:
//! - Shared Rust domain structs (`Todo`, `CreateTodo`) used by both Axum
//!   handlers and E2E tests.
//! - Ephemeral loopback servers spun up in-process via `AppServer::spawn_tcp`:
//!   one shared by the run through `harness.serve`, and one per test from a
//!   fixture, for tests that change the app's state.
//! - Real browser interactions (`page.goto`, `fill`, `click`, `wait_for_url`,
//!   `expect(...)`) combined with typed HTTP API assertions
//!   (`expect(&resp).to_have_status(...)`, `resp.json::<Vec<Todo>>()`) and
//!   direct assertions against in-process Rust state (`Arc<RwLock<Vec<Todo>>>`).

use std::fmt::Write as _;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Html;
use axum::routing::{get, post};
use axum::{Json, Router};
use ferridriver_test::prelude::*;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

/// Shared Rust domain type used by both the Axum API and the E2E tests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Todo {
  id: u64,
  title: String,
  done: bool,
}

/// Shared request payload used by both `POST /api/todos` and test API calls.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CreateTodo {
  title: String,
}

type SharedTodos = Arc<RwLock<Vec<Todo>>>;

/// Handle injected into E2E tests: holds the live in-process `AppServer` and
/// a direct handle to its in-memory state.
struct TodoApp {
  server: AppServer,
  todos: SharedTodos,
}

impl TodoApp {
  #[must_use]
  fn url(&self, path: &str) -> String {
    self.server.url(path)
  }

  #[must_use]
  fn request(&self) -> HttpClient {
    self.server.request()
  }
}

fn escape_html(input: &str) -> String {
  let mut out = String::with_capacity(input.len());
  for ch in input.chars() {
    match ch {
      '&' => out.push_str("&amp;"),
      '<' => out.push_str("&lt;"),
      '>' => out.push_str("&gt;"),
      '"' => out.push_str("&quot;"),
      '\'' => out.push_str("&#39;"),
      _ => out.push(ch),
    }
  }
  out
}

async fn render_index(State(todos): State<SharedTodos>) -> Html<String> {
  let snapshot = todos.read().await.clone();
  let mut list_items = String::new();
  for todo in &snapshot {
    let title = escape_html(&todo.title);
    let _ = write!(
      list_items,
      r#"<li data-id="{}"><a href="/todos/{}">{}</a></li>"#,
      todo.id, todo.id, title
    );
  }
  Html(format!(
    r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>Axum Todos</title></head>
<body>
  <h1>Axum Todos</h1>
  <form id="new-todo">
    <input id="todo-title" name="title" placeholder="What needs doing?">
    <button type="submit">Add</button>
  </form>
  <ul id="todo-list">{list_items}</ul>
  <p id="mock-banner"></p>
  <script>
    const form = document.getElementById('new-todo');
    const input = document.getElementById('todo-title');
    const list = document.getElementById('todo-list');
    form.addEventListener('submit', async (event) => {{
      event.preventDefault();
      const title = input.value.trim();
      if (!title) return;
      const res = await fetch('/api/todos', {{
        method: 'POST',
        headers: {{ 'content-type': 'application/json' }},
        body: JSON.stringify({{ title }}),
      }});
      if (!res.ok) return;
      const todo = await res.json();
      const li = document.createElement('li');
      li.dataset.id = String(todo.id);
      const a = document.createElement('a');
      a.href = `/todos/${{todo.id}}`;
      a.textContent = todo.title;
      li.appendChild(a);
      list.appendChild(li);
      input.value = '';
    }});
  </script>
</body>
</html>"#
  ))
}

async fn render_detail(State(todos): State<SharedTodos>, Path(id): Path<u64>) -> (StatusCode, Html<String>) {
  let found = {
    let guard = todos.read().await;
    guard.iter().find(|todo| todo.id == id).cloned()
  };
  match found {
    Some(todo) => {
      let title = escape_html(&todo.title);
      let status = if todo.done { "completed" } else { "open" };
      (
        StatusCode::OK,
        Html(format!(
          r#"<!doctype html>
<html lang="en">
<head><meta charset="utf-8"><title>{title} — Axum Todos</title></head>
<body>
  <h1>{title}</h1>
  <p id="status">{status}</p>
  <a href="/">Back</a>
</body>
</html>"#
        )),
      )
    },
    None => (StatusCode::NOT_FOUND, Html("<h1>Not Found</h1>".to_owned())),
  }
}

async fn list_todos(State(todos): State<SharedTodos>) -> Json<Vec<Todo>> {
  let snapshot = todos.read().await.clone();
  Json(snapshot)
}

async fn create_todo(State(todos): State<SharedTodos>, Json(payload): Json<CreateTodo>) -> (StatusCode, Json<Todo>) {
  let mut guard = todos.write().await;
  let next_id = u64::try_from(guard.len()).unwrap_or(0).saturating_add(1);
  let todo = Todo {
    id: next_id,
    title: payload.title,
    done: false,
  };
  guard.push(todo.clone());
  (StatusCode::CREATED, Json(todo))
}

fn router(todos: SharedTodos) -> Router {
  Router::new()
    .route("/", get(render_index))
    .route("/todos/{id}", get(render_detail))
    .route("/api/todos", get(list_todos).post(create_todo))
    .route("/api/health", post(|| async { StatusCode::OK }))
    .with_state(todos)
}

async fn serve_todos(todos: SharedTodos) -> ferridriver_test::Result<AppServer> {
  AppServer::spawn_tcp(|listener, shutdown| async move {
    axum::serve(listener, router(todos))
      .with_graceful_shutdown(shutdown)
      .await
  })
  .await
}

/// The app every test can reach by a relative URL, for `harness.serve`.
pub(crate) async fn serve_shared() -> ferridriver_test::Result<AppServer> {
  let welcome = Todo {
    id: 1,
    title: "Shared by the whole run".to_owned(),
    done: false,
  };
  serve_todos(Arc::new(RwLock::new(vec![welcome]))).await
}

#[ferritest(tag = "fullstack")]
async fn opens_the_shared_server_by_relative_url(page: &Page, request: &HttpClient) -> ferridriver_test::Result<()> {
  page.goto("/todos/1").await?;
  expect(page.get_by_role("heading"))
    .to_have_text("Shared by the whole run")
    .await?;
  let todos: Vec<Todo> = request.get("/api/todos").await?.json()?;
  assert_eq!(todos.len(), 1);
  Ok(())
}

/// Per-test isolated Axum server bound to `127.0.0.1:0` with graceful shutdown.
#[fixture(scope = "test")]
async fn todo_app() -> ferridriver_test::Result<Fixture<TodoApp>> {
  let todos: SharedTodos = Arc::new(RwLock::new(Vec::new()));
  let server = serve_todos(Arc::clone(&todos)).await?;
  Ok(Fixture::new(TodoApp { server, todos }).on_teardown(|app| async move {
    app.server.shutdown().await;
  }))
}

#[ferritest(tag = "fullstack")]
async fn adds_todo_via_ui_verifies_api_and_in_process_state(
  page: &Page,
  todo_app: &TodoApp,
) -> ferridriver_test::Result<()> {
  step("add a todo through the browser UI", || async {
    page.goto(&todo_app.url("/")).await?;
    expect(page.get_by_role("heading")).to_have_text("Axum Todos").await?;
    page.locator("#todo-title").fill("Ship Rust E2E").timeout(2_000).await?;
    page.get_by_role("button").name("Add").click().await?;
    expect(page.locator("#todo-list li"))
      .timeout(2_000)
      .to_have_text("Ship Rust E2E")
      .await?;
    Ok::<_, TestFailure>(())
  })
  .await?;

  let api_todos = step("verify JSON API using shared Rust Todo type", || async {
    let resp = todo_app.request().get("/api/todos").await?;
    expect(&resp).to_be_ok()?;
    expect(&resp).to_have_status(200)?;
    expect(&resp).to_have_header("content-type", regex::Regex::new("application/json")?)?;
    let todos: Vec<Todo> = resp.json()?;
    assert_eq!(todos.len(), 1);
    assert_eq!(todos[0].title, "Ship Rust E2E");
    assert!(!todos[0].done);
    Ok::<_, TestFailure>(todos)
  })
  .await?;

  // Assert directly against the live in-process Rust application state.
  let state = todo_app.todos.read().await;
  assert_eq!(state.as_slice(), api_todos.as_slice());
  Ok(())
}

#[ferritest(tag = "fullstack")]
async fn seeds_via_api_navigates_and_intercepts_json_route(
  page: &Page,
  todo_app: &TodoApp,
) -> ferridriver_test::Result<()> {
  let created = todo_app
    .request()
    .post("/api/todos")
    .json_body(&CreateTodo {
      title: "Zero Node.js".to_owned(),
    })?
    .await?;
  expect(&created).to_have_status(201)?;
  let seeded: Todo = created.json()?;

  // SSR renders the seeded todo immediately on initial page load.
  page.goto(&todo_app.url("/")).await?;
  let link = page.get_by_role("link").name(&seeded.title);
  expect(&link).timeout(2_000).to_be_visible().await?;
  link.click().await?;

  // Wait for navigation to the SSR detail route.
  page.wait_for_url("**/todos/1").timeout(2_000).await?;
  expect(page.get_by_role("heading")).to_have_text(&seeded.title).await?;
  expect(page.locator("#status")).to_have_text("open").await?;

  // Intercept a browser fetch with `Route::fulfill_json` using the shared Rust type.
  let mocked_payload = vec![Todo {
    id: 99,
    title: "Mocked from Rust".to_owned(),
    done: true,
  }];
  let _route = page
    .route("**/api/todos", move |route| {
      let _ = route.fulfill_json(&mocked_payload);
    })
    .await?;

  let mocked_title: String = page
    .eval("async () => { const r = await fetch('/api/todos'); const d = await r.json(); return d[0].title; }")
    .await?;
  assert_eq!(mocked_title, "Mocked from Rust");
  Ok(())
}
