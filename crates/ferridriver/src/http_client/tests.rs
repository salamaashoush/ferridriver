//! Unit tests for `HttpClient` and `HttpResponse`.

use super::response::resource_timing;
use super::*;

#[cfg(test)]
mod response_tests {
  use super::*;

  fn cookie(url: Option<&str>, domain: &str, path: &str) -> crate::backend::CookieData {
    crate::backend::CookieData {
      name: "a".into(),
      value: "1".into(),
      domain: domain.into(),
      path: path.into(),
      secure: false,
      http_only: false,
      expires: None,
      same_site: None,
      url: url.map(str::to_string),
      partition_key: None,
    }
  }

  #[test]
  fn a_cookie_url_becomes_its_host_directory_and_scheme() {
    let rewritten = |url: &str| {
      let cookie = rewrite_cookie(cookie(Some(url), "", "")).unwrap();
      (cookie.domain, cookie.path, cookie.secure, cookie.url)
    };
    assert_eq!(
      rewritten("https://example.com/app/page.html?q=1"),
      ("example.com".into(), "/app".into(), true, None)
    );
    assert_eq!(
      rewritten("https://example.com/foo/bar"),
      ("example.com".into(), "/foo".into(), true, None)
    );
    assert_eq!(
      rewritten("http://example.com"),
      ("example.com".into(), "/".into(), false, None)
    );
    assert_eq!(
      rewritten("http://example.com/single"),
      ("example.com".into(), "/".into(), false, None)
    );
    assert_eq!(
      rewritten("http://127.0.0.1:8080/a/b/"),
      ("127.0.0.1".into(), "/a/b".into(), false, None)
    );

    let refused = |cookie| rewrite_cookie(cookie).unwrap_err().to_string();
    assert!(refused(cookie(None, "", "/")).contains("a url or a domain/path pair"));
    assert!(refused(cookie(None, "example.com", "")).contains("a url or a domain/path pair"));
    assert!(refused(cookie(Some("http://example.com/"), "example.com", "")).contains("either url or domain"));
    assert!(refused(cookie(Some("about:blank"), "", "")).contains("Blank page can not have cookie \"a\""));
    assert!(refused(cookie(Some("data:text/plain,x"), "", "")).contains("Data URL page can not have cookie"));
    let mut expired = cookie(None, "example.com", "/");
    expired.expires = Some(-5.0);
    assert!(refused(expired).contains("valid expires"));
    let mut session = cookie(None, "example.com", "/");
    session.expires = Some(-1.0);
    assert!(rewrite_cookie(session).is_ok());

    let stored = stored_cookie(cookie(None, "example.com", "/")).unwrap();
    assert_eq!(
      (stored.expires, stored.same_site),
      (Some(-1.0), Some(crate::backend::SameSite::Lax))
    );
  }

  #[test]
  fn timing_is_milliseconds_from_the_start_with_absent_phases_at_minus_one() {
    let start = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let new_connection = resource_timing(
      &fetch::Timing {
        start_time: start,
        dns_end: Some(Duration::from_millis(3)),
        connect_end: Some(Duration::from_millis(10)),
        response_start: Duration::from_millis(25),
      },
      start + Duration::from_millis(40),
    );
    assert_eq!(
      (
        new_connection.start_time,
        new_connection.domain_lookup_start,
        new_connection.domain_lookup_end,
        new_connection.connect_start,
        new_connection.secure_connection_start,
        new_connection.connect_end,
        new_connection.request_start,
        new_connection.response_start,
        new_connection.response_end,
      ),
      (1_700_000_000_000.0, 0.0, 3.0, 3.0, -1.0, 10.0, 10.0, 25.0, 40.0)
    );

    let reused = resource_timing(
      &fetch::Timing {
        start_time: start,
        dns_end: None,
        connect_end: None,
        response_start: Duration::from_millis(5),
      },
      // A clock that stepped back never reports an end before the head.
      start,
    );
    assert_eq!(
      (
        reused.domain_lookup_start,
        reused.domain_lookup_end,
        reused.connect_start,
        reused.connect_end,
        reused.request_start,
        reused.response_start,
        reused.response_end,
      ),
      (-1.0, -1.0, -1.0, -1.0, 0.0, 5.0, 5.0)
    );

    // An address literal connects without a lookup.
    let literal = resource_timing(
      &fetch::Timing {
        start_time: start,
        dns_end: None,
        connect_end: Some(Duration::from_millis(2)),
        response_start: Duration::from_millis(4),
      },
      start + Duration::from_millis(4),
    );
    assert_eq!(
      (literal.domain_lookup_end, literal.connect_start, literal.connect_end),
      (-1.0, 0.0, 2.0)
    );
  }

  fn response(headers: Vec<(&str, &str)>, body: &[u8]) -> HttpResponse {
    HttpResponse {
      status_code: 200,
      status_text: "OK".into(),
      response_url: "http://example.test/".into(),
      response_headers: fetch::Headers::from_pairs(
        headers
          .into_iter()
          .map(|(k, v)| (k.to_string(), v.to_string()))
          .collect(),
      ),
      body_bytes: bytes::Bytes::copy_from_slice(body),
      server_addr: None,
      redirected: false,
      unfollowed_redirect: false,
      response_type: ResponseType::Basic,
      timing: crate::network::RequestTiming::default(),
      peer_certificate: None,
      disposed: false,
    }
  }

  #[test]
  fn header_combines_duplicates_like_playwright_rawheaders() {
    let r = response(
      vec![
        ("X-Dup", "one"),
        ("Set-Cookie", "a=1"),
        ("x-dup", "two"),
        ("set-cookie", "b=2"),
      ],
      b"",
    );
    assert_eq!(r.header("x-dup").as_deref(), Some("one, two"));
    assert_eq!(r.header("X-DUP").as_deref(), Some("one, two"), "case-insensitive");
    assert_eq!(r.header("set-cookie").as_deref(), Some("a=1\nb=2"));
    assert_eq!(r.header("absent"), None);
  }

  #[test]
  fn headers_array_stays_verbatim_while_headers_object_flattens() {
    let r = response(
      vec![("Content-Type", "text/plain"), ("X-Dup", "one"), ("x-dup", "two")],
      b"",
    );
    assert_eq!(
      r.headers(),
      [
        ("Content-Type".to_string(), "text/plain".to_string()),
        ("X-Dup".to_string(), "one".to_string()),
        ("x-dup".to_string(), "two".to_string()),
      ]
    );
    assert_eq!(
      r.headers_object(),
      vec![
        ("content-type".to_string(), "text/plain".to_string()),
        ("x-dup".to_string(), "one, two".to_string()),
      ]
    );
  }

