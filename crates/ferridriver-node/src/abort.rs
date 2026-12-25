//! What only the JS side can give a method: Playwright's `signal` option,
//! and errors told apart by `name`.
//!
//! [`crate::error`] names an error in its message, since a napi error has no
//! other place for it. The wrapped method moves the name to `error.name`.
//!
//! The JS `AbortSignal` cannot cross into the tokio task a method runs
//! on, so each class prototype's methods are wrapped once at module
//! load: a call whose option bag carries a signal swaps it for a native
//! handle over an [`ferridriver::abort::AbortSignal`], fires the handle
//! when the JS signal does, and drops its listener when the call
//! settles. The option bag's `signal` field reads the handle back, and
//! the method scopes its core call with it. The `AbortError` the call
//! may reject with gets the signal's reason as its `cause`, which only
//! the JS side can hand back unchanged.

use std::future::Future;

use ferridriver::abort::AbortSignal;
use napi::bindgen_prelude::*;

/// The `signal` field of an option bag: the handle the wrapped method
/// put in place of the JS `AbortSignal`.
#[derive(Debug, Clone)]
pub struct Signal(AbortSignal);

impl TypeName for Signal {
  fn type_name() -> &'static str {
    "AbortSignal"
  }
  fn value_type() -> napi::ValueType {
    napi::ValueType::External
  }
}

impl ValidateNapiValue for Signal {}

#[expect(unsafe_code, reason = "napi-rs declares FromNapiValue::from_napi_value unsafe")]
impl FromNapiValue for Signal {
  unsafe fn from_napi_value(env: sys::napi_env, value: sys::napi_value) -> Result<Self> {
    // SAFETY: the `env` and `value` napi-rs handed this conversion, whose type tag it checks.
    // The reference is dropped here, with the signal cloned out of it: one kept for the call
    // could only be taken while napi-rs converts arguments, and `waitForEvent` reads its options
    // by hand.
    let handle = unsafe { ExternalRef::<AbortSignal>::from_napi_value(env, value) }
      .map_err(|_| Error::from_reason("signal: expected an AbortSignal"))?;
    Ok(Self((*handle).clone()))
  }
}

/// An option bag that carries `signal`.
pub(crate) trait Signalled {
  fn take_signal(&mut self) -> Option<AbortSignal>;
}

impl Signalled for Option<Signal> {
  fn take_signal(&mut self) -> Option<AbortSignal> {
    self.take().map(|signal| signal.0)
  }
}

impl<B: Signalled> Signalled for Option<B> {
  fn take_signal(&mut self) -> Option<AbortSignal> {
    self.as_mut().and_then(Signalled::take_signal)
  }
}

macro_rules! signalled {
  ($($bag:ty),* $(,)?) => {
    $(impl $crate::abort::Signalled for $bag {
      fn take_signal(&mut self) -> Option<ferridriver::abort::AbortSignal> {
        $crate::abort::Signalled::take_signal(&mut self.signal)
      }
    })*
  };
}
pub(crate) use signalled;

/// Take the signal out of an option bag whose other fields are lowered
/// by hand.
pub(crate) fn take<B: Signalled>(options: &mut Option<B>) -> Option<AbortSignal> {
  options.take_signal()
}

/// Lowers a JS option bag onto a core action, its `signal` included.
pub(crate) trait Bag<O>: Sized {
  fn bag<N>(self, options: Option<N>) -> Result<Self>
  where
    N: Signalled + TryInto<O>,
    N::Error: Into<Error>;
}

impl<O, T> Bag<O> for ferridriver::action::Action<'_, O, T> {
  fn bag<N>(self, options: Option<N>) -> Result<Self>
  where
    N: Signalled + TryInto<O>,
    N::Error: Into<Error>,
  {
    let Some(mut options) = options else {
      return Ok(self);
    };
    let signal = options.take_signal();
    Ok(
      self
        .options(options.try_into().map_err(Into::into)?)
        .maybe_signal(signal),
    )
  }
}

/// Run a core call that is not an action under the bag's signal.
pub(crate) fn run<'a, T: 'a>(
  signal: Option<AbortSignal>,
  call: impl Future<Output = ferridriver::error::Result<T>> + Send + 'a,
) -> impl Future<Output = Result<T>> + Send + 'a {
  let call = Box::pin(call);
  async move {
    ferridriver::abort::scope(signal, ferridriver::abort::guard(call))
      .await
      .map_err(crate::error::to_napi)
  }
}

