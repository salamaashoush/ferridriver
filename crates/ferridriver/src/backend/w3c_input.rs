//! What a user does with mouse, finger, wheel and keys, as the action chains
//! `WebDriver` has for them, the same in `BiDi`'s `input.performActions` and
//! in Classic's `POST /actions`.

use ferridriver_bidi_proto::input::{
  KeyDownAction, KeySourceAction, KeySourceActions, KeyUpAction, PauseAction, PointerDownAction, PointerMoveAction,
  PointerParameters, PointerSourceAction, PointerSourceActions, PointerType, PointerUpAction, SourceActions,
  WheelScrollAction, WheelSourceAction, WheelSourceActions,
};

/// The pixel a point falls in. The protocol takes whole pixels, and rounding a half up would
/// name the next one.
fn coord(v: f64) -> f64 {
  v.floor()
}

/// A distance to scroll.
fn delta(v: f64) -> i64 {
  integer(v.round())
}

/// A float without a fraction as an integer, with no `as` cast between the two.
fn integer(v: f64) -> i64 {
  format!("{v:.0}").parse().unwrap_or(0)
}

// ── Key Mapping ────────────────────────────────────────────────────────────

/// Map Playwright-style key names to `WebDriver` Unicode PUA values.
/// Single characters pass through unchanged.
#[must_use]
pub fn key_to_bidi(key: &str) -> String {
  match key {
    // Navigation keys
    "Enter" | "Return" | "\r" | "\n" => "\u{E006}".into(),
    "NumpadEnter" => "\u{E007}".into(),
    "Tab" => "\u{E004}".into(),
    "Backspace" => "\u{E003}".into(),
    "Delete" => "\u{E017}".into(),
    "Escape" => "\u{E00C}".into(),
    "Space" | " " => "\u{E00D}".into(),

    // Arrow keys
    "ArrowUp" | "Up" => "\u{E013}".into(),
    "ArrowDown" | "Down" => "\u{E015}".into(),
    "ArrowLeft" | "Left" => "\u{E012}".into(),
    "ArrowRight" | "Right" => "\u{E014}".into(),

    // Page keys
    "Home" => "\u{E011}".into(),
    "End" => "\u{E010}".into(),
    "PageUp" => "\u{E00E}".into(),
    "PageDown" => "\u{E00F}".into(),
    "Insert" => "\u{E016}".into(),

    // Modifier keys. `ControlOrMeta` resolves per-OS before the wire
    // mapping.
    "Shift" | "ShiftLeft" => "\u{E008}".into(),
    "ControlOrMeta" => {
      if cfg!(target_os = "macos") {
        "\u{E03D}".into()
      } else {
        "\u{E009}".into()
      }
    },
    "Control" | "ControlLeft" => "\u{E009}".into(),
    "Alt" | "AltLeft" => "\u{E00A}".into(),
    "Meta" | "MetaLeft" => "\u{E03D}".into(),
    "ShiftRight" => "\u{E050}".into(),
    "ControlRight" => "\u{E051}".into(),
    "AltRight" => "\u{E052}".into(),
    "MetaRight" => "\u{E053}".into(),

    // Function keys
    "F1" => "\u{E031}".into(),
    "F2" => "\u{E032}".into(),
    "F3" => "\u{E033}".into(),
    "F4" => "\u{E034}".into(),
    "F5" => "\u{E035}".into(),
    "F6" => "\u{E036}".into(),
    "F7" => "\u{E037}".into(),
    "F8" => "\u{E038}".into(),
    "F9" => "\u{E039}".into(),
    "F10" => "\u{E03A}".into(),
    "F11" => "\u{E03B}".into(),
    "F12" => "\u{E03C}".into(),

    // Numpad
    "Numpad0" => "\u{E01A}".into(),
    "Numpad1" => "\u{E01B}".into(),
    "Numpad2" => "\u{E01C}".into(),
    "Numpad3" => "\u{E01D}".into(),
    "Numpad4" => "\u{E01E}".into(),
    "Numpad5" => "\u{E01F}".into(),
    "Numpad6" => "\u{E020}".into(),
    "Numpad7" => "\u{E021}".into(),
    "Numpad8" => "\u{E022}".into(),
    "Numpad9" => "\u{E023}".into(),
    "NumpadMultiply" => "\u{E024}".into(),
    "NumpadAdd" => "\u{E025}".into(),
    "NumpadSubtract" => "\u{E027}".into(),
    "NumpadDecimal" => "\u{E028}".into(),
    "NumpadDivide" => "\u{E029}".into(),

    // A key named by its code (`KeyA`, `Digit1`, `Quote`) is the
    // character it types; single characters pass through.
    other => match ferridriver_types::keyboard::describe(other, false) {
      Some(d) if d.key.chars().count() == 1 => d.key.into(),
      _ => other.into(),
    },
  }
}

/// Map Playwright button name to `BiDi` button number.
#[must_use]
pub fn button_name_to_id(name: &str) -> u32 {
  match name {
    "middle" => 1,
    "right" => 2,
    // "left" and anything unrecognized default to button 0 (primary).
    _ => 0,
  }
}

// ── Action Builders ────────────────────────────────────────────────────────

fn move_to(x: f64, y: f64) -> PointerSourceAction {
  PointerSourceAction::PointerMove(PointerMoveAction {
    x: coord(x),
    y: coord(y),
    duration: Some(0),
    ..Default::default()
  })
}

fn press(button: u32) -> PointerSourceAction {
  PointerSourceAction::PointerDown(PointerDownAction {
    button: button.into(),
    ..Default::default()
  })
}

fn release(button: u32) -> PointerSourceAction {
  PointerSourceAction::PointerUp(PointerUpAction { button: button.into() })
}

