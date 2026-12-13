//! Revalidate the stable ID both before prompting and immediately before removal.
use super::{CANCEL_CALLBACK, CONFIRM_CALLBACK, KEEP_CALLBACK};
use crate::downloads::display_name;
use crate::format::format_command_response;
use routerbot_app::{AppError, CommandResponse, CommandService};
use routerbot_core::{BotCommand, DownloadId};
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup};

pub(super) const STALE: &str = "Download no longer found. Run /remove to choose again.";

async fn current_name(
    service: &CommandService,
    id: &DownloadId,
) -> Result<Option<String>, AppError> {
    let CommandResponse::Downloads(rows) = service.execute(BotCommand::ListDownloads).await? else {
        unreachable!("ListDownloads always returns downloads")
    };
    Ok(rows.iter().find(|row| row.id() == id).map(display_name))
}

pub(super) async fn prompt(
    service: &CommandService,
    id: &DownloadId,
    delete_data: bool,
) -> Result<Option<(String, InlineKeyboardMarkup)>, AppError> {
    let Some(name) = current_name(service, id).await? else { return Ok(None) };
    let mut buttons = Vec::new();
    let warning = if delete_data {
        buttons.push(vec![InlineKeyboardButton::callback(
            "Delete torrent and files",
            CONFIRM_CALLBACK,
        )]);
        "Deleting local files cannot be undone."
    } else {
        "Local files will be kept."
    };
    buttons.push(vec![InlineKeyboardButton::callback(
        "Remove torrent only · Keep files",
        KEEP_CALLBACK,
    )]);
    buttons.push(vec![InlineKeyboardButton::callback("Cancel", CANCEL_CALLBACK)]);
    Ok(Some((
        format!("Remove this download?\n\n{name}\n{}\n\n{warning}", id.as_str()),
        InlineKeyboardMarkup::new(buttons),
    )))
}

pub(super) async fn execute_confirmed(
    service: &CommandService,
    mut command: BotCommand,
    keep_files: bool,
) -> Result<String, AppError> {
    if let BotCommand::RemoveDownload { id, delete_data } = &mut command {
        if keep_files {
            *delete_data = false;
        }
        if current_name(service, id).await?.is_none() {
            return Ok(STALE.to_owned());
        }
    } else if keep_files {
        return Ok("Invalid confirmation.".to_owned());
    }
    service.execute(command).await.map(|response| format_command_response(&response))
}
