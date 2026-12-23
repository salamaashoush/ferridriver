//! Native input dispatch for the `WebKit` backend.
//!
//! Per `wkInput.ts`: mouse / key / wheel / tap events go through
//! `Input.dispatch*Event` on the **page-proxy** session;
//! `Page.insertText` and `Page.updateScrollingState` go through the
//! target session.

use ferridriver_webkit_proto::input::{
  DispatchKeyEvent, DispatchKeyType, DispatchMouseButton, DispatchMouseEvent, DispatchMouseType, DispatchTapEvent,
  DispatchWheelEvent,
};

use ferridriver_types::keyboard::{KeyStroke, mac_editing_selectors};

use super::ConnectionError;
use super::page::WebKitPage;
use crate::backend::{BackendClickArgs, BackendHoverArgs};
use crate::error::{FerriError, Result};
use crate::options::MouseButton;

fn err(e: ConnectionError) -> FerriError {
  e.into()
}

/// The mouse buttons held down, as Playwright's `Mouse` keeps them: the
/// button pressed last and the mask of all held.
#[derive(Debug, Default)]
pub(crate) struct MouseState {
  last: Option<MouseButton>,
  buttons: u32,
}

/// The button and mask a move reports while buttons are held.
fn pressed(page: &WebKitPage) -> (DispatchMouseButton, u32) {
  let state = page.mouse.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
  (state.last.map_or(DispatchMouseButton::None, named), state.buttons)
}

/// The page keyboard's held modifiers as a `WebKit` mask.
fn held(page: &WebKitPage) -> u32 {
  cdp_to_wk_mask(page.keyboard.modifiers())
}

fn named(button: MouseButton) -> DispatchMouseButton {
  match button {
    MouseButton::Left => DispatchMouseButton::Left,
    MouseButton::Right => DispatchMouseButton::Right,
    MouseButton::Middle => DispatchMouseButton::Middle,
  }
}

fn button_mask(button: MouseButton) -> u32 {
  match button {
    MouseButton::Left => 1,
    MouseButton::Right => 2,
    MouseButton::Middle => 4,
  }
}

/// Parameters for [`mouse_event`] — keeps the call sites readable
/// without spreading 8 positional arguments at every dispatch.
struct MouseEvent {
  ty: DispatchMouseType,
  button: DispatchMouseButton,
  buttons: u32,
  x: f64,
  y: f64,
  click_count: u32,
  modifiers: u32,
}

/// Dispatch one `Input.dispatchMouseEvent` on the page-proxy session.
async fn mouse_event(page: &WebKitPage, ev: MouseEvent) -> Result<()> {
  page
    .proxy_session()
    .send(&DispatchMouseEvent {
      r#type: ev.ty,
      x: ev.x,
      y: ev.y,
      modifiers: Some(ev.modifiers),
      button: Some(ev.button),
      buttons: Some(ev.buttons),
      click_count: (ev.click_count > 0).then_some(ev.click_count),
    })
    .await
    .map_err(err)?;
  Ok(())
}

/// # Errors
///
/// Returns an error when an `Input.dispatchMouseEvent` command for the move, press or release
/// fails; the events after it are not sent.
pub async fn click(page: &WebKitPage, x: f64, y: f64, args: &BackendClickArgs) -> Result<()> {
  let mods = held(page);
  let btn = named(args.button);
  let bmask = button_mask(args.button);
  let count = args.click_count.max(1);
  if args.delay_ms == 0 {
    // Pipeline move + all press/release pairs in a single FIFO batch.
    let mut events = Vec::with_capacity(1 + (count as usize) * 2);
    events.push(MouseEvent {
      ty: DispatchMouseType::Move,
      button: DispatchMouseButton::None,
      buttons: 0,
      x,
      y,
      click_count: 0,
      modifiers: mods,
    });
    for n in 1..=count {
      events.push(MouseEvent {
        ty: DispatchMouseType::Down,
        button: btn,
        buttons: bmask,
        x,
        y,
        click_count: n,
        modifiers: mods,
      });
      events.push(MouseEvent {
        ty: DispatchMouseType::Up,
        button: btn,
        buttons: 0,
        x,
        y,
        click_count: n,
        modifiers: mods,
      });
    }
    futures::future::try_join_all(events.into_iter().map(|ev| mouse_event(page, ev))).await?;
    return Ok(());
  }
  mouse_event(
    page,
    MouseEvent {
      ty: DispatchMouseType::Move,
      button: DispatchMouseButton::None,
      buttons: 0,
      x,
      y,
      click_count: 0,
      modifiers: mods,
    },
  )
  .await?;
  for n in 1..=count {
    mouse_event(
      page,
      MouseEvent {
        ty: DispatchMouseType::Down,
        button: btn,
        buttons: bmask,
        x,
        y,
        click_count: n,
        modifiers: mods,
      },
    )
    .await?;
    if args.delay_ms > 0 {
      tokio::time::sleep(std::time::Duration::from_millis(args.delay_ms)).await;
    }
    mouse_event(
      page,
      MouseEvent {
        ty: DispatchMouseType::Up,
        button: btn,
        buttons: 0,
        x,
        y,
        click_count: n,
        modifiers: mods,
      },
    )
    .await?;
    if args.delay_ms > 0 && n < count {
      tokio::time::sleep(std::time::Duration::from_millis(args.delay_ms)).await;
    }
  }
  Ok(())
}

