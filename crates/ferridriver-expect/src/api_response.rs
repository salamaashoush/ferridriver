//! Synchronous assertions on a captured
//! [`ferridriver::http_client::HttpResponse`] (`to_be_ok`, `to_have_status`,
//! `to_have_header`).

use ferridriver::http_client::HttpResponse;

use crate::AssertionFailure;
use crate::builder::{AsSubject, Expect};
use crate::value::StringOrRegex;
use crate::web::prefix_message;

impl<R: AsSubject<HttpResponse>> Expect<R> {
  fn emit_failure(&self, header: String, detail: String) -> Result<(), AssertionFailure> {
    let header = prefix_message(self.message.as_deref(), header);
    let failure = AssertionFailure::new(header, Some(detail))
      .with_location(self.location)
      .with_soft(self.is_soft);
    crate::soft::absorb(failure)
  }

  /// Assert that the response status is in `200..=299` (outside it under
  /// `.not()`).
  ///
  /// # Errors
  ///
  /// Returns an [`AssertionFailure`] when the status check fails unless
  /// [`Expect::soft`] records it on the active soft-assertion sink.
  pub fn to_be_ok(&self) -> Result<(), AssertionFailure> {
    let resp = self.subject.as_subject();
    let status = resp.status();
    let pass_raw = (200..300).contains(&status);
    let pass = if self.is_not { !pass_raw } else { pass_raw };
    if pass {
      return Ok(());
    }
    let url = resp.url();
    let status_text = resp.status_text();
    let not = if self.is_not { ".not" } else { "" };
    self.emit_failure(
      format!("expect(response){not}.toBeOK() failed"),
      format!("URL:      {url}\nStatus:   {status} {status_text}"),
    )
  }

  /// Assert that the response status equals `expected` (differs from it under
  /// `.not()`).
  ///
  /// # Errors
  ///
  /// Returns an [`AssertionFailure`] when the status check fails unless
  /// [`Expect::soft`] records it on the active soft-assertion sink.
  pub fn to_have_status(&self, expected: u16) -> Result<(), AssertionFailure> {
    let resp = self.subject.as_subject();
    let status = resp.status();
    let pass_raw = status == expected;
    let pass = if self.is_not { !pass_raw } else { pass_raw };
    if pass {
      return Ok(());
    }
    let url = resp.url();
    let status_text = resp.status_text();
    let not = if self.is_not { ".not" } else { "" };
    let expected_line = if self.is_not {
      format!("Expected: not {expected}")
    } else {
      format!("Expected: {expected}")
    };
    self.emit_failure(
      format!("expect(response){not}.toHaveStatus({expected}) failed"),
      format!("URL:      {url}\n{expected_line}\nReceived: {status} {status_text}"),
    )
  }

  /// Assert that response header `name` (matched case-insensitively) matches
  /// `expected` (exact string or regex).
  ///
  /// # Errors
  ///
  /// Returns an [`AssertionFailure`] when the header check fails unless
  /// [`Expect::soft`] records it on the active soft-assertion sink.
  pub fn to_have_header(&self, name: &str, expected: impl Into<StringOrRegex>) -> Result<(), AssertionFailure> {
    let expected = expected.into();
    let resp = self.subject.as_subject();
    let actual = resp.header(name);
    let pass_raw = actual.as_deref().is_some_and(|value| expected.matches(value));
    let pass = if self.is_not { !pass_raw } else { pass_raw };
    if pass {
      return Ok(());
    }
    let url = resp.url();
    let not = if self.is_not { ".not" } else { "" };
    let printed_expected = match &expected {
      StringOrRegex::String(s) => format!("{s:?}"),
      StringOrRegex::Regex { .. } => expected.to_string(),
    };
    let expected_line = if self.is_not {
      format!("Expected: not {printed_expected}")
    } else {
      format!("Expected: {printed_expected}")
    };
    let received_line = match actual.as_deref() {
      Some(value) => format!("Received: {value:?}"),
      None => "Received: <missing>".to_owned(),
    };
    self.emit_failure(
      format!("expect(response){not}.toHaveHeader({name:?}, expected) failed"),
      format!("URL:      {url}\nHeader:   {name}\n{expected_line}\n{received_line}"),
    )
  }
}

#[cfg(test)]
mod tests {
  use std::sync::{Arc, Mutex};
  use std::time::Duration;

  use ferridriver::http_client::{HttpClient, HttpClientOptions, HttpResponse};
  use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
  use tokio::net::TcpListener;

  use crate::{AssertionFailure, SoftSink, expect, expect_configured};

