//! Transmission legacy and JSON-RPC adapters for Routerbot.

mod json_rpc;
mod storage;
pub use json_rpc::JsonRpcAdapter;

use std::{fmt::Display, time::Duration};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::{
    Client, Url,
    header::{AUTHORIZATION, HeaderMap, HeaderValue},
};
use routerbot_app::{AppError, BoxFuture, Capability, DownloadControl};
use routerbot_core::{DownloadId, DownloadState, DownloadStatus, TorrentSource};
use transmission_rpc::{
    SharableTransClient,
    types::{
        ErrorType, Id, Torrent, TorrentAction, TorrentAddArgs, TorrentAddedOrDuplicate,
        TorrentGetField, TorrentStatus,
    },
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Credentials used for Transmission HTTP Basic authentication.
///
/// This type intentionally does not implement [`Debug`](std::fmt::Debug) so a
/// password cannot be emitted accidentally.
pub struct TransmissionCredentials {
    username: String,
    password: String,
}

impl TransmissionCredentials {
    /// Creates Transmission RPC credentials.
    #[must_use]
    pub fn new(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self { username: username.into(), password: password.into() }
    }
}

/// Error produced while constructing a Transmission adapter.
#[derive(Debug, thiserror::Error)]
pub enum TransmissionAdapterError {
    /// The configured endpoint is not a valid URL.
    #[error("invalid Transmission RPC endpoint: {message}")]
    InvalidEndpoint {
        /// URL parser failure.
        message: String,
    },
    /// The configured username cannot be represented by HTTP Basic authentication.
    #[error("Transmission username must not contain ':'")]
    InvalidUsername,
    /// The generated authorization header is invalid.
    #[error("invalid Transmission authorization header: {0}")]
    InvalidAuthorizationHeader(#[from] reqwest::header::InvalidHeaderValue),
    /// The HTTP client could not be constructed.
    #[error("failed to construct Transmission HTTP client: {0}")]
    HttpClient(#[from] reqwest::Error),
}

/// Download control backed by a Transmission RPC endpoint.
pub struct TransmissionRpcAdapter {
    client: SharableTransClient,
}

impl TransmissionRpcAdapter {
    /// Creates an adapter for a Transmission RPC endpoint.
    ///
    /// Credentials are installed as a sensitive HTTP header instead of being
    /// stored in `transmission-rpc`'s authentication field. This prevents that
    /// dependency's debug logging from rendering the password.
    ///
    /// # Errors
    ///
    /// Returns [`TransmissionAdapterError`] when the endpoint, credentials, or
    /// HTTP client configuration is invalid.
    pub fn new(
        endpoint: &str,
        credentials: Option<TransmissionCredentials>,
    ) -> Result<Self, TransmissionAdapterError> {
        let (endpoint, http_client) = http_client(endpoint, credentials)?;
        Ok(Self { client: SharableTransClient::new_with_client(endpoint, http_client) })
    }
}

fn http_client(
    endpoint: &str,
    credentials: Option<TransmissionCredentials>,
) -> Result<(Url, Client), TransmissionAdapterError> {
    let endpoint = Url::parse(endpoint).map_err(|error| {
        TransmissionAdapterError::InvalidEndpoint { message: error.to_string() }
    })?;
    let mut headers = HeaderMap::new();
    if let Some(credentials) = credentials {
        if credentials.username.contains(':') {
            return Err(TransmissionAdapterError::InvalidUsername);
        }
        let encoded = STANDARD.encode(format!("{}:{}", credentials.username, credentials.password));
        let mut authorization = HeaderValue::from_str(&format!("Basic {encoded}"))?;
        authorization.set_sensitive(true);
        headers.insert(AUTHORIZATION, authorization);
    }
    let http_client =
        Client::builder().default_headers(headers).timeout(REQUEST_TIMEOUT).build()?;

    Ok((endpoint, http_client))
}

impl DownloadControl for TransmissionRpcAdapter {
    fn storage(&self) -> BoxFuture<'_, routerbot_app::DownloadStorage> {
        Box::pin(storage::legacy(&self.client))
    }

    fn add(&self, source: TorrentSource) -> BoxFuture<'_, Result<DownloadId, AppError>> {
        Box::pin(async move {
            let response =
                self.client.torrent_add(add_arguments(source)?).await.map_err(legacy_error)?;
            ensure_success(&response.result)?;

            let torrent = match response.arguments {
                TorrentAddedOrDuplicate::TorrentAdded(torrent)
                | TorrentAddedOrDuplicate::TorrentDuplicate(torrent) => torrent,
                TorrentAddedOrDuplicate::Error => {
                    return Err(capability_error(
                        "Transmission returned neither an added nor duplicate torrent",
                    ));
                }
            };
            torrent_download_id(&torrent)
        })
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<DownloadStatus>, AppError>> {
        Box::pin(async move {
            let response = self
                .client
                .torrent_get(
                    Some(vec![
                        TorrentGetField::Error,
                        TorrentGetField::HashString,
                        TorrentGetField::Name,
                        TorrentGetField::PercentDone,
                        TorrentGetField::RateDownload,
                        TorrentGetField::RateUpload,
                        TorrentGetField::SizeWhenDone,
                        TorrentGetField::TotalSize,
                        TorrentGetField::Status,
                    ]),
                    None,
                )
                .await
                .map_err(legacy_error)?;
            ensure_success(&response.result)?;

            response.arguments.torrents.iter().map(map_torrent).collect()
        })
    }

    fn stop(&self, id: DownloadId) -> BoxFuture<'_, Result<(), AppError>> {
        Box::pin(async move {
            let response = self
                .client
                .torrent_action(TorrentAction::Stop, vec![Id::Hash(id.as_str().to_owned())])
                .await
                .map_err(legacy_error)?;
            ensure_success(&response.result)
        })
    }

    fn remove(&self, id: DownloadId, delete_data: bool) -> BoxFuture<'_, Result<(), AppError>> {
        Box::pin(async move {
            let response = self
                .client
                .torrent_remove(vec![Id::Hash(id.as_str().to_owned())], delete_data)
                .await
                .map_err(legacy_error)?;
            ensure_success(&response.result)
        })
    }
}

