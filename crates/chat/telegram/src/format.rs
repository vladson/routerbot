//! User-facing Telegram message formatting.

use crate::downloads::{STATES, View, format_state};
use routerbot_app::{AppError, CommandResponse, StatusReading, StorageSpace};
use routerbot_core::{BotCommand, Permission};
use std::fmt::Write as _;

const TELEGRAM_MESSAGE_LIMIT: usize = 4096;

pub(super) fn format_help(available: &[Permission], group_username: Option<&str>) -> String {
    let mut text = String::from("Routerbot commands");
    for permission in available {
        let line = match permission {
            Permission::ViewHelp => "/help — show available commands",
            Permission::ViewStatus => "/status — show system status",
            Permission::ListDownloads => {
                "/downloads — browse downloads and tap a number for actions"
            }
            Permission::AddTorrent if group_username.is_some() => {
                "/add <magnet-or-url> — add a download"
            }
            Permission::AddTorrent => {
                "/add <magnet-or-url> — or send a magnet or .torrent document"
            }
            Permission::StopDownload if available.contains(&Permission::ListDownloads) => {
                "/stop [download-id] — choose an active download or stop by ID"
            }
            Permission::StopDownload => "/stop <download-id> — stop by ID",
            Permission::RemoveDownload => {
                "/remove [download-id] — delete files by default, or use --keep-data"
            }
            Permission::RescanMedia => "/rescan — rescan media",
            Permission::RebootDevice => "/reboot — reboot the configured device",
            Permission::RestartWorkload => continue,
        };
        text.push('\n');
        if let Some(username) = group_username {
            let (command, description) =
                line.split_once(' ').expect("help lines include a description");
            write!(text, "{command}@{username} {description}").unwrap();
        } else {
            text.push_str(line);
        }
    }
    text
}

/// Formats an application command response as Telegram-safe plain text.
///
/// The returned text does not use a Telegram parse mode and is limited to the
/// Telegram message length boundary.
#[must_use]
pub fn format_command_response(response: &CommandResponse) -> String {
    let text = match response {
        CommandResponse::Help { available } => format_help(available, None),
        CommandResponse::Status { device_uptime, downloads, storage } => {
            let mut text = String::from("Routerbot is running.");
            match device_uptime {
                StatusReading::Available(uptime) => {
                    write!(text, "\nDevice uptime: {}.", format_duration(*uptime)).unwrap();
                }
                StatusReading::Unavailable => text.push_str("\nDevice uptime unavailable."),
                StatusReading::Omitted => {}
            }
            match downloads {
                StatusReading::Available(counts) => {
                    write!(text, "\n\n📦 Downloads · {}", counts.values().sum::<usize>()).unwrap();
                    for state in STATES {
                        if let Some(count) = counts.get(&state) {
                            write!(text, "\n{count} {}", format_state(state)).unwrap();
                        }
                    }
                }
                StatusReading::Unavailable => text.push_str("\nDownload status unavailable."),
                StatusReading::Omitted => {}
            }
            write_storage(&mut text, "Download storage", &storage.destination);
            write_storage(&mut text, "Incomplete downloads", &storage.incomplete);
            text
        }
        CommandResponse::Downloads(downloads) => View::default().render(downloads).text,
        CommandResponse::TorrentAdded(id) => format!("Torrent added: {}", id.as_str()),
        CommandResponse::DownloadStopped(id) => format!("Download stopped: {}", id.as_str()),
        CommandResponse::DownloadRemoved { id, data_deleted } => {
            if *data_deleted {
                format!("Download and local data removed: {}", id.as_str())
            } else {
                format!("Download removed; local data preserved: {}", id.as_str())
            }
        }
        CommandResponse::MediaRescan(result) => {
            let status =
                if result.triggered { "Media refresh requested." } else { "Media rescan skipped." };
            result
                .message
                .as_ref()
                .map_or_else(|| status.to_owned(), |message| format!("{status} {message}"))
        }
        CommandResponse::DeviceRebootStarted => "Device reboot started.".to_owned(),
    };
    truncate_utf16(text, TELEGRAM_MESSAGE_LIMIT)
}

pub(super) fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let bytes = u128::from(bytes);
    let mut unit = 1024;
    for label in ["KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
        let tenths = (bytes * 10 + unit / 2) / unit;
        if tenths < 10_240 {
            return format!("{}.{} {label}", tenths / 10, tenths % 10);
        }
        unit *= 1024;
    }
    unreachable!("all u64 values fit in EiB")
}

fn write_storage(text: &mut String, label: &str, reading: &StatusReading<StorageSpace>) {
    let space = match reading {
        StatusReading::Omitted => return,
        StatusReading::Unavailable => {
            write!(text, "\n\n💾 {label} unavailable.").unwrap();
            return;
        }
        StatusReading::Available(space) => space,
    };
    write!(text, "\n\n💾 {label}\n{} free", format_bytes(space.free_bytes)).unwrap();
    let mut low = space.free_bytes == 0;
    if let Some(total) = space.total_bytes.filter(|&n| n > 0 && n >= space.free_bytes) {
        write!(text, " of {}", format_bytes(total)).unwrap();
        let free = u128::from(space.free_bytes);
        let capacity = u128::from(total);
        low = free * 10 <= capacity;
        let used = ((capacity - free) * 1000 + capacity / 2) / capacity;
        let filled = usize::try_from((used + 50) / 100).unwrap();
        write!(
            text,
            "\n{}{} {}.{}% used",
            "█".repeat(filled),
            "░".repeat(10 - filled),
            used / 10,
            used % 10
        )
        .unwrap();
    }
    if low {
        text.push_str("\n⚠️ Low disk space");
    }
}

