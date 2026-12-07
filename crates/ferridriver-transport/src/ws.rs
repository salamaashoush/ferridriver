//! TLS-capable WebSocket client connector shared across CDP, `BiDi`, and server relays.
//!
//! `tokio-tungstenite`'s default connector panics when both `aws-lc-rs` and `ring`
//! are enabled in the workspace feature graph unless a process-level `rustls`
//! [`CryptoProvider`](rustls::crypto::CryptoProvider) is installed. This module
//! constructs and caches a `rustls::ClientConfig` with an explicit provider
//! (`CryptoProvider::get_default()` falling back to `aws_lc_rs`) and combines OS
//! native root certificates with Mozilla's `webpki-roots` bundle so `wss://`
//! endpoints work on desktop OSes and minimal containers alike.

use std::sync::{Arc, OnceLock};

use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::handshake::client::Response;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{Connector, MaybeTlsStream, WebSocketStream};

static TLS_CLIENT_CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();

fn build_tls_client_config() -> Result<Arc<rustls::ClientConfig>, rustls::Error> {
  let mut root_store = rustls::RootCertStore::empty();
  let native = rustls_native_certs::load_native_certs();
  if !native.errors.is_empty() {
    tracing::debug!("native root CA certificate loading errors: {:?}", native.errors);
  }
  let (added, ignored) = root_store.add_parsable_certificates(native.certs);
  tracing::debug!("loaded {added} native root CA certificates ({ignored} ignored)");
  root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

  let provider = rustls::crypto::CryptoProvider::get_default()
    .cloned()
    .unwrap_or_else(|| Arc::new(rustls::crypto::aws_lc_rs::default_provider()));

  let config = rustls::ClientConfig::builder_with_provider(provider)
    .with_safe_default_protocol_versions()?
    .with_root_certificates(root_store)
    .with_no_client_auth();
  Ok(Arc::new(config))
}

/// Return a cached `rustls` WebSocket [`Connector`] backed by OS native root CAs
/// plus Mozilla's `webpki-roots` bundle.
///
/// # Errors
///
/// Returns a WebSocket TLS error if `rustls` cannot configure its default TLS
/// protocol versions.
pub fn tls_connector() -> Result<Connector, tokio_tungstenite::tungstenite::Error> {
  if let Some(config) = TLS_CLIENT_CONFIG.get() {
    return Ok(Connector::Rustls(Arc::clone(config)));
  }
  let built = build_tls_client_config().map_err(|err| tokio_tungstenite::tungstenite::Error::Tls(err.into()))?;
  let cached = TLS_CLIENT_CONFIG.get_or_init(|| built);
  Ok(Connector::Rustls(Arc::clone(cached)))
}

/// Connect to a `ws://` or `wss://` endpoint with default WebSocket settings.
///
/// For `ws://` URLs, TLS setup is skipped completely. For `wss://` URLs, the
/// cached `rustls` connector from [`tls_connector`] is used.
///
/// # Errors
///
/// Returns any request-building, TCP, TLS, or WebSocket handshake error.
pub async fn connect_async<R>(
  request: R,
) -> Result<(WebSocketStream<MaybeTlsStream<TcpStream>>, Response), tokio_tungstenite::tungstenite::Error>
where
  R: IntoClientRequest + Unpin,
{
  connect_async_with_config(request, None, false).await
}

/// Connect to a `ws://` or `wss://` endpoint with custom WebSocket config and
/// `TCP_NODELAY` control.
///
/// For `ws://` URLs, TLS setup is skipped completely. For `wss://` URLs, the
/// cached `rustls` connector from [`tls_connector`] is used.
///
/// # Errors
///
/// Returns any request-building, TCP, TLS, or WebSocket handshake error.
pub async fn connect_async_with_config<R>(
  request: R,
  config: Option<WebSocketConfig>,
  disable_nagle: bool,
) -> Result<(WebSocketStream<MaybeTlsStream<TcpStream>>, Response), tokio_tungstenite::tungstenite::Error>
where
  R: IntoClientRequest + Unpin,
{
  let request = request.into_client_request()?;
  let is_tls = request
    .uri()
    .scheme_str()
    .is_some_and(|scheme| scheme.eq_ignore_ascii_case("wss"));
  let connector = if is_tls { Some(tls_connector()?) } else { None };
  Box::pin(tokio_tungstenite::connect_async_tls_with_config(
    request,
    config,
    disable_nagle,
    connector,
  ))
  .await
}