  #[test]
  fn dispose_releases_the_body_but_keeps_the_metadata() {
    let mut r = response(vec![("content-type", "application/json")], br#"{"a":1}"#);
    assert_eq!(r.text().expect("text before dispose"), r#"{"a":1}"#);

    r.dispose();

    assert!(matches!(r.body(), Err(crate::error::FerriError::Disposed("Response"))));
    assert!(r.text().is_err());
    assert!(r.json_value().is_err());
    assert_eq!(
      r.body().unwrap_err().to_string(),
      "Response has been disposed",
      "message mirrors Playwright's"
    );
    // Metadata survives disposal, as it does in Playwright.
    assert_eq!(r.status(), 200);
    assert_eq!(r.url(), "http://example.test/");
    assert_eq!(r.header("content-type").as_deref(), Some("application/json"));
  }

  #[test]
  fn merge_over_layers_overrides_over_request_base() {
    let base = RequestOptions {
      method: Some("POST".into()),
      headers: Some(vec![
        ("X-Base".into(), "keep".into()),
        ("X-Override".into(), "old".into()),
      ]),
      data: Some(b"base-body".to_vec()),
      ..RequestOptions::default()
    };
    let overrides = RequestOptions {
      headers: Some(vec![("x-override".into(), "new".into())]),
      json_data: Some(serde_json::json!({"ok": true})),
      ..RequestOptions::default()
    };
    let merged = RequestOptions::merge_over(Some(base), Some(overrides)).expect("merged");
    assert_eq!(merged.method.as_deref(), Some("POST"));
    assert_eq!(
      merged.headers.as_deref(),
      Some(&[("x-override".into(), "new".into()), ("X-Base".into(), "keep".into())][..])
    );
    assert!(
      merged.data.is_none(),
      "an explicit json body replaces base's raw data instead of sending both"
    );
    assert_eq!(merged.json_data, Some(serde_json::json!({"ok": true})));
  }

  #[test]
  fn try_new_validates_proxy_before_first_request() {
    let bad = HttpClientOptions {
      proxy: Some(ProxyConfig {
        server: "ftp://proxy.example.com".into(),
        bypass: None,
        username: None,
        password: None,
      }),
      ..HttpClientOptions::default()
    };
    assert!(HttpClient::try_new(bad, None).is_err());
    assert!(HttpClient::try_new(HttpClientOptions::default(), None).is_ok());
  }
}

#[cfg(test)]
mod context_bound_tests {
  use super::*;
  use std::io::{Read as _, Write as _};
  use std::sync::Mutex as StdMutex;

  /// In-memory stand-in for the browser context: a cookie store with
  /// browser-like (name, domain, path) replacement semantics.
  struct MockBridge {
    defaults: ContextDefaults,
    cookies: StdMutex<Vec<crate::backend::CookieData>>,
  }

  impl MockBridge {
    fn new() -> Arc<Self> {
      Arc::new(Self {
        defaults: ContextDefaults::default(),
        cookies: StdMutex::new(Vec::new()),
      })
    }

    fn seed(self: &Arc<Self>, cookie: crate::backend::CookieData) {
      self.cookies.lock().unwrap().push(cookie);
    }

    fn cookie_value(&self, name: &str) -> Option<String> {
      self
        .cookies
        .lock()
        .unwrap()
        .iter()
        .find(|c| c.name == name)
        .map(|c| c.value.clone())
    }
  }

  impl ContextBridge for MockBridge {
    fn defaults(&self) -> BridgeFuture<'_, ContextDefaults> {
      let d = self.defaults.clone();
      Box::pin(async move { Ok(d) })
    }

    fn cookies(&self) -> BridgeFuture<'_, Vec<crate::backend::CookieData>> {
      let c = self.cookies.lock().unwrap().clone();
      Box::pin(async move { Ok(c) })
    }

    fn add_cookies(&self, new: Vec<crate::backend::CookieData>) -> BridgeFuture<'_, ()> {
      let mut store = self.cookies.lock().unwrap();
      for cookie in new {
        store.retain(|e| !(e.name == cookie.name && e.domain == cookie.domain && e.path == cookie.path));
        store.push(cookie);
      }
      Box::pin(async move { Ok(()) })
    }
  }

  fn cookie(name: &str, value: &str, domain: &str) -> crate::backend::CookieData {
    crate::backend::CookieData {
      name: name.into(),
      value: value.into(),
      domain: domain.into(),
      path: "/".into(),
      secure: false,
      http_only: false,
      expires: None,
      same_site: None,
      url: None,
      partition_key: None,
    }
  }

  /// One scripted route: status, extra headers, body.
  type RouteResponse = (u16, Vec<(String, String)>, &'static str);

  /// Thread-per-connection test server (a serial accept loop starves
  /// behind browser-style idle preconnections; see CLAUDE.md). Routes:
  /// scripted per test via a match on the request path. Records every
  /// "METHOD path COOKIE:<header> CT:<header> CL:<header>" line.
  fn spawn_server(routes: fn(&str) -> RouteResponse) -> (String, Arc<StdMutex<Vec<String>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let log: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
    let log_srv = Arc::clone(&log);
    std::thread::spawn(move || {
      for stream in listener.incoming() {
        let Ok(mut stream) = stream else { break };
        let log = Arc::clone(&log_srv);
        std::thread::spawn(move || {
          let mut buf = Vec::new();
          let mut byte = [0u8; 1];
          // Read until end of headers.
          while !buf.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
            buf.push(byte[0]);
          }
          let text = String::from_utf8_lossy(&buf).to_string();
          let mut lines = text.lines();
          let request_line = lines.next().unwrap_or("").to_string();
          let mut method_path = request_line.split(' ');
          let method = method_path.next().unwrap_or("").to_string();
          let path = method_path.next().unwrap_or("").to_string();
          let mut cookie_header = String::new();
          let mut content_type = String::new();
          let mut content_length = 0usize;
          let mut user_agent = String::new();
          let mut x_ctx = String::new();
          for line in lines {
            let Some((k, v)) = line.split_once(':') else { continue };
            match k.to_ascii_lowercase().as_str() {
              "cookie" => cookie_header = v.trim().to_string(),
              "content-type" => content_type = v.trim().to_string(),
              "content-length" => content_length = v.trim().parse().unwrap_or(0),
              "user-agent" => user_agent = v.trim().to_string(),
              "x-ctx" => x_ctx = v.trim().to_string(),
              _ => {},
            }
          }
          let mut body = vec![0u8; content_length];
          if content_length > 0 {
            let _ = stream.read_exact(&mut body);
          }
          log.lock().unwrap().push(format!(
            "{method} {path} COOKIE:{cookie_header} CT:{content_type} CL:{content_length} UA:{user_agent} XCTX:{x_ctx}"
          ));
          let (status, headers, body) = routes(&path);
          let mut resp = format!(
            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n",
            body.len()
          );
          for (k, v) in headers {
            use std::fmt::Write as _;
            let _ = write!(resp, "{k}: {v}\r\n");
          }
          resp.push_str("\r\n");
          resp.push_str(body);
          let _ = stream.write_all(resp.as_bytes());
          let _ = stream.shutdown(std::net::Shutdown::Both);
        });
      }
    });
    (format!("http://{addr}"), log)
  }

  /// A server that wants `user:pass` and challenges with `scheme`. The log
  /// holds the `authorization` header of each request, empty when absent.
  fn spawn_auth_server(scheme: &'static str) -> (String, Arc<StdMutex<Vec<String>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let log: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
    let log_srv = Arc::clone(&log);
    std::thread::spawn(move || {
      for stream in listener.incoming() {
        let Ok(mut stream) = stream else { break };
        let log = Arc::clone(&log_srv);
        std::thread::spawn(move || {
          let mut buf = Vec::new();
          let mut byte = [0u8; 1];
          while !buf.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
            buf.push(byte[0]);
          }
          let text = String::from_utf8_lossy(&buf).to_string();
          let authorization = text
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
            .map_or_default(|(_, value)| value.trim().to_string());
          log.lock().unwrap().push(authorization.clone());
          // base64("user:pass")
          let resp = if authorization == "Basic dXNlcjpwYXNz" {
            "HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nAUTHED".to_string()
          } else {
            format!(
              "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: {scheme} realm=\"x\"\r\nContent-Length: 6\r\nConnection: close\r\n\r\nNOAUTH"
            )
          };
          let _ = stream.write_all(resp.as_bytes());
          let _ = stream.shutdown(std::net::Shutdown::Both);
        });
      }
    });
    (format!("http://{addr}"), log)
  }

  fn credentials(password: &str, origin: Option<&str>, send: Option<HttpCredentialsSend>) -> HttpCredentials {
    HttpCredentials {
      username: "user".into(),
      password: password.into(),
      origin: origin.map(str::to_string),
      send,
    }
  }

  #[test]
  fn fail_on_status_code_lets_redirects_through() {
    assert!(!fails_status(200));
    assert!(!fails_status(302), "3xx is not a failure in Playwright");
    assert!(fails_status(404));
    assert!(fails_status(500));
    assert!(fails_status(101));
  }

  fn client_with(http_credentials: Vec<HttpCredentials>) -> HttpClient {
    HttpClient::new(HttpClientOptions {
      http_credentials,
      ..HttpClientOptions::default()
    })
  }

  #[tokio::test]
  async fn a_basic_challenge_is_answered_once_with_the_matching_credentials() {
    let (base, log) = spawn_auth_server("Basic");
    let client = client_with(vec![
      credentials("elsewhere", Some("http://elsewhere.example.com"), None),
      credentials("pass", Some(&base), None),
    ]);
    let resp = client.get(&format!("{base}/")).await.unwrap();
    assert_eq!((resp.status(), resp.text().unwrap().as_str()), (200, "AUTHED"));
    assert_eq!(*log.lock().unwrap(), ["", "Basic dXNlcjpwYXNz"]);
  }

  #[tokio::test]
  async fn credentials_sent_always_go_out_before_any_challenge() {
    let (base, log) = spawn_auth_server("Basic");
    let client = client_with(vec![credentials("pass", None, Some(HttpCredentialsSend::Always))]);
    let resp = client.get(&format!("{base}/")).await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(*log.lock().unwrap(), ["Basic dXNlcjpwYXNz"]);
  }

  #[tokio::test]
  async fn refused_credentials_are_not_tried_again() {
    let (base, log) = spawn_auth_server("Basic");
    let client = client_with(vec![credentials("wrong", None, None)]);
    let resp = client.get(&format!("{base}/")).await.unwrap();
    assert_eq!(resp.status(), 401);
    // base64("user:wrong")
    assert_eq!(*log.lock().unwrap(), ["", "Basic dXNlcjp3cm9uZw=="]);
  }

  #[tokio::test]
  async fn a_challenge_nothing_matches_is_returned_as_it_came() {
    for (scheme, list, headers) in [
      (
        "Basic",
        vec![credentials("pass", Some("http://elsewhere.example.com"), None)],
        None,
      ),
      ("Basic", Vec::new(), None),
      ("Digest", vec![credentials("pass", None, None)], None),
      // The caller's own header is the answer it chose.
      (
        "Basic",
        vec![credentials("pass", None, None)],
        Some(vec![("Authorization".to_string(), "Bearer mine".to_string())]),
      ),
    ] {
      let (base, log) = spawn_auth_server(scheme);
      let sent = headers.as_ref().map_or("", |headers| headers[0].1.as_str()).to_string();
      let options = RequestOptions {
        headers,
        ..RequestOptions::default()
      };
      let resp = client_with(list)
        .get(&format!("{base}/"))
        .options(options)
        .await
        .unwrap();
      assert_eq!(resp.status(), 401, "{scheme}");
      assert_eq!(*log.lock().unwrap(), [sent], "{scheme}");
    }
  }

  #[tokio::test]
  async fn a_context_bound_client_reads_its_credentials_when_challenged() {
    let (base, log) = spawn_auth_server("Basic");
    let current: Arc<StdMutex<Vec<HttpCredentials>>> = Arc::default();
    let read = Arc::clone(&current);
    let client = HttpClient::context_bound(MockBridge::new()).with_live_http_credentials(Arc::new(move || {
      let list = read.lock().unwrap().clone();
      Box::pin(async move { list })
    }));
    assert_eq!(client.get(&format!("{base}/")).await.unwrap().status(), 401);
    *current.lock().unwrap() = vec![credentials("pass", None, None)];
    assert_eq!(client.get(&format!("{base}/")).await.unwrap().status(), 200);
    assert_eq!(*log.lock().unwrap(), ["", "", "Basic dXNlcjpwYXNz"]);
  }

  #[tokio::test]
  async fn bridge_cookie_header_injected() {
    let (base, log) = spawn_server(|_| (200, vec![], "ok"));
    let bridge = MockBridge::new();
    bridge.seed(cookie("sid", "abc", "127.0.0.1"));
    // A cookie for another domain must not leak in.
    bridge.seed(cookie("other", "x", "example.com"));
    let client = HttpClient::context_bound(bridge);
    let resp = client.get(&format!("{base}/echo")).await.unwrap();
    assert_eq!(resp.status(), 200);
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 1);
    assert!(log[0].contains("COOKIE:sid=abc "), "got {:?}", log[0]);
  }

  #[tokio::test]
  async fn set_cookie_written_back_to_bridge() {
    let (base, _log) = spawn_server(|path| {
      if path == "/set" {
        (200, vec![("Set-Cookie".into(), "sid=fresh; Path=/".into())], "ok")
      } else {
        (200, vec![], "ok")
      }
    });
    let bridge = MockBridge::new();
    let client = HttpClient::context_bound(Arc::clone(&bridge) as Arc<dyn ContextBridge>);
    client.get(&format!("{base}/set")).await.unwrap();
    assert_eq!(bridge.cookie_value("sid").as_deref(), Some("fresh"));
  }

  #[tokio::test]
  async fn redirect_hop_set_cookie_captured_and_reinjected() {
    let (base, log) = spawn_server(|path| {
      if path == "/hop" {
        (
          302,
          vec![
            ("Set-Cookie".into(), "hop=1; Path=/".into()),
            ("Location".into(), "/after".into()),
          ],
          "",
        )
      } else {
        (200, vec![], "landed")
      }
    });
    let bridge = MockBridge::new();
    let client = HttpClient::context_bound(Arc::clone(&bridge) as Arc<dyn ContextBridge>);
    let resp = client.get(&format!("{base}/hop")).await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.text().unwrap(), "landed");
    // The redirect hop's Set-Cookie reached the bridge...
    assert_eq!(bridge.cookie_value("hop").as_deref(), Some("1"));
    let log = log.lock().unwrap();
    assert_eq!(log.len(), 2);
    // ...and was already sent on the SECOND hop.
    assert!(log[1].contains("GET /after COOKIE:hop=1 "), "got {:?}", log[1]);
  }

  #[tokio::test]
  async fn post_303_rewrites_to_bodyless_get() {
    let (base, log) = spawn_server(|path| {
      if path == "/submit" {
        (303, vec![("Location".into(), "/done".into())], "")
      } else {
        (200, vec![], "done")
      }
    });
    let bridge = MockBridge::new();
    let client = HttpClient::context_bound(bridge);
    let resp = client
      .post(&format!("{base}/submit"))
      .json(serde_json::json!({"a": 1}))
      .await
      .unwrap();
    assert_eq!(resp.status(), 200);
    let log = log.lock().unwrap();
    assert!(log[0].starts_with("POST /submit"), "got {:?}", log[0]);
    assert!(log[0].contains("CT:application/json"), "got {:?}", log[0]);
    // 303 → GET with the body and its content headers dropped.
    assert!(log[1].starts_with("GET /done"), "got {:?}", log[1]);
    assert!(log[1].contains("CT: CL:0"), "got {:?}", log[1]);
  }

  #[tokio::test]
  async fn explicit_cookie_header_applies_to_first_hop_only() {
    let (base, log) = spawn_server(|path| {
      if path == "/hop" {
        (302, vec![("Location".into(), "/after".into())], "")
      } else {
        (200, vec![], "ok")
      }
    });
    let bridge = MockBridge::new();
    bridge.seed(cookie("ctx", "1", "127.0.0.1"));
    let client = HttpClient::context_bound(Arc::clone(&bridge) as Arc<dyn ContextBridge>);
    client
      .get(&format!("{base}/hop"))
      .header("cookie", "manual=1")
      .await
      .unwrap();
    let log = log.lock().unwrap();
    // First hop: the caller's explicit header, untouched.
    assert!(log[0].contains("COOKIE:manual=1 "), "got {:?}", log[0]);
    // Redirect hop: re-derived from the context (Playwright drops the
    // explicit header on redirects).
    assert!(log[1].contains("COOKIE:ctx=1 "), "got {:?}", log[1]);
  }

  #[tokio::test]
  async fn max_redirects_zero_returns_the_redirect() {
    let (base, _log) = spawn_server(|_| (302, vec![("Location".into(), "/next".into())], ""));
    let client = HttpClient::context_bound(MockBridge::new());
    let resp = client.get(&format!("{base}/hop")).max_redirects(0).await.unwrap();
    assert_eq!(resp.status(), 302);
  }

  #[tokio::test]
  async fn redirect_loop_errors_at_budget() {
    let (base, _log) = spawn_server(|_| (302, vec![("Location".into(), "/again".into())], ""));
    let client = HttpClient::context_bound(MockBridge::new());
    let err = client.get(&format!("{base}/hop")).max_redirects(3).await.unwrap_err();
    assert!(err.to_string().contains("too many redirects"), "got {err}");
  }

  #[tokio::test]
  async fn base_url_and_extra_headers_come_from_bridge_defaults() {
    let (base, log) = spawn_server(|_| (200, vec![], "ok"));
    let bridge = Arc::new(MockBridge {
      defaults: ContextDefaults {
        base_url: Some(base.clone()),
        extra_http_headers: vec![("x-ctx".into(), "live".into())],
        user_agent: Some("FerriUA/9.9".into()),
        ignore_https_errors: false,
      },
      cookies: StdMutex::new(Vec::new()),
    });
    let client = HttpClient::context_bound(bridge);
    let resp = client.get("/relative").await.unwrap();
    assert_eq!(resp.status(), 200);
    let log = log.lock().unwrap();
    assert!(log[0].starts_with("GET /relative"), "got {:?}", log[0]);
    assert!(log[0].contains("UA:FerriUA/9.9"), "got {:?}", log[0]);
    assert!(log[0].contains("XCTX:live"), "got {:?}", log[0]);
  }

  #[test]
  fn try_new_validates_client_certificates_and_ca_certs() {
    const CERT: &str = "\
-----BEGIN CERTIFICATE-----
MIIBdjCCARygAwIBAgIUJIbm+KNi3H63GFV7nxLgGAuHamIwCgYIKoZIzj0EAwIw
ITEfMB0GA1UEAwwWZmVycmlkcml2ZXItdGVzdC5sb2NhbDAeFw0yNjEyMDYyMDU1
MjBaFw0zNjEyMDMyMDU1MjBaMCExHzAdBgNVBAMMFmZlcnJpZHJpdmVyLXRlc3Qu
bG9jYWwwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAQbeBdrKmcWaZjEAF+1ApNX
6HOUIv+wgjMg2CrdQYuYwFFO9eABUL245gMCKPvarUWG5a1RIz6UZwu+ryLD8hrD
ozIwMDAdBgNVHQ4EFgQUskD+YoE9Bsu39uQvsMvWQVMwCMMwDwYDVR0TAQH/BAUw
AwEB/zAKBggqhkjOPQQDAgNIADBFAiBCiqhxfAWkKz8RcGXFtfSk+G9O3c+e9VW7
gKAnG/ecnQIhAPuAo/Z+rADs8kOxhHJiOAdblgFKQmgiWuTWkyCSUFi3
-----END CERTIFICATE-----
";
    const KEY: &str = "\
-----BEGIN PRIVATE KEY-----
MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgHOUToS0cyZj9fbw2
KJDffFNKL426CXW5EmQyZM1iT7+hRANCAAQbeBdrKmcWaZjEAF+1ApNX6HOUIv+w
gjMg2CrdQYuYwFFO9eABUL245gMCKPvarUWG5a1RIz6UZwu+ryLD8hrD
-----END PRIVATE KEY-----
";

    let valid = HttpClientOptions {
      client_certificates: vec![crate::options::ClientCertificate {
        origin: "https://mtls.example.test".into(),
        cert: Some(CERT.as_bytes().to_vec()),
        key: Some(KEY.as_bytes().to_vec()),
        ..Default::default()
      }],
      ca_certs: vec![CERT.to_string()],
      ..HttpClientOptions::default()
    };
    assert!(HttpClient::try_new(valid, None).is_ok());

    // Build an actual reqwest::Client with both identity and custom root CA.
    let identity = crate::options::ClientCertificate {
      origin: "https://mtls.example.test".into(),
      cert: Some(CERT.as_bytes().to_vec()),
      key: Some(KEY.as_bytes().to_vec()),
      ..Default::default()
    }
    .to_reqwest_identity()
    .expect("identity");
    let roots = crate::options::reqwest_root_certificates(&[CERT.to_string()]).expect("roots");
    assert!(
      tls_client::build_reqwest_client(Some(identity), &roots, false, None, reqwest::redirect::Policy::none()).is_ok()
    );

    // Invalid CA PEM fails eagerly in try_new.
    let bad_ca = HttpClientOptions {
      ca_certs: vec!["-----BEGIN CERTIFICATE-----\nnot-base64!!!\n-----END CERTIFICATE-----".into()],
      ..HttpClientOptions::default()
    };
    assert!(HttpClient::try_new(bad_ca, None).is_err());

    // PFX reports explicit Unsupported in try_new.
    let pfx = HttpClientOptions {
      client_certificates: vec![crate::options::ClientCertificate {
        origin: "https://mtls.example.test".into(),
        pfx: Some(vec![0x30, 0x06, 0x02, 0x01, 0x03]),
        ..Default::default()
      }],
      ..HttpClientOptions::default()
    };
    assert!(matches!(
      HttpClient::try_new(pfx, None),
      Err(crate::error::FerriError::Unsupported(_))
    ));
  }
}

