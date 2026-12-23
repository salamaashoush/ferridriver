//! Zero-allocation JSON field scanner — port of Bun's jsonField/jsonId/jsonString.
//!
//! Extracts field values from protocol messages without a full parse. Operates on byte
//! slices, returns sub-slices. No allocations, no serde.
//!
//! Only used for hot-path fields (id, result, error, method, sessionId) where
//! avoiding a full `serde_json` parse saves allocations per CDP message.

/// Scan a JSON value starting at `vstart`: the slice up to the comma after
/// it, or to the end of what encloses it. A string is crossed in one search
/// for its end, so a page's text or an image costs next to nothing.
fn scan_value(data: &[u8], vstart: usize) -> &[u8] {
  let mut depth = 0u32;
  let mut i = vstart;
  while let Some(&byte) = data.get(i) {
    match byte {
      b'"' => i = string_end(data, i + 1),
      b'{' | b'[' => depth += 1,
      b'}' | b']' | b',' if depth == 0 => return &data[vstart..i],
      b'}' | b']' => depth -= 1,
      _ => {},
    }
    i += 1;
  }
  &data[vstart..]
}

/// Where the string whose first character is at `i` has its closing quote,
/// or where the data ends.
fn string_end(data: &[u8], mut i: usize) -> usize {
  /// How far to look byte by byte: names are shorter, as are the runs of
  /// text between two escapes, and a search costs more to start than they
  /// take to cross.
  const NEAR: usize = 24;
  loop {
    let near = (i + NEAR).min(data.len());
    while i < near && data[i] != b'"' && data[i] != b'\\' {
      i += 1;
    }
    if i >= near {
      match data.get(i..).and_then(|rest| memchr::memchr2(b'"', b'\\', rest)) {
        Some(found) => i += found,
        None => return data.len(),
      }
    }
    if data[i] == b'"' {
      return i;
    }
    i += 2;
  }
}

/// Find the value for a top-level key in a JSON object. Matches at depth 1
/// only (inside the outermost {}), so nested keys with the same name don't
/// confuse it. Returns the raw value bytes (no quotes stripped for strings).
#[must_use]
pub fn json_field<'a>(data: &'a [u8], key: &[u8]) -> &'a [u8] {
  let klen = key.len();
  let mut depth: i32 = 0;
  let mut in_str = false;
  let mut esc = false;
  let mut i: usize = 0;
  while i + klen + 3 < data.len() {
    let c = data[i];
    if esc {
      esc = false;
      i += 1;
      continue;
    }
    if c == b'\\' {
      esc = true;
      i += 1;
      continue;
    }
    if c == b'"' {
      if !in_str
        && depth == 1
        && &data[i + 1..i + 1 + klen] == key
        && data[i + klen + 1] == b'"'
        && data[i + klen + 2] == b':'
      {
        return scan_value(data, i + klen + 3);
      }
      in_str = !in_str;
      i += 1;
      continue;
    }
    if in_str {
      i += 1;
      continue;
    }
    if c == b'{' || c == b'[' {
      depth += 1;
    } else if c == b'}' || c == b']' {
      depth -= 1;
    }
    i += 1;
  }
  &[]
}

/// Extract numeric "id" field from CDP JSON. Returns 0 if not found.
#[must_use]
pub fn json_id(data: &[u8]) -> u64 {
  let slice = json_field(data, b"id");
  if slice.is_empty() {
    return 0;
  }
  let mut n: u64 = 0;
  for &c in slice {
    if !c.is_ascii_digit() {
      break;
    }
    n = n * 10 + u64::from(c - b'0');
  }
  n
}

/// Strip surrounding quotes from a JSON string value. Returns empty if not
/// a quoted string.
#[must_use]
pub fn json_string(field: &[u8]) -> &[u8] {
  let f = field
    .iter()
    .position(|&b| b != b' ' && b != b'\t')
    .map_or(field, |s| &field[s..]);
  let f = f.iter().rposition(|&b| b != b' ' && b != b'\t').map_or(f, |e| &f[..=e]);
  if f.len() >= 2 && f[0] == b'"' && f[f.len() - 1] == b'"' {
    &f[1..f.len() - 1]
  } else {
    &[]
  }
}