fn pause(ms: u64) -> PointerSourceAction {
  PointerSourceAction::Pause(PauseAction { duration: Some(ms) })
}

fn pointer(id: &str, kind: PointerType, actions: Vec<PointerSourceAction>) -> Vec<SourceActions> {
  vec![SourceActions::Pointer(PointerSourceActions {
    id: id.to_owned(),
    parameters: Some(PointerParameters {
      pointer_type: Some(kind),
    }),
    actions,
  })]
}

fn mouse(actions: Vec<PointerSourceAction>) -> Vec<SourceActions> {
  pointer("mouse", PointerType::Mouse, actions)
}

fn keyboard(actions: Vec<KeySourceAction>) -> Vec<SourceActions> {
  vec![SourceActions::Key(KeySourceActions {
    id: "keyboard".to_owned(),
    actions,
  })]
}

/// The way to `(x, y)` in `steps` moves. A move that takes time gets more
/// moves in between from Firefox, one a frame.
fn approach(x: f64, y: f64, steps: u32) -> Vec<PointerSourceAction> {
  let steps = steps.max(1);
  let part = |step: u32| f64::from(step) / f64::from(steps);
  let before = (1..steps).map(|step| move_to(x * part(step), y * part(step)));
  before.chain([move_to(x, y)]).collect()
}

/// A click at a point.
#[must_use]
pub fn click(x: f64, y: f64) -> Vec<SourceActions> {
  click_button(x, y, 0, 1)
}

/// `count` clicks of `button` at a point.
#[must_use]
pub fn click_button(x: f64, y: f64, button: u32, count: u32) -> Vec<SourceActions> {
  let mut actions = vec![move_to(x, y)];
  for _ in 0..count {
    actions.extend([press(button), release(button)]);
  }
  mouse(actions)
}

/// A click honouring all of `BackendClickArgs`, after Playwright's
/// `bidi/bidiInput.ts`.
#[must_use]
pub fn click_with_args(x: f64, y: f64, args: &crate::backend::BackendClickArgs) -> Vec<SourceActions> {
  let button = u32::from(args.button.as_bidi());
  let delay = (args.delay_ms > 0).then(|| pause(args.delay_ms));
  let mut actions = approach(x, y, args.steps);
  for n in 1..=args.click_count {
    actions.push(press(button));
    actions.extend(delay.clone());
    actions.push(release(button));
    actions.extend(delay.clone().filter(|_| n < args.click_count));
  }
  mouse(actions)
}

/// Only the way to a point. Held modifiers live on the separate key source:
/// an action has no field for them.
#[must_use]
pub fn hover_with_args(x: f64, y: f64, args: crate::backend::BackendHoverArgs) -> Vec<SourceActions> {
  mouse(approach(x, y, args.steps))
}

/// A finger that touches a point. The browser adds the mouse events a tap
/// stands for.
#[must_use]
pub fn tap(x: f64, y: f64) -> Vec<SourceActions> {
  pointer("touch", PointerType::Touch, vec![move_to(x, y), press(0), release(0)])
}

#[must_use]
pub fn pointer_move(x: f64, y: f64) -> Vec<SourceActions> {
  mouse(vec![move_to(x, y)])
}

/// A move from one point to another in `steps`.
#[must_use]
pub fn pointer_move_smooth(from_x: f64, from_y: f64, to_x: f64, to_y: f64, steps: u32) -> Vec<SourceActions> {
  let steps = steps.max(1);
  let step = |i: u32| {
    let t = f64::from(i) / f64::from(steps);
    move_to(from_x + (to_x - from_x) * t, from_y + (to_y - from_y) * t)
  };
  mouse((1..=steps).map(step).collect())
}

#[must_use]
pub fn mouse_down(x: f64, y: f64, button: u32) -> Vec<SourceActions> {
  mouse(vec![move_to(x, y), press(button)])
}

#[must_use]
pub fn mouse_up(x: f64, y: f64, button: u32) -> Vec<SourceActions> {
  mouse(vec![move_to(x, y), release(button)])
}

/// A button released where the mouse is.
#[must_use]
pub fn release_button(button: u32) -> Vec<SourceActions> {
  mouse(vec![release(button)])
}

#[must_use]
pub fn wheel_scroll(x: f64, y: f64, delta_x: f64, delta_y: f64) -> Vec<SourceActions> {
  vec![SourceActions::Wheel(WheelSourceActions {
    id: "wheel".to_owned(),
    actions: vec![WheelSourceAction::Scroll(WheelScrollAction {
      x: integer(coord(x)),
      y: integer(coord(y)),
      delta_x: delta(delta_x),
      delta_y: delta(delta_y),
      duration: Some(0),
      origin: None,
    })],
  })]
}

/// Every character of `text`, pressed and released.
#[must_use]
pub fn type_text(text: &str) -> Vec<SourceActions> {
  let keys = text.chars().flat_map(|key| {
    let value = key.to_string();
    [
      KeySourceAction::KeyDown(KeyDownAction { value: value.clone() }),
      KeySourceAction::KeyUp(KeyUpAction { value }),
    ]
  });
  keyboard(keys.collect())
}

/// A key pressed, and held.
#[must_use]
pub fn key_down(key: &str) -> Vec<SourceActions> {
  let value = key_to_bidi(key);
  keyboard(vec![KeySourceAction::KeyDown(KeyDownAction { value })])
}

#[must_use]
pub fn key_up(key: &str) -> Vec<SourceActions> {
  let value = key_to_bidi(key);
  keyboard(vec![KeySourceAction::KeyUp(KeyUpAction { value })])
}
