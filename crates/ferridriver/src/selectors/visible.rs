//! `locateOnlyVisible`: a locator's selector with `visible=true` where it
//! picks an element. Playwright ref: `client/locator.ts::restrictToVisible`.

use crate::error::Result;

const NESTED_ENGINES: &[&str] = &[
  "internal:has",
  "internal:has-not",
  "internal:and",
  "internal:or",
  "internal:chain",
  "left-of",
  "right-of",
  "above",
  "below",
  "near",
];

/// `selector`, finding only visible elements: the ones it ends at, and the
/// ones each `nth` counts. A clause that already says `visible` decides for
/// itself.
///
/// # Errors
///
/// Returns an error when a nested selector is not valid JSON.
pub(crate) fn only_visible(selector: &str) -> Result<String> {
  restrict(selector, true)
}

fn restrict(selector: &str, result: bool) -> Result<String> {
  let mut parts: Vec<String> = Vec::new();
  for part in super::parser::split_by_chain(selector) {
    if engine_of(part) == "nth" {
      add_visible(&mut parts);
    }
    parts.push(restrict_nested(part)?);
  }
  if result {
    add_visible(&mut parts);
  }
  Ok(parts.join(" >> "))
}

fn engine_of(part: &str) -> &str {
  let part = part.trim().trim_start_matches('*');
  part.split_once('=').map_or("", |(engine, _)| engine.trim())
}

fn add_visible(parts: &mut Vec<String>) {
  let last = parts
    .iter()
    .map(|part| engine_of(part))
    .rfind(|engine| !matches!(*engine, "internal:describe" | "nth"));
  if last.is_some_and(|engine| engine != "visible") {
    parts.push("visible=true".to_string());
  }
}

/// A part whose body is a selector, quoted as JSON and for the layout engines
/// followed by a distance, has its own `nth` clauses restricted.
fn restrict_nested(part: &str) -> Result<String> {
  let part = part.trim();
  let engine = engine_of(part);
  if !NESTED_ENGINES.contains(&engine) {
    return Ok(part.to_string());
  }
  let Some((head, body)) = part.split_once('=') else {
    return Ok(part.to_string());
  };
  let mut values = serde_json::Deserializer::from_str(body).into_iter::<String>();
  let Some(inner) = values.next().transpose()? else {
    return Ok(part.to_string());
  };
  let rest = body.get(values.byte_offset()..).unwrap_or_default();
  Ok(format!(
    "{head}={}{rest}",
    serde_json::to_string(&restrict(&inner, false)?)?
  ))
}

#[cfg(test)]
mod tests {
  use super::only_visible;

  #[test]
  fn the_result_and_every_nth_are_visible() {
    for (written, queried) in [
      ("div", "div >> visible=true"),
      ("div >> nth=0", "div >> visible=true >> nth=0"),
      (
        "ul >> li >> nth=1 >> a",
        "ul >> li >> visible=true >> nth=1 >> a >> visible=true",
      ),
      ("div >> visible=false", "div >> visible=false"),
      ("div >> visible=false >> nth=0", "div >> visible=false >> nth=0"),
      (
        r#"div >> internal:describe="Row""#,
        r#"div >> internal:describe="Row" >> visible=true"#,
      ),
      (r#"text="a >> b""#, r#"text="a >> b" >> visible=true"#),
    ] {
      assert_eq!(only_visible(written).expect(written), queried);
    }
  }

  #[test]
  fn a_nested_selector_restricts_only_what_it_counts() {
    assert_eq!(
      only_visible(r#"li >> internal:has="b""#).expect("valid"),
      r#"li >> internal:has="b" >> visible=true"#
    );
    assert_eq!(
      only_visible(r#"li >> internal:has="b >> nth=0""#).expect("valid"),
      r#"li >> internal:has="b >> visible=true >> nth=0" >> visible=true"#
    );
    assert_eq!(
      only_visible(r#"li >> near="b >> nth=0", 40"#).expect("valid"),
      r#"li >> near="b >> visible=true >> nth=0", 40 >> visible=true"#
    );
  }
}
