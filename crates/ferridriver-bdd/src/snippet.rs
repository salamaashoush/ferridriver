//! Generate step definition skeletons for undefined Gherkin steps.
//!
//! When a scenario contains steps that have no matching step definition,
//! this module can produce a Rust function skeleton that the user can
//! copy-paste into their step definition file and fill in.

/// Target syntax style for generated undefined-step snippets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SnippetStyle {
  /// Rust proc-macro step (`#[given("...")] async fn ...`).
  #[default]
  Rust,
  /// Cucumber-js TypeScript step (`Given('...', async function (arg0: number) { return 'pending'; });`).
  TypeScript,
  /// `playwright-bdd` TypeScript step (`Given('...', async ({ page }, arg0: number) => { ... });`).
  PlaywrightBdd,
}

/// Generate a Rust step definition skeleton for an undefined Gherkin step.
///
/// # Arguments
///
/// * `keyword` - The Gherkin keyword (`Given`, `When`, `Then`, `And`, `But`, `*`).
/// * `text` - The step text (excluding the keyword), e.g. `I have 3 "apples" in my cart`.
/// * `has_table` - Whether the step has a `DataTable` argument.
/// * `has_docstring` - Whether the step has a `DocString` argument.
///
/// # Returns
///
/// A complete Rust function skeleton with `todo!()` body.
#[must_use]
pub fn generate_snippet(keyword: &str, text: &str, has_table: bool, has_docstring: bool) -> String {
  let (expression, params) = analyze_step_text(text);
  let fn_name = to_snake_case_fn_name(&expression);
  let attr = keyword_to_attribute(keyword);
  format_rust_snippet(attr, &expression, &fn_name, &params, has_table, has_docstring)
}

/// Generate a step definition skeleton in the requested [`SnippetStyle`],
/// resolving `And` / `But` / `*` from `prev_keyword` (defaulting to `Given`).
#[must_use]
pub fn generate_snippet_for_style(
  keyword: &str,
  prev_keyword: Option<&str>,
  step_text: &str,
  has_table: bool,
  has_docstring: bool,
  style: SnippetStyle,
) -> String {
  let (expression, params) = analyze_step_text(step_text);
  let resolved = resolve_keyword(keyword, prev_keyword);

  match style {
    SnippetStyle::Rust => {
      let fn_name = to_snake_case_fn_name(&expression);
      let attr = match resolved {
        "When" => "when",
        "Then" => "then",
        _ => "given",
      };
      format_rust_snippet(attr, &expression, &fn_name, &params, has_table, has_docstring)
    },
    SnippetStyle::TypeScript => {
      let arglist = format_ts_params(&params, has_table, has_docstring);
      let escaped = escape_single_quoted_js(&expression);
      format!("{resolved}('{escaped}', async function ({arglist}) {{\n  return 'pending';\n}});")
    },
    SnippetStyle::PlaywrightBdd => {
      let extra = format_ts_params(&params, has_table, has_docstring);
      let arglist = if extra.is_empty() {
        "{ page }".to_string()
      } else {
        format!("{{ page }}, {extra}")
      };
      let escaped = escape_single_quoted_js(&expression);
      format!("{resolved}('{escaped}', async ({arglist}) => {{\n  // TODO: implement step\n}});")
    },
  }
}

