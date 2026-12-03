//! Canonical `ferridriver` host object.
//!
//! Existing globals (`page`, `Given`, `tools`, ...) stay for
//! compatibility, but new API surface should also hang off this object
//! so scripts have one stable namespace and the virtual `"ferridriver"`
//! module can simply re-export it.

use rquickjs::{Ctx, Object, Value};

/// Get or create `globalThis.ferridriver`.
///
/// # Errors
///
/// When the engine fails to create the object or set the global.
pub fn ensure_ferridriver<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<Object<'js>> {
  let g = ctx.globals();
  if let Ok(fd) = g.get::<_, Object<'js>>("ferridriver") {
    return Ok(fd);
  }
  let fd = Object::new(ctx.clone())?;
  g.set("ferridriver", fd.clone())?;
  Ok(fd)
}

/// Install/update `ferridriver.host`.
///
/// # Errors
///
/// When `globalThis.ferridriver` cannot be created or written.
pub fn install_host(ctx: &Ctx<'_>, host: &str) -> rquickjs::Result<()> {
  ensure_ferridriver(ctx)?.set("host", host)
}

/// Copy a global binding onto `ferridriver.<name>` if the global exists.
///
/// # Errors
///
/// When `globalThis.ferridriver` cannot be created or written.
pub fn mirror_global(ctx: &Ctx<'_>, name: &str) -> rquickjs::Result<()> {
  let g = ctx.globals();
  if let Ok(v) = g.get::<_, Value<'_>>(name) {
    ensure_ferridriver(ctx)?.set(name, v)?;
  }
  Ok(())
}

/// Set `ferridriver.<name> = value`.
///
/// # Errors
///
/// When `value` cannot be converted, or `globalThis.ferridriver` cannot be
/// created or written.
pub fn set<'js, V>(ctx: &Ctx<'js>, name: &str, value: V) -> rquickjs::Result<()>
where
  V: rquickjs::IntoJs<'js>,
{
  ensure_ferridriver(ctx)?.set(name, value)
}

#[derive(serde::Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct TotpOptions {
  digits: Option<u32>,
  period: Option<u64>,
  algorithm: Option<String>,
  /// Unix seconds; now when absent.
  timestamp: Option<u64>,
}

/// `ferridriver.totp(secret, options?)`: the current code for a base32
/// secret or an `otpauth://totp/` link.
fn totp<'js>(
  #[expect(
    clippy::needless_pass_by_value,
    reason = "rquickjs hands a native function its `Ctx` by value"
  )]
  ctx: Ctx<'js>,
  #[expect(
    clippy::needless_pass_by_value,
    reason = "rquickjs extracts a native function's JS arguments by value"
  )]
  secret: String,
  options: rquickjs::function::Opt<Value<'js>>,
) -> rquickjs::Result<String> {
  let options: TotpOptions = match options.0 {
    Some(value) if !value.is_undefined() && !value.is_null() => crate::bindings::convert::serde_from_js(&ctx, value)?,
    _ => TotpOptions::default(),
  };
  let throw = |e: ferridriver::error::FerriError| crate::bindings::convert::ferri_throw(&ctx, &e);
  let mut totp = ferridriver::totp::Totp::parse(&secret).map_err(throw)?;
  if let Some(digits) = options.digits {
    totp.digits = digits;
  }
  if let Some(period) = options.period {
    totp.period = period;
  }
  if let Some(algorithm) = &options.algorithm {
    totp.algorithm = ferridriver::totp::Algorithm::parse(algorithm).map_err(throw)?;
  }
  match options.timestamp {
    Some(at) => totp.code_at(at),
    None => totp.code(),
  }
  .map_err(throw)
}

