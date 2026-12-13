//! Integration coverage for the local `ndmc` process boundary.

#![cfg(feature = "device")]

use std::time::Duration;

use routerbot_adapter_keenetic::KeeneticLocalAdapter;
use routerbot_app::DeviceControl;

#[tokio::test]
async fn invokes_ndmc_and_parses_uptime() {
    let executable = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ndmc");

    let uptime = KeeneticLocalAdapter::new(executable).uptime().await.unwrap();
    assert_eq!(uptime, Some(Duration::from_secs(42)));
}

#[tokio::test]
async fn reports_ndmc_failure() {
    let executable = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ndmc-failure");

    let error = KeeneticLocalAdapter::new(executable).uptime().await.unwrap_err();
    assert!(error.to_string().contains("rejected"));
}