fn add_arguments(source: TorrentSource) -> Result<TorrentAddArgs, AppError> {
    let mut args = TorrentAddArgs::default();
    match source {
        TorrentSource::Magnet(value) | TorrentSource::Url(value) => args.filename = Some(value),
        TorrentSource::Metainfo(bytes) => {
            // Transmission validates the full bencoded dictionary.
            if !bytes.starts_with(b"d")
                || !bytes.ends_with(b"e")
                || !bytes.windows(7).any(|part| part == b"4:infod")
            {
                return Err(capability_error("Invalid torrent metainfo"));
            }
            args.metainfo = Some(STANDARD.encode(bytes));
        }
        TorrentSource::TorrentFileName(_) => {
            return Err(capability_error("Torrent contents are required"));
        }
    }
    Ok(args)
}

fn ensure_success(result: &str) -> Result<(), AppError> {
    if result == "success" {
        Ok(())
    } else {
        Err(diagnostic("Transmission rejected the RPC request"))
    }
}

fn torrent_download_id(torrent: &Torrent) -> Result<DownloadId, AppError> {
    let value = torrent
        .hash_string
        .as_deref()
        .map(str::to_owned)
        .ok_or_else(|| capability_error("Transmission response omitted hashString"))?;
    DownloadId::new(value).map_err(capability_error)
}