fn format_duration(duration: std::time::Duration) -> String {
    let seconds = duration.as_secs();
    let days = seconds / 86_400;
    let hours = seconds % 86_400 / 3_600;
    let minutes = seconds % 3_600 / 60;
    if days > 0 {
        format!("{days}d {hours}h {minutes}m")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else {
        format!("{minutes}m")
    }
}

pub(crate) fn format_app_error(error: &AppError) -> &'static str {
    match error {
        AppError::WorkloadRejected { reason } => reason,
        AppError::Unauthorized { .. } => "Access denied.",
        AppError::MissingCapability { .. } => "This command is not available.",
        AppError::CapabilityFailed { .. } => "Command failed. Check Routerbot logs.",
    }
}

pub(crate) fn format_confirmation(command: &BotCommand, restarts_server: bool) -> String {
    match command {
        BotCommand::RemoveDownload { id, delete_data: true } => {
            format!("Delete download {} and all local data? This cannot be undone.", id.as_str())
        }
        BotCommand::RescanMedia if restarts_server => {
            "Restart the media server to refresh its library? This may interrupt playback."
                .to_owned()
        }
        BotCommand::RescanMedia => "Request a media library rescan on the router?".to_owned(),
        BotCommand::RebootDevice => {
            "Reboot the configured device? Routerbot may be unavailable temporarily.".to_owned()
        }
        _ => "Confirm this dangerous action?".to_owned(),
    }
}

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

pub(super) fn truncate_utf16(mut value: String, limit: usize) -> String {
    if utf16_len(&value) <= limit {
        return value;
    }
    let mut units = 0;
    let byte_index = value
        .char_indices()
        .find_map(|(index, character)| {
            units += character.len_utf16();
            (units > limit - 1).then_some(index)
        })
        .unwrap_or(value.len());
    value.truncate(byte_index);
    value.push('…');
    value
}

#[cfg(test)]
mod tests {
    use routerbot_core::{DownloadId, DownloadState, DownloadStatus, MediaRescanResult};

    use super::*;

    fn download(name: impl Into<String>) -> DownloadStatus {
        DownloadStatus::new(
            DownloadId::new("abc").unwrap(),
            name,
            DownloadState::Downloading,
            50,
            Some(1536),
            Some(0),
        )
        .unwrap()
    }

    #[test]
    fn formats_download_details() {
        let text =
            format_command_response(&CommandResponse::Downloads(vec![download("Linux ISO")]));

        assert!(text.contains("1. Linux ISO"));
        assert!(text.contains("downloading · 50% · ↓ 1.5 KiB/s"));
        assert!(!text.contains("abc"));
        assert!(!text.contains("0 B/s"));
    }

    #[test]
    fn limits_long_unicode_download_output() {
        let text =
            format_command_response(&CommandResponse::Downloads(vec![download("😀".repeat(5000))]));

        assert!(utf16_len(&text) <= TELEGRAM_MESSAGE_LIMIT);
    }

    #[test]
    fn formats_empty_downloads_and_media_results() {
        assert_eq!(format_command_response(&CommandResponse::Downloads(vec![])), "No downloads.");
        assert_eq!(
            format_command_response(&CommandResponse::MediaRescan(MediaRescanResult::skipped(
                "busy"
            ))),
            "Media rescan skipped. busy"
        );
    }

    #[test]
    fn status_orders_counts_and_keeps_partial_results() {
        let response = CommandResponse::Status {
            storage: routerbot_app::DownloadStorage::default(),
            device_uptime: StatusReading::Unavailable,
            downloads: StatusReading::Available(
                [(DownloadState::Completed, 20), (DownloadState::Seeding, 1)].into(),
            ),
        };
        assert_eq!(
            format_command_response(&response),
            "Routerbot is running.\nDevice uptime unavailable.\n\n📦 Downloads · 21\n1 seeding\n20 completed"
        );
        let response = CommandResponse::Status {
            storage: routerbot_app::DownloadStorage::default(),
            device_uptime: StatusReading::Available(std::time::Duration::from_mins(1)),
            downloads: StatusReading::Unavailable,
        };
        assert_eq!(
            format_command_response(&response),
            "Routerbot is running.\nDevice uptime: 1m.\nDownload status unavailable."
        );
    }

    #[test]
    fn storage_formats_binary_units_and_warns_only_at_the_threshold() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_bytes(3 << 39), "1.5 TiB");
        assert_eq!(format_bytes(u64::MAX), "16.0 EiB");
        for (free_bytes, total_bytes, low) in [
            (0, None, true),
            (99, Some(1000), true),
            (100, Some(1000), true),
            (101, Some(1000), false),
            (100, Some(0), false),
            (100, Some(90), false),
            (u64::MAX, Some(u64::MAX), false),
        ] {
            let mut text = String::new();
            write_storage(
                &mut text,
                "Storage",
                &StatusReading::Available(StorageSpace { free_bytes, total_bytes }),
            );
            assert_eq!(text.contains("Low disk space"), low);
            assert_eq!(
                text.contains("% used"),
                total_bytes.is_some_and(|n| n >= free_bytes && n > 0)
            );
        }
    }

    #[test]
    fn formats_device_uptime() {
        let response = CommandResponse::Status {
            storage: routerbot_app::DownloadStorage::default(),
            device_uptime: StatusReading::Available(std::time::Duration::from_secs(62_055)),
            downloads: StatusReading::Omitted,
        };
        assert_eq!(
            format_command_response(&response),
            "Routerbot is running.\nDevice uptime: 17h 14m."
        );
    }

    #[test]
    fn limits_long_external_messages() {
        let response =
            CommandResponse::MediaRescan(MediaRescanResult::triggered("😀".repeat(5000)));

        assert!(utf16_len(&format_command_response(&response)) <= TELEGRAM_MESSAGE_LIMIT);
    }
}
