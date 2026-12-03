//! Unit tests for page-quality audits.

use super::*;
use crate::best_practices::{elide_data_uri, guess_mime_type, has_density_descriptor};
use crate::seo::{
  BOT_USER_AGENTS, anchor_is_uncrawlable, header_directive_user_agent, is_javascript_void, is_unavailable,
  link_text_is_non_descriptive, parse_directive_date,
};

#[test]
fn javascript_void_after_a_multibyte_char() {
  assert!(is_javascript_void("\u{e9}javascript:void(0)"));
  assert!(is_javascript_void("javascript:void0"));
  assert!(!is_javascript_void("\u{e9}javascript:voida"));
}

#[test]
fn elide_data_uri_cuts_on_a_char_boundary() {
  let url = format!("data:text/plain,{}", "\u{e9}".repeat(120));
  let elided = elide_data_uri(&url);
  assert_eq!(elided.chars().count(), 100);
  assert!(elided.ends_with('\u{2026}'));
  assert_eq!(elide_data_uri("data:,short"), "data:,short");
}

fn meta(name: &str, content: &str) -> Meta {
  Meta {
    name: name.into(),
    content: content.into(),
    selector: format!("meta[name={name}]"),
    snippet: format!("<meta name=\"{name}\" content=\"{content}\">"),
    ..Meta::default()
  }
}

fn header(name: &str, value: &str) -> ferridriver_types::HeaderEntry {
  ferridriver_types::HeaderEntry {
    name: name.into(),
    value: value.into(),
  }
}

/// Artifacts for a page that arrived over HTTP with `status` and
/// `headers`, and nothing else worth auditing.
fn served(status: i64, headers: Vec<ferridriver_types::HeaderEntry>) -> Artifacts {
  Artifacts {
    url: "https://example.com/page".into(),
    main_document: Some(MainDocument {
      url: "https://example.com/page".into(),
      status_code: status,
      response_headers: headers,
    }),
    ..Artifacts::default()
  }
}

fn anchor(raw_href: &str, attribute_names: &[&str]) -> Anchor {
  Anchor {
    href: String::new(),
    raw_href: raw_href.into(),
    name: String::new(),
    role: String::new(),
    id: String::new(),
    rel: String::new(),
    text: String::new(),
    text_lang: None,
    attribute_names: attribute_names.iter().map(|a| (*a).to_string()).collect(),
    has_inline_handler: false,
    selector: "a".into(),
    snippet: "<a>".into(),
  }
}

#[test]
fn a_missing_doctype_and_a_quirks_doctype_are_different_failures() {
  let none = doctype(&Artifacts::default());
  assert!(!none.passed);
  assert_eq!(none.explanation.as_deref(), Some("Document must contain a doctype"));

  let quirks = doctype(&Artifacts {
    doctype: Some(Doctype {
      name: "html".into(),
      public_id: "-//W3C//DTD HTML 4.01//EN".into(),
      system_id: String::new(),
      document_compat_mode: "BackCompat".into(),
    }),
    ..Artifacts::default()
  });
  assert!(!quirks.passed);
  assert_eq!(
    quirks.explanation.as_deref(),
    Some("Expected publicId to be an empty string")
  );
}

#[test]
fn standards_mode_passes_whatever_the_doctype_says() {
  // Upstream returns on compatMode before it looks at any of the
  // three fields, so a peculiar-but-standards doctype passes.
  let report = doctype(&Artifacts {
    doctype: Some(Doctype {
      name: "HTML".into(),
      public_id: String::new(),
      system_id: String::new(),
      document_compat_mode: "CSS1Compat".into(),
    }),
    ..Artifacts::default()
  });
  assert!(report.passed);
}

#[test]
fn a_whitespace_only_meta_description_fails_with_its_own_explanation() {
  let report = meta_description(&Artifacts {
    metas: vec![meta("description", "   ")],
    ..Artifacts::default()
  });
  assert!(!report.passed);
  assert_eq!(report.explanation.as_deref(), Some("Description text is empty."));
}

#[test]
fn a_missing_meta_description_fails_without_one() {
  let report = meta_description(&Artifacts::default());
  assert!(!report.passed);
  assert_eq!(report.explanation, None);
}

#[test]
fn javascript_void_is_recognised_in_every_form_upstream_accepts() {
  for href in [
    "javascript:void0",
    "javascript:void(0",
    "javascript:void0)",
    "javascript:void(0)",
  ] {
    assert!(is_javascript_void(href), "{href}");
  }
  for href in ["javascript:void", "javascript:0", "/void(0)"] {
    assert!(!is_javascript_void(href), "{href}");
  }
}

#[test]
fn an_anchor_with_no_href_fails_only_when_something_handles_it() {
  let bare = anchor("", &[]);
  assert!(!anchor_is_uncrawlable(&bare, "https://example.com/"));

  let mut handled = anchor("", &[]);
  handled.has_inline_handler = true;
  assert!(anchor_is_uncrawlable(&handled, "https://example.com/"));

  // An href-associated attribute takes it out of that branch, and
  // then an empty resolved href fails it outright.
  let mut with_target = anchor("", &["target"]);
  with_target.has_inline_handler = false;
  assert!(anchor_is_uncrawlable(&with_target, "https://example.com/"));
}

#[test]
fn mailto_and_named_anchors_are_left_alone() {
  assert!(!anchor_is_uncrawlable(
    &anchor("mailto:me@example.com", &["href"]),
    "https://example.com/"
  ));
  let mut named = anchor("javascript:void(0)", &["href", "name"]);
  named.name = "top".into();
  assert!(!anchor_is_uncrawlable(&named, "https://example.com/"));
  let mut with_id = anchor("", &["id"]);
  with_id.id = "section".into();
  assert!(!anchor_is_uncrawlable(&with_id, "https://example.com/"));
}

#[test]
fn link_text_matches_any_language_when_the_page_does_not_say_which() {
  let mut link = anchor("/next", &["href"]);
  link.href = "https://example.com/next".into();
  link.text = "  Click Here  ".into();
  assert!(link_text_is_non_descriptive(&link, "https://example.com/"));

  // Told it is German, the English table no longer applies.
  link.text_lang = Some("de-DE".into());
  assert!(!link_text_is_non_descriptive(&link, "https://example.com/"));
  link.text = "hier klicken".into();
  assert!(link_text_is_non_descriptive(&link, "https://example.com/"));
}

#[test]
fn a_link_to_the_page_it_sits_on_is_not_judged_on_its_text() {
  let mut link = anchor("#section", &["href"]);
  link.href = "https://example.com/page#section".into();
  link.text = "here".into();
  assert!(!link_text_is_non_descriptive(&link, "https://example.com/page"));
}

#[test]
fn nofollow_and_javascript_links_are_not_judged_on_their_text() {
  let mut nofollow = anchor("/next", &["href", "rel"]);
  nofollow.href = "https://example.com/next".into();
  nofollow.text = "here".into();
  nofollow.rel = "nofollow".into();
  assert!(!link_text_is_non_descriptive(&nofollow, "https://example.com/"));

  let mut scripted = anchor("javascript:go()", &["href"]);
  scripted.href = "javascript:go()".into();
  scripted.text = "here".into();
  assert!(!link_text_is_non_descriptive(&scripted, "https://example.com/"));
}

#[test]
fn a_stretched_image_fails_and_a_letterboxed_one_does_not() {
  let image = |displayed: (f64, f64), natural: (f64, f64)| Image {
    src: "https://example.com/a.png".into(),
    srcset: String::new(),
    displayed_width: displayed.0,
    displayed_height: displayed.1,
    client_rect: Rect::default(),
    natural_dimensions: Some(Dimensions {
      width: natural.0,
      height: natural.1,
    }),
    object_fit: "fill".into(),
    rendering: "auto".into(),
    selector: "img.hero".into(),
    snippet: "<img class=\"hero\" src=\"https://example.com/a.png\">".into(),
    ..Image::default()
  };
  let of = |image: Image| {
    image_aspect_ratio(&Artifacts {
      images: vec![image],
      ..Artifacts::default()
    })
    .passed
  };
  assert!(!of(image((200.0, 200.0), (400.0, 100.0))), "square box, wide image");
  assert!(of(image((200.0, 50.0), (400.0, 100.0))), "same ratio, half the size");
  // object-fit takes the image out of the audit entirely.
  let mut contained = image((200.0, 200.0), (400.0, 100.0));
  contained.object_fit = "contain".into();
  assert!(of(contained));
}

