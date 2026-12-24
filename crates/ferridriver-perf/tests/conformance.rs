//! Offline Lighthouse v12/v13 Performance scoring and Lantern simulation
//! conformance suite.
//!
//! Runs fast and completely offline (no browser required) against exact
//! Lighthouse log-normal curve control points, metric weights, and real
//! recorded Chrome traces under `tests/fixtures/*.json.gz`.

use std::io::Read;
use std::path::PathBuf;

use ferridriver_perf::scoring::log_normal_score;
use ferridriver_perf::{
  AnalyzeOptions, PerformanceScore, Report, ScoreInputs, ScoringPreset, ScoringThrottling, analyze_json_with_options,
};

const LOAD_FIXTURES_WITH_LCP: [&str; 3] = ["plain-load", "redirect-and-shift", "interaction-and-thrash"];
const ALL_FIXTURES: [&str; 4] = [
  "plain-load",
  "redirect-and-shift",
  "fonts-and-selectors",
  "interaction-and-thrash",
];

fn read_trace(name: &str) -> Result<Vec<u8>, String> {
  let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
    .join("tests/fixtures")
    .join(format!("{name}.json.gz"));
  let file = std::fs::File::open(&path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
  let mut trace = Vec::new();
  flate2::read::GzDecoder::new(file)
    .read_to_end(&mut trace)
    .map_err(|e| format!("cannot decompress {}: {e}", path.display()))?;
  Ok(trace)
}

fn analyze_fixture(name: &str, preset: ScoringPreset, throttling: ScoringThrottling) -> Result<Report, String> {
  let bytes = read_trace(name)?;
  let opts = AnalyzeOptions {
    preset,
    throttling,
    coverage: None,
  };
  analyze_json_with_options(&bytes, &opts).map_err(|e| format!("{name} failed to analyze: {e}"))
}

fn assert_near(actual: f64, expected: f64, tol: f64, label: &str) {
  assert!(
    (actual - expected).abs() <= tol,
    "{label}: expected {expected} +/- {tol}, got {actual}"
  );
}

#[test]
fn lighthouse_v12_v13_curve_control_points_conform() {
  // (label, p10, median)
  let mobile_curves = [
    ("mobile FCP", 1800.0, 3000.0),
    ("mobile SI", 3387.0, 5800.0),
    ("mobile LCP", 2500.0, 4000.0),
    ("mobile TBT", 200.0, 600.0),
    ("mobile CLS", 0.1, 0.25),
  ];
  let desktop_curves = [
    ("desktop FCP", 934.0, 1600.0),
    ("desktop SI", 1311.0, 2300.0),
    ("desktop LCP", 1200.0, 2400.0),
    ("desktop TBT", 150.0, 350.0),
    ("desktop CLS", 0.1, 0.25),
  ];

  for (label, p10, median) in mobile_curves.into_iter().chain(desktop_curves) {
    assert_near(log_normal_score(0.0, p10, median), 1.0, 1e-9, &format!("{label} zero"));
    assert_near(log_normal_score(p10, p10, median), 0.90, 0.002, &format!("{label} p10"));
    assert_near(
      log_normal_score(median, p10, median),
      0.50,
      0.002,
      &format!("{label} median"),
    );
  }
}

#[test]
fn lighthouse_v12_v13_reference_points_conform() -> Result<(), String> {
  let fcp = |v| ScoreInputs {
    fcp_ms: Some(v),
    ..ScoreInputs::default()
  };
  let lcp = |v| ScoreInputs {
    lcp_ms: Some(v),
    ..ScoreInputs::default()
  };
  let tbt = |v| ScoreInputs {
    tbt_ms: Some(v),
    ..ScoreInputs::default()
  };
  let cls = |v| ScoreInputs {
    cls: Some(v),
    ..ScoreInputs::default()
  };

  let reference_cases = [
    ("mobile FCP 1800ms -> 90", ScoringPreset::Mobile, fcp(1800.0), 90),
    ("mobile FCP 3000ms -> 50", ScoringPreset::Mobile, fcp(3000.0), 50),
    ("mobile LCP 2500ms -> 90", ScoringPreset::Mobile, lcp(2500.0), 90),
    ("mobile LCP 4000ms -> 50", ScoringPreset::Mobile, lcp(4000.0), 50),
    ("mobile TBT 200ms -> 90", ScoringPreset::Mobile, tbt(200.0), 90),
    ("mobile TBT 600ms -> 50", ScoringPreset::Mobile, tbt(600.0), 50),
    ("CLS 0.1 -> 90", ScoringPreset::Mobile, cls(0.1), 90),
    ("CLS 0.25 -> 50", ScoringPreset::Mobile, cls(0.25), 50),
    ("desktop FCP 934ms -> 90", ScoringPreset::Desktop, fcp(934.0), 90),
    ("desktop FCP 1600ms -> 50", ScoringPreset::Desktop, fcp(1600.0), 50),
    ("desktop LCP 1200ms -> 90", ScoringPreset::Desktop, lcp(1200.0), 90),
    ("desktop LCP 2400ms -> 50", ScoringPreset::Desktop, lcp(2400.0), 50),
    ("desktop TBT 150ms -> 90", ScoringPreset::Desktop, tbt(150.0), 90),
    ("desktop TBT 350ms -> 50", ScoringPreset::Desktop, tbt(350.0), 50),
  ];

  for (label, preset, inputs, expected) in reference_cases {
    let score = PerformanceScore::compute(preset, inputs).ok_or_else(|| format!("{label}: returned None"))?;
    assert_eq!(score.overall, expected, "{label}");
  }
  Ok(())
}

#[test]
fn lighthouse_v12_v13_metric_weights_renormalize_without_speed_index() -> Result<(), String> {
  // Without Speed Index (weight 10), remaining weights are:
  // FCP = 10, LCP = 25, TBT = 30, CLS = 25 -> total = 90.
  // Setting one metric to median (0.50) and the others to 0.0 (1.00) yields:
  // overall = round(100 * (90 - 0.5 * weight) / 90).
  let cases = [
    (
      "FCP weight 10/90",
      ScoreInputs {
        fcp_ms: Some(3000.0),
        lcp_ms: Some(0.0),
        tbt_ms: Some(0.0),
        cls: Some(0.0),
        si_ms: None,
      },
      94, // 85 / 90 = 94.44%
    ),
    (
      "LCP weight 25/90",
      ScoreInputs {
        fcp_ms: Some(0.0),
        lcp_ms: Some(4000.0),
        tbt_ms: Some(0.0),
        cls: Some(0.0),
        si_ms: None,
      },
      86, // 77.5 / 90 = 86.11%
    ),
    (
      "TBT weight 30/90",
      ScoreInputs {
        fcp_ms: Some(0.0),
        lcp_ms: Some(0.0),
        tbt_ms: Some(600.0),
        cls: Some(0.0),
        si_ms: None,
      },
      83, // 75 / 90 = 83.33%
    ),
    (
      "CLS weight 25/90",
      ScoreInputs {
        fcp_ms: Some(0.0),
        lcp_ms: Some(0.0),
        tbt_ms: Some(0.0),
        cls: Some(0.25),
        si_ms: None,
      },
      86, // 77.5 / 90 = 86.11%
    ),
  ];

  for (label, inputs, expected) in cases {
    let score =
      PerformanceScore::compute(ScoringPreset::Mobile, inputs).ok_or_else(|| format!("{label}: returned None"))?;
    assert_eq!(score.overall, expected, "{label}");
  }

  // With SI included, total weight is 100 (FCP 10, SI 10, LCP 25, TBT 30, CLS 25).
  let tbt_only_median = PerformanceScore::compute(
    ScoringPreset::Mobile,
    ScoreInputs {
      fcp_ms: Some(0.0),
      lcp_ms: Some(0.0),
      tbt_ms: Some(600.0),
      cls: Some(0.0),
      si_ms: Some(0.0),
    },
  )
  .ok_or("tbt_only_median returned None")?;
  assert_eq!(tbt_only_median.overall, 85, "TBT weight 30/100");
  Ok(())
}

#[test]
fn a_report_reads_back_from_its_json_and_renders_the_same() -> Result<(), String> {
  for fixture in ALL_FIXTURES {
    for throttling in [ScoringThrottling::Simulated, ScoringThrottling::Observed] {
      let report = analyze_fixture(fixture, ScoringPreset::Mobile, throttling)?;
      let json = serde_json::to_string(&report).map_err(|e| e.to_string())?;
      let read: ferridriver_perf::Report = serde_json::from_str(&json).map_err(|e| format!("{fixture}: {e}"))?;
      assert_eq!(read.to_markdown(5), report.to_markdown(5), "{fixture}");
    }
  }
  Ok(())
}

#[test]
fn default_scoring_uses_lantern_simulated_metrics_and_preserves_observed_score() -> Result<(), String> {
  assert_eq!(AnalyzeOptions::default().throttling, ScoringThrottling::Simulated);

  for fixture in ALL_FIXTURES {
    let simulated_report = analyze_fixture(fixture, ScoringPreset::Mobile, ScoringThrottling::Simulated)?;
    let observed_report = analyze_fixture(fixture, ScoringPreset::Mobile, ScoringThrottling::Observed)?;

    // `ScoringThrottling::Observed` must match `observed_score` on both reports.
    assert_eq!(
      observed_report.score, observed_report.observed_score,
      "{fixture}: observed mode score should equal observed_score"
    );
    assert_eq!(
      simulated_report.observed_score, observed_report.observed_score,
      "{fixture}: observed_score must be independent of throttling mode"
    );

    let obs_md = observed_report.to_markdown(3);
    assert!(
      obs_md.contains("- Throttling: observed"),
      "{fixture}: observed markdown should label throttling as observed:\n{obs_md}"
    );

    if let Some(sim) = simulated_report.simulated.as_ref() {
      let expected_sim_score = PerformanceScore::compute(
        ScoringPreset::Mobile,
        ScoreInputs {
          fcp_ms: sim.fcp_ms.or(simulated_report.metrics.first_contentful_paint),
          lcp_ms: sim.lcp_ms.or(simulated_report.metrics.largest_contentful_paint),
          tbt_ms: sim.tbt_ms.or(simulated_report.metrics.total_blocking_time),
          cls: Some(simulated_report.metrics.cumulative_layout_shift),
          si_ms: None,
        },
      );
      assert_eq!(
        simulated_report.score, expected_sim_score,
        "{fixture}: default simulated score must come from Lantern simulated metrics"
      );

      // On real fast-network traces, Mobile Slow 4G simulated FCP/LCP must
      // strictly exceed raw observed FCP/LCP, so the simulated FCP sub-score
      // must differ from the raw observed FCP sub-score.
      let sim_score = simulated_report
        .score
        .as_ref()
        .ok_or_else(|| format!("{fixture}: missing simulated score"))?;
      let obs_score = simulated_report
        .observed_score
        .as_ref()
        .ok_or_else(|| format!("{fixture}: missing observed score"))?;
      assert_ne!(
        sim_score.fcp, obs_score.fcp,
        "{fixture}: simulated score should not use raw observed localhost FCP"
      );

      let sim_md = simulated_report.to_markdown(3);
      assert!(
        sim_md.contains("- Throttling: simulated (mobile-slow-4g)"),
        "{fixture}: simulated markdown should report mobile-slow-4g:\n{sim_md}"
      );
      assert!(
        sim_md.contains("(simulated:"),
        "{fixture}: simulated markdown should show simulated metrics beside observed metrics:\n{sim_md}"
      );
    } else {
      // Fixtures without LCP (e.g. fonts-and-selectors) cannot build a Lantern
      // context and must cleanly fall back to observed_score.
      assert_eq!(
        simulated_report.score, simulated_report.observed_score,
        "{fixture}: without Lantern simulation, score should fall back to observed_score"
      );
    }
  }
  Ok(())
}

#[test]
fn desktop_simulated_score_and_paints_beat_or_match_mobile_on_every_load_trace() -> Result<(), String> {
  for fixture in LOAD_FIXTURES_WITH_LCP {
    let mobile = analyze_fixture(fixture, ScoringPreset::Mobile, ScoringThrottling::Simulated)?;
    let desktop = analyze_fixture(fixture, ScoringPreset::Desktop, ScoringThrottling::Simulated)?;

    let mobile_sim = mobile
      .simulated
      .as_ref()
      .ok_or_else(|| format!("{fixture}: missing mobile simulated metrics"))?;
    let desktop_sim = desktop
      .simulated
      .as_ref()
      .ok_or_else(|| format!("{fixture}: missing desktop simulated metrics"))?;

    let first_paint_mobile = mobile_sim
      .fcp_ms
      .ok_or_else(|| format!("{fixture}: missing mobile simulated FCP"))?;
    let first_paint_desktop = desktop_sim
      .fcp_ms
      .ok_or_else(|| format!("{fixture}: missing desktop simulated FCP"))?;
    let largest_paint_mobile = mobile_sim
      .lcp_ms
      .ok_or_else(|| format!("{fixture}: missing mobile simulated LCP"))?;
    let largest_paint_desktop = desktop_sim
      .lcp_ms
      .ok_or_else(|| format!("{fixture}: missing desktop simulated LCP"))?;

    assert!(
      first_paint_desktop <= first_paint_mobile,
      "{fixture}: desktop simulated FCP ({first_paint_desktop}) should be <= mobile ({first_paint_mobile})"
    );
    assert!(
      largest_paint_desktop <= largest_paint_mobile,
      "{fixture}: desktop simulated LCP ({largest_paint_desktop}) should be <= mobile ({largest_paint_mobile})"
    );

    let mobile_score = mobile
      .score
      .as_ref()
      .ok_or_else(|| format!("{fixture}: missing mobile score"))?;
    let desktop_score = desktop
      .score
      .as_ref()
      .ok_or_else(|| format!("{fixture}: missing desktop score"))?;

    assert!(
      desktop_score.overall >= mobile_score.overall,
      "{fixture}: desktop simulated score ({}) should be >= mobile ({})",
      desktop_score.overall,
      mobile_score.overall
    );
  }
  Ok(())
}

#[test]
fn interaction_and_thrash_produces_nonzero_simulated_tbt_under_mobile_cpu_slowdown() -> Result<(), String> {
  let mobile = analyze_fixture(
    "interaction-and-thrash",
    ScoringPreset::Mobile,
    ScoringThrottling::Simulated,
  )?;
  let desktop = analyze_fixture(
    "interaction-and-thrash",
    ScoringPreset::Desktop,
    ScoringThrottling::Simulated,
  )?;

  let mobile_tbt = mobile
    .simulated
    .as_ref()
    .and_then(|s| s.tbt_ms)
    .ok_or("interaction-and-thrash missing mobile simulated TBT")?;
  let desktop_sim_tbt = desktop
    .simulated
    .as_ref()
    .and_then(|s| s.tbt_ms)
    .ok_or("interaction-and-thrash missing desktop simulated TBT")?;
  let observed_tbt = mobile.metrics.total_blocking_time.unwrap_or(0.0);

  assert!(
    mobile_tbt > 0.0,
    "expected non-zero mobile simulated TBT under 4x CPU slowdown, got {mobile_tbt}"
  );
  assert!(
    mobile_tbt >= desktop_sim_tbt,
    "mobile simulated TBT ({mobile_tbt}) should be >= desktop simulated TBT ({desktop_sim_tbt})"
  );
  assert!(
    mobile_tbt >= observed_tbt,
    "mobile simulated TBT ({mobile_tbt}) should be >= observed unthrottled TBT ({observed_tbt})"
  );
  Ok(())
}
