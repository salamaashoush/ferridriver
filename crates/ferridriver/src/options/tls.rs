//! Client TLS certificates (`clientCertificates`) and custom CA trust
//! (`caCerts` / Chromium SPKI SHA-256 flag lowering).

use std::path::PathBuf;

use base64::Engine as _;
use rustc_hash::FxHashSet;
use sha2::Digest as _;

use crate::error::{FerriError, Result};

const PEM_CERT_BEGIN: &str = "-----BEGIN CERTIFICATE-----";
const PEM_CERT_END: &str = "-----END CERTIFICATE-----";
const SPKI_FLAG_PREFIX: &str = "--ignore-certificate-errors-spki-list=";

/// Per-origin client TLS certificate for mutual TLS (mTLS) authentication.
///
/// Mirrors Playwright's `ClientCertificate` (`packages/playwright-core/types/types.d.ts`):
/// ```ts
/// {
///   origin: string;
///   certPath?: string;
///   cert?: Buffer;
///   keyPath?: string;
///   key?: Buffer;
///   pfxPath?: string;
///   pfx?: Buffer;
///   passphrase?: string;
/// }
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ClientCertificate {
  /// Exact `https://host[:port]` origin that this certificate applies to.
  pub origin: String,
  /// Inline PEM-encoded certificate bytes.
  #[serde(default, skip_serializing_if = "Option::is_none", with = "opt_pem_or_bytes")]
  pub cert: Option<Vec<u8>>,
  /// Path to a PEM-encoded certificate file.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub cert_path: Option<PathBuf>,
  /// Inline PEM-encoded private key bytes.
  #[serde(default, skip_serializing_if = "Option::is_none", with = "opt_pem_or_bytes")]
  pub key: Option<Vec<u8>>,
  /// Path to a PEM-encoded private key file.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub key_path: Option<PathBuf>,
  /// Inline PKCS#12 / PFX archive bytes.
  #[serde(default, skip_serializing_if = "Option::is_none", with = "opt_pem_or_bytes")]
  pub pfx: Option<Vec<u8>>,
  /// Path to a PKCS#12 / PFX archive file.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub pfx_path: Option<PathBuf>,
  /// Optional passphrase protecting an encrypted private key or PFX archive.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub passphrase: Option<String>,
}

/// Materialized client certificate payload after reading any `*Path` files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadedClientCertificate {
  /// PEM certificate chain + PEM private key.
  Pem {
    origin: String,
    cert: Vec<u8>,
    key: Vec<u8>,
    passphrase: Option<String>,
  },
  /// PKCS#12 / PFX archive bytes.
  Pfx {
    origin: String,
    der: Vec<u8>,
    passphrase: Option<String>,
  },
}

