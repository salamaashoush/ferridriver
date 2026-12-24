//! `ferridriver show-report` — serve an HTML report directory or `.zip`
//! archive directly over HTTP (Playwright 1.60).
//!
//! `.zip` archives are indexed and served straight out of memory without
//! extracting any files to disk. Every incoming request path is strictly
//! validated against directory traversal (`..`, backslashes, double slashes,
//! absolute / drive-prefixed paths, and escaping symlinks).

use std::io::{Cursor, Read};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, bail};
use axum::Router;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use ferridriver_config::FerridriverConfig;
use rustc_hash::FxHashMap;

use crate::cli;
use crate::ui;

const DEFAULT_REPORT_PORT: u16 = 9323;

/// Backing store for a served HTML report.
#[derive(Clone)]
pub(crate) enum ReportSource {
  /// Regular report directory on disk (canonicalized root).
  Directory(Arc<Path>),
  /// `.zip` report loaded into memory (relative forward-slash path -> bytes).
  Zip(Arc<FxHashMap<String, Vec<u8>>>),
}

impl ReportSource {
  /// Open a report directory or `.zip` archive from disk.
  pub(crate) fn open(path: &Path) -> anyhow::Result<Self> {
    if !path.exists() {
      bail!("report path does not exist: {}", path.display());
    }
    if path.is_dir() {
      let canonical =
        std::fs::canonicalize(path).with_context(|| format!("canonicalize report directory {}", path.display()))?;
      return Ok(Self::Directory(Arc::from(canonical)));
    }
    if is_zip_path(path) {
      let bytes = std::fs::read(path).with_context(|| format!("read zip report {}", path.display()))?;
      return Self::from_zip_bytes(&bytes);
    }
    bail!(
      "unsupported report path {}: expected an HTML report directory or a `.zip` archive",
      path.display()
    );
  }

  /// Load a `.zip` report directly from bytes into memory (never touches disk).
  pub(crate) fn from_zip_bytes(bytes: &[u8]) -> anyhow::Result<Self> {
    let entries = load_zip_entries(bytes)?;
    Ok(Self::Zip(Arc::new(entries)))
  }
}

pub(crate) async fn run(config: &FerridriverConfig, args: cli::ShowReportArgs) -> anyhow::Result<()> {
  let path = resolve_report_path(config, args.report)?;
  let source = ReportSource::open(&path)?;

  let ip: std::net::IpAddr = args
    .host
    .parse()
    .with_context(|| format!("invalid --host {}", args.host))?;

  let listener = if let Some(port) = args.port {
    let addr = SocketAddr::new(ip, port);
    tokio::net::TcpListener::bind(addr)
      .await
      .with_context(|| format!("bind report server on {addr}"))?
  } else {
    let preferred = SocketAddr::new(ip, DEFAULT_REPORT_PORT);
    if let Ok(listener) = tokio::net::TcpListener::bind(preferred).await {
      listener
    } else {
      let fallback = SocketAddr::new(ip, 0);
      tokio::net::TcpListener::bind(fallback)
        .await
        .with_context(|| format!("bind report server on {fallback}"))?
    }
  };

  let local = listener.local_addr()?;
  let url = format!("http://{}", displayable(local));
  let router = build_router(source);

  let server = tokio::spawn(async move {
    let _ = axum::serve(listener, router).await;
  });

  if args.no_open {
    ui::say(&ui::success(&format!(
      "serving report from {} at {}",
      ui::path(&path.display().to_string()),
      ui::url(&url)
    )));
    ui::say(&ui::dim("Ctrl-C to stop"));
    tokio::signal::ctrl_c().await.ok();
    server.abort();
    return Ok(());
  }

  ui::say(&ui::info(&format!("opening {}", ui::url(&url))));
  open_report_window(&url).await?;
  server.abort();
  Ok(())
}

/// Build the `axum` router serving `source`.
pub(crate) fn build_router(source: ReportSource) -> Router {
  Router::new().fallback(serve_report).with_state(source)
}

async fn serve_report(State(source): State<ReportSource>, uri: Uri) -> Response {
  let rel = match sanitize_request_path(uri.path()) {
    Ok(rel) => rel,
    Err(status) => return status.into_response(),
  };

  match &source {
    ReportSource::Zip(entries) => serve_from_zip(entries, &rel),
    ReportSource::Directory(root) => serve_from_dir(root, &rel).await,
  }
}