/// Run a wait the binding drives itself under the bag's signal.
pub(crate) async fn race<T>(signal: Option<AbortSignal>, wait: impl Future<Output = Result<T>>) -> Result<T> {
  let Some(signal) = signal else {
    return wait.await;
  };
  if signal.was_refused() {
    return Err(crate::error::to_napi(signal.error()));
  }
  tokio::select! {
    biased;
    result = wait => result,
    () = signal.aborted() => Err(crate::error::to_napi(signal.error())),
  }
}

/// The module-load hook that wraps the classes. napi registers it outside
/// test builds only.
#[cfg(not(test))]
mod load {
  use ferridriver::abort::AbortSignal;
  use napi::bindgen_prelude::*;
  use napi_derive::napi;

  type Arm<'env> = Function<'env, FnArgs<(bool, String)>, Object<'env>>;

  const WRAP_CLASSES: &str = r"((arm, exports) => {
  const text = reason =>
    reason !== null && typeof reason === 'object' && typeof reason.message === 'string' ? reason.message : String(reason);
  const typed = (error, signal) => {
    const [prefix, name] = (error instanceof Error && /^(TimeoutError|TargetClosedError|AbortError): /.exec(error.message)) || [];
    if (!prefix) return error;
    const { message, stack } = error;
    error.name = name;
    error.message = message.slice(prefix.length);
    if (typeof stack === 'string') error.stack = stack.replace('Error: ' + message, () => message);
    if (signal && name === 'AbortError') error.cause = signal.reason;
    return error;
  };
  const settled = (call, signal) => {
    let result;
    try {
      result = call();
    } catch (error) {
      throw typed(error, signal);
    }
    if (!(result instanceof Promise)) return result;
    return result.catch(error => {
      throw typed(error, signal);
    });
  };
  const wrap = proto => {
    for (const key of Object.getOwnPropertyNames(proto)) {
      if (key === 'constructor') continue;
      const desc = Object.getOwnPropertyDescriptor(proto, key);
      if (!desc || typeof desc.value !== 'function') continue;
      const original = desc.value;
      Object.defineProperty(proto, key, { ...desc, value: function (...args) {
        let at = -1;
        for (let i = args.length - 1; i >= 0; i--) {
          const arg = args[i];
          if (arg !== null && typeof arg === 'object' && arg.signal instanceof AbortSignal) {
            at = i;
            break;
          }
        }
        if (at < 0) return settled(() => original.apply(this, args));
        const signal = args[at].signal;
        const { handle, fire } = arm(signal.aborted, signal.aborted ? text(signal.reason) : '');
        args[at] = { ...args[at], signal: handle };
        const result = settled(() => original.apply(this, args), signal);
        if (!(result instanceof Promise)) return result;
        const onAbort = () => fire(text(signal.reason));
        signal.addEventListener('abort', onAbort, { once: true });
        return result.finally(() => signal.removeEventListener('abort', onAbort));
      } });
    }
  };
  for (const value of Object.values(exports)) {
    if (typeof value === 'function' && value.prototype) wrap(value.prototype);
  }
})";

  #[napi(module_exports)]
  pub(super) fn wrap_classes(env: Env, exports: Object<'_>) -> Result<()> {
    let arm = env.create_function_from_closure::<FnArgs<(bool, String)>, Object<'_>, _>("arm", |ctx| {
      let reason: String = ctx.get(1)?;
      let signal = if ctx.get::<bool>(0)? {
        AbortSignal::refused(reason)
      } else {
        AbortSignal::new()
      };
      let mut armed = Object::new(ctx.env)?;
      armed.set("handle", External::new(signal.clone()))?;
      // The call under way borrows the handle until it settles, so aborting it cannot go
      // through the handle.
      let fire = ctx
        .env
        .create_function_from_closure::<FnArgs<(String,)>, (), _>("fire", move |ctx| {
          signal.abort(ctx.get::<String>(0)?);
          Ok(())
        })?;
      armed.set("fire", fire)?;
      Ok(armed)
    })?;
    let classes: Vec<Unknown<'_>> = ["Page", "BrowserContext"]
      .into_iter()
      .map(|class| exports.get_named_property(class))
      .collect::<Result<_>>()?;
    let hear_errors: Function<'_, Vec<Unknown<'_>>, ()> = env.run_script(crate::emitter::ERROR_EVENT)?;
    hear_errors.call(classes)?;
    let wrap: Function<'_, FnArgs<(Arm<'_>, Object<'_>)>, ()> = env.run_script(WRAP_CLASSES)?;
    wrap.call((arm, exports).into())
  }
}