#[cfg(test)]
mod tests {
  use super::*;
  use futures::{SinkExt, StreamExt};
  use tokio::net::TcpListener;
  use tokio_tungstenite::tungstenite::Message;
  use tokio_tungstenite::tungstenite::http::header::{HeaderName, HeaderValue};

  fn test_tls_material() -> (
    rustls::pki_types::CertificateDer<'static>,
    rustls::pki_types::PrivateKeyDer<'static>,
    Arc<rustls::ServerConfig>,
  ) {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string(), "127.0.0.1".to_string()])
      .expect("generate self-signed cert");
    let cert_der = cert.cert.der().clone();
    let key_der = rustls::pki_types::PrivateKeyDer::Pkcs8(cert.signing_key.serialize_der().into());
    let server_config =
      rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_no_client_auth()
        .with_single_cert(vec![cert_der.clone()], key_der.clone_key())
        .expect("server tls config");
    (cert_der, key_der, Arc::new(server_config))
  }

  #[tokio::test]
  async fn default_connector_runs_real_tls_handshake_for_wss() {
    let (_, _, server_config) = test_tls_material();
    let acceptor = tokio_rustls::TlsAcceptor::from(server_config);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");

    let server = tokio::spawn(async move {
      let (stream, _) = listener.accept().await.expect("accept");
      let _ = acceptor.accept(stream).await;
    });

    let err = Box::pin(connect_async_with_config(
      format!("wss://localhost:{}/devtools/browser/test", addr.port()),
      None,
      true,
    ))
    .await
    .expect_err("self-signed certificate must fail verification");
    let message = err.to_string();
    assert!(
      !message.contains("TLS support not compiled in"),
      "TLS must be compiled in, got: {message}"
    );
    assert!(
      message.contains("certificate") || message.contains("UnknownIssuer") || message.contains("invalid peer"),
      "expected real TLS certificate verification error, got: {message}"
    );

    server.await.expect("server task");
  }

  #[tokio::test]
  async fn wss_connects_over_tls_and_preserves_custom_headers() {
    let (cert_der, _, server_config) = test_tls_material();
    let acceptor = tokio_rustls::TlsAcceptor::from(server_config);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");

    let server = tokio::spawn(async move {
      let (stream, _) = listener.accept().await.expect("accept");
      let tls_stream = acceptor.accept(stream).await.expect("tls accept");
      let mut saw_auth = false;
      let mut ws = Box::pin(tokio_tungstenite::accept_hdr_async(
        tls_stream,
        |req: &tokio_tungstenite::tungstenite::handshake::server::Request, resp| {
          saw_auth = req.headers().get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer test-token");
          Ok(resp)
        },
      ))
      .await
      .expect("ws accept");
      assert!(saw_auth, "expected custom authorization header over wss");
      if let Some(Ok(Message::Text(text))) = ws.next().await {
        ws.send(Message::Text(format!("echo:{text}").into()))
          .await
          .expect("send echo");
      }
    });

    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert_der).expect("add test root cert");
    let client_config =
      rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();

    let mut request = format!("wss://localhost:{}/devtools/browser/test", addr.port())
      .into_client_request()
      .expect("request");
    request.headers_mut().insert(
      HeaderName::from_static("authorization"),
      HeaderValue::from_static("Bearer test-token"),
    );

    let (mut ws, _) = Box::pin(tokio_tungstenite::connect_async_tls_with_config(
      request,
      None,
      true,
      Some(Connector::Rustls(Arc::new(client_config))),
    ))
    .await
    .expect("wss connect");

    ws.send(Message::Text("cdp-ping".into())).await.expect("send");
    let reply = ws.next().await.expect("reply").expect("ok frame");
    assert_eq!(reply, Message::Text("echo:cdp-ping".into()));

    server.await.expect("server task");
  }
}