#[cfg(test)]
mod web_bot_auth_tests {
  use std::fmt::Write as _;
  use std::io::{Read, Write};
  use std::net::TcpListener;
  use std::sync::{Arc, Mutex};
  use std::time::{SystemTime, UNIX_EPOCH};

  use super::*;
  use crate::web_bot_auth::{WebBotAuthConfig, WebBotAuthSigner, verify_request};

  type CapturedHeaders = Arc<Mutex<Vec<(String, Vec<(String, String)>)>>>;

  fn spawn_header_capture_server(
    handler: impl Fn(&str) -> (u16, Vec<(String, String)>, &'static str) + Send + Sync + 'static,
  ) -> (String, String, CapturedHeaders) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let captured: CapturedHeaders = Arc::new(Mutex::new(Vec::new()));
    let captured_bg = Arc::clone(&captured);
    let handler = Arc::new(handler);

    std::thread::spawn(move || {
      for mut stream in listener.incoming().flatten() {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut buf = [0_u8; 8192];
        let mut total = 0;
        while total < buf.len() {
          match stream.read(&mut buf[total..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
              total += n;
              if buf[..total].windows(4).any(|w| w == b"\r\n\r\n") {
                break;
              }
            },
          }
        }
        let raw = String::from_utf8_lossy(&buf[..total]);
        let mut lines = raw.split("\r\n");
        let req_line = lines.next().unwrap_or_default();
        let path = req_line.split_whitespace().nth(1).unwrap_or("/");
        let mut headers = Vec::new();
        for line in lines {
          if line.is_empty() {
            break;
          }
          if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_owned()));
          }
        }
        captured_bg.lock().unwrap().push((path.to_owned(), headers));

        let (status, resp_headers, body) = handler(path);
        let mut resp = format!("HTTP/1.1 {status} OK\r\nContent-Length: {}\r\n", body.len());
        for (k, v) in resp_headers {
          let _ = write!(resp, "{k}: {v}\r\n");
        }
        resp.push_str("Connection: close\r\n\r\n");
        resp.push_str(body);
        let _ = stream.write_all(resp.as_bytes());
      }
    });

    let authority = format!("127.0.0.1:{}", addr.port());
    let base = format!("http://{authority}");
    (base, authority, captured)
  }

  fn now_unix() -> u64 {
    SystemTime::now()
      .duration_since(UNIX_EPOCH)
      .expect("system time")
      .as_secs()
  }

  #[tokio::test]
  async fn signs_allowlisted_origin_and_omits_third_party_origins() {
    let (allowed_base, allowed_authority, allowed_log) = spawn_header_capture_server(|_| (200, vec![], "ok"));
    let (third_party_base, _third_party_authority, third_party_log) =
      spawn_header_capture_server(|_| (200, vec![], "third-party"));

    let kp = WebBotAuthSigner::generate_keypair().expect("generate keypair");
    let client = HttpClient::try_new(
      HttpClientOptions {
        web_bot_auth: Some(WebBotAuthConfig {
          private_key_pkcs8_pem: Some(kp.private_key_pkcs8_pem.clone()),
          signature_agent: "https://agent.example.com/.well-known/http-message-signatures-directory".to_owned(),
          origins: vec![allowed_base.clone()],
          ..WebBotAuthConfig::default()
        }),
        ..HttpClientOptions::default()
      },
      None,
    )
    .expect("build signed client");

    let resp = client.get(&format!("{allowed_base}/check")).await.expect("get allowed");
    assert_eq!(resp.status(), 200);

    {
      let captured = allowed_log.lock().unwrap();
      assert_eq!(captured.len(), 1);
      let headers = &captured[0].1;
      assert!(headers.iter().any(|(k, _)| k == "signature-agent"));
      assert!(headers.iter().any(|(k, _)| k == "signature-input"));
      assert!(headers.iter().any(|(k, _)| k == "signature"));
      verify_request(&allowed_authority, headers, &kp.public_jwk, now_unix()).expect("verify signed HTTP request");
    }

    // Non-allowlisted third-party origin must NEVER receive signatures.
    let resp = client
      .get(&format!("{third_party_base}/pixel"))
      .await
      .expect("get third party");
    assert_eq!(resp.status(), 200);

    let captured = third_party_log.lock().unwrap();
    assert_eq!(captured.len(), 1);
    let headers = &captured[0].1;
    assert!(!headers.iter().any(|(k, _)| k == "signature-agent"));
    assert!(!headers.iter().any(|(k, _)| k == "signature-input"));
    assert!(!headers.iter().any(|(k, _)| k == "signature"));
  }

  #[tokio::test]
  async fn redirects_strip_signatures_off_allowlist_and_resign_on_allowlist() {
    let (second_allowed_base, second_authority, second_log) = spawn_header_capture_server(|_| (200, vec![], "second"));
    let (third_party_base, _third_authority, third_log) = spawn_header_capture_server(|_| (200, vec![], "third"));

    let to_second = format!("{second_allowed_base}/landed");
    let to_third = format!("{third_party_base}/leaked");
    let (first_base, first_authority, first_log) = spawn_header_capture_server(move |path| match path {
      "/to-second" => (302, vec![("Location".into(), to_second.clone())], ""),
      "/to-third" => (302, vec![("Location".into(), to_third.clone())], ""),
      _ => (200, vec![], "first"),
    });

    let kp = WebBotAuthSigner::generate_keypair().expect("generate keypair");
    let client = HttpClient::try_new(
      HttpClientOptions {
        web_bot_auth: Some(WebBotAuthConfig {
          private_key_pkcs8_pem: Some(kp.private_key_pkcs8_pem.clone()),
          signature_agent: "https://agent.example.com/.well-known/http-message-signatures-directory".to_owned(),
          origins: vec![first_base.clone(), second_allowed_base.clone()],
          ..WebBotAuthConfig::default()
        }),
        ..HttpClientOptions::default()
      },
      None,
    )
    .expect("build client");

    // Hop 1 (allowed) -> Hop 2 (allowed): both hops receive valid signatures for their own @authority.
    let resp = client
      .get(&format!("{first_base}/to-second"))
      .await
      .expect("redirect to second");
    assert_eq!(resp.status(), 200);
    assert!(resp.redirected());
    assert_eq!(resp.text().unwrap(), "second");

    let first_headers = first_log.lock().unwrap()[0].1.clone();
    verify_request(&first_authority, &first_headers, &kp.public_jwk, now_unix()).expect("verify hop 1");
    let second_headers = second_log.lock().unwrap()[0].1.clone();
    verify_request(&second_authority, &second_headers, &kp.public_jwk, now_unix()).expect("verify hop 2");

    // Hop 1 (allowed) -> Hop 2 (non-allowlisted): signature headers MUST be stripped before hitting third party.
    let resp = client
      .get(&format!("{first_base}/to-third"))
      .await
      .expect("redirect to third");
    assert_eq!(resp.status(), 200);
    assert!(resp.redirected());
    assert_eq!(resp.text().unwrap(), "third");

    let third_headers = third_log.lock().unwrap()[0].1.clone();
    assert!(!third_headers.iter().any(|(k, _)| k == "signature-agent"));
    assert!(!third_headers.iter().any(|(k, _)| k == "signature-input"));
    assert!(!third_headers.iter().any(|(k, _)| k == "signature"));
  }

  #[test]
  fn invalid_web_bot_auth_config_fails_eagerly_in_try_new() {
    let bad = HttpClientOptions {
      web_bot_auth: Some(WebBotAuthConfig {
        signature_agent: "http://insecure.example.com/dir".to_owned(),
        ..WebBotAuthConfig::default()
      }),
      ..HttpClientOptions::default()
    };
    assert!(HttpClient::try_new(bad, None).is_err());
  }
}