/// Install `ferridriver.totp`.
///
/// # Errors
///
/// When the function cannot be created or `globalThis.ferridriver` written.
pub fn install_totp(ctx: &Ctx<'_>) -> rquickjs::Result<()> {
  set(ctx, "totp", rquickjs::Function::new(ctx.clone(), totp)?)
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct JsAnalyzeTraceOptions {
  preset: Option<String>,
  coverage: Option<ferridriver::ferridriver_perf::CoverageData>,
}

/// `analyzeTrace(trace, options?)`: analyse a Chrome performance trace
/// (JSON string, `Uint8Array`/`ArrayBuffer`, event array from
/// `page.stopTracing()`, or `{ traceEvents }`) into a `PerformanceReport`.
fn analyze_trace<'js>(
  #[expect(
    clippy::needless_pass_by_value,
    reason = "rquickjs hands a native function its `Ctx` by value"
  )]
  ctx: Ctx<'js>,
  trace: Value<'js>,
  options: rquickjs::function::Opt<Value<'js>>,
) -> rquickjs::Result<Value<'js>> {
  let parsed_opts: JsAnalyzeTraceOptions = match options.0 {
    Some(value) if !value.is_undefined() && !value.is_null() => crate::bindings::convert::serde_from_js(&ctx, value)?,
    _ => JsAnalyzeTraceOptions::default(),
  };
  let preset =
    crate::bindings::page::options::parse_scoring_preset(&ctx, parsed_opts.preset.as_deref(), "analyzeTrace options")?;
  let analyze_opts = ferridriver::ferridriver_perf::AnalyzeOptions {
    preset,
    coverage: parsed_opts.coverage.as_ref(),
    ..Default::default()
  };

  let report = if let Some(text) = trace.as_string() {
    let raw = text.to_string()?;
    ferridriver::ferridriver_perf::analyze_json_with_options(raw.as_bytes(), &analyze_opts).map_err(|e| {
      crate::bindings::convert::ferri_throw(
        &ctx,
        &ferridriver::FerriError::invalid_argument("trace", format!("failed to analyze performance trace: {e}")),
      )
    })?
  } else if let Ok(typed) = rquickjs::TypedArray::<u8>::from_value(trace.clone()) {
    let bytes = crate::bindings::convert::typed_array_bytes(&typed)
      .ok_or_else(|| crate::bindings::convert::type_error(&ctx, "analyzeTrace: detached Uint8Array buffer"))?;
    ferridriver::ferridriver_perf::analyze_json_with_options(&bytes, &analyze_opts).map_err(|e| {
      crate::bindings::convert::ferri_throw(
        &ctx,
        &ferridriver::FerriError::invalid_argument("trace", format!("failed to analyze performance trace: {e}")),
      )
    })?
  } else if let Some(buf) = rquickjs::ArrayBuffer::from_value(trace.clone()) {
    let bytes = crate::bindings::convert::array_buffer_bytes(&buf, 0, usize::MAX)
      .ok_or_else(|| crate::bindings::convert::type_error(&ctx, "analyzeTrace: detached ArrayBuffer"))?;
    ferridriver::ferridriver_perf::analyze_json_with_options(&bytes, &analyze_opts).map_err(|e| {
      crate::bindings::convert::ferri_throw(
        &ctx,
        &ferridriver::FerriError::invalid_argument("trace", format!("failed to analyze performance trace: {e}")),
      )
    })?
  } else {
    let json_val: serde_json::Value = crate::bindings::convert::serde_from_js(&ctx, trace)?;
    match json_val {
      serde_json::Value::Array(events) => {
        ferridriver::ferridriver_perf::analyze_values_with_options(&events, &analyze_opts)
      },
      serde_json::Value::Object(mut map) => {
        if let Some(serde_json::Value::Array(events)) = map.remove("traceEvents") {
          ferridriver::ferridriver_perf::analyze_values_with_options(&events, &analyze_opts)
        } else {
          return Err(crate::bindings::convert::type_error(
            &ctx,
            "analyzeTrace: expected a trace JSON string, Uint8Array, ArrayBuffer, event array, or { traceEvents } object",
          ));
        }
      },
      _ => {
        return Err(crate::bindings::convert::type_error(
          &ctx,
          "analyzeTrace: expected a trace JSON string, Uint8Array, ArrayBuffer, event array, or { traceEvents } object",
        ));
      },
    }
  };

  let js_report = crate::bindings::page::capture::JsPerformanceReport::from(&report);
  crate::bindings::convert::serde_to_js(&ctx, &js_report)
}

/// Install `analyzeTrace` on both `globalThis` and `ferridriver.analyzeTrace`.
///
/// # Errors
///
/// When the function cannot be created or installed on the globals.
pub fn install_analyze_trace(ctx: &Ctx<'_>) -> rquickjs::Result<()> {
  let func = rquickjs::Function::new(ctx.clone(), analyze_trace)?;
  ctx.globals().set("analyzeTrace", func.clone())?;
  set(ctx, "analyzeTrace", func)
}

#[cfg(test)]
mod tests {
  use super::*;

