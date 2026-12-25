//! Finding and starting the browser, after
//! `packages/playwright-core/src/server/firefox/firefox.ts`.

use std::path::PathBuf;
use std::sync::Arc;

use rustc_hash::FxHashMap;
use serde_json::Value;

use super::protocol::browser;
use super::{Connection, Session};
use crate::backend::firefox_profile;
use crate::backend::pipe_child::{self, PipedChild};
use crate::backend::process::{ChildGroup, drain_pipe};
use crate::error::{FerriError, Result};
use ferridriver_transport::pipe::{ConnectionError, Transport};

#[derive(Debug, Default, Clone)]
pub struct LaunchConfig {
  pub executable_path: Option<PathBuf>,
  pub headless: bool,
  pub args: Vec<String>,
  pub env: FxHashMap<String, String>,
  /// The profile to keep. Without one the browser gets a new profile,
  /// which goes when it does.
  pub user_data_dir: Option<PathBuf>,
  pub firefox_user_prefs: FxHashMap<String, Value>,
  /// How long the browser may take to answer; 30 seconds unless said, and
  /// as long as it likes when 0.
  pub timeout_ms: Option<u64>,
}

/// A browser that has answered.
pub struct Launched {
  pub child: ChildGroup,
  pub connection: Arc<Connection>,
  pub info: browser::GetInfoResponse,
  /// Goes with the browser: its downloads, and its profile when it has no
  /// other.
  pub folder: tempfile::TempDir,
  pub downloads: Arc<std::path::Path>,
}

/// Playwright's Firefox: `FERRIDRIVER_FIREFOX`, else the build this crate's
/// protocol is that of, from ferridriver's cache or Playwright's.
///
/// # Errors
/// When neither names a file.
pub fn locate_binary() -> Result<PathBuf> {
  if let Some(path) = std::env::var_os("FERRIDRIVER_FIREFOX").map(PathBuf::from) {
    return existing(path);
  }
  crate::install::BrowserInstaller::new()
    .find_installed_firefox()
    .ok_or_else(|| {
      FerriError::not_installed(
        "Playwright's Firefox is not installed: run `ferridriver install firefox`, or name one in FERRIDRIVER_FIREFOX. \
       An installed Firefox is used with the channel \"moz-firefox\"",
      )
    })
}

fn existing(path: PathBuf) -> Result<PathBuf> {
  if path.is_file() {
    Ok(path)
  } else {
    Err(FerriError::not_installed(format!(
      "executable not found at {}",
      path.display()
    )))
  }
}

fn arguments(config: &LaunchConfig, profile: &std::path::Path) -> Result<Vec<String>> {
  let is = |arg: &String, name: &str| arg.trim_start_matches('-').starts_with(name);
  if config.args.iter().any(|arg| is(arg, "profile")) {
    return Err(FerriError::invalid_argument(
      "args",
      "Pass userDataDir parameter to 'browserType.launchPersistentContext(userDataDir, options)' instead of specifying '--profile' argument",
    ));
  }
  if config.args.iter().any(|arg| is(arg, "juggler")) {
    return Err(FerriError::invalid_argument(
      "args",
      "the browser is always driven over its pipe, so -juggler cannot be passed",
    ));
  }
  let mut args = vec!["-no-remote".to_string()];
  if config.headless {
    args.push("-headless".into());
  } else {
    args.extend(["-wait-for-browser".into(), "-foreground".into()]);
  }
  args.extend(["-profile".into(), profile.display().to_string(), "-juggler-pipe".into()]);
  args.extend(config.args.iter().cloned());
  args.push(
    if config.user_data_dir.is_some() {
      "about:blank"
    } else {
      "-silent"
    }
    .into(),
  );
  Ok(args)
}

fn environment(config: &LaunchConfig, folder: &std::path::Path) -> Result<Vec<(String, Option<String>)>> {
  let mut env: Vec<(String, Option<String>)> = [
    ("MOZ_DISABLE_SAFE_MODE_KEY", "1"),
    // No polling, no sync, no attachments at startup.
    ("MOZ_REMOTE_SETTINGS_DISABLED", "1"),
    ("MOZ_REMOTE_SETTINGS_DEVTOOLS", "1"),
  ]
  .map(|(name, value)| (name.to_string(), Some(value.to_string())))
  .into();
  let (name, value) = firefox_profile::startup_name();
  env.push((name.into(), Some(value)));
  env.extend(
    config
      .env
      .iter()
      .map(|(name, value)| (name.clone(), Some(value.clone()))),
  );
  if cfg!(target_os = "linux") {
    // Firefox takes these for its own, and this build never is a snap.
    env.extend(["SNAP_NAME", "SNAP_INSTANCE_NAME"].map(|name| (name.to_string(), None)));
  }
  if !config.env.contains_key("MOZ_APP_DATA") && std::env::var_os("MOZ_APP_DATA").is_none() {
    // Firefox writes there before it reads its profile, and would
    // otherwise in the user's own data.
    let data = folder.join("data");
    std::fs::create_dir(&data)?;
    env.push(("MOZ_APP_DATA".into(), Some(data.to_string_lossy().into_owned())));
    // On Linux its startup cache and the fonts' go under XDG_CACHE_HOME.
    if cfg!(target_os = "linux") && !config.env.contains_key("XDG_CACHE_HOME") {
      let cache = data.join("cache");
      env.push(("XDG_CACHE_HOME".into(), Some(cache.to_string_lossy().into_owned())));
    }
  }
  Ok(env)
}

