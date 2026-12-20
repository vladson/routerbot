//! Command execution service.

use std::{collections::HashMap, time::Duration};

use routerbot_core::{
    BotCommand, DownloadId, DownloadState, DownloadStatus, MediaRescanResult, Permission,
};

use crate::{AppError, AuthzService, CapabilityRegistry};

/// A single part of a status report. Backend errors stay out of chat responses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum StatusReading<T> {
    /// No reading is configured, supported or permitted.
    #[default]
    Omitted,
    /// A configured adapter could not supply its reading.
    Unavailable,
    /// The latest value from the adapter.
    Available(T),
}

/// Space available to the download daemon for one directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageSpace {
    /// Bytes available to the daemon.
    pub free_bytes: u64,
    /// Filesystem capacity if the daemon reports a usable total.
    pub total_bytes: Option<u64>,
}

/// Independent storage readings without exposing filesystem paths.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DownloadStorage {
    /// Default destination for completed downloads.
    pub destination: StatusReading<StorageSpace>,
    /// Separate working directory, if enabled and distinct.
    pub incomplete: StatusReading<StorageSpace>,
}

/// Result of executing a normalized command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandResponse {
    /// Commands supported by the current registry and permissions.
    Help {
        /// Allowed operations with a configured implementation.
        available: Vec<Permission>,
    },
    /// High-level status was requested.
    ///
    /// Callers matching older status responses should include `storage` or
    /// use `..` to ignore fields they do not display.
    Status {
        /// Uptime reported by the configured device, when available.
        device_uptime: StatusReading<Duration>,
        /// Counts by state, without torrent names or identifiers.
        downloads: StatusReading<HashMap<DownloadState, usize>>,
        /// Available download space, gated by download listing access.
        storage: DownloadStorage,
    },
    /// Current downloads.
    Downloads(Vec<DownloadStatus>),
    /// A torrent was added.
    TorrentAdded(DownloadId),
    /// A download was stopped.
    DownloadStopped(DownloadId),
    /// A download was removed.
    DownloadRemoved {
        /// Removed download identifier.
        id: DownloadId,
        /// Whether local downloaded data was deleted.
        data_deleted: bool,
    },
    /// Media indexing result.
    MediaRescan(MediaRescanResult),
    /// Device reboot was started.
    DeviceRebootStarted,
}

/// Executes normalized commands through authorization and capability routing.
#[derive(Clone)]
pub struct CommandService {
    registry: CapabilityRegistry,
    authz: AuthzService,
}

impl CommandService {
    /// Creates a command service.
    #[must_use]
    pub const fn new(registry: CapabilityRegistry, authz: AuthzService) -> Self {
        Self { registry, authz }
    }

    /// Checks whether a normalized command is authorized without executing it.
    ///
    /// This is useful at interaction boundaries that must obtain confirmation
    /// before executing dangerous commands. Execution always performs the same
    /// authorization check again.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Unauthorized`] when authorization denies the command.
    pub fn authorize(&self, command: &BotCommand) -> Result<(), AppError> {
        self.authz.authorize(command)
    }

    /// Checks permissions before a chat adapter fetches an attachment or displays a picker.
    /// Command execution still authorizes the final command independently.
    #[must_use]
    pub fn permits(&self, permission: Permission) -> bool {
        self.authz.grants(permission)
    }

    /// Whether to warn the caller about playback interruption before rescanning.
    #[must_use]
    pub fn rescan_restarts_server(&self) -> bool {
        self.registry.media_index().is_ok_and(|index| index.restarts_server())
    }

