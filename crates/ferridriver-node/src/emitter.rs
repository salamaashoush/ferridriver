//! Reusable NAPI event-listener registry shared across `Page`,
//! `BrowserContext`, `Browser`, `WebSocket`, and `CDPSession`.
//!
//! Tracks each registered JS listener's `FunctionRef` alongside its core
//! listener id so Playwright/Node `off(event, listener)` matches by JS
//! strict equality (`===`) without every binding class reimplementing the
//! same lock + `strict_equals` loops.

use std::sync::{Arc, Mutex};

use napi::Result;
use napi::bindgen_prelude::{Function, FunctionRef, ToNapiValue};

/// `page.on('error')` and `context.on('error')`: what a listener or a route
/// handler of the object fails with, as in Playwright's
/// `EventEmitter._handleListenerError`. Without a listener for it, or from one
/// of them, a failure is uncaught.
///
/// No event of the core stands behind it, so it lives where the listeners are
/// called. Each function is adapted once per object, so that `off` and
/// `unroute` still find it.
#[cfg(not(test))]
pub(crate) const ERROR_EVENT: &str = r"(classes => {
  const heard = new WeakMap();
  const adapted = new WeakMap();
  const tell = (owner, error) => {
    const listeners = [...(heard.get(owner) ?? [])];
    for (const { listener, once } of listeners) {
      if (once) owner.off('error', listener);
      listener.call(owner, error);
    }
    return listeners.length > 0;
  };
  const adapt = (owner, callback, make) => {
    if (!adapted.has(owner)) adapted.set(owner, new WeakMap());
    const known = adapted.get(owner);
    if (!known.has(callback)) known.set(callback, make());
    return known.get(callback);
  };
  const listening = (owner, listener) => adapt(owner, listener, () => (...args) => {
    const failed = error => {
      if (!tell(owner, error)) throw error;
    };
    let result;
    try {
      result = listener.apply(owner, args);
    } catch (error) {
      return failed(error);
    }
    if (typeof result?.then === 'function') result.then(undefined, failed);
  });
  const routing = (owner, handler) => adapt(owner, handler, () => async (route, request) => {
    try {
      await handler(route, request);
    } catch (error) {
      if (!tell(owner, error)) throw error;
      await route.abort().catch(() => {});
    }
  });
  const patch = (proto, name, replace) => {
    const original = proto[name];
    Object.defineProperty(proto, name, { configurable: true, writable: true, value: replace(original) });
  };
  for (const { prototype } of classes) {
    for (const name of ['on', 'addListener', 'once', 'prependListener', 'prependOnceListener']) {
      const [once, front] = [/once/i.test(name), name.startsWith('prepend')];
      patch(prototype, name, original => function (event, listener) {
        if (typeof listener !== 'function') return original.call(this, event, listener);
        if (event !== 'error') return original.call(this, event, listening(this, listener));
        original.call(this, event, listener);
        const listeners = heard.get(this) ?? [];
        heard.set(this, front ? [{ listener, once }, ...listeners] : [...listeners, { listener, once }]);
        return this;
      });
    }
    for (const name of ['off', 'removeListener']) {
      patch(prototype, name, original => function (event, listener) {
        if (event !== 'error') return original.call(this, event, listener && listening(this, listener));
        heard.set(this, (heard.get(this) ?? []).filter(known => listener && known.listener !== listener));
        return original.call(this, event, listener);
      });
    }
    patch(prototype, 'removeAllListeners', original => function (event) {
      if (event === undefined || event === 'error') heard.delete(this);
      return original.call(this, event);
    });
    patch(prototype, 'route', original => function (url, handler, options) {
      return original.call(this, url, typeof handler === 'function' ? routing(this, handler) : handler, options);
    });
    patch(prototype, 'unroute', original => function (url, handler) {
      return original.call(this, url, handler && routing(this, handler));
    });
  }
})";

struct ListenerEntry<Arg: ToNapiValue + 'static, Id> {
  event: String,
  id: Id,
  fn_ref: FunctionRef<Arg, ()>,
}

/// Thread-safe registry of JS event listeners keyed by event name and core id.
pub(crate) struct ListenerRegistry<Arg: ToNapiValue + 'static, Id = u64> {
  entries: Arc<Mutex<Vec<ListenerEntry<Arg, Id>>>>,
}

impl<Arg: ToNapiValue + 'static, Id> Default for ListenerRegistry<Arg, Id> {
  fn default() -> Self {
    Self::new()
  }
}

impl<Arg: ToNapiValue + 'static, Id> ListenerRegistry<Arg, Id> {
  pub(crate) fn new() -> Self {
    Self {
      entries: Arc::new(Mutex::new(Vec::new())),
    }
  }

  pub(crate) fn record(&self, event: impl Into<String>, id: Id, fn_ref: FunctionRef<Arg, ()>) {
    self
      .entries
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .push(ListenerEntry {
        event: event.into(),
        id,
        fn_ref,
      });
  }

  /// Remove the entries of `event` that are `listener` (`===`), or all of
  /// them without one,
  /// returning their core listener ids so the caller can unsubscribe them
  /// from the core emitter.
  pub(crate) fn take_matching(
    &self,
    env: napi::Env,
    event: &str,
    listener: Option<&Function<'_, Arg, ()>>,
  ) -> Result<Vec<Id>> {
    let incoming = listener.map(Function::create_ref).transpose()?;
    let mut regs = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut removed = Vec::new();
    let mut i = 0;
    while i < regs.len() {
      let hit = regs[i].event == event
        && match &incoming {
          Some(wanted) => env.strict_equals(wanted.borrow_back(&env)?, regs[i].fn_ref.borrow_back(&env)?)?,
          None => true,
        };
      if hit {
        removed.push(regs.remove(i).id);
      } else {
        i += 1;
      }
    }
    Ok(removed)
  }

  /// Drop all tracked entries for `event`.
  pub(crate) fn forget_event(&self, event: &str) {
    self
      .entries
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .retain(|reg| reg.event != event);
  }

  /// Drop all tracked entries across every event.
  pub(crate) fn clear(&self) {
    self
      .entries
      .lock()
      .unwrap_or_else(std::sync::PoisonError::into_inner)
      .clear();
  }
}
