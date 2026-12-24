//! What a step attaches, logs and links to.

use rquickjs::{ArrayBuffer, Ctx, Function, Object, TypedArray, Value};

use super::registrars::ctx_of;
use crate::bindings::convert::serde_from_js;
use crate::bindings::registry::{ScriptAttachment, throw_script_error, with_registry};
use crate::error::ScriptError;

fn value_bytes(v: &Value<'_>) -> Option<Vec<u8>> {
  if let Ok(ta) = TypedArray::<u8>::from_value(v.clone())
    && let Some(b) = crate::bindings::convert::typed_array_bytes(&ta)
  {
    return Some(b);
  }
  if let Some(obj) = v.as_object()
    && let Some(buf) = ArrayBuffer::from_object(obj.clone())
    && let Some(b) = crate::bindings::convert::array_buffer_bytes(&buf, 0, usize::MAX)
  {
    return Some(b);
  }
  None
}

fn resolved_promise<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<Value<'js>> {
  let promise_ctor: Object<'js> = ctx.globals().get("Promise")?;
  let resolve: Function<'js> = promise_ctor.get("resolve")?;
  resolve.call((rquickjs::function::This(promise_ctor),))
}

/// `this.attach(data, mediaTypeOrOptions?)` / `this.log(...)` adapter. Mirrors
/// cucumber-js: a string attaches as `text/plain` (override via `mediaType` or
/// `{ mediaType, fileName }`), a `Uint8Array`/`ArrayBuffer` as
/// `application/octet-stream`, anything else JSON-encoded as
/// `application/json`. `log` joins its args as `text/x.cucumber.log+plain`.
/// Queues synchronously so callers that do not `await this.attach(...)` still
/// record the attachment, and returns a resolved `Promise<void>` for `attach`.
pub(super) fn register_attachment<'js>(
  ctx: &Ctx<'js>,
  args: &[Value<'js>],
  is_log: bool,
) -> rquickjs::Result<Value<'js>> {
  let (media_arg, file_name): (Option<String>, Option<String>) = if is_log {
    (None, None)
  } else if let Some(opt_val) = args.get(1) {
    if let Some(s) = opt_val.as_string() {
      (s.to_string().ok(), None)
    } else if let Some(o) = opt_val.as_object() {
      let media = o
        .get::<_, Value<'_>>("mediaType")
        .ok()
        .and_then(|v| v.as_string().and_then(|s| s.to_string().ok()));
      let file_name = o
        .get::<_, Value<'_>>("fileName")
        .ok()
        .and_then(|v| v.as_string().and_then(|s| s.to_string().ok()));
      (media, file_name)
    } else {
      (None, None)
    }
  } else {
    (None, None)
  };

  let (bytes, media): (Vec<u8>, String) = if is_log {
    let text = args
      .iter()
      .map(|v| {
        v.as_string()
          .and_then(|s| s.to_string().ok())
          .unwrap_or_else(|| serde_from_js::<serde_json::Value>(ctx, v.clone()).map_or_default(|j| j.to_string()))
      })
      .collect::<Vec<_>>()
      .join(" ");
    (text.into_bytes(), "text/x.cucumber.log+plain".to_string())
  } else {
    let data = args
      .first()
      .cloned()
      .unwrap_or_else(|| Value::new_undefined(ctx.clone()));
    if let Some(s) = data.as_string() {
      let s = s
        .to_string()
        .map_err(|e| throw_script_error(ctx, &ScriptError::internal(e.to_string())))?;
      (s.into_bytes(), media_arg.unwrap_or_else(|| "text/plain".to_string()))
    } else if let Some(b) = value_bytes(&data) {
      (b, media_arg.unwrap_or_else(|| "application/octet-stream".to_string()))
    } else {
      let j: serde_json::Value =
        serde_from_js(ctx, data).map_err(|e| throw_script_error(ctx, &ScriptError::internal(e.to_string())))?;
      (
        serde_json::to_vec(&j).unwrap_or_default(),
        media_arg.unwrap_or_else(|| "application/json".to_string()),
      )
    }
  };

  with_registry(ctx, |reg| {
    reg.attachments.push(ScriptAttachment {
      media_type: media,
      bytes,
      file_name,
    });
  })
  .map_err(|e| throw_script_error(ctx, &e))?;

  if is_log {
    Ok(Value::new_undefined(ctx.clone()))
  } else {
    resolved_promise(ctx)
  }
}

/// `this.link(url, title?)` — cucumber-js URI-list attachment (`text/uri-list`).
pub(super) fn register_link(args: &[Value<'_>]) -> rquickjs::Result<()> {
  let ctx = ctx_of(args)?;
  let url = args
    .first()
    .and_then(Value::as_string)
    .ok_or_else(|| throw_script_error(&ctx, &ScriptError::internal("link() requires a URL string".to_string())))?
    .to_string()
    .map_err(|e| throw_script_error(&ctx, &ScriptError::internal(e.to_string())))?;
  let title = args.get(1).and_then(Value::as_string).and_then(|s| s.to_string().ok());
  with_registry(&ctx, |reg| {
    reg.attachments.push(ScriptAttachment {
      media_type: "text/uri-list".to_string(),
      bytes: url.into_bytes(),
      file_name: title,
    });
  })
  .map_err(|e| throw_script_error(&ctx, &e))
}

/// Drain the scenario's queued attachments (and clear the queue). The
/// BDD layer calls this after each scenario and forwards them into the
/// test result so the reporters surface them.
///
/// # Errors
///
/// When the VM has shut down or the BDD registry is not installed in it.
pub async fn drain_attachments(vm: &ferrijs::VmHandle) -> Result<Vec<ScriptAttachment>, ScriptError> {
  crate::vm_with!(vm => |ctx| {
    with_registry(&ctx, |reg| std::mem::take(&mut reg.attachments))
  })
  .await?
}
