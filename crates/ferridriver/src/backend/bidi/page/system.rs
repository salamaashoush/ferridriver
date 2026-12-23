//! What Firefox can do and `WebDriver` `BiDi` has no command for, asked of the browser's own
//! window.
//!
//! A Firefox this crate launched lets the session run scripts there
//! (`MOZ_REMOTE_ALLOW_SYSTEM_ACCESS`). One it only connected to does not, and each of these then
//! fails as unsupported.

use super::{BidiPage, FerriError, KeyStroke, Result, json};

/// The CDP mask's bit for Shift.
const SHIFT: u32 = 8;

/// The input this page has had from the system rather than from `BiDi` actions, whose own record
/// of what is pressed has to be kept right.
#[derive(Default)]
pub(crate) struct SystemInput {
  /// Buttons `BiDi` holds down, as a `MouseEvent.buttons` mask.
  buttons: u32,
  /// Codes of the keys pressed through the system.
  keys: rustc_hash::FxHashSet<&'static str>,
}

fn button_bit(button: u32) -> u32 {
  // `MouseEvent.button` counts left, middle, right; `buttons` has left, right, middle.
  match button {
    0 => 1,
    1 => 4,
    2 => 2,
    other => 1 << other,
  }
}

/// `nsIDOMWindowUtils.MODIFIER_*` for a CDP mask.
fn modifier_flags(cdp: u32) -> u32 {
  [(1, 1), (2, 2), (SHIFT, 4), (4, 8)]
    .into_iter()
    .filter(|(held, _)| cdp & held != 0)
    .map(|(_, flag)| flag)
    .sum()
}

/// `BiDi` refuses a pointer outside the viewport, where a drag may well take it.
fn is_out_of_bounds(error: &FerriError) -> bool {
  error.to_string().contains("move target out of bounds")
}