    /// Returns configured operations granted to the caller without executing a command.
    /// Rendering a menu does not require permission to execute Help.
    #[must_use]
    pub fn available_permissions(&self) -> Vec<Permission> {
        let mut available = vec![Permission::ViewHelp, Permission::ViewStatus];
        if self.registry.downloads().is_ok() {
            available.extend([
                Permission::ListDownloads,
                Permission::AddTorrent,
                Permission::StopDownload,
            ]);
            if self.authz.grants(Permission::ListDownloads) {
                available.push(Permission::RemoveDownload);
            }
        }
        if self.registry.media_index().is_ok() {
            available.push(Permission::RescanMedia);
        }
        if self.registry.device().is_ok() {
            available.push(Permission::RebootDevice);
        }
        available.retain(|permission| self.authz.grants(*permission));
        available
    }

    async fn status(&self) -> CommandResponse {
        let device_uptime = match self.registry.optional_device() {
            Some(device) => match device.uptime().await {
                Ok(Some(uptime)) => StatusReading::Available(uptime),
                Ok(None) => StatusReading::Omitted,
                Err(_) => StatusReading::Unavailable,
            },
            None => StatusReading::Omitted,
        };
        let (downloads, storage) = if self.authz.is_allowed(&BotCommand::ListDownloads)
            && let Ok(adapter) = self.registry.downloads()
        {
            let counts = match adapter.list().await {
                Ok(rows) => {
                    let mut counts = HashMap::new();
                    for row in rows {
                        *counts.entry(row.state()).or_default() += 1;
                    }
                    StatusReading::Available(counts)
                }
                Err(_) => StatusReading::Unavailable,
            };
            (counts, adapter.storage().await)
        } else {
            (StatusReading::Omitted, DownloadStorage::default())
        };
        CommandResponse::Status { device_uptime, downloads, storage }
    }

