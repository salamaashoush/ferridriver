//! `BidiPage` keyboard and pointer input.

use ferridriver_bidi_proto::input::SourceActions;
use ferridriver_bidi_proto::script::{CallFunction, RemoteValue, ResultOwnership, Target};

use super::{BidiPage, FerriError, INSERT_TEXT, KeyStroke, Result, input};

impl BidiPage {
  // ── Input ───────────────────────────────────────────────────────────────

  pub(super) async fn perform(&self, actions: Vec<SourceActions>) -> Result<()> {
    self.session.perform_actions(&self.context_id, actions).await
  }

  /// # Errors
  ///
  /// Returns an error when the `input.performActions` command fails.
  pub async fn click_at(&self, x: f64, y: f64) -> Result<()> {
    self.perform(input::click(x, y)).await
  }

  /// # Errors
  ///
  /// Returns an error when the `input.performActions` command fails.
  pub async fn click_at_opts(&self, x: f64, y: f64, button: &str, click_count: u32) -> Result<()> {
    let btn = input::button_name_to_id(button);
    self.perform(input::click_button(x, y, btn, click_count)).await
  }

  /// # Errors
  ///
  /// Returns an error when the `input.performActions` command fails.
  pub async fn click_at_with(&self, x: f64, y: f64, args: &crate::backend::BackendClickArgs) -> Result<()> {
    self
      .perform(input::click_with_args(self.shared.pointer.at(), x, y, args))
      .await
  }

  /// # Errors
  ///
  /// Returns an error when the `input.performActions` command fails.
  pub async fn hover_at_with(&self, x: f64, y: f64, args: &crate::backend::BackendHoverArgs) -> Result<()> {
    self
      .perform(input::hover_with_args(self.shared.pointer.at(), x, y, *args))
      .await
  }

  /// Native tap via `input.performActions` with a `touch` pointer
  /// source (`pointerType: "touch"` is in the `WebDriver` `BiDi`
  /// `Input.PointerType` union; Playwright's own `BiDi` backend leaves
  /// `Touchscreen.tap` an empty stub, but the wire supports it).
  /// Firefox dispatches trusted `pointerdown`/`pointerup` with
  /// `pointerType === 'touch'` plus real `touchstart`/`touchend` and
  /// the compatibility mouse sequence.
  ///
  /// Held modifiers are the one gap: the keyboard holds them on the
  /// shared key source (which Firefox applies to mouse-pointer events),
  /// but Firefox does not propagate key-source modifier state onto
  /// touch-pointer events — `e.shiftKey` stays false on every event of
  /// the tap sequence (verified empirically; the `BiDi` wire has no
  /// per-action modifier field to express it differently). Surface that
  /// as a typed error instead of silently dropping the modifiers.
  ///
  /// # Errors
  ///
  /// Returns `FerriError::Unsupported` when a keyboard modifier is held, and an error when the
  /// `input.performActions` command fails.
  pub async fn tap_at_with(&self, x: f64, y: f64) -> Result<()> {
    if self.keyboard.modifiers() != 0 {
      return Err(FerriError::unsupported(
        "tap with modifiers is not available on the BiDi backend — Firefox does not apply \
         key-source modifier state to touch-pointer events, so the requested modifiers would be \
         silently dropped (plain tap works; WebDriver BiDi has no per-action modifier field).",
      ));
    }
    self.perform(input::tap(x, y)).await
  }

  /// # Errors
  ///
  /// Returns an error when the `input.performActions` command fails.
  pub async fn move_mouse(&self, x: f64, y: f64) -> Result<()> {
    self
      .mouse_action(input::pointer_move(x, y), "mousemove", (x, y), 0)
      .await
  }

  /// # Errors
  ///
  /// Returns an error when the `input.performActions` command fails.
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
  ///
  /// Returns an error when the `input.performActions` command fails.
  pub async fn mouse_wheel(&self, x: f64, y: f64, delta_x: f64, delta_y: f64) -> Result<()> {
    self.perform(input::wheel_scroll(x, y, delta_x, delta_y)).await
  }

  /// `WebDriver` `BiDi`'s `pointerDown` has no click count, so `_click_count`
  /// cannot be forwarded (Playwright's `bidiInput.ts` drops it too). Firefox
  /// counts clicks only within one action chain and resets the count at the
  /// end of each (`Actions.sys.mjs`), so presses sent one call at a time
  /// always report a click count of 1.
  ///
  /// # Errors
  ///
  /// Returns an error when the `input.performActions` command fails.
  pub async fn mouse_down(&self, x: f64, y: f64, button: &str, _click_count: u32) -> Result<()> {
    let btn = input::button_name_to_id(button);
    self
      .mouse_action(input::mouse_down(x, y, btn), "mousedown", (x, y), btn)
      .await
  }

  /// # Errors
  ///
  /// Returns an error when the `input.performActions` command fails.
  pub async fn mouse_up(&self, x: f64, y: f64, button: &str, _click_count: u32) -> Result<()> {
    let btn = input::button_name_to_id(button);
    self
      .mouse_action(input::mouse_up(x, y, btn), "mouseup", (x, y), btn)
      .await
  }

  /// Insert `text` at the focus from a page script, as one `input` event
  /// and no key events: Firefox's input actions can only press keys. The
  /// script reports a focused frame element by its window, whose context
  /// the text is then inserted in, until the focus is found.
  ///
  /// # Errors
  ///
  /// Returns an error when a `script.callFunction` command fails, and `FerriError::Evaluation` when
  /// the insertion script throws in any frame it descends into.
  pub async fn insert_text(&self, text: &str) -> Result<()> {
    let mut context = self.context_id.to_string();
    loop {
      let focused = self
        .session
        .run(CallFunction {
          function_declaration: INSERT_TEXT,
          target: Target::context(context),
          arguments: Some(&[text.into()]),
          result_ownership: Some(ResultOwnership::None),
          ..Default::default()
        })
        .await?;
      match focused {
        RemoteValue::Window(frame) => context = frame.value.context,
        _ => return Ok(()),
      }
    }
  }

  /// `BiDi` presses the key by name; the browser keeps the held keys on
  /// the shared key source and applies them itself.
  pub(crate) async fn dispatch_key_down(&self, name: &str, stroke: &KeyStroke) -> Result<()> {
    if Self::is_unshifted(stroke) && self.session.has_system_access() && self.focus_is_near().await? {
      return self.system_key_down(stroke).await;
    }
    self.perform(input::key_down(name)).await
  }

  pub(crate) async fn dispatch_key_up(&self, name: &str, stroke: &KeyStroke) -> Result<()> {
    if self.system_key_up(stroke).await? {
      return Ok(());
    }
    self.perform(input::key_up(name)).await
  }
}