#[cfg(test)]
mod rfc6265_and_request_parity_tests {
  use std::io::{Read as _, Write as _};
  use std::net::TcpListener;
  use std::sync::{Arc, Mutex};

  use super::cookie::{
    cookie_domain_matches, cookie_matches_url, cookie_path_matches, default_cookie_path, format_cookie_header,
    parse_raw_set_cookie, parse_set_cookie_headers,
  };
  use super::*;

  fn mk_cookie(name: &str, value: &str, domain: &str, path: &str, secure: bool) -> crate::backend::CookieData {
    crate::backend::CookieData {
      name: name.into(),
      value: value.into(),
      domain: domain.into(),
      path: path.into(),
      secure,
      http_only: false,
      expires: None,
      same_site: Some(crate::backend::SameSite::Lax),
      url: None,
      partition_key: None,
    }
  }

  #[derive(Debug, Clone)]
  struct CapturedRequest {
    path_and_query: String,
    cookie: String,
    content_type: String,
    body: Vec<u8>,
  }

  fn spawn_echo_server(
    handler: impl Fn(&str) -> (u16, Vec<(String, String)>, &'static str) + Send + Sync + 'static,
  ) -> (String, Arc<Mutex<Vec<CapturedRequest>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let log: Arc<Mutex<Vec<CapturedRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let log_srv = Arc::clone(&log);
    let handler = Arc::new(handler);

    std::thread::spawn(move || {
      for stream in listener.incoming() {
        let Ok(mut stream) = stream else { break };
        let log = Arc::clone(&log_srv);
        let handler = Arc::clone(&handler);
        std::thread::spawn(move || {
          let mut buf = Vec::new();
          let mut byte = [0u8; 1];
          while !buf.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
            buf.push(byte[0]);
          }
          let header_text = String::from_utf8_lossy(&buf).to_string();
          let mut lines = header_text.lines();
          let req_line = lines.next().unwrap_or_default();
          let path_and_query = req_line.split_whitespace().nth(1).unwrap_or("/").to_string();
          let mut cookie = String::new();
          let mut content_type = String::new();
          let mut content_length = 0usize;
          for line in lines {
            let Some((k, v)) = line.split_once(':') else { continue };
            match k.to_ascii_lowercase().as_str() {
              "cookie" => cookie = v.trim().to_string(),
              "content-type" => content_type = v.trim().to_string(),
              "content-length" => content_length = v.trim().parse().unwrap_or(0),
              _ => {},
            }
          }
          let mut body = vec![0u8; content_length];
          if content_length > 0 {
            let _ = stream.read_exact(&mut body);
          }
          log.lock().unwrap().push(CapturedRequest {
            path_and_query: path_and_query.clone(),
            cookie,
            content_type,
            body,
          });
          let (status, resp_headers, resp_body) = handler(&path_and_query);
          let mut resp = format!(
            "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n",
            resp_body.len()
          );
          for (k, v) in resp_headers {
            use std::fmt::Write as _;
            let _ = write!(resp, "{k}: {v}\r\n");
          }
          resp.push_str("\r\n");
          resp.push_str(resp_body);
          let _ = stream.write_all(resp.as_bytes());
          let _ = stream.shutdown(std::net::Shutdown::Both);
        });
      }
    });

    (format!("http://{addr}"), log)
  }

