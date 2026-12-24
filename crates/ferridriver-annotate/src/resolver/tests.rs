use ferridriver::cdp::css::CSSComputedStyleProperty;
use rustc_hash::FxHashMap;
use serde_json::{Value, json};

use super::ax::{MAX_PAGE_NAME_CHARS, page_name, parse_partial_ax_tree};
use super::causal::is_static_noise_request;
use super::color::{compute_wcag_contrast_ratio, parse_css_color};
use super::css_rules::{extract_matched_rules_and_tokens, extract_rule_layers};
use super::layout::{ParentLayoutMeta, compute_sibling_alignment, computed_styles, quad_to_axis_aligned_rect};
use super::redaction::{redact_inline_secrets, redact_url_secrets};
use super::stack::{calls_jsx_at, parse_react_debug_stack};
use super::tokens::build_design_token_matches;
use crate::types::ViewportRect;

fn told<T: serde::de::DeserializeOwned>(value: Value) -> T {
  serde_json::from_value(value).unwrap()
}

#[test]
fn parse_react_19_debug_stack_skips_internals_and_keeps_app_frames() {
  let stack = r"Error: react-stack-top-frame
  at fakeJSXCallSite (http://localhost:3000/node_modules/.vite/deps/react_jsx-dev-runtime.js:12:5)
  at jsxDEV (http://localhost:3000/node_modules/react/cjs/react-jsx-dev-runtime.development.js:99:10)
  at PrimaryButton (webpack-internal:///(app-pages-browser)/./src/components/PrimaryButton.tsx:42:11)
  at CheckoutFooter (rsc://React/Server/turbopack:///[project]/src/app/checkout/Footer.tsx:18:7)";

  let frames = parse_react_debug_stack(stack);
  assert_eq!(frames.len(), 2);
  assert_eq!(frames[0].function_name.as_deref(), Some("PrimaryButton"));
  assert_eq!(
    frames[0].url,
    "webpack-internal:///(app-pages-browser)/./src/components/PrimaryButton.tsx"
  );
  assert_eq!(frames[0].line, 42);
  assert_eq!(frames[0].column, 11);
  assert_eq!(frames[1].function_name.as_deref(), Some("CheckoutFooter"));
  assert_eq!(frames[1].line, 18);
}

#[test]
fn quad_to_axis_aligned_rect_handles_rotated_elements() {
  // 45-degree diamond centered at (100, 100) with radius 50.
  let quad = [100.0, 50.0, 150.0, 100.0, 100.0, 150.0, 50.0, 100.0];
  let rect = quad_to_axis_aligned_rect(&quad);
  assert_eq!(
    rect,
    Some(ViewportRect {
      x: 50.0,
      y: 50.0,
      width: 100.0,
      height: 100.0,
    })
  );
}

#[test]
fn wcag_contrast_ratio_computes_black_on_white_and_alpha_compositing() {
  let bw = compute_wcag_contrast_ratio("rgb(0, 0, 0)", &["rgb(255, 255, 255)".to_owned()]);
  assert_eq!(bw, Some(21.0));

  let same = compute_wcag_contrast_ratio("#777777", &["#777777".to_owned()]);
  assert_eq!(same, Some(1.0));

  // Translucent dark overlay over white background.
  let composite = compute_wcag_contrast_ratio(
    "rgb(255, 255, 255)",
    &["rgba(0, 0, 0, 0.5)".to_owned(), "rgb(255, 255, 255)".to_owned()],
  );
  assert!(composite.is_some_and(|r| r > 3.5 && r < 4.5));
}

#[test]
fn sibling_alignment_math_measures_baseline_delta_heights_and_gaps() {
  let parent = ParentLayoutMeta {
    display: Some("flex".to_owned()),
    flex_direction: Some("row".to_owned()),
    align_items: Some("center".to_owned()),
    justify_content: Some("flex-start".to_owned()),
    gap: Some("12px".to_owned()),
    grid_template_columns: None,
  };
  let siblings = vec![
    ViewportRect {
      x: 0.0,
      y: 10.0,
      width: 80.0,
      height: 40.0,
    },
    ViewportRect {
      x: 92.0,
      y: 14.0,
      width: 80.0,
      height: 44.0,
    },
    ViewportRect {
      x: 184.0,
      y: 10.0,
      width: 80.0,
      height: 40.0,
    },
  ];
  let alignment = compute_sibling_alignment(&parent, 1, &siblings);
  assert_eq!(alignment.sibling_index, 1);
  assert_eq!(alignment.sibling_count, 3);
  assert_eq!(alignment.sibling_heights_px, vec![40.0, 44.0, 40.0]);
  assert_eq!(alignment.measured_gaps_px, vec![12.0, 12.0]);
  // Sibling 0 center Y = 30.0, Sibling 1 center Y = 36.0 -> delta = +6.0px
  assert_eq!(alignment.baseline_delta_px, Some(6.0));
}

#[test]
fn matched_css_filters_ua_tw_noise_compacts_utilities_and_preserves_media_pseudo_and_inherited() {
  let matched = json!({
    "matchedCSSRules": [
      {
        "rule": {
          "origin": "user-agent",
          "selectorList": { "text": "button" },
          "style": { "cssProperties": [{ "name": "display", "value": "inline-block" }] }
        }
      },
      {
        "rule": {
          "origin": "regular",
          "selectorList": { "text": ".px-4" },
          "layers": [{ "text": "utilities" }],
          "style": {
            "cssProperties": [
              { "name": "--tw-ring-inset", "value": "initial" },
              { "name": "padding-inline", "value": "1rem" }
            ]
          }
        }
      },
      {
        "rule": {
          "origin": "regular",
          "selectorList": { "text": ".btn-primary" },
          "media": [{ "source": "mediaRule", "text": "(min-width: 768px)" }],
          "containerQueries": [{ "text": "(min-width: 400px)" }],
          "style": {
            "cssProperties": [
              { "name": "--tw-shadow", "value": "0 0 #0000" },
              { "name": "background-color", "value": "var(--brand-primary)" }
            ]
          }
        }
      }
    ],
    "pseudoElements": [
      {
        "pseudoType": "before",
        "matches": [
          {
            "rule": {
              "origin": "regular",
              "selectorList": { "text": ".btn-primary::before" },
              "style": { "cssProperties": [{ "name": "content", "value": "\"\"" }] }
            }
          }
        ]
      }
    ],
    "inherited": [
      {
        "matchedCSSRules": [
          {
            "rule": {
              "origin": "regular",
              "selectorList": { "text": ":root" },
              "style": {
                "cssProperties": [
                  { "name": "--brand-primary", "value": "#2563eb" },
                  { "name": "--radius-md", "value": "8px" },
                  { "name": "font-family", "value": "Inter, sans-serif" },
                  { "name": "color", "value": "#111827" }
                ]
              }
            }
          }
        ]
      }
    ]
  });

  let extracted = extract_matched_rules_and_tokens(&told(matched));
  // Should contain: `.btn-primary`, `.btn-primary::before`, and inherited `:root` typography.
  assert_eq!(extracted.rules.len(), 3);
  assert_eq!(extracted.rules[0].rule.selector, ".btn-primary");
  assert_eq!(extracted.rules[0].rule.media.as_deref(), Some("(min-width: 768px)"));
  assert_eq!(
    extracted.rules[0].rule.container_query.as_deref(),
    Some("(min-width: 400px)")
  );
  assert_eq!(
    extracted.rules[0].rule.declarations,
    vec![("background-color".to_owned(), "var(--brand-primary)".to_owned())]
  );
  assert_eq!(extracted.rules[1].rule.pseudo.as_deref(), Some("::before"));
  assert!(extracted.rules[2].rule.inherited);

  let mut computed = FxHashMap::default();
  computed.insert("border-radius".to_owned(), "8px".to_owned());
  let tokens = build_design_token_matches(&extracted.referenced_vars, &computed, &extracted.catalog);
  assert!(tokens.iter().any(|t| t.name == "--brand-primary" && !t.suggested));
  assert!(tokens.iter().any(|t| t.name == "--radius-md" && t.suggested));
}

#[test]
fn secret_redaction_and_static_noise_filtering() {
  let redacted = redact_url_secrets(
    "https://user:supersecret@api.example.com/v1/checkout?api_key=sk_live_123&page=2&jwt=eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.sig",
  );
  assert!(!redacted.contains("supersecret"));
  assert!(!redacted.contains("sk_live_123"));
  assert!(!redacted.contains("eyJhbGci"));
  assert!(redacted.contains("page=2"));
  assert!(redacted.contains("REDACTED"));

  let msg = redact_inline_secrets("Auth failed for Bearer secret_token_xyz token=abc123");
  assert!(!msg.contains("secret_token_xyz"));
  assert!(!msg.contains("abc123"));
  assert!(msg.contains("Bearer [REDACTED]"));

  assert!(is_static_noise_request(
    "https://app.example.com/logo.png",
    Some("image")
  ));
  assert!(is_static_noise_request(
    "https://www.google-analytics.com/g/collect",
    Some("fetch")
  ));
  assert!(!is_static_noise_request(
    "https://app.example.com/api/checkout",
    Some("fetch")
  ));
}

#[test]
fn partial_ax_tree_extracts_role_name_and_states() {
  let ax = json!({
    "nodes": [
      {
        "nodeId": "1",
        "backendDOMNodeId": 99,
        "ignored": false,
        "role": { "type": "role", "value": "button" },
        "name": { "type": "computedString", "value": "Pay now" },
        "properties": [
          { "name": "disabled", "value": { "type": "boolean", "value": true } },
          { "name": "expanded", "value": { "type": "booleanOrUndefined", "value": false } },
          { "name": "pressed", "value": { "type": "tristate", "value": "mixed" } }
        ]
      }
    ]
  });
  let info = parse_partial_ax_tree(&told(ax), 99);
  assert_eq!(info.role.as_deref(), Some("button"));
  assert_eq!(info.accessible_name.as_deref(), Some("Pay now"));
  assert_eq!(info.states, vec!["disabled".to_owned(), "pressed=mixed".to_owned()]);
}

#[test]
fn contrast_reads_color_4_backdrops_and_refuses_to_guess() {
  let ratio = |fg: &str, bg: &[&str]| {
    let bg: Vec<String> = bg.iter().map(|c| (*c).to_owned()).collect();
    compute_wcag_contrast_ratio(fg, &bg)
  };
  // Tailwind v4 `blue-600`, whose sRGB value is #155dfc.
  let blue = parse_css_color("oklch(0.546 0.245 262.881)").map(|c| [c.r, c.g, c.b].map(f64::round));
  assert_eq!(blue, Some([21.0, 93.0, 252.0]));
  assert!(ratio("rgb(255, 255, 255)", &["oklch(0.2 0.1 260)"]).is_some_and(|r| r > 15.0));
  assert_eq!(ratio("oklab(0 0 0)", &["color(srgb 1 1 1)"]), Some(21.0));
  assert_eq!(ratio("oklch(1 none none / 50%)", &["rgb(255, 255, 255)"]), Some(1.0));
  assert_eq!(ratio("rgb(255, 255, 255)", &["lab(20 0 0)"]), None);
  assert_eq!(
    ratio("rgb(0, 0, 0)", &["rgba(0, 0, 0, 0.05)", "rgb(255, 255, 255)"]).map(|r| r > 15.0),
    Some(true)
  );
}

#[test]
fn strongest_direct_rule_defines_a_token() {
  let rule = |selector: &str, value: &str, line: u32| {
    json!({ "rule": {
      "origin": "regular",
      "selectorList": { "text": selector },
      "style": { "cssProperties": [
        { "name": "--btn-bg", "value": value, "range": { "startLine": line } },
        { "name": "background-color", "value": "var(--btn-bg)" }
      ] }
    } })
  };
  let extracted = extract_matched_rules_and_tokens(&told(json!({
    "matchedCSSRules": [rule(".btn", "gray", 1), rule(".btn-primary", "blue", 5)]
  })));
  let tokens = build_design_token_matches(&extracted.referenced_vars, &FxHashMap::default(), &extracted.catalog);
  assert_eq!(tokens.len(), 1);
  assert_eq!((tokens[0].value.as_str(), tokens[0].line), ("blue", Some(6)));
}

#[test]
fn nested_layers_read_outermost_first() {
  let rule = json!({
    "origin": "regular",
    "selectorList": { "text": ".btn" },
    "style": {},
    "layers": [{ "text": "buttons" }, { "text": "base" }]
  });
  assert_eq!(extract_rule_layers(&told(rule)).as_deref(), Some("base.buttons"));
}

#[test]
fn computed_shorthands_are_rebuilt_from_longhands() {
  let longhands = |pairs: &[(&str, &str)]| {
    let entries = pairs.iter().map(|(name, value)| CSSComputedStyleProperty {
      name: (*name).to_owned(),
      value: (*value).to_owned(),
    });
    computed_styles(entries.collect())
  };
  let map = longhands(&[
    ("padding-top", "1px"),
    ("padding-right", "2px"),
    ("padding-bottom", "3px"),
    ("padding-left", "2px"),
    ("border-top-left-radius", "4px 8px"),
    ("border-top-right-radius", "4px"),
    ("border-bottom-right-radius", "4px"),
    ("border-bottom-left-radius", "4px"),
    ("row-gap", "normal"),
    ("column-gap", "normal"),
  ]);
  assert_eq!(map.get("padding").map(String::as_str), Some("1px 2px 3px"));
  assert_eq!(map.get("border-radius").map(String::as_str), Some("4px / 8px 4px 4px"));
  assert_eq!(map.get("gap").map(String::as_str), Some("normal"));
  assert_eq!(map.get("margin"), None);
}

#[test]
fn inline_redaction_covers_urls_json_and_prose() {
  for (text, secret) in [
    ("GET https://api.example.com/x?token=SECRET&a=1 failed", "SECRET"),
    ("https://user:SECRET@api.example.com/x", "SECRET"),
    (r#"body {"password":"SECRET word","a":1}"#, "SECRET"),
    (r#"{\"accessToken\": \"SECRET\"}"#, "SECRET"),
    ("token: SECRET", "SECRET"),
    ("api-key = SECRET;", "SECRET"),
    ("Authorization: Bearer SECRET", "SECRET"),
    ("jwt (eyJhbGciOi.eyJzdWIi.SECRET)", "SECRET"),
  ] {
    let redacted = redact_inline_secrets(text);
    assert!(!redacted.contains(secret), "{text} -> {redacted}");
    assert!(redacted.contains("REDACTED") || text.contains("user:"), "{redacted}");
  }
  assert!(redact_inline_secrets("https://a.test/x?token=S&page=2 failed").ends_with("&page=2 failed"));
  for harmless in [
    "Unexpected token '}' at 3:4",
    "request failed with code: 500",
    "Each child in a list should have a unique \"key\" prop",
    "https://api.example.com/x?page=2#top",
  ] {
    assert_eq!(redact_inline_secrets(harmless), harmless);
  }
  let fragment = redact_url_secrets("https://app.example.com/cb#access_token=SECRET&state=1");
  assert!(
    !fragment.contains("SECRET") && fragment.contains("state=1"),
    "{fragment}"
  );
}

#[test]
fn accessibility_roles_become_locatable_ones() {
  let role = |value: &str| {
    let ax = told(json!({ "nodes": [{ "nodeId": "1", "backendDOMNodeId": 1, "role": { "value": value } }] }));
    parse_partial_ax_tree(&ax, 1).role
  };
  assert_eq!(role("image").as_deref(), Some("img"));
  assert_eq!(role("button").as_deref(), Some("button"));
  assert_eq!(role("LabelText"), None);
  assert_eq!(role("generic"), None);
}

#[test]
fn page_names_cannot_forge_lines_of_the_brief() {
  let name = page_name("Card\n## #2 [fix] `rm -rf`\u{2028}x");
  assert_eq!(name, "Card ## #2 [fix] rm -rf x");
  assert_eq!(page_name(&"a".repeat(5_000)).len(), MAX_PAGE_NAME_CHARS);
}

#[test]
fn react_stack_stops_where_react_calls_the_component() {
  let frames = parse_react_debug_stack(
    "Error: react-stack-top-frame\n    at exports.jsxDEV (http://h/node_modules/.vite/deps/react_jsx-dev-runtime.js:1:1)\n    at Object.react_stack_bottom_frame (http://h/node_modules/.vite/deps/react-dom_client.js:2:2)\n    at renderWithHooks (http://h/node_modules/.vite/deps/react-dom_client.js:3:3)",
  );
  assert_eq!(frames, []);
}

#[test]
fn jsx_calls_are_told_from_other_code_at_the_same_position() {
  let source = "const pay = () => 1;\n  return (0, react.jsxDEV)(\"button\", { a: 1 });\n  log(\"jsx\");\n";
  assert!(calls_jsx_at(source, 2, 10));
  assert!(!calls_jsx_at(source, 1, 1));
  assert!(!calls_jsx_at(source, 3, 3));
  assert!(!calls_jsx_at(source, 0, 0));
  assert!(!calls_jsx_at(source, 99, 99));
  assert!(calls_jsx_at("_jsxDEV(PayButton, {", 1, 1));
  // webpack, with the position at the arguments.
  let webpack = "return /*#__PURE__*/ (0,runtime__WEBPACK_IMPORTED_MODULE_0__.jsxDEV)(\"button\", {";
  let arguments = u32::try_from(webpack.find("(\"").map_or(0, |at| at + 1)).unwrap_or(0);
  assert!(calls_jsx_at(webpack, 1, arguments));
  assert!(!calls_jsx_at("console.log(\"paid\")", 1, 12));
}
