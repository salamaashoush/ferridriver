//! `ferridriver capture-api` — Tier-0 XHR/fetch/GraphQL API crystallizer.

use anyhow::Context as _;
use ferridriver::capture_api::{CaptureApiOptions, capture_from_har_path};

use crate::cli::{CaptureApiArgs, CaptureApiOutputFormat};

pub(crate) fn run(args: &CaptureApiArgs) -> anyhow::Result<()> {
  let opts = CaptureApiOptions {
    origin: args.origin.clone(),
    include_subdomains: Some(true),
    allow_third_party: args.allow_third_party,
  };
  let manifest = capture_from_har_path(&args.har_path, &opts)
    .with_context(|| format!("failed to crystallize APIs from {}", args.har_path.display()))?;

  let rendered = match args.output_format() {
    CaptureApiOutputFormat::Json => {
      let mut json = serde_json::to_string_pretty(&manifest).context("serialize API manifest")?;
      json.push('\n');
      json
    },
    CaptureApiOutputFormat::Ts => manifest.emit_typescript_script(),
  };

  if let Some(out_path) = &args.out {
    if let Some(parent) = out_path.parent()
      && !parent.as_os_str().is_empty()
    {
      std::fs::create_dir_all(parent).with_context(|| format!("create parent directory for {}", out_path.display()))?;
    }
    std::fs::write(out_path, &rendered)
      .with_context(|| format!("write capture-api output to {}", out_path.display()))?;
  } else {
    use std::io::Write as _;
    std::io::stdout()
      .lock()
      .write_all(rendered.as_bytes())
      .context("write capture-api output to stdout")?;
  }

  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use clap::Parser as _;
  use serde_json::json;

  #[test]
  fn cli_parses_capture_api_flags() {
    let cli = crate::cli::Cli::try_parse_from([
      "ferridriver",
      "capture-api",
      "session.har",
      "--origin",
      "https://app.example.com",
      "--format",
      "ts",
      "--out",
      "replay.ts",
    ])
    .expect("parse capture-api");
    match cli.command {
      crate::cli::Command::CaptureApi(args) => {
        assert_eq!(args.har_path, std::path::PathBuf::from("session.har"));
        assert_eq!(args.origin.as_deref(), Some("https://app.example.com"));
        assert_eq!(args.output_format(), CaptureApiOutputFormat::Ts);
        assert_eq!(args.out.as_deref(), Some(std::path::Path::new("replay.ts")));
      },
      _ => panic!("expected CaptureApi command"),
    }
  }

  #[test]
  fn capture_api_command_writes_json_and_ts_outputs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let har_path = dir.path().join("traffic.har");
    let har = json!({
      "log": {
        "version": "1.2",
        "entries": [
          {
            "_resourceType": "fetch",
            "request": {
              "method": "GET",
              "url": "https://app.example.com/api/orders/123",
              "headers": [
                { "name": "Authorization", "value": "Bearer super-secret" },
                { "name": "CF-Ray", "value": "abc-SJC" }
              ]
            },
            "response": {
              "status": 200,
              "headers": [{ "name": "content-type", "value": "application/json" }],
              "content": { "mimeType": "application/json", "text": "{\"id\":123}" }
            }
          }
        ]
      }
    });
    std::fs::write(&har_path, har.to_string()).expect("write har");

    let json_out = dir.path().join("manifest.json");
    run(&CaptureApiArgs {
      har_path: har_path.clone(),
      origin: Some("https://app.example.com".to_owned()),
      allow_third_party: false,
      format: "json".to_owned(),
      out: Some(json_out.clone()),
    })
    .expect("run json");

    let manifest_raw = std::fs::read_to_string(&json_out).expect("read json");
    let manifest: ferridriver::capture_api::ApiManifest =
      serde_json::from_str(&manifest_raw).expect("valid manifest json");
    assert_eq!(manifest.endpoints.len(), 1);
    assert_eq!(manifest.endpoints[0].path_template, "/api/orders/:id");

    let ts_out = dir.path().join("replay.ts");
    run(&CaptureApiArgs {
      har_path,
      origin: Some("https://app.example.com".to_owned()),
      allow_third_party: false,
      format: "ts".to_owned(),
      out: Some(ts_out.clone()),
    })
    .expect("run ts");

    let ts_raw = std::fs::read_to_string(&ts_out).expect("read ts");
    assert!(ts_raw.contains("getApiOrdersById"), "{ts_raw}");
    assert!(ts_raw.contains("AUTH_TOKEN"), "{ts_raw}");
    assert!(!ts_raw.contains("super-secret"), "{ts_raw}");
  }
}