fn serve_from_zip(entries: &FxHashMap<String, Vec<u8>>, rel: &str) -> Response {
  if let Some(bytes) = entries.get(rel) {
    return bytes_response(rel, bytes.clone());
  }
  let nested_index = format!("{rel}/index.html");
  if let Some(bytes) = entries.get(&nested_index) {
    return bytes_response(&nested_index, bytes.clone());
  }
  StatusCode::NOT_FOUND.into_response()
}

async fn serve_from_dir(root: &Path, rel: &str) -> Response {
  let mut candidate = root.to_path_buf();
  for segment in rel.split('/') {
    if !segment.is_empty() {
      candidate.push(segment);
    }
  }
  if candidate.is_dir() {
    candidate.push("index.html");
  }
  let Ok(canonical) = tokio::fs::canonicalize(&candidate).await else {
    return StatusCode::NOT_FOUND.into_response();
  };
  if !canonical.starts_with(root) {
    return StatusCode::FORBIDDEN.into_response();
  }
  match tokio::fs::read(&canonical).await {
    Ok(bytes) => {
      let path_for_mime = canonical.to_string_lossy();
      bytes_response(&path_for_mime, bytes)
    },
    Err(_) => StatusCode::NOT_FOUND.into_response(),
  }
}

fn bytes_response(path: &str, bytes: Vec<u8>) -> Response {
  let mime = mime_type_for_path(path);
  let mut resp = (StatusCode::OK, bytes).into_response();
  resp
    .headers_mut()
    .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
  resp
    .headers_mut()
    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
  resp
}

/// Strictly validate and normalize an incoming HTTP request path to a safe
/// relative path (forward slashes, no leading slash, no traversal).
pub(crate) fn sanitize_request_path(raw: &str) -> Result<String, StatusCode> {
  let decoded = percent_encoding::percent_decode_str(raw)
    .decode_utf8()
    .map_err(|_| StatusCode::BAD_REQUEST)?;

  if decoded.contains('\0') || decoded.contains('\\') {
    return Err(StatusCode::FORBIDDEN);
  }

  let stripped = decoded.strip_prefix('/').unwrap_or_else(|| decoded.as_ref());
  // Reject double-slash absolute-looking paths like `//etc/passwd`.
  if stripped.starts_with('/') {
    return Err(StatusCode::FORBIDDEN);
  }

  if stripped.is_empty() {
    return Ok("index.html".to_string());
  }

  let trailing_slash = stripped.ends_with('/');
  let mut parts: Vec<&str> = Vec::new();
  for segment in stripped.split('/') {
    if segment.is_empty() || segment == "." {
      continue;
    }
    if segment == ".." {
      return Err(StatusCode::FORBIDDEN);
    }
    if parts.is_empty() && has_windows_drive_prefix(segment) {
      return Err(StatusCode::FORBIDDEN);
    }
    parts.push(segment);
  }

  if parts.is_empty() {
    return Ok("index.html".to_string());
  }

  let mut normalized = parts.join("/");
  if trailing_slash {
    normalized.push_str("/index.html");
  }
  Ok(normalized)
}

fn has_windows_drive_prefix(segment: &str) -> bool {
  let mut chars = segment.chars();
  matches!((chars.next(), chars.next()), (Some(c), Some(':')) if c.is_ascii_alphabetic())
}

/// Normalize and validate an entry path inside a `.zip` archive.
fn sanitize_zip_entry_name(raw: &str) -> anyhow::Result<Option<String>> {
  if raw.contains('\0') {
    bail!("zip entry contains NUL byte");
  }
  let normalized = raw.replace('\\', "/");
  if normalized.starts_with('/') {
    bail!("zip entry uses absolute path: {raw}");
  }
  let mut parts: Vec<&str> = Vec::new();
  for segment in normalized.split('/') {
    if segment.is_empty() || segment == "." {
      continue;
    }
    if segment == ".." {
      bail!("zip entry attempts path traversal: {raw}");
    }
    if parts.is_empty() && has_windows_drive_prefix(segment) {
      bail!("zip entry uses drive-prefixed path: {raw}");
    }
    parts.push(segment);
  }
  if parts.is_empty() {
    return Ok(None);
  }
  Ok(Some(parts.join("/")))
}

