//! Lighthouse v10/v12 Performance scoring using the log-normal CDF.
//!
//! Pure-Rust implementation of Lighthouse's `computeLogNormalScore` and
//! category weight aggregation for Mobile and Desktop presets, with zero
//! external math dependencies.

use serde::{Deserialize, Serialize};

/// `erfc^{-1}(0.20) = Phi^{-1}(0.90) / sqrt(2)`, the standardized normal
/// deviate corresponding to the 90th-percentile (top 10%) Lighthouse score.
const INV_ERFC_P10: f64 = 0.906_193_802_436_823_2;

/// Lighthouse scoring curve preset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScoringPreset {
  #[default]
  Mobile,
  Desktop,
}

impl ScoringPreset {
  /// Human-readable label for reports.
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Mobile => "mobile",
      Self::Desktop => "desktop",
    }
  }
}

/// Whether performance scoring evaluates Lantern simulated metrics (matching
/// Lighthouse's default `throttlingMethod: 'simulate'`) or raw observed metrics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScoringThrottling {
  #[default]
  Simulated,
  Observed,
}

impl ScoringThrottling {
  /// Human-readable label for reports.
  #[must_use]
  pub const fn as_str(self) -> &'static str {
    match self {
      Self::Simulated => "simulated",
      Self::Observed => "observed",
    }
  }
}

/// Control points `(p10, median)` and weight for one Lighthouse metric.
#[derive(Debug, Clone, Copy)]
struct Curve {
  p10: f64,
  median: f64,
  weight: f64,
}

struct PresetCurves {
  fcp: Curve,
  si: Curve,
  lcp: Curve,
  tbt: Curve,
  cls: Curve,
}

const MOBILE_CURVES: PresetCurves = PresetCurves {
  fcp: Curve {
    p10: 1800.0,
    median: 3000.0,
    weight: 10.0,
  },
  si: Curve {
    p10: 3387.0,
    median: 5800.0,
    weight: 10.0,
  },
  lcp: Curve {
    p10: 2500.0,
    median: 4000.0,
    weight: 25.0,
  },
  tbt: Curve {
    p10: 200.0,
    median: 600.0,
    weight: 30.0,
  },
  cls: Curve {
    p10: 0.1,
    median: 0.25,
    weight: 25.0,
  },
};

const DESKTOP_CURVES: PresetCurves = PresetCurves {
  fcp: Curve {
    p10: 934.0,
    median: 1600.0,
    weight: 10.0,
  },
  si: Curve {
    p10: 1311.0,
    median: 2300.0,
    weight: 10.0,
  },
  lcp: Curve {
    p10: 1200.0,
    median: 2400.0,
    weight: 25.0,
  },
  tbt: Curve {
    p10: 150.0,
    median: 350.0,
    weight: 30.0,
  },
  cls: Curve {
    p10: 0.1,
    median: 0.25,
    weight: 25.0,
  },
};

/// Lighthouse v10/v12 Performance category score and per-metric sub-scores.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PerformanceScore {
  pub preset: ScoringPreset,
  /// Weighted score in `0..=100`, re-normalized over available metrics.
  pub overall: u8,
  /// First Contentful Paint score in `0.0..=1.0`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub fcp: Option<f64>,
  /// Largest Contentful Paint score in `0.0..=1.0`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub lcp: Option<f64>,
  /// Total Blocking Time score in `0.0..=1.0`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub tbt: Option<f64>,
  /// Cumulative Layout Shift score in `0.0..=1.0`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub cls: Option<f64>,
  /// Speed Index score in `0.0..=1.0`.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub si: Option<f64>,
}

/// Input metric values for computing a [`PerformanceScore`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ScoreInputs {
  pub fcp_ms: Option<f64>,
  pub lcp_ms: Option<f64>,
  pub tbt_ms: Option<f64>,
  pub cls: Option<f64>,
  pub si_ms: Option<f64>,
}

impl PerformanceScore {
  /// Compute the Lighthouse v10/v12 weighted score over whichever metrics
  /// are present, re-normalizing weights to sum to 100%.
  ///
  /// Returns `None` when no metrics are present.
  #[must_use]
  pub fn compute(preset: ScoringPreset, inputs: ScoreInputs) -> Option<Self> {
    let curves = match preset {
      ScoringPreset::Mobile => &MOBILE_CURVES,
      ScoringPreset::Desktop => &DESKTOP_CURVES,
    };

    let fcp = inputs
      .fcp_ms
      .map(|v| log_normal_score(v, curves.fcp.p10, curves.fcp.median));
    let lcp = inputs
      .lcp_ms
      .map(|v| log_normal_score(v, curves.lcp.p10, curves.lcp.median));
    let tbt = inputs
      .tbt_ms
      .map(|v| log_normal_score(v, curves.tbt.p10, curves.tbt.median));
    let cls = inputs
      .cls
      .map(|v| log_normal_score(v, curves.cls.p10, curves.cls.median));
    let si = inputs
      .si_ms
      .map(|v| log_normal_score(v, curves.si.p10, curves.si.median));

    let pairs = [
      (fcp, curves.fcp.weight),
      (si, curves.si.weight),
      (lcp, curves.lcp.weight),
      (tbt, curves.tbt.weight),
      (cls, curves.cls.weight),
    ];

    let mut weighted_sum = 0.0;
    let mut total_weight = 0.0;
    for (score, weight) in pairs {
      if let Some(s) = score {
        weighted_sum += s * weight;
        total_weight += weight;
      }
    }
    if total_weight <= 0.0 {
      return None;
    }

    let overall = score_to_u8(weighted_sum / total_weight);
    Some(Self {
      preset,
      overall,
      fcp,
      lcp,
      tbt,
      cls,
      si,
    })
  }
}

