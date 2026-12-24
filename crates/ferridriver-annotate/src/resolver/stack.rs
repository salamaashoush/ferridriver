//! Stack traces a framework keeps of where an element was made.

/// Parsed stack frame from a React 19 `_debugStack.stack` string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawStackFrame {
  pub function_name: Option<String>,
  pub url: String,
  pub line: u32,
  pub column: u32,
}

/// Whether the call at the 1-based position creates a React element. V8 gives the callee's position,
/// or that of the arguments when the callee is parenthesised.
pub(super) fn calls_jsx_at(source: &str, line: u32, column: u32) -> bool {
  let index = |n: u32| usize::try_from(n).ok().and_then(|n| n.checked_sub(1));
  let Some((line, column)) = index(line).zip(index(column)) else {
    return false;
  };
  let creates_element = |callee: &str| callee.contains("jsx") || callee.contains("createElement");
  let text = source.lines().nth(line).unwrap_or_default();
  let from_callee: String = text
    .chars()
    .skip(column)
    .take_while(|c| *c != '"' && *c != '\'')
    .take(200)
    .collect();
  if let Some((callee, _)) = from_callee.rsplit_once('(')
    && creates_element(callee)
  {
    return true;
  }
  let before: String = text.chars().take(column).collect();
  from_callee.starts_with('(')
    && before
      .trim_end_matches(')')
      .rsplit(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
      .next()
      .is_some_and(creates_element)
}

/// Parse a React 19 `_debugStack.stack` string (V8 or Firefox/Safari format), filtering out
/// React internals (`react-stack-top-frame`, `fakeJSXCallSite`, `jsxDEV`, `node_modules/react*`).
#[must_use]
pub fn parse_react_debug_stack(stack: &str) -> Vec<RawStackFrame> {
  let mut frames = Vec::new();
  for raw_line in stack.lines() {
    let line = raw_line.trim();
    // Below this marker React runs the component; nothing further down created the element.
    if line.contains("react-stack-bottom-frame") || line.contains("react_stack_bottom_frame") {
      break;
    }
    if line.is_empty()
      || line.starts_with("Error:")
      || line.contains("react-stack-top-frame")
      || line.contains("fakeJSXCallSite")
    {
      continue;
    }

    let parsed = parse_v8_stack_line(line).or_else(|| parse_safari_stack_line(line));
    if let Some(frame) = parsed {
      let fn_name = frame.function_name.as_deref().unwrap_or_default();
      if is_react_internal_frame(fn_name, &frame.url) {
        continue;
      }
      frames.push(frame);
    }
  }
  frames
}

fn parse_v8_stack_line(line: &str) -> Option<RawStackFrame> {
  let rest = line.strip_prefix("at ")?.trim();
  let rest = rest.strip_prefix("async ").map_or(rest, str::trim);

  if let Some((fn_part, inside_paren)) = rest.rsplit_once(" (") {
    let loc_part = inside_paren.strip_suffix(')')?;
    let (url, ln, col) = split_url_line_col(loc_part)?;
    let fn_name = fn_part.trim();
    return Some(RawStackFrame {
      function_name: (!fn_name.is_empty()).then(|| fn_name.to_owned()),
      url: url.to_owned(),
      line: ln,
      column: col,
    });
  }

  let (url, ln, col) = split_url_line_col(rest)?;
  Some(RawStackFrame {
    function_name: None,
    url: url.to_owned(),
    line: ln,
    column: col,
  })
}

fn parse_safari_stack_line(line: &str) -> Option<RawStackFrame> {
  let (fn_part, loc_part) = line.split_once('@')?;
  let (url, ln, col) = split_url_line_col(loc_part.trim())?;
  let fn_name = fn_part.trim();
  Some(RawStackFrame {
    function_name: (!fn_name.is_empty()).then(|| fn_name.to_owned()),
    url: url.to_owned(),
    line: ln,
    column: col,
  })
}

fn split_url_line_col(loc: &str) -> Option<(&str, u32, u32)> {
  let (before_col, col_str) = loc.rsplit_once(':')?;
  let col = col_str.parse::<u32>().ok()?;
  let (url, line_str) = before_col.rsplit_once(':')?;
  let line = line_str.parse::<u32>().ok()?;
  if url.is_empty() {
    return None;
  }
  Some((url, line.max(1), col.max(1)))
}

pub(super) fn is_react_internal_frame(fn_name: &str, url: &str) -> bool {
  let fn_lower = fn_name.to_ascii_lowercase();
  if matches!(
    fn_lower.as_str(),
    "fakejsxcallsite" | "jsxdev" | "jsx" | "jsxs" | "createelement" | "react-stack-top-frame"
  ) || fn_lower.contains("fakejsxcallsite")
    || fn_lower.contains("jsxdev")
  {
    return true;
  }
  let url_lower = url.to_ascii_lowercase();
  url_lower.contains("node_modules/react")
    || url_lower.contains("node_modules/scheduler")
    || url_lower.contains("node_modules/next/dist/compiled/react")
    || url_lower.contains("react-jsx-dev-runtime")
}

/// Returns `true` when a script URL should be excluded from the ephemeral `Debugger` script index.
#[must_use]
pub fn should_ignore_script_url(url: &str) -> bool {
  let lower = url.trim().to_ascii_lowercase();
  lower.contains("node_modules/")
    || lower.contains("node_modules\\")
    || lower.starts_with("chrome-extension://")
    || lower.starts_with("devtools://")
    || lower.starts_with("extensions::")
}
