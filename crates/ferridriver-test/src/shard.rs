//! Deterministic sharding for distributing tests across CI machines.
//!
//! The unit of sharding is what must run together: a serial group (every
//! suite naming one serial scope) moves as a whole, and every other test
//! moves alone. A unit is keyed by its group key or the test's stable id,
//! both computed from the config-root-relative file, so two machines with
//! different working directories agree on every assignment.

use rustc_hash::FxHashMap;

use crate::model::{ShardInfo, TestPlan};

/// Where each unit of `plan` goes: the shard an explicit assignment names
/// for any of its tests, else the hash of its key.
///
/// # Errors
/// When the assignment puts two tests of one serial group on different
/// shards; running either half alone would break the group.
pub(crate) fn filter_by_shard(
  plan: &mut TestPlan,
  shard: &ShardInfo,
  project: &str,
  assignment: Option<&FxHashMap<String, u32>>,
) -> Result<(), String> {
  let fully_parallel = plan.fully_parallel;
  let mut groups: FxHashMap<String, Option<u32>> = FxHashMap::default();
  if let Some(assignment) = assignment {
    for suite in &plan.suites {
      let Some(key) = suite.group_key(project, fully_parallel) else {
        continue;
      };
      let entry = groups.entry(key.clone()).or_default();
      for test in &suite.tests {
        let Some(&assigned) = assignment.get(&test.id.stable_id(project)) else {
          continue;
        };
        match *entry {
          Some(existing) if existing != assigned => {
            return Err(format!(
              "--shard-assignment splits the serial group `{key}` across shards {existing} and {assigned}; \
               a serial group runs on one shard"
            ));
          },
          _ => *entry = Some(assigned),
        }
      }
    }
  }

  for suite in &mut plan.suites {
    match suite.group_key(project, fully_parallel) {
      Some(key) => {
        let target = groups
          .get(&key)
          .copied()
          .flatten()
          .unwrap_or_else(|| hashed_shard(&key, shard.total));
        if target != shard.current {
          suite.tests.clear();
        }
      },
      None => suite.tests.retain(|test| {
        let id = test.id.stable_id(project);
        let target = assignment
          .and_then(|assignment| assignment.get(&id).copied())
          .unwrap_or_else(|| hashed_shard(&id, shard.total));
        target == shard.current
      }),
    }
  }
  plan.suites.retain(|s| !s.tests.is_empty());
  plan.total_tests = plan.suites.iter().map(|s| s.tests.len()).sum();
  plan.shard = Some(shard.clone());
  Ok(())
}