#[test]
fn an_image_smaller_than_it_is_drawn_fails_once_it_is_on_screen() {
  let artifacts = |rect: Rect| Artifacts {
    images: vec![Image {
      src: "https://example.com/a.png".into(),
      srcset: String::new(),
      displayed_width: 200.0,
      displayed_height: 200.0,
      client_rect: rect,
      natural_dimensions: Some(Dimensions {
        width: 100.0,
        height: 100.0,
      }),
      object_fit: "fill".into(),
      rendering: "auto".into(),
      selector: "img.lowres".into(),
      snippet: "<img class=\"lowres\" src=\"https://example.com/a.png\">".into(),
      ..Image::default()
    }],
    viewport: Viewport {
      inner_width: 800.0,
      inner_height: 600.0,
      device_pixel_ratio: 1.0,
    },
    ..Artifacts::default()
  };
  let on_screen = Rect {
    top: 0.0,
    bottom: 200.0,
    left: 0.0,
    right: 200.0,
  };
  assert!(!image_size_responsive(&artifacts(on_screen)).passed);

  // Scrolled far below the fold, upstream stops caring.
  let off_screen = Rect {
    top: 2000.0,
    bottom: 2200.0,
    left: 0.0,
    right: 200.0,
  };
  assert!(image_size_responsive(&artifacts(off_screen)).passed);
}

#[test]
fn a_density_descriptor_takes_an_image_out_of_the_resolution_audit() {
  assert!(has_density_descriptor("/a.png 2x, /b.png 3x"));
  assert!(has_density_descriptor("/a.png 1.5x"));
  assert!(!has_density_descriptor("/a.png 640w"));
  assert!(!has_density_descriptor("/a.png"));
}

#[test]
fn a_read_only_input_is_never_a_paste_failure() {
  let input = |prevents_paste| Input {
    r#type: "text".into(),
    prevents_paste,
    selector: "input".into(),
    snippet: "<input>".into(),
  };
  let of = |input| {
    paste_preventing_inputs(&Artifacts {
      inputs: vec![input],
      ..Artifacts::default()
    })
    .passed
  };
  assert!(!of(input(Some(true))));
  assert!(of(input(Some(false))));
  assert!(of(input(None)), "read-only, so upstream never dispatched the event");
}

fn link(rel: &str, href_raw: &str, href: &str) -> Link {
  Link {
    rel: rel.into(),
    href_raw: href_raw.into(),
    href: href.into(),
    hreflang: String::new(),
  }
}

#[test]
fn a_relative_canonical_and_an_absolute_one_are_different_verdicts() {
  let of = |links: Vec<Link>, url: &str| {
    let report = canonical(&Artifacts {
      links,
      url: url.into(),
      ..Artifacts::default()
    });
    (report.passed, report.explanation)
  };

  let (passed, _) = of(
    vec![link(
      "canonical",
      "https://example.com/page",
      "https://example.com/page",
    )],
    "https://example.com/page",
  );
  assert!(passed);

  // Resolvable only against a base: upstream calls that relative.
  let (passed, why) = of(
    vec![link("canonical", "/page", "https://example.com/page")],
    "https://example.com/page",
  );
  assert!(!passed);
  assert!(why.unwrap_or_default().contains("Relative"));
}

#[test]
fn two_canonicals_conflict_and_one_repeated_does_not() {
  let two = canonical(&Artifacts {
    links: vec![
      link("canonical", "https://example.com/a", "https://example.com/a"),
      link("canonical", "https://example.com/b", "https://example.com/b"),
    ],
    url: "https://example.com/a".into(),
    ..Artifacts::default()
  });
  assert!(!two.passed);
  assert!(two.explanation.unwrap_or_default().contains("conflicting"));

  let repeated = canonical(&Artifacts {
    links: vec![
      link("canonical", "https://example.com/a", "https://example.com/a"),
      link("canonical", "https://example.com/a", "https://example.com/a"),
    ],
    url: "https://example.com/a".into(),
    ..Artifacts::default()
  });
  assert!(repeated.passed, "the set is deduplicated before it is counted");
}

#[test]
fn a_canonical_pointing_at_the_domain_root_from_a_subpage_fails() {
  let report = canonical(&Artifacts {
    links: vec![link("canonical", "https://example.com/", "https://example.com/")],
    url: "https://example.com/deep/page".into(),
    ..Artifacts::default()
  });
  assert!(!report.passed);
  assert!(report.explanation.unwrap_or_default().contains("root"));

  // The same canonical is fine when the page IS the root.
  let root = canonical(&Artifacts {
    links: vec![link("canonical", "https://example.com/", "https://example.com/")],
    url: "https://example.com/".into(),
    ..Artifacts::default()
  });
  assert!(root.passed);
}

#[test]
fn a_canonical_pointing_at_another_hreflang_alternate_fails() {
  let mut alternate_self = link("alternate", "https://example.com/en", "https://example.com/en");
  alternate_self.hreflang = "en".into();
  let mut alternate_other = link("alternate", "https://example.com/de", "https://example.com/de");
  alternate_other.hreflang = "de".into();
  let report = canonical(&Artifacts {
    links: vec![
      link("canonical", "https://example.com/de", "https://example.com/de"),
      alternate_self,
      alternate_other,
    ],
    url: "https://example.com/en".into(),
    ..Artifacts::default()
  });
  assert!(!report.passed);
  assert!(report.explanation.unwrap_or_default().contains("hreflang"));
}

#[test]
fn only_narrows_the_run_and_an_empty_list_runs_everything() {
  let all = run(&served(200, Vec::new()), &PageQualityOptions::default());
  assert_eq!(all.audits.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), AUDIT_IDS);

  let one = run(
    &Artifacts::default(),
    &PageQualityOptions {
      only: vec!["doctype".into()],
      ..PageQualityOptions::default()
    },
  );
  assert_eq!(one.audits.len(), 1);
  assert_eq!(one.audits[0].id, "doctype");
}

#[test]
fn a_vector_image_is_skipped_by_both_image_audits() {
  assert_eq!(guess_mime_type("https://example.com/a.svg"), Some("image/svg+xml"));
  assert_eq!(guess_mime_type("data:image/svg+xml;base64,AAA"), Some("image/svg+xml"));
  assert_eq!(guess_mime_type("https://example.com/a.PNG"), Some("image/png"));
  assert_eq!(guess_mime_type("https://example.com/a"), None);
}

// -- http-status-code --------------------------------------------------

#[test]
fn only_the_four_hundreds_and_five_hundreds_fail_the_status_audit() {
  for status in [200, 204, 301, 302, 399, 600] {
    let report = http_status_code(&served(status, Vec::new())).expect("a status is known");
    assert!(report.passed, "{status} should pass");
  }
  for status in [400, 404, 451, 500, 599] {
    let report = http_status_code(&served(status, Vec::new())).expect("a status is known");
    assert!(!report.passed, "{status} should fail");
    assert_eq!(report.explanation.as_deref(), Some(status.to_string().as_str()));
  }
}

#[test]
fn a_document_that_arrived_without_a_response_is_not_scored() {
  // `setContent` and `about:blank` both land here. Reporting a pass
  // would claim a status nothing observed.
  assert!(http_status_code(&Artifacts::default()).is_none());
  assert!(is_crawlable(&Artifacts::default()).is_none());
}

// -- is-crawlable ------------------------------------------------------

fn crawlable(artifacts: &Artifacts) -> AuditResult {
  is_crawlable(artifacts).expect("a main document is known")
}

#[test]
fn a_page_with_nothing_blocking_it_is_crawlable() {
  assert!(crawlable(&served(200, Vec::new())).passed);
}

