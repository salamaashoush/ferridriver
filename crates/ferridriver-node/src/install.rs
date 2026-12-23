//! NAPI bindings for browser installation.

use napi::bindgen_prelude::*;
use napi_derive::napi;

use ferridriver::install::{BrowserInstaller, DependencyGroup};

/// Print the per-method CDP RTT stats table to stderr.
///
/// Only emits when `FERRIDRIVER_RTT_STATS=1` was set at process start
/// (the global aggregator only ticks under that env). Bun and Node
/// process exits do not reliably trigger libc `atexit`, so the CLI
/// bridge calls this just before `process.exit` to make the stats
/// dump appear deterministically.
#[napi]
pub fn dump_rtt_stats() {
  ferridriver::backend::cdp::transport::dump_global_rtt_stats();
}

/// Install the latest stable Chromium browser.
/// Returns the path to the installed chrome executable.
///
/// # Errors
///
/// When the Chrome for Testing API is unreachable, the download fails after
/// every retry, extraction fails, or the platform is unsupported.
#[napi]
pub async fn install_chromium() -> Result<String> {
  let installer = BrowserInstaller::new();
  installer.install_chromium(|_| {}).await.map_err(crate::error::to_napi)
}

/// Install the system packages `browsers` need (Linux only), like
/// `npx playwright install-deps`: every browser when none are named.
/// Requires root/sudo on Linux. No-op on macOS/Windows.
///
/// # Errors
///
/// When a name has no package list, there is no package list for this
/// distribution, or the package manager fails.
#[napi(ts_args_type = "browsers?: Array<'chromium' | 'chromium-headless-shell' | 'firefox' | 'webkit'>")]
pub async fn install_system_deps(browsers: Option<Vec<String>>) -> Result<()> {
  let groups = match browsers {
    None => vec![
      DependencyGroup::Chromium,
      DependencyGroup::Firefox,
      DependencyGroup::WebKit,
    ],
    Some(names) => names
      .iter()
      .map(|name| {
        DependencyGroup::of_target(name)
          .ok_or_else(|| Error::new(Status::InvalidArg, format!("no system dependencies for {name:?}")))
      })
      .collect::<Result<_>>()?,
  };
  BrowserInstaller::new()
    .install_system_deps(&groups, |_| {})
    .await
    .map_err(crate::error::to_napi)
}

/// Install Chromium with system dependencies (convenience: install + install-deps).
/// Returns the path to the installed chrome executable.
///
/// # Errors
///
/// When installing the system packages fails (see `installSystemDeps`) or
/// installing Chromium does (see `installChromium`).
#[napi]
pub async fn install_chromium_with_deps() -> Result<String> {
  let installer = BrowserInstaller::new();
  installer
    .install_system_deps(&[DependencyGroup::Chromium], |_| {})
    .await
    .map_err(crate::error::to_napi)?;
  installer.install_chromium(|_| {}).await.map_err(crate::error::to_napi)
}

/// Install the latest stable Chrome Headless Shell.
/// Returns the path to the installed chrome-headless-shell executable.
/// This is a lighter, purpose-built binary optimized for headless automation.
///
/// # Errors
///
/// When the Chrome for Testing API is unreachable, the download fails after
/// every retry, extraction fails, or the platform is unsupported.
#[napi]
pub async fn install_chromium_headless_shell() -> Result<String> {
  let installer = BrowserInstaller::new();
  installer
    .install_chromium_headless_shell(|_| {})
    .await
    .map_err(crate::error::to_napi)
}

/// Find an installed Chromium in the ferridriver cache.
/// Returns the path to the executable or null if not found.
#[napi]
#[must_use]
pub fn find_installed_chromium() -> Option<String> {
  BrowserInstaller::new().find_installed_chromium()
}

/// Find an installed Chrome Headless Shell in the ferridriver cache.
/// Returns the path to the executable or null if not found.
#[napi]
#[must_use]
pub fn find_installed_headless_shell() -> Option<String> {
  BrowserInstaller::new().find_installed_headless_shell()
}

/// Install Playwright's Firefox, the one `firefox()` launches.
/// Returns the path to the installed firefox executable.
///
/// # Errors
///
/// When the download fails after every retry, extraction fails, or the
/// platform is unsupported.
#[napi]
pub async fn install_firefox() -> Result<String> {
  let installer = BrowserInstaller::new();
  installer.install_firefox(|_| {}).await.map_err(crate::error::to_napi)
}

/// Find an installed Playwright Firefox.
/// Returns the path to the executable or null if not found.
#[napi]
#[must_use]
pub fn find_installed_firefox() -> Option<String> {
  let found = BrowserInstaller::new().find_installed_firefox()?;
  Some(found.to_string_lossy().into_owned())
}

/// Install Mozilla's latest stable Firefox, launched with
/// `channel: 'moz-firefox'`.
/// Returns the path to the installed firefox executable.
///
/// # Errors
///
/// When the Mozilla API is unreachable, the download fails after every
/// retry, extraction fails, or the platform is unsupported.
#[napi]
pub async fn install_moz_firefox() -> Result<String> {
  let installer = BrowserInstaller::new();
  installer
    .install_moz_firefox(|_| {})
    .await
    .map_err(crate::error::to_napi)
}

/// Find an installed Firefox of Mozilla's in the ferridriver cache.
/// Returns the path to the executable or null if not found.
#[napi]
#[must_use]
pub fn find_installed_moz_firefox() -> Option<String> {
  BrowserInstaller::new().find_installed_moz_firefox()
}

/// Get the browser cache directory path.
#[napi]
#[must_use]
pub fn get_browser_cache_dir() -> String {
  BrowserInstaller::new().cache_dir().to_string_lossy().to_string()
}