/// The 1-based shard a key hashes to. SHA-1 rather than the process hasher:
/// the answer has to be the same on every platform and every build.
fn hashed_shard(key: &str, total: u32) -> u32 {
  let digest = ferridriver::tracing::sha1_hex(key.as_bytes());
  let value = u64::from_str_radix(crate::model::hex_prefix(&digest, 16), 16).unwrap_or_default();
  let index = value % u64::from(total.max(1));
  u32::try_from(index).unwrap_or_default() + 1
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::model::{ExpectedStatus, SuiteMode, SuiteScope, TestCase, TestId, TestSuite};

  fn case(file: &str, suite: &str, name: &str) -> TestCase {
    TestCase {
      prepare: None,
      option_fixtures: None,
      id: TestId {
        file: file.into(),
        suite: Some(format!("{file}::{suite}")),
        name: name.into(),
        root_path: Some(file.into()),
        ..TestId::default()
      },
      test_fn: std::sync::Arc::new(|_| Box::pin(async { Ok(()) })),
      fixture_requests: Vec::new(),
      annotations: Vec::new(),
      timeout: None,
      retries: None,
      expected_status: ExpectedStatus::Pass,
      use_options: None,
      metadata: None,
    }
  }

  fn suite(file: &str, scope: SuiteScope, tests: &[&str]) -> TestSuite {
    TestSuite {
      name: scope.label.clone(),
      file: file.into(),
      tests: tests.iter().map(|t| case(file, &scope.label, t)).collect(),
      annotations: Vec::new(),
      scope: std::sync::Arc::new(scope),
    }
  }

  fn scope(label: &str, mode: Option<SuiteMode>) -> SuiteScope {
    SuiteScope {
      key: label.into(),
      label: label.into(),
      mode,
      ..SuiteScope::default()
    }
  }

  fn plan(suites: Vec<TestSuite>) -> TestPlan {
    let total_tests = suites.iter().map(|s| s.tests.len()).sum();
    TestPlan {
      suites,
      total_tests,
      fully_parallel: true,
      ..TestPlan::default()
    }
  }

  fn corpus() -> TestPlan {
    let parallel: Vec<String> = (0..40).map(|i| format!("p{i}")).collect();
    let parallel: Vec<&str> = parallel.iter().map(String::as_str).collect();
    let checkout = scope("checkout", Some(SuiteMode::Serial));
    let nested = SuiteScope {
      parent: Some(std::sync::Arc::new(checkout.clone())),
      ..scope("checkout > pay", None)
    };
    plan(vec![
      suite("a.spec.ts", scope("loose", None), &parallel),
      suite("b.spec.ts", checkout, &["s1", "s2", "s3"]),
      suite("b.spec.ts", nested, &["s4", "s5"]),
    ])
  }

  #[test]
  fn a_file_stays_whole_unless_its_tests_may_run_at_once() {
    let holding = |fully_parallel: bool| {
      let shards = (1..=4).map(|current| {
        let mut p = TestPlan {
          fully_parallel,
          ..corpus()
        };
        filter_by_shard(&mut p, &ShardInfo { current, total: 4 }, "", None).expect("shard");
        names(&p).iter().any(|name| name.starts_with('p'))
      });
      shards.filter(|holds| *holds).count()
    };
    assert_eq!(holding(false), 1);
    assert_eq!(holding(true), 4);
  }

  fn names(plan: &TestPlan) -> Vec<String> {
    plan
      .suites
      .iter()
      .flat_map(|s| s.tests.iter().map(|t| t.id.name.clone()))
      .collect()
  }

  fn shard_of(total: u32, assignment: Option<&FxHashMap<String, u32>>) -> Vec<Vec<String>> {
    (1..=total)
      .map(|current| {
        let mut p = corpus();
        filter_by_shard(&mut p, &ShardInfo { current, total }, "", assignment).expect("shard");
        names(&p)
      })
      .collect()
  }

  #[test]
  fn every_test_lands_on_exactly_one_shard() {
    let shards = shard_of(3, None);
    let mut all: Vec<String> = shards.concat();
    all.sort();
    let mut expected = names(&corpus());
    expected.sort();
    assert_eq!(all, expected);
  }

  #[test]
  fn a_serial_group_with_nested_suites_stays_whole() {
    for total in 2..=6 {
      let shards = shard_of(total, None);
      let holding: Vec<&Vec<String>> = shards.iter().filter(|s| s.iter().any(|n| n.starts_with('s'))).collect();
      assert_eq!(
        holding.len(),
        1,
        "group split across shards at total {total}: {shards:?}"
      );
      let group: Vec<&String> = holding[0].iter().filter(|n| n.starts_with('s')).collect();
      assert_eq!(group.len(), 5);
    }
  }

  #[test]
  fn an_assignment_moves_a_test_and_its_whole_group() {
    let corpus = corpus();
    let id = |name: &str| {
      corpus
        .suites
        .iter()
        .flat_map(|s| &s.tests)
        .find(|t| t.id.name == name)
        .map(|t| t.id.stable_id(""))
        .expect("test")
    };
    let assignment: FxHashMap<String, u32> = [(id("p7"), 2), (id("s4"), 3)].into_iter().collect();
    let shards = shard_of(3, Some(&assignment));
    assert!(shards[1].contains(&"p7".to_string()));
    for name in ["s1", "s2", "s3", "s4", "s5"] {
      assert!(
        shards[2].contains(&name.to_string()),
        "{name} not on shard 3: {shards:?}"
      );
    }
  }

  #[test]
  fn an_assignment_that_splits_a_group_is_refused() {
    let corpus = corpus();
    let id = |name: &str| {
      corpus
        .suites
        .iter()
        .flat_map(|s| &s.tests)
        .find(|t| t.id.name == name)
        .map(|t| t.id.stable_id(""))
        .expect("test")
    };
    let assignment: FxHashMap<String, u32> = [(id("s1"), 1), (id("s5"), 2)].into_iter().collect();
    let mut p = corpus.clone();
    let error =
      filter_by_shard(&mut p, &ShardInfo { current: 1, total: 2 }, "", Some(&assignment)).expect_err("split group");
    assert!(error.contains("b.spec.ts > checkout"), "{error}");
  }

  #[test]
  fn the_shard_does_not_depend_on_the_working_directory() {
    // Same root-relative path, different working-directory paths.
    let mut from_root = corpus();
    let mut from_sub = corpus();
    for suite in &mut from_sub.suites {
      for test in &mut suite.tests {
        let file = format!("../repo/{}", test.id.file);
        test.id.suite = test.id.suite.as_ref().map(|s| s.replacen(&test.id.file, &file, 1));
        test.id.file = file;
      }
    }
    let info = ShardInfo { current: 2, total: 4 };
    filter_by_shard(&mut from_root, &info, "", None).expect("shard");
    filter_by_shard(&mut from_sub, &info, "", None).expect("shard");
    assert_eq!(names(&from_root), names(&from_sub));
  }
}