    /// Executes a normalized command.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Unauthorized`] when authorization denies the command.
    /// Returns [`AppError::MissingCapability`] when a required capability is not
    /// configured. Returns [`AppError::CapabilityFailed`] when a configured
    /// capability reports a failure.
    pub async fn execute(&self, command: BotCommand) -> Result<CommandResponse, AppError> {
        self.authorize(&command)?;

        match command {
            BotCommand::Help => {
                Ok(CommandResponse::Help { available: self.available_permissions() })
            }
            BotCommand::ShowStatus => Ok(self.status().await),
            BotCommand::ListDownloads => {
                let downloads = self.registry.downloads()?.list().await?;
                Ok(CommandResponse::Downloads(downloads))
            }
            BotCommand::AddTorrent { source } => {
                let id = self.registry.downloads()?.add(source).await?;
                Ok(CommandResponse::TorrentAdded(id))
            }
            BotCommand::StopDownload { id } => {
                self.registry.downloads()?.stop(id.clone()).await?;
                Ok(CommandResponse::DownloadStopped(id))
            }
            BotCommand::RemoveDownload { id, delete_data } => {
                self.registry.downloads()?.remove(id.clone(), delete_data).await?;
                Ok(CommandResponse::DownloadRemoved { id, data_deleted: delete_data })
            }
            BotCommand::RescanMedia => {
                let result = self.registry.media_index()?.rescan().await?;
                Ok(CommandResponse::MediaRescan(result))
            }
            BotCommand::RebootDevice => {
                self.registry.device()?.reboot().await?;
                Ok(CommandResponse::DeviceRebootStarted)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        future::Future,
        pin::Pin,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        task::{Context, Poll, Waker},
    };

    use routerbot_core::{
        DownloadState, Permission, TorrentSource, WorkloadKind, WorkloadStatus, WorkloadTarget,
    };

    use super::*;
    use crate::{
        BoxFuture, Capability, DeviceControl, DownloadControl, MediaIndexControl, WorkloadControl,
    };

    fn block_on<F: Future>(future: F) -> F::Output {
        let waker = Waker::noop();
        let mut context = Context::from_waker(waker);
        let mut future = Pin::from(Box::new(future));

        loop {
            match Future::poll(future.as_mut(), &mut context) {
                Poll::Ready(output) => return output,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }

    fn sample_download_id() -> DownloadId {
        DownloadId::new("download-1").expect("download id should be valid")
    }

    fn sample_download_status() -> DownloadStatus {
        DownloadStatus::new(
            sample_download_id(),
            "Ubuntu ISO",
            DownloadState::Downloading,
            50,
            Some(1024),
            None,
        )
        .expect("download status should be valid")
    }

    #[derive(Default)]
    struct MockDownloads {
        list_called: Arc<AtomicBool>,
        fail_list: bool,
        storage_called: Arc<AtomicBool>,
        storage: DownloadStorage,
        stop_called: Arc<AtomicBool>,
        remove_called: Arc<AtomicBool>,
    }

    impl DownloadControl for MockDownloads {
        fn add(&self, _source: TorrentSource) -> BoxFuture<'_, Result<DownloadId, AppError>> {
            Box::pin(async { Ok(sample_download_id()) })
        }

        fn list(&self) -> BoxFuture<'_, Result<Vec<DownloadStatus>, AppError>> {
            self.list_called.store(true, Ordering::SeqCst);
            Box::pin(async {
                if self.fail_list {
                    return Err(AppError::CapabilityFailed {
                        capability: Capability::Downloads,
                        message: "Internal detail".into(),
                    });
                }
                Ok(vec![sample_download_status(), sample_download_status()])
            })
        }

        fn storage(&self) -> BoxFuture<'_, DownloadStorage> {
            self.storage_called.store(true, Ordering::SeqCst);
            Box::pin(async { self.storage.clone() })
        }

        fn stop(&self, _id: DownloadId) -> BoxFuture<'_, Result<(), AppError>> {
            let stop_called = Arc::clone(&self.stop_called);
            Box::pin(async move {
                stop_called.store(true, Ordering::SeqCst);
                Ok(())
            })
        }

        fn remove(
            &self,
            _id: DownloadId,
            _delete_data: bool,
        ) -> BoxFuture<'_, Result<(), AppError>> {
            let remove_called = Arc::clone(&self.remove_called);
            Box::pin(async move {
                remove_called.store(true, Ordering::SeqCst);
                Ok(())
            })
        }
    }

    struct MockDevice;

    impl DeviceControl for MockDevice {
        fn reboot(&self) -> BoxFuture<'_, Result<(), AppError>> {
            Box::pin(async { Ok(()) })
        }

        fn uptime(&self) -> BoxFuture<'_, Result<Option<std::time::Duration>, AppError>> {
            Box::pin(async { Ok(Some(Duration::from_secs(62_055))) })
        }
    }

    struct MockMediaIndex;

    impl MediaIndexControl for MockMediaIndex {
        fn rescan(&self) -> BoxFuture<'_, Result<MediaRescanResult, AppError>> {
            Box::pin(async { Ok(MediaRescanResult::triggered("rescan started")) })
        }
    }

    struct MockWorkload;

    impl WorkloadControl for MockWorkload {
        fn restart_workload(&self, _target: WorkloadTarget) -> BoxFuture<'_, Result<(), AppError>> {
            Box::pin(async { Ok(()) })
        }

        fn workload_status(
            &self,
            target: WorkloadTarget,
        ) -> BoxFuture<'_, Result<WorkloadStatus, AppError>> {
            Box::pin(async move {
                Ok(WorkloadStatus {
                    target,
                    desired_replicas: Some(1),
                    ready_replicas: Some(1),
                    available: true,
                    message: None,
                })
            })
        }
    }

    fn service_with_all_permissions(registry: CapabilityRegistry) -> CommandService {
        CommandService::new(
            registry,
            AuthzService::allow_permissions([
                Permission::ViewHelp,
                Permission::ViewStatus,
                Permission::ListDownloads,
                Permission::AddTorrent,
                Permission::StopDownload,
                Permission::RemoveDownload,
                Permission::RescanMedia,
                Permission::RebootDevice,
            ]),
        )
    }

    #[test]
    fn authz_denies_by_default() {
        let authz = AuthzService::deny_all();

        assert!(!authz.is_allowed(&BotCommand::Help));
        assert_eq!(
            authz.authorize(&BotCommand::Help),
            Err(AppError::Unauthorized { permission: Permission::ViewHelp })
        );
    }

    #[test]
    fn authz_allows_configured_permissions() {
        let authz = AuthzService::allow_permissions([Permission::ViewHelp]);

        assert!(authz.is_allowed(&BotCommand::Help));
        assert!(!authz.is_allowed(&BotCommand::RebootDevice));
    }

    #[test]
    fn command_service_rejects_denied_command_before_capability_lookup() {
        let service = CommandService::new(CapabilityRegistry::new(), AuthzService::deny_all());

        let result = block_on(service.execute(BotCommand::ListDownloads));

        assert_eq!(result, Err(AppError::Unauthorized { permission: Permission::ListDownloads }));
    }

    #[test]
    fn command_service_returns_missing_capability() {
        let service = service_with_all_permissions(CapabilityRegistry::new());

        let result = block_on(service.execute(BotCommand::ListDownloads));

        assert_eq!(result, Err(AppError::MissingCapability { capability: Capability::Downloads }));
    }

    #[test]
    fn command_service_routes_download_list() {
        let service = service_with_all_permissions(
            CapabilityRegistry::new().with_downloads(MockDownloads::default()),
        );

        let response = block_on(service.execute(BotCommand::ListDownloads))
            .expect("download list should succeed");

        match response {
            CommandResponse::Downloads(downloads) => {
                assert_eq!(downloads.len(), 2);
                assert_eq!(downloads[0].name(), "Ubuntu ISO");
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    #[test]
    fn help_and_restricted_status_do_not_query_downloads() {
        let adapter = MockDownloads::default();
        let called = adapter.list_called.clone();
        let storage_called = adapter.storage_called.clone();
        let registry = CapabilityRegistry::new().with_downloads(adapter);
        let service = CommandService::new(
            registry.clone(),
            AuthzService::allow_permissions([
                Permission::ViewHelp,
                Permission::ViewStatus,
                Permission::StopDownload,
                Permission::RebootDevice,
            ]),
        );
        assert_eq!(
            block_on(service.execute(BotCommand::Help)).unwrap(),
            CommandResponse::Help {
                available: vec![
                    Permission::ViewHelp,
                    Permission::ViewStatus,
                    Permission::StopDownload
                ],
            }
        );
        assert_eq!(
            block_on(service.execute(BotCommand::ShowStatus)).unwrap(),
            CommandResponse::Status {
                device_uptime: StatusReading::Omitted,
                downloads: StatusReading::Omitted,
                storage: DownloadStorage::default(),
            }
        );
        block_on(service_with_all_permissions(registry).execute(BotCommand::Help)).unwrap();
        assert!(!called.load(Ordering::SeqCst));
        assert!(!storage_called.load(Ordering::SeqCst));
    }

    #[test]
    fn status_aggregates_downloads_and_keeps_uptime_on_failure() {
        for fail_list in [false, true] {
            let storage = DownloadStorage {
                destination: if fail_list {
                    StatusReading::Available(StorageSpace { free_bytes: 123, total_bytes: None })
                } else {
                    StatusReading::Unavailable
                },
                ..DownloadStorage::default()
            };
            let registry =
                CapabilityRegistry::new().with_device(MockDevice).with_downloads(MockDownloads {
                    fail_list,
                    storage: storage.clone(),
                    ..MockDownloads::default()
                });
            let service = service_with_all_permissions(registry);
            let response = block_on(service.execute(BotCommand::ShowStatus)).unwrap();
            let downloads = if fail_list {
                StatusReading::Unavailable
            } else {
                StatusReading::Available([(DownloadState::Downloading, 2)].into())
            };
            assert_eq!(
                response,
                CommandResponse::Status {
                    device_uptime: StatusReading::Available(Duration::from_secs(62_055)),
                    downloads,
                    storage,
                }
            );
        }
    }

    #[test]
    fn command_service_reports_device_uptime() {
        let service =
            service_with_all_permissions(CapabilityRegistry::new().with_device(MockDevice));
        let response = block_on(service.execute(BotCommand::ShowStatus)).unwrap();
        assert_eq!(
            response,
            CommandResponse::Status {
                device_uptime: StatusReading::Available(Duration::from_secs(62_055)),
                downloads: StatusReading::Omitted,
                storage: DownloadStorage::default(),
            }
        );
    }

    #[test]
    fn command_service_reports_status_without_device() {
        let service = service_with_all_permissions(CapabilityRegistry::new());
        let response = block_on(service.execute(BotCommand::ShowStatus)).unwrap();
        assert_eq!(
            response,
            CommandResponse::Status {
                device_uptime: StatusReading::Omitted,
                downloads: StatusReading::Omitted,
                storage: DownloadStorage::default(),
            }
        );
    }

    #[test]
    fn command_service_routes_add_torrent() {
        let service = service_with_all_permissions(
            CapabilityRegistry::new().with_downloads(MockDownloads::default()),
        );

        let response = block_on(service.execute(BotCommand::AddTorrent {
            source: TorrentSource::Magnet("magnet:?xt=urn:btih:example".to_owned()),
        }))
        .expect("add torrent should succeed");

        assert_eq!(response, CommandResponse::TorrentAdded(sample_download_id()));
    }

    #[test]
    fn command_service_routes_stop_download() {
        let downloads = MockDownloads::default();
        let stop_called = Arc::clone(&downloads.stop_called);
        let service =
            service_with_all_permissions(CapabilityRegistry::new().with_downloads(downloads));

        let response =
            block_on(service.execute(BotCommand::StopDownload { id: sample_download_id() }))
                .expect("stop download should succeed");

        assert_eq!(response, CommandResponse::DownloadStopped(sample_download_id()));
        assert!(stop_called.load(Ordering::SeqCst));
    }

    #[test]
    fn command_service_routes_remove_download_with_data_deletion() {
        let downloads = MockDownloads::default();
        let remove_called = Arc::clone(&downloads.remove_called);
        let service =
            service_with_all_permissions(CapabilityRegistry::new().with_downloads(downloads));

        let response =
            block_on(service.execute(BotCommand::RemoveDownload {
                id: sample_download_id(),
                delete_data: true,
            }))
            .expect("remove download should succeed");

        assert_eq!(
            response,
            CommandResponse::DownloadRemoved { id: sample_download_id(), data_deleted: true }
        );
        assert!(remove_called.load(Ordering::SeqCst));
    }

    #[test]
    fn command_service_routes_media_rescan() {
        let service = service_with_all_permissions(
            CapabilityRegistry::new().with_media_index(MockMediaIndex),
        );

        let response =
            block_on(service.execute(BotCommand::RescanMedia)).expect("rescan should succeed");

        assert_eq!(
            response,
            CommandResponse::MediaRescan(MediaRescanResult::triggered("rescan started"))
        );
    }

    #[test]
    fn command_service_routes_device_reboot() {
        let service =
            service_with_all_permissions(CapabilityRegistry::new().with_device(MockDevice));

        let response =
            block_on(service.execute(BotCommand::RebootDevice)).expect("reboot should succeed");

        assert_eq!(response, CommandResponse::DeviceRebootStarted);
    }

    #[test]
    fn registry_exposes_workload_capability() {
        let registry = CapabilityRegistry::new().with_workload(MockWorkload);
        let workload = registry.workload().expect("workload should be configured");
        let target =
            WorkloadTarget::new(WorkloadKind::Deployment, Some("media".to_owned()), "minidlna")
                .expect("workload target should be valid");

        let status =
            block_on(workload.workload_status(target)).expect("workload status should succeed");

        assert!(status.available);
        assert_eq!(status.target.name(), "minidlna");
    }
}
