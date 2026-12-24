//! Bridge from core [`FerriError`] to `napi::Error`.
//!
//! napi-rs's `Status` enum is closed (no `Custom` variant), so an error
//! cannot say what it is but in its message, which starts with
//! `"<ErrorName>: "` where Playwright has a class. The class wrapper in
//! [`crate::abort`] turns that into `error.name === 'TimeoutError'` and a
//! message without the prefix.
//!
//! Unnamed variants (`Backend`, `Io`, etc.) surface as a plain `Error`,
//! as Playwright's own do.
//!
//! The orphan rule prevents `impl From<FerriError> for napi::Error` in this
//! crate, so we expose [`to_napi`] plus the [`IntoNapi`] extension trait.

use ferridriver::FerriError;

#[must_use]
#[expect(
  clippy::needless_pass_by_value,
  reason = "the `map_err` adapter every binding passes, and `map_err` hands the error over by value"
)]
pub(crate) fn to_napi(err: FerriError) -> napi::Error {
  napi::Error::from_reason(err.display_named())
}

/// Extension trait to convert `Result<T, FerriError>` into `napi::Result<T>`
/// with one call at NAPI boundaries.
pub(crate) trait IntoNapi<T> {
  fn into_napi(self) -> napi::Result<T>;
}

impl<T> IntoNapi<T> for Result<T, FerriError> {
  fn into_napi(self) -> napi::Result<T> {
    self.map_err(to_napi)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn timeout_message_carries_typed_prefix() {
    let core = FerriError::timeout("navigating", 30_000);
    let napi = to_napi(core);
    assert_eq!(napi.reason, "TimeoutError: Timeout 30000ms exceeded while navigating");
  }

  #[test]
  fn target_closed_message_carries_typed_prefix() {
    let core = FerriError::target_closed(Some("browser crashed".into()));
    let napi = to_napi(core);
    assert_eq!(
      napi.reason,
      "TargetClosedError: Target page, context or browser has been closed: browser crashed"
    );
  }

  #[test]
  fn strict_mode_violation_reported_without_prefix() {
    let core = FerriError::strict("button.primary", 3);
    let napi = to_napi(core);
    assert_eq!(
      napi.reason,
      r#"strict mode violation: selector "button.primary" resolved to 3 elements"#
    );
  }

  #[test]
  fn unnamed_variants_have_no_prefix() {
    let core = FerriError::Backend("launch failed".into());
    let napi = to_napi(core);
    assert_eq!(napi.reason, "backend error: launch failed");
  }

  #[test]
  fn into_napi_extension_trait_maps_err() {
    let r: Result<(), FerriError> = Err(FerriError::timeout_plain(1_000));
    let err = r.into_napi().unwrap_err();
    assert_eq!(err.reason, "TimeoutError: Timeout 1000ms exceeded");
  }

  #[test]
  fn into_napi_ok_passes_through() {
    let r: Result<u32, FerriError> = Ok(42);
    assert_eq!(r.into_napi().unwrap(), 42);
  }
}
