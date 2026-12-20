//! Keep paths and protocol diagnostics inside the adapter.
use std::time::Duration;

use routerbot_app::{DownloadStorage, StatusReading, StorageSpace};
use serde_json::json;
use tokio::time::timeout;
use transmission_rpc::SharableTransClient;

use super::JsonRpcAdapter;

// One session lookup followed by parallel directory reads.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(2);

struct Directories {
    destination: String,
    incomplete: Option<String>,
}

fn space(free: i64, total: Option<i64>) -> Option<StorageSpace> {
    let free_bytes = u64::try_from(free).ok()?;
    let total_bytes =
        total.and_then(|n| u64::try_from(n).ok()).filter(|&n| n > 0 && n >= free_bytes);
    Some(StorageSpace { free_bytes, total_bytes })
}

async fn read<F: Future<Output = Option<StorageSpace>>>(
    session: impl Future<Output = Option<Directories>>,
    lookup: impl Fn(String) -> F,
) -> DownloadStorage {
    let Ok(Some(dirs)) = timeout(LOOKUP_TIMEOUT, session).await else {
        return DownloadStorage {
            destination: StatusReading::Unavailable,
            ..DownloadStorage::default()
        };
    };
    let measure = |path: Option<String>| async {
        let Some(path) = path else { return StatusReading::Omitted };
        if path.trim().is_empty() {
            return StatusReading::Unavailable;
        }
        match timeout(LOOKUP_TIMEOUT, lookup(path)).await {
            Ok(Some(value)) => StatusReading::Available(value),
            _ => StatusReading::Unavailable,
        }
    };
    let incomplete = dirs
        .incomplete
        .filter(|path| path.trim_end_matches('/') != dirs.destination.trim_end_matches('/'));
    let (destination, incomplete) =
        tokio::join!(measure(Some(dirs.destination)), measure(incomplete));
    DownloadStorage { destination, incomplete }
}

pub(super) async fn legacy(client: &SharableTransClient) -> DownloadStorage {
    let session = async {
        let reply = client.session_get().await.map_err(super::legacy_error).ok()?;
        if !reply.is_ok() {
            return None;
        }
        let args = reply.arguments;
        Some(Directories {
            destination: args.download_dir,
            incomplete: args.incomplete_dir.filter(|_| args.incomplete_dir_enabled),
        })
    };
    read(session, |path| async move {
        let reply = client.free_space(path).await.map_err(super::legacy_error).ok()?;
        if !reply.is_ok() {
            return None;
        }
        space(reply.arguments.size_bytes, reply.arguments.total_size)
    })
    .await
}

