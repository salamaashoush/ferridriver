//! Turns every Rust block of the READMEs and the documentation into a doc
//! test, which `cargo test --doc` compiles and does not run.
//!
//! A block with tests, fixtures or functions stands for a file and is compiled
//! as one. Any other is a fragment: it is the body of a function that has the
//! handles named in [`HANDLES`]. What belongs to the reader's own crate is
//! stood in for by [`STAND_INS`], and a block marked `rust partial`, which
//! needs more than that, is left out.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{env, fs};

type Failure = Box<dyn std::error::Error>;

/// What a fragment finds in scope.
const HANDLES: &str = "browser: &Browser, context: &BrowserContext, page: &Page, frame: &Frame, locator: &Locator, \
                       request: &HttpClient, worker: &Worker, ctx: &TestContext";

/// The reader's crate, as the documentation has it.
const STAND_INS: &str = r"
#[allow(dead_code)]
mod stand_ins {
  pub mod my_app {
    #[derive(Clone, Default)]
    pub struct AppState;
    impl AppState {
      pub fn in_memory() -> Self { Self }
      pub async fn todo_count(&self) -> usize { 0 }
    }
    #[derive(serde::Deserialize)]
    pub struct Todo { pub title: String }
    #[derive(serde::Serialize)]
    pub struct CreateTodo { pub title: String }
    pub fn router(_: AppState) -> axum::Router { axum::Router::new() }
  }
  pub use my_app::{AppState, Todo};
  pub struct User { pub name: String }
  pub struct DbHandle;
  impl DbHandle {
    pub async fn connect() -> ferridriver_test::Result<Self> { Ok(Self) }
    pub async fn seed_users(&self) -> ferridriver_test::Result<Vec<User>> { Ok(Vec::new()) }
    pub async fn drop_schema(&self) {}
    pub async fn pending_jobs(&self) -> usize { 0 }
  }
}
";

fn main() -> Result<(), Failure> {
  let root = Path::new(&env::var("CARGO_MANIFEST_DIR")?)
    .join("../..")
    .canonicalize()?;
  let mut documents = vec![root.join("README.md")];
  for member in fs::read_dir(root.join("crates"))? {
    documents.push(member?.path().join("README.md"));
  }
  for directory in ["docs", "site/docs"] {
    println!("cargo::rerun-if-changed={}", root.join(directory).display());
    collect(&root.join(directory), &mut documents)?;
  }
  documents.sort();
  let mut tests = String::new();
  for document in documents.iter().filter(|document| document.is_file()) {
    println!("cargo::rerun-if-changed={}", document.display());
    let name = document.strip_prefix(&root)?.display().to_string();
    for (line, code) in blocks(&fs::read_to_string(document)?) {
      let id = name.replace(|c: char| !c.is_ascii_alphanumeric(), "_");
      let test = doc_test(&code);
      writeln!(tests, "#[doc = {test:?}]\npub mod {id}_line_{line} {{}}")?;
    }
  }
  fs::write(Path::new(&env::var("OUT_DIR")?).join("documentation.rs"), tests)?;
  Ok(())
}

fn collect(directory: &Path, documents: &mut Vec<PathBuf>) -> Result<(), Failure> {
  for entry in fs::read_dir(directory)? {
    let path = entry?.path();
    if path.is_dir() {
      if path.file_name().is_none_or(|name| name != "node_modules") {
        collect(&path, documents)?;
      }
    } else if path.extension().is_some_and(|kind| kind == "md" || kind == "mdx") {
      documents.push(path);
    }
  }
  Ok(())
}

/// The Rust blocks of `text`, each with the line it starts on.
fn blocks(text: &str) -> Vec<(usize, String)> {
  let mut blocks = Vec::new();
  let mut lines = text.lines().enumerate();
  while let Some((at, line)) = lines.next() {
    let fence = line.trim_start();
    let indent = line.len() - fence.len();
    let mut words = fence.split_whitespace();
    if words.next() != Some("```rust") || words.any(|word| word == "partial") {
      continue;
    }
    let mut code = String::new();
    for (_, line) in lines.by_ref().take_while(|(_, line)| line.trim() != "```") {
      code.push_str(line.get(indent..).unwrap_or_default());
      code.push('\n');
    }
    blocks.push((at + 1, code));
  }
  blocks
}

fn doc_test(code: &str) -> String {
  let is_file = [
    "fn main(",
    "main!(",
    "#[ferritest",
    "#[fixture",
    "#[given",
    "#[before",
    "#[tokio::main]",
  ]
  .iter()
  .any(|mark| code.contains(mark))
    || code.lines().any(|line| line.starts_with("async fn "));
  // The other files of the reader's test binary.
  let code: String = code
    .lines()
    .map(
      |line| match line.strip_prefix("mod ").and_then(|rest| rest.strip_suffix(';')) {
        Some(name) => format!("mod {name} {{}}\n"),
        None => format!("{line}\n"),
      },
    )
    .collect();
  let imports = "#[allow(unused_imports)] use ::ferridriver_test::prelude::*;\n\
                 #[allow(unused_imports)] use ::ferridriver::prelude::*;\n";
  let own = "#[allow(unused_imports)] use crate::stand_ins::*;\n";
  if is_file {
    // The first block of a guide shows the import, and the rest go without.
    let imported = code
      .lines()
      .any(|line| line.starts_with("use ") && line.contains("::prelude::*"));
    let imports = if imported { "" } else { imports };
    return format!("```no_run\n{STAND_INS}\nmod file {{\n{own}{imports}{code}\n}}\nfn main() {{}}\n```");
  }
  let (uses, body): (Vec<&str>, Vec<&str>) = code.lines().partition(|line| line.starts_with("use "));
  format!(
    "```no_run\n{STAND_INS}\n{own}{imports}{}\nasync fn fragment({HANDLES}) -> ::ferridriver_test::Result<()> {{\n{}\nOk(())\n}}\nfn main() {{}}\n```",
    uses.join("\n"),
    body.join("\n")
  )
}
