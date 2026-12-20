//! Reusable group launcher and requester-owned Telegram menus.
use super::{
    ACCESS_DENIED, HandlerResult, RuntimeState, answer_callback, ask_confirmation, send_app_error,
    update_downloads,
};
use crate::{
    downloads::View,
    format::{format_app_error, format_command_response},
};
use routerbot_app::{AppError, CommandResponse, CommandService};
use routerbot_core::{BotCommand, Permission};
use teloxide::{
    payloads::{
        EditMessageTextSetters, GetMyCommandsSetters, SendMessageSetters, SetMyCommandsSetters,
    },
    prelude::{Bot, CallbackQuery, Requester},
    types::{
        BotCommand as TelegramShortcut, BotCommandScope, ChatId, CopyTextButton,
        InlineKeyboardButton, InlineKeyboardButtonKind, InlineKeyboardMarkup, Me,
    },
};

const TITLE: &str = "Routerbot\nChoose an action.";
const OPEN: &str = "Open Routerbot";
const STALE: &str = "This action is no longer available.";

/// Preserve existing shortcuts when adding Start to the private command list.
pub(super) async fn register(bot: &Bot) -> Result<(), teloxide::RequestError> {
    let scope = BotCommandScope::AllPrivateChats;
    let mut commands = bot.get_my_commands().scope(scope.clone()).await?;
    if commands.is_empty() {
        commands = bot.get_my_commands().await?;
    }
    if commands.iter().any(|entry| entry.command == "start") {
        return Ok(());
    }
    if commands.len() >= 100 {
        log::warn!("Telegram command list is full. Add /start manually.");
        return Ok(());
    }
    commands.insert(0, TelegramShortcut::new("start", OPEN));
    bot.set_my_commands(commands).scope(scope).await?;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Open,
    Home,
    Status,
    Downloads,
    Add,
    Help,
    Rescan,
    Reboot,
}

impl Action {
    const BUTTONS: [(Self, Permission, &'static str, &'static str); 6] = [
        (Self::Downloads, Permission::ListDownloads, "downloads", "Downloads"),
        (Self::Status, Permission::ViewStatus, "status", "Status"),
        (Self::Add, Permission::AddTorrent, "add", "Add"),
        (Self::Help, Permission::ViewHelp, "help", "Help"),
        (Self::Rescan, Permission::RescanMedia, "rescan", "Rescan media"),
        (Self::Reboot, Permission::RebootDevice, "reboot", "Reboot device"),
    ];

    pub(super) fn parse(data: &str, chat: i64, user: u64) -> Result<Self, &'static str> {
        if chat < 0 && data == format!("menu:open:{chat}") {
            return Ok(Self::Open);
        }
        let (owner, key) =
            data.strip_prefix("menu:").and_then(|s| s.split_once(':')).ok_or(STALE)?;
        if owner.parse::<u64>() != Ok(user) {
            return Err(ACCESS_DENIED);
        }
        if key == "home" {
            return Ok(Self::Home);
        }
        Self::BUTTONS.iter().find(|entry| entry.2 == key).map(|entry| entry.0).ok_or(STALE)
    }
}

fn home(user: u64, available: &[Permission]) -> InlineKeyboardMarkup {
    let buttons: Vec<_> = Action::BUTTONS
        .iter()
        .filter(|(_, permission, _, _)| available.contains(permission))
        .map(|(_, _, key, label)| {
            InlineKeyboardButton::callback(*label, format!("menu:{user}:{key}"))
        })
        .collect();
    InlineKeyboardMarkup::new(buttons.chunks(2).map(<[_]>::to_vec))
}

pub(super) fn with_home(mut keyboard: InlineKeyboardMarkup, user: u64) -> InlineKeyboardMarkup {
    keyboard
        .inline_keyboard
        .push(vec![InlineKeyboardButton::callback("‹ Menu", format!("menu:{user}:home"))]);
    keyboard
}

