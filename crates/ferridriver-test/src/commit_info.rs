//! What `captureGitInfo` adds to the run's `metadata`: `ci`, `gitCommit`
//! and `gitDiff`, in the shape of Playwright's
//! `plugins/gitCommitInfoPlugin.ts`.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::config::CaptureGitInfo;

const GIT_TIMEOUT: Duration = Duration::from_secs(3);
const DIFF_LIMIT: usize = 100_000;
const SEPARATOR: &str = "---786eec917292---";

/// Add to `metadata` what `wanted` asks for of the repository at
/// `directory`. On CI both parts are captured unless turned off.
pub fn capture(metadata: &mut Map<String, Value>, wanted: CaptureGitInfo, directory: &Path) {
  let ci = ci_info(|name| std::env::var(name).ok().filter(|value| !value.is_empty()));
  let on_ci = ci.is_some();
  let base = ci.as_ref().and_then(|ci| ci["prBaseHash"].as_str()).map(str::to_string);
  if let Some(ci) = ci {
    metadata.entry("ci").or_insert(ci);
  }
  if wanted.commit.unwrap_or(on_ci)
    && let Some(commit) = commit(directory)
  {
    metadata.insert("gitCommit".into(), commit);
  }
  if wanted.diff.unwrap_or(on_ci)
    && let Some(diff) = diff(directory, on_ci, base.as_deref())
  {
    metadata.insert("gitDiff".into(), diff.into());
  }
}

fn ci_info(var: impl Fn(&str) -> Option<String>) -> Option<Value> {
  let text = |name: &str| var(name).unwrap_or_default();
  let mut info = if var("GITHUB_ACTIONS").is_some() {
    let repository = format!("{}/{}", text("GITHUB_SERVER_URL"), text("GITHUB_REPOSITORY"));
    let event: Value = var("GITHUB_EVENT_PATH")
      .and_then(|path| std::fs::read_to_string(path).ok())
      .and_then(|event| serde_json::from_str(&event).ok())
      .unwrap_or_default();
    let request = &event["pull_request"];
    json!({
      "commitHref": format!("{repository}/commit/{}", text("GITHUB_SHA")),
      "commitHash": var("GITHUB_SHA"),
      "prHref": request["number"].as_u64().map(|number| format!("{repository}/pull/{number}")),
      "prTitle": request["title"],
      "prBaseHash": request["base"]["sha"],
      "buildHref": format!("{repository}/actions/runs/{}", text("GITHUB_RUN_ID")),
    })
  } else if var("GITLAB_CI").is_some() {
    json!({
      "commitHref": format!("{}/-/commit/{}", text("CI_PROJECT_URL"), text("CI_COMMIT_SHA")),
      "commitHash": var("CI_COMMIT_SHA"),
      "buildHref": var("CI_JOB_URL"),
      "branch": var("CI_COMMIT_REF_NAME"),
    })
  } else if var("JENKINS_URL").is_some() && var("BUILD_URL").is_some() {
    json!({
      "commitHref": var("BUILD_URL"),
      "commitHash": var("GIT_COMMIT"),
      "branch": var("GIT_BRANCH"),
    })
  } else {
    return None;
  };
  if let Some(fields) = info.as_object_mut() {
    fields.retain(|_, value| !value.is_null());
  }
  Some(info)
}