impl BidiPage {
  /// Call `function(tab, args)` in the browser's window, `tab` being this page's
  /// `BrowsingContext`, and answer what it returns.
  async fn system(&self, function: &str, args: serde_json::Value) -> Result<serde_json::Value> {
    let declaration = format!(
      "async (id, args) => {{
        const {{ NavigableManager }} = ChromeUtils.importESModule(
          'chrome://remote/content/shared/NavigableManager.sys.mjs'
        );
        const tab = NavigableManager.getBrowsingContextById(id);
        if (!tab) throw new Error('the page is gone');
        return JSON.stringify((await ({function})(tab, JSON.parse(args))) ?? null);
      }}"
    );
    let args = args.to_string();
    let call = async || {
      let window = self.session.browser_window().await?;
      self
        .cmd(
          "script.callFunction",
          json!({
            "functionDeclaration": declaration,
            "target": { "context": window },
            "awaitPromise": true,
            "arguments": [
              { "type": "string", "value": &*self.context_id },
              { "type": "string", "value": args },
            ],
          }),
        )
        .await
    };
    let result = match call().await {
      Err(error) if error.to_string().contains("no such frame") => {
        self.session.forget_browser_window().await;
        call().await?
      },
      result => result?,
    };
    if let Some(details) = result.get("exceptionDetails") {
      return Err(FerriError::backend(format!(
        "Firefox: {}",
        details["text"].as_str().unwrap_or("a system script failed")
      )));
    }
    let answer = result["result"]["value"].as_str().unwrap_or("null");
    serde_json::from_str(answer).map_err(|error| FerriError::backend(format!("Firefox: {error}")))
  }

  /// Set the `BrowsingContext` overrides in `values`, an object of field to value.
  pub(super) async fn set_overrides(&self, values: serde_json::Value) -> Result<()> {
    self
      .system("(tab, values) => { Object.assign(tab, values); }", values)
      .await
      .map(|_| ())
  }

  /// Size the window so the page area in it is `width` by `height`. `BiDi` sizes windows by their
  /// outer edge alone, without saying what the toolbars take.
  pub(super) async fn fit_window(&self, width: i64, height: i64) {
    let sized = self
      .system(
        "async (tab, { width, height }) => {
          const window = tab.topChromeWindow;
          if (window.windowState !== window.STATE_NORMAL) window.restore();
          // The toolbars change height with the window, and a window says its old size until the
          // system has resized it. A screen too small for the size ends the tries.
          for (let tries = 0; tries < 5; tries++) {
            // Only where the page starts: it may still be stretched to the viewport emulated
            // until now.
            const page = tab.embedderElement.getBoundingClientRect();
            const wider = width - (window.innerWidth - Math.ceil(page.left));
            const taller = height - (window.innerHeight - Math.ceil(page.top));
            if (tries > 0 && wider === 0 && taller === 0) break;
            window.resizeBy(wider, taller);
            await new Promise(resolve => {
              window.addEventListener('resize', () => window.requestAnimationFrame(resolve), { once: true });
              window.setTimeout(resolve, 60);
            });
          }
        }",
        json!({ "width": width, "height": height }),
      )
      .await;
    if let Err(error) = sized {
      tracing::debug!("could not size the window to the viewport: {error}");
    }
  }

  /// Give documents touch events. One already loaded keeps the `window` it has, so an untouched
  /// page gets a new blank one.
  pub(super) async fn emulate_touch(&self) -> Result<()> {
    self.set_overrides(json!({ "touchEventsOverride": "enabled" })).await?;
    let tree = self
      .cmd(
        "browsingContext.getTree",
        json!({ "root": &*self.context_id, "maxDepth": 0 }),
      )
      .await?;
    if tree["contexts"][0]["url"] == "about:blank" {
      self
        .cmd(
          "browsingContext.navigate",
          json!({ "context": &*self.context_id, "url": "about:blank", "wait": "complete" }),
        )
        .await?;
    }
    Ok(())
  }

  /// Run a mouse `action` at `(x, y)`, or, when the point lies outside the viewport, hand the
  /// page the `event` itself.
  pub(super) async fn mouse_action(
    &self,
    action: serde_json::Value,
    event: &str,
    (x, y): (f64, f64),
    button: u32,
  ) -> Result<()> {
    let bit = button_bit(button);
    let result = self.cmd("input.performActions", action).await;
    let mut input = self.system_input.lock().await;
    match result {
      Err(error) if is_out_of_bounds(&error) => {
        let held = input.buttons;
        let buttons = match event {
          "mousedown" => held | bit,
          "mouseup" => held & !bit,
          _ => held,
        };
        self.send_mouse_event(event, (x, y), button, buttons).await?;
        if event == "mouseup" && held & bit != 0 {
          self.release_unheard(button).await?;
          input.buttons = buttons;
        }
        Ok(())
      },
      Err(error) => Err(error),
      Ok(_) => {
        match event {
          "mousedown" => input.buttons |= bit,
          "mouseup" => input.buttons &= !bit,
          _ => {},
        }
        Ok(())
      },
    }
  }

  async fn send_mouse_event(&self, event: &str, (x, y): (f64, f64), button: u32, buttons: u32) -> Result<()> {
    const SEND: &str = "content.synthesizeMouseEvent(args.event, args.x, args.y, args.data, {})";
    let data = json!({
      "button": button,
      "buttons": buttons,
      "clickCount": u32::from(event != "mousemove"),
      "modifiers": modifier_flags(self.keyboard.modifiers()),
    });
    self
      .in_content(SEND, json!({ "event": event, "x": x, "y": y, "data": data }))
      .await
  }

  /// Let `BiDi` release a button the page has already seen released: the page must not hear of
  /// it again, and `BiDi` must not think it held.
  async fn release_unheard(&self, button: u32) -> Result<()> {
    const HUSH: &str = "{
      const hush = event => (event.stopImmediatePropagation(), event.preventDefault());
      const target = docShell.chromeEventHandler;
      for (const type of args.types) target.addEventListener(type, hush, true);
      this.unhush = () => args.types.forEach(type => target.removeEventListener(type, hush, true));
    }";
    let types = [
      "pointerup",
      "mouseup",
      "click",
      "auxclick",
      "contextmenu",
      "pointermove",
      "mousemove",
    ];
    self.in_content(HUSH, json!({ "types": types })).await?;
    let released = self
      .cmd(
        "input.performActions",
        json!({
          "context": &*self.context_id,
          "actions": [{
            "type": "pointer",
            "id": "mouse",
            "parameters": { "pointerType": "mouse" },
            "actions": [{ "type": "pointerUp", "button": button }],
          }],
        }),
      )
      .await;
    self.in_content("this.unhush?.()", json!({})).await?;
    released.map(|_| ())
  }

  /// Run `source` with `args` in the page's content process, as the browser.
  async fn in_content(&self, source: &str, args: serde_json::Value) -> Result<()> {
    self
      .system(
        "(tab, { source, args }) => new Promise((resolve, reject) => {
          const { messageManager } = tab.top.embedderElement;
          const done = 'ferridriver:done';
          messageManager.addMessageListener(done, function listener({ data }) {
            messageManager.removeMessageListener(done, listener);
            data ? reject(new Error(data)) : resolve();
          });
          const script = `{
            const args = ${JSON.stringify(args)};
            let failure = '';
            try { ${source} } catch (error) { failure = String(error); }
            sendAsyncMessage('${done}', failure);
          }`;
          messageManager.loadFrameScript('data:,' + encodeURIComponent(script), false);
        })",
        json!({ "source": source, "args": args }),
      )
      .await
      .map(|_| ())
  }

  /// Whether `BiDi`, which shifts a character itself while Shift is held, would send another key
  /// than the one that was named: `press('Shift+a')` is an `a` everywhere else, and `press('Shift+1')`
  /// a `1`.
  pub(super) fn is_unshifted(stroke: &KeyStroke) -> bool {
    let mut key = stroke.description.key.chars();
    stroke.modifiers & SHIFT != 0
      && matches!(
        (key.next(), key.next()),
        (Some('a'..='z' | '0'..='9' | '`' | '-' | '=' | '[' | ']' | '\\' | ';' | '\'' | ',' | '.' | '/'), None)
      )
  }

  /// Whether the focus is in a document of the page's own process, which is where
  /// [`Self::system_key`] sends its keys. A frame from another site has a process of its own.
  pub(super) async fn focus_is_near(&self) -> Result<bool> {
    self
      .system(
        "tab => {
          const process = context => context?.currentWindowGlobal?.osPid;
          return process(Services.focus.focusedContentBrowsingContext) === process(tab);
        }",
        json!({}),
      )
      .await
      .map(|near| near == true)
  }

  pub(super) async fn system_key_down(&self, stroke: &KeyStroke) -> Result<()> {
    self.system_key("keydown", stroke).await?;
    self.system_input.lock().await.keys.insert(stroke.description.code);
    Ok(())
  }

  /// `false` when the key was not pressed through the system.
  pub(super) async fn system_key_up(&self, stroke: &KeyStroke) -> Result<bool> {
    if !self.system_input.lock().await.keys.remove(stroke.description.code) {
      return Ok(false);
    }
    self.system_key("keyup", stroke).await.map(|()| true)
  }

  async fn system_key(&self, event: &str, stroke: &KeyStroke) -> Result<()> {
    let held: Vec<&str> = [(1, "Alt"), (2, "Control"), (4, "Meta"), (SHIFT, "Shift")]
      .into_iter()
      .filter(|(bit, _)| stroke.modifiers & bit != 0)
      .map(|(_, name)| name)
      .collect();
    // In the page's own process, so that it is in line with the keys `BiDi` sends there.
    self
      .in_content(
        "const processor = Components.classes['@mozilla.org/text-input-processor;1']
          .createInstance(Components.interfaces.nsITextInputProcessor);
        if (!processor.beginInputTransactionForTests(content)) throw new Error('the page takes no keys');
        for (const name of args.held)
          processor.keydown(new content.KeyboardEvent('', { key: name }), processor.KEY_DONT_DISPATCH_MODIFIER_KEY_EVENT);
        processor[args.event](new content.KeyboardEvent('', args.key));",
        json!({
          "event": event,
          "held": held,
          "key": {
            "key": stroke.description.key,
            "code": stroke.description.code,
            "keyCode": stroke.description.key_code,
            "repeat": stroke.auto_repeat,
          },
        }),
      )
      .await
  }
}