/// Read every file from a `.zip` archive directly into memory without touching
/// the filesystem. If the archive wraps everything in a single top-level folder
/// containing `index.html` (e.g. `playwright-report/index.html`), strip that
/// wrapper prefix so `/` resolves directly to `index.html`.
fn load_zip_entries(bytes: &[u8]) -> anyhow::Result<FxHashMap<String, Vec<u8>>> {
  let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).context("open zip report archive")?;
  let mut entries: FxHashMap<String, Vec<u8>> = FxHashMap::default();
  for idx in 0..archive.len() {
    let mut file = archive
      .by_index(idx)
      .with_context(|| format!("read zip entry #{idx}"))?;
    if file.is_dir() {
      continue;
    }
    let raw_name = file.name().with_context(|| format!("read zip entry #{idx} name"))?;
    let Some(clean_name) = sanitize_zip_entry_name(&raw_name)? else {
      continue;
    };
    let mut data = Vec::new();
    file
      .read_to_end(&mut data)
      .with_context(|| format!("decompress zip entry {clean_name}"))?;
    entries.insert(clean_name, data);
  }

  if !entries.contains_key("index.html")
    && let Some(prefix) = single_wrapper_prefix(&entries)
  {
    let prefix_slash = format!("{prefix}/");
    let unwrapped: FxHashMap<String, Vec<u8>> = entries
      .into_iter()
      .map(|(k, v)| {
        let stripped = k
          .strip_prefix(&prefix_slash)
          .map_or_else(|| k.clone(), ToString::to_string);
        (stripped, v)
      })
      .collect();
    return Ok(unwrapped);
  }

  Ok(entries)
}

fn single_wrapper_prefix(entries: &FxHashMap<String, Vec<u8>>) -> Option<String> {
  let mut common: Option<&str> = None;
  for key in entries.keys() {
    let (head, _) = key.split_once('/')?;
    match common {
      None => common = Some(head),
      Some(prev) if prev == head => {},
      Some(_) => return None,
    }
  }
  let head = common?;
  let candidate_index = format!("{head}/index.html");
  entries.contains_key(&candidate_index).then(|| head.to_string())
}

/// MIME type lookup for report assets.
#[must_use]
pub(crate) fn mime_type_for_path(path: &str) -> &'static str {
  let ext = path
    .rsplit_once('.')
    .map_or_default(|(_, ext)| ext.to_ascii_lowercase());
  match ext.as_str() {
    "html" | "htm" => "text/html; charset=utf-8",
    "js" | "mjs" | "cjs" => "application/javascript; charset=utf-8",
    "css" => "text/css; charset=utf-8",
    "json" | "map" => "application/json; charset=utf-8",
    "png" => "image/png",
    "webp" => "image/webp",
    "jpg" | "jpeg" => "image/jpeg",
    "gif" => "image/gif",
    "svg" => "image/svg+xml",
    "ico" => "image/x-icon",
    "webm" => "video/webm",
    "mp4" => "video/mp4",
    "zip" => "application/zip",
    "txt" | "log" | "md" => "text/plain; charset=utf-8",
    "wasm" => "application/wasm",
    "woff" => "font/woff",
    "woff2" => "font/woff2",
    _ => "application/octet-stream",
  }
}

fn is_zip_path(path: &Path) -> bool {
  path
    .extension()
    .and_then(|ext| ext.to_str())
    .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
}

fn resolve_report_path(config: &FerridriverConfig, explicit: Option<PathBuf>) -> anyhow::Result<PathBuf> {
  if let Some(path) = explicit {
    if !path.exists() {
      bail!("report path does not exist: {}", path.display());
    }
    return Ok(path);
  }

  let base = config
    .source_dir
    .clone()
    .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());

  // Check configured HTML reporter `outputFolder` / `outputFile` directory first.
  for rep in &config.test.reporter {
    if rep.name == "html"
      && let Some(folder) = rep
        .options
        .get("outputFolder")
        .or_else(|| rep.options.get("outputDir"))
        .and_then(serde_json::Value::as_str)
    {
      let candidate = Path::new(folder);
      let resolved = if candidate.is_absolute() {
        candidate.to_path_buf()
      } else {
        base.join(candidate)
      };
      if resolved.exists() {
        return Ok(resolved);
      }
    }
  }

  for default_dir in ["playwright-report", "ferridriver-report"] {
    let candidate = base.join(default_dir);
    if candidate.exists() {
      return Ok(candidate);
    }
  }

  bail!(
    "no report found at `playwright-report` or `ferridriver-report` — pass a report directory or `.zip` archive: \
     `ferridriver show-report <path>`"
  );
}

fn displayable(addr: SocketAddr) -> String {
  if addr.ip().is_unspecified() {
    format!("127.0.0.1:{}", addr.port())
  } else {
    addr.to_string()
  }
}

