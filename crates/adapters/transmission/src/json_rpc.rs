use std::sync::Mutex;

use reqwest::{Client, StatusCode, Url, header::HeaderValue};
use routerbot_app::{AppError, BoxFuture, DownloadControl};
use routerbot_core::{DownloadId, DownloadStatus, TorrentSource};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    DownloadRow, TransmissionAdapterError, TransmissionCredentials, add_arguments,
    capability_error, http_client,
};

const SESSION: &str = "X-Transmission-Session-Id";

/// Transmission 4.1 JSON-RPC 2.0 download control.
pub struct JsonRpcAdapter {
    endpoint: Url,
    client: Client,
    session: Mutex<Option<HeaderValue>>,
}

impl JsonRpcAdapter {
    /// Creates a client without contacting the daemon.
    ///
    /// # Errors
    /// Returns an error for an invalid endpoint, credentials or HTTP configuration.
    pub fn new(
        endpoint: &str,
        credentials: Option<TransmissionCredentials>,
    ) -> Result<Self, TransmissionAdapterError> {
        let (endpoint, client) = http_client(endpoint, credentials)?;
        Ok(Self { endpoint, client, session: Mutex::default() })
    }

    pub(super) async fn call(&self, method: &str, params: Value) -> Result<Value, AppError> {
        // Each HTTP request carries exactly one call and its own response.
        let body = json!({"jsonrpc":"2.0","id":1,"method":method,"params":params});
        let send = |session: Option<HeaderValue>| {
            let mut request = self.client.post(self.endpoint.clone()).json(&body);
            if let Some(session) = session {
                request = request.header(SESSION, session);
            }
            request.send()
        };
        let cached = self.session.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let mut response = send(cached).await.map_err(|e| capability_error(e.without_url()))?;
        if response.status() == StatusCode::CONFLICT {
            let mut session = response
                .headers()
                .get(SESSION)
                .cloned()
                .ok_or_else(|| capability_error("Missing Transmission session header"))?;
            session.set_sensitive(true);
            *self.session.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(session.clone());
            response = send(Some(session)).await.map_err(|e| capability_error(e.without_url()))?;
        }
        if !response.status().is_success() {
            return Err(capability_error(format!("Transmission HTTP {}", response.status())));
        }
        let mut reply = response.json::<Value>().await.map_err(|_| invalid_reply())?;
        if reply["jsonrpc"] != "2.0" || reply["id"] != 1 {
            return Err(invalid_reply());
        }
        if let Some(error) = reply.get("error") {
            let code = error["code"].as_i64().ok_or_else(invalid_reply)?;
            return Err(capability_error(format!("Transmission JSON-RPC error {code}")));
        }
        if !reply["result"].is_object() {
            return Err(invalid_reply());
        }
        Ok(reply["result"].take())
    }
}

fn invalid_reply() -> AppError {
    capability_error("Invalid Transmission JSON-RPC response")
}

#[derive(Deserialize)]
struct Listing {
    torrents: Vec<DownloadRow>,
}

impl DownloadControl for JsonRpcAdapter {
    fn storage(&self) -> BoxFuture<'_, routerbot_app::DownloadStorage> {
        Box::pin(super::storage::json_rpc(self))
    }

    fn add(&self, source: TorrentSource) -> BoxFuture<'_, Result<DownloadId, AppError>> {
        Box::pin(async move {
            let params = serde_json::to_value(add_arguments(source)?)
                .map_err(|_| capability_error("Invalid torrent parameters"))?;
            let result = self.call("torrent_add", params).await?;
            let torrent = result
                .get("torrent_added")
                .or_else(|| result.get("torrent_duplicate"))
                .ok_or_else(invalid_reply)?;
            let hash = torrent["hash_string"].as_str().ok_or_else(invalid_reply)?;
            DownloadId::new(hash).map_err(capability_error)
        })
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<DownloadStatus>, AppError>> {
        Box::pin(async move {
            let fields = [
                "error",
                "hash_string",
                "name",
                "percent_done",
                "rate_download",
                "rate_upload",
                "size_when_done",
                "total_size",
                "status",
            ];
            let result = self.call("torrent_get", json!({"fields": fields})).await?;
            let listing: Listing = serde_json::from_value(result).map_err(|_| invalid_reply())?;
            listing.torrents.into_iter().map(DownloadRow::into_status).collect()
        })
    }

    fn stop(&self, id: DownloadId) -> BoxFuture<'_, Result<(), AppError>> {
        Box::pin(async move {
            self.call("torrent_stop", json!({"ids":[id.as_str()]})).await?;
            Ok(())
        })
    }

    fn remove(&self, id: DownloadId, delete_data: bool) -> BoxFuture<'_, Result<(), AppError>> {
        Box::pin(async move {
            self.call(
                "torrent_remove",
                json!({"ids":[id.as_str()],"delete_local_data":delete_data}),
            )
            .await?;
            Ok(())
        })
    }
}
