//! Exercise Telegram picker buttons through the real authorization and command service.
use routerbot_app::{AuthzService, BoxFuture, CapabilityRegistry, DownloadControl};
use routerbot_core::{DownloadState, DownloadStatus, Permission, TorrentSource};

use super::*;

#[derive(Clone, Default)]
pub(super) struct MockDownloads {
    current: Arc<Mutex<Vec<DownloadStatus>>>,
    stopped: Arc<Mutex<Vec<DownloadId>>>,
    removed: Arc<Mutex<Vec<(DownloadId, bool)>>>,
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

    fn remove(&self, id: DownloadId, delete_data: bool) -> BoxFuture<'_, Result<(), AppError>> {
        Box::pin(async move {
            self.removed.lock().unwrap().push((id, delete_data));
            Ok(())
        })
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

#[tokio::test]
async fn removal_picker_includes_completed_rows_and_rechecks_the_selected_hash() {
    let mock = MockDownloads::default();
    let service = mock.service(&[Permission::ListDownloads, Permission::RemoveDownload]);
    let rows: Vec<_> = (1..=6).map(|n| row(n, DownloadState::Completed)).collect();
    let owner = u64::MAX;
    let policy = TelegramAccessPolicy::new([1], []);
    let first = View::remove_picker(owner, 0, true).render(&rows);
    let next = button(&first.keyboard, "Next");
    let Callback::Downloads(view) =
        checked_callback(&policy, 1, owner, &next, Some(&first.keyboard)).unwrap()
    else {
        panic!("expected page")
    };
    let page = view.render(&rows);
    let data = button(&page.keyboard, "Remove 6");
    assert_eq!(checked_callback(&policy, 1, 7, &data, Some(&page.keyboard)), Err(ACCESS_DENIED));
    let Callback::Remove(id, true) =
        checked_callback(&policy, 1, owner, &data, Some(&page.keyboard)).unwrap()
    else {
        panic!("expected default deletion")
    };
    assert_eq!(rows[5].id(), &id);
    assert!(removal::prompt(&service, &id, true).await.unwrap().is_none());
    *mock.current.lock().unwrap() = rows.into_iter().rev().collect();
    let (text, kb) = removal::prompt(&service, &id, true).await.unwrap().unwrap();
    assert!(text.contains(id.as_str()) && text.contains("Same name"));
    assert!(
        has_button(&kb, CONFIRM_CALLBACK)
            && has_button(&kb, KEEP_CALLBACK)
            && has_button(&kb, CANCEL_CALLBACK)
    );
    mock.current.lock().unwrap().remove(0);
    let result = removal::execute_confirmed(
        &service,
        BotCommand::RemoveDownload { id, delete_data: true },
        false,
    )
    .await
    .unwrap();
    assert_eq!(result, removal::STALE);
    assert_eq!(mock.removed.lock().unwrap().as_slice(), []);
}

#[tokio::test]
async fn removal_confirmation_preserves_the_requested_file_choice() {
    for (default_delete, keep_files) in [(true, false), (true, true), (false, true)] {
        let mock = MockDownloads::default();
        let service = mock.service(&[Permission::ListDownloads, Permission::RemoveDownload]);
        let item = row(1, DownloadState::Downloading);
        let id = item.id().clone();
        mock.current.lock().unwrap().push(item);
        let (_, keyboard) = removal::prompt(&service, &id, default_delete).await.unwrap().unwrap();
        assert_eq!(has_button(&keyboard, CONFIRM_CALLBACK), default_delete);
        assert!(has_button(&keyboard, KEEP_CALLBACK));
        let mut store = ConfirmationStore::default();
        let key = ConfirmationKey { chat_id: 1, message_id: 2 };
        let now = Instant::now();
        let command = BotCommand::RemoveDownload { id: id.clone(), delete_data: default_delete };
        store.insert(key, 42, command.clone(), now);
        assert_eq!(store.resolve(key, 7, true, now), ConfirmationResolution::Forbidden);
        assert_eq!(store.resolve(key, 42, false, now), ConfirmationResolution::Canceled);
        assert_eq!(store.resolve(key, 42, true, now), ConfirmationResolution::Missing);
        assert_eq!(mock.removed.lock().unwrap().as_slice(), []);
        store.insert(key, 42, command, now);
        let ConfirmationResolution::Confirmed(command) = store.resolve(key, 42, true, now) else {
            panic!("expected confirmation")
        };
        removal::execute_confirmed(&service, command, keep_files).await.unwrap();
        assert_eq!(mock.removed.lock().unwrap().as_slice(), [(id, default_delete && !keep_files)]);
        assert_eq!(store.resolve(key, 42, true, now), ConfirmationResolution::Missing);
    }
}

#[tokio::test]
async fn completed_card_and_removal_follow_the_largest_hash() {
    let mock = MockDownloads::default();
    let service = mock.service(&[Permission::ListDownloads, Permission::RemoveDownload]);
    let policy = TelegramAccessPolicy::new([1], []);
    let rows = [
        row(1, DownloadState::Completed),
        row(2, DownloadState::Completed).with_size_bytes(Some(3 << 29)),
    ];
    let view = View::parse("downloads:Completed:0").unwrap();
    let list = view.render(&rows);
    let select = button(&list.keyboard, "1");
    let Callback::Details(origin, id) =
        checked_callback(&policy, 1, 42, &select, Some(&list.keyboard)).unwrap()
    else {
        panic!("expected details")
    };
    assert_eq!(&id, rows[1].id());
    let card = origin.details(&rows, &id, 42, &service);
    assert!(card.text.contains("1.5 GiB"));
    let remove = button(&card.keyboard, "Remove");
    assert_eq!(
        checked_callback(&policy, 1, 42, &remove, Some(&card.keyboard)),
        Ok(Callback::Remove(id, true))
    );
    assert_eq!(View::parse(&button(&card.keyboard, "Back")), Some(view));
    assert!(view.details(&rows, rows[0].id(), 42, &service).text.contains("Size unavailable"));
}

#[tokio::test]
async fn browser_actions_follow_the_selected_hash_and_preserve_navigation() {
    let mock = MockDownloads::default();
    let service = mock.service(&[
        Permission::ListDownloads,
        Permission::StopDownload,
        Permission::RemoveDownload,
    ]);
    let policy = TelegramAccessPolicy::new([1], []);
    let mut rows: Vec<_> = (1..=6).map(|n| row(n, DownloadState::Seeding)).collect();
    let view = View::parse("downloads:Active:1").unwrap();
    let list = view.render(&rows);
    let select = button(&list.keyboard, "6");
    let owner = u64::MAX;
    let Callback::Details(origin, id) =
        checked_callback(&policy, 1, owner, &select, Some(&list.keyboard)).unwrap()
    else {
        panic!("expected details")
    };
    assert_eq!(origin, view);
    assert_eq!(&id, rows[5].id());
    rows.reverse();
    let details = origin.details(&rows, &id, owner, &service);
    assert!(details.text.contains(id.as_str()));
    let back = return_keyboard(Some(&details.keyboard));
    assert_eq!(View::parse(&button(&back, "Back")), Some(view));
    for (label, action) in
        [("Stop", Callback::Stop(id.clone())), ("Remove", Callback::Remove(id.clone(), true))]
    {
        let data = button(&details.keyboard, label);
        assert_eq!(checked_callback(&policy, 1, owner, &data, Some(&details.keyboard)), Ok(action));
        assert_eq!(
            checked_callback(&policy, 1, 7, &data, Some(&details.keyboard)),
            Err(ACCESS_DENIED)
        );
        assert!(checked_callback(&policy, 1, owner, &data, Some(&back)).is_err());
    }
    rows[0] = row(6, DownloadState::Completed);
    let completed = origin.details(&rows, &id, owner, &service);
    assert!(!has_button(&completed.keyboard, &button(&details.keyboard, "Stop")));
    assert!(has_button(&completed.keyboard, &button(&details.keyboard, "Remove")));
    *mock.current.lock().unwrap() = rows;
    let (_, prompt) = removal::prompt(&service, &id, true).await.unwrap().unwrap();
    for choice in [CONFIRM_CALLBACK, KEEP_CALLBACK, CANCEL_CALLBACK] {
        assert!(has_button(&prompt, choice));
    }
    assert!(mock.removed.lock().unwrap().is_empty());
}

#[test]
fn missing_and_read_only_details_only_offer_navigation() {
    let mock = MockDownloads::default();
    let view = View::default();
    let rows = [row(1, DownloadState::Downloading)];
    let id = rows[0].id();
    let restricted = mock.service(&[Permission::ListDownloads]);
    let read_only = view.details(&rows, id, 42, &restricted);
    let missing = view.details(&[], id, 42, &mock.service(PERMISSIONS));
    assert!(missing.text.contains("no longer available"));
    for page in [read_only, missing] {
        assert_eq!(page.keyboard, return_keyboard(Some(&page.keyboard)));
        assert_eq!(View::parse(&button(&page.keyboard, "Back")), Some(view));
    }
}