// The Menu button carries ownership across download pages without extending
// the existing item callbacks, which can already approach Telegram's byte limit.
pub(super) fn check_owner(
    keyboard: &InlineKeyboardMarkup,
    chat: i64,
    user: u64,
) -> Result<(), &'static str> {
    for button in keyboard.inline_keyboard.iter().flatten() {
        if let InlineKeyboardButtonKind::CallbackData(data) = &button.kind
            && data.starts_with("menu:")
            && data.ends_with(":home")
        {
            Action::parse(data, chat, user)?;
        }
    }
    Ok(())
}

async fn available(service: &CommandService) -> Result<Vec<Permission>, AppError> {
    let CommandResponse::Help { available } = service.execute(BotCommand::Help).await? else {
        unreachable!("Help always returns the available commands")
    };
    Ok(available)
}

pub(super) async fn start(
    bot: &Bot,
    chat: ChatId,
    user: u64,
    service: &CommandService,
) -> HandlerResult {
    let permissions = match available(service).await {
        Ok(value) => value,
        Err(error) => return send_app_error(bot, chat, &error).await,
    };
    if chat.0 < 0 {
        let open = InlineKeyboardButton::callback(OPEN, format!("menu:open:{}", chat.0));
        bot.send_message(
            chat,
            "Routerbot\nOpen your own controls below. Replies are visible to the group.",
        )
        .reply_markup(InlineKeyboardMarkup::new([[open]]))
        .await?;
    } else {
        bot.send_message(chat, TITLE).reply_markup(home(user, &permissions)).await?;
    }
    Ok(())
}

pub(super) async fn tap(
    bot: &Bot,
    me: &Me,
    query: CallbackQuery,
    state: &RuntimeState,
    action: Action,
) -> HandlerResult {
    let message = query.message.as_ref().expect("checked callback has a message");
    let chat = message.chat().id;
    let id = message.id();
    let user = query.from.id.0;
    let service = &state.command_service;
    let Ok(permissions) = available(service).await else {
        return answer_callback(bot, query, ACCESS_DENIED, true).await;
    };
    if Action::BUTTONS
        .iter()
        .any(|(item, permission, _, _)| *item == action && !permissions.contains(permission))
    {
        return answer_callback(bot, query, STALE, true).await;
    }
    if action != Action::Downloads {
        bot.answer_callback_query(query.id.clone()).await?;
    }
    let mut keyboard = InlineKeyboardMarkup::default();
    let text = match action {
        Action::Open => {
            bot.send_message(chat, TITLE).reply_markup(home(user, &permissions)).await?;
            return Ok(());
        }
        Action::Home => {
            bot.edit_message_text(chat, id, TITLE).reply_markup(home(user, &permissions)).await?;
            return Ok(());
        }
        Action::Status => match service.execute(BotCommand::ShowStatus).await {
            Ok(response) => format_command_response(&response),
            Err(error) => format_app_error(&error).to_owned(),
        },
        Action::Help => {
            crate::format::format_help(&permissions, (chat.0 < 0).then(|| me.username()))
        }
        Action::Add if chat.0 < 0 => {
            let command = format!("/add@{}", me.username());
            keyboard.inline_keyboard.push(vec![InlineKeyboardButton::copy_text_button(
                "Copy add command",
                CopyTextButton { text: command.clone() },
            )]);
            format!(
                "Paste {command} followed by a space and a magnet link or URL. Everyone in the group can see it."
            )
        }
        Action::Add => {
            "Send a magnet link or .torrent file here, or use /add followed by a URL.".into()
        }
        Action::Rescan | Action::Reboot => {
            let command = if action == Action::Rescan {
                BotCommand::RescanMedia
            } else {
                BotCommand::RebootDevice
            };
            return ask_confirmation(bot, state, chat, user, command).await;
        }
        Action::Downloads => {
            return update_downloads(bot, query, chat, id, View::default(), None, service).await;
        }
    };
    bot.edit_message_text(chat, id, text).reply_markup(with_home(keyboard, user)).await?;
    Ok(())
}
