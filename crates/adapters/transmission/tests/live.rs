//! Opt-in, read-only smoke test for an authenticated Transmission 4.1 endpoint.

use routerbot_adapter_transmission::{JsonRpcAdapter, TransmissionCredentials};
use routerbot_app::DownloadControl;

#[tokio::test]
#[ignore = "requires a live Transmission endpoint and credentials"]
async fn list_live_downloads() -> Result<(), Box<dyn std::error::Error>> {
    let endpoint = std::env::var("TRANSMISSION_ENDPOINT")?;
    let credentials = TransmissionCredentials::new(
        std::env::var("TRANSMISSION_USERNAME")?,
        std::env::var("TRANSMISSION_PASSWORD")?,
    );
    let adapter = JsonRpcAdapter::new(&endpoint, Some(credentials))?;
    let downloads = adapter.list().await?;
    println!("Listed {} downloads", downloads.len());
    Ok(())
}
