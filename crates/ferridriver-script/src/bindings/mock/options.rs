//! Parses the options of `routeMock` and `verify`.

use std::path::PathBuf;

use ferridriver::mock::{Expected, HarLoadOptions, MockNotFound, UrlMatchingMode};
use rquickjs::{Ctx, Value};

use crate::bindings::convert::{readable, throw_named};

pub(super) fn parse_opt_readable_path<'js>(
  ctx: &Ctx<'js>,
  obj: &rquickjs::Object<'js>,
  key: &str,
) -> rquickjs::Result<Option<PathBuf>> {
  let val: Value<'js> = obj.get(key)?;
  if val.is_undefined() || val.is_null() {
    return Ok(None);
  }
  let Some(s) = val.as_string() else {
    return Err(throw_named(
      ctx,
      "TypeError",
      format!("routeMock options.{key} must be a string"),
    ));
  };
  let path = PathBuf::from(s.to_string()?);
  readable(ctx, &path)?;
  Ok(Some(path))
}

pub(super) fn parse_opt_readable_paths<'js>(
  ctx: &Ctx<'js>,
  obj: &rquickjs::Object<'js>,
  key: &str,
) -> rquickjs::Result<Vec<PathBuf>> {
  let val: Value<'js> = obj.get(key)?;
  if val.is_undefined() || val.is_null() {
    return Ok(Vec::new());
  }
  let Some(arr) = val.as_array() else {
    return Err(throw_named(
      ctx,
      "TypeError",
      format!("routeMock options.{key} must be an array of strings"),
    ));
  };
  let mut paths = Vec::with_capacity(arr.len());
  for item in arr.iter::<Value<'js>>() {
    let item = item?;
    let Some(s) = item.as_string() else {
      return Err(throw_named(
        ctx,
        "TypeError",
        format!("routeMock options.{key} entries must be strings"),
      ));
    };
    let path = PathBuf::from(s.to_string()?);
    readable(ctx, &path)?;
    paths.push(path);
  }
  Ok(paths)
}

pub(super) fn parse_har_load_options<'js>(ctx: &Ctx<'js>, value: &Value<'js>) -> rquickjs::Result<HarLoadOptions> {
  if value.is_array() {
    return Err(throw_named(
      ctx,
      "TypeError",
      "routeMock options.harOptions must be a plain object",
    ));
  }
  let Some(obj) = value.as_object() else {
    return Err(throw_named(
      ctx,
      "TypeError",
      "routeMock options.harOptions must be an object",
    ));
  };

  let mut opts = HarLoadOptions::default();

  let latency_val: Value<'js> = obj.get("preserveLatency")?;
  if !latency_val.is_undefined() && !latency_val.is_null() {
    let Some(preserve) = latency_val.as_bool() else {
      return Err(throw_named(
        ctx,
        "TypeError",
        "harOptions.preserveLatency must be a boolean",
      ));
    };
    opts.preserve_latency = preserve;
  }

  let matching_val: Value<'js> = obj.get("urlMatching")?;
  if !matching_val.is_undefined() && !matching_val.is_null() {
    let Some(s) = matching_val.as_string() else {
      return Err(throw_named(
        ctx,
        "TypeError",
        "harOptions.urlMatching must be 'exact', 'hostScoped', or 'pathOnly'",
      ));
    };
    let mode = s.to_string()?;
    opts.url_matching = Some(match mode.as_str() {
      "exact" | "fullOrigin" | "full_origin" => UrlMatchingMode::FullOrigin,
      "hostScoped" | "host_scoped" => UrlMatchingMode::HostScoped,
      "pathOnly" | "path_only" => UrlMatchingMode::PathOnly,
      other => {
        return Err(throw_named(
          ctx,
          "TypeError",
          format!("invalid harOptions.urlMatching '{other}': expected 'exact', 'hostScoped', or 'pathOnly'"),
        ));
      },
    });
  }

  Ok(opts)
}