#[test]
fn a_robots_meta_saying_noindex_blocks_every_bot() {
  let mut artifacts = served(200, Vec::new());
  artifacts.metas = vec![meta("robots", "noindex, nofollow")];
  let report = crawlable(&artifacts);
  assert!(!report.passed);
  assert_eq!(report.items.len(), 1);
  assert_eq!(report.items[0].selector, "meta[name=robots]");
}

#[test]
fn a_bot_specific_meta_lifts_the_generic_one_for_that_bot_alone() {
  // Only one meta is consulted per bot, so `googlebot` naming itself
  // replaces `robots` rather than adding to it -- one bot left
  // crawling is enough to pass.
  let mut artifacts = served(200, Vec::new());
  artifacts.metas = vec![meta("robots", "noindex"), meta("googlebot", "all")];
  assert!(crawlable(&artifacts).passed);
}

#[test]
fn an_unprefixed_robots_header_blocks_and_a_prefixed_one_blocks_its_own_bot() {
  let blocked = crawlable(&served(200, vec![header("X-Robots-Tag", "noindex")]));
  assert!(!blocked.passed);
  assert_eq!(blocked.items.len(), 1);
  assert_eq!(blocked.items[0].snippet, "X-Robots-Tag: noindex");

  // Googlebot is blocked, the other four are not, so the page passes.
  let one_bot = crawlable(&served(200, vec![header("X-Robots-Tag", "Googlebot: noindex")]));
  assert!(one_bot.passed);
  assert_eq!(one_bot.items, [] as [crate::AuditItem; 0]);
}

#[test]
fn every_bot_blocked_by_its_own_header_still_fails() {
  let headers = BOT_USER_AGENTS
    .iter()
    .map(|agent| match agent {
      Some(agent) => header("X-Robots-Tag", &format!("{agent}: noindex")),
      None => header("X-Robots-Tag", "noindex"),
    })
    .collect();
  let report = crawlable(&served(200, headers));
  assert!(!report.passed);
  // The report lists what blocks the GENERIC agent, which is the one
  // unprefixed header and not the four aimed at named bots.
  assert_eq!(report.items.len(), 1);
}

#[test]
fn unavailable_after_blocks_once_the_date_has_gone_by() {
  let past = crawlable(&served(
    200,
    vec![header("X-Robots-Tag", "unavailable_after: 25 Jun 2010 15:00:00 PST")],
  ));
  assert!(!past.passed);

  let future = crawlable(&served(
    200,
    vec![header("X-Robots-Tag", "unavailable_after: 25 Jun 2999 15:00:00 PST")],
  ));
  assert!(future.passed);

  // `unavailable_after:` reads like a user-agent prefix and is not
  // one; mistaking it for one would skip the directive for every bot.
  assert_eq!(header_directive_user_agent("unavailable_after: 25 Jun 2010"), None);
  assert_eq!(
    header_directive_user_agent("Googlebot: noindex"),
    Some("Googlebot".to_string())
  );
  assert_eq!(header_directive_user_agent("noindex"), None);
  assert_eq!(header_directive_user_agent("noindex, nofollow: x"), None);
}

#[test]
fn both_written_date_formats_parse_and_an_unreadable_one_does_not_block() {
  // 2010-06-25T15:00:00-08:00 is 23:00 UTC.
  assert_eq!(parse_directive_date("2010-06-25t15:00:00-08:00"), Some(1_277_506_800));
  assert_eq!(parse_directive_date("25 jun 2010 15:00:00 pst"), Some(1_277_506_800));
  assert_eq!(
    parse_directive_date("fri, 25 jun 2010 23:00:00 gmt"),
    Some(1_277_506_800)
  );
  assert_eq!(parse_directive_date("2010-06-25"), Some(1_277_424_000));
  assert_eq!(parse_directive_date("the day after tomorrow"), None);
  assert!(!is_unavailable("unavailable_after: never"));
}

#[test]
fn a_robots_txt_disallowing_the_page_blocks_every_bot() {
  let mut artifacts = served(200, Vec::new());
  artifacts.robots_txt = Some(RobotsTxt {
    status: Some(200),
    content: Some("User-agent: *\nDisallow: /page".into()),
  });
  let report = crawlable(&artifacts);
  assert!(!report.passed);
  assert_eq!(report.items.len(), 1);
  assert_eq!(report.items[0].snippet, "https://example.com/robots.txt");
  assert_eq!(report.items[0].detail, "line 2");
}

#[test]
fn a_robots_txt_that_leaves_one_bot_alone_does_not_fail_the_page() {
  let mut artifacts = served(200, Vec::new());
  artifacts.robots_txt = Some(RobotsTxt {
    status: Some(200),
    content: Some("User-agent: *\nDisallow: /\n\nUser-agent: bingbot\nDisallow:".into()),
  });
  assert!(crawlable(&artifacts).passed);
}

#[test]
fn a_robots_txt_that_was_not_served_blocks_nothing() {
  let mut artifacts = served(200, Vec::new());
  artifacts.robots_txt = Some(RobotsTxt {
    status: Some(404),
    content: None,
  });
  assert!(crawlable(&artifacts).passed);
}

#[test]
fn robots_txt_sits_at_the_origin_root_or_nowhere() {
  assert_eq!(
    robots_txt_url("https://example.com/a/b?c=d#e").as_deref(),
    Some("https://example.com/robots.txt")
  );
  assert_eq!(robots_txt_url("about:blank"), None);
  assert_eq!(robots_txt_url("data:text/html,<p>x</p>"), None);
  assert_eq!(robots_txt_url("not a url"), None);
}

// ── Bug fix regression tests (7 verified edge cases) ────────────────────

#[test]
fn bug1_link_text_case_insensitive_lang_and_whitespace_nofollow() {
  // Uppercase & underscore language tags must still resolve to their table.
  let mut en_upper = anchor("/next", &["href"]);
  en_upper.href = "https://example.com/next".into();
  en_upper.text = "Click Here".into();
  en_upper.text_lang = Some("EN_US".into());
  assert!(link_text_is_non_descriptive(&en_upper, "https://example.com/"));

  let mut de_upper = anchor("/next", &["href"]);
  de_upper.href = "https://example.com/next".into();
  de_upper.text = "Hier Klicken".into();
  de_upper.text_lang = Some("DE-DE".into());
  assert!(link_text_is_non_descriptive(&de_upper, "https://example.com/"));

  // Tokenized rel check: `my-nofollow` is NOT `nofollow`; `noopener NOFOLLOW` IS.
  let mut fake_nofollow = anchor("/next", &["href", "rel"]);
  fake_nofollow.href = "https://example.com/next".into();
  fake_nofollow.text = "here".into();
  fake_nofollow.rel = "my-nofollow".into();
  assert!(link_text_is_non_descriptive(&fake_nofollow, "https://example.com/"));

  let mut real_nofollow = anchor("/next", &["href", "rel"]);
  real_nofollow.href = "https://example.com/next".into();
  real_nofollow.text = "here".into();
  real_nofollow.rel = "noopener\tNOFOLLOW".into();
  assert!(!link_text_is_non_descriptive(&real_nofollow, "https://example.com/"));
}

#[test]
fn bug2_is_crawlable_case_insensitive_bot_prefix_and_multiple_meta_tags() {
  // All 5 bots blocked using lowercase/mixed-case prefixes in X-Robots-Tag.
  let headers = vec![
    header("X-Robots-Tag", "noindex"),
    header("X-Robots-Tag", "googlebot: noindex"),
    header("X-Robots-Tag", "BINGBOT: none"),
    header("X-Robots-Tag", "duckduckbot: noindex"),
    header("X-Robots-Tag", "ARCHIVE.ORG_BOT: noindex"),
  ];
  let report = crawlable(&served(200, headers));
  assert!(!report.passed);

  // Only lowercase `googlebot: noindex` while others are blocked by meta:
  // previously `googlebot` failed to match `Googlebot` and passed erroneously!
  let mut mixed = served(200, vec![header("X-Robots-Tag", "googlebot: noindex")]);
  mixed.metas = vec![meta("robots", "noindex"), meta("googlebot", "index")];
  assert!(
    !crawlable(&mixed).passed,
    "lowercase googlebot header must block Googlebot even when meta allows it"
  );

  // Multiple `<meta name="robots">` tags: second tag carrying `noindex` must not be missed.
  let mut multi_robots = served(200, Vec::new());
  multi_robots.metas = vec![meta("robots", "follow"), meta("robots", "noindex")];
  let multi_report = crawlable(&multi_robots);
  assert!(!multi_report.passed);
  assert_eq!(multi_report.items.len(), 1);

  // Multiple `<meta name="googlebot">` tags: second tag blocking Googlebot must be checked.
  let mut multi_googlebot = served(200, Vec::new());
  multi_googlebot.metas = vec![
    meta("robots", "noindex"),
    meta("googlebot", "follow"),
    meta("googlebot", "noindex"),
  ];
  assert!(!crawlable(&multi_googlebot).passed);
}