/// # Errors
///
/// Returns an error when the `Input.dispatchMouseEvent` command fails.
pub async fn hover(page: &WebKitPage, x: f64, y: f64, args: &BackendHoverArgs) -> Result<()> {
  let _ = args;
  let (button, buttons) = pressed(page);
  mouse_event(
    page,
    MouseEvent {
      ty: DispatchMouseType::Move,
      button,
      buttons,
      x,
      y,
      click_count: 0,
      modifiers: held(page),
    },
  )
  .await
}

/// Convert a CDP `modifiers` bitmask (alt=1, ctrl=2, meta=4, shift=8)
/// into `WebKit`'s `Source/WebKit/Shared/WebEvent.h` ordering
/// (shift=1, ctrl=2, alt=4, meta=8).
fn cdp_to_wk_mask(cdp: u32) -> u32 {
  let mut wk = 0;
  if cdp & 1 != 0 {
    wk |= 4;
  }
  if cdp & 2 != 0 {
    wk |= 2;
  }
  if cdp & 4 != 0 {
    wk |= 8;
  }
  if cdp & 8 != 0 {
    wk |= 1;
  }
  wk
}

/// # Errors
///
/// Returns an error when the `Input.dispatchTapEvent` command fails.
pub async fn tap(page: &WebKitPage, x: f64, y: f64) -> Result<()> {
  page
    .proxy_session()
    .send(&DispatchTapEvent {
      x,
      y,
      modifiers: Some(held(page)),
    })
    .await
    .map_err(err)?;
  Ok(())
}

/// # Errors
///
/// Returns an error when the `Input.dispatchMouseEvent` command fails.
pub async fn move_mouse(page: &WebKitPage, x: f64, y: f64) -> Result<()> {
  let (button, buttons) = pressed(page);
  mouse_event(
    page,
    MouseEvent {
      ty: DispatchMouseType::Move,
      button,
      buttons,
      x,
      y,
      click_count: 0,
      modifiers: held(page),
    },
  )
  .await
}

/// # Errors
///
/// Returns an error when an `Input.dispatchMouseEvent` move command fails; the remaining steps are
/// not sent.
pub async fn move_mouse_smooth(
  page: &WebKitPage,
  from_x: f64,
  from_y: f64,
  to_x: f64,
  to_y: f64,
  steps: u32,
) -> Result<()> {
  let steps = steps.max(1);
  let (button, buttons) = pressed(page);
  for i in 1..=steps {
    let t = f64::from(i) / f64::from(steps);
    let x = from_x + (to_x - from_x) * t;
    let y = from_y + (to_y - from_y) * t;
    mouse_event(
      page,
      MouseEvent {
        ty: DispatchMouseType::Move,
        button,
        buttons,
        x,
        y,
        click_count: 0,
        modifiers: held(page),
      },
    )
    .await?;
  }
  Ok(())
}

/// # Errors
///
/// Returns an error when the `Page.updateScrollingState` command, the wait for a compositor frame
/// through `Runtime.callFunctionOn`, or the `Input.dispatchWheelEvent` command fails.
pub async fn mouse_wheel(page: &WebKitPage, x: f64, y: f64, delta_x: f64, delta_y: f64) -> Result<()> {
  page
    .target_session()
    .send(&ferridriver_webkit_proto::page::UpdateScrollingState {})
    .await
    .map_err(err)?;
  // Wheel events hit the compositor first — wait one frame for it to
  // sync or the event is dropped before the page scrolls (mirrors
  // `wkInput.ts::wheel`).
  page.wait_for_compositor_frame().await?;
  page
    .proxy_session()
    .send(&DispatchWheelEvent {
      x,
      y,
      modifiers: Some(held(page)),
      delta_x: Some(delta_x),
      delta_y: Some(delta_y),
    })
    .await
    .map_err(err)?;
  Ok(())
}

/// # Errors
///
/// Returns an error when the `Input.dispatchMouseEvent` command fails; the button is recorded as
/// held regardless.
pub async fn mouse_down(page: &WebKitPage, x: f64, y: f64, button: &str, click_count: u32) -> Result<()> {
  let b = MouseButton::parse(button).unwrap_or_default();
  let buttons = {
    let mut state = page.mouse.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    state.last = Some(b);
    state.buttons |= button_mask(b);
    state.buttons
  };
  mouse_event(
    page,
    MouseEvent {
      ty: DispatchMouseType::Down,
      button: named(b),
      buttons,
      x,
      y,
      click_count,
      modifiers: held(page),
    },
  )
  .await
}

