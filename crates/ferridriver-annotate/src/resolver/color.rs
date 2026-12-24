//! CSS colours: reading, layering and contrast.

use super::layout::round2;

/// RGBA color with RGB channels in `0.0..=255.0` and alpha in `0.0..=1.0`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RgbaColor {
  pub r: f64,
  pub g: f64,
  pub b: f64,
  pub a: f64,
}

/// Parse common CSS color literals (`rgb(...)`, `rgba(...)`, space-separated Color 4 `rgb(r g b / a)`,
/// `#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`, `transparent`, `white`, `black`, `oklch(...)`,
/// `oklab(...)`, `color(srgb ...)`). Colors outside sRGB are clipped to it.
#[must_use]
pub fn parse_css_color(raw: &str) -> Option<RgbaColor> {
  let trimmed = raw.trim();
  if trimmed.eq_ignore_ascii_case("transparent") {
    return Some(RgbaColor {
      r: 0.0,
      g: 0.0,
      b: 0.0,
      a: 0.0,
    });
  }
  if trimmed.eq_ignore_ascii_case("white") {
    return Some(RgbaColor {
      r: 255.0,
      g: 255.0,
      b: 255.0,
      a: 1.0,
    });
  }
  if trimmed.eq_ignore_ascii_case("black") {
    return Some(RgbaColor {
      r: 0.0,
      g: 0.0,
      b: 0.0,
      a: 1.0,
    });
  }

  if let Some(hex) = trimmed.strip_prefix('#') {
    return parse_hex_color(hex);
  }

  let lower = trimmed.to_ascii_lowercase();
  if let Some(color) = parse_css_color4(&lower) {
    return Some(color);
  }
  let inner = lower
    .strip_prefix("rgba(")
    .or_else(|| lower.strip_prefix("rgb("))
    .and_then(|s| s.strip_suffix(')'))?;

  if inner.contains(',') {
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if !(3..=4).contains(&parts.len()) {
      return None;
    }
    let r = parse_rgb_channel(parts[0])?;
    let g = parse_rgb_channel(parts[1])?;
    let b = parse_rgb_channel(parts[2])?;
    let a = if let Some(&alpha_str) = parts.get(3) {
      parse_alpha(alpha_str)?
    } else {
      1.0
    };
    return Some(RgbaColor { r, g, b, a });
  }

  // CSS Color 4 space-separated syntax: `rgb(255 128 0 / 50%)`.
  let (rgb_part, alpha_part) = match inner.split_once('/') {
    Some((lhs, rhs)) => (lhs.trim(), Some(rhs.trim())),
    None => (inner.trim(), None),
  };
  let parts: Vec<&str> = rgb_part.split_whitespace().collect();
  if parts.len() != 3 {
    return None;
  }
  let r = parse_rgb_channel(parts[0])?;
  let g = parse_rgb_channel(parts[1])?;
  let b = parse_rgb_channel(parts[2])?;
  let a = match alpha_part {
    Some(alpha_str) => parse_alpha(alpha_str)?,
    None => 1.0,
  };
  Some(RgbaColor { r, g, b, a })
}

/// The CSS Color 4 notations Chromium keeps in computed values instead of converting to `rgb()`.
fn parse_css_color4(lower: &str) -> Option<RgbaColor> {
  let (function, rest) = lower.split_once('(')?;
  let (components, alpha) = match rest.strip_suffix(')')?.split_once('/') {
    Some((components, alpha)) => (components, parse_alpha(alpha.trim())?),
    None => (rest.strip_suffix(')')?, 1.0),
  };
  let mut parts = components.split_whitespace();
  if function == "color" && parts.next()? != "srgb" {
    return None;
  }
  let mut component = |percent_scale: f64| -> Option<f64> {
    let raw = parts.next()?;
    if raw == "none" {
      return Some(0.0);
    }
    match raw.strip_suffix('%') {
      Some(pct) => pct.parse::<f64>().ok().map(|v| v / 100.0 * percent_scale),
      None => raw.trim_end_matches("deg").parse().ok(),
    }
  };
  let [r, g, b] = match function {
    "color" => [component(1.0)?, component(1.0)?, component(1.0)?],
    "oklab" => oklab_to_srgb(component(1.0)?, component(0.4)?, component(0.4)?),
    "oklch" => {
      let (lightness, chroma, hue) = (component(1.0)?, component(0.4)?, component(1.0)?.to_radians());
      oklab_to_srgb(lightness, chroma * hue.cos(), chroma * hue.sin())
    },
    _ => return None,
  };
  let channel = |v: f64| (v * 255.0).clamp(0.0, 255.0);
  Some(RgbaColor {
    r: channel(r),
    g: channel(g),
    b: channel(b),
    a: alpha,
  })
}

