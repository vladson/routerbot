//! Exercise Telegram picker buttons through the real authorization and command service.
use routerbot_app::{AuthzService, BoxFuture, CapabilityRegistry, DownloadControl};
use routerbot_core::{DownloadState, DownloadStatus, Permission, TorrentSource};

use super::*;

#[derive(Clone, Default)]
struct MockDownloads {
    current: Arc<Mutex<Vec<DownloadStatus>>>,
    stopped: Arc<Mutex<Vec<DownloadId>>>,
}

impl DownloadControl for MockDownloads {
    fn add(&self, _: TorrentSource) -> BoxFuture<'_, Result<DownloadId, AppError>> {
        panic!("picker must never add a torrent")
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<DownloadStatus>, AppError>> {
        Box::pin(async { Ok(self.current.lock().unwrap().clone()) })
    }

    fn stop(&self, id: DownloadId) -> BoxFuture<'_, Result<(), AppError>> {
        Box::pin(async move {
            self.stopped.lock().unwrap().push(id);
            Ok(())
        })
    }

    fn remove(&self, _: DownloadId, _: bool) -> BoxFuture<'_, Result<(), AppError>> {
        panic!("picker must never remove a torrent")
    }
}

impl MockDownloads {
    fn service(&self, permissions: &[Permission]) -> CommandService {
        CommandService::new(
            CapabilityRegistry::new().with_downloads(self.clone()),
            AuthzService::allow_permissions(permissions.iter().copied()),
        )
    }
}

fn row(n: usize, state: DownloadState) -> DownloadStatus {
    DownloadStatus::new(
        DownloadId::new(format!("{n:08x}{}", "a".repeat(32))).unwrap(),
        "Same name",
        state,
        100,
        Some(0),
        Some(0),
    )
    .unwrap()
}

fn button(keyboard: &InlineKeyboardMarkup, label: &str) -> String {
    let button =
        keyboard.inline_keyboard.iter().flatten().find(|b| b.text.contains(label)).unwrap();
    let InlineKeyboardButtonKind::CallbackData(data) = &button.kind else {
        panic!("expected callback")
    };
    assert!(data.len() <= 64);
    data.clone()
}

const PERMISSIONS: &[Permission] = &[Permission::ListDownloads, Permission::StopDownload];

#[tokio::test]
async fn selection_targets_the_original_hash_after_reordering() {
    let mock = MockDownloads::default();
    let service = mock.service(PERMISSIONS);
    let mut rows: Vec<_> = (1..=6).map(|n| row(n, DownloadState::Seeding)).collect();
    let owner = u64::MAX;
    let policy = TelegramAccessPolicy::new([1], []);
    let first = View::stop_picker(owner, 0).render(&rows);
    let next = button(&first.keyboard, "Next");
    let Callback::Downloads(view) = parse_callback(&policy, 1, owner, &next).unwrap() else {
        panic!("expected page")
    };
    let page = view.render(&rows);
    let data = button(&page.keyboard, "Stop 6");
    assert!(has_button(&page.keyboard, &data));
    assert!(!has_button(&first.keyboard, &data));
    assert_eq!(parse_callback(&policy, 1, 7, &data), Err(ACCESS_DENIED));
    assert_eq!(parse_callback(&policy, 1, 7, &next), Err(ACCESS_DENIED));
    let Callback::Stop(id) = parse_callback(&policy, 1, owner, &data).unwrap() else {
        panic!("expected stop")
    };
    let expected = rows[5].id().clone();
    rows.reverse();
    *mock.current.lock().unwrap() = rows;
    assert_eq!(stop_selected(&service, id).await.unwrap(), "Stopped Same name");
    assert_eq!(*mock.stopped.lock().unwrap(), [expected]);
}

#[tokio::test]
async fn missing_inactive_and_unauthorized_selections_never_stop_anything() {
    let mock = MockDownloads::default();
    let service = mock.service(PERMISSIONS);
    let download = row(1, DownloadState::Downloading);
    let page = View::stop_picker(42, 0).render(&[download]);
    let data = button(&page.keyboard, "Stop 1");
    let policy = TelegramAccessPolicy::new([], [42]);
    let Callback::Stop(id) = parse_callback(&policy, 1, 42, &data).unwrap() else {
        panic!("expected stop")
    };
    for rows in
        [vec![], vec![row(2, DownloadState::Downloading)], vec![row(1, DownloadState::Completed)]]
    {
        *mock.current.lock().unwrap() = rows;
        assert!(stop_selected(&service, id.clone()).await.unwrap().contains("no longer active"));
    }
    *mock.current.lock().unwrap() = vec![row(1, DownloadState::Downloading)];
    for permission in [Permission::StopDownload, Permission::ListDownloads] {
        assert!(matches!(
            stop_selected(&mock.service(&[permission]), id.clone()).await,
            Err(AppError::Unauthorized { .. })
        ));
    }
    assert_eq!(mock.stopped.lock().unwrap().as_slice(), []);
}

#[test]
fn empty_picker_and_explicit_id_are_supported() {
    for rows in [vec![], vec![row(1, DownloadState::Stopped), row(2, DownloadState::Completed)]] {
        let page = View::stop_picker(42, 0).render(&rows);
        assert_eq!(page.text, "No active downloads to stop.");
        assert_eq!(page.keyboard.inline_keyboard.iter().flatten().count(), 1);
        assert!(button(&page.keyboard, "Refresh").starts_with("picker:"));
    }
    let explicit = TelegramCommand::parse("/stop abc", None).unwrap().unwrap();
    assert_eq!(
        explicit.into_bot_command().unwrap(),
        BotCommand::StopDownload { id: DownloadId::new("abc").unwrap() }
    );
}