fn map_torrent(torrent: &Torrent) -> Result<DownloadStatus, AppError> {
    DownloadRow {
        hash_string: required(torrent.hash_string.as_deref(), "hashString")?.to_owned(),
        name: required(torrent.name.as_deref(), "name")?.to_owned(),
        percent_done: torrent.percent_done,
        size_when_done: torrent.size_when_done,
        total_size: torrent.total_size,
        status: torrent.status,
        error: torrent.error,
        rate_download: torrent.rate_download,
        rate_upload: torrent.rate_upload,
    }
    .into_status()
}

#[derive(serde::Deserialize)]
struct DownloadRow {
    hash_string: String,
    name: String,
    percent_done: Option<f32>,
    size_when_done: Option<i64>,
    total_size: Option<i64>,
    status: Option<TorrentStatus>,
    error: Option<ErrorType>,
    rate_download: Option<i64>,
    rate_upload: Option<i64>,
}

impl DownloadRow {
    fn into_status(self) -> Result<DownloadStatus, AppError> {
        let id = DownloadId::new(self.hash_string).map_err(capability_error)?;
        let progress = progress_percent(self.percent_done)?;
        let state = map_state(self.status, self.error, progress)?;
        let download_rate = non_negative_rate(self.rate_download, "rateDownload")?;
        let upload_rate = non_negative_rate(self.rate_upload, "rateUpload")?;
        let size = [self.size_when_done, self.total_size]
            .into_iter()
            .flatten()
            .find_map(|bytes| u64::try_from(bytes).ok());
        DownloadStatus::new(id, self.name, state, progress, download_rate, upload_rate)
            .map(|download| download.with_size_bytes(size))
            .map_err(capability_error)
    }
}

fn required<'a>(value: Option<&'a str>, field: &str) -> Result<&'a str, AppError> {
    value.ok_or_else(|| capability_error(format!("Transmission response omitted {field}")))
}

fn progress_percent(value: Option<f32>) -> Result<u8, AppError> {
    let value =
        value.ok_or_else(|| capability_error("Transmission response omitted percentDone"))?;
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err(capability_error(format!("Transmission returned invalid percentDone {value}")));
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let percent = (value * 100.0).round() as u8;
    Ok(percent)
}

fn non_negative_rate(value: Option<i64>, field: &str) -> Result<Option<u64>, AppError> {
    value
        .map(|value| {
            u64::try_from(value).map_err(|_| {
                capability_error(format!("Transmission returned negative {field} {value}"))
            })
        })
        .transpose()
}

fn map_state(
    status: Option<TorrentStatus>,
    error: Option<ErrorType>,
    progress: u8,
) -> Result<DownloadState, AppError> {
    if error.is_some_and(|error| error != ErrorType::Ok) {
        return Ok(DownloadState::Error);
    }
    let status = status.ok_or_else(|| capability_error("Transmission response omitted status"))?;
    Ok(match status {
        TorrentStatus::Stopped if progress == 100 => DownloadState::Completed,
        TorrentStatus::Stopped => DownloadState::Stopped,
        TorrentStatus::QueuedToVerify
        | TorrentStatus::Verifying
        | TorrentStatus::QueuedToDownload
        | TorrentStatus::QueuedToSeed => DownloadState::Queued,
        TorrentStatus::Downloading => DownloadState::Downloading,
        TorrentStatus::Seeding => DownloadState::Seeding,
    })
}

fn legacy_error(error: Box<dyn std::error::Error + Send + Sync>) -> AppError {
    match error.downcast::<reqwest::Error>() {
        Ok(error) => request_error(&error),
        Err(error) if error.is::<transmission_rpc::TransError>() => {
            http_error(reqwest::StatusCode::CONFLICT)
        }
        Err(_) => diagnostic("Transmission RPC session negotiation failed"),
    }
}

fn request_error(error: &reqwest::Error) -> AppError {
    if let Some(status) = error.status() {
        return http_error(status);
    }
    diagnostic(if error.is_timeout() {
        "Transmission request timed out"
    } else if error.is_connect() {
        "Transmission connection failed, check the RPC host and port"
    } else if error.is_decode() {
        "Invalid Transmission response, check the RPC endpoint and protocol"
    } else {
        "Transmission HTTP request failed"
    })
}