/// Start the browser and enable its protocol. `listen` is called before the
/// first command, and so hears of everything.
///
/// # Errors
/// When there is no such browser, it cannot be started, or it ends before
/// it answers, in which case the error has what it printed.
pub async fn launch(config: &LaunchConfig, listen: impl FnOnce(&Session)) -> Result<Launched> {
  let binary = match &config.executable_path {
    Some(path) => existing(path.clone())?,
    None => locate_binary()?,
  };
  firefox_profile::validate_preferences(Some(&config.firefox_user_prefs))?;
  let folder = tempfile::Builder::new().prefix("ferridriver-firefox-").tempdir()?;
  let downloads = folder.path().join("downloads");
  std::fs::create_dir(&downloads)?;
  let own = folder.path().join("profile");
  let profile = if let Some(dir) = config.user_data_dir.as_deref() {
    crate::backend::ensure_user_data_dir(Some(&dir.to_string_lossy()))?;
    dir
  } else {
    std::fs::create_dir(&own)?;
    // Firefox makes the user's download folder where it is told of no other.
    let folder = Value::from(downloads.to_string_lossy());
    let prefs =
      format!("user_pref(\"browser.download.folderList\", 2);\nuser_pref(\"browser.download.dir\", {folder});\n");
    std::fs::write(own.join("user.js"), prefs)?;
    &own
  };
  let args = arguments(config, profile)?;
  // Held until the browser has its own lock on the profile.
  let _guard = match &config.user_data_dir {
    Some(dir) => {
      let guard = firefox_profile::ProfileGuard::acquire(dir)?;
      #[cfg(unix)]
      guard.allow_firefox_start()?;
      #[cfg(windows)]
      let guard = guard.allow_firefox_start();
      Some(guard)
    },
    None => None,
  };
  let env = environment(config, folder.path())?;
  let (reader, writer) = std::io::pipe()?;
  let PipedChild { child, read, write } = pipe_child::spawn(&binary, &args, &env, Some(writer))?;
  let output = drain_pipe(reader)?;
  let mut child = ChildGroup::recorded(child, Some(profile), config.user_data_dir.is_none());
  child.own_dir(folder.path());
  let connection = Connection::spawn(Transport::new(read, write));
  let root = connection.root();
  listen(&root);
  let prefs: Vec<browser::UserPreference> = config
    .firefox_user_prefs
    .iter()
    .map(|(name, value)| browser::UserPreference {
      name: name.clone(),
      value: value.clone(),
    })
    .collect();
  // The commands wait in the pipe until the browser reads it, so there is
  // no need to wait for the line that says it does.
  let enabled = root.send(&browser::Enable {
    attach_to_default_context: config.user_data_dir.is_some(),
    user_prefs: Some(&prefs),
  });
  let info = root.send(&browser::GetInfo {});
  let limit = config.timeout_ms.unwrap_or(30_000);
  let budget = crate::operation_budget::OperationBudget::new(limit)?;
  let answered = budget
    .scope(budget.wait(async { futures::try_join!(enabled, info) }))
    .await
    .unwrap_or_else(|_| {
      Err(ConnectionError::Timeout {
        method: "Browser.enable".into(),
        ms: limit,
      })
    });
  match answered {
    Ok((_, info)) => Ok(Launched {
      child,
      connection,
      info,
      folder,
      downloads: downloads.into(),
    }),
    Err(error) => {
      connection.start_close();
      let _ = child.shutdown().await;
      let printed = output.as_error_context().unwrap_or_default();
      Err(match error {
        ConnectionError::Closed { .. } => {
          FerriError::backend(format!("Firefox ended before it could be driven\n{printed}"))
        },
        ConnectionError::Timeout { ms, .. } => FerriError::timeout(
          "launching Firefox, which did not answer over Juggler: only Playwright's build does, and Mozilla's needs \
           the channel \"moz-firefox\" or the backend \"bidi\"",
          ms,
        ),
        error => error.into(),
      })
    },
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn the_installed_build_speaks_this_protocol() {
    assert_eq!(crate::install::FIREFOX_BUILD, ferridriver_juggler_proto::FIREFOX_BUILD);
  }

  #[test]
  fn the_command_line_is_playwrights() {
    let profile = std::path::Path::new("/p");
    let mut config = LaunchConfig {
      headless: true,
      args: vec!["-extra".into()],
      ..LaunchConfig::default()
    };
    let args = |config: &LaunchConfig| arguments(config, profile).map(|args| args.join(" "));
    assert_eq!(
      args(&config).expect("args"),
      "-no-remote -headless -profile /p -juggler-pipe -extra -silent"
    );
    config.headless = false;
    config.user_data_dir = Some("/p".into());
    assert_eq!(
      args(&config).expect("args"),
      "-no-remote -wait-for-browser -foreground -profile /p -juggler-pipe -extra about:blank"
    );
    for refused in ["--profile=/x", "-juggler-pipe"] {
      config.args = vec![refused.into()];
      assert!(args(&config).is_err(), "{refused}");
    }
  }

  #[cfg(unix)]
  #[tokio::test]
  async fn a_browser_that_ends_at_once_says_what_it_printed() {
    use std::os::unix::fs::PermissionsExt as _;
    let folder = tempfile::tempdir().expect("tempdir");
    let binary = folder.path().join("firefox");
    std::fs::write(&binary, "#!/bin/sh\necho 'no display' >&2\n").expect("write");
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let error = launch(
      &LaunchConfig {
        executable_path: Some(binary),
        ..LaunchConfig::default()
      },
      |_| {},
    )
    .await
    .err()
    .expect("fails")
    .to_string();
    assert!(error.contains("ended before it could be driven"), "{error}");
  }
}