#[test]
fn bug3_crawlable_anchors_case_insensitive_schemes() {
  assert!(!anchor_is_uncrawlable(
    &anchor("MAILTO:info@example.com", &["href"]),
    "https://example.com/"
  ));
  assert!(anchor_is_uncrawlable(
    &anchor("FILE:///etc/passwd", &["href"]),
    "https://example.com/"
  ));
  let mut js_upper = anchor("JAVASCRIPT:VOID(0)", &["href"]);
  js_upper.href = "javascript:void(0)".into();
  assert!(anchor_is_uncrawlable(&js_upper, "https://example.com/"));
  assert!(is_javascript_void("JavaScript:Void(0)"));
}

#[test]
fn bug4_canonical_rel_tokens_http_link_query_root_and_not_applicable() {
  // Multi-token / whitespace-padded rel.
  let multi_rel = canonical(&Artifacts {
    links: vec![link(
      "  Canonical   prev ",
      "https://example.com/page",
      "https://example.com/page",
    )],
    url: "https://example.com/page".into(),
    ..Artifacts::default()
  });
  assert!(multi_rel.passed);
  assert_eq!(multi_rel.score_display_mode, ScoreDisplayMode::Binary);
  assert_eq!(multi_rel.score, Some(1.0));

  // HTTP `Link: <url>; rel="canonical"` header (conflict with HTML link caught).
  let mut http_canonical = served(
    200,
    vec![header("Link", "<https://example.com/other>; rel=\"canonical\"")],
  );
  http_canonical.links = vec![link(
    "canonical",
    "https://example.com/page",
    "https://example.com/page",
  )];
  let conflict = canonical(&http_canonical);
  assert!(!conflict.passed);
  assert!(conflict.explanation.unwrap_or_default().contains("conflicting"));

  // HTTP `Link: <url>; rel="canonical"` alone passes as Binary.
  let http_only = served(
    200,
    vec![header("Link", "<https://example.com/page>; rel=\"canonical\"")],
  );
  let http_ok = canonical(&http_only);
  assert!(http_ok.passed);
  assert_eq!(http_ok.score_display_mode, ScoreDisplayMode::Binary);

  // Subpage pointing to root WITH query string is NOT a domain-root error.
  let root_with_query = canonical(&Artifacts {
    links: vec![link(
      "canonical",
      "https://example.com/?page=2",
      "https://example.com/?page=2",
    )],
    url: "https://example.com/deep/page".into(),
    ..Artifacts::default()
  });
  assert!(root_with_query.passed);

  // Missing canonical is NotApplicable (excluded from SEO denominator, passed=true).
  let absent = canonical(&Artifacts {
    url: "https://example.com/page".into(),
    ..Artifacts::default()
  });
  assert!(absent.passed);
  assert_eq!(absent.score_display_mode, ScoreDisplayMode::NotApplicable);
  assert_eq!(absent.score, None);
}

#[test]
fn bug5_images_emit_selectors_and_gather_preserves_width_srcset() {
  let stretched = image_aspect_ratio(&Artifacts {
    images: vec![Image {
      src: "https://example.com/a.png".into(),
      displayed_width: 200.0,
      displayed_height: 200.0,
      natural_dimensions: Some(Dimensions {
        width: 400.0,
        height: 100.0,
      }),
      object_fit: "fill".into(),
      rendering: "auto".into(),
      selector: "#hero-img".into(),
      snippet: "<img id=\"hero-img\" src=\"a.png\">".into(),
      ..Image::default()
    }],
    ..Artifacts::default()
  });
  assert!(!stretched.passed);
  assert_eq!(stretched.items.len(), 1);
  assert_eq!(stretched.items[0].selector, "#hero-img");
  assert_eq!(stretched.items[0].snippet, "<img id=\"hero-img\" src=\"a.png\">");

  let low_res = image_size_responsive(&Artifacts {
    images: vec![Image {
      src: "https://example.com/a.png".into(),
      srcset: "https://example.com/a.png 640w".into(),
      displayed_width: 200.0,
      displayed_height: 200.0,
      client_rect: Rect {
        top: 0.0,
        bottom: 200.0,
        left: 0.0,
        right: 200.0,
      },
      natural_dimensions: Some(Dimensions {
        width: 100.0,
        height: 100.0,
      }),
      object_fit: "fill".into(),
      rendering: "auto".into(),
      selector: "main > img.banner".into(),
      snippet: "<img class=\"banner\">".into(),
      ..Image::default()
    }],
    viewport: Viewport {
      inner_width: 800.0,
      inner_height: 600.0,
      device_pixel_ratio: 1.0,
    },
    ..Artifacts::default()
  });
  assert!(!low_res.passed);
  assert_eq!(low_res.items[0].selector, "main > img.banner");
  assert_eq!(low_res.items[0].snippet, "<img class=\"banner\">");

  let js = gather_source();
  assert!(js.contains("DENSITY_SRCSET_RE"));
  assert!(js.contains("selector: selectorFor(img)"));
}

#[test]
fn bug6_gather_supports_shadow_dom_and_guards_clipboard_event() {
  let js = gather_source();
  assert!(js.contains("queryAllDeep"));
  assert!(js.contains("shadowRoot"));
  assert!(js.contains("NON_PASTEABLE_TYPES"));
  assert!(js.contains("try {"));
  assert!(js.contains("ClipboardEvent"));
  assert!(js.contains("!el.disabled"));
}

#[test]
fn legacy_artifact_json_deserializes_with_defaults() {
  let legacy = r#"{
    "doctype": null,
    "metas": [{"name": "description", "content": "hello"}],
    "anchors": [],
    "images": [{
      "src": "https://example.com/a.png",
      "srcset": "",
      "displayedWidth": 100,
      "displayedHeight": 100,
      "clientRect": {"top": 0, "bottom": 100, "left": 0, "right": 100},
      "naturalDimensions": {"width": 100, "height": 100},
      "objectFit": "fill",
      "rendering": "auto"
    }],
    "inputs": [],
    "links": [],
    "viewport": {"innerWidth": 800, "innerHeight": 600, "devicePixelRatio": 1},
    "url": "https://example.com/"
  }"#;
  let parsed = parse_artifacts(legacy).expect("legacy payload should deserialize cleanly");
  assert_eq!(parsed.document_title, "");
  assert_eq!(parsed.console_errors, [] as [ConsoleErrorArtifact; 0]);
  assert_eq!(parsed.subresource_urls, [] as [String; 0]);
  assert_eq!(parsed.structured_data, [] as [StructuredDataArtifact; 0]);
  assert_eq!(parsed.images[0].selector, "");
  assert!(!parsed.images[0].has_alt);
}

// ── New SEO audits (+5) ─────────────────────────────────────────────────

#[test]
fn document_title_requires_non_empty_trimmed_text() {
  assert!(!document_title(&Artifacts::default()).passed);
  assert!(
    !document_title(&Artifacts {
      document_title: "   \n\t  ".into(),
      ..Artifacts::default()
    })
    .passed
  );
  let ok = document_title(&Artifacts {
    document_title: "Ferridriver Docs".into(),
    ..Artifacts::default()
  });
  assert!(ok.passed);
  assert_eq!(ok.score, Some(1.0));
}

