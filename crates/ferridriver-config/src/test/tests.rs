//! Configuration unit tests.

use super::*;

#[cfg(test)]
mod color_scheme_config_tests {
  use super::{ColorSchemeSetting, ContextConfig};

  fn parse(json: &str) -> ContextConfig {
    serde_json::from_str(json).expect("parse")
  }

  #[test]
  fn null_is_kept_apart_from_an_absent_key() {
    assert_eq!(parse("{}").color_scheme, None);
    assert_eq!(
      parse(r#"{"colorScheme":null}"#).color_scheme,
      Some(ColorSchemeSetting::Null)
    );
    assert_eq!(
      parse(r#"{"colorScheme":"dark"}"#).color_scheme,
      Some(ColorSchemeSetting::Scheme("dark".into()))
    );
  }

  #[test]
  fn an_absent_key_survives_a_round_trip() {
    let written = serde_json::to_string(&parse("{}")).expect("serialize");
    assert_eq!(parse(&written).color_scheme, None);
    let written = serde_json::to_string(&parse(r#"{"colorScheme":null}"#)).expect("serialize");
    assert_eq!(parse(&written).color_scheme, Some(ColorSchemeSetting::Null));
  }

  #[test]
  fn the_fixture_value_is_light_unless_written() {
    assert_eq!(parse("{}").color_scheme_fixture(), Some("light"));
    assert_eq!(parse(r#"{"colorScheme":"dark"}"#).color_scheme_fixture(), Some("dark"));
    assert_eq!(parse(r#"{"colorScheme":null}"#).color_scheme_fixture(), None);
  }
}

#[cfg(test)]
mod reporter_config_tests {
  use std::collections::BTreeMap;

  use super::ReporterConfig;

  fn parse(toml_src: &str) -> Vec<ReporterConfig> {
    #[derive(serde::Deserialize)]
    struct Wrapper {
      reporter: Vec<ReporterConfig>,
    }
    toml::from_str::<Wrapper>(toml_src).expect("parse").reporter
  }

  #[test]
  fn options_beside_the_name_are_options() {
    let parsed = parse(
      r#"
        [[reporter]]
        name = "junit"
        outputFile = "j.xml"
        includeRetries = true
      "#,
    );
    assert_eq!(parsed[0].name, "junit");
    assert_eq!(parsed[0].options["outputFile"], serde_json::json!("j.xml"));
    assert_eq!(parsed[0].options["includeRetries"], serde_json::json!(true));
  }

  #[test]
  fn an_explicit_options_table_still_works_and_wins() {
    let parsed = parse(
      r#"
        [[reporter]]
        name = "junit"
        outputFile = "beside.xml"
        [reporter.options]
        outputFile = "table.xml"
      "#,
    );
    assert_eq!(parsed[0].options["outputFile"], serde_json::json!("table.xml"));
  }

  #[test]
  fn a_bare_string_names_a_reporter_without_options() {
    let parsed = parse(r#"reporter = ["list", "html"]"#);
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].name, "list");
    assert!(parsed[1].options.is_empty());
  }

  #[test]
  fn playwright_pairs_name_a_reporter_and_its_options() {
    let parsed = parse(r#"reporter = [["list"], ["junit", { outputFile = "j.xml" }]]"#);
    assert_eq!(parsed[0].name, "list");
    assert!(parsed[0].options.is_empty());
    assert_eq!(parsed[1].name, "junit");
    assert_eq!(parsed[1].options["outputFile"], serde_json::json!("j.xml"));
  }

  #[test]
  fn a_pair_without_a_name_or_with_a_third_entry_is_an_error() {
    #[derive(serde::Deserialize)]
    struct Wrapper {
      reporter: Vec<ReporterConfig>,
    }
    let parse = |src: &str| toml::from_str::<Wrapper>(src).map(|wrapper| wrapper.reporter);
    assert!(parse("reporter = [[{ outputFile = \"x\" }]]\n").is_err());
    assert!(parse("reporter = [[\"list\", {}, {}]]\n").is_err());
  }

  #[test]
  fn a_test_section_takes_playwright_single_values() {
    let config: super::TestConfig = serde_json::from_value(serde_json::json!({
      "reporter": "html",
      "testMatch": "e2e/**/*.spec.ts",
      "testIgnore": "e2e/console/**",
      "projects": [{ "name": "console", "testMatch": "console/*.spec.ts", "testIgnore": ["a/**", "b/**"] }],
    }))
    .expect("parse");
    assert_eq!(config.reporter.len(), 1);
    assert_eq!(config.reporter[0].name, "html");
    assert_eq!(config.test_match, ["e2e/**/*.spec.ts"]);
    assert_eq!(config.test_ignore, ["e2e/console/**"]);
    assert_eq!(
      config.projects[0].test_match.as_deref(),
      Some(&["console/*.spec.ts".into()][..])
    );
    assert_eq!(config.projects[0].test_ignore.as_ref().map(Vec::len), Some(2));
  }

  #[test]
  fn a_missing_name_is_an_error_rather_than_a_nameless_reporter() {
    let parsed = toml::from_str::<BTreeMap<String, Vec<ReporterConfig>>>("[[reporter]]\noutputFile = \"x\"\n");
    assert!(parsed.is_err());
  }
}

#[cfg(test)]
mod expect_config_tests {
  use super::{ExpectConfig, ProjectConfig, TestConfig};

  fn config(toml_src: &str) -> TestConfig {
    toml::from_str::<TestConfig>(toml_src).expect("parse")
  }

  fn config_error(toml_src: &str) -> String {
    toml::from_str::<TestConfig>(toml_src)
      .expect_err("rejected")
      .to_string()
  }

  #[test]
  fn video_takes_a_mode_or_a_mode_with_its_size() {
    let on = config("video = \"on\"\n").video;
    assert_eq!((on.mode, on.width, on.height), (super::VideoMode::On, None, None));
    let sized = config("[video]\nmode = \"retain-on-failure\"\nwidth = 640\nheight = 360\n").video;
    assert_eq!(
      (sized.mode, sized.frame_size(Some((1280, 720)))),
      (super::VideoMode::RetainOnFailure, (640, 360))
    );
    assert_eq!(config("").video.mode, super::VideoMode::Off);
  }

  #[test]
  fn an_unsized_video_follows_the_viewport_within_800_by_800() {
    let video = config("video = \"on\"\n").video;
    assert_eq!(video.frame_size(Some((1280, 720))), (800, 450));
    assert_eq!(video.frame_size(Some((393, 852))), (368, 800));
    assert_eq!(video.frame_size(Some((640, 481))), (640, 480));
    assert_eq!(video.frame_size(None), (800, 600));
  }

  #[test]
  fn workers_take_a_count_a_numeric_string_or_a_percentage() {
    let cpus =
      u32::try_from(std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get)).expect("cpus");
    assert_eq!(config("workers = 3\n").workers, Some(3));
    assert_eq!(config("workers = \"2\"\n").workers, Some(2));
    assert_eq!(config("workers = \"100%\"\n").workers, Some(cpus));
    assert_eq!(config("workers = \"1%\"\n").workers, Some((cpus / 100).max(1)));
    assert_eq!(super::parse_workers("4x"), Ok(4), "parseInt reads the leading digits");
  }

  #[test]
  fn workers_below_one_or_unreadable_are_refused_with_playwrights_message() {
    assert!(config_error("workers = 0\n").contains("Workers must be a positive number, received 0."));
    assert!(config_error("workers = \"-2\"\n").contains("Workers must be a positive number, received -2."));
    assert!(config_error("workers = \"0%\"\n").contains("Workers must be a positive number, received 0."));
    assert!(config_error("workers = \"many\"\n").contains("Workers many must be a number or percentage."));
    assert!(config_error("workers = 1.5\n").contains("Workers must be a whole number, received 1.5."));
  }

  #[test]
  fn a_project_caps_its_workers_inside_the_runs_budget() {
    let cfg = config("workers = 4\n[[projects]]\nname = \"a\"\nworkers = 2\n[[projects]]\nname = \"b\"\nworkers = 8\n");
    assert_eq!(cfg.merge_project(&cfg.projects[0]).workers, Some(2));
    assert_eq!(cfg.merge_project(&cfg.projects[1]).workers, Some(4));
    assert!(config_error("[[projects]]\nname = \"a\"\nworkers = 0\n").contains("Workers must be a positive number"));
  }

  #[test]
  fn the_flat_expect_timeout_is_the_nested_ones_older_spelling() {
    let cfg = config("expectTimeout = 900\n");
    assert_eq!(cfg.resolved_expect(None).timeout_ms(), 900);

    // The nested key wins where both are set.
    let cfg = config("expectTimeout = 900\n[expect]\ntimeout = 1200\n");
    assert_eq!(cfg.resolved_expect(None).timeout_ms(), 1200);
  }

  #[test]
  fn a_project_expect_block_replaces_the_config_one_whole() {
    // The config sets a screenshot budget AND a timeout; the project
    // sets ONLY a timeout. Playwright's `takeFirst` hands back the
    // project's object as-is, so the screenshot budget is NOT inherited
    // (`playwright/src/common/config.ts:201`).
    let cfg = config(
      r"
        [expect]
        timeout = 1200
        [expect.toHaveScreenshot]
        maxDiffPixelRatio = 0.4
      ",
    );
    let project = ProjectConfig {
      name: "narrow".to_string(),
      expect: Some(ExpectConfig {
        timeout: Some(900),
        ..ExpectConfig::default()
      }),
      ..ProjectConfig::default()
    };

    let resolved = cfg.resolved_expect(Some(&project));
    assert_eq!(resolved.timeout_ms(), 900);
    assert_eq!(
      resolved.to_have_screenshot.max_diff_pixel_ratio, None,
      "a project's expect block replaces the config's whole object, never merges into it"
    );
    // A project with no block of its own does inherit everything.
    let plain = ProjectConfig {
      name: "plain".to_string(),
      ..ProjectConfig::default()
    };
    let inherited = cfg.resolved_expect(Some(&plain));
    assert_eq!(inherited.timeout_ms(), 1200);
    assert_eq!(inherited.to_have_screenshot.max_diff_pixel_ratio, Some(0.4));
  }

  #[test]
  fn a_project_block_without_a_timeout_falls_back_to_the_default_not_the_config() {
    let cfg = config("expectTimeout = 900\n[expect]\ntimeout = 1200\n");
    let project = ProjectConfig {
      name: "p".to_string(),
      expect: Some(ExpectConfig {
        to_pass: super::ToPassConfig {
          timeout: Some(50),
          intervals: None,
        },
        ..ExpectConfig::default()
      }),
      ..ProjectConfig::default()
    };
    let resolved = cfg.resolved_expect(Some(&project));
    assert_eq!(resolved.to_pass.timeout, Some(50));
    assert_eq!(
      resolved.timeout_ms(),
      super::DEFAULT_EXPECT_TIMEOUT_MS,
      "the replaced object is gone, so an unset timeout is Playwright's default"
    );
  }

  #[test]
  fn merge_project_settles_both_spellings() {
    let cfg = config("expectTimeout = 900\n");
    let project = ProjectConfig {
      name: "p".to_string(),
      expect: Some(ExpectConfig {
        timeout: Some(300),
        ..ExpectConfig::default()
      }),
      ..ProjectConfig::default()
    };
    let merged = cfg.merge_project(&project);
    assert_eq!(merged.expect.timeout, Some(300));
    assert_eq!(merged.expect_timeout, 300, "the flat key follows the resolved block");
  }

  #[test]
  fn the_style_path_takes_a_string_or_a_list() {
    let cfg = config(
      r#"
        [expect.toHaveScreenshot]
        stylePath = "a.css"
      "#,
    );
    assert_eq!(
      cfg
        .expect
        .to_have_screenshot
        .style_path
        .as_ref()
        .map(super::StringOrList::to_vec),
      Some(vec!["a.css".to_string()])
    );
    let cfg = config(
      r#"
        [expect.toHaveScreenshot]
        stylePath = ["a.css", "b.css"]
      "#,
    );
    assert_eq!(
      cfg
        .expect
        .to_have_screenshot
        .style_path
        .as_ref()
        .map(super::StringOrList::to_vec),
      Some(vec!["a.css".to_string(), "b.css".to_string()])
    );
  }
}

#[cfg(test)]
mod use_options_tests {
  #[test]
  fn browser_viewport_preserves_absence_null_and_size() {
    let absent: super::BrowserConfig = serde_json::from_value(serde_json::json!({})).unwrap();
    assert!(absent.viewport.is_none());
    let round_trip: super::BrowserConfig = serde_json::from_value(serde_json::to_value(absent).unwrap()).unwrap();
    assert!(round_trip.viewport.is_none());
    let disabled: super::BrowserConfig = serde_json::from_value(serde_json::json!({"viewport":null})).unwrap();
    assert!(matches!(
      disabled.viewport,
      Some(crate::browser::ViewportOverride::Disabled)
    ));
    let sized: super::BrowserConfig =
      serde_json::from_value(serde_json::json!({"viewport":{"width":412,"height":823}})).unwrap();
    let Some(crate::browser::ViewportOverride::Size(size)) = sized.viewport else {
      panic!("expected explicit viewport")
    };
    assert_eq!((size.width, size.height), (412, 823));

    let maximized: super::BrowserConfig = serde_json::from_value(serde_json::json!({"viewport":"maximized"})).unwrap();
    assert!(maximized.viewport_maximized);
    assert!(matches!(
      maximized.viewport,
      Some(crate::browser::ViewportOverride::Disabled)
    ));
    assert_eq!(
      maximized.viewport_option(),
      ferridriver::options::ViewportOption::Maximized
    );
    let serialized = serde_json::to_value(&maximized).unwrap();
    assert_eq!(serialized.get("viewport"), Some(&serde_json::json!("maximized")));

    let use_max = config(
      r#"
        [browser.use]
        viewport = "maximized"
      "#,
    );
    assert!(use_max.browser.use_options.viewport_maximized);
    assert_eq!(
      use_max.browser.viewport_option(),
      ferridriver::options::ViewportOption::Maximized
    );
    assert_eq!(
      serde_json::to_value(&use_max.browser.use_options)
        .unwrap()
        .get("viewport"),
      Some(&serde_json::json!("maximized"))
    );

    assert!(serde_json::from_value::<super::BrowserConfig>(serde_json::json!({"viewport":"fullscreen"})).is_err());
  }

  use super::{ProjectConfig, TestConfig};

  fn config(toml_src: &str) -> TestConfig {
    toml::from_str::<TestConfig>(toml_src).expect("parse")
  }

  #[test]
  fn http_credentials_take_one_table_or_a_list_of_them() {
    let one = config(
      r#"
        [browser.use]
        httpCredentials = { username = "user", password = "pass" }
      "#,
    );
    let one = &one.browser.use_options.http_credentials;
    assert_eq!(one.len(), 1);
    assert_eq!((one[0].username.as_str(), one[0].origin.as_deref()), ("user", None));

    let many = config(
      r#"
        [[browser.use.httpCredentials]]
        username = "alice"
        password = "secret"
        origin = "https://example.com"

        [[browser.use.httpCredentials]]
        username = "user"
        password = "pass"
      "#,
    );
    let many = &many.browser.use_options.http_credentials;
    assert_eq!(many.len(), 2);
    assert_eq!(many[0].origin.as_deref(), Some("https://example.com"));
    assert_eq!(many[1].username, "user");

    assert!(config("").browser.use_options.http_credentials.is_empty());
  }

  #[test]
  fn a_use_key_no_field_claims_survives_parsing() {
    let cfg = config(
      r#"
        [browser.use]
        locale = "de-DE"
        profile = "guest"
        settings = { depth = 2, tags = ["a"] }
      "#,
    );
    assert_eq!(cfg.browser.use_options.locale.as_deref(), Some("de-DE"));
    assert_eq!(cfg.browser.use_options.extra["profile"], serde_json::json!("guest"));
    assert_eq!(
      cfg.browser.use_options.extra["settings"],
      serde_json::json!({ "depth": 2, "tags": ["a"] })
    );
    // A claimed key is NOT duplicated into the open map.
    assert!(!cfg.browser.use_options.extra.contains_key("locale"));
  }

  #[test]
  fn a_project_overlays_open_keys_one_at_a_time() {
    let cfg = config(
      r#"
        [browser.use]
        profile = "guest"
        theme = "light"

        [[projects]]
        name = "admin"
        [projects.browser.use]
        profile = "admin"
      "#,
    );
    let merged = cfg.merge_project(&cfg.projects[0]);
    assert_eq!(merged.browser.use_options.extra["profile"], serde_json::json!("admin"));
    // The key the project did not name is still the config's.
    assert_eq!(merged.browser.use_options.extra["theme"], serde_json::json!("light"));
  }

  /// The root config is normalized before projects merge from it; an
  /// engine normalization filled in must still give way to the engine a
  /// project's device names, as Playwright's `browserName` defaults from
  /// `defaultBrowserType`. One the root names itself still wins.
  #[test]
  fn a_mozilla_channel_is_driven_over_bidi() {
    use ferridriver::backend::BackendKind;
    let kinds = |toml: &str| {
      let mut cfg = config(toml);
      cfg.apply_use_options();
      cfg.browser.normalize();
      cfg.browser.resolve_kinds().unwrap().0
    };
    assert_eq!(kinds("[browser]\nbrowser = \"firefox\""), BackendKind::Juggler);
    assert_eq!(
      kinds("[browser]\nbrowser = \"firefox\"\nchannel = \"moz-firefox\""),
      BackendKind::Bidi
    );
    assert_eq!(
      kinds("[browser]\nbrowser = \"firefox\"\n[browser.use]\nchannel = \"moz-firefox-beta\""),
      BackendKind::Bidi
    );
  }

  #[test]
  fn a_project_device_picks_the_engine_over_a_defaulted_root() {
    let mut cfg = config(
      r#"
        [[projects]]
        name = "firefox"
        [projects.browser.use]
        defaultBrowserType = "firefox"

        [[projects]]
        name = "webkit"
        [projects.browser.use]
        defaultBrowserType = "webkit"
      "#,
    );
    cfg.browser.apply_use_engine();
    cfg.browser.normalize();
    let firefox = cfg.merge_project(&cfg.projects[0]);
    assert_eq!(
      (firefox.browser.browser.as_str(), firefox.browser.backend.as_str()),
      ("firefox", "juggler")
    );
    let webkit = cfg.merge_project(&cfg.projects[1]);
    assert_eq!(
      (webkit.browser.browser.as_str(), webkit.browser.backend.as_str()),
      ("webkit", "webkit")
    );

    let mut named = config(
      r#"
        [browser]
        browser = "chromium"

        [[projects]]
        name = "firefox-device"
        [projects.browser.use]
        defaultBrowserType = "firefox"
      "#,
    );
    named.browser.apply_use_engine();
    named.browser.normalize();
    assert_eq!(named.merge_project(&named.projects[0]).browser.browser, "chromium");
  }

  #[test]
  fn a_project_test_id_attribute_reaches_the_merged_config() {
    let cfg = config(
      r#"
        [browser.use]
        testIdAttribute = "data-testid"

        [[projects]]
        name = "legacy"
        [projects.browser.use]
        testIdAttribute = "data-qa"
      "#,
    );
    let merged = cfg.merge_project(&cfg.projects[0]);
    assert_eq!(merged.browser.use_options.test_id_attribute.as_deref(), Some("data-qa"));
  }

  #[test]
  fn open_use_keys_covers_every_project() {
    let cfg = config(
      r#"
        [browser.use]
        profile = "guest"

        [[projects]]
        name = "one"
        [projects.browser.use]
        profile = "admin"
        onlyHere = 1

        [[projects]]
        name = "two"
      "#,
    );
    let keys: Vec<&str> = cfg.open_use_keys().into_iter().map(String::as_str).collect();
    assert_eq!(keys, vec!["onlyHere", "profile"]);

    // A project with no browser section contributes nothing.
    let bare = TestConfig {
      projects: vec![ProjectConfig::default()],
      ..TestConfig::default()
    };
    assert_eq!(bare.open_use_keys(), [] as [&String; 0]);
  }
}

#[cfg(test)]
mod location_tests {
  use super::TestLocation;

  #[test]
  fn a_trailing_line_and_column_are_a_location() {
    assert_eq!(
      TestLocation::parse("tests/cart.spec.ts:12"),
      Some(TestLocation {
        file: "tests/cart.spec.ts".into(),
        line: 12,
        column: None,
      })
    );
    assert_eq!(
      TestLocation::parse("tests/cart.spec.ts:12:5"),
      Some(TestLocation {
        file: "tests/cart.spec.ts".into(),
        line: 12,
        column: Some(5),
      })
    );
  }

  #[test]
  fn a_plain_path_or_glob_is_not() {
    assert_eq!(TestLocation::parse("tests/**/*.spec.ts"), None);
    assert_eq!(TestLocation::parse("tests/a:b.spec.ts"), None);
    assert_eq!(TestLocation::parse(":12"), None);
  }
}

#[cfg(test)]
mod firefox_user_prefs_tests {
  use super::{ProjectConfig, TestConfig};

  #[test]
  fn a_project_adds_to_the_suite_preferences_and_wins_per_name() {
    let suite: TestConfig = serde_json::from_str(
      r#"{"browser":{"firefoxUserPrefs":{"layout.frame_rate":30,"dom.webnotifications.enabled":false}}}"#,
    )
    .expect("suite");
    let project: ProjectConfig = serde_json::from_str(
      r#"{"name":"bidi","browser":{"browser":"firefox","backend":"bidi","firefoxUserPrefs":{"layout.frame_rate":60}}}"#,
    )
    .expect("project");
    let prefs = suite.merge_project(&project).browser.firefox_user_prefs;
    assert_eq!(prefs.get("layout.frame_rate"), Some(&serde_json::json!(60)));
    assert_eq!(
      prefs.get("dom.webnotifications.enabled"),
      Some(&serde_json::json!(false))
    );
  }
}

#[cfg(test)]
mod bdd_patterns_config_tests {
  use super::TestConfig;

  #[test]
  fn root_features_and_steps_accept_single_string_or_array() {
    let single: TestConfig = toml::from_str(
      r#"
        features = "features/**/*.feature"
        steps = "steps/**/*.ts"
      "#,
    )
    .expect("single-string toml");
    assert_eq!(single.features, vec!["features/**/*.feature"]);
    assert_eq!(single.steps, vec!["steps/**/*.ts"]);

    let many: TestConfig = toml::from_str(
      r#"
        features = ["a/*.feature", "b/*.feature"]
        steps = ["steps/common.ts", "steps/auth.ts"]
      "#,
    )
    .expect("array toml");
    assert_eq!(many.features, vec!["a/*.feature", "b/*.feature"]);
    assert_eq!(many.steps, vec!["steps/common.ts", "steps/auth.ts"]);

    // JSON single string, array, null, and round-trip.
    let from_json: TestConfig = serde_json::from_value(serde_json::json!({
      "features": "e2e/*.feature",
      "steps": ["steps/a.ts", "steps/b.ts"],
    }))
    .expect("json");
    assert_eq!(from_json.features, vec!["e2e/*.feature"]);
    assert_eq!(from_json.steps, vec!["steps/a.ts", "steps/b.ts"]);

    let round_trip: TestConfig =
      serde_json::from_value(serde_json::to_value(&from_json).expect("serialize")).expect("round-trip");
    assert_eq!(round_trip.features, vec!["e2e/*.feature"]);
    assert_eq!(round_trip.steps, vec!["steps/a.ts", "steps/b.ts"]);

    let nulled: TestConfig = serde_json::from_value(serde_json::json!({
      "features": null,
      "steps": null,
    }))
    .expect("null json");
    assert_eq!(nulled.features, Vec::<String>::new());
    assert_eq!(nulled.steps, Vec::<String>::new());
  }

  #[test]
  fn project_features_and_steps_accept_single_string_or_array_and_merge() {
    let cfg: TestConfig = toml::from_str(
      r#"
        features = "features/**/*.feature"
        steps = "steps/base.ts"

        [[projects]]
        name = "single"
        features = "features/smoke.feature"
        steps = "steps/smoke.ts"

        [[projects]]
        name = "many"
        features = ["features/a.feature", "features/b.feature"]
        steps = ["steps/a.ts", "steps/b.ts"]

        [[projects]]
        name = "inherited"
      "#,
    )
    .expect("project toml");

    assert_eq!(
      cfg.projects[0].features.as_deref(),
      Some(&["features/smoke.feature".to_string()][..])
    );
    assert_eq!(
      cfg.projects[0].steps.as_deref(),
      Some(&["steps/smoke.ts".to_string()][..])
    );
    assert_eq!(
      cfg.projects[1].features.as_deref(),
      Some(&["features/a.feature".to_string(), "features/b.feature".to_string()][..])
    );
    assert_eq!(
      cfg.projects[1].steps.as_deref(),
      Some(&["steps/a.ts".to_string(), "steps/b.ts".to_string()][..])
    );
    assert_eq!(cfg.projects[2].features, None);
    assert_eq!(cfg.projects[2].steps, None);

    let merged_single = cfg.merge_project(&cfg.projects[0]);
    assert_eq!(merged_single.features, vec!["features/smoke.feature"]);
    assert_eq!(merged_single.steps, vec!["steps/smoke.ts"]);

    let merged_many = cfg.merge_project(&cfg.projects[1]);
    assert_eq!(merged_many.features, vec!["features/a.feature", "features/b.feature"]);
    assert_eq!(merged_many.steps, vec!["steps/a.ts", "steps/b.ts"]);

    let merged_inherited = cfg.merge_project(&cfg.projects[2]);
    assert_eq!(merged_inherited.features, vec!["features/**/*.feature"]);
    assert_eq!(merged_inherited.steps, vec!["steps/base.ts"]);

    // JSON project round-trip & null handling.
    let from_json: TestConfig = serde_json::from_value(serde_json::json!({
      "projects": [
        { "name": "p1", "features": "f.feature", "steps": "s.ts" },
        { "name": "p2", "features": null, "steps": null }
      ]
    }))
    .expect("json projects");
    assert_eq!(
      from_json.projects[0].features.as_deref(),
      Some(&["f.feature".to_string()][..])
    );
    assert_eq!(from_json.projects[0].steps.as_deref(), Some(&["s.ts".to_string()][..]));
    assert_eq!(from_json.projects[1].features, None);
    assert_eq!(from_json.projects[1].steps, None);

    let round_trip: TestConfig =
      serde_json::from_value(serde_json::to_value(&from_json).expect("serialize")).expect("round-trip");
    assert_eq!(round_trip.projects[0].features, from_json.projects[0].features);
    assert_eq!(round_trip.projects[0].steps, from_json.projects[0].steps);
    assert_eq!(round_trip.projects[1].features, None);
    assert_eq!(round_trip.projects[1].steps, None);
  }

  #[test]
  fn project_browser_headless_inherits_parent_when_omitted_and_overrides_when_set() {
    let headed_parent: TestConfig = toml::from_str(
      r#"
        [browser]
        headless = false

        [[projects]]
        name = "firefox-inherit"
        [projects.browser]
        browser = "firefox"

        [[projects]]
        name = "firefox-explicit-headless"
        [projects.browser]
        browser = "firefox"
        headless = true

        [[projects]]
        name = "use-explicit-headless"
        [projects.use]
        headless = true
      "#,
    )
    .expect("parse headed parent");
    assert!(!headed_parent.browser.headless);
    assert_eq!(
      headed_parent.projects[0]
        .browser
        .as_ref()
        .expect("project browser")
        .headless_override,
      None
    );
    assert!(
      !headed_parent.merge_project(&headed_parent.projects[0]).browser.headless,
      "omitting headless on a project browser block must inherit parent headless=false"
    );
    assert!(
      headed_parent.merge_project(&headed_parent.projects[1]).browser.headless,
      "explicit headless=true on a project browser block must override parent headless=false"
    );
    assert!(
      headed_parent.merge_project(&headed_parent.projects[2]).browser.headless,
      "explicit use.headless=true on a project must override parent headless=false"
    );

    let headless_parent: TestConfig = toml::from_str(
      r#"
        [browser]
        headless = true

        [[projects]]
        name = "firefox-inherit"
        [projects.browser]
        browser = "firefox"

        [[projects]]
        name = "firefox-explicit-headed"
        [projects.browser]
        browser = "firefox"
        headless = false

        [[projects]]
        name = "use-explicit-headed"
        [projects.use]
        headless = false
      "#,
    )
    .expect("parse headless parent");
    assert!(
      headless_parent
        .merge_project(&headless_parent.projects[0])
        .browser
        .headless,
      "omitting headless on a project browser block must inherit parent headless=true"
    );
    assert!(
      !headless_parent
        .merge_project(&headless_parent.projects[1])
        .browser
        .headless,
      "explicit headless=false on a project browser block must override parent headless=true"
    );
    assert!(
      !headless_parent
        .merge_project(&headless_parent.projects[2])
        .browser
        .headless,
      "explicit use.headless=false on a project must override parent headless=true"
    );

    // JSON round-trip preserves omitted `headless` on project browser blocks.
    let round_trip: TestConfig =
      serde_json::from_value(serde_json::to_value(&headed_parent).expect("serialize")).expect("round-trip");
    assert_eq!(
      round_trip.projects[0]
        .browser
        .as_ref()
        .expect("round-trip project browser")
        .headless_override,
      None
    );
    assert!(!round_trip.merge_project(&round_trip.projects[0]).browser.headless);
  }

  #[test]
  fn projects_differing_only_in_use_browser_name_resolve_distinct_engines() {
    let mut cfg: TestConfig = toml::from_str(
      r#"
        [[projects]]
        name = "chromium"
        [projects.use]
        browserName = "chromium"

        [[projects]]
        name = "firefox"
        [projects.use]
        browserName = "firefox"

        [[projects]]
        name = "webkit"
        [projects.use]
        browserName = "webkit"
      "#,
    )
    .expect("parse multi-project config");
    // Root config is normalized before projects merge from it (defaulting to chromium/cdp-pipe).
    cfg.browser.apply_use_engine();
    cfg.browser.normalize();
    assert_eq!(
      (cfg.browser.browser.as_str(), cfg.browser.backend.as_str()),
      ("chromium", "cdp-pipe")
    );

    let chromium = cfg.merge_project(&cfg.projects[0]);
    assert_eq!(
      (chromium.browser.browser.as_str(), chromium.browser.backend.as_str()),
      ("chromium", "cdp-pipe")
    );
    assert!(chromium.browser.resolve_kinds().is_ok());

    let firefox = cfg.merge_project(&cfg.projects[1]);
    assert_eq!(
      (firefox.browser.browser.as_str(), firefox.browser.backend.as_str()),
      ("firefox", "juggler")
    );
    assert!(firefox.browser.resolve_kinds().is_ok());

    let webkit = cfg.merge_project(&cfg.projects[2]);
    assert_eq!(
      (webkit.browser.browser.as_str(), webkit.browser.backend.as_str()),
      ("webkit", "webkit")
    );
    assert!(webkit.browser.resolve_kinds().is_ok());
  }

  #[test]
  fn client_certificates_and_ca_certs_deserialize_merge_and_anchor_paths() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg_path = dir.path().join("ferridriver.toml");
    let inline_pem = "-----BEGIN CERTIFICATE-----\\nAAAA\\n-----END CERTIFICATE-----";
    std::fs::write(
      &cfg_path,
      format!(
        r#"
[test.use]
caCerts = ["certs/root.pem", "{inline_pem}"]

[[test.use.clientCertificates]]
origin = "https://api.internal:8443"
certPath = "certs/client.crt"
keyPath = "certs/client.key"

[[test.projects]]
name = "override"
[test.projects.use]
caCerts = ["certs/project-ca.pem"]
"#
      ),
    )
    .expect("write ferridriver.toml");

    let mut opts = crate::layer::LoadOptions::isolated(dir.path());
    opts.explicit = Some(cfg_path);
    let resolved = crate::layer::resolve(&opts).expect("resolve config");
    let test = &resolved.config.test;

    assert_eq!(test.browser.use_options.ca_certs.len(), 2);
    assert_eq!(
      test.browser.use_options.ca_certs[0],
      dir.path().join("certs").join("root.pem").to_string_lossy()
    );
    assert_eq!(
      test.browser.use_options.ca_certs[1], "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----",
      "inline PEM entries must not be rewritten as paths"
    );

    assert_eq!(test.browser.use_options.client_certificates.len(), 1);
    let cc = &test.browser.use_options.client_certificates[0];
    assert_eq!(cc.origin, "https://api.internal:8443");
    assert_eq!(
      cc.cert_path.as_deref(),
      Some(dir.path().join("certs").join("client.crt").as_path())
    );
    assert_eq!(
      cc.key_path.as_deref(),
      Some(dir.path().join("certs").join("client.key").as_path())
    );

    let merged = test.merge_project(&test.projects[0]);
    assert_eq!(
      merged.browser.use_options.ca_certs,
      vec![
        dir
          .path()
          .join("certs")
          .join("project-ca.pem")
          .to_string_lossy()
          .into_owned()
      ]
    );
    assert_eq!(
      merged.browser.use_options.client_certificates.len(),
      1,
      "unset project clientCertificates inherits parent's list"
    );
  }
}

#[cfg(test)]
mod mocks_config_tests {
  use std::path::{Path, PathBuf};

  use super::{MockNotFoundConfig, MocksConfig, ProjectConfig, TestConfig};

  #[test]
  fn deserializes_full_test_mocks_table_from_toml() {
    let cfg: TestConfig = toml::from_str(
      r#"
      [mocks]
      dir = "./mocks"
      files = ["fixtures/api.yaml", "recordings/session.har.gz"]
      url = "**/api/**"
      notFound = { status = 404, body = "not mocked" }
      preserveLatency = false
      trackUnmatched = true
      "#,
    )
    .expect("parse [mocks]");

    let mocks = cfg.mocks.expect("mocks present");
    assert!(!mocks.is_empty());
    assert_eq!(mocks.dir, Some(PathBuf::from("./mocks")));
    assert_eq!(
      mocks.files,
      vec![
        PathBuf::from("fixtures/api.yaml"),
        PathBuf::from("recordings/session.har.gz"),
      ]
    );
    assert_eq!(mocks.url.as_deref(), Some("**/api/**"));
    assert_eq!(
      mocks.not_found,
      Some(MockNotFoundConfig::Status {
        status: 404,
        body: Some("not mocked".into()),
      })
    );
    assert_eq!(mocks.preserve_latency, Some(false));
    assert!(mocks.track_unmatched);
  }

  #[test]
  fn not_found_supports_strings_codes_and_tables_and_round_trips() {
    let parse = |line: &str| -> MockNotFoundConfig {
      let cfg: MocksConfig = toml::from_str(line).expect("parse notFound");
      cfg.not_found.expect("not_found set")
    };

    assert_eq!(parse("notFound = \"continue\"\n"), MockNotFoundConfig::Continue);
    assert_eq!(
      parse("notFound = \"abort\"\n"),
      MockNotFoundConfig::Abort { reason: None }
    );
    assert_eq!(
      parse("notFound = 503\n"),
      MockNotFoundConfig::Status {
        status: 503,
        body: None,
      }
    );
    assert_eq!(
      parse("notFound = \"404\"\n"),
      MockNotFoundConfig::Status {
        status: 404,
        body: None,
      }
    );
    assert_eq!(
      parse("notFound = { mode = \"abort\", reason = \"connectionrefused\" }\n"),
      MockNotFoundConfig::Abort {
        reason: Some("connectionrefused".into()),
      }
    );
    assert_eq!(
      parse("notFound = { status = 418, body = \"teapot\" }\n"),
      MockNotFoundConfig::Status {
        status: 418,
        body: Some("teapot".into()),
      }
    );

    // JSON round-trip (used by profile merging and config inspection).
    for variant in [
      MockNotFoundConfig::Continue,
      MockNotFoundConfig::Abort { reason: None },
      MockNotFoundConfig::Abort {
        reason: Some("timedout".into()),
      },
      MockNotFoundConfig::Status {
        status: 404,
        body: None,
      },
      MockNotFoundConfig::Status {
        status: 502,
        body: Some("bad gateway".into()),
      },
    ] {
      let val = serde_json::to_value(&variant).expect("serialize");
      let back: MockNotFoundConfig = serde_json::from_value(val).expect("deserialize");
      assert_eq!(back, variant);
    }

    assert!(toml::from_str::<MocksConfig>("notFound = \"explode\"\n").is_err());
    assert!(toml::from_str::<MocksConfig>("notFound = 999\n").is_err());
    assert!(toml::from_str::<MocksConfig>("notFound = { unknown = 1 }\n").is_err());
  }

  #[test]
  fn is_empty_and_validation_checks() {
    let empty = MocksConfig::default();
    assert!(empty.is_empty());
    assert!(empty.validate().is_ok());

    let invalid_url = MocksConfig {
      dir: Some(PathBuf::from("./mocks")),
      url: Some("   ".into()),
      ..MocksConfig::default()
    };
    assert!(!invalid_url.is_empty());
    assert!(invalid_url.validate().is_err());
  }

  #[test]
  fn merge_project_overrides_mocks_and_resolves_relative_paths_against_config_dir() {
    let mut base: TestConfig = toml::from_str(
      r#"
      [mocks]
      dir = "./mocks"
      files = ["base.yaml", "/abs/shared.har"]
      url = "**/api/**"
      notFound = "abort"

      [[projects]]
      name = "inherit"

      [[projects]]
      name = "override"
      [projects.mocks]
      dir = "../alt-mocks"
      files = ["override.json"]
      notFound = { status = 404 }
      trackUnmatched = true
      "#,
    )
    .expect("parse");
    base.config_dir = Some(PathBuf::from("/workspace/app"));

    // Project without mocks inherits base mocks and resolves relative paths.
    let inherited = base.merge_project(&base.projects[0]);
    let im = inherited.mocks.expect("inherited mocks");
    assert_eq!(im.dir, Some(PathBuf::from("/workspace/app/mocks")));
    assert_eq!(
      im.files,
      vec![
        PathBuf::from("/workspace/app/base.yaml"),
        PathBuf::from("/abs/shared.har"),
      ]
    );
    assert_eq!(im.url.as_deref(), Some("**/api/**"));
    assert_eq!(im.not_found, Some(MockNotFoundConfig::Abort { reason: None }));

    // Project with mocks overrides whole block and resolves against config_dir.
    let overridden = base.merge_project(&base.projects[1]);
    let om = overridden.mocks.expect("overridden mocks");
    assert_eq!(om.dir, Some(PathBuf::from("/workspace/alt-mocks")));
    assert_eq!(om.files, vec![PathBuf::from("/workspace/app/override.json")]);
    assert_eq!(om.url, None);
    assert_eq!(
      om.not_found,
      Some(MockNotFoundConfig::Status {
        status: 404,
        body: None,
      })
    );
    assert!(om.track_unmatched);

    // Project with empty mocks disables inherited mocks via resolved_mocks().
    let disabled = base.merge_project(&ProjectConfig {
      name: "live".into(),
      mocks: Some(MocksConfig::default()),
      ..ProjectConfig::default()
    });
    assert!(disabled.resolved_mocks().is_none());
  }

  #[test]
  fn layer_resolve_anchors_mocks_paths_without_warnings() {
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg_path = dir.path().join("ferridriver.toml");
    std::fs::write(
      &cfg_path,
      r#"
[test.mocks]
dir = "./mocks"
files = ["extra/ws.yaml", "recordings/traffic.har.zip"]
url = "**/api/**"
notFound = "continue"
preserveLatency = false
trackUnmatched = true

[[test.projects]]
name = "billing"
[test.projects.mocks]
dir = "./billing-mocks"
files = ["billing.yaml"]
notFound = { status = 503, body = "billing mocked off" }
"#,
    )
    .expect("write ferridriver.toml");

    let mut opts = crate::layer::LoadOptions::isolated(dir.path());
    opts.explicit = Some(cfg_path);
    let resolved = crate::layer::resolve(&opts).expect("resolve");
    assert!(resolved.warnings.is_empty(), "warnings: {:?}", resolved.warnings);

    let root = resolved.config.test.mocks.as_ref().expect("root mocks");
    assert_eq!(root.dir.as_deref(), Some(dir.path().join("mocks").as_path()));
    assert_eq!(
      root.files,
      vec![
        dir.path().join("extra/ws.yaml"),
        dir.path().join("recordings/traffic.har.zip"),
      ]
    );

    let billing = resolved.config.test.merge_project(&resolved.config.test.projects[0]);
    let bm = billing.resolved_mocks().expect("billing mocks");
    assert_eq!(bm.dir.as_deref(), Some(dir.path().join("billing-mocks").as_path()));
    assert_eq!(bm.files, vec![dir.path().join("billing.yaml")]);
    assert_eq!(
      bm.not_found,
      Some(MockNotFoundConfig::Status {
        status: 503,
        body: Some("billing mocked off".into()),
      })
    );
    assert_eq!(
      bm.resolved_against(Some(Path::new("/other"))).dir.as_deref(),
      Some(dir.path().join("billing-mocks").as_path()),
      "already-anchored absolute paths stay unchanged"
    );
  }

  #[test]
  fn file_and_title_patterns_take_regular_expressions() {
    let config: TestConfig = serde_json::from_value(serde_json::json!({
      "testMatch": [{ "regExp": "log\\.spec\\.ts", "flags": "i" }, "e2e/*.ts"],
      "testIgnore": { "regExp": "slow" },
      "grep": { "regExp": "@smoke", "flags": "gi" },
      "projects": [{ "name": "a", "grepInvert": [{ "regExp": "a" }, "b"] }],
    }))
    .expect("config");
    assert_eq!(config.test_match[0].to_string(), r"/log\.spec\.ts/i");
    assert_eq!(config.test_match[1], "e2e/*.ts");
    assert_eq!(config.test_ignore[0].to_string(), "/slow/");
    assert_eq!(config.config_grep.as_deref(), Some("(?i:@smoke)"));
    assert_eq!(config.projects[0].grep_invert.as_deref(), Some("(?:a)|(?:b)"));
    let two: TestConfig =
      serde_json::from_value(serde_json::json!({ "testMatch": ["a", "b"], "grep": ["a", "b"] })).expect("lists");
    assert_eq!(two.test_match, ["a", "b"]);
    assert_eq!(two.config_grep.as_deref(), Some("(?:a)|(?:b)"));
    let error = serde_json::from_value::<TestConfig>(serde_json::json!({ "testMatch": 1 })).err();
    let error = error.expect("a number is no pattern").to_string();
    assert!(error.contains("a glob, a regular expression"), "{error}");
  }
}