  #[test]
  fn rfc6265_path_matching_strict_boundaries() {
    // Path=/api matches /api, /api/, /api/v2, but NOT /apiv2.
    assert!(cookie_path_matches("/api", "/api"));
    assert!(cookie_path_matches("/api/", "/api"));
    assert!(cookie_path_matches("/api/v2", "/api"));
    assert!(!cookie_path_matches("/apiv2", "/api"));
    assert!(!cookie_path_matches("/", "/api"));

    // Path=/foo/ matches /foo/ and /foo/bar, but NOT /foo.
    assert!(!cookie_path_matches("/foo", "/foo/"));
    assert!(cookie_path_matches("/foo/", "/foo/"));
    assert!(cookie_path_matches("/foo/bar", "/foo/"));
    assert!(!cookie_path_matches("/foobar", "/foo/"));

    // Root path matches everything rooted at '/'.
    assert!(cookie_path_matches("/", "/"));
    assert!(cookie_path_matches("/anything", "/"));
    assert!(cookie_path_matches("/a/b/c", "/"));
  }

  #[test]
  fn rfc6265_domain_matching_host_only_vs_dot_domain() {
    // Host-only cookie: exact hostname only (case-insensitive), never subdomains.
    assert!(cookie_domain_matches("example.com", "example.com"));
    assert!(cookie_domain_matches("EXAMPLE.COM", "example.com"));
    assert!(!cookie_domain_matches("sub.example.com", "example.com"));
    assert!(!cookie_domain_matches("a.b.example.com", "example.com"));
    assert!(!cookie_domain_matches("notexample.com", "example.com"));

    // Dot-domain cookie: apex domain and subdomains on a dot boundary.
    assert!(cookie_domain_matches("example.com", ".example.com"));
    assert!(cookie_domain_matches("sub.example.com", ".example.com"));
    assert!(cookie_domain_matches("a.b.example.com", ".example.com"));
    assert!(cookie_domain_matches("SUB.EXAMPLE.COM", ".example.com"));
    assert!(!cookie_domain_matches("notexample.com", ".example.com"));
    assert!(!cookie_domain_matches("example.com.evil.com", ".example.com"));

    // IP addresses only match exact host, never dot-domain suffixes.
    assert!(cookie_domain_matches("127.0.0.1", "127.0.0.1"));
    assert!(!cookie_domain_matches("127.0.0.1", ".0.1"));
  }