#[test]
fn image_alt_flags_missing_alt_and_skips_decorative_or_hidden_images() {
  let missing = Image {
    src: "https://example.com/a.png".into(),
    selector: "img.missing".into(),
    snippet: "<img class=\"missing\" src=\"a.png\">".into(),
    has_alt: false,
    ..Image::default()
  };
  let empty_alt = Image {
    src: "https://example.com/b.png".into(),
    has_alt: true,
    alt: String::new(),
    ..Image::default()
  };
  let presentation = Image {
    src: "https://example.com/c.png".into(),
    has_alt: false,
    role: "presentation".into(),
    ..Image::default()
  };
  let role_none = Image {
    src: "https://example.com/d.png".into(),
    has_alt: false,
    role: "none".into(),
    ..Image::default()
  };
  let hidden = Image {
    src: "https://example.com/e.png".into(),
    has_alt: false,
    aria_hidden: true,
    ..Image::default()
  };

  let fail = image_alt(&Artifacts {
    images: vec![
      missing,
      empty_alt.clone(),
      presentation.clone(),
      role_none.clone(),
      hidden.clone(),
    ],
    ..Artifacts::default()
  });
  assert!(!fail.passed);
  assert_eq!(fail.items.len(), 1);
  assert_eq!(fail.items[0].selector, "img.missing");

  let pass = image_alt(&Artifacts {
    images: vec![empty_alt, presentation, role_none, hidden],
    ..Artifacts::default()
  });
  assert!(pass.passed);
}

#[test]
fn hreflang_validates_codes_urls_and_http_link_headers() {
  // ISO 639-1 list must remain sorted for binary_search.
  assert!(crate::seo::ISO_639_1_CODES.windows(2).all(|w| w[0] < w[1]));

  // NotApplicable when no hreflang links exist.
  let na = hreflang(&Artifacts::default());
  assert!(na.passed);
  assert_eq!(na.score_display_mode, ScoreDisplayMode::NotApplicable);
  assert_eq!(na.score, None);

  // Valid HTML + HTTP Link hreflang entries.
  let mut valid = served(
    200,
    vec![header(
      "Link",
      "<https://example.com/es>; rel=\"alternate\"; hreflang=\"es-419\", <https://example.com/>; rel=\"alternate\"; hreflang=\"x-default\"",
    )],
  );
  valid.links = vec![
    Link {
      rel: "alternate".into(),
      href_raw: "https://example.com/zh".into(),
      href: "https://example.com/zh".into(),
      hreflang: "zh-Hans-CN".into(),
    },
    Link {
      rel: "alternate".into(),
      href_raw: "https://example.com/en".into(),
      href: "https://example.com/en".into(),
      hreflang: "en-US".into(),
    },
  ];
  let pass = hreflang(&valid);
  assert!(pass.passed);
  assert_eq!(pass.score_display_mode, ScoreDisplayMode::Binary);

  // Invalid language code (`xx`), underscore (`en_US`), and relative URL (`/fr`).
  let bad = hreflang(&Artifacts {
    links: vec![
      Link {
        rel: "alternate".into(),
        href_raw: "https://example.com/xx".into(),
        href: "https://example.com/xx".into(),
        hreflang: "xx".into(),
      },
      Link {
        rel: "alternate".into(),
        href_raw: "https://example.com/en".into(),
        href: "https://example.com/en".into(),
        hreflang: "en_US".into(),
      },
      Link {
        rel: "alternate".into(),
        href_raw: "/fr".into(),
        href: "https://example.com/fr".into(),
        hreflang: "fr".into(),
      },
    ],
    ..Artifacts::default()
  });
  assert!(!bad.passed);
  assert_eq!(bad.items.len(), 3);
}

#[test]
fn robots_txt_validates_status_and_syntax() {
  // Missing / 404 -> NotApplicable.
  let missing = robots_txt(&Artifacts::default());
  assert_eq!(missing.score_display_mode, ScoreDisplayMode::NotApplicable);

  let not_found = robots_txt(&Artifacts {
    robots_txt: Some(RobotsTxt {
      status: Some(404),
      content: None,
    }),
    ..Artifacts::default()
  });
  assert_eq!(not_found.score_display_mode, ScoreDisplayMode::NotApplicable);

  // 5xx -> Fail.
  let server_err = robots_txt(&Artifacts {
    robots_txt: Some(RobotsTxt {
      status: Some(503),
      content: None,
    }),
    ..Artifacts::default()
  });
  assert!(!server_err.passed);
  assert!(server_err.explanation.unwrap_or_default().contains("503"));

  // Valid robots.txt -> Pass.
  let ok = robots_txt(&Artifacts {
    robots_txt: Some(RobotsTxt {
      status: Some(200),
      content: Some(
        "# Comment\nUser-agent: *\nDisallow: /private\nAllow: /\nSitemap: https://example.com/sitemap.xml\n".into(),
      ),
    }),
    ..Artifacts::default()
  });
  assert!(ok.passed);
  assert_eq!(ok.score_display_mode, ScoreDisplayMode::Binary);

  // Invalid directives: Disallow before User-agent, unknown directive, relative Sitemap, bad line.
  let bad = robots_txt(&Artifacts {
    robots_txt: Some(RobotsTxt {
      status: Some(200),
      content: Some("Disallow: /early\nUser-agent: *\nFoo-Bar: 123\nSitemap: /relative.xml\njust garbage\n".into()),
    }),
    ..Artifacts::default()
  });
  assert!(!bad.passed);
  assert_eq!(bad.items.len(), 4);
}

#[test]
fn structured_data_validates_json_ld_as_informative() {
  let na = structured_data(&Artifacts::default());
  assert_eq!(na.score_display_mode, ScoreDisplayMode::NotApplicable);

  let ok = structured_data(&Artifacts {
    structured_data: vec![StructuredDataArtifact {
      kind: "json-ld".into(),
      raw: r#"{"@context":"https://schema.org","@graph":[{"@type":"Organization","name":"Acme"}]}"#.into(),
      ..StructuredDataArtifact::default()
    }],
    ..Artifacts::default()
  });
  assert!(ok.passed);
  assert_eq!(ok.score_display_mode, ScoreDisplayMode::Informative);
  assert_eq!(ok.score, None);

  let broken = structured_data(&Artifacts {
    structured_data: vec![
      StructuredDataArtifact {
        kind: "json-ld".into(),
        raw: "{not valid json".into(),
        ..StructuredDataArtifact::default()
      },
      StructuredDataArtifact {
        kind: "json-ld".into(),
        raw: r#"{"name":"Missing context and type"}"#.into(),
        ..StructuredDataArtifact::default()
      },
    ],
    ..Artifacts::default()
  });
  assert!(!broken.passed);
  assert_eq!(broken.score_display_mode, ScoreDisplayMode::Informative);
  assert_eq!(broken.items.len(), 3);
}

// ── New Best Practices audits (+4) ──────────────────────────────────────

#[test]
fn is_on_https_accepts_https_and_loopback_and_rejects_insecure_subresources() {
  assert_eq!(
    is_on_https(&Artifacts::default()).score_display_mode,
    ScoreDisplayMode::NotApplicable
  );

  for safe in [
    "https://example.com/app",
    "http://localhost:3000/app",
    "http://127.0.0.1:8080/page",
    "http://[::1]:8080/page",
  ] {
    assert!(
      is_on_https(&Artifacts {
        url: safe.into(),
        subresource_urls: vec![
          "https://cdn.example.com/a.js".into(),
          "http://localhost:3000/dev.js".into(),
        ],
        ..Artifacts::default()
      })
      .passed,
      "{safe} should pass"
    );
  }

  let insecure_page = is_on_https(&Artifacts {
    url: "http://example.com/".into(),
    ..Artifacts::default()
  });
  assert!(!insecure_page.passed);
  assert_eq!(insecure_page.items.len(), 1);

  let mixed_content = is_on_https(&Artifacts {
    url: "https://example.com/".into(),
    subresource_urls: vec![
      "http://cdn.example.com/script.js".into(),
      "http://cdn.example.com/script.js".into(), // deduplicated
      "http://assets.example.com/img.png".into(),
    ],
    ..Artifacts::default()
  });
  assert!(!mixed_content.passed);
  assert_eq!(mixed_content.items.len(), 2);
}

