//! Frame/iframe step definitions.
//!
//! Frames in ferridriver are accessed via `page.frame(name)` and `page.frames()`.
//! Frame context is stored in `BrowserWorld` typed state so subsequent steps
//! can create locators scoped to the active frame.

use std::sync::{Arc, Mutex};

use crate::step::StepError;
use ferridriver::frame::Frame;
use ferridriver_bdd_macros::{step, then, when};
use ferridriver_test::expect::expect_poll;

use super::ActiveFrame;

fn find_frame(page: &Arc<ferridriver::Page>, name_or_url: &str) -> Option<Frame> {
  page
    .frame(name_or_url)
    .or_else(|| page.frame(ferridriver::options::FrameSelector::by_url(name_or_url.to_string())))
}

#[when("I switch to frame {string}")]
async fn switch_to_frame(world: &mut BrowserWorld, name_or_url: String) {
  // Frames arrive asynchronously via FrameAttached/Navigated events — poll
  // until the iframe finishes attaching/loading rather than failing on a
  // single `sync_frames()` snapshot.
  let page = Arc::clone(world.page()?);
  let found = Arc::new(Mutex::new(None::<Frame>));

  let p = Arc::clone(&page);
  let target = name_or_url.clone();
  let slot = Arc::clone(&found);
  expect_poll(move || {
    let p = Arc::clone(&p);
    let target = target.clone();
    let slot = Arc::clone(&slot);
    async move {
      let _ = p.sync_frames().await;
      if let Some(frame) = find_frame(&p, &target) {
        *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(frame);
        true
      } else {
        false
      }
    }
  })
  .to_equal(true)
  .await
  .map_err(|_| StepError::from(format!("frame \"{name_or_url}\" not found")))?;

  let frame = found
    .lock()
    .unwrap_or_else(std::sync::PoisonError::into_inner)
    .take()
    .ok_or_else(|| StepError::from(format!("frame \"{name_or_url}\" not found")))?;
  world.set_state(ActiveFrame(frame));
}

#[when("I switch to main frame")]
async fn switch_to_main_frame(world: &mut BrowserWorld) {
  let frame = world.page()?.main_frame();
  world.set_state(ActiveFrame(frame));
}

#[then("I should see {int} frame(s)")]
async fn should_see_frame_count(world: &mut BrowserWorld, expected: i64) {
  let page = Arc::clone(world.page()?);
  let expected_count = super::non_negative(expected, "a frame count")?;
  expect_poll(|| {
    let p = Arc::clone(&page);
    async move {
      p.sync_frames().await.ok();
      p.frames().len()
    }
  })
  .to_equal(expected_count)
  .await
  .map_err(StepError::from)?;
}

#[then("the frame {string} should exist")]
async fn frame_should_exist(world: &mut BrowserWorld, name_or_url: String) {
  let page = Arc::clone(world.page()?);
  let name = name_or_url.clone();
  expect_poll(|| {
    let p = Arc::clone(&page);
    let n = name.clone();
    async move {
      p.sync_frames().await.ok();
      find_frame(&p, &n).is_some()
    }
  })
  .to_equal(true)
  .await
  .map_err(StepError::from)?;
}

#[step("I evaluate {string} in the active frame")]
async fn evaluate_in_frame(world: &mut BrowserWorld, expression: String) {
  let frame = world
    .get_state::<ActiveFrame>()
    .ok_or_else(|| StepError::from("no active frame -- use 'I switch to frame' first"))?;
  frame
    .0
    .evaluate(&expression, ferridriver::protocol::SerializedArgument::default(), None)
    .await
    .map_err(|e| StepError::wrap("evaluate in frame", &e))?;
}

#[then("I evaluate {string} in the active frame and expect {string}")]
async fn evaluate_in_frame_expect(world: &mut BrowserWorld, expression: String, expected: String) {
  let frame = world
    .get_state::<ActiveFrame>()
    .ok_or_else(|| StepError::from("no active frame -- use 'I switch to frame' first"))?;
  let result = frame
    .0
    .evaluate(&expression, ferridriver::protocol::SerializedArgument::default(), None)
    .await
    .map_err(|e| StepError::wrap("evaluate in frame", &e))?;

  let actual = result.as_string_lossy();

  if actual != expected {
    return Err(StepError {
      message: format!("frame evaluate {expression}: expected {expected:?}, got {actual:?}"),
      diff: Some((expected, actual)),
      pending: false,
      skipped: false,
    });
  }
}