  #[test]
  fn rfc6265_default_cookie_path_excludes_trailing_slash() {
    assert_eq!(default_cookie_path("/foo/bar"), "/foo");
    assert_eq!(default_cookie_path("/foo/bar/baz"), "/foo/bar");
    assert_eq!(default_cookie_path("/foo/"), "/foo");
    assert_eq!(default_cookie_path("/foo"), "/");
    assert_eq!(default_cookie_path("/"), "/");
    assert_eq!(default_cookie_path(""), "/");
    assert_eq!(default_cookie_path("relative/path"), "/");
  }

  #[test]
  fn rfc6265_nameless_cookies_parse_and_serialize_without_equals() {
    let parsed = parse_raw_set_cookie("token; Path=/; HttpOnly").expect("nameless cookie");
    assert_eq!(parsed.name, "");
    assert_eq!(parsed.value, "token");
    assert_eq!(parsed.path, "/");
    assert!(parsed.http_only);

    let leading_eq = parse_raw_set_cookie("=tok2; Path=/").expect("leading-equals nameless cookie");
    assert_eq!(leading_eq.name, "");
    assert_eq!(leading_eq.value, "tok2");

    // Empty name AND empty value are ignored.
    assert!(parse_raw_set_cookie("").is_none());
    assert!(parse_raw_set_cookie("; Path=/").is_none());
    assert!(parse_raw_set_cookie("=; Path=/").is_none());

    // Response Set-Cookie parsing applies default-path without trailing slash.
    let resp_url = reqwest::Url::parse("https://example.com/foo/bar").unwrap();
    let from_headers = parse_set_cookie_headers(&resp_url, &["token", "a=1"]);
    assert_eq!(from_headers.len(), 2);
    assert_eq!(from_headers[0].name, "");
    assert_eq!(from_headers[0].value, "token");
    assert_eq!(from_headers[0].domain, "example.com");
    assert_eq!(from_headers[0].path, "/foo");

    // Outgoing Cookie header formats nameless cookies as `token`, NOT `=token`.
    let header = format_cookie_header(&from_headers, &reqwest::Url::parse("https://example.com/foo").unwrap());
    assert_eq!(header.as_deref(), Some("token; a=1"));
  }