#[test]
fn errors_in_console_fails_when_errors_are_present() {
  assert!(errors_in_console(&Artifacts::default()).passed);

  let fail = errors_in_console(&Artifacts {
    console_errors: vec![ConsoleErrorArtifact {
      message: "Uncaught TypeError: x is not a function".into(),
      source: "javascript".into(),
      url: "https://example.com/app.js".into(),
    }],
    ..Artifacts::default()
  });
  assert!(!fail.passed);
  assert_eq!(fail.items.len(), 1);
  assert!(fail.items[0].detail.contains("TypeError"));
  assert_eq!(fail.items[0].snippet, "https://example.com/app.js");
}

#[test]
fn charset_accepts_header_meta_charset_or_http_equiv() {
  assert!(!charset(&Artifacts::default()).passed);

  // Content-Type header
  assert!(charset(&served(200, vec![header("Content-Type", "text/html; charset=utf-8")])).passed);

  // <meta charset="utf-8">
  assert!(
    charset(&Artifacts {
      metas: vec![Meta {
        charset: "utf-8".into(),
        ..Meta::default()
      }],
      ..Artifacts::default()
    })
    .passed
  );

  // <meta http-equiv="content-type" content="text/html; charset=UTF-8">
  assert!(
    charset(&Artifacts {
      metas: vec![Meta {
        http_equiv: "content-type".into(),
        content: "text/html; charset=UTF-8".into(),
        ..Meta::default()
      }],
      ..Artifacts::default()
    })
    .passed
  );
}

#[test]
fn viewport_validates_width_and_zoom_restrictions() {
  assert!(!viewport(&Artifacts::default()).passed);

  assert!(
    viewport(&Artifacts {
      metas: vec![meta("viewport", "width=device-width, initial-scale=1")],
      ..Artifacts::default()
    })
    .passed
  );

  assert!(
    viewport(&Artifacts {
      metas: vec![meta("viewport", "width=device-width, maximum-scale=2.0")],
      ..Artifacts::default()
    })
    .passed
  );

  // Missing width
  assert!(
    !viewport(&Artifacts {
      metas: vec![meta("viewport", "initial-scale=1")],
      ..Artifacts::default()
    })
    .passed
  );

  // Disables zoom via user-scalable=no
  assert!(
    !viewport(&Artifacts {
      metas: vec![meta("viewport", "width=device-width, user-scalable=no")],
      ..Artifacts::default()
    })
    .passed
  );

  // Disables zoom via maximum-scale < 2
  assert!(
    !viewport(&Artifacts {
      metas: vec![meta(
        "viewport",
        "width=device-width, initial-scale=1, maximum-scale=1.5"
      )],
      ..Artifacts::default()
    })
    .passed
  );
}

// ── Security header audits (+5) ─────────────────────────────────────────

#[test]
fn security_header_audits_evaluate_strong_weak_and_missing_headers() {
  // Without main_document or CSP meta, all 5 are NotApplicable.
  assert_eq!(
    csp_xss(&Artifacts::default()).score_display_mode,
    ScoreDisplayMode::NotApplicable
  );
  assert_eq!(
    has_hsts(&Artifacts::default()).score_display_mode,
    ScoreDisplayMode::NotApplicable
  );
  assert_eq!(
    origin_isolation(&Artifacts::default()).score_display_mode,
    ScoreDisplayMode::NotApplicable
  );
  assert_eq!(
    clickjacking_mitigation(&Artifacts::default()).score_display_mode,
    ScoreDisplayMode::NotApplicable
  );
  assert_eq!(
    trusted_types_xss(&Artifacts::default()).score_display_mode,
    ScoreDisplayMode::NotApplicable
  );

  // Fully hardened headers -> all 5 informative checks pass (security score = 100).
  let hardened = served(
    200,
    vec![
      header(
        "Content-Security-Policy",
        "default-src 'self'; script-src 'self'; object-src 'none'; base-uri 'self'; frame-ancestors 'none'; require-trusted-types-for 'script'",
      ),
      header(
        "Strict-Transport-Security",
        "max-age=63072000; includeSubDomains; preload",
      ),
      header("Cross-Origin-Opener-Policy", "same-origin"),
    ],
  );
  assert!(csp_xss(&hardened).passed);
  assert!(has_hsts(&hardened).passed);
  assert!(origin_isolation(&hardened).passed);
  assert!(clickjacking_mitigation(&hardened).passed);
  assert!(trusted_types_xss(&hardened).passed);

  let report = run(&hardened, &PageQualityOptions::default());
  assert_eq!(report.scores.security, Some(100));

  // Weak CSP (`unsafe-inline`, missing `object-src 'none'`, missing `base-uri`)
  let weak_csp = csp_xss(&served(
    200,
    vec![header("Content-Security-Policy", "script-src 'self' 'unsafe-inline'")],
  ));
  assert!(!weak_csp.passed);
  assert_eq!(weak_csp.score_display_mode, ScoreDisplayMode::Informative);
  assert_eq!(weak_csp.items.len(), 3);

  // CSP via `<meta http-equiv="Content-Security-Policy">` works for csp-xss & trusted-types,
  // but does NOT satisfy clickjacking-mitigation (per CSP spec, frame-ancestors is ignored in meta).
  let mut meta_csp = served(200, Vec::new());
  meta_csp.metas = vec![Meta {
    http_equiv: "content-security-policy".into(),
    content: "script-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; require-trusted-types-for 'script'"
      .into(),
    ..Meta::default()
  }];
  assert!(csp_xss(&meta_csp).passed);
  assert!(trusted_types_xss(&meta_csp).passed);
  assert!(!clickjacking_mitigation(&meta_csp).passed);

  // X-Frame-Options: SAMEORIGIN satisfies clickjacking-mitigation.
  assert!(clickjacking_mitigation(&served(200, vec![header("X-Frame-Options", "SAMEORIGIN")])).passed);

  // Short HSTS max-age / missing directives fail.
  let weak_hsts = has_hsts(&served(200, vec![header("Strict-Transport-Security", "max-age=3600")]));
  assert!(!weak_hsts.passed);
  assert_eq!(weak_hsts.items.len(), 3);

  // COOP `same-origin-allow-popups` passes; `unsafe-none` fails.
  assert!(
    origin_isolation(&served(
      200,
      vec![header(
        "Cross-Origin-Opener-Policy",
        "same-origin-allow-popups; report-to=\"default\""
      )]
    ))
    .passed
  );
  assert!(!origin_isolation(&served(200, vec![header("Cross-Origin-Opener-Policy", "unsafe-none")])).passed);
}

// ── Scoring, Filtering, Budget, and Renderers ───────────────────────────