fn format_rust_snippet(
  attr: &str,
  expression: &str,
  fn_name: &str,
  params: &[&'static str],
  has_table: bool,
  has_docstring: bool,
) -> String {
  let mut all_params = vec!["world: &mut BrowserWorld".to_string()];
  for (i, param_type) in params.iter().enumerate() {
    all_params.push(format!("arg{i}: {param_type}"));
  }
  if has_table {
    all_params.push("table: Option<&DataTable>".to_string());
  }
  if has_docstring {
    all_params.push("docstring: Option<&str>".to_string());
  }
  let params_str = all_params.join(", ");
  let rust_expr = escape_rust_string_literal(expression);

  format!("#[{attr}(\"{rust_expr}\")]\nasync fn {fn_name}({params_str}) {{\n  todo!(\"implement step\")\n}}")
}

fn format_ts_params(params: &[&'static str], has_table: bool, has_docstring: bool) -> String {
  let mut args: Vec<String> = params
    .iter()
    .enumerate()
    .map(|(i, ty)| {
      let ts_ty = match *ty {
        "i64" | "f64" => "number",
        _ => "string",
      };
      format!("arg{i}: {ts_ty}")
    })
    .collect();
  if has_table {
    args.push("dataTable: DataTable".to_string());
  }
  if has_docstring {
    args.push("docString: string".to_string());
  }
  args.join(", ")
}

fn resolve_keyword(keyword: &str, prev_keyword: Option<&str>) -> &'static str {
  match keyword.trim() {
    "Given" => "Given",
    "When" => "When",
    "Then" => "Then",
    _ => match prev_keyword.map(str::trim) {
      Some("When") => "When",
      Some("Then") => "Then",
      _ => "Given",
    },
  }
}

fn escape_rust_string_literal(s: &str) -> String {
  s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn escape_single_quoted_js(s: &str) -> String {
  s.replace('\\', "\\\\").replace('\'', "\\'")
}

/// Generate a cucumber-js-shaped JS step-definition snippet for an
/// undefined step, so JS step authors get a copy-pasteable stub (the
/// Rust skeleton is useless to them). Mirrors `@cucumber/cucumber`'s
/// default snippet: `Given('expr', async function (a0, ...) { return
/// 'pending'; })`.
#[must_use]
pub fn generate_js_snippet(keyword: &str, text: &str, has_table: bool, has_docstring: bool) -> String {
  let (expression, params) = analyze_step_text(text);
  let kw = resolve_keyword(keyword, None);
  let mut args: Vec<String> = (0..params.len()).map(|i| format!("arg{i}")).collect();
  if has_table {
    args.push("dataTable".to_string());
  }
  if has_docstring {
    args.push("docString".to_string());
  }
  let arglist = args.join(", ");
  let escaped = escape_single_quoted_js(&expression);
  format!(
    "{kw}('{escaped}', async function ({arglist}) {{\n  \
       // Write code here that turns the phrase above into concrete actions\n  \
       return 'pending';\n}});"
  )
}

/// Push a literal character into a Cucumber expression pattern, escaping
/// Cucumber expression metacharacters `(`, `)`, `/`, `{`, `}`, and `\`.
fn push_cucumber_literal(out: &mut String, ch: char) {
  if matches!(ch, '(' | ')' | '/' | '{' | '}' | '\\') {
    out.push('\\');
  }
  out.push(ch);
}

/// Analyze step text, replacing quoted strings, floats, and integers with
/// cucumber expression placeholders. Returns the expression pattern and a
/// list of Rust type strings for each placeholder.
fn analyze_step_text(text: &str) -> (String, Vec<&'static str>) {
  let mut params: Vec<&'static str> = Vec::new();
  let mut result = String::with_capacity(text.len());
  let chars: Vec<char> = text.chars().collect();
  let len = chars.len();
  let mut i = 0;

  while i < len {
    let ch = chars[i];

    // Detect quoted strings: "..." or '...'
    // Single-quoted strings must sit on non-alphanumeric boundaries so apostrophe
    // contractions like `don't` or `user's` are never misparsed as `{string}`.
    if ch == '"' || (ch == '\'' && (i == 0 || !chars[i - 1].is_alphanumeric())) {
      let quote = ch;
      let mut j = i + 1;
      let mut found_close = None;
      while j < len {
        if chars[j] == '\\' && j + 1 < len {
          j += 2;
          continue;
        }
        if chars[j] == quote {
          if quote == '\'' && j + 1 < len && chars[j + 1].is_alphanumeric() {
            // Apostrophe inside a contraction (e.g. `don't`) — keep scanning.
            j += 1;
            continue;
          }
          found_close = Some(j);
          break;
        }
        j += 1;
      }
      if let Some(close_idx) = found_close {
        result.push_str("{string}");
        params.push("String");
        i = close_idx + 1;
        continue;
      }
      push_cucumber_literal(&mut result, ch);
      i += 1;
      continue;
    }

    // Detect numbers: integers and floats.
    // A number can start with an optional minus sign, but only if it's at a word boundary.
    if is_number_start(&chars, i, len) {
      let start = i;
      if chars[i] == '-' {
        i += 1;
      }
      // Consume digits.
      let digit_start = i;
      while i < len && chars[i].is_ascii_digit() {
        i += 1;
      }
      if i > digit_start {
        // Check for decimal point (float).
        if i < len && chars[i] == '.' && i + 1 < len && chars[i + 1].is_ascii_digit() {
          i += 1; // skip '.'
          while i < len && chars[i].is_ascii_digit() {
            i += 1;
          }
          // Make sure the number ends at a word boundary.
          if i >= len || !chars[i].is_alphanumeric() {
            result.push_str("{float}");
            params.push("f64");
            continue;
          }
        } else if i >= len || !chars[i].is_alphanumeric() {
          // Pure integer — ends at word boundary.
          result.push_str("{int}");
          params.push("i64");
          continue;
        }
      }
      // Not a valid standalone number — rewind and emit as literal.
      i = start;
      push_cucumber_literal(&mut result, chars[i]);
      i += 1;
      continue;
    }

    push_cucumber_literal(&mut result, ch);
    i += 1;
  }

  (result, params)
}

/// Check if position `i` in `chars` could be the start of a standalone number.
/// A number starts with a digit, or a `-` followed by a digit, and must be
/// preceded by a word boundary (start of string or non-alphanumeric char).
fn is_number_start(chars: &[char], i: usize, len: usize) -> bool {
  // Must be preceded by a word boundary.
  if i > 0 && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '_') {
    return false;
  }

  if chars[i].is_ascii_digit() {
    return true;
  }

  if chars[i] == '-' && i + 1 < len && chars[i + 1].is_ascii_digit() {
    return true;
  }

  false
}

/// Convert an expression pattern into a `snake_case` function name.
/// - Replace placeholder tokens like `{int}`, `{string}`, `{float}` with their names.
/// - Replace non-alphanumeric characters with `_`.
/// - Deduplicate underscores.
/// - Truncate to 60 characters.
/// - Trim leading/trailing underscores.
fn to_snake_case_fn_name(expression: &str) -> String {
  let mut result = String::with_capacity(expression.len());

  let chars: Vec<char> = expression.chars().collect();
  let len = chars.len();
  let mut i = 0;

  while i < len {
    if chars[i] == '\\' && i + 1 < len {
      // Escaped literal character (e.g. `\{`, `\(`, `\/`) — emit as separator.
      result.push('_');
      i += 2;
      continue;
    }
    if chars[i] == '{' {
      // Find the closing brace of an unescaped placeholder.
      if let Some(j) = chars[i..].iter().position(|&c| c == '}') {
        let placeholder: String = chars[i + 1..i + j].iter().collect();
        result.push_str(&placeholder);
        i += j + 1;
        continue;
      }
    }

    let ch = chars[i];
    if ch.is_alphanumeric() {
      result.push(ch.to_ascii_lowercase());
    } else {
      result.push('_');
    }
    i += 1;
  }

  // Deduplicate underscores.
  let mut deduped = String::with_capacity(result.len());
  let mut prev_underscore = false;
  for ch in result.chars() {
    if ch == '_' {
      if !prev_underscore {
        deduped.push('_');
      }
      prev_underscore = true;
    } else {
      deduped.push(ch);
      prev_underscore = false;
    }
  }

  // Trim leading/trailing underscores.
  let trimmed = deduped.trim_matches('_');

  // Truncate to 60 characters (at underscore boundary if possible).
  let mut name = if trimmed.len() <= 60 {
    trimmed.to_string()
  } else {
    // `is_alphanumeric` keeps non-ASCII letters, so byte 60 can fall inside one.
    let (truncated, _) = trimmed.split_at(trimmed.floor_char_boundary(60));
    // Try to cut at the last underscore to avoid splitting a word.
    if let Some((head, _)) = truncated.rsplit_once('_')
      && head.len() > 30
    {
      head.to_string()
    } else {
      truncated.to_string()
    }
  };

  if name.is_empty() {
    return "step_fn".to_string();
  }
  if name.starts_with(|c: char| c.is_ascii_digit()) {
    name.insert(0, '_');
  }
  if is_rust_reserved_keyword(&name) {
    name.push_str("_step");
  }
  name
}

fn is_rust_reserved_keyword(ident: &str) -> bool {
  matches!(
    ident,
    "as"
      | "async"
      | "await"
      | "break"
      | "const"
      | "continue"
      | "crate"
      | "dyn"
      | "else"
      | "enum"
      | "extern"
      | "false"
      | "fn"
      | "for"
      | "gen"
      | "if"
      | "impl"
      | "in"
      | "let"
      | "loop"
      | "match"
      | "mod"
      | "move"
      | "mut"
      | "pub"
      | "ref"
      | "return"
      | "self"
      | "static"
      | "struct"
      | "super"
      | "trait"
      | "true"
      | "type"
      | "unsafe"
      | "use"
      | "where"
      | "while"
      | "abstract"
      | "become"
      | "box"
      | "do"
      | "final"
      | "macro"
      | "override"
      | "priv"
      | "try"
      | "typeof"
      | "unsized"
      | "virtual"
      | "yield"
  )
}

/// Map a Gherkin keyword to the appropriate proc-macro attribute name.
fn keyword_to_attribute(keyword: &str) -> &'static str {
  match keyword.trim() {
    "Given" => "given",
    "When" => "when",
    "Then" => "then",
    _ => "step",
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn test_basic_given() {
    let snippet = generate_snippet("Given", "I have 3 \"apples\" in my cart", false, false);
    assert!(snippet.contains("#[given(\"I have {int} {string} in my cart\")]"));
    assert!(snippet.contains("arg0: i64"));
    assert!(snippet.contains("arg1: String"));
    assert!(snippet.contains("async fn i_have_int_string_in_my_cart("));
    assert!(snippet.contains("todo!(\"implement step\")"));
  }

  #[test]
  fn test_when_keyword() {
    let snippet = generate_snippet("When", "I click the button", false, false);
    assert!(snippet.contains("#[when(\"I click the button\")]"));
  }

  #[test]
  fn test_then_keyword() {
    let snippet = generate_snippet("Then", "I should see the result", false, false);
    assert!(snippet.contains("#[then(\"I should see the result\")]"));
  }

  #[test]
  fn test_and_keyword_maps_to_step() {
    let snippet = generate_snippet("And", "something happens", false, false);
    assert!(snippet.contains("#[step(\"something happens\")]"));
  }

  #[test]
  fn test_but_keyword_maps_to_step() {
    let snippet = generate_snippet("But", "nothing breaks", false, false);
    assert!(snippet.contains("#[step(\"nothing breaks\")]"));
  }

  #[test]
  fn test_star_keyword_maps_to_step() {
    let snippet = generate_snippet("*", "do stuff", false, false);
    assert!(snippet.contains("#[step(\"do stuff\")]"));
  }

  #[test]
  fn test_float_detection() {
    let snippet = generate_snippet("Given", "the price is 3.14", false, false);
    assert!(snippet.contains("{float}"));
    assert!(snippet.contains("arg0: f64"));
  }

  #[test]
  fn test_negative_integer() {
    let snippet = generate_snippet("Given", "the temperature is -5 degrees", false, false);
    assert!(snippet.contains("{int}"));
    assert!(snippet.contains("arg0: i64"));
  }

  #[test]
  fn test_single_quoted_string() {
    let snippet = generate_snippet("When", "I type 'hello world'", false, false);
    assert!(snippet.contains("{string}"));
    assert!(snippet.contains("arg0: String"));
  }

  #[test]
  fn test_has_table() {
    let snippet = generate_snippet("Given", "a table of users", true, false);
    assert!(snippet.contains("table: Option<&DataTable>"));
  }

  #[test]
  fn test_has_docstring() {
    let snippet = generate_snippet("Given", "the following text", false, true);
    assert!(snippet.contains("docstring: Option<&str>"));
  }

  #[test]
  fn test_has_table_and_docstring() {
    let snippet = generate_snippet("Given", "data", true, true);
    assert!(snippet.contains("table: Option<&DataTable>"));
    assert!(snippet.contains("docstring: Option<&str>"));
  }

  #[test]
  fn test_fn_name_truncation() {
    let long_text = "a very long step definition text that exceeds the sixty character limit for function names in generated snippets";
    let snippet = generate_snippet("Given", long_text, false, false);
    // Extract the function name from `async fn <name>(`
    let (_, after) = snippet.split_once("async fn ").unwrap();
    let (fn_name, _) = after.split_once('(').unwrap();
    assert!(fn_name.len() <= 60, "fn name too long: {fn_name} ({})", fn_name.len());
  }

  #[test]
  fn fn_name_truncation_keeps_multibyte_letters_whole() {
    // 58 letters and a separator, then two-byte letters: byte 60 falls
    // inside the first of them.
    let text = format!("{} äöüäöüäöü", "a".repeat(58));
    let name = to_snake_case_fn_name(&text);
    assert!(name.len() <= 60, "fn name too long: {name} ({})", name.len());
    assert_eq!(name, "a".repeat(58));
  }

  #[test]
  fn test_no_params_no_extras() {
    let snippet = generate_snippet("Given", "the app is running", false, false);
    assert!(snippet.contains("async fn the_app_is_running(world: &mut BrowserWorld)"));
  }

  #[test]
  fn test_multiple_params() {
    let snippet = generate_snippet("Given", "I have 5 \"items\" costing 9.99", false, false);
    assert!(snippet.contains("{int}"));
    assert!(snippet.contains("{string}"));
    assert!(snippet.contains("{float}"));
    assert!(snippet.contains("arg0: i64"));
    assert!(snippet.contains("arg1: String"));
    assert!(snippet.contains("arg2: f64"));
  }

  #[test]
  fn js_snippet_is_cucumber_shaped() {
    let s = generate_js_snippet("Given", "I have 3 \"apples\"", false, false);
    assert!(s.starts_with("Given('"), "keyword + quoted expr: {s}");
    assert!(s.contains("{int}") && s.contains("{string}"), "params templated: {s}");
    assert!(s.contains("async function (arg0, arg1)"), "positional args: {s}");
    assert!(s.contains("return 'pending';"), "pending body: {s}");

    let t = generate_js_snippet("When", "I do it", true, true);
    assert!(t.starts_with("When('"));
    assert!(
      t.contains("async function (dataTable, docString)"),
      "table+docstring args: {t}"
    );

    // And/But snippets emit `Given` (cucumber-js behaviour).
    assert!(generate_js_snippet("And", "x", false, false).starts_with("Given('"));
  }

  #[test]
  fn apostrophe_contractions_are_not_treated_as_quoted_strings() {
    let text = "I don't see the user's profile";
    let (expr, params) = analyze_step_text(text);
    assert_eq!(expr, "I don't see the user's profile");
    assert_eq!(params, [] as [&str; 0]);
    let compiled = crate::expression::compile(&expr).unwrap();
    assert!(compiled.regex.is_match(text));
  }

  #[test]
  fn escaped_quotes_inside_quoted_strings_stay_single_param() {
    let double_text = r#"I see "say \"hi\"" on screen"#;
    let (expr, params) = analyze_step_text(double_text);
    assert_eq!(expr, "I see {string} on screen");
    assert_eq!(params, vec!["String"]);
    let compiled = crate::expression::compile(&expr).unwrap();
    assert!(compiled.regex.is_match(double_text));

    let single_text = r"I see 'it\'s ok' now";
    let (expr2, params2) = analyze_step_text(single_text);
    assert_eq!(expr2, "I see {string} now");
    assert_eq!(params2, vec!["String"]);
    let compiled2 = crate::expression::compile(&expr2).unwrap();
    assert!(compiled2.regex.is_match(single_text));
  }

  #[test]
  fn cucumber_metacharacters_are_escaped_and_compile_to_match_original() {
    let text = "I click (ok) / {foo} in C:\\dir";
    let (expr, params) = analyze_step_text(text);
    assert_eq!(expr, r"I click \(ok\) \/ \{foo\} in C:\\dir");
    assert_eq!(params, [] as [&str; 0]);
    let compiled = crate::expression::compile(&expr).unwrap();
    assert!(compiled.regex.is_match(text));

    // Rust snippet must double-escape backslashes so the string literal stays valid Rust.
    let rust = generate_snippet("When", text, false, false);
    assert!(
      rust.contains(r#"#[when("I click \\(ok\\) \\/ \\{foo\\} in C:\\\\dir")]"#),
      "got: {rust}"
    );
  }

  #[test]
  fn fn_name_handles_leading_digits_empty_and_reserved_keywords() {
    assert_eq!(to_snake_case_fn_name("404 error page"), "_404_error_page");
    assert_eq!(to_snake_case_fn_name("!!!"), "step_fn");
    assert_eq!(to_snake_case_fn_name("match"), "match_step");
    assert_eq!(to_snake_case_fn_name("type"), "type_step");
    assert_eq!(to_snake_case_fn_name("async"), "async_step");
    assert_eq!(to_snake_case_fn_name("self"), "self_step");
  }

  #[test]
  fn generate_snippet_for_style_supports_all_styles_and_prev_keyword() {
    let ts = generate_snippet_for_style(
      "And",
      Some("When"),
      "I add 3 \"apples\"",
      false,
      false,
      SnippetStyle::TypeScript,
    );
    assert_eq!(
      ts,
      "When('I add {int} {string}', async function (arg0: number, arg1: string) {\n  return 'pending';\n});"
    );

    let pw = generate_snippet_for_style(
      "But",
      Some("Then"),
      "I have 2 \"pears\"",
      true,
      false,
      SnippetStyle::PlaywrightBdd,
    );
    assert_eq!(
      pw,
      "Then('I have {int} {string}', async ({ page }, arg0: number, arg1: string, dataTable: DataTable) => {\n  // TODO: implement step\n});"
    );

    let pw_no_args =
      generate_snippet_for_style("*", None, "something works", false, false, SnippetStyle::PlaywrightBdd);
    assert_eq!(
      pw_no_args,
      "Given('something works', async ({ page }) => {\n  // TODO: implement step\n});"
    );

    let rust = generate_snippet_for_style("And", Some("Then"), "the page loads", false, false, SnippetStyle::Rust);
    assert!(rust.starts_with("#[then(\"the page loads\")]"), "got: {rust}");
  }
}
