//! Native DLNA process boundary exercised without a router.
#![cfg(feature = "dlna")]

use routerbot_adapter_keenetic::KeeneticLocalAdapter;
use routerbot_app::{AppError, Capability, MediaIndexControl};
use std::path::Path;

fn fixture(name: &str) -> KeeneticLocalAdapter {
    KeeneticLocalAdapter::new(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name),
    )
}

#[tokio::test]
async fn requests_only_the_native_incremental_scan() {
    let adapter = fixture("ndmc");
    assert!(!adapter.restarts_server());
    assert!(adapter.rescan().await.unwrap().triggered);
}

#[tokio::test]
async fn redacts_cli_failure_details() {
    for name in ["ndmc-failure", "ndmc-error"] {
        let error = fixture(name).rescan().await.unwrap_err();
        assert!(matches!(
            error,
            AppError::CapabilityFailed { capability: Capability::MediaIndex, .. }
        ));
        assert!(!error.to_string().contains("rejected"));
    }
}