fn http_error(status: reqwest::StatusCode) -> AppError {
    let reason = match status.as_u16() {
        401 => "authentication failed, check the configured username and password",
        403 => "access denied, check RPC permissions",
        404 => "RPC endpoint not found, check the configured path",
        409 => "RPC session negotiation failed",
        429 => "rate limit reached",
        _ => "request failed",
    };
    diagnostic(format!("Transmission {reason} (HTTP {})", status.as_u16()))
}

// Log here because partial status reads can absorb the error.
fn diagnostic(message: impl Display) -> AppError {
    log::error!("{message}");
    capability_error(message)
}

fn capability_error(error: impl Display) -> AppError {
    AppError::CapabilityFailed { capability: Capability::Downloads, message: error.to_string() }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
    };

    use super::*;
    use serde_json::{Value, json};

    const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

    #[tokio::test]
    async fn add_retries_with_session_id_and_returns_hash() {
        let (endpoint, server) = rpc_server(&format!(
            r#"{{"arguments":{{"torrent-added":{{"hashString":"{HASH}","id":7,"name":"Router image"}}}},"result":"success"}}"#
        ));
        let adapter = TransmissionRpcAdapter::new(
            &endpoint,
            Some(TransmissionCredentials::new("routerbot", "top-secret")),
        )
        .expect("adapter should be constructed");

        let id = adapter
            .add(TorrentSource::Magnet("magnet:?xt=urn:btih:test".to_owned()))
            .await
            .expect("torrent should be added");
        let requests = server.join().expect("mock server should finish");

        assert_eq!(id.as_str(), HASH);
        assert_eq!(requests.len(), 2);
        assert!(requests[0].contains(r#""method":"torrent-add""#));
        assert!(requests[0].contains(r#""filename":"magnet:?xt=urn:btih:test""#));
        assert!(requests[0].contains("authorization: basic "));
        assert!(!requests[0].contains("top-secret"));
        assert!(requests[1].contains("x-transmission-session-id: test-session"));
    }

    #[tokio::test]
    async fn add_rejects_numeric_id_without_stable_hash() {
        let (endpoint, server) = rpc_server(
            r#"{"arguments":{"torrent-added":{"id":7,"name":"Router image"}},"result":"success"}"#,
        );
        let adapter =
            TransmissionRpcAdapter::new(&endpoint, None).expect("adapter should be constructed");

        let error = adapter
            .add(TorrentSource::Magnet("magnet:?xt=urn:btih:test".to_owned()))
            .await
            .expect_err("numeric id must not replace a stable hash");
        server.join().expect("mock server should finish");

        assert_eq!(
            error,
            AppError::CapabilityFailed {
                capability: Capability::Downloads,
                message: "Transmission response omitted hashString".to_owned(),
            }
        );
    }

    #[tokio::test]
    async fn list_maps_transmission_statuses() {
        let body = format!(
            r#"{{"arguments":{{"torrents":[{{"error":0,"hashString":"{HASH}","name":"Router image","percentDone":0.42,"rateDownload":1024,"rateUpload":12,"sizeWhenDone":5368709120,"totalSize":6442450944,"status":4}}]}},"result":"success"}}"#
        );
        let (endpoint, server) = rpc_server(&body);
        let adapter =
            TransmissionRpcAdapter::new(&endpoint, None).expect("adapter should be constructed");

        let downloads = adapter.list().await.expect("downloads should be listed");
        let requests = server.join().expect("mock server should finish");

        assert_eq!(downloads.len(), 1);
        assert!(requests[0].contains("sizeWhenDone") && requests[0].contains("totalSize"));
        assert_eq!(downloads[0].size_bytes(), Some(5 << 30));
        assert_eq!(downloads[0].id().as_str(), HASH);
        assert_eq!(downloads[0].state(), DownloadState::Downloading);
        assert_eq!(downloads[0].progress_percent(), 42);
        assert_eq!(downloads[0].download_rate_bytes_per_second(), Some(1024));
        assert!(requests[0].contains(r#""method":"torrent-get""#));
        assert!(requests[0].contains(r#""hashString""#));
    }

    #[tokio::test]
    async fn stop_uses_stable_hash_identifier() {
        let (endpoint, server) = rpc_server(r#"{"arguments":{},"result":"success"}"#);
        let adapter =
            TransmissionRpcAdapter::new(&endpoint, None).expect("adapter should be constructed");
        let id = DownloadId::new(HASH).expect("hash should be a valid download id");

        adapter.stop(id).await.expect("torrent should be stopped");
        let requests = server.join().expect("mock server should finish");

        assert!(requests[0].contains(r#""method":"torrent-stop""#));
        assert!(requests[0].contains(&format!(r#""ids":["{HASH}"]"#)));
    }

    #[tokio::test]
    async fn remove_controls_local_data_deletion_explicitly() {
        for delete_data in [false, true] {
            let (endpoint, server) = rpc_server(r#"{"arguments":{},"result":"success"}"#);
            let adapter = TransmissionRpcAdapter::new(&endpoint, None)
                .expect("adapter should be constructed");
            let id = DownloadId::new(HASH).expect("hash should be a valid download id");

            adapter.remove(id, delete_data).await.expect("torrent should be removed");
            let requests = server.join().expect("mock server should finish");

            assert!(requests[0].contains(r#""method":"torrent-remove""#));
            assert!(requests[0].contains(&format!(r#""ids":["{HASH}"]"#)));
            assert!(requests[0].contains(&format!(r#""delete-local-data":{delete_data}"#)));
        }
    }

    #[tokio::test]
    async fn both_protocols_send_binary_metainfo_without_a_filename() {
        let bytes = b"d4:infod4:name3:a\xffbee";
        let expected = json!({"metainfo":STANDARD.encode(bytes)});
        let (endpoint, server) = rpc_server(
            &json!({
                "arguments":{"torrent-added":{"hashString":HASH,"id":7,"name":"test"}},
                "result":"success"
            })
            .to_string(),
        );
        let legacy = TransmissionRpcAdapter::new(&endpoint, None).unwrap();
        let id = legacy.add(TorrentSource::Metainfo(bytes.to_vec())).await.unwrap();
        assert_eq!(id.as_str(), HASH);
        let requests = server.join().unwrap();
        let (_, body) = requests[1].split_once("\r\n\r\n").unwrap();
        let request: Value = serde_json::from_str(body).unwrap();
        assert_eq!(request["arguments"], expected);

        let (modern, server) = json_server(&json!({"torrent_added":{"hash_string":HASH}}));
        let id = modern.add(TorrentSource::Metainfo(bytes.to_vec())).await.unwrap();
        assert_eq!(id.as_str(), HASH);
        assert_eq!(json_request(server)["params"], expected);
    }

    #[test]
    fn rejects_non_torrent_content() {
        for bytes in [b"".as_slice(), b"not a torrent", b"d4:name3:fooe"] {
            assert!(add_arguments(TorrentSource::Metainfo(bytes.to_vec())).is_err());
        }
    }

    #[tokio::test]
    async fn filename_without_torrent_bytes_is_rejected_before_rpc() {
        let adapter = TransmissionRpcAdapter::new("http://127.0.0.1:1/transmission/rpc", None)
            .expect("adapter should be constructed");

        let result = adapter.add(TorrentSource::TorrentFileName("upload.torrent".to_owned())).await;

        assert!(matches!(result, Err(AppError::CapabilityFailed { .. })));
    }

    fn json_server(result: &Value) -> (JsonRpcAdapter, thread::JoinHandle<Vec<String>>) {
        let (endpoint, server) =
            rpc_server(&json!({"jsonrpc":"2.0","id":1,"result":result}).to_string());
        (JsonRpcAdapter::new(&endpoint, None).unwrap(), server)
    }

    fn json_request(server: thread::JoinHandle<Vec<String>>) -> Value {
        let requests = server.join().unwrap();
        assert!(requests[1].contains("x-transmission-session-id: test-session"));
        let body = requests[1].split_once("\r\n\r\n").unwrap().1;
        let request: Value = serde_json::from_str(body).unwrap();
        assert_eq!(request["jsonrpc"], "2.0");
        assert_eq!(request["id"], 1);
        request
    }

    #[tokio::test]
    async fn json_add_and_duplicate_return_the_stable_hash() {
        for key in ["torrent_added", "torrent_duplicate"] {
            let (adapter, server) = json_server(&json!({(key):{"id":7,"hash_string":HASH}}));
            let source = "magnet:?xt=urn:btih:test";
            let id = adapter.add(TorrentSource::Magnet(source.into())).await.unwrap();
            assert_eq!(id.as_str(), HASH);
            let request = json_request(server);
            assert_eq!(request["method"], "torrent_add");
            assert_eq!(request["params"], json!({"filename":source}));
        }
        let (adapter, server) = json_server(&json!({"torrent_added":{"id":7}}));
        assert!(
            adapter
                .add(TorrentSource::Url("https://example.org/test.torrent".into()))
                .await
                .is_err()
        );
        server.join().unwrap();
    }

    #[tokio::test]
    async fn json_list_maps_downloads() {
        let (adapter, server) = json_server(
            &json!({"torrents":[{"id":7,"hash_string":HASH,"name":"Router image","status":4,"percent_done":0.42,"error":0,"rate_download":1024,"rate_upload":12,"size_when_done":-1,"total_size":6_442_450_944_i64}]}),
        );
        let downloads = adapter.list().await.unwrap();
        let request = json_request(server);
        assert_eq!(request["method"], "torrent_get");
        for field in ["size_when_done", "total_size"] {
            assert!(request["params"]["fields"].as_array().unwrap().contains(&json!(field)));
        }
        assert_eq!(downloads[0].size_bytes(), Some(6 << 30));
        assert!(request["params"]["fields"].as_array().unwrap().contains(&json!("hash_string")));
        assert_eq!(downloads[0].id().as_str(), HASH);
        assert_eq!(downloads[0].state(), DownloadState::Downloading);
        assert_eq!(downloads[0].progress_percent(), 42);
        assert_eq!(downloads[0].download_rate_bytes_per_second(), Some(1024));
    }

    #[tokio::test]
    async fn json_stop_and_remove_target_one_hash_and_set_deletion_explicitly() {
        let (adapter, server) = json_server(&json!({}));
        adapter.stop(DownloadId::new(HASH).unwrap()).await.unwrap();
        let request = json_request(server);
        assert_eq!(request["method"], "torrent_stop");
        assert_eq!(request["params"], json!({"ids":[HASH]}));
        for delete_data in [false, true] {
            let (adapter, server) = json_server(&json!({}));
            adapter.remove(DownloadId::new(HASH).unwrap(), delete_data).await.unwrap();
            let request = json_request(server);
            assert_eq!(request["method"], "torrent_remove");
            assert_eq!(request["params"], json!({"ids":[HASH],"delete_local_data":delete_data}));
        }
    }

    #[tokio::test]
    async fn json_rejects_errors_and_mismatched_replies_without_echoing_payloads() {
        for reply in [
            json!({"jsonrpc":"2.0","id":1,"error":{"code":-32602,"message":"private"}}),
            json!({"jsonrpc":"2.0","id":2,"result":{}}),
            json!({"jsonrpc":"2.0","id":1}),
        ] {
            let (endpoint, server) = rpc_server(&reply.to_string());
            let adapter = JsonRpcAdapter::new(&endpoint, None).unwrap();
            let error = adapter.stop(DownloadId::new(HASH).unwrap()).await.unwrap_err();
            assert!(!error.to_string().contains("private"));
            server.join().unwrap();
        }
    }

    fn rpc_server(success_body: &str) -> (String, thread::JoinHandle<Vec<String>>) {
        let body = success_body.to_owned();
        rpc_server_with(1, move |_| body.clone())
    }

    pub(super) fn rpc_server_with(
        calls: usize,
        reply: impl Fn(&str) -> String + Send + 'static,
    ) -> (String, thread::JoinHandle<Vec<String>>) {
        rpc_server_status(calls, "200 OK", reply)
    }

    #[tokio::test]
    async fn both_protocols_identify_http_errors_without_echoing_bodies() {
        for (status, expected) in [
            ("401 Unauthorized", "authentication failed"),
            ("403 Forbidden", "access denied"),
            ("404 Not Found", "endpoint not found"),
            ("502 Bad Gateway", "HTTP 502"),
        ] {
            for modern in [false, true] {
                let (endpoint, server) =
                    rpc_server_status(1, status, |_| "<html>private</html>".into());
                let result = if modern {
                    JsonRpcAdapter::new(&endpoint, None).unwrap().list().await
                } else {
                    TransmissionRpcAdapter::new(&endpoint, None).unwrap().list().await
                };
                server.join().unwrap();
                let message = result.unwrap_err().to_string();
                assert!(message.contains(expected), "{message}");
                assert!(message.contains(&status[..3]));
                assert!(!message.contains("private") && !message.contains(&endpoint));
            }
        }
    }

    fn rpc_server_status(
        calls: usize,
        status: &'static str,
        reply: impl Fn(&str) -> String + Send + 'static,
    ) -> (String, thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("mock listener should bind");
        let address = listener.local_addr().expect("mock address should be available");
        listener.set_nonblocking(true).unwrap();
        let server = thread::spawn(move || {
            let mut requests = Vec::with_capacity(calls + 1);
            let limit = Duration::from_secs(5);
            for attempt in 0..=calls {
                let deadline = std::time::Instant::now() + limit;
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(
                                std::time::Instant::now() < deadline,
                                "missing RPC request {attempt}"
                            );
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(err) => panic!("accept failed: {err}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(limit)).unwrap();
                stream.set_write_timeout(Some(limit)).unwrap();
                requests.push(read_http_request(&mut stream));
                if attempt == 0 {
                    stream
                        .write_all(
                            b"HTTP/1.1 409 Conflict\r\nX-Transmission-Session-Id: test-session\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        )
                        .expect("session response should be written");
                } else {
                    let success_body =
                        reply(requests.last().unwrap().split_once("\r\n\r\n").unwrap().1);
                    let response = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        success_body.len(),
                        success_body
                    );
                    stream
                        .write_all(response.as_bytes())
                        .expect("success response should be written");
                }
            }
            requests
        });
        (format!("http://{address}/transmission/rpc"), server)
    }

    fn read_http_request(stream: &mut impl Read) -> String {
        let mut bytes = Vec::new();
        let mut buffer = [0_u8; 1024];
        let header_end = loop {
            let count = stream.read(&mut buffer).expect("mock request should be readable");
            assert_ne!(count, 0, "request ended before headers were complete");
            bytes.extend_from_slice(&buffer[..count]);
            if let Some(position) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
        };
        let headers = String::from_utf8_lossy(&bytes[..header_end]).to_ascii_lowercase();
        let content_length = headers
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .map(str::trim)
            .map_or(0, |value| value.parse::<usize>().expect("content length should be numeric"));
        while bytes.len() < header_end + content_length {
            let count = stream.read(&mut buffer).expect("mock body should be readable");
            assert_ne!(count, 0, "request ended before body was complete");
            bytes.extend_from_slice(&buffer[..count]);
        }
        format!("{headers}{}", std::str::from_utf8(&bytes[header_end..]).unwrap())
    }
}
