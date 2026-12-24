//! Mouse, keyboard and touch, after
//! `packages/playwright-core/src/server/firefox/ffInput.ts`.

use std::sync::PoisonError;

use ferridriver_types::keyboard::{KeyStroke, Modifier};

use super::page::JugglerPage;
use super::protocol::page::{
  DispatchKeyEvent, DispatchMouseEvent, DispatchMouseType, DispatchTapEvent, DispatchWheelEvent, InsertText,
};
use crate::backend::{BackendClickArgs, BackendHoverArgs};
use crate::error::Result;
use crate::options::MouseButton;

/// The buttons held down, which every mouse event reports.
#[derive(Debug, Default)]
pub struct Buttons(u32);

fn mask(button: MouseButton) -> u32 {
  match button {
    MouseButton::Left => 1,
    MouseButton::Right => 2,
    MouseButton::Middle => 4,
  }
}

fn number(button: MouseButton) -> u32 {
  match button {
    MouseButton::Left => 0,
    MouseButton::Middle => 1,
    MouseButton::Right => 2,
  }
}

/// The browser's own order of the modifiers: Alt, Control, Shift, Meta.
fn modifiers(held: u32) -> u32 {
  Modifier::ALL
    .into_iter()
    .filter(|modifier| held & modifier.bit() != 0)
    .map(|modifier| match modifier.key() {
      "Alt" => 1,
      "Control" => 2,
      "Shift" => 4,
      _ => 8,
    })
    .sum()
}

