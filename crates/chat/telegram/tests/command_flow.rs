//! Integration coverage for Telegram command normalization and application routing.

use routerbot_app::{
    AppError, AuthzService, BoxFuture, CapabilityRegistry, CommandResponse, CommandService,
    DownloadControl, DownloadStorage, StatusReading, StorageSpace,
};
use routerbot_chat_telegram::{TelegramCommand, format_command_response};
use routerbot_core::{DownloadId, Permission, TorrentSource};

struct MockDownloads;

impl DownloadControl for MockDownloads {
    fn add(&self, _source: TorrentSource) -> BoxFuture<'_, Result<DownloadId, AppError>> {
        Box::pin(async {
            DownloadId::new("hash-123").map_err(|error| AppError::CapabilityFailed {
                capability: routerbot_app::Capability::Downloads,
                message: error.to_string(),
            })
        })
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<routerbot_core::DownloadStatus>, AppError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn storage(&self) -> BoxFuture<'_, DownloadStorage> {
        Box::pin(async {
            DownloadStorage {
                destination: StatusReading::Available(StorageSpace {
                    free_bytes: 5 << 30,
                    total_bytes: Some(50 << 30),
                }),
                incomplete: StatusReading::Unavailable,
            }
        })
    }

    fn stop(&self, _id: DownloadId) -> BoxFuture<'_, Result<(), AppError>> {
        Box::pin(async { Ok(()) })
    }

    fn remove(&self, _id: DownloadId, _delete_data: bool) -> BoxFuture<'_, Result<(), AppError>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn parsed_telegram_command_runs_through_application_service() {
    let service = CommandService::new(
        CapabilityRegistry::new().with_downloads(MockDownloads),
        AuthzService::allow_permissions([Permission::AddTorrent]),
    );
    let telegram_command =
        TelegramCommand::parse("/add magnet:?xt=urn:btih:example", Some("routerbot"))
            .expect("command should parse")
            .expect("input should contain a command");

    let response = service
        .execute(telegram_command.into_bot_command().expect("command should normalize"))
        .await
        .expect("command should execute");

    assert_eq!(
        response,
        CommandResponse::TorrentAdded(DownloadId::new("hash-123").expect("valid ID"))
    );
    assert_eq!(format_command_response(&response), "Torrent added: hash-123");
}

#[tokio::test]
async fn listing_requires_only_read_permission() {
    let service = CommandService::new(
        CapabilityRegistry::new().with_downloads(MockDownloads),
        AuthzService::allow_permissions([Permission::ListDownloads]),
    );
    let command = TelegramCommand::parse("/downloads", None).unwrap().unwrap();
    let response = service.execute(command.into_bot_command().unwrap()).await.unwrap();
    assert_eq!(format_command_response(&response), "No downloads.");
}

#[tokio::test]
async fn bare_stop_only_lists_and_explicit_stop_keeps_the_id() {
    let registry = CapabilityRegistry::new().with_downloads(MockDownloads);
    let service = CommandService::new(
        registry,
        AuthzService::allow_permissions([Permission::ListDownloads, Permission::StopDownload]),
    );
    let picker = TelegramCommand::parse("/stop", None).unwrap().unwrap();
    assert_eq!(picker, TelegramCommand::SelectStop);
    assert_eq!(
        service.execute(picker.into_bot_command().unwrap()).await.unwrap(),
        CommandResponse::Downloads(vec![])
    );
    let direct = TelegramCommand::parse("/stop hash-123", None).unwrap().unwrap();
    assert_eq!(
        service.execute(direct.into_bot_command().unwrap()).await.unwrap(),
        CommandResponse::DownloadStopped(DownloadId::new("hash-123").unwrap())
    );
}

#[tokio::test]
async fn help_and_status_reflect_the_configured_download_permissions() {
    let service = CommandService::new(
        CapabilityRegistry::new().with_downloads(MockDownloads),
        AuthzService::allow_permissions([
            Permission::ViewHelp,
            Permission::ViewStatus,
            Permission::ListDownloads,
            Permission::StopDownload,
            Permission::RebootDevice,
        ]),
    );
    for input in ["/start", "/help", "/status"] {
        let parsed = TelegramCommand::parse(input, None).unwrap().unwrap();
        assert_eq!(parsed == TelegramCommand::Start, input == "/start");
        let result = service.execute(parsed.into_bot_command().unwrap()).await.unwrap();
        let text = format_command_response(&result);
        if input == "/status" {
            assert_eq!(
                text,
                concat!(
                    "Routerbot is running.\n\n📦 Downloads · 0",
                    "\n\n💾 Download storage\n5.0 GiB free of 50.0 GiB",
                    "\n█████████░ 90.0% used\n⚠️ Low disk space",
                    "\n\n💾 Incomplete downloads unavailable."
                )
            );
        } else {
            assert!(text.contains("/downloads"));
            assert!(text.contains("/stop [download-id]"));
            for hidden in ["/reboot", "/rescan", "/add", "/remove"] {
                assert!(!text.contains(hidden));
            }
        }
    }
}

#[tokio::test]
async fn pasted_magnets_and_add_share_the_authorized_command_path() {
    let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Test";
    let direct = TelegramCommand::parse(magnet, None).unwrap().unwrap().into_bot_command().unwrap();
    let explicit = TelegramCommand::parse(&format!("/add {magnet}"), None)
        .unwrap()
        .unwrap()
        .into_bot_command()
        .unwrap();
    assert_eq!(direct, explicit);
    assert!(
        TelegramCommand::parse("magnet:?dn=missing", None)
            .unwrap()
            .unwrap()
            .into_bot_command()
            .is_err()
    );
    assert!(TelegramCommand::parse("https://example.org", None).unwrap().is_none());
    let registry = CapabilityRegistry::new().with_downloads(MockDownloads);
    let forbidden = CommandService::new(registry.clone(), AuthzService::deny_all());
    assert!(matches!(forbidden.execute(direct).await, Err(AppError::Unauthorized { .. })));
    let allowed =
        CommandService::new(registry, AuthzService::allow_permissions([Permission::AddTorrent]));
    assert!(matches!(allowed.execute(explicit).await.unwrap(), CommandResponse::TorrentAdded(_)));
}