/// # Errors
///
/// Returns an error when the `Input.dispatchMouseEvent` command fails; the button is recorded as
/// released regardless.
pub async fn mouse_up(page: &WebKitPage, x: f64, y: f64, button: &str, click_count: u32) -> Result<()> {
  let b = MouseButton::parse(button).unwrap_or_default();
  let buttons = {
    let mut state = page.mouse.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    state.last = None;
    state.buttons &= !button_mask(b);
    state.buttons
  };
  mouse_event(
    page,
    MouseEvent {
      ty: DispatchMouseType::Up,
      button: named(b),
      buttons,
      x,
      y,
      click_count,
      modifiers: held(page),
    },
  )
  .await
}

/// # Errors
///
/// Returns an error when the `Page.insertText` command fails.
pub async fn type_text(page: &WebKitPage, text: &str) -> Result<()> {
  page
    .target_session()
    .send(&ferridriver_webkit_proto::page::InsertText { text })
    .await
    .map_err(err)?;
  Ok(())
}

/// `Input.dispatchKeyEvent` for a keydown. `macCommands` names the
/// `AppKit` selectors the shortcut is bound to: on macOS `WebKit` inserts
/// a keydown's literal text unless the event also carries them, so
/// without it Enter inserts a bare `\r` instead of running
/// `insertNewline:`.
fn key_down_event<'a>(stroke: &'a KeyStroke, commands: &'a [String]) -> DispatchKeyEvent<'a> {
  let d = &stroke.description;
  DispatchKeyEvent {
    r#type: DispatchKeyType::Down,
    text: Some(d.text),
    unmodified_text: Some(d.text),
    auto_repeat: Some(stroke.auto_repeat),
    mac_commands: (!commands.is_empty()).then_some(commands),
    ..key_up_event(stroke)
  }
}

fn key_up_event(stroke: &KeyStroke) -> DispatchKeyEvent<'_> {
  let d = &stroke.description;
  DispatchKeyEvent {
    r#type: DispatchKeyType::Up,
    modifiers: Some(cdp_to_wk_mask(stroke.modifiers)),
    text: None,
    unmodified_text: None,
    code: Some(d.code),
    key: Some(d.key),
    windows_virtual_key_code: Some(d.key_code.into()),
    native_virtual_key_code: None,
    auto_repeat: None,
    is_keypad: Some(d.is_keypad()),
    is_system_key: None,
    mac_commands: None,
  }
}

/// The selectors of [`key_down_event`].
fn mac_commands(stroke: &KeyStroke) -> Vec<String> {
  mac_editing_selectors(stroke.description.code, stroke.modifiers)
    .iter()
    .map(ToString::to_string)
    .collect()
}

/// # Errors
///
/// Returns an error when the `Input.dispatchKeyEvent` command fails.
pub async fn key_down(page: &WebKitPage, stroke: &KeyStroke) -> Result<()> {
  page
    .proxy_session()
    .send(&key_down_event(stroke, &mac_commands(stroke)))
    .await
    .map_err(err)?;
  Ok(())
}

/// # Errors
///
/// Returns an error when the `Input.dispatchKeyEvent` command fails.
pub async fn key_up(page: &WebKitPage, stroke: &KeyStroke) -> Result<()> {
  page.proxy_session().send(&key_up_event(stroke)).await.map_err(err)?;
  Ok(())
}

#[cfg(test)]
mod tests {
  use ferridriver_types::keyboard::KeyStroke;
  use ferridriver_types::keyboard::Keyboard;
  use serde_json::{Value, json};

  use super::{key_down_event, key_up_event, mac_commands};

  fn key_down_params(stroke: &KeyStroke) -> Value {
    serde_json::to_value(key_down_event(stroke, &mac_commands(stroke))).unwrap()
  }

  fn key_up_params(stroke: &KeyStroke) -> Value {
    serde_json::to_value(key_up_event(stroke)).unwrap()
  }

  #[test]
  fn key_events_carry_the_held_modifiers_in_webkit_order() {
    let mut keyboard = Keyboard::new();
    keyboard.down("Shift", false).unwrap();
    let a = keyboard.down("KeyA", false).unwrap();
    assert_eq!(
      key_down_params(&a),
      json!({
        "type": "keyDown", "modifiers": 1, "windowsVirtualKeyCode": 65, "code": "KeyA", "key": "A",
        "text": "A", "unmodifiedText": "A", "autoRepeat": false, "isKeypad": false,
      })
    );
    keyboard.up("KeyA", false).unwrap();
    keyboard.up("Shift", false).unwrap();
    let meta = keyboard.down("Meta", false).unwrap();
    assert_eq!(key_down_params(&meta)["modifiers"], 8);
    let a = keyboard.down("a", false).unwrap();
    let params = key_down_params(&a);
    assert_eq!(params["text"], "");
    assert_eq!(params["macCommands"], json!(["selectAll:"]));
    assert_eq!(key_up_params(&a)["modifiers"], 8);
  }

  #[test]
  fn enter_names_its_newline_selector_and_a_sided_key_its_side_code() {
    let mut keyboard = Keyboard::new();
    let enter = keyboard.down("Enter", false).unwrap();
    assert_eq!(key_down_params(&enter)["macCommands"], json!(["insertNewline:"]));
    let right = keyboard.down("ShiftRight", false).unwrap();
    assert_eq!(key_down_params(&right)["windowsVirtualKeyCode"], 161);
  }
}