  #[test]
  fn cookie_matches_url_enforces_path_domain_and_secure() {
    let url = |u: &str| reqwest::Url::parse(u).unwrap();
    let api = mk_cookie("k", "1", "example.com", "/api", false);
    assert!(cookie_matches_url(&api, &url("http://example.com/api")));
    assert!(cookie_matches_url(&api, &url("http://example.com/api/v2")));
    assert!(!cookie_matches_url(&api, &url("http://example.com/apiv2")));
    assert!(!cookie_matches_url(&api, &url("http://sub.example.com/api")));

    let trailing = mk_cookie("k", "1", ".example.com", "/foo/", false);
    assert!(!cookie_matches_url(&trailing, &url("http://example.com/foo")));
    assert!(cookie_matches_url(&trailing, &url("http://example.com/foo/")));
    assert!(cookie_matches_url(&trailing, &url("http://sub.example.com/foo/bar")));

    let secure = mk_cookie("s", "1", "example.com", "/", true);
    assert!(!cookie_matches_url(&secure, &url("http://example.com/")));
    assert!(cookie_matches_url(&secure, &url("https://example.com/")));
    let local_secure = mk_cookie("s", "1", "localhost", "/", true);
    assert!(cookie_matches_url(&local_secure, &url("http://localhost/")));
  }

  #[tokio::test]
  async fn standalone_client_enforces_rfc6265_paths_and_nameless_cookies_over_http() {
    let (base, log) = spawn_echo_server(|path| match path {
      "/set" => (
        200,
        vec![
          ("Set-Cookie".into(), "baretoken; Path=/".into()),
          ("Set-Cookie".into(), "api=1; Path=/api".into()),
          ("Set-Cookie".into(), "slash=2; Path=/foo/".into()),
        ],
        "ok",
      ),
      _ => (200, vec![], "ok"),
    });

    let client = HttpClient::new(HttpClientOptions::default());
    client.get(&format!("{base}/set")).await.unwrap();

    // Verify stored nameless cookie in jar.
    let stored = client.cookies(&[]).await.unwrap();
    let nameless = stored
      .iter()
      .find(|c| c.name.is_empty())
      .expect("nameless cookie stored");
    assert_eq!(nameless.value, "baretoken");

    // /apiv2 must NOT receive `api=1`, only `baretoken` (without leading '=').
    client.get(&format!("{base}/apiv2")).await.unwrap();
    // /api/v2 MUST receive `api=1` and `baretoken`.
    client.get(&format!("{base}/api/v2")).await.unwrap();
    // /foo must NOT receive `slash=2`.
    client.get(&format!("{base}/foo")).await.unwrap();
    // /foo/bar MUST receive `slash=2` and `baretoken`.
    client.get(&format!("{base}/foo/bar")).await.unwrap();

    let entries = log.lock().unwrap();
    assert_eq!(entries[1].cookie, "baretoken");
    assert_eq!(entries[2].cookie, "api=1; baretoken");
    assert_eq!(entries[3].cookie, "baretoken");
    assert_eq!(entries[4].cookie, "slash=2; baretoken");
  }

