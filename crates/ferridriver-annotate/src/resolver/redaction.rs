//! Takes secrets out of what a page logged and requested.

use url::Url;

/// Sensitive query parameter keys redacted in [`collect_causal_context`].
const REDACTED_QUERY_KEYS: &[&str] = &[
  "token",
  "access_token",
  "auth_token",
  "api_key",
  "apikey",
  "auth",
  "secret",
  "client_secret",
  "session_id",
  "sid",
  "key",
  "password",
  "passwd",
  "pwd",
  "jwt",
  "bearer",
  "code",
  "signature",
  "sig",
  "credential",
  "authorization",
];

/// Redact URL userinfo (`user:pass@`), sensitive query and fragment parameters, and JWT-like values.
#[must_use]
pub fn redact_url_secrets(raw_url: &str) -> String {
  let trimmed = raw_url.trim();
  let Ok(mut parsed) = Url::parse(trimmed) else {
    return redact_inline_secrets(trimmed);
  };

  let _ = parsed.set_username("");
  let _ = parsed.set_password(None);

  if parsed.query().is_some() {
    let pairs: Vec<(String, String)> = parsed
      .query_pairs()
      .map(|(k, v)| {
        let sensitive_key = is_sensitive_key(&k);
        let jwt_like = v.starts_with("eyJ") && v.matches('.').count() >= 2;
        if sensitive_key || jwt_like {
          (k.into_owned(), "[REDACTED]".to_owned())
        } else {
          (k.into_owned(), v.into_owned())
        }
      })
      .collect();
    let mut serializer = parsed.query_pairs_mut();
    serializer.clear();
    for (k, v) in pairs {
      serializer.append_pair(&k, &v);
    }
  }

  if let Some(fragment) = parsed.fragment() {
    let redacted = redact_inline_secrets(fragment);
    parsed.set_fragment(Some(&redacted));
  }

  parsed.into()
}

/// Redact credentials in free text: `Bearer`/`Basic` tokens, JWTs, URL userinfo, and the values of
/// sensitive keys written as `key=value`, `key: value`, or JSON. Runs of whitespace collapse to one
/// space.
#[must_use]
pub fn redact_inline_secrets(text: &str) -> String {
  let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
  let mut out = String::with_capacity(flat.len());
  let mut rest = flat.as_str();
  while !rest.is_empty() {
    if let Some(after_scheme) = rest.strip_prefix("://") {
      out.push_str("://");
      rest = after_scheme;
      let authority_end = rest
        .find(|c: char| matches!(c, '/' | '?' | '#' | '"' | '\'' | '`') || c.is_whitespace())
        .unwrap_or(rest.len());
      if let Some((authority, _)) = rest.split_at_checked(authority_end)
        && let Some((userinfo, _)) = authority.rsplit_once('@')
      {
        rest = rest.get(userinfo.len() + 1..).unwrap_or_default();
      }
      continue;
    }

    let word_len = rest.find(|c: char| !is_token_char(c)).unwrap_or(rest.len());
    if word_len == 0 {
      let Some(ch) = rest.chars().next() else { break };
      out.push(ch);
      rest = rest.get(ch.len_utf8()..).unwrap_or_default();
      continue;
    }
    let Some((word, after)) = rest.split_at_checked(word_len) else {
      break;
    };
    rest = after;

    if word.starts_with("eyJ") && word.matches('.').count() >= 2 {
      out.push_str("[REDACTED_JWT]");
    } else if is_auth_scheme(word)
      && let Some(credential) = rest.strip_prefix(' ')
    {
      out.push_str(word);
      out.push_str(" [REDACTED]");
      rest = credential.trim_start_matches(|c: char| !is_value_end(c));
    } else {
      out.push_str(word);
      if let Some((separator, value)) = split_sensitive_value(word, rest) {
        out.push_str(separator);
        out.push_str("[REDACTED]");
        rest = skip_secret_value(value, separator);
      }
    }
  }
  out
}

fn is_token_char(c: char) -> bool {
  c.is_alphanumeric() || matches!(c, '_' | '-' | '.')
}

fn is_value_end(c: char) -> bool {
  c.is_whitespace()
    || matches!(
      c,
      '&' | ',' | ';' | ')' | '}' | ']' | '"' | '\'' | '`' | '<' | '>' | '#'
    )
}

fn is_auth_scheme(word: &str) -> bool {
  word.eq_ignore_ascii_case("bearer") || word.eq_ignore_ascii_case("basic")
}

/// Compare ignoring case and separators, so `apiKey`, `api-key` and `api_key` are one key.
fn is_sensitive_key(raw: &str) -> bool {
  let key: String = raw
    .chars()
    .filter(char::is_ascii_alphanumeric)
    .map(|c| c.to_ascii_lowercase())
    .collect();
  REDACTED_QUERY_KEYS
    .iter()
    .any(|known| known.bytes().filter(|b| *b != b'_').eq(key.bytes()))
    || ["token", "secret", "password", "apikey"]
      .iter()
      .any(|suffix| key.ends_with(suffix))
}

/// When `word` is a sensitive key followed by `=` or `:`, split `rest` into that separator (with
/// any quotes around it) and the value.
fn split_sensitive_value<'a>(word: &str, rest: &'a str) -> Option<(&'a str, &'a str)> {
  if !is_sensitive_key(word) {
    return None;
  }
  let is_quote = |c: char| matches!(c, '"' | '\'' | '`' | '\\');
  let after_key = rest.trim_start_matches(|c| is_quote(c) || c == ' ');
  let after_separator = after_key.strip_prefix(['=', ':'])?;
  // `code: 500` and `key: 3` are ordinary prose; the same words only name a secret in `k=v`.
  if after_key.starts_with(':')
    && matches!(
      word.to_ascii_lowercase().as_str(),
      "code" | "key" | "sid" | "sig" | "auth"
    )
  {
    return None;
  }
  let value = after_separator.trim_start_matches(|c| is_quote(c) || c == ' ');
  if value.is_empty() || value.starts_with(['{', '[', ',', '}']) {
    return None;
  }
  let separator = rest.get(..rest.len() - value.len())?;
  Some((separator, value))
}

fn skip_secret_value<'a>(value: &'a str, separator: &str) -> &'a str {
  if let Some(quote) = separator.chars().last().filter(|c| matches!(c, '"' | '\'' | '`')) {
    return value.find(quote).and_then(|end| value.get(end..)).unwrap_or_default();
  }
  let after = value.trim_start_matches(|c| !is_value_end(c));
  let consumed = value.get(..value.len() - after.len()).unwrap_or_default();
  match after.strip_prefix(' ') {
    Some(credential) if is_auth_scheme(consumed) => credential.trim_start_matches(|c| !is_value_end(c)),
    _ => after,
  }
}