/// Complementary error function `erfc(x)` using Abramowitz & Stegun 7.1.26.
///
/// Maximum absolute error is `1.5e-7` across all real `x`.
#[must_use]
pub fn erfc(x: f64) -> f64 {
  const P: f64 = 0.327_591_1;
  const A1: f64 = 0.254_829_592;
  const A2: f64 = -0.284_496_736;
  const A3: f64 = 1.421_413_741;
  const A4: f64 = -1.453_152_027;
  const A5: f64 = 1.061_405_429;

  let ax = x.abs();
  let t = 1.0 / (1.0 + P * ax);
  let poly = ((((A5 * t + A4) * t + A3) * t + A2) * t + A1) * t;
  let positive = poly * (-ax * ax).exp();
  if x >= 0.0 { positive } else { 2.0 - positive }
}

/// Lighthouse log-normal complementary CDF score in `0.0..=1.0`.
///
/// - `value <= 0.0` yields `1.0`
/// - `value == p10` yields `~0.90`
/// - `value == median` yields `0.50`
#[must_use]
pub fn log_normal_score(value: f64, p10: f64, median: f64) -> f64 {
  if value <= 0.0 {
    return 1.0;
  }
  if !value.is_finite() || p10 <= 0.0 || median <= p10 {
    return 0.0;
  }
  let denom = (median / p10).ln();
  let z = (value / median).ln() / denom * INV_ERFC_P10;
  (0.5 * erfc(z)).clamp(0.0, 1.0)
}

#[expect(
  clippy::cast_possible_truncation,
  clippy::cast_sign_loss,
  reason = "input is clamped to 0.0..=100.0 and rounded before casting to u8"
)]
fn score_to_u8(normalized: f64) -> u8 {
  (normalized.clamp(0.0, 1.0) * 100.0).round() as u8
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn log_normal_control_points_match_lighthouse() {
    // 0 -> 1.0 (100)
    assert!((log_normal_score(0.0, 2500.0, 4000.0) - 1.0).abs() < 1e-9);
    // p10 -> 0.90 (90)
    assert!((log_normal_score(2500.0, 2500.0, 4000.0) - 0.90).abs() < 1e-5);
    assert!((log_normal_score(1800.0, 1800.0, 3000.0) - 0.90).abs() < 1e-5);
    assert!((log_normal_score(0.1, 0.1, 0.25) - 0.90).abs() < 1e-5);
    // median -> 0.50 (50)
    assert!((log_normal_score(4000.0, 2500.0, 4000.0) - 0.50).abs() < 1e-6);
    assert!((log_normal_score(600.0, 200.0, 600.0) - 0.50).abs() < 1e-6);
    assert!((log_normal_score(0.25, 0.1, 0.25) - 0.50).abs() < 1e-6);
  }

  #[test]
  fn mobile_and_desktop_presets_score_p10_and_median_and_zero() {
    let mobile_p10 = PerformanceScore::compute(
      ScoringPreset::Mobile,
      ScoreInputs {
        fcp_ms: Some(1800.0),
        lcp_ms: Some(2500.0),
        tbt_ms: Some(200.0),
        cls: Some(0.1),
        si_ms: Some(3387.0),
      },
    );
    assert_eq!(mobile_p10.as_ref().map(|s| s.overall), Some(90));

    let mobile_median = PerformanceScore::compute(
      ScoringPreset::Mobile,
      ScoreInputs {
        fcp_ms: Some(3000.0),
        lcp_ms: Some(4000.0),
        tbt_ms: Some(600.0),
        cls: Some(0.25),
        si_ms: Some(5800.0),
      },
    );
    assert_eq!(mobile_median.as_ref().map(|s| s.overall), Some(50));

    let mobile_zero = PerformanceScore::compute(
      ScoringPreset::Mobile,
      ScoreInputs {
        fcp_ms: Some(0.0),
        lcp_ms: Some(0.0),
        tbt_ms: Some(0.0),
        cls: Some(0.0),
        si_ms: None,
      },
    );
    assert_eq!(mobile_zero.as_ref().map(|s| s.overall), Some(100));

    // Desktop preset without SI re-normalizes remaining 90% weight cleanly.
    let desktop_p10 = PerformanceScore::compute(
      ScoringPreset::Desktop,
      ScoreInputs {
        fcp_ms: Some(934.0),
        lcp_ms: Some(1200.0),
        tbt_ms: Some(150.0),
        cls: Some(0.1),
        si_ms: None,
      },
    );
    assert_eq!(desktop_p10.as_ref().map(|s| s.overall), Some(90));

    let desktop_median = PerformanceScore::compute(
      ScoringPreset::Desktop,
      ScoreInputs {
        fcp_ms: Some(1600.0),
        lcp_ms: Some(2400.0),
        tbt_ms: Some(350.0),
        cls: Some(0.25),
        si_ms: None,
      },
    );
    assert_eq!(desktop_median.as_ref().map(|s| s.overall), Some(50));
  }

  #[test]
  fn empty_inputs_return_none() {
    assert!(PerformanceScore::compute(ScoringPreset::Mobile, ScoreInputs::default()).is_none());
  }
}