fn commit(directory: &Path) -> Option<Value> {
  let format = ["%H", "%h", "%s", "%B", "%an", "%ae", "%at", "%cn", "%ce", "%ct"].join(SEPARATOR);
  let log = git(directory, &["log", "-1", &format!("--pretty=format:{format}")])?;
  let fields: Vec<&str> = log.split(SEPARATOR).collect();
  let [
    hash,
    short_hash,
    subject,
    body,
    author,
    author_email,
    author_time,
    committer,
    committer_email,
    committer_time,
  ] = fields[..]
  else {
    return None;
  };
  let milliseconds = |seconds: &str| seconds.trim().parse::<i64>().map_or(0, |seconds| seconds * 1000);
  Some(json!({
    "shortHash": short_hash,
    "hash": hash,
    "subject": subject,
    "body": body,
    "author": { "name": author, "email": author_email, "time": milliseconds(author_time) },
    "committer": { "name": committer, "email": committer_email, "time": milliseconds(committer_time) },
    "branch": git(directory, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default(),
  }))
}

/// The pull request's changes on CI, else the uncommitted ones, else the
/// last commit's.
fn diff(directory: &Path, on_ci: bool, base: Option<&str>) -> Option<String> {
  let limited = |diff: String| diff.chars().take(DIFF_LIMIT).collect::<String>();
  if let Some(base) = base {
    if git(directory, &["cat-file", "-e", &format!("{base}^{{commit}}")]).is_none() {
      let mut fetch = vec![
        "fetch",
        "origin",
        base,
        "--no-auto-maintenance",
        "--no-auto-gc",
        "--no-tags",
        "--no-recurse-submodules",
      ];
      // In a complete clone `--depth` would make the clone shallow.
      if git(directory, &["rev-parse", "--is-shallow-repository"]).as_deref() == Some("true") {
        fetch.push("--depth=1");
      }
      git(directory, &fetch);
    }
    if let Some(diff) = git(directory, &["diff", base, "HEAD"]).filter(|diff| !diff.is_empty()) {
      return Some(limited(diff));
    }
  }
  if on_ci {
    return None;
  }
  let uncommitted = git(directory, &["diff"])?;
  if uncommitted.is_empty() {
    git(directory, &["diff", "HEAD~1"]).map(limited)
  } else {
    Some(limited(uncommitted))
  }
}

/// What `git` printed, or nothing when it failed or took too long.
fn git(directory: &Path, args: &[&str]) -> Option<String> {
  let mut child = Command::new("git")
    // A credential prompt has nobody to answer it on CI.
    .args(["-c", "credential.interactive=false"])
    .args(args)
    .env("GIT_TERMINAL_PROMPT", "0")
    .current_dir(directory)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .spawn()
    .ok()?;
  let mut stdout = child.stdout.take()?;
  let output = std::thread::spawn(move || {
    let mut bytes = Vec::new();
    stdout.read_to_end(&mut bytes).map(|_| bytes)
  });
  let deadline = Instant::now() + GIT_TIMEOUT;
  let status = loop {
    match child.try_wait() {
      Ok(Some(status)) => break status,
      Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
      _ => {
        tracing::warn!(target: "ferridriver::runner", "git {} did not finish in {GIT_TIMEOUT:?}", args.join(" "));
        let _ = child.kill();
        let _ = child.wait();
        return None;
      },
    }
  };
  let bytes = output.join().ok()?.ok()?;
  status
    .success()
    .then(|| String::from_utf8_lossy(&bytes).trim().to_string())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_ci_run_links_its_commit_and_build() {
    let vars = |name: &str| {
      Some(
        match name {
          "GITHUB_ACTIONS" => "true",
          "GITHUB_SERVER_URL" => "https://example.com",
          "GITHUB_REPOSITORY" => "acme/shop",
          "GITHUB_SHA" => "abc",
          "GITHUB_RUN_ID" => "7",
          _ => return None,
        }
        .to_string(),
      )
    };
    assert_eq!(
      ci_info(vars),
      Some(json!({
        "commitHref": "https://example.com/acme/shop/commit/abc",
        "commitHash": "abc",
        "buildHref": "https://example.com/acme/shop/actions/runs/7",
      }))
    );
    assert_eq!(ci_info(|_| None), None);
  }

  #[test]
  fn outside_a_repository_there_is_no_commit() {
    let folder = tempfile::tempdir().expect("tempdir");
    assert_eq!(commit(folder.path()), None);
    assert_eq!(diff(folder.path(), false, None), None);
  }
}
