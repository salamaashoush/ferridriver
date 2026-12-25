//! The parser against the test data of Cucumber's own, which is in
//! `tests/gherkin` (<https://github.com/cucumber/gherkin/tree/main/testdata>).

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use ferridriver_bdd::feature::FeatureSet;
use ferridriver_bdd::gherkin::{Document, Ids, ParseError, Syntax, dialect, parse};
use ferridriver_bdd::scenario::expand_feature;
use serde_json::{Value, json};

/// What Cucumber says of `feature`, one message a line.
fn expected(feature: &Path, what: &str) -> Result<Value> {
  let path = format!("{}.{what}.ndjson", feature.display());
  let text = std::fs::read_to_string(&path).context(path)?;
  let messages: Result<Vec<Value>, _> = text.lines().map(serde_json::from_str).collect();
  Ok(json!(messages?))
}

fn read(source: &str, syntax: Syntax) -> Result<Result<(Document, Ids), ParseError>> {
  let english = dialect("en").context("no English")?;
  Ok(parse(source, syntax, english, Ids::default()))
}

/// Hold what `found` makes of each file of `folder` to what Cucumber says of
/// it, and report every one that is off.
fn check(folder: &str, what: &str, found: impl Fn(&Path, Syntax, &str) -> Result<Value>) -> Result<()> {
  let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/gherkin").join(folder);
  let entries: Vec<PathBuf> = std::fs::read_dir(path)?
    .map(|entry| entry.map(|entry| entry.path()))
    .collect::<Result<_, _>>()?;
  let (mut checked, mut wrong) = (0, Vec::new());
  for feature in entries {
    let Some(syntax) = Syntax::of(&feature) else {
      continue;
    };
    let name = feature.file_name().unwrap_or_default().display();
    let uri = format!("../testdata/{folder}/{name}");
    let (found, expected) = (found(&feature, syntax, &uri)?, expected(&feature, what)?);
    if found != expected {
      wrong.push(format!("{name}\n  found    {found}\n  expected {expected}"));
    }
    checked += 1;
  }
  ensure!(checked > 10, "only {checked} files");
  ensure!(wrong.is_empty(), "{} files:\n{}", wrong.len(), wrong.join("\n"));
  Ok(())
}

#[test]
fn a_valid_file_reads_as_cucumber_reads_it() -> Result<()> {
  check("good", "ast", |feature, syntax, uri| {
    let (document, _) = read(&std::fs::read_to_string(feature)?, syntax)??;
    let mut document = serde_json::to_value(document)?;
    document["uri"] = json!(uri);
    Ok(json!([{ "gherkinDocument": document }]))
  })
}

#[test]
fn a_valid_file_makes_the_scenarios_cucumber_makes_of_it() -> Result<()> {
  check("good", "pickles", |feature, _, uri| {
    let set = FeatureSet::parse(vec![feature.to_path_buf()])?;
    let scenarios = set.features.iter().flat_map(expand_feature);
    Ok(
      scenarios
        .map(|scenario| json!({ "pickle": scenario.pickle(uri) }))
        .collect(),
    )
  })
}

#[test]
fn an_invalid_file_is_refused_in_the_words_of_cucumber() -> Result<()> {
  check("bad", "errors", |feature, syntax, uri| {
    let read = read(&std::fs::read_to_string(feature)?, syntax)?;
    let problems = read.err().map_or_default(|error| error.problems);
    let messages = problems.into_iter().map(|problem| {
      let mut location = json!({ "line": problem.location.line });
      if problem.location.column > 0 {
        location["column"] = json!(problem.location.column);
      }
      json!({ "parseError": { "message": problem.to_string(), "source": { "location": location, "uri": uri } } })
    });
    Ok(messages.collect())
  })
}