#[test]
fn weighted_category_scoring_and_filtering_options() {
  // Clean HTTPS page with all binary audits passing and 2 of 5 security headers passing.
  let mut clean = served(
    200,
    vec![
      header("Content-Type", "text/html; charset=utf-8"),
      header("Cross-Origin-Opener-Policy", "same-origin"),
      header("X-Frame-Options", "DENY"),
    ],
  );
  clean.doctype = Some(Doctype {
    name: "html".into(),
    public_id: String::new(),
    system_id: String::new(),
    document_compat_mode: "CSS1Compat".into(),
  });
  clean.document_title = "Example".into();
  clean.metas = vec![
    meta("description", "A clean page"),
    meta("viewport", "width=device-width, initial-scale=1"),
  ];

  let report = run_with_options(&clean, &PageQualityOptions::default());
  assert_eq!(report.scores.seo, Some(100));
  assert_eq!(report.scores.best_practices, Some(100));
  assert_eq!(report.scores.security, Some(40)); // 2 / 5 = 40%
  assert!(
    report.failures().is_empty(),
    "informative warnings must not appear in failures()"
  );
  assert_eq!(report.warnings().len(), 3); // 3 missing security headers
  assert!(report.summary.not_applicable >= 4); // canonical, hreflang, robots-txt, structured-data

  // Failing `is-on-https` (weight 5) vs failing `doctype` (weight 1) changes Best Practices score proportionally.
  let mut insecure = clean.clone();
  insecure.url = "http://example.com/page".into();
  insecure.main_document = Some(MainDocument {
    url: "http://example.com/page".into(),
    status_code: 200,
    response_headers: vec![header("Content-Type", "text/html; charset=utf-8")],
  });
  let bp_only = run_with_options(
    &insecure,
    &PageQualityOptions {
      categories: vec![AuditCategory::BestPractices],
      include_not_applicable: false,
      ..PageQualityOptions::default()
    },
  );
  assert_eq!(bp_only.scores.seo, None);
  // Binary BP weights: doctype(1) + charset(1) + viewport(1) + aspect(1) + responsive(1) + paste(3) + console(1) = 9 passing, is-on-https(5) failing => 9/14 = 64%
  assert_eq!(bp_only.scores.best_practices, Some(64));
  assert!(bp_only.by_category(AuditCategory::Seo).is_empty());
  assert!(!bp_only.by_category(AuditCategory::BestPractices).is_empty());

  // Exclude option removes specific audits; include_not_applicable=false strips N/A from `audits`.
  let filtered = run_with_options(
    &clean,
    &PageQualityOptions {
      exclude: vec!["doctype".into(), "has-hsts".into()],
      include_not_applicable: false,
      ..PageQualityOptions::default()
    },
  );
  assert!(!filtered.audits.iter().any(|a| a.id == "doctype" || a.id == "has-hsts"));
  assert!(
    !filtered
      .audits
      .iter()
      .any(|a| a.score_display_mode == ScoreDisplayMode::NotApplicable)
  );
  // Summary still records N/A count even when filtered out of `audits`.
  assert!(filtered.summary.not_applicable >= 4);
}

#[test]
fn options_helper_flags_main_document_and_robots_needs() {
  let dom_only = PageQualityOptions {
    only: vec!["doctype".into(), "document-title".into()],
    ..PageQualityOptions::default()
  };
  assert!(!dom_only.needs_main_document());
  assert!(!dom_only.needs_robots_txt());

  let hsts_only = PageQualityOptions {
    only: vec!["has-hsts".into()],
    ..PageQualityOptions::default()
  };
  assert!(hsts_only.needs_main_document());
  assert!(!hsts_only.needs_robots_txt());

  let robots_only = PageQualityOptions {
    only: vec!["robots-txt".into()],
    ..PageQualityOptions::default()
  };
  assert!(robots_only.needs_robots_txt());
}

#[test]
fn audit_budget_evaluates_all_thresholds() {
  let budget = AuditBudget {
    min_performance: Some(90),
    min_accessibility: Some(95),
    min_best_practices: Some(90),
    min_seo: Some(90),
    min_security: Some(80),
    max_lcp_ms: Some(2500.0),
    max_fcp_ms: Some(1800.0),
    max_tbt_ms: Some(200.0),
    max_cls: Some(0.1),
    max_a11y_violations: Some(0),
  };

  let passing_scores = AuditScores {
    performance: Some(95),
    accessibility: Some(100),
    best_practices: Some(92),
    seo: Some(100),
    security: Some(80),
  };
  let passing_metrics = AuditMetrics {
    lcp_ms: Some(1800.0),
    fcp_ms: Some(900.0),
    tbt_ms: Some(50.0),
    cls: Some(0.02),
    a11y_violations: Some(0),
  };
  assert_eq!(
    budget.evaluate(&passing_scores, &passing_metrics),
    [] as [BudgetViolation; 0]
  );

  let failing_scores = AuditScores {
    performance: Some(72),
    accessibility: Some(88),
    best_practices: Some(85),
    seo: Some(80),
    security: Some(40),
  };
  let failing_metrics = AuditMetrics {
    lcp_ms: Some(3200.0),
    fcp_ms: Some(2100.0),
    tbt_ms: Some(450.0),
    cls: Some(0.25),
    a11y_violations: Some(3),
  };
  let violations = budget.evaluate(&failing_scores, &failing_metrics);
  assert_eq!(violations.len(), 10);
  assert!(violations.iter().any(|v| v.metric == "lcp" && v.actual == "3200ms"));
  assert!(violations.iter().any(|v| v.metric == "cls" && v.actual == "0.250"));
  assert!(
    violations
      .iter()
      .any(|v| v.metric == "a11y-violations" && v.actual == "3")
  );

  // Unmeasured (`None`) metrics are skipped cleanly.
  assert_eq!(
    budget.evaluate(&AuditScores::default(), &AuditMetrics::default()),
    [] as [BudgetViolation; 0]
  );
}

#[test]
fn markdown_terminal_and_html_renderers_produce_safe_structured_output() {
  let mut artifacts = served(200, Vec::new());
  artifacts.url = "https://example.com/<script>alert(1)</script>".into();
  artifacts.console_errors = vec![
    ConsoleErrorArtifact {
      message: "err 1".into(),
      source: "js".into(),
      url: "https://example.com/a.js".into(),
    },
    ConsoleErrorArtifact {
      message: "err 2".into(),
      source: "js".into(),
      url: "https://example.com/b.js".into(),
    },
  ];
  let quality = run(&artifacts, &PageQualityOptions::default());

  // Compact Markdown truncation at max_items_per_audit=1.
  let md = quality.to_markdown(1);
  assert!(md.contains("**Category Scores:**"));
  assert!(md.contains("## Failures"));
  assert!(md.contains("errors-in-console"));
  assert!(md.contains("... and 1 more"));
  assert!(md.contains("## Warnings & Security Advisories"));

  let mut unified = AuditReport::from_quality(artifacts.url, quality);
  unified.title = Some("Test <Title> & Co".into());
  unified.scores.performance = Some(92);
  unified.metrics.lcp_ms = Some(1950.0);
  unified.metrics.cls = Some(0.05);
  unified.apply_budget(&AuditBudget {
    min_seo: Some(95),
    ..AuditBudget::default()
  });

  let full_md = unified.to_markdown(2);
  assert!(full_md.contains("# Lighthouse Audit Report"));
  assert!(full_md.contains("## Budget Violations"));
  assert!(full_md.contains("LCP"));

  let term = unified.to_terminal(2);
  assert!(term.contains("FERRIDRIVER AUDIT REPORT"));
  assert!(term.contains("BUDGET VIOLATIONS"));
  assert!(term.contains("Performance"));

  let html = render_html_report(&unified);
  assert!(html.starts_with("<!DOCTYPE html>"));
  assert!(html.contains("<svg"));
  assert!(html.contains("Toggle Theme"));
  assert!(html.contains("Budget Violations"));
  assert!(html.contains("1950 ms"));
  // Verify XSS escaping of untrusted URL and title!
  assert!(!html.contains("<script>alert(1)</script>"));
  assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
  assert!(html.contains("Test &lt;Title&gt; &amp; Co"));
}

// ── Lighthouse 13.7.0 Category Scoring Conformance ──────────────────────

mod lighthouse_conformance {
  use super::*;

  /// Clean HTTPS page where all 8 binary Best Practices audits pass, 0 of 5
  /// informative security headers are present, `canonical` / `hreflang` /
  /// `robots-txt` are `NotApplicable`, and `structured-data` is `Informative`.
  fn clean_https_page() -> Artifacts {
    let mut artifacts = served(200, vec![header("Content-Type", "text/html; charset=utf-8")]);
    artifacts.doctype = Some(Doctype {
      name: "html".into(),
      public_id: String::new(),
      system_id: String::new(),
      document_compat_mode: "CSS1Compat".into(),
    });
    artifacts.document_title = "Lighthouse 13.7.0 Conformance".into();
    artifacts.metas = vec![
      meta("description", "Valid meta description for SEO conformance."),
      meta("viewport", "width=device-width, initial-scale=1"),
    ];
    artifacts.structured_data = vec![StructuredDataArtifact {
      kind: "json-ld".into(),
      raw: r#"{"@context":"https://schema.org","@type":"WebPage","name":"Conformance"}"#.into(),
      ..StructuredDataArtifact::default()
    }];
    artifacts
  }

