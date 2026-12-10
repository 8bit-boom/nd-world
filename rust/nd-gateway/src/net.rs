//! The outbound HTTP client: http:// and https:// back ends (Unsloth Studio, Hugging Face, web fetches). TLS is rustls (ring), trusting the
//! system's CA store (the image's ca-certificates, SSL_CERT_FILE / SSL_CERT_DIR honoured) and, when that store cannot be read, the bundled web roots.

use std::sync::OnceLock;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::Full;
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;

pub type HttpsClient = Client<HttpsConnector<HttpConnector>, Full<Bytes>>;

/// A connector for both schemes, with `connect_timeout` on the TCP connect
pub fn connector(connect_timeout: Option<Duration>) -> HttpsConnector<HttpConnector> {
    let provider = rustls::crypto::ring::default_provider();
    let builder = match HttpsConnectorBuilder::new().with_provider_and_native_roots(provider.clone()) {
        Ok(b) => b,
        Err(_) => HttpsConnectorBuilder::new().with_provider_and_webpki_roots(provider).expect("webpki roots"),
    };
    let mut http = HttpConnector::new();
    http.enforce_http(false);
    http.set_nodelay(true);
    http.set_connect_timeout(connect_timeout);
    builder.https_or_http().enable_http1().wrap_connector(http)
}

/// The shared client (no connect timeout of its own: callers wrap their requests in one)
pub fn client() -> &'static HttpsClient {
    static C: OnceLock<HttpsClient> = OnceLock::new();
    C.get_or_init(|| Client::builder(TokioExecutor::new()).build(connector(None)))
}

/// A resolver that always answers the same addresses: the ones already checked, so the connection cannot be sent somewhere else by a second lookup
#[derive(Clone)]
pub struct Pinned(pub std::sync::Arc<Vec<std::net::SocketAddr>>);

impl tower::Service<hyper_util::client::legacy::connect::dns::Name> for Pinned {
    type Response = std::vec::IntoIter<std::net::SocketAddr>;
    type Error = std::io::Error;
    type Future = std::future::Ready<Result<Self::Response, Self::Error>>;
    fn poll_ready(&mut self, _: &mut std::task::Context<'_>) -> std::task::Poll<Result<(), Self::Error>> {
        std::task::Poll::Ready(Ok(()))
    }
    fn call(&mut self, _: hyper_util::client::legacy::connect::dns::Name) -> Self::Future {
        std::future::ready(Ok((*self.0).clone().into_iter()))
    }
}

/// A client that connects only to `addrs` (the URL keeps its host name, so the TLS name check and SNI still use it)
pub fn pinned_client(addrs: Vec<std::net::SocketAddr>, connect_timeout: Duration) -> Client<HttpsConnector<HttpConnector<Pinned>>, Full<Bytes>> {
    let provider = rustls::crypto::ring::default_provider();
    let builder = match HttpsConnectorBuilder::new().with_provider_and_native_roots(provider.clone()) {
        Ok(b) => b,
        Err(_) => HttpsConnectorBuilder::new().with_provider_and_webpki_roots(provider).expect("webpki roots"),
    };
    let mut http = HttpConnector::new_with_resolver(Pinned(std::sync::Arc::new(addrs)));
    http.enforce_http(false);
    http.set_nodelay(true);
    http.set_connect_timeout(Some(connect_timeout));
    Client::builder(TokioExecutor::new()).build(builder.https_or_http().enable_http1().wrap_connector(http))
}