/// Convert `OKLab` to gamma-encoded sRGB (CSS Color 4 sample matrices).
fn oklab_to_srgb(lightness: f64, green_red: f64, blue_yellow: f64) -> [f64; 3] {
  let long = (lightness + 0.396_337_777_4 * green_red + 0.215_803_757_3 * blue_yellow).powi(3);
  let medium = (lightness - 0.105_561_345_8 * green_red - 0.063_854_172_8 * blue_yellow).powi(3);
  let short = (lightness - 0.089_484_177_5 * green_red - 1.291_485_548_0 * blue_yellow).powi(3);
  [
    4.076_741_662_1 * long - 3.307_711_591_3 * medium + 0.230_969_929_2 * short,
    -1.268_438_004_6 * long + 2.609_757_401_1 * medium - 0.341_319_396_5 * short,
    -0.004_196_086_3 * long - 0.703_418_614_7 * medium + 1.707_614_700_9 * short,
  ]
  .map(|linear| {
    if linear <= 0.003_130_8 {
      linear * 12.92
    } else {
      1.055 * linear.powf(1.0 / 2.4) - 0.055
    }
  })
}

fn parse_hex_color(hex: &str) -> Option<RgbaColor> {
  let bytes = hex.as_bytes();
  let nibble = |b: u8| -> Option<u8> {
    match b {
      b'0'..=b'9' => Some(b - b'0'),
      b'a'..=b'f' => Some(b - b'a' + 10),
      b'A'..=b'F' => Some(b - b'A' + 10),
      _ => None,
    }
  };
  let pair = |a: u8, b: u8| -> Option<f64> { Some(f64::from((nibble(a)? << 4) | nibble(b)?)) };
  let dup = |a: u8| -> Option<f64> {
    let n = nibble(a)?;
    Some(f64::from((n << 4) | n))
  };

  match bytes.len() {
    3 => Some(RgbaColor {
      r: dup(bytes[0])?,
      g: dup(bytes[1])?,
      b: dup(bytes[2])?,
      a: 1.0,
    }),
    4 => Some(RgbaColor {
      r: dup(bytes[0])?,
      g: dup(bytes[1])?,
      b: dup(bytes[2])?,
      a: dup(bytes[3])? / 255.0,
    }),
    6 => Some(RgbaColor {
      r: pair(bytes[0], bytes[1])?,
      g: pair(bytes[2], bytes[3])?,
      b: pair(bytes[4], bytes[5])?,
      a: 1.0,
    }),
    8 => Some(RgbaColor {
      r: pair(bytes[0], bytes[1])?,
      g: pair(bytes[2], bytes[3])?,
      b: pair(bytes[4], bytes[5])?,
      a: pair(bytes[6], bytes[7])? / 255.0,
    }),
    _ => None,
  }
}

fn parse_rgb_channel(s: &str) -> Option<f64> {
  if let Some(pct) = s.strip_suffix('%') {
    let val = pct.trim().parse::<f64>().ok()?;
    return Some((val * 2.55).clamp(0.0, 255.0));
  }
  let val = s.parse::<f64>().ok()?;
  Some(val.clamp(0.0, 255.0))
}

fn parse_alpha(s: &str) -> Option<f64> {
  if let Some(pct) = s.strip_suffix('%') {
    let val = pct.trim().parse::<f64>().ok()?;
    return Some((val / 100.0).clamp(0.0, 1.0));
  }
  let val = s.parse::<f64>().ok()?;
  Some(val.clamp(0.0, 1.0))
}

/// Alpha-composite `fg` over opaque `bg`.
#[must_use]
pub fn composite_over(fg: RgbaColor, bg: RgbaColor) -> RgbaColor {
  let a = fg.a.clamp(0.0, 1.0);
  let inv = 1.0 - a;
  RgbaColor {
    r: fg.r * a + bg.r * inv,
    g: fg.g * a + bg.g * inv,
    b: fg.b * a + bg.b * inv,
    a: 1.0,
  }
}

/// Compute WCAG 2.1 relative-luminance contrast ratio from foreground color and a stack of
/// element-to-ancestor background colors (bottom-most defaults to opaque white).
///
/// `None` when any color is in a notation [`parse_css_color`] does not read: skipping a layer
/// would report the contrast against whatever happens to lie beneath it.
#[must_use]
pub fn compute_wcag_contrast_ratio(fg_css: &str, bg_stack: &[String]) -> Option<f64> {
  let fg_raw = parse_css_color(fg_css)?;

  // Composite background layers from outermost ancestor down to the element itself over white.
  let mut background = RgbaColor {
    r: 255.0,
    g: 255.0,
    b: 255.0,
    a: 1.0,
  };
  for layer_css in bg_stack.iter().rev() {
    background = composite_over(parse_css_color(layer_css)?, background);
  }

  let foreground = composite_over(fg_raw, background);
  let l1 = relative_luminance(foreground);
  let l2 = relative_luminance(background);
  let (lighter, darker) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
  let ratio = (lighter + 0.05) / (darker + 0.05);
  Some(round2(ratio))
}

fn relative_luminance(c: RgbaColor) -> f64 {
  let lin = |channel: f64| -> f64 {
    let srgb = (channel / 255.0).clamp(0.0, 1.0);
    if srgb <= 0.04045 {
      srgb / 12.92
    } else {
      ((srgb + 0.055) / 1.055).powf(2.4)
    }
  };
  0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
}