  /// Same as [`clean_https_page`], plus a valid self-referencing canonical URL
  /// so there are 7 weight-1 binary SEO audits alongside `is-crawlable`.
  fn clean_https_page_with_canonical() -> Artifacts {
    let mut artifacts = clean_https_page();
    artifacts.links = vec![link(
      "canonical",
      "https://example.com/page",
      "https://example.com/page",
    )];
    artifacts
  }

  fn audit_by_id<'a>(report: &'a PageQualityReport, id: &str) -> Option<&'a AuditResult> {
    report.audits.iter().find(|a| a.id == id)
  }

  #[test]
  fn wire_weights_and_exact_seo_weight_match_lighthouse_13_7_0() {
    let report = run(&clean_https_page_with_canonical(), &PageQualityOptions::default());

    // Best Practices binary weights (total = 14: 5 + 3 + 1*6).
    assert_eq!(audit_by_id(&report, "is-on-https").map(|a| a.weight), Some(5));
    assert_eq!(
      audit_by_id(&report, "paste-preventing-inputs").map(|a| a.weight),
      Some(3)
    );
    for id in [
      "image-aspect-ratio",
      "image-size-responsive",
      "doctype",
      "charset",
      "errors-in-console",
      "viewport",
    ] {
      assert_eq!(
        audit_by_id(&report, id).map(|a| (a.score_display_mode, a.weight)),
        Some((ScoreDisplayMode::Binary, 1)),
        "{id} must be Binary weight 1"
      );
    }

    // Security advisories and informative SEO carry weight 0 so they never distort Lighthouse scores.
    for id in [
      "structured-data",
      "csp-xss",
      "has-hsts",
      "origin-isolation",
      "clickjacking-mitigation",
      "trusted-types-xss",
    ] {
      assert_eq!(
        audit_by_id(&report, id).map(|a| (a.score_display_mode, a.weight)),
        Some((ScoreDisplayMode::Informative, 0)),
        "{id} must be Informative weight 0"
      );
    }

    // SEO wire weights: `is-crawlable` stays `u32 = 4` on the wire while exact
    // Lighthouse 13.7.0 scoring weight is `93 / 23 = 4.043478260869565`.
    assert_eq!(audit_by_id(&report, "is-crawlable").map(|a| a.weight), Some(4));
    assert!(
      (lighthouse_seo_weight("is-crawlable", 4) - (93.0_f64 / 23.0_f64)).abs() < 1e-12,
      "is-crawlable exact weight must equal 93/23"
    );
    assert!(
      (LIGHTHOUSE_IS_CRAWLABLE_WEIGHT - 4.043_478_260_869_565_f64).abs() < 1e-12,
      "is-crawlable exact weight must match Lighthouse 13.7.0 default-config.js"
    );
    for id in [
      "document-title",
      "meta-description",
      "http-status-code",
      "link-text",
      "crawlable-anchors",
      "robots-txt",
      "image-alt",
      "hreflang",
      "canonical",
    ] {
      assert_eq!(
        audit_by_id(&report, id).map(|a| a.weight),
        Some(1),
        "{id} must have SEO weight 1"
      );
    }
  }

  #[test]
  fn best_practices_score_is_100_even_with_zero_security_headers() {
    let report = run(&clean_https_page(), &PageQualityOptions::default());

    assert_eq!(report.scores.best_practices, Some(100));
    assert_eq!(report.scores.security, Some(0));
    assert!(report.failures().is_empty());
  }

  #[test]
  fn best_practices_score_when_only_paste_preventing_inputs_fails_is_79() {
    let mut page = clean_https_page();
    page.inputs = vec![Input {
      r#type: "password".into(),
      prevents_paste: Some(true),
      selector: "input#password".into(),
      snippet: "<input id=\"password\" type=\"password\">".into(),
    }];

    let report = run(&page, &PageQualityOptions::default());

    let failures = report.failures();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].id, "paste-preventing-inputs");
    assert_eq!(failures[0].weight, 3);
    // round(100 * 11 / 14) = 79
    assert_eq!(report.scores.best_practices, Some(79));
  }

  #[test]
  fn best_practices_score_when_only_is_on_https_fails_is_64() {
    let mut page = clean_https_page();
    page.url = "http://example.com/page".into();
    page.main_document = Some(MainDocument {
      url: "http://example.com/page".into(),
      status_code: 200,
      response_headers: vec![header("Content-Type", "text/html; charset=utf-8")],
    });

    let report = run(&page, &PageQualityOptions::default());

    let failures = report.failures();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].id, "is-on-https");
    assert_eq!(failures[0].weight, 5);
    // round(100 * 9 / 14) = 64
    assert_eq!(report.scores.best_practices, Some(64));
  }

  #[test]
  fn best_practices_score_when_only_errors_in_console_fails_is_93() {
    let mut page = clean_https_page();
    page.console_errors = vec![ConsoleErrorArtifact {
      message: "Uncaught ReferenceError: boom is not defined".into(),
      source: "javascript".into(),
      url: "https://example.com/app.js".into(),
    }];

    let report = run(&page, &PageQualityOptions::default());

    let failures = report.failures();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].id, "errors-in-console");
    assert_eq!(failures[0].weight, 1);
    // round(100 * 13 / 14) = 93
    assert_eq!(report.scores.best_practices, Some(93));
  }

  #[test]
  fn seo_score_is_100_excluding_not_applicable_and_informative_audits() {
    let mut page = clean_https_page();
    // Even an informative warning on `structured-data` must never reduce the SEO score.
    page.structured_data = vec![StructuredDataArtifact {
      kind: "json-ld".into(),
      raw: "{invalid json".into(),
      ..StructuredDataArtifact::default()
    }];

    let report = run(&page, &PageQualityOptions::default());

    for na_id in ["canonical", "hreflang", "robots-txt"] {
      assert_eq!(
        audit_by_id(&report, na_id).map(|a| (a.score_display_mode, a.score)),
        Some((ScoreDisplayMode::NotApplicable, None)),
        "{na_id} should be NotApplicable"
      );
    }
    assert_eq!(
      audit_by_id(&report, "structured-data").map(|a| (a.score_display_mode, a.score, a.passed)),
      Some((ScoreDisplayMode::Informative, None, false))
    );
    assert_eq!(report.scores.seo, Some(100));
  }

  #[test]
  fn seo_score_when_only_is_crawlable_fails_matches_lighthouse_13_7_0_exact_integer_63() {
    let mut page = clean_https_page_with_canonical();
    page.metas.push(meta("robots", "noindex"));

    let report = run(&page, &PageQualityOptions::default());

    let seo_binary: Vec<&AuditResult> = report
      .by_category(AuditCategory::Seo)
      .into_iter()
      .filter(|a| a.score_display_mode == ScoreDisplayMode::Binary)
      .collect();
    assert_eq!(seo_binary.len(), 8, "7 weight-1 SEO audits + is-crawlable");
    let failures = report.failures();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].id, "is-crawlable");
    assert_eq!(failures[0].weight, 4);
    // Exact LH 13.7.0: round(100 * 7.0 / (7.0 + 4.043478260869565)) = 63
    // (Whereas naive integer weight 4 would wrongly produce round(700 / 11) = 64.)
    assert_eq!(report.scores.seo, Some(63));
  }

  #[test]
  fn seo_score_when_only_meta_description_fails_matches_lighthouse_13_7_0_exact_integer_91() {
    let mut page = clean_https_page_with_canonical();
    page.metas.retain(|m| !m.name.eq_ignore_ascii_case("description"));

    let report = run(&page, &PageQualityOptions::default());

    let seo_binary: Vec<&AuditResult> = report
      .by_category(AuditCategory::Seo)
      .into_iter()
      .filter(|a| a.score_display_mode == ScoreDisplayMode::Binary)
      .collect();
    assert_eq!(seo_binary.len(), 8, "7 weight-1 SEO audits + is-crawlable");
    let failures = report.failures();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].id, "meta-description");
    assert_eq!(failures[0].weight, 1);
    // Exact LH 13.7.0: round(100 * (6.0 + 4.043478260869565) / (7.0 + 4.043478260869565)) = 91
    assert_eq!(report.scores.seo, Some(91));
  }
}