pub(super) fn parse_not_found<'js>(ctx: &Ctx<'js>, value: &Value<'js>) -> rquickjs::Result<MockNotFound> {
  if let Some(s) = value.as_string() {
    let text = s.to_string()?;
    return match text.as_str() {
      "continue" => Ok(MockNotFound::Continue),
      "abort" => Ok(MockNotFound::abort()),
      other => Err(throw_named(
        ctx,
        "TypeError",
        format!("invalid notFound option '{other}': expected 'continue', 'abort', or {{ status, body? }}"),
      )),
    };
  }
  if let Some(obj) = value.as_object() {
    if let Some(status) = obj.get::<_, Option<i32>>("status")? {
      let body = obj.get::<_, Option<String>>("body")?;
      return Ok(MockNotFound::Status { status, body });
    }
    if let Some(mode) = obj.get::<_, Option<String>>("mode")? {
      return match mode.as_str() {
        "continue" => Ok(MockNotFound::Continue),
        "abort" => Ok(MockNotFound::Abort {
          reason: obj.get::<_, Option<String>>("reason")?,
        }),
        "status" => {
          let status = obj.get::<_, Option<i32>>("status")?.unwrap_or(404);
          let body = obj.get::<_, Option<String>>("body")?;
          Ok(MockNotFound::Status { status, body })
        },
        other => Err(throw_named(
          ctx,
          "TypeError",
          format!("invalid notFound.mode '{other}': expected 'continue', 'abort', or 'status'"),
        )),
      };
    }
    if let Some(reason) = obj.get::<_, Option<String>>("abort")? {
      return Ok(MockNotFound::abort_with(reason));
    }
  }
  Err(throw_named(
    ctx,
    "TypeError",
    "notFound must be 'continue', 'abort', or { status: number, body?: string }",
  ))
}

pub(super) fn parse_expected<'js>(ctx: &Ctx<'js>, value: Option<Value<'js>>) -> rquickjs::Result<Expected> {
  let Some(value) = value.filter(|v| !v.is_undefined() && !v.is_null()) else {
    return Ok(Expected::AtLeast(1));
  };
  if let Some(n) = value.as_number() {
    return Ok(Expected::Exactly(checked_u64(ctx, n, "expected")?));
  }
  if let Some(s) = value.as_string() {
    let text = s.to_string()?;
    return match text.as_str() {
      "never" => Ok(Expected::Never),
      "once" => Ok(Expected::Exactly(1)),
      "called" => Ok(Expected::AtLeast(1)),
      other => Err(throw_named(
        ctx,
        "TypeError",
        format!("invalid verify expected '{other}': expected a number, 'never', 'once', 'called', or object"),
      )),
    };
  }
  if let Some(obj) = value.as_object() {
    if obj.get::<_, Option<bool>>("never")?.unwrap_or(false) {
      return Ok(Expected::Never);
    }
    if let Some(n) = obj.get::<_, Option<f64>>("exactly")? {
      return Ok(Expected::Exactly(checked_u64(ctx, n, "expected.exactly")?));
    }
    if let Some(n) = obj
      .get::<_, Option<f64>>("atLeast")?
      .or(obj.get::<_, Option<f64>>("at_least")?)
    {
      return Ok(Expected::AtLeast(checked_u64(ctx, n, "expected.atLeast")?));
    }
    if let Some(n) = obj
      .get::<_, Option<f64>>("atMost")?
      .or(obj.get::<_, Option<f64>>("at_most")?)
    {
      return Ok(Expected::AtMost(checked_u64(ctx, n, "expected.atMost")?));
    }
  }
  Err(throw_named(
    ctx,
    "TypeError",
    "verify expected must be a number, 'never' | 'once' | 'called', or { exactly | atLeast | atMost | never }",
  ))
}

#[expect(
  clippy::cast_possible_truncation,
  clippy::cast_sign_loss,
  reason = "validated finite non-negative integer before cast"
)]
fn checked_u64(ctx: &Ctx<'_>, n: f64, label: &str) -> rquickjs::Result<u64> {
  if !n.is_finite() || n < 0.0 || n.fract() != 0.0 {
    return Err(throw_named(
      ctx,
      "TypeError",
      format!("{label} must be a non-negative integer"),
    ));
  }
  Ok(n as u64)
}