impl ClientCertificate {
  /// Normalize [`Self::origin`] to its canonical `https://host[:port]` form.
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::InvalidArgument`] when `origin` is missing, not a
  /// valid URL, or does not use the `https` scheme.
  pub fn normalized_origin(&self) -> Result<String> {
    let parsed = reqwest::Url::parse(&self.origin).map_err(|error| {
      FerriError::invalid_argument(
        "clientCertificates",
        format!("invalid origin {:?}: {error}", self.origin),
      )
    })?;
    if parsed.scheme() != "https" || parsed.host_str().is_none() {
      return Err(FerriError::invalid_argument(
        "clientCertificates",
        format!("origin {:?} must be an https:// origin with a host", self.origin),
      ));
    }
    Ok(parsed.origin().ascii_serialization())
  }

  /// Validate field combinations without reading files from disk.
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::InvalidArgument`] when the origin is invalid, when
  /// both inline bytes and a path are supplied for the same artifact, when PEM
  /// and PFX fields are mixed, or when required certificate/key fields are
  /// missing.
  pub fn validate(&self) -> Result<()> {
    let _ = self.normalized_origin()?;
    if self.cert.is_some() && self.cert_path.is_some() {
      return Err(FerriError::invalid_argument(
        "clientCertificates",
        "cannot specify both `cert` and `certPath`",
      ));
    }
    if self.key.is_some() && self.key_path.is_some() {
      return Err(FerriError::invalid_argument(
        "clientCertificates",
        "cannot specify both `key` and `keyPath`",
      ));
    }
    if self.pfx.is_some() && self.pfx_path.is_some() {
      return Err(FerriError::invalid_argument(
        "clientCertificates",
        "cannot specify both `pfx` and `pfxPath`",
      ));
    }

    let has_cert = self.cert.is_some() || self.cert_path.is_some();
    let has_key = self.key.is_some() || self.key_path.is_some();
    let has_pfx = self.pfx.is_some() || self.pfx_path.is_some();

    if has_pfx && (has_cert || has_key) {
      return Err(FerriError::invalid_argument(
        "clientCertificates",
        "cannot mix `pfx`/`pfxPath` with `cert`/`certPath` or `key`/`keyPath`",
      ));
    }
    if !(has_pfx || (has_cert && has_key)) {
      return Err(FerriError::invalid_argument(
        "clientCertificates",
        "must specify either `pfx`/`pfxPath` or both `cert`/`certPath` and `key`/`keyPath`",
      ));
    }
    Ok(())
  }

  /// Load and validate the certificate/key material from inline bytes or disk.
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::InvalidArgument`] if validation fails, a referenced
  /// file cannot be read, or the bytes are empty or malformed.
  pub fn load(&self) -> Result<LoadedClientCertificate> {
    self.validate()?;
    let origin = self.normalized_origin()?;

    if self.pfx.is_some() || self.pfx_path.is_some() {
      let der = read_bytes_or_path(self.pfx.as_deref(), self.pfx_path.as_deref(), "pfx")?;
      if der.is_empty() {
        return Err(FerriError::invalid_argument(
          "clientCertificates",
          "PFX certificate material must not be empty",
        ));
      }
      if der.first() != Some(&0x30) {
        return Err(FerriError::invalid_argument(
          "clientCertificates",
          "PFX certificate material must be DER-encoded ASN.1 PKCS#12",
        ));
      }
      return Ok(LoadedClientCertificate::Pfx {
        origin,
        der,
        passphrase: self.passphrase.clone(),
      });
    }

    let cert = read_bytes_or_path(self.cert.as_deref(), self.cert_path.as_deref(), "cert")?;
    let key = read_bytes_or_path(self.key.as_deref(), self.key_path.as_deref(), "key")?;
    let cert_text = std::str::from_utf8(&cert).map_err(|error| {
      FerriError::invalid_argument("clientCertificates", format!("PEM cert is not valid UTF-8: {error}"))
    })?;
    let _ = extract_pem_certificates(cert_text)?;
    let key_text = std::str::from_utf8(&key).map_err(|error| {
      FerriError::invalid_argument("clientCertificates", format!("PEM key is not valid UTF-8: {error}"))
    })?;
    if !key_text.contains("-----BEGIN ") || !key_text.contains("PRIVATE KEY-----") {
      return Err(FerriError::invalid_argument(
        "clientCertificates",
        "PEM private key must contain a `-----BEGIN ... PRIVATE KEY-----` block",
      ));
    }

    Ok(LoadedClientCertificate::Pem {
      origin,
      cert,
      key,
      passphrase: self.passphrase.clone(),
    })
  }

  /// Build a `reqwest::Identity` (`rustls`) from this client certificate.
  ///
  /// # Errors
  ///
  /// Returns [`FerriError::InvalidArgument`] for invalid PEM/keys or unreadable
  /// paths, and [`FerriError::Unsupported`] for PFX/PKCS#12 archives or
  /// passphrase-encrypted PEM keys (which `reqwest`'s `rustls` backend cannot
  /// decrypt directly).
  pub fn to_reqwest_identity(&self) -> Result<reqwest::Identity> {
    match self.load()? {
      LoadedClientCertificate::Pem {
        cert, key, passphrase, ..
      } => {
        let key_text = std::str::from_utf8(&key).unwrap_or_default();
        if passphrase.is_some()
          || key_text.contains("BEGIN ENCRYPTED PRIVATE KEY")
          || key_text.contains("Proc-Type: 4,ENCRYPTED")
        {
          return Err(FerriError::unsupported(
            "encrypted PEM private keys with passphrase are not supported by the rustls HTTP client; \
             supply an unencrypted PEM private key",
          ));
        }
        let mut combined = Vec::with_capacity(cert.len() + 1 + key.len());
        combined.extend_from_slice(&cert);
        if !combined.ends_with(b"\n") {
          combined.push(b'\n');
        }
        combined.extend_from_slice(&key);
        reqwest::Identity::from_pem(&combined).map_err(|error| {
          FerriError::invalid_argument(
            "clientCertificates",
            format!("invalid PEM client certificate/key pair: {error}"),
          )
        })
      },
      LoadedClientCertificate::Pfx { .. } => Err(FerriError::unsupported(
        "PFX/PKCS#12 client certificates are not supported by the rustls HTTP client; \
         supply PEM `cert`/`key` (or `certPath`/`keyPath`) instead",
      )),
    }
  }
}

/// First configured [`ClientCertificate`] whose normalized origin matches `url`.
#[must_use]
pub(crate) fn matching_client_certificate<'a>(
  certificates: &'a [ClientCertificate],
  url: &str,
) -> Option<&'a ClientCertificate> {
  let target = reqwest::Url::parse(url)
    .ok()
    .map(|parsed| parsed.origin().ascii_serialization())?;
  certificates.iter().find(|entry| {
    entry
      .normalized_origin()
      .is_ok_and(|origin| origin.eq_ignore_ascii_case(&target))
  })
}

/// Extract all DER-encoded X.509 certificates from a PEM document.
///
/// # Errors
///
/// Returns [`FerriError::InvalidArgument`] if no certificate block is present,
/// a block is truncated, or base64 decoding fails.
pub(crate) fn extract_pem_certificates(pem: &str) -> Result<Vec<Vec<u8>>> {
  let mut certs = Vec::new();
  let mut rest = pem;
  while let Some((_, after_begin)) = rest.split_once(PEM_CERT_BEGIN) {
    let Some((body, after_end)) = after_begin.split_once(PEM_CERT_END) else {
      return Err(FerriError::invalid_argument(
        "caCerts",
        "unterminated PEM certificate block (missing `-----END CERTIFICATE-----`)",
      ));
    };
    let clean: String = body.chars().filter(|ch| !ch.is_ascii_whitespace()).collect();
    if clean.is_empty() {
      return Err(FerriError::invalid_argument("caCerts", "empty PEM certificate block"));
    }
    let der = base64::engine::general_purpose::STANDARD
      .decode(&clean)
      .map_err(|error| FerriError::invalid_argument("caCerts", format!("invalid PEM base64: {error}")))?;
    certs.push(der);
    rest = after_end;
  }
  if certs.is_empty() {
    return Err(FerriError::invalid_argument(
      "caCerts",
      "PEM input contains no `-----BEGIN CERTIFICATE-----` blocks",
    ));
  }
  Ok(certs)
}

/// Compute Chromium's base64-encoded SHA-256 `SubjectPublicKeyInfo` (SPKI) hash
/// for a DER-encoded X.509 certificate.
///
/// Equivalent to:
/// `openssl x509 -inform der -pubkey -noout | openssl pkey -pubin -outform der | openssl dgst -sha256 -binary | base64`
///
/// # Errors
///
/// Returns [`FerriError::InvalidArgument`] when `der` is not a valid X.509
/// certificate.
pub(crate) fn spki_sha256_from_der(der: &[u8]) -> Result<String> {
  let certificate = crate::x509::Certificate::parse(der)
    .ok_or_else(|| FerriError::invalid_argument("caCerts", "invalid X.509 certificate DER"))?;
  let digest = sha2::Sha256::digest(certificate.public_key_info);
  Ok(base64::engine::general_purpose::STANDARD.encode(digest))
}

/// Compute Chromium SPKI SHA-256 hashes for every certificate block in a PEM
/// string.
///
/// # Errors
///
/// Returns [`FerriError::InvalidArgument`] if the PEM or any embedded X.509
/// certificate is malformed.
#[doc(hidden)]
pub fn spki_sha256_from_pem(pem: &str) -> Result<Vec<String>> {
  extract_pem_certificates(pem)?
    .iter()
    .map(|der| spki_sha256_from_der(der))
    .collect()
}

/// Resolve a list of `caCerts` entries (each either an inline PEM string or a
/// filesystem path to a PEM file) into DER-encoded certificates.
///
/// # Errors
///
/// Returns [`FerriError::InvalidArgument`] if an entry is empty, a file cannot
/// be read, or any PEM block is malformed.
pub(crate) fn resolve_ca_certs_der(entries: &[String]) -> Result<Vec<Vec<u8>>> {
  let mut ders = Vec::new();
  for entry in entries {
    if entry.trim().is_empty() {
      return Err(FerriError::invalid_argument("caCerts", "empty CA certificate entry"));
    }
    if entry.contains(PEM_CERT_BEGIN) {
      ders.extend(extract_pem_certificates(entry)?);
    } else {
      let pem = std::fs::read_to_string(entry).map_err(|error| {
        FerriError::invalid_argument(
          "caCerts",
          format!("failed to read CA certificate file {entry:?}: {error}"),
        )
      })?;
      ders.extend(extract_pem_certificates(&pem)?);
    }
  }
  Ok(ders)
}

/// Resolve `caCerts` entries into deduplicated Chromium SPKI SHA-256 pins in
/// declaration order.
///
/// # Errors
///
/// Returns [`FerriError::InvalidArgument`] when any entry is unreadable or
/// contains invalid PEM/X.509 data.
pub(crate) fn spki_list_from_ca_certs(entries: &[String]) -> Result<Vec<String>> {
  let mut seen = FxHashSet::default();
  let mut hashes = Vec::new();
  for der in resolve_ca_certs_der(entries)? {
    let hash = spki_sha256_from_der(&der)?;
    if seen.insert(hash.clone()) {
      hashes.push(hash);
    }
  }
  Ok(hashes)
}

/// Build `--ignore-certificate-errors-spki-list=<spki,...>` from `caCerts`, or
/// `Ok(None)` when `entries` is empty.
///
/// # Errors
///
/// Returns [`FerriError::InvalidArgument`] when any CA entry cannot be read or
/// parsed.
#[doc(hidden)]
pub fn chromium_spki_flag(entries: &[String]) -> Result<Option<String>> {
  if entries.is_empty() {
    return Ok(None);
  }
  let hashes = spki_list_from_ca_certs(entries)?;
  Ok(Some(format!("{SPKI_FLAG_PREFIX}{}", hashes.join(","))))
}

/// Append (or merge into an existing) `--ignore-certificate-errors-spki-list=`
/// flag on `args` for Chromium launches.
///
/// Chromium only honours one `--ignore-certificate-errors-spki-list` switch, so
/// if `args` already contains one, the resolved SPKI hashes are merged into it
/// without duplicates.
///
/// # Errors
///
/// Returns [`FerriError::InvalidArgument`] when any CA entry cannot be read or
/// parsed.
#[doc(hidden)]
pub fn append_chromium_spki_flag(args: &mut Vec<String>, entries: &[String]) -> Result<()> {
  if entries.is_empty() {
    return Ok(());
  }
  let new_hashes = spki_list_from_ca_certs(entries)?;
  if let Some(existing) = args.iter_mut().find(|arg| arg.starts_with(SPKI_FLAG_PREFIX)) {
    let mut seen: FxHashSet<String> = existing
      .strip_prefix(SPKI_FLAG_PREFIX)
      .unwrap_or_default()
      .split(',')
      .filter(|s| !s.is_empty())
      .map(str::to_string)
      .collect();
    let mut merged: Vec<String> = existing
      .strip_prefix(SPKI_FLAG_PREFIX)
      .unwrap_or_default()
      .split(',')
      .filter(|s| !s.is_empty())
      .map(str::to_string)
      .collect();
    for hash in new_hashes {
      if seen.insert(hash.clone()) {
        merged.push(hash);
      }
    }
    *existing = format!("{SPKI_FLAG_PREFIX}{}", merged.join(","));
  } else {
    args.push(format!("{SPKI_FLAG_PREFIX}{}", new_hashes.join(",")));
  }
  Ok(())
}

/// Convert `caCerts` entries into `reqwest::Certificate` root certificates for
/// `HttpClient`.
///
/// # Errors
///
/// Returns [`FerriError::InvalidArgument`] if any entry cannot be read or
/// parsed as an X.509 certificate.
pub(crate) fn reqwest_root_certificates(entries: &[String]) -> Result<Vec<reqwest::Certificate>> {
  resolve_ca_certs_der(entries)?
    .into_iter()
    .map(|der| {
      reqwest::Certificate::from_der(&der)
        .map_err(|error| FerriError::invalid_argument("caCerts", format!("invalid root certificate DER: {error}")))
    })
    .collect()
}

fn read_bytes_or_path(inline: Option<&[u8]>, path: Option<&std::path::Path>, field: &str) -> Result<Vec<u8>> {
  if let Some(bytes) = inline {
    return Ok(bytes.to_vec());
  }
  let Some(path) = path else {
    return Err(FerriError::invalid_argument(
      "clientCertificates",
      format!("missing `{field}` or `{field}Path`"),
    ));
  };
  std::fs::read(path).map_err(|error| {
    FerriError::invalid_argument(
      "clientCertificates",
      format!("failed to read `{field}Path` {}: {error}", path.display()),
    )
  })
}

/// Accepts either a UTF-8 string (e.g. inline PEM in TOML/JSON) or a sequence
/// of bytes (e.g. JS `Buffer` / `Uint8Array` or raw PFX bytes).
mod opt_pem_or_bytes {
  use serde::{Deserialize, Deserializer, Serializer};

  #[derive(Deserialize)]
  #[serde(untagged)]
  enum StringOrBytes {
    Text(String),
    Bytes(Vec<u8>),
  }

  #[expect(
    clippy::ref_option,
    reason = "serde `with` serialize signature requires `&Option<T>`"
  )]
  pub(super) fn serialize<S: Serializer>(value: &Option<Vec<u8>>, serializer: S) -> Result<S::Ok, S::Error> {
    match value {
      None => serializer.serialize_none(),
      Some(bytes) => match std::str::from_utf8(bytes) {
        Ok(text) => serializer.serialize_str(text),
        Err(_) => serializer.serialize_bytes(bytes),
      },
    }
  }

  pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Vec<u8>>, D::Error> {
    Ok(
      Option::<StringOrBytes>::deserialize(deserializer)?.map(|item| match item {
        StringOrBytes::Text(text) => text.into_bytes(),
        StringOrBytes::Bytes(bytes) => bytes,
      }),
    )
  }
}

#[cfg(test)]
pub(crate) mod tests {
  use super::*;
  use crate::options::{BrowserKind, LaunchPlan};

  /// Self-signed ECDSA P-256 test certificate generated with OpenSSL.
  pub(crate) const TEST_CERT_PEM: &str = "\
-----BEGIN CERTIFICATE-----
MIIBdjCCARygAwIBAgIUJIbm+KNi3H63GFV7nxLgGAuHamIwCgYIKoZIzj0EAwIw
ITEfMB0GA1UEAwwWZmVycmlkcml2ZXItdGVzdC5sb2NhbDAeFw0yNjEyMDYyMDU1
MjBaFw0zNjEyMDMyMDU1MjBaMCExHzAdBgNVBAMMFmZlcnJpZHJpdmVyLXRlc3Qu
bG9jYWwwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQbeBdrKmcWaZjEAF+1ApNX
6HOUIv+wgjMg2CrdQYuYwFFO9eABUL245gMCKPvarUWG5a1RIz6UZwu+ryLD8hrD
ozIwMDAdBgNVHQ4EFgQUskD+YoE9Bsu39uQvsMvWQVMwCMMwDwYDVR0TAQH/BAUw
AwEB/zAKBggqhkjOPQQDAgNIADBFAiBCiqhxfAWkKz8RcGXFtfSk+G9O3c+e9VW7
gKAnG/ecnQIhAPuAo/Z+rADs8kOxhHJiOAdblgFKQmgiWuTWkyCSUFi3
-----END CERTIFICATE-----
";

  const TEST_KEY_PEM: &str = "\
-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgHOUToS0cyZj9fbw2
KJDffFNKL426CXW5EmQyZM1iT7+hRANCAAQbeBdrKmcWaZjEAF+1ApNX6HOUIv+w
gjMg2CrdQYuYwFFO9eABUL245gMCKPvarUWG5a1RIz6UZwu+ryLD8hrD
-----END PRIVATE KEY-----
";

  /// Ground-truth SPKI SHA-256 computed via:
  /// `openssl x509 -pubkey -noout | openssl pkey -pubin -outform der | openssl dgst -sha256 -binary | base64`
  const EXPECTED_SPKI: &str = "49ejM3yD3l1HHKvL1HGPLQAlawrfM7P25XF74rp3wi4=";

  #[test]
  fn spki_sha256_matches_openssl_ground_truth() {
    let spkis = spki_sha256_from_pem(TEST_CERT_PEM).expect("extract SPKI");
    assert_eq!(spkis, vec![EXPECTED_SPKI.to_string()]);

    let flag = chromium_spki_flag(&[TEST_CERT_PEM.to_string()]).expect("chromium flag");
    assert_eq!(
      flag.as_deref(),
      Some("--ignore-certificate-errors-spki-list=49ejM3yD3l1HHKvL1HGPLQAlawrfM7P25XF74rp3wi4=")
    );
    assert_eq!(chromium_spki_flag(&[]).expect("empty flag"), None);
  }

  #[test]
  fn ca_certs_accept_paths_inline_pems_and_deduplicate_spki() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cert_file = dir.path().join("ca.pem");
    std::fs::write(&cert_file, TEST_CERT_PEM).expect("write ca.pem");

    let entries = vec![TEST_CERT_PEM.to_string(), cert_file.to_string_lossy().into_owned()];
    let spkis = spki_list_from_ca_certs(&entries).expect("resolve both");
    assert_eq!(spkis, vec![EXPECTED_SPKI.to_string()]);

    // Merging into an existing flag preserves existing pins and deduplicates.
    let mut args = vec!["--ignore-certificate-errors-spki-list=existingPin=".to_string()];
    append_chromium_spki_flag(&mut args, &entries).expect("merge flag");
    assert_eq!(
      args,
      vec![format!(
        "--ignore-certificate-errors-spki-list=existingPin=,{EXPECTED_SPKI}"
      )]
    );

    let roots = reqwest_root_certificates(&entries).expect("reqwest root certs");
    assert_eq!(roots.len(), 2);
  }

  #[test]
  fn launch_plan_apply_ca_certs_lowers_for_chromium_and_refuses_other_browsers() {
    let mut chromium = LaunchPlan {
      kind: BrowserKind::Chromium,
      ..LaunchPlan::default()
    };
    chromium
      .apply_ca_certs(&[TEST_CERT_PEM.to_string()])
      .expect("chromium accepts caCerts");
    assert!(
      chromium
        .args
        .contains(&format!("--ignore-certificate-errors-spki-list={EXPECTED_SPKI}"))
    );

    let mut firefox = LaunchPlan {
      kind: BrowserKind::Firefox,
      ..LaunchPlan::default()
    };
    let err = firefox
      .apply_ca_certs(&[TEST_CERT_PEM.to_string()])
      .expect_err("firefox rejects SPKI flag");
    assert!(matches!(err, FerriError::Unsupported(_)), "got {err:?}");
  }

  #[test]
  fn client_certificate_loads_inline_and_file_pem_and_builds_reqwest_identity() {
    let inline = ClientCertificate {
      origin: "HTTPS://API.Example.com:443".into(),
      cert: Some(TEST_CERT_PEM.as_bytes().to_vec()),
      key: Some(TEST_KEY_PEM.as_bytes().to_vec()),
      ..ClientCertificate::default()
    };
    assert_eq!(inline.normalized_origin().expect("origin"), "https://api.example.com");
    let loaded = inline.load().expect("load inline PEM");
    assert!(matches!(loaded, LoadedClientCertificate::Pem { .. }));
    assert!(inline.to_reqwest_identity().is_ok());

    let dir = tempfile::tempdir().expect("tempdir");
    let cert_path = dir.path().join("client.crt");
    let key_path = dir.path().join("client.key");
    std::fs::write(&cert_path, TEST_CERT_PEM).expect("write cert");
    std::fs::write(&key_path, TEST_KEY_PEM).expect("write key");

    let from_paths = ClientCertificate {
      origin: "https://mtls.internal:8443".into(),
      cert_path: Some(cert_path),
      key_path: Some(key_path),
      ..ClientCertificate::default()
    };
    assert!(from_paths.load().is_ok());
    assert!(from_paths.to_reqwest_identity().is_ok());
  }

  #[test]
  fn client_certificate_loads_pfx_and_reports_unsupported_for_rustls_identity() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pfx_path = dir.path().join("client.pfx");
    // Minimal ASN.1 SEQUENCE header bytes representing a DER PKCS#12 payload.
    let fake_der = vec![0x30, 0x06, 0x02, 0x01, 0x03, 0x30, 0x01, 0x00];
    std::fs::write(&pfx_path, &fake_der).expect("write pfx");

    let cert = ClientCertificate {
      origin: "https://pfx.example.com".into(),
      pfx_path: Some(pfx_path),
      passphrase: Some("secret".into()),
      ..ClientCertificate::default()
    };
    match cert.load().expect("load pfx") {
      LoadedClientCertificate::Pfx {
        origin,
        der,
        passphrase,
      } => {
        assert_eq!(origin, "https://pfx.example.com");
        assert_eq!(der, fake_der);
        assert_eq!(passphrase.as_deref(), Some("secret"));
      },
      other @ LoadedClientCertificate::Pem { .. } => panic!("expected Pfx, got {other:?}"),
    }
    let err = cert.to_reqwest_identity().expect_err("PFX unsupported on rustls");
    assert!(matches!(err, FerriError::Unsupported(_)), "got {err:?}");
  }

  #[test]
  fn client_certificate_rejects_invalid_combinations_and_origins() {
    let http_origin = ClientCertificate {
      origin: "http://insecure.example.com".into(),
      cert: Some(TEST_CERT_PEM.as_bytes().to_vec()),
      key: Some(TEST_KEY_PEM.as_bytes().to_vec()),
      ..ClientCertificate::default()
    };
    assert!(matches!(
      http_origin.validate(),
      Err(FerriError::InvalidArgument { .. })
    ));

    let mixed = ClientCertificate {
      origin: "https://example.com".into(),
      cert: Some(TEST_CERT_PEM.as_bytes().to_vec()),
      key: Some(TEST_KEY_PEM.as_bytes().to_vec()),
      pfx: Some(vec![0x30, 0x00]),
      ..ClientCertificate::default()
    };
    assert!(matches!(mixed.validate(), Err(FerriError::InvalidArgument { .. })));

    let missing_key = ClientCertificate {
      origin: "https://example.com".into(),
      cert: Some(TEST_CERT_PEM.as_bytes().to_vec()),
      ..ClientCertificate::default()
    };
    assert!(matches!(
      missing_key.validate(),
      Err(FerriError::InvalidArgument { .. })
    ));

    let encrypted_pem = ClientCertificate {
      origin: "https://example.com".into(),
      cert: Some(TEST_CERT_PEM.as_bytes().to_vec()),
      key: Some(TEST_KEY_PEM.as_bytes().to_vec()),
      passphrase: Some("pw".into()),
      ..ClientCertificate::default()
    };
    assert!(matches!(
      encrypted_pem.to_reqwest_identity(),
      Err(FerriError::Unsupported(_))
    ));
  }

  #[test]
  fn client_certificate_matches_normalized_origins() {
    let certs = vec![
      ClientCertificate {
        origin: "https://a.example.com".into(),
        cert: Some(TEST_CERT_PEM.as_bytes().to_vec()),
        key: Some(TEST_KEY_PEM.as_bytes().to_vec()),
        ..ClientCertificate::default()
      },
      ClientCertificate {
        origin: "https://b.example.com:8443".into(),
        cert: Some(TEST_CERT_PEM.as_bytes().to_vec()),
        key: Some(TEST_KEY_PEM.as_bytes().to_vec()),
        ..ClientCertificate::default()
      },
    ];
    assert_eq!(
      matching_client_certificate(&certs, "https://A.EXAMPLE.COM:443/api").map(|c| c.origin.as_str()),
      Some("https://a.example.com")
    );
    assert_eq!(
      matching_client_certificate(&certs, "https://b.example.com:8443/v1").map(|c| c.origin.as_str()),
      Some("https://b.example.com:8443")
    );
    assert!(matching_client_certificate(&certs, "https://b.example.com/v1").is_none());
    assert!(matching_client_certificate(&certs, "http://a.example.com/").is_none());
  }

  #[test]
  fn client_certificate_serde_accepts_pem_strings_and_byte_arrays() {
    let from_text: ClientCertificate = serde_json::from_value(serde_json::json!({
      "origin": "https://api.example.com",
      "cert": TEST_CERT_PEM,
      "key": TEST_KEY_PEM,
    }))
    .expect("deserialize inline PEM text");
    assert_eq!(from_text.cert.as_deref(), Some(TEST_CERT_PEM.as_bytes()));
    assert_eq!(from_text.key.as_deref(), Some(TEST_KEY_PEM.as_bytes()));

    let from_bytes: ClientCertificate = serde_json::from_value(serde_json::json!({
      "origin": "https://api.example.com",
      "pfx": [48, 6, 2, 1, 3],
      "passphrase": "secret",
    }))
    .expect("deserialize byte array");
    assert_eq!(from_bytes.pfx.as_deref(), Some(&[48u8, 6, 2, 1, 3][..]));
    assert_eq!(from_bytes.passphrase.as_deref(), Some("secret"));
  }
}
