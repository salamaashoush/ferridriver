//! A page served by this process, shown until its window is closed.

use crate::ui;

/// Open `url` in a window of its own and return when that closes. Without a browser to open it
/// in, which someone who only wants to read a report need not have, say where it is and stay up
/// until interrupted.
pub(crate) async fn open(url: &str) {
  if let Err(error) = ferridriver_viewer::open_app_window(url).await {
    ui::say(&ui::warning(&format!("could not open a browser window ({error})")));
    ui::say(&format!("  open it yourself: {}", ui::url(url)));
    tokio::signal::ctrl_c().await.ok();
  }
}
