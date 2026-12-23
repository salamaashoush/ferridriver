//! Locate and spawn the Playwright `WebKit` binary with
//! `--inspector-pipe`. The child opens fd 3 + fd 4 for the pipe
//! transport; we dup our socketpair halves into place before exec so
//! `pw_run.sh` inherits them naturally.
//!
//! Binary discovery: `FERRIDRIVER_WEBKIT` env var first, then
//! ferridriver's own cache (populated by `ferridriver install webkit`),
//! then Playwright's browser cache.

use crate::backend::pipe_child::{self, PipedChild};
use crate::backend::process::ChildGroup;
use ferridriver_transport::pipe::Transport;
use std::path::{Path, PathBuf};
use thiserror::Error;

/// Knobs for [`spawn`]. `headless` toggles `--headless`; `user_data_dir`
/// switches the launch to persistent-context mode (passes
/// `--user-data-dir=...` and drops `--no-startup-window`).
#[derive(Debug, Default, Clone)]
pub struct LaunchConfig {
  pub executable_path: Option<PathBuf>,
  pub headless: bool,
  /// Extra environment for the `pw_run.sh` child, merged onto the
  /// inherited environment.
  pub env: rustc_hash::FxHashMap<String, String>,
  pub user_data_dir: Option<PathBuf>,
  pub proxy_server: Option<String>,
  pub proxy_bypass_list: Option<String>,
  pub extra_args: Vec<String>,
}

#[derive(Debug, Error)]
pub enum LaunchError {
  #[error(
    "Playwright WebKit binary not found in any of: FERRIDRIVER_WEBKIT, ferridriver cache, Playwright cache. Run `ferridriver install webkit` to download it."
  )]
  BinaryNotFound,
  #[error("executable not found at {}", .0.display())]
  ExecutableNotFound(PathBuf),
  #[error("io: {0}")]
  Io(#[from] std::io::Error),
}

/// Resolve the `pw_run.sh` (or platform-equivalent) path. Returns the
/// first existing candidate from the search order.
///
/// # Errors
///
/// Returns `LaunchError::BinaryNotFound` when `FERRIDRIVER_WEBKIT` names no file and no `WebKit`
/// build is installed in the ferridriver or Playwright cache.
pub fn locate_binary() -> Result<PathBuf, LaunchError> {
  if let Ok(path) = std::env::var("FERRIDRIVER_WEBKIT") {
    let p = PathBuf::from(path);
    if p.is_file() {
      return Ok(p);
    }
  }
  crate::install::BrowserInstaller::new()
    .find_installed_webkit()
    .map(PathBuf::from)
    .or_else(|| crate::install::find_playwright_browser(crate::install::CachedBrowser::WebKit))
    .ok_or(LaunchError::BinaryNotFound)
}

/// An explicit `executablePath`, refused up front when nothing is there:
/// the operating system's own wording for a missing program differs per
/// platform.
///
/// # Errors
///
/// Returns `LaunchError::ExecutableNotFound` when `path` is not a file.
pub fn require_executable(path: PathBuf) -> Result<PathBuf, LaunchError> {
  if path.is_file() {
    Ok(path)
  } else {
    Err(LaunchError::ExecutableNotFound(path))
  }
}

/// The PW `WebKit` build revision parsed from the located binary's
/// parent directory (`.../webkit-2272/pw_run.sh` → `"2272"`). Falls
/// back to `"unknown"` when the binary can't be located or the
/// directory isn't revision-named — never panics.
#[must_use]
pub fn binary_revision() -> String {
  let Ok(path) = locate_binary() else {
    return "unknown".to_string();
  };
  revision_from_path(&path)
}

pub(crate) fn revision_from_path(path: &Path) -> String {
  path
    .parent()
    .and_then(Path::file_name)
    .and_then(|n| n.to_str())
    .and_then(|n| n.strip_prefix("webkit-"))
    .unwrap_or("unknown")
    .to_string()
}

/// The browser's arguments, as Playwright's `webkit.ts::defaultArgs`
/// builds them for this platform.
fn arguments(config: &LaunchConfig) -> Result<Vec<String>, LaunchError> {
  let mut args = vec!["--inspector-pipe".to_string()];
  if cfg!(windows) {
    args.push("--disable-accelerated-compositing".into());
  }
  if config.headless {
    args.push("--headless".into());
  }
  if let Some(ref dir) = config.user_data_dir {
    crate::backend::ensure_user_data_dir(Some(&dir.to_string_lossy()))
      .map_err(|e| LaunchError::Io(std::io::Error::other(e.to_string())))?;
    args.push(format!("--user-data-dir={}", dir.display()));
  } else {
    args.push("--no-startup-window".into());
  }
  if let Some(ref proxy) = config.proxy_server {
    if cfg!(windows) {
      // Playwright's workaround for socks5 hostname resolution on
      // Windows (microsoft/playwright#20451).
      args.push(format!("--curl-proxy={}", proxy.replacen("socks5://", "socks5h://", 1)));
    } else {
      args.push(format!("--proxy={proxy}"));
    }
  }
  if let Some(ref bypass) = config.proxy_bypass_list {
    if cfg!(windows) {
      args.push(format!("--curl-noproxy={bypass}"));
    } else if cfg!(target_os = "linux") {
      args.extend(bypass.split(',').map(|host| format!("--ignore-host={host}")));
    } else {
      args.push(format!("--proxy-bypass-list={bypass}"));
    }
  }
  args.extend(config.extra_args.iter().cloned());
  Ok(args)
}

/// Start the browser and answer it with the pipe it is driven over.
///
/// # Errors
///
/// Returns `LaunchError::Io` when the user data directory cannot be created or the child process
/// fails to spawn.
pub(crate) fn spawn(binary: &Path, config: &LaunchConfig) -> Result<(ChildGroup, Transport), LaunchError> {
  let mut env: Vec<(String, Option<String>)> = config
    .env
    .iter()
    .map(|(name, value)| (name.clone(), Some(value.clone())))
    .collect();
  // Playwright keeps a persistent profile's cookies in the profile on
  // Windows, where the curl backend otherwise holds them in memory.
  if cfg!(windows)
    && let Some(ref dir) = config.user_data_dir
    && !config.env.contains_key("CURL_COOKIE_JAR_PATH")
  {
    let jar = dir.join("cookiejar.db").to_string_lossy().into_owned();
    env.push(("CURL_COOKIE_JAR_PATH".into(), Some(jar)));
  }
  #[cfg(windows)]
  let output = {
    let (output, writer) = std::io::pipe()?;
    let _ = crate::backend::process::drain_pipe(output)?;
    Some(writer)
  };
  #[cfg(not(windows))]
  let output = None;
  let PipedChild { child, read, write } = pipe_child::spawn(binary, &arguments(config)?, &env, output)?;
  #[cfg(windows)]
  crate::backend::process::track_spawned(child.id().unwrap_or(0), config.user_data_dir.as_deref(), false);
  Ok((
    ChildGroup::recorded(child, config.user_data_dir.as_deref(), false),
    Transport::new(read, write),
  ))
}