/// Firefox names the volume keys, and numbers them, its own way.
fn key_event(kind: &'static str, stroke: &KeyStroke) -> DispatchKeyEvent<'static> {
  let key = &stroke.description;
  let (code, key_code) = match key.key {
    "AudioVolumeMute" => ("VolumeMute", 181),
    "AudioVolumeDown" => ("VolumeDown", 182),
    "AudioVolumeUp" => ("VolumeUp", 183),
    _ => (key.code, key.key_code_without_location),
  };
  let down = kind == "keydown";
  DispatchKeyEvent {
    r#type: kind,
    key: key.key,
    key_code,
    location: key.location,
    code,
    repeat: down && stroke.auto_repeat,
    // Firefox works out what Enter types by itself.
    text: down.then_some(if key.text == "\r" { "" } else { key.text }),
  }
}

impl JugglerPage {
  fn held(&self) -> u32 {
    self.mouse.lock().unwrap_or_else(PoisonError::into_inner).0
  }

  fn hold(&self, change: impl FnOnce(u32) -> u32) -> u32 {
    let mut buttons = self.mouse.lock().unwrap_or_else(PoisonError::into_inner);
    buttons.0 = change(buttons.0);
    buttons.0
  }

  async fn mouse_event(
    &self,
    kind: DispatchMouseType,
    x: f64,
    y: f64,
    button: u32,
    buttons: u32,
    click_count: Option<u32>,
  ) -> Result<()> {
    self
      .send(&DispatchMouseEvent {
        r#type: kind,
        button,
        x: x.floor(),
        y: y.floor(),
        modifiers: modifiers(self.keyboard.modifiers()),
        click_count,
        buttons,
      })
      .await?;
    Ok(())
  }

  /// # Errors
  /// When the page goes away.
  pub async fn click_at(&self, x: f64, y: f64) -> Result<()> {
    self.click_at_with(x, y, &BackendClickArgs::default_left()).await
  }

  /// # Errors
  /// When the page goes away.
  pub async fn click_at_opts(&self, x: f64, y: f64, button: &str, click_count: u32) -> Result<()> {
    let args = BackendClickArgs {
      button: MouseButton::parse(button).unwrap_or_default(),
      click_count,
      ..BackendClickArgs::default_left()
    };
    self.click_at_with(x, y, &args).await
  }

  /// # Errors
  /// When the page goes away.
  pub async fn click_at_with(&self, x: f64, y: f64, args: &BackendClickArgs) -> Result<()> {
    self.move_from_corner(x, y, args.steps).await?;
    let pause = std::time::Duration::from_millis(args.delay_ms);
    for count in 1..=args.click_count.max(1) {
      if count > 1 && !pause.is_zero() {
        tokio::time::sleep(pause).await;
      }
      let (down, up) = (self.press(x, y, args.button, count), async {
        if !pause.is_zero() {
          tokio::time::sleep(pause).await;
        }
        self.lift(x, y, args.button, count).await
      });
      down.await?;
      up.await?;
    }
    Ok(())
  }

  async fn press(&self, x: f64, y: f64, button: MouseButton, count: u32) -> Result<()> {
    let buttons = self.hold(|held| held | mask(button));
    self
      .mouse_event(DispatchMouseType::Mousedown, x, y, number(button), buttons, Some(count))
      .await
  }

  async fn lift(&self, x: f64, y: f64, button: MouseButton, count: u32) -> Result<()> {
    let buttons = self.hold(|held| held & !mask(button));
    self
      .mouse_event(DispatchMouseType::Mouseup, x, y, number(button), buttons, Some(count))
      .await
  }

  /// # Errors
  /// When the page goes away.
  pub async fn hover_at_with(&self, x: f64, y: f64, args: &BackendHoverArgs) -> Result<()> {
    self.move_from_corner(x, y, args.steps).await
  }

  /// Without the prior position the path starts at the corner, as in the
  /// other browsers.
  async fn move_from_corner(&self, x: f64, y: f64, steps: u32) -> Result<()> {
    self.move_mouse_smooth(0.0, 0.0, x, y, steps).await
  }

  /// # Errors
  /// When the page goes away.
  pub async fn tap_at_with(&self, x: f64, y: f64) -> Result<()> {
    self
      .send(&DispatchTapEvent {
        x,
        y,
        modifiers: modifiers(self.keyboard.modifiers()),
      })
      .await?;
    Ok(())
  }

  /// # Errors
  /// When the page goes away.
  pub async fn move_mouse(&self, x: f64, y: f64) -> Result<()> {
    self
      .mouse_event(DispatchMouseType::Mousemove, x, y, 0, self.held(), None)
      .await
  }

  /// # Errors
  /// When the page goes away.
  pub async fn move_mouse_smooth(&self, from_x: f64, from_y: f64, to_x: f64, to_y: f64, steps: u32) -> Result<()> {
    let steps = steps.max(1);
    for step in 1..=steps {
      let part = f64::from(step) / f64::from(steps);
      self
        .move_mouse(from_x + (to_x - from_x) * part, from_y + (to_y - from_y) * part)
        .await?;
    }
    Ok(())
  }

  /// # Errors
  /// When the page goes away.
  pub async fn mouse_wheel(&self, x: f64, y: f64, delta_x: f64, delta_y: f64) -> Result<()> {
    // The compositor sees a wheel first, and has to know the page by then.
    self.evaluate("new Promise(requestAnimationFrame)").await?;
    self
      .send(&DispatchWheelEvent {
        x: x.floor(),
        y: y.floor(),
        delta_x,
        delta_y,
        delta_z: 0.0,
        modifiers: modifiers(self.keyboard.modifiers()),
      })
      .await?;
    Ok(())
  }

  /// # Errors
  /// When the page goes away.
  pub async fn mouse_down(&self, x: f64, y: f64, button: &str, click_count: u32) -> Result<()> {
    let button = MouseButton::parse(button).unwrap_or_default();
    self.press(x, y, button, click_count).await
  }

  /// # Errors
  /// When the page goes away.
  pub async fn mouse_up(&self, x: f64, y: f64, button: &str, click_count: u32) -> Result<()> {
    let button = MouseButton::parse(button).unwrap_or_default();
    self.lift(x, y, button, click_count).await
  }

  /// # Errors
  /// When the page goes away.
  pub async fn insert_text(&self, text: &str) -> Result<()> {
    self.send(&InsertText { text }).await?;
    Ok(())
  }

  /// # Errors
  /// When the page goes away.
  pub async fn dispatch_key_down(&self, _name: &str, stroke: &KeyStroke) -> Result<()> {
    self.send(&key_event("keydown", stroke)).await?;
    Ok(())
  }

  /// # Errors
  /// When the page goes away.
  pub async fn dispatch_key_up(&self, _name: &str, stroke: &KeyStroke) -> Result<()> {
    self.send(&key_event("keyup", stroke)).await?;
    Ok(())
  }
}

#[cfg(test)]
mod tests {
  use ferridriver_types::keyboard::Keyboard;

  use super::*;

  #[test]
  fn keys_are_told_as_playwright_tells_them() {
    let mut keyboard = Keyboard::new();
    let shift = keyboard.down("ShiftRight", false).expect("shift");
    let event = key_event("keydown", &shift);
    assert_eq!((event.key_code, event.location), (16, 2));
    let a = keyboard.down("KeyA", false).expect("a");
    assert_eq!(
      serde_json::to_value(key_event("keydown", &a)).expect("json"),
      serde_json::json!({
        "type": "keydown", "key": "A", "keyCode": 65, "code": "KeyA", "location": 0, "repeat": false, "text": "A",
      })
    );
    assert_eq!(modifiers(a.modifiers), 4);
    assert_eq!(key_event("keyup", &a).text, None);
    let enter = Keyboard::new().down("Enter", false).expect("enter");
    assert_eq!(key_event("keydown", &enter).text, Some(""));
  }
}