  #[tokio::test]
  async fn json_content_type_with_charset_encodes_non_json_strings_only() {
    let (base, log) = spawn_echo_server(|_| (200, vec![], "ok"));
    let client = HttpClient::new(HttpClientOptions::default());

    // 1. Valid JSON string with `application/json;charset=UTF-8` -> sent as-is.
    let valid_json_opts = RequestOptions {
      headers: Some(vec![("Content-Type".into(), "application/json;charset=UTF-8".into())]),
      text_data: Some(r#"{"hello":"world"}"#.into()),
      ..RequestOptions::default()
    };
    client
      .post(&format!("{base}/valid"))
      .options(valid_json_opts)
      .await
      .unwrap();

    // 2. Non-JSON string with mixed-case `Application/JSON; charset=utf-8` -> JSON-encoded.
    let non_json_opts = RequestOptions {
      headers: Some(vec![("CONTENT-TYPE".into(), "Application/JSON; charset=utf-8".into())]),
      text_data: Some("plain \"quoted\" text".into()),
      ..RequestOptions::default()
    };
    client
      .post(&format!("{base}/plain"))
      .options(non_json_opts)
      .await
      .unwrap();

    // 3. Raw bytes (`data`) with `application/json;charset=UTF-8` -> ALWAYS sent verbatim.
    let raw_bytes_opts = RequestOptions {
      headers: Some(vec![("Content-Type".into(), "application/json;charset=UTF-8".into())]),
      data: Some(b"raw non-json bytes".to_vec()),
      ..RequestOptions::default()
    };
    client
      .post(&format!("{base}/raw"))
      .options(raw_bytes_opts)
      .await
      .unwrap();

    // 4. Non-JSON Content-Type with string -> sent verbatim without JSON encoding.
    let text_plain_opts = RequestOptions {
      headers: Some(vec![("Content-Type".into(), "text/plain; charset=utf-8".into())]),
      text_data: Some("plain text".into()),
      ..RequestOptions::default()
    };
    client
      .post(&format!("{base}/text"))
      .options(text_plain_opts)
      .await
      .unwrap();

    // 5. Context-level extraHTTPHeaders `application/json; charset=UTF-8` also applies.
    let json_client = HttpClient::new(HttpClientOptions {
      extra_http_headers: vec![("Content-Type".into(), "application/json; charset=UTF-8".into())],
      ..HttpClientOptions::default()
    });
    json_client
      .post(&format!("{base}/ctx-header"))
      .options(RequestOptions {
        text_data: Some("bare-string".into()),
        ..RequestOptions::default()
      })
      .await
      .unwrap();

    let entries = log.lock().unwrap();
    assert_eq!(entries[0].body, br#"{"hello":"world"}"#);
    assert_eq!(entries[0].content_type, "application/json;charset=UTF-8");

    assert_eq!(entries[1].body, br#""plain \"quoted\" text""#);
    assert_eq!(entries[1].content_type, "Application/JSON; charset=utf-8");

    assert_eq!(entries[2].body, b"raw non-json bytes");
    assert_eq!(entries[2].content_type, "application/json;charset=UTF-8");

    assert_eq!(entries[3].body, b"plain text");
    assert_eq!(entries[3].content_type, "text/plain; charset=utf-8");

    assert_eq!(entries[4].body, br#""bare-string""#);
  }

  #[tokio::test]
  async fn query_params_append_onto_existing_url_query_without_replacing() {
    let (base, log) = spawn_echo_server(|_| (200, vec![], "ok"));
    let client = HttpClient::new(HttpClientOptions::default());

    let parsed = RequestOptions::parse_params_string("?a=1&b=two&existing=extra");
    assert_eq!(
      parsed,
      vec![
        ("a".into(), "1".into()),
        ("b".into(), "two".into()),
        ("existing".into(), "extra".into()),
      ]
    );
    assert_eq!(
      RequestOptions::parse_params_string("x=hello+world&y=%2Ffoo"),
      vec![("x".into(), "hello world".into()), ("y".into(), "/foo".into())]
    );
    assert_eq!(RequestOptions::parse_params_string("?"), Vec::<(String, String)>::new());
    assert_eq!(RequestOptions::parse_params_string(""), Vec::<(String, String)>::new());

    client
      .get(&format!("{base}/items?existing=0&keep=yes"))
      .options(RequestOptions {
        params: Some(parsed),
        ..RequestOptions::default()
      })
      .await
      .unwrap();

    // Empty params list must not add a stray '?' to a queryless URL.
    client
      .get(&format!("{base}/clean"))
      .options(RequestOptions {
        params: Some(Vec::new()),
        ..RequestOptions::default()
      })
      .await
      .unwrap();

    let entries = log.lock().unwrap();
    assert_eq!(
      entries[0].path_and_query,
      "/items?existing=0&keep=yes&a=1&b=two&existing=extra"
    );
    assert_eq!(entries[1].path_and_query, "/clean");
  }

  #[tokio::test]
  async fn standalone_cookie_jar_preserves_partition_key_and_separates_partitions() {
    let client = HttpClient::new(HttpClientOptions::default());
    let mut c1 = mk_cookie("chip", "site-a", "embed.example.com", "/", true);
    c1.partition_key = Some("https://a.example.com".into());
    let mut c2 = mk_cookie("chip", "site-b", "embed.example.com", "/", true);
    c2.partition_key = Some("https://b.example.com".into());
    let c3 = mk_cookie("chip", "unpartitioned", "embed.example.com", "/", true);

    client.add_cookies(vec![c1, c2, c3]).await.unwrap();
    let stored = client.cookies(&[]).await.unwrap();
    assert_eq!(stored.len(), 3);
    assert_eq!(stored[0].partition_key.as_deref(), Some("https://a.example.com"));
    assert_eq!(stored[1].partition_key.as_deref(), Some("https://b.example.com"));
    assert_eq!(stored[2].partition_key, None);

    // Replacing a cookie with the same (name, domain, path, partition_key) updates only that entry.
    let mut c1_updated = mk_cookie("chip", "site-a-v2", "embed.example.com", "/", true);
    c1_updated.partition_key = Some("https://a.example.com".into());
    client.add_cookies(vec![c1_updated]).await.unwrap();

    let after = client.cookies(&[]).await.unwrap();
    assert_eq!(after.len(), 3);
    assert!(
      after
        .iter()
        .any(|c| c.partition_key.as_deref() == Some("https://a.example.com") && c.value == "site-a-v2")
    );
    assert!(
      after
        .iter()
        .any(|c| c.partition_key.as_deref() == Some("https://b.example.com") && c.value == "site-b")
    );

    // JSON round-trip uses Playwright's camelCase `partitionKey` key and omits when None.
    let wire_some = serde_json::to_value(&after[2]).unwrap();
    assert_eq!(wire_some["partitionKey"], "https://a.example.com");
    let wire_none = serde_json::to_value(after.iter().find(|c| c.partition_key.is_none()).unwrap()).unwrap();
    assert!(wire_none.get("partitionKey").is_none());
  }

  fn read_trace_zip_entries(zip_path: &std::path::Path) -> (String, String, Vec<String>) {
    use std::io::Read as _;
    let file = std::fs::File::open(zip_path).unwrap();
    let mut archive = zip::ZipArchive::new(file).unwrap();
    let mut trace = String::new();
    let mut network = String::new();
    let mut names = Vec::new();
    for i in 0..archive.len() {
      let mut entry = archive.by_index(i).unwrap();
      let name = entry.name().unwrap().to_string();
      let ext = std::path::Path::new(&name).extension().and_then(|e| e.to_str());
      if ext.is_some_and(|e| e.eq_ignore_ascii_case("trace")) {
        entry.read_to_string(&mut trace).unwrap();
      } else if ext.is_some_and(|e| e.eq_ignore_ascii_case("network")) {
        entry.read_to_string(&mut network).unwrap();
      }
      names.push(name);
    }
    (trace, network, names)
  }

  fn has_resource_with_ext(names: &[String], expected_ext: &str) -> bool {
    names.iter().any(|n| {
      n.starts_with("resources/")
        && std::path::Path::new(n)
          .extension()
          .is_some_and(|e| e.eq_ignore_ascii_case(expected_ext))
    })
  }

  #[tokio::test]
  async fn standalone_http_client_tracing_records_requests_groups_and_chunks() {
    let (base, _log) = spawn_echo_server(|path_and_query| {
      if path_and_query.starts_with("/chunk1") {
        (
          200,
          vec![("Content-Type".into(), "application/json".into())],
          r#"{"step":1}"#,
        )
      } else {
        (201, vec![("Content-Type".into(), "text/plain".into())], "chunk-two-ok")
      }
    });

    let client = HttpClient::new(HttpClientOptions::default());
    let tracing = client.tracing();
    assert!(tracing.stop().await.is_err());
    assert!(tracing.group("early".into(), None).is_err());

    let dir = std::env::temp_dir().join(format!("fd-api-trace-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let chunk1_zip = dir.join("chunk1.zip");
    let final_zip = dir.join("final.zip");

    tracing
      .start()
      .options(crate::trace::TracingStartOptions {
        title: Some("api-test".into()),
        ..Default::default()
      })
      .await
      .unwrap();
    assert!(tracing.start().await.is_err());

    tracing.group("fetch-group".into(), None).unwrap();
    assert_eq!(client.get(&format!("{base}/chunk1?a=1")).await.unwrap().status(), 200);
    tracing.group_end().unwrap();

    tracing
      .stop_chunk()
      .options(crate::trace::TracingStopOptions {
        path: Some(chunk1_zip.clone()),
      })
      .await
      .unwrap();

    tracing
      .start_chunk()
      .options(crate::trace::TracingChunkOptions {
        name: None,
        title: Some("second-chunk".into()),
      })
      .await
      .unwrap();
    assert_eq!(client.post(&format!("{base}/chunk2")).await.unwrap().status(), 201);

    tracing
      .stop()
      .options(crate::trace::TracingStopOptions {
        path: Some(final_zip.clone()),
      })
      .await
      .unwrap();

    let (trace1, net1, names1) = read_trace_zip_entries(&chunk1_zip);
    assert!(trace1.contains("fetch-group"), "missing group in trace1: {trace1}");
    assert!(
      trace1.contains("APIRequestContext"),
      "missing action in trace1: {trace1}"
    );
    assert!(net1.contains("/chunk1?a=1"), "missing /chunk1 in net1: {net1}");
    assert!(!net1.contains("/chunk2"), "chunk2 leaked into chunk1: {net1}");
    assert!(
      has_resource_with_ext(&names1, "json"),
      "missing json resource: {names1:?}"
    );

    let (trace2, net2, names2) = read_trace_zip_entries(&final_zip);
    assert!(
      trace2.contains("second-chunk"),
      "missing chunk title in trace2: {trace2}"
    );
    assert!(net2.contains("/chunk2"), "missing /chunk2 in net2: {net2}");
    assert!(!net2.contains("/chunk1"), "chunk1 leaked into final: {net2}");
    assert!(
      has_resource_with_ext(&names2, "txt"),
      "missing txt resource: {names2:?}"
    );

    assert!(
      tracing
        .start_har(dir.join("x.har"), crate::tracing::StartHarOptions::default())
        .await
        .unwrap_err()
        .is_unsupported()
    );
    let _ = std::fs::remove_dir_all(&dir);
  }
}