async fn open_report_window(url: &str) -> anyhow::Result<()> {
  use ferridriver::chromium;
  use ferridriver::options::LaunchOptions;

  let browser = chromium()
    .launch()
    .options(LaunchOptions {
      headless: Some(false),
      args: vec![format!("--app={url}"), "--window-size=1280,800".to_string()],
      ..LaunchOptions::default()
    })
    .await;

  let browser = match browser {
    Ok(browser) => browser,
    Err(e) => {
      ui::say(&ui::warning(&format!("could not open a browser window ({e})")));
      let url = ui::url(url);
      ui::say(&format!("  open it yourself: {url}"));
      tokio::signal::ctrl_c().await.ok();
      return Ok(());
    },
  };

  let page = Box::pin(browser.page()).await?;
  tokio::select! {
    _ = page.wait_for_event("close").timeout(86_400_000) => {},
    _ = tokio::signal::ctrl_c() => {},
  }
  let _ = browser.close().await;
  Ok(())
}

#[cfg(test)]
mod tests {
  use std::io::Write;

  use clap::Parser;
  use tokio::io::{AsyncReadExt, AsyncWriteExt};

  use super::*;

  fn build_test_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
      let mut writer = zip::ZipWriter::new(&mut cursor);
      let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
      for (name, data) in files {
        writer.start_file(*name, opts).expect("start zip file");
        writer.write_all(data).expect("write zip data");
      }
      writer.finish().expect("finish zip");
    }
    cursor.into_inner()
  }

  async fn spawn_server(source: ReportSource) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
      .await
      .expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    let router = build_router(source);
    let handle = tokio::spawn(async move {
      let _ = axum::serve(listener, router).await;
    });
    (addr, handle)
  }

  /// Send a raw HTTP/1.1 GET without client-side URL normalization so
  /// traversal payloads like `/../../etc/passwd` reach the server verbatim.
  async fn raw_http_get(addr: SocketAddr, target: &str) -> (u16, String, Vec<u8>) {
    let mut stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let req = format!("GET {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).await.expect("write request");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read response");
    let split = raw
      .windows(4)
      .position(|w| w == b"\r\n\r\n")
      .expect("HTTP header/body separator");
    let header_text = String::from_utf8_lossy(&raw[..split]).into_owned();
    let body = raw[split + 4..].to_vec();
    let status_line = header_text.lines().next().expect("status line");
    let status: u16 = status_line
      .split_whitespace()
      .nth(1)
      .expect("status code")
      .parse()
      .expect("parse status");
    (status, header_text, body)
  }

  fn header_value(headers: &str, name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    for line in headers.lines().skip(1) {
      if let Some((k, v)) = line.split_once(':')
        && k.trim().to_ascii_lowercase() == lower
      {
        return Some(v.trim().to_string());
      }
    }
    None
  }

  #[tokio::test]
  async fn serves_files_directly_from_zip_with_proper_mime_types() {
    let zip_bytes = build_test_zip(&[
      ("index.html", b"<!doctype html><h1>Report</h1>"),
      ("assets/app.js", b"console.log('ok');"),
      ("assets/style.css", b"body { color: black; }"),
      ("data/report.json", br#"{"passed":1}"#),
      ("data/shot.png", b"\x89PNG\r\n\x1a\n"),
      ("data/img.webp", b"RIFF....WEBP"),
      ("data/video.webm", b"\x1a\x45\xdf\xa3"),
      ("data/video.mp4", b"\x00\x00\x00\x18ftyp"),
      ("data/trace.zip", b"PK\x03\x04"),
    ]);

    let dir = tempfile::tempdir().expect("tempdir");
    let zip_path = dir.path().join("report.zip");
    std::fs::write(&zip_path, &zip_bytes).expect("write zip");

    let source = ReportSource::open(&zip_path).expect("open zip report");
    // Verify nothing was extracted next to the zip archive.
    let entries_on_disk: Vec<_> = std::fs::read_dir(dir.path())
      .expect("read_dir")
      .filter_map(Result::ok)
      .collect();
    assert_eq!(entries_on_disk.len(), 1);

    let (addr, handle) = spawn_server(source).await;

    let cases = [
      (
        "/",
        "text/html; charset=utf-8",
        b"<!doctype html><h1>Report</h1>".as_slice(),
      ),
      (
        "/assets/app.js",
        "application/javascript; charset=utf-8",
        b"console.log('ok');".as_slice(),
      ),
      (
        "/assets/style.css",
        "text/css; charset=utf-8",
        b"body { color: black; }".as_slice(),
      ),
      (
        "/data/report.json",
        "application/json; charset=utf-8",
        br#"{"passed":1}"#.as_slice(),
      ),
      ("/data/shot.png", "image/png", b"\x89PNG\r\n\x1a\n".as_slice()),
      ("/data/img.webp", "image/webp", b"RIFF....WEBP".as_slice()),
      ("/data/video.webm", "video/webm", b"\x1a\x45\xdf\xa3".as_slice()),
      ("/data/video.mp4", "video/mp4", b"\x00\x00\x00\x18ftyp".as_slice()),
      ("/data/trace.zip", "application/zip", b"PK\x03\x04".as_slice()),
    ];

    for (path, expected_mime, expected_body) in cases {
      let (status, headers, body) = raw_http_get(addr, path).await;
      assert_eq!(status, 200, "path={path}");
      assert_eq!(header_value(&headers, "content-type").as_deref(), Some(expected_mime));
      assert_eq!(body, expected_body, "path={path}");
    }

    let (status, _, _) = raw_http_get(addr, "/missing.txt").await;
    assert_eq!(status, 404);

    handle.abort();
  }

  #[tokio::test]
  async fn unwraps_single_top_level_directory_inside_zip_archive() {
    let zip_bytes = build_test_zip(&[
      ("playwright-report/index.html", b"<h1>Wrapped</h1>"),
      ("playwright-report/app.js", b"export {};"),
    ]);
    let source = ReportSource::from_zip_bytes(&zip_bytes).expect("load wrapped zip");
    let (addr, handle) = spawn_server(source).await;

    let (status, headers, body) = raw_http_get(addr, "/").await;
    assert_eq!(status, 200);
    assert_eq!(
      header_value(&headers, "content-type").as_deref(),
      Some("text/html; charset=utf-8")
    );
    assert_eq!(body, b"<h1>Wrapped</h1>");

    let (status, _, body) = raw_http_get(addr, "/app.js").await;
    assert_eq!(status, 200);
    assert_eq!(body, b"export {};");

    handle.abort();
  }

  #[tokio::test]
  async fn rejects_path_traversal_for_both_zip_and_directory_sources() {
    let zip_bytes = build_test_zip(&[("index.html", b"ok")]);
    let zip_source = ReportSource::from_zip_bytes(&zip_bytes).expect("zip source");
    let (zip_addr, zip_handle) = spawn_server(zip_source).await;

    let dir = tempfile::tempdir().expect("tempdir");
    let report_dir = dir.path().join("playwright-report");
    std::fs::create_dir_all(&report_dir).expect("mkdir");
    std::fs::write(report_dir.join("index.html"), b"dir-ok").expect("write index");
    std::fs::write(dir.path().join("secret.txt"), b"top-secret").expect("write secret");
    let dir_source = ReportSource::open(&report_dir).expect("dir source");
    let (dir_addr, dir_handle) = spawn_server(dir_source).await;

    let payloads = [
      "/../secret.txt",
      "/../../etc/passwd",
      "/%2e%2e/secret.txt",
      "/assets/../../secret.txt",
      "//etc/passwd",
      "/..%5csecret.txt",
      "/C:/Windows/win.ini",
    ];

    for addr in [zip_addr, dir_addr] {
      for payload in payloads {
        let (status, _, body) = raw_http_get(addr, payload).await;
        assert_eq!(status, 403, "expected 403 for {payload}");
        assert!(!body.windows(10).any(|w| w == b"top-secret"));
      }
    }

    // Legitimate directory request succeeds.
    let (status, _, body) = raw_http_get(dir_addr, "/").await;
    assert_eq!(status, 200);
    assert_eq!(body, b"dir-ok");

    zip_handle.abort();
    dir_handle.abort();
  }

  #[test]
  fn rejects_zip_archive_with_traversal_or_absolute_entries() {
    let evil_traversal = build_test_zip(&[("../escape.txt", b"boom")]);
    assert!(ReportSource::from_zip_bytes(&evil_traversal).is_err());

    let evil_abs = build_test_zip(&[("/etc/passwd", b"boom")]);
    assert!(ReportSource::from_zip_bytes(&evil_abs).is_err());
  }

  #[test]
  fn cli_parses_show_report_flags() {
    let parsed = cli::Cli::try_parse_from([
      "ferridriver",
      "show-report",
      "report.zip",
      "--host",
      "0.0.0.0",
      "--port",
      "8080",
      "--no-open",
    ])
    .expect("parse show-report");
    match parsed.command {
      cli::Command::ShowReport(args) => {
        assert_eq!(args.report.as_deref(), Some(Path::new("report.zip")));
        assert_eq!(args.host, "0.0.0.0");
        assert_eq!(args.port, Some(8080));
        assert!(args.no_open);
      },
      _ => panic!("expected ShowReport command"),
    }
  }
}