  const SAMPLE_TRACE_JSON: &str = r#"[
    {"name":"thread_name","ph":"M","ts":0,"pid":1,"tid":1,"args":{"name":"CrRendererMain"}},
    {"name":"TracingStartedInBrowser","ph":"I","ts":1000,"pid":1,"tid":1,
     "args":{"data":{"frames":[{"frame":"F1","url":"about:blank","isInPrimaryMainFrame":true,"isOutermostMainFrame":true}]}}},
    {"name":"navigationStart","ph":"I","ts":2000,"pid":1,"tid":1,
     "args":{"frame":"F1","data":{"navigationId":"N1","documentLoaderURL":"https://site.example/","frame":"F1"}}},
    {"name":"ResourceSendRequest","ph":"I","ts":3000,"pid":1,"tid":1,
     "args":{"data":{"requestId":"1","url":"https://site.example/","requestMethod":"GET","priority":"VeryHigh",
                     "frame":"F1","renderBlocking":"blocking","resourceType":"Document"}}},
    {"name":"ResourceReceiveResponse","ph":"I","ts":13000,"pid":1,"tid":1,
     "args":{"data":{"requestId":"1","statusCode":200,"mimeType":"text/html","protocol":"h2","encodedDataLength":2000,
                     "timing":{"requestTime":0.003,"sendStart":0.0,"sendEnd":1.0,"receiveHeadersStart":41.0,"receiveHeadersEnd":45.0}}}},
    {"name":"ResourceFinish","ph":"I","ts":60000,"pid":1,"tid":1,
     "args":{"data":{"requestId":"1","finishTime":0.060,"encodedDataLength":2000,"decodedBodyLength":2000,"didFail":false}}},
    {"name":"firstContentfulPaint","ph":"I","ts":102000,"pid":1,"tid":1,"args":{"frame":"F1","data":{"frame":"F1"}}},
    {"name":"largestContentfulPaint::Candidate","ph":"I","ts":202000,"pid":1,"tid":1,
     "args":{"frame":"F1","data":{"frame":"F1","type":"text","size":5000}}},
    {"name":"RunTask","ph":"X","ts":110000,"dur":120000,"pid":1,"tid":1,"args":{}},
    {"name":"EvaluateScript","ph":"X","ts":112000,"dur":110000,"pid":1,"tid":1,
     "args":{"data":{"url":"https://site.example/app.js"}}},
    {"name":"MarkLoad","ph":"I","ts":252000,"pid":1,"tid":1,"args":{"data":{"frame":"F1"}}}
  ]"#;

  #[test]
  fn analyze_trace_accepts_string_bytes_array_and_wrapper_object() {
    let rt = rquickjs::Runtime::new().expect("runtime");
    let ctx = rquickjs::Context::full(&rt).expect("context");
    ctx.with(|ctx| {
      install_analyze_trace(&ctx).expect("install analyzeTrace");
      ctx
        .globals()
        .set("TRACE_JSON", SAMPLE_TRACE_JSON)
        .expect("set TRACE_JSON");

      let ok: bool = ctx
        .eval(
          r"
          const fromStr = analyzeTrace(TRACE_JSON, { preset: 'desktop' });
          if (fromStr.url !== 'https://site.example/') throw new Error('bad url: ' + fromStr.url);
          if (typeof fromStr.durationMs !== 'number') throw new Error('expected camelCase durationMs');
          if (typeof fromStr.eventCount !== 'number') throw new Error('expected camelCase eventCount');
          if (fromStr.metrics.firstContentfulPaint !== 100) throw new Error('bad FCP');
          if (fromStr.metrics.largestContentfulPaint !== 200) throw new Error('bad LCP');
          if (!fromStr.score || fromStr.score.preset !== 'desktop') throw new Error('bad score');
          if (!Array.isArray(fromStr.longTasks) || fromStr.longTasks.length !== 1) throw new Error('bad longTasks');
          if (!Array.isArray(fromStr.mainThreadBreakdown)) throw new Error('bad mainThreadBreakdown');
          if (!Array.isArray(fromStr.bootupTime)) throw new Error('bad bootupTime');

          const events = JSON.parse(TRACE_JSON);
          const fromArr = ferridriver.analyzeTrace(events);
          if (fromArr.metrics.largestContentfulPaint !== 200) throw new Error('bad array LCP');

          const fromObj = analyzeTrace({ traceEvents: events }, {
            coverage: {
              js: [{ url: 'https://site.example/app.js', totalBytes: 120000, usedBytes: 20000, unusedBytes: 100000 }],
            },
          });
          if (!fromObj.insights.some(i => i.key === 'UnusedJavaScript')) {
            throw new Error('expected UnusedJavaScript insight');
          }

          const bytes = new Uint8Array(Array.from(TRACE_JSON, c => c.charCodeAt(0)));
          const fromBytes = analyzeTrace(bytes);
          if (fromBytes.eventCount !== events.length) throw new Error('bad bytes eventCount');

          let threwInvalidPreset = false;
          try {
            analyzeTrace(events, { preset: 'tablet' });
          } catch (e) {
            threwInvalidPreset = e.name === 'TypeError';
          }
          if (!threwInvalidPreset) throw new Error('expected TypeError for invalid preset');
          true
          ",
        )
        .expect("eval analyzeTrace");
      assert!(ok);
    });
  }
}