pub(super) async fn json_rpc(client: &JsonRpcAdapter) -> DownloadStorage {
    let session = async {
        let fields = ["download_dir", "incomplete_dir_enabled", "incomplete_dir"];
        let args = client.call("session_get", json!({"fields": fields})).await.ok()?;
        Some(Directories {
            destination: args["download_dir"].as_str()?.to_owned(),
            incomplete: args["incomplete_dir"]
                .as_str()
                .filter(|_| args["incomplete_dir_enabled"] == true)
                .map(str::to_owned),
        })
    };
    read(session, |path| async move {
        let reply = client.call("free_space", json!({"path": path})).await.ok()?;
        space(reply["size_bytes"].as_i64()?, reply["total_size"].as_i64())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DownloadControl, TransmissionRpcAdapter, tests::rpc_server_with};
    use serde_json::Value;

    #[tokio::test]
    async fn legacy_reads_staging_and_handles_older_daemons_without_capacity() {
        let (endpoint, server) = rpc_server_with(3, |body| {
            let request: Value = serde_json::from_str(body).unwrap();
            let arguments = match request["method"].as_str().unwrap() {
                "session-get" => json!({
                    "blocklist-enabled":false, "encryption":"preferred", "peer-port":1234,
                    "rpc-version":15, "rpc-version-minimum":1, "version":"3.00",
                    "download-dir":"/data", "incomplete-dir-enabled":true, "incomplete-dir":"/partial"
                }),
                "free-space" => match request["arguments"]["path"].as_str().unwrap() {
                    "/data" => json!({"path":"/data", "size-bytes": 5_000_000_000_u64}),
                    "/partial" => {
                        json!({"path":"/partial","size-bytes":0,"total_size": 80_000_000_000_u64})
                    }
                    path => panic!("unexpected path {path}"),
                },
                _ => panic!("unexpected method"),
            };
            json!({"result":"success", "arguments":arguments}).to_string()
        });
        let adapter = TransmissionRpcAdapter::new(&endpoint, None).unwrap();
        let storage = adapter.storage().await;
        let requests = server.join().unwrap();
        assert!(
            requests[1..].iter().all(|s| s.contains("x-transmission-session-id: test-session"))
        );
        assert_eq!(
            storage.destination,
            StatusReading::Available(StorageSpace { free_bytes: 5_000_000_000, total_bytes: None })
        );
        assert_eq!(
            storage.incomplete,
            StatusReading::Available(StorageSpace {
                free_bytes: 0,
                total_bytes: Some(80_000_000_000)
            })
        );
    }

    #[tokio::test]
    async fn json_rpc_keeps_valid_readings_on_partial_failure() {
        let (endpoint, server) = rpc_server_with(3, |body| {
            let request: Value = serde_json::from_str(body).unwrap();
            let result = match request["method"].as_str().unwrap() {
                "session_get" => {
                    assert_eq!(request["params"]["fields"], json!(["download_dir", "incomplete_dir_enabled", "incomplete_dir"]));
                    json!({"download_dir":"/data", "incomplete_dir_enabled":true, "incomplete_dir":"/partial"})
                }
                "free_space" => match request["params"]["path"].as_str().unwrap() {
                    "/data" => json!({"path":"/data","size_bytes":10,"total_size":500}),
                    "/partial" => return json!({"jsonrpc":"2.0","id":1,"error":{"code":-1,"message":"private /partial"}}).to_string(),
                    path => panic!("unexpected path {path}"),
                },
                _ => panic!("unexpected method"),
            };
            json!({"jsonrpc":"2.0","id":1,"result":result}).to_string()
        });
        let storage = JsonRpcAdapter::new(&endpoint, None).unwrap().storage().await;
        server.join().unwrap();
        assert_eq!(
            storage.destination,
            StatusReading::Available(StorageSpace { free_bytes: 10, total_bytes: Some(500) })
        );
        assert_eq!(storage.incomplete, StatusReading::Unavailable);
    }

    #[tokio::test]
    async fn skips_disabled_or_duplicate_directories_and_rejects_negative_space() {
        for (enabled, path) in [(false, "/partial"), (true, "/data/")] {
            let (endpoint, server) = rpc_server_with(2, move |body| {
                let request: Value = serde_json::from_str(body).unwrap();
                let result = if request["method"] == "session_get" {
                    json!({"download_dir":"/data","incomplete_dir_enabled":enabled,"incomplete_dir":path})
                } else {
                    assert_eq!(request["params"]["path"], "/data");
                    json!({"size_bytes":-1,"total_size":-1})
                };
                json!({"jsonrpc":"2.0","id":1,"result":result}).to_string()
            });
            let storage = JsonRpcAdapter::new(&endpoint, None).unwrap().storage().await;
            server.join().unwrap();
            assert_eq!(storage.destination, StatusReading::Unavailable);
            assert_eq!(storage.incomplete, StatusReading::Omitted);
        }
    }

    #[tokio::test]
    async fn keeps_the_other_directory_when_one_probe_times_out() {
        let session = async {
            Some(Directories { destination: "/data".into(), incomplete: Some("/partial".into()) })
        };
        let report = read(session, |path| async move {
            if path == "/data" { std::future::pending().await } else { space(512, None) }
        })
        .await;
        assert_eq!(report.destination, StatusReading::Unavailable);
        assert_eq!(
            report.incomplete,
            StatusReading::Available(StorageSpace { free_bytes: 512, total_bytes: None })
        );
    }

    #[tokio::test]
    async fn failed_discovery_does_not_probe_an_arbitrary_path() {
        let report = read(async { None }, |_| async { panic!("unexpected lookup") }).await;
        assert_eq!(report.destination, StatusReading::Unavailable);
        assert_eq!(report.incomplete, StatusReading::Omitted);
    }

    #[test]
    fn inconsistent_totals_do_not_discard_valid_free_space() {
        for total in [-1, 0, 9] {
            assert_eq!(
                space(10, Some(total)),
                Some(StorageSpace { free_bytes: 10, total_bytes: None })
            );
        }
    }
}
