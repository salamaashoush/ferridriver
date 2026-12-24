//! What a page's process is told ahead of its documents. A navigation to
//! another site starts a new process, which knows none of it.

use ferridriver_webkit_proto::{network, page};

use super::{WebKitPage, navigator_platform_for};
use crate::backend::webkit::DEFAULT_USER_AGENT;
use crate::backend::webkit::connection::Prepared;
use crate::options::{BrowserContextOptions, ViewportConfig, ViewportSize};

/// The settings of the page's context that are the process's to keep.
#[derive(Debug, Clone, Default)]
pub(crate) struct ProcessSettings {
  user_agent: Option<String>,
  timezone: Option<String>,
  screen: Option<ViewportSize>,
  offline: Option<bool>,
  bypass_csp: Option<bool>,
}

impl ProcessSettings {
  /// Take over what `options` says. The page is set back to its own user
  /// agent when there is none; anything else unsaid stays as it is.
  pub(crate) fn update(&mut self, options: &BrowserContextOptions) {
    self.user_agent.clone_from(&options.user_agent);
    if options.timezone_id.is_some() {
      self.timezone.clone_from(&options.timezone_id);
    }
    self.screen = options.screen.or(self.screen);
    self.offline = options.offline.or(self.offline);
    self.bypass_csp = options.bypass_csp.or(self.bypass_csp);
  }

  pub(crate) fn timezone(&self) -> Option<&str> {
    self.timezone.as_deref()
  }

  pub(crate) fn commands(&self) -> Vec<Prepared> {
    let user_agent = self.user_agent.as_deref().unwrap_or(DEFAULT_USER_AGENT);
    let mut commands = vec![Prepared::new(&page::OverrideUserAgent {
      value: Some(user_agent),
    })];
    // A UA claiming an iPhone with `navigator.platform` still reading
    // "MacIntel" is a contradiction every device-sniffing script sees.
    if let Some(platform) = navigator_platform_for(user_agent) {
      commands.push(Prepared::new(&page::OverridePlatform { value: Some(platform) }));
    }
    if let Some(timezone) = &self.timezone {
      commands.push(Prepared::new(&page::SetTimeZone {
        time_zone: Some(timezone),
      }));
    }
    if let Some(screen) = self.screen {
      commands.push(screen_size(screen.width, screen.height));
    }
    if let Some(offline) = self.offline {
      commands.push(Prepared::new(&network::SetEmulateOfflineState { offline }));
    }
    if self.bypass_csp == Some(true) {
      commands.push(Prepared::new(&page::SetBypassCSP { enabled: true }));
    }
    commands
  }
}

fn screen_size(width: i64, height: i64) -> Prepared {
  Prepared::new(&page::SetScreenSizeOverride {
    width: Some(width),
    height: Some(height),
  })
}

/// The part of a viewport that a process has to be told. Its size and scale
/// are kept by the browser.
pub(crate) fn viewport_commands(viewport: &ViewportConfig) -> Vec<Prepared> {
  let mut commands = vec![
    screen_size(viewport.width, viewport.height),
    Prepared::new(&page::SetTouchEmulationEnabled {
      enabled: viewport.has_touch,
    }),
  ];
  commands.extend(mobile_settings(viewport.is_mobile).into_iter().map(|(setting, value)| {
    Prepared::new(&page::OverrideSetting {
      setting,
      value: Some(value),
    })
  }));
  commands
}

/// Settings `WebKit` gates on "is this a mobile device", in Playwright's
/// `wkPage.ts::_initializeSession` order.
pub(super) fn mobile_settings(is_mobile: bool) -> [(page::Setting, bool); 8] {
  use page::Setting;
  [
    (Setting::DeviceOrientationEventEnabled, is_mobile),
    (Setting::FullScreenEnabled, !is_mobile),
    (Setting::NotificationsEnabled, !is_mobile),
    (Setting::PointerLockEnabled, !is_mobile),
    (Setting::InputTypeMonthEnabled, is_mobile),
    (Setting::InputTypeWeekEnabled, is_mobile),
    (Setting::FixedBackgroundsPaintRelativeToDocument, is_mobile),
    (Setting::PushAPIEnabled, !is_mobile),
  ]
}

pub(crate) fn intercept_file_choosers() -> Prepared {
  Prepared::new(&page::SetInterceptFileChooserDialog { enabled: true })
}

impl WebKitPage {
  /// The viewport the page was last given.
  pub(crate) fn viewport_config(&self) -> Option<ViewportConfig> {
    self
      .emulated_viewport
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .config
      .clone()
  }

  /// All that has been set so far, for a process that takes the page over.
  pub(crate) fn process_settings(&self) -> Vec<Prepared> {
    let mut commands = self.viewport_config().as_ref().map_or_default(viewport_commands);
    // Behind the viewport: a screen of its own wins over the viewport's.
    commands.extend(
      self
        .settings
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .commands(),
    );
    if self
      .file_choosers_intercepted
      .load(std::sync::atomic::Ordering::Acquire)
    {
      commands.push(intercept_file_choosers());
    }
    commands
  }

  /// Give the page's process a list of settings, in order. One that is
  /// refused does not keep the page from working.
  pub(super) async fn tell_process(&self, commands: Vec<Prepared>) {
    let target = self.target_session();
    super::tell(&target, commands).await;
  }
}
