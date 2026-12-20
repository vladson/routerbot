//! Telegram download browser and active download picker.
use std::{collections::HashMap, fmt::Write as _};

use routerbot_app::CommandService;
use routerbot_core::{DownloadId, DownloadState, DownloadStatus, Permission};
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup};

use crate::format::{format_bytes, truncate_utf16};

const PAGE_SIZE: usize = 5;
pub(super) const STATES: [DownloadState; 7] = [
    DownloadState::Downloading,
    DownloadState::Seeding,
    DownloadState::Queued,
    DownloadState::Error,
    DownloadState::Paused,
    DownloadState::Stopped,
    DownloadState::Completed,
];

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Filter {
    #[default]
    All,
    Active,
    Completed,
    Stop(u64),
    Remove {
        user: u64,
        delete_data: bool,
    },
}

impl Filter {
    const OPTIONS: [Self; 3] = [Self::All, Self::Active, Self::Completed];

    fn label(self) -> &'static str {
        match self {
            Self::All | Self::Remove { .. } => "All",
            Self::Active | Self::Stop(_) => "Active",
            Self::Completed => "Completed",
        }
    }

    fn includes(self, state: DownloadState) -> bool {
        match self {
            Self::All | Self::Remove { .. } => true,
            Self::Active | Self::Stop(_) => is_active(state),
            Self::Completed => state == DownloadState::Completed,
        }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct View {
    filter: Filter,
    page: usize,
}

pub(super) struct Page {
    pub text: String,
    pub keyboard: InlineKeyboardMarkup,
}

pub(super) fn is_active(state: DownloadState) -> bool {
    matches!(state, DownloadState::Downloading | DownloadState::Seeding)
}

pub(super) fn display_name(download: &DownloadStatus) -> String {
    truncate_utf16(download.name().split_whitespace().collect::<Vec<_>>().join(" "), 180)
}

impl View {
    pub fn stop_picker(user: u64, page: usize) -> Self {
        Self { filter: Filter::Stop(user), page }
    }

    pub fn remove_picker(user: u64, page: usize, delete_data: bool) -> Self {
        Self { filter: Filter::Remove { user, delete_data }, page }
    }

    pub fn parse(data: &str) -> Option<Self> {
        Self::parse_location(data.strip_prefix("downloads:")?)
    }

    pub fn parse_item(data: &str) -> Option<(Self, DownloadId)> {
        let (location, id) = data.strip_prefix("item:")?.rsplit_once(':')?;
        Some((Self::parse_location(location)?, DownloadId::new(id).ok()?))
    }

    fn parse_location(location: &str) -> Option<Self> {
        let (label, page) = location.split_once(':')?;
        let filter = Filter::OPTIONS.into_iter().find(|f| f.label() == label)?;
        Some(Self { filter, page: page.parse().ok()? })
    }

    fn button(self, label: &str) -> InlineKeyboardButton {
        let data = match self.filter {
            Filter::Stop(user) => format!("picker:{user:x}:{}", self.page),
            Filter::Remove { user, delete_data } => {
                let kind = if delete_data { "remove-page" } else { "keep-page" };
                format!("{kind}:{user:x}:{}", self.page)
            }
            filter => format!("downloads:{}:{}", filter.label(), self.page),
        };
        InlineKeyboardButton::callback(label, data)
    }

    fn keyboard(self, pages: usize, choices: &[InlineKeyboardButton]) -> InlineKeyboardMarkup {
        let mut keyboard = InlineKeyboardMarkup::default();
        if matches!(self.filter, Filter::Stop(_) | Filter::Remove { .. }) {
            for row in choices.chunks(3) {
                keyboard.inline_keyboard.push(row.to_vec());
            }
        } else {
            if !choices.is_empty() {
                keyboard.inline_keyboard.push(choices.to_vec());
            }
            keyboard.inline_keyboard.push(
                Filter::OPTIONS
                    .into_iter()
                    .map(|filter| {
                        let label = if self.filter == filter {
                            format!("✓ {}", filter.label())
                        } else {
                            filter.label().to_owned()
                        };
                        Self { filter, page: 0 }.button(&label)
                    })
                    .collect(),
            );
        }
        let mut nav = Vec::new();
        if self.page > 0 {
            nav.push(Self { page: self.page - 1, ..self }.button("‹ Prev"));
        }
        nav.push(self.button(&format!("↻ Refresh · {}/{}", self.page + 1, pages)));
        if self.page + 1 < pages {
            nav.push(Self { page: self.page + 1, ..self }.button("Next ›"));
        }
        keyboard.inline_keyboard.push(nav);
        keyboard
    }

    pub fn render(self, downloads: &[DownloadStatus]) -> Page {
        let mut text = match self.filter {
            Filter::Stop(_) => String::from("Choose a download to stop\n"),
            Filter::Remove { delete_data: true, .. } => String::from(
                "Choose a download to remove. You can keep the files at confirmation.\n",
            ),
            Filter::Remove { delete_data: false, .. } => {
                String::from("Choose a download to remove and keep its files.\n")
            }
            _ => format!("📦 Downloads · {}\n", downloads.len()),
        };
        // Count across pages and filters so a torrent keeps its tag when switching views.
        let mut name_counts = HashMap::new();
        for download in downloads {
            *name_counts.entry(display_name(download)).or_insert(0_usize) += 1;
        }
        let mut choices = Vec::new();
        let mut rows = Vec::new();
        let mut counts = Vec::new();
        for state in STATES {
            if matches!(self.filter, Filter::Stop(_)) && !is_active(state) {
                continue;
            }
            let matching = downloads.iter().filter(|d| d.state() == state);
            let count = matching.clone().count();
            if count > 0 {
                counts.push(format!("{count} {}", format_state(state)));
                if self.filter.includes(state) {
                    rows.extend(matching);
                }
            }
        }
        text.push_str(&counts.join(" · "));
        if self.filter == Filter::Completed && !rows.is_empty() {
            // Known sizes descend through zero, then unknowns retain their original order.
            rows.sort_by_key(|row| match row.size_bytes() {
                Some(bytes) => (false, std::cmp::Reverse(bytes)),
                None => (true, std::cmp::Reverse(0)),
            });
            text.push_str("\nCompleted · largest first");
        }
        let pages = rows.len().div_ceil(PAGE_SIZE).max(1);
        let view = Self { page: self.page.min(pages - 1), ..self };
        let start = view.page * PAGE_SIZE;
        if rows.is_empty() && matches!(self.filter, Filter::Stop(_)) {
            "No active downloads to stop.".clone_into(&mut text);
        } else if downloads.is_empty() {
            "No downloads.".clone_into(&mut text);
        } else if rows.is_empty() {
            write!(text, "\n\nNo {} downloads.", self.filter.label().to_lowercase()).unwrap();
        }
        for (index, download) in rows.iter().enumerate().skip(start).take(PAGE_SIZE) {
            let number = index + 1;
            let id = download.id().as_str();
            let (label, data) = match self.filter {
                Filter::Stop(user) => (format!("Stop {number}"), format!("stop:{user:x}:{id}")),
                Filter::Remove { user, delete_data } => {
                    let kind = if delete_data { "rm" } else { "keep" };
                    (format!("Remove {number}"), format!("{kind}:{user:x}:{id}"))
                }
                filter => {
                    (number.to_string(), format!("item:{}:{}:{id}", filter.label(), view.page))
                }
            };
            if data.len() <= 64 {
                choices.push(InlineKeyboardButton::callback(label, data));
            }
            let name = display_name(download);
            write!(text, "\n\n{}. {name}", index + 1).unwrap();
            if name_counts[&name] > 1 {
                let short: String = download.id().as_str().chars().take(8).collect();
                write!(text, " · #{short}").unwrap();
            }
            write_status(&mut text, download);
        }
        if !choices.is_empty() && Filter::OPTIONS.contains(&self.filter) {
            text.push_str("\n\nTap a number for details and actions.");
        }
        Page { text, keyboard: view.keyboard(pages, &choices) }
    }

    pub fn details(
        self,
        downloads: &[DownloadStatus],
        id: &DownloadId,
        user: u64,
        service: &CommandService,
    ) -> Page {
        let back = self.button("‹ Back to downloads");
        let Some(download) = downloads.iter().find(|d| d.id() == id) else {
            return Page {
                text: "This download is no longer available.".into(),
                keyboard: InlineKeyboardMarkup::new([[back]]),
            };
        };
        let mut text = display_name(download);
        write_status(&mut text, download);
        if download.size_bytes().is_none() {
            text.push_str("\nSize unavailable");
        }
        let hash = id.as_str();
        write!(text, "\n#{hash}").unwrap();
        let mut actions = Vec::new();
        if is_active(download.state()) && service.permits(Permission::StopDownload) {
            actions.push(InlineKeyboardButton::callback("Stop", format!("stop:{user:x}:{hash}")));
        }
        if service.permits(Permission::RemoveDownload) {
            actions.push(InlineKeyboardButton::callback("Remove…", format!("rm:{user:x}:{hash}")));
        }
        let mut keyboard = InlineKeyboardMarkup::default();
        actions.retain(|button| matches!(&button.kind, teloxide::types::InlineKeyboardButtonKind::CallbackData(data) if data.len() <= 64));
        if !actions.is_empty() {
            keyboard.inline_keyboard.push(actions);
        }
        keyboard.inline_keyboard.push(vec![back]);
        Page { text, keyboard }
    }
}

fn write_status(text: &mut String, download: &DownloadStatus) {
    write!(text, "\n{} · {}%", format_state(download.state()), download.progress_percent())
        .unwrap();
    if let Some(size) = download.size_bytes() {
        write!(text, " · {}", format_bytes(size)).unwrap();
    }
    for (arrow, rate) in [
        ("↓", download.download_rate_bytes_per_second()),
        ("↑", download.upload_rate_bytes_per_second()),
    ] {
        if let Some(bytes) = rate.filter(|n| *n > 0) {
            write!(text, " · {arrow} {}/s", format_bytes(bytes)).unwrap();
        }
    }
}

pub(super) const fn format_state(state: DownloadState) -> &'static str {
    match state {
        DownloadState::Queued => "queued",
        DownloadState::Downloading => "downloading",
        DownloadState::Paused => "paused",
        DownloadState::Completed => "completed",
        DownloadState::Seeding => "seeding",
        DownloadState::Stopped => "stopped",
        DownloadState::Error => "error",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use routerbot_core::DownloadId;
    use teloxide::types::InlineKeyboardButtonKind;

    fn row(n: usize, name: &str, state: DownloadState) -> DownloadStatus {
        DownloadStatus::new(
            DownloadId::new(format!("{n:08x}{}", "a".repeat(32))).unwrap(),
            name,
            state,
            100,
            Some(0),
            Some(0),
        )
        .unwrap()
    }

    fn click(page: &Page, label: &str) -> View {
        let button = page
            .keyboard
            .inline_keyboard
            .iter()
            .flatten()
            .find(|button| button.text.contains(label))
            .unwrap();
        let InlineKeyboardButtonKind::CallbackData(data) = &button.kind else {
            panic!("expected callback")
        };
        assert!(data.len() <= 64);
        View::parse(data).unwrap()
    }

    #[test]
    fn completed_sorts_before_paging_and_preserves_ties_and_other_views() {
        let rows: Vec<_> = [None, Some(0), Some(1), Some(3), Some(3), Some(4), Some(1 << 40), None]
            .into_iter()
            .enumerate()
            .map(|(n, size)| {
                row(n, &format!("Item {n}"), DownloadState::Completed).with_size_bytes(size)
            })
            .collect();
        let all = View::default().render(&rows);
        assert!(all.text.contains("1. Item 0"));
        let first = click(&all, "Completed").render(&rows);
        assert!(first.text.contains("1. Item 6\ncompleted · 100% · 1.0 TiB"));
        assert!(first.text.contains("3. Item 3") && first.text.contains("4. Item 4"));
        assert!(!first.text.contains("Item 0") && !first.text.contains("Item 7"));
        let last = click(&first, "Next").render(&rows);
        assert!(last.text.contains("6. Item 1\ncompleted · 100% · 0 B"));
        assert!(last.text.contains("7. Item 0"));
        assert!(last.text.contains("8. Item 7"));
        assert_eq!(click(&last, "Refresh").render(&rows).text, last.text);
    }

    #[test]
    fn navigates_all_pages_and_filters_idle_seeds() {
        let mut downloads: Vec<_> =
            (1..=20).map(|n| row(n, &format!("Item {n}"), DownloadState::Completed)).collect();
        downloads.push(row(21, "Seed", DownloadState::Seeding));
        let first = View::default().render(&downloads);
        assert!(first.text.starts_with("📦 Downloads · 21\n1 seeding · 20 completed\n\n1. Seed"));
        assert!(!first.text.contains("B/s"));
        assert!(!first.text.contains("Item 5"));
        assert_eq!(click(&first, "1/5"), View::default());
        assert!(
            !first.keyboard.inline_keyboard.last().unwrap().iter().any(|b| b.text.contains("Prev"))
        );
        let active = click(&first, "Active").render(&downloads);
        assert!(active.text.contains("1. Seed"));
        assert!(!active.text.contains("Item"));
        let completed = click(&active, "Completed").render(&downloads);
        assert!(!completed.text.contains("Seed"));
        assert_eq!(click(&completed, "1/4").filter, Filter::Completed);
        let mut page = click(&completed, "All").render(&downloads);
        for n in 1..=4 {
            page = click(&page, "Next").render(&downloads);
            assert!(page.text.contains(&format!("{}. Item {}", 5 * n + 1, 5 * n)));
        }
        assert!(
            !page.keyboard.inline_keyboard.last().unwrap().iter().any(|b| b.text.contains("Next"))
        );
        assert_eq!(click(&page, "5/5").page, 4);
        assert_eq!(click(&page, "Prev").page, 3);
    }

    #[test]
    fn refresh_clamps_the_filtered_page_and_handles_empty_results() {
        let mut downloads: Vec<_> =
            (1..=6).map(|n| row(n, "Seed", DownloadState::Seeding)).collect();
        let page = View { filter: Filter::Active, page: 1 }.render(&downloads);
        let refresh = click(&page, "Refresh");
        downloads.truncate(1);
        let changed = refresh.render(&downloads);
        assert_eq!(click(&changed, "1/1"), View { filter: Filter::Active, page: 0 });
        assert!(changed.text.contains("1. Seed"));
        let empty = refresh.render(&[row(2, "Finished", DownloadState::Completed)]);
        assert!(empty.text.contains("No active downloads."));
        assert_eq!(click(&empty, "All"), View::default());
        let none = refresh.render(&[]);
        assert_eq!(none.text, "No downloads.");
        assert_eq!(click(&none, "Refresh").filter, Filter::Active);
    }

    #[test]
    fn display_collisions_get_tags_in_the_browser_and_stop_picker() {
        let prefix = "😀".repeat(100);
        let downloads = [
            row(1, &format!("{prefix} A"), DownloadState::Downloading),
            row(2, &format!("{prefix} B"), DownloadState::Downloading),
            row(3, "Same   title", DownloadState::Seeding),
            row(4, "Same\ntitle", DownloadState::Seeding),
            row(5, "Unique", DownloadState::Seeding),
        ];
        for view in [View::default(), View::stop_picker(42, 0)] {
            let text = view.render(&downloads).text;
            for n in 1..=4 {
                assert!(text.contains(&format!("#{n:08x}")));
            }
            assert!(!text.contains("#00000005"));
        }
    }

    #[test]
    fn long_duplicate_names_keep_distinct_tags_and_all_status_lines() {
        let downloads: Vec<_> =
            (1..=5).map(|n| row(n, &"😀".repeat(5000), DownloadState::Completed)).collect();
        let page = View::default().render(&downloads);
        assert!(page.text.encode_utf16().count() <= 4096);
        assert_eq!(page.text.matches("completed · 100%").count(), 5);
        for (index, download) in downloads.iter().enumerate() {
            assert!(page.text.contains(&format!("#{:08x}", index + 1)));
            assert!(!page.text.contains(download.id().as_str()));
        }
    }
}