/// Extract the "message" string from an error object.
#[must_use]
pub fn error_message(error_field: &[u8]) -> &[u8] {
  json_string(json_field(error_field, b"message"))
}

/// Top-level fields of a CDP or Juggler message, extracted in a single pass.
#[derive(Default)]
pub struct Envelope<'a> {
  pub id: u64,
  pub method: &'a [u8],
  pub session_id: &'a [u8],
  pub result: &'a [u8],
  pub error: &'a [u8],
  pub params: &'a [u8],
}

/// Scan a message once at depth 1 and extract its top-level envelope
/// fields (`id`, `method`, `sessionId`, `result`, `error`, `params`),
/// skipping over each field's value in one linear sweep.
#[must_use]
pub fn scan_envelope(data: &[u8]) -> Envelope<'_> {
  let mut env = Envelope::default();
  let mut depth: i32 = 0;
  let mut in_str = false;
  let mut esc = false;
  let mut pos: usize = 0;
  let len = data.len();
  while pos < len {
    let byte = data[pos];
    if esc {
      esc = false;
      pos += 1;
      continue;
    }
    if byte == b'\\' {
      esc = true;
      pos += 1;
      continue;
    }
    if byte == b'"' {
      if !in_str && depth == 1 {
        let key_start = pos + 1;
        let mut key_end = key_start;
        while key_end < len && data[key_end] != b'"' {
          if data[key_end] == b'\\' {
            key_end += 2;
          } else {
            key_end += 1;
          }
        }
        if key_end < len {
          let key = &data[key_start..key_end];
          let mut colon_pos = key_end + 1;
          while colon_pos < len && (data[colon_pos] == b' ' || data[colon_pos] == b'\t') {
            colon_pos += 1;
          }
          if colon_pos < len && data[colon_pos] == b':' {
            let vstart = colon_pos + 1;
            let val = scan_value(data, vstart);
            match key {
              b"id" => {
                let mut parsed_id: u64 = 0;
                for &digit in val {
                  if digit == b' ' || digit == b'\t' {
                    continue;
                  }
                  if !digit.is_ascii_digit() {
                    break;
                  }
                  parsed_id = parsed_id * 10 + u64::from(digit - b'0');
                }
                env.id = parsed_id;
              },
              b"method" => env.method = json_string(val),
              b"sessionId" => env.session_id = json_string(val),
              b"result" => env.result = val,
              b"error" => env.error = val,
              b"params" => env.params = val,
              _ => {},
            }
            pos = vstart + val.len();
            continue;
          }
          pos = key_end + 1;
          continue;
        }
      }
      in_str = !in_str;
      pos += 1;
      continue;
    }
    if in_str {
      pos += 1;
      continue;
    }
    if byte == b'{' || byte == b'[' {
      depth += 1;
    } else if byte == b'}' || byte == b']' {
      depth -= 1;
    }
    pos += 1;
  }
  env
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn an_envelope_is_taken_apart_without_looking_into_it() {
    let env =
      scan_envelope(br#"{"method": "A.b","params":{"id":9,"t":"a\"}],\\","n":[1,{"x":"{"}]},"sessionId":"s","id":12}"#);
    assert_eq!((env.id, env.method, env.session_id), (12, &b"A.b"[..], &b"s"[..]));
    assert_eq!(env.params, br#"{"id":9,"t":"a\"}],\\","n":[1,{"x":"{"}]}"#);
    let env = scan_envelope(br#"{"id":3,"error":{"message":"no"}}"#);
    assert_eq!((env.id, error_message(env.error)), (3, &b"no"[..]));
    assert!(env.result.is_empty() && env.params.is_empty());
  }

  #[test]
  fn what_is_cut_short_does_not_panic() {
    let whole = br#"{"id":1,"result":{"a":"b\\","c":[1,2]}}"#;
    for end in 0..whole.len() {
      let _ = scan_envelope(&whole[..end]);
    }
  }
}