  async fn fetch_mock(raw_response: &'static str) -> HttpResponse {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
      let (mut stream, _) = listener.accept().await.expect("accept");
      let mut buf = [0u8; 1024];
      let _ = stream.read(&mut buf).await;
      stream.write_all(raw_response.as_bytes()).await.expect("write");
      stream.shutdown().await.expect("shutdown");
    });
    let client = HttpClient::new(HttpClientOptions::default());
    let resp = client.get(&format!("http://{addr}/test")).await.expect("http get");
    server.await.expect("server task");
    resp
  }

  #[derive(Default)]
  struct TestSink(Mutex<Vec<AssertionFailure>>);

  impl SoftSink for TestSink {
    fn record(&self, failure: &AssertionFailure) {
      self.0.lock().expect("lock").push(failure.clone());
    }
  }

  #[tokio::test]
  async fn owned_and_borrowed_response_matchers_work() {
    let resp = fetch_mock(
      "HTTP/1.1 201 Created\r\nContent-Type: application/json; charset=utf-8\r\nX-Custom: ok\r\nContent-Length: 2\r\n\r\n{}",
    )
    .await;

    // Borrowed subject
    expect(&resp).to_be_ok().expect("201 is ok");
    expect(&resp).to_have_status(201).expect("status 201");
    expect(&resp).not().to_have_status(404).expect("not 404");
    expect(&resp)
      .to_have_header("x-custom", "ok")
      .expect("case-insensitive header");
    expect(&resp)
      .to_have_header("content-type", regex::Regex::new("application/json").expect("regex"))
      .expect("regex header");
    expect(&resp)
      .not()
      .to_have_header("x-missing", "anything")
      .expect("missing header negated");

    // Timeout alias accepts untyped integer literals and Duration
    let configured = expect_configured(&resp, Duration::from_secs(1)).timeout(2_000);
    assert_eq!(configured.timeout, Duration::from_millis(2_000));
    configured.to_be_ok().expect("configured ok");

    // Owned subject
    expect(resp).to_have_status(201).expect("owned status 201");
  }

  #[tokio::test]
  async fn failures_include_custom_message_and_caller_location() {
    let resp = fetch_mock("HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n").await;

    let expected_line = line!() + 1;
    let err = expect(&resp)
      .with_message("health check must succeed")
      .to_be_ok()
      .expect_err("500 is not ok");
    assert!(
      err
        .message
        .starts_with("health check must succeed\n\nexpect(response).toBeOK() failed"),
      "unexpected message: {}",
      err.message
    );
    let loc = err.location.expect("location attached");
    assert_eq!(loc.line, expected_line);
    assert!(loc.file.ends_with("api_response.rs"));

    let status_line = line!() + 1;
    let status_err = expect(&resp)
      .with_message("expected 200")
      .to_have_status(200)
      .expect_err("500 != 200");
    assert!(
      status_err
        .message
        .starts_with("expected 200\n\nexpect(response).toHaveStatus(200) failed"),
      "unexpected message: {}",
      status_err.message
    );
    assert_eq!(status_err.location.expect("location").line, status_line);

    let header_err = expect(&resp)
      .with_message("missing header")
      .to_have_header("x-req-id", "abc")
      .expect_err("header missing");
    assert!(
      header_err
        .message
        .starts_with("missing header\n\nexpect(response).toHaveHeader(\"x-req-id\", expected) failed"),
      "unexpected message: {}",
      header_err.message
    );
    assert!(header_err.diff.as_deref().unwrap_or_default().contains("<missing>"));
  }

  #[tokio::test]
  async fn soft_failures_are_absorbed_into_active_sink() {
    let resp = fetch_mock("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n").await;
    let sink = Arc::new(TestSink::default());

    crate::soft::with_sink(Arc::clone(&sink) as Arc<dyn SoftSink>, async {
      expect(&resp)
        .soft()
        .with_message("soft ok")
        .to_be_ok()
        .expect("absorbed");
      expect(&resp)
        .soft()
        .with_message("soft status")
        .to_have_status(200)
        .expect("absorbed");
      expect(&resp)
        .soft()
        .with_message("soft header")
        .to_have_header("x-a", "1")
        .expect("absorbed");
    })
    .await;

    let recorded = sink.0.lock().expect("lock");
    assert_eq!(recorded.len(), 3);
    assert!(recorded[0].soft && recorded[0].message.starts_with("soft ok\n\n"));
    assert!(recorded[0].location.is_some());
    assert!(recorded[1].soft && recorded[1].message.starts_with("soft status\n\n"));
    assert!(recorded[2].soft && recorded[2].message.starts_with("soft header\n\n"));
  }
}
