//! Teloxide long-polling runtime.

use std::{
    error::Error,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::Instant,
};

use routerbot_app::{AppError, CommandResponse, CommandService};
use routerbot_core::{ActionRisk, BotCommand, DownloadId, Permission};
use teloxide::{
    dispatching::{UpdateFilterExt, UpdateHandler},
    payloads::{
        AnswerCallbackQuerySetters, EditMessageReplyMarkupSetters, EditMessageTextSetters,
        SendMessageSetters,
    },
    prelude::{Bot, CallbackQuery, Dispatcher, Message, Requester},
    types::{
        Chat, InlineKeyboardButton, InlineKeyboardButtonKind, InlineKeyboardMarkup, Me, MessageId,
        Update, User,
    },
};

use crate::{
    TelegramAccessPolicy, TelegramCommand,
    confirmation::{ConfirmationKey, ConfirmationResolution, ConfirmationStore},
    downloads::{View, is_active},
    format::{format_app_error, format_command_response, format_confirmation},
    upload,
};

const KEEP_CALLBACK: &str = "routerbot:keep";
const CONFIRM_CALLBACK: &str = "routerbot:confirm";
const CANCEL_CALLBACK: &str = "routerbot:cancel";
const ACCESS_DENIED: &str = "Access denied.";

type HandlerError = Box<dyn Error + Send + Sync>;
type HandlerResult = Result<(), HandlerError>;

/// Telegram long-polling adapter for Routerbot.
pub struct TelegramAdapter {
    bot: Bot,
    state: Arc<RuntimeState>,
}

impl TelegramAdapter {
    /// Creates an adapter from a bot token and application services.
    #[must_use]
    pub fn new(
        token: impl Into<String>,
        command_service: CommandService,
        access_policy: TelegramAccessPolicy,
    ) -> Self {
        Self::from_bot(Bot::new(token), command_service, access_policy)
    }

    /// Creates a Telegram adapter with optional outbound socket bindings.
    ///
    /// # Errors
    /// Returns an error if the HTTP client cannot be built or the platform
    /// does not support interface binding. Socket binding occurs at connect time.
    pub fn with_binding(
        token: impl Into<String>,
        command_service: CommandService,
        access_policy: TelegramAccessPolicy,
        address: Option<IpAddr>,
        interface: Option<&str>,
    ) -> Result<Self, Box<dyn Error + Send + Sync>> {
        let bot = build_bot(token, address, interface)?;
        Ok(Self::from_bot(bot, command_service, access_policy))
    }

    fn from_bot(
        bot: Bot,
        command_service: CommandService,
        access_policy: TelegramAccessPolicy,
    ) -> Self {
        Self {
            bot,
            state: Arc::new(RuntimeState {
                command_service,
                access_policy,
                confirmations: Mutex::new(ConfirmationStore::default()),
            }),
        }
    }

    /// Runs the Telegram adapter using long polling until it is stopped.
    pub async fn run_long_polling(self) {
        let _ = self.try_run_long_polling().await;
    }

    /// Starts polling and returns a sanitized startup error.
    ///
    /// # Errors
    /// Returns a static diagnostic if Telegram cannot verify the bot profile.
    pub async fn try_run_long_polling(self) -> Result<(), &'static str> {
        log::info!("Starting Telegram long polling");
        if let Err(error) = menu::register(&self.bot).await {
            log::warn!(
                "Private menu registration failed: {}. /start is still available.",
                telegram_error(&error)
            );
        }
        let listener = teloxide::update_listeners::polling_default(self.bot.clone()).await;
        let mut dispatcher = Dispatcher::builder(self.bot, handler_tree())
            .dependencies(teloxide::dptree::deps![self.state])
            .error_handler(Arc::new(|error: HandlerError| async move {
                let reason = error
                    .downcast_ref::<teloxide::RequestError>()
                    .map_or("internal handler error", telegram_error);
                log::error!("Telegram update failed: {reason}");
            }))
            .build();
        let errors = Arc::new(|error: teloxide::RequestError| async move {
            log::warn!("Telegram polling error: {}", telegram_error(&error));
        });
        dispatcher.try_dispatch_with_listener(listener, errors).await.map_err(|error| {
            let reason = telegram_error(&error);
            log::error!("Telegram bot profile lookup failed: {reason}");
            reason
        })?;
        log::info!("Telegram polling stopped");
        Ok(())
    }
}

fn telegram_error(error: &teloxide::RequestError) -> &'static str {
    use teloxide::{ApiError, RequestError};
    match error {
        RequestError::Api(ApiError::InvalidToken) => "Telegram rejected the bot token",
        RequestError::Api(ApiError::TerminatedByOtherGetUpdates) => {
            "another process is polling with this token"
        }
        RequestError::Network(e) if e.is_timeout() => "Telegram request timed out",
        RequestError::Network(_) => "network error, check Telegram routing, DNS and TLS",
        RequestError::RetryAfter(_) => "Telegram rate limit reached",
        RequestError::InvalidJson { .. } => "invalid Telegram response",
        _ => "Telegram request failed",
    }
}

pub(super) fn build_bot(
    token: impl Into<String>,
    address: Option<IpAddr>,
    interface: Option<&str>,
) -> Result<Bot, HandlerError> {
    let builder = teloxide::net::default_reqwest_settings().local_address(address);
    let builder = if let Some(name) = interface {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            builder.interface(name)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            return Err(format!("cannot bind Telegram to {name} on this platform").into());
        }
    } else {
        builder
    };
    Ok(Bot::with_client(token, builder.build()?))
}

struct RuntimeState {
    command_service: CommandService,
    access_policy: TelegramAccessPolicy,
    confirmations: Mutex<ConfirmationStore>,
}

fn handler_tree() -> UpdateHandler<HandlerError> {
    teloxide::dptree::entry()
        .branch(Update::filter_message().endpoint(handle_message))
        .branch(Update::filter_callback_query().endpoint(handle_callback))
}

fn addressed_to(text: &str, username: &str) -> bool {
    text.split(char::is_whitespace)
        .next()
        .and_then(|head| head.strip_prefix('/'))
        .and_then(|head| head.split_once('@'))
        .is_some_and(|(name, target)| !name.is_empty() && target.eq_ignore_ascii_case(username))
}

async fn group_access(
    bot: &Bot,
    me: &Me,
    policy: &TelegramAccessPolicy,
    chat: &Chat,
    user: &User,
) -> bool {
    if me.can_read_all_group_messages {
        log::debug!("Group access denied: enable Telegram privacy mode");
        return false;
    }
    if !(chat.is_group() || chat.is_supergroup())
        || user.is_bot
        || !policy.is_allowed(chat.id.0, Some(user.id.0))
    {
        log::debug!("Group access denied by policy");
        return false;
    }
    if !policy.requires_membership(chat.id.0) {
        return true;
    }
    // A public supergroup can be viewed by people who have not joined.
    let Ok(member) = bot.get_chat_member(chat.id, user.id).await else {
        log::warn!("Could not verify Telegram group membership. Access denied.");
        return false;
    };
    let present = member.user.id == user.id && member.kind.is_present();
    log::debug!("Group membership verified={present}");
    present
}

async fn handle_message(
    bot: Bot,
    me: Me,
    message: Message,
    state: Arc<RuntimeState>,
) -> HandlerResult {
    log::debug!("Telegram message received, private={}", message.chat.is_private());
    let user_id = message.from.as_ref().map(|user| user.id.0);
    let allowed = if message.chat.is_private() {
        state.access_policy.is_allowed(message.chat.id.0, user_id)
    } else {
        let Some(sender) = message.from.as_ref() else { return Ok(()) };
        if message.sender_chat.is_some()
            || !message.text().is_some_and(|text| addressed_to(text, me.username()))
        {
            log::debug!("Ignoring anonymous or unaddressed group message");
            return Ok(());
        }
        if !group_access(&bot, &me, &state.access_policy, &message.chat, sender).await {
            return Ok(());
        }
        true
    };
    log::debug!("Telegram message access allowed={allowed}");
    if let Some(document) = message.document() {
        if !upload::is_torrent(document.file_name.as_deref()) {
            return Ok(());
        }
        if !allowed || !state.command_service.permits(Permission::AddTorrent) {
            bot.send_message(message.chat.id, ACCESS_DENIED).await?;
            return Ok(());
        }
        let source = match upload::fetch(&bot, document).await {
            Ok(source) => source,
            Err(reason) => {
                bot.send_message(message.chat.id, reason).await?;
                return Ok(());
            }
        };
        return execute_and_reply(
            &bot,
            &message,
            BotCommand::AddTorrent { source },
            View::default(),
            &state.command_service,
            &me,
        )
        .await;
    }
    let Some(text) = message.text() else {
        return Ok(());
    };
    let command = match TelegramCommand::parse(text, Some(me.username())) {
        Ok(Some(command)) => command,
        Ok(None) => return Ok(()),
        Err(error) => {
            let reply = if message.chat.is_private() {
                error.to_string()
            } else {
                format!("Invalid command or arguments. See /help@{}.", me.username())
            };
            bot.send_message(message.chat.id, reply).await?;
            return Ok(());
        }
    };
    if !allowed {
        bot.send_message(message.chat.id, ACCESS_DENIED).await?;
        return Ok(());
    }
    if command == TelegramCommand::Start {
        let Some(user) = user_id else { return Ok(()) };
        return menu::start(&bot, message.chat.id, user, &state.command_service).await;
    }
    let Some(view) = command_view(&command, user_id, &state.command_service) else {
        bot.send_message(message.chat.id, ACCESS_DENIED).await?;
        return Ok(());
    };
    let command = match command.into_bot_command() {
        Ok(command) => command,
        Err(error) => {
            bot.send_message(message.chat.id, error.to_string()).await?;
            return Ok(());
        }
    };

    if command.action_risk() == ActionRisk::Dangerous
        || matches!(command, BotCommand::RemoveDownload { .. })
    {
        let Some(user) = user_id else {
            bot.send_message(message.chat.id, ACCESS_DENIED).await?;
            return Ok(());
        };
        return ask_confirmation(&bot, &state, message.chat.id, user, command).await;
    }

    execute_and_reply(&bot, &message, command, view, &state.command_service, &me).await
}

fn command_view(
    command: &TelegramCommand,
    user: Option<u64>,
    service: &CommandService,
) -> Option<View> {
    match (command, user) {
        (TelegramCommand::SelectStop, Some(user)) if service.permits(Permission::StopDownload) => {
            Some(View::stop_picker(user, 0))
        }
        (TelegramCommand::SelectRemove { delete_data }, Some(user))
            if service.permits(Permission::RemoveDownload) =>
        {
            Some(View::remove_picker(user, 0, *delete_data))
        }
        (TelegramCommand::SelectStop | TelegramCommand::SelectRemove { .. }, _) => None,
        _ => Some(View::default()),
    }
}

async fn ask_confirmation(
    bot: &Bot,
    state: &RuntimeState,
    chat: teloxide::types::ChatId,
    user: u64,
    command: BotCommand,
) -> HandlerResult {
    if let Err(error) = state.command_service.authorize(&command) {
        return send_app_error(bot, chat, &error).await;
    }
    let (text, keyboard) = if let BotCommand::RemoveDownload { id, delete_data } = &command {
        match removal::prompt(&state.command_service, id, *delete_data).await {
            Ok(Some(prompt)) => prompt,
            Ok(None) => {
                bot.send_message(chat, removal::STALE).await?;
                return Ok(());
            }
            Err(error) => return send_app_error(bot, chat, &error).await,
        }
    } else {
        (
            format_confirmation(&command, state.command_service.rescan_restarts_server()),
            InlineKeyboardMarkup::new([[
                InlineKeyboardButton::callback("Confirm", CONFIRM_CALLBACK),
                InlineKeyboardButton::callback("Cancel", CANCEL_CALLBACK),
            ]]),
        )
    };
    let message = bot.send_message(chat, text).reply_markup(keyboard).await?;
    state.confirmations.lock().expect("confirmation store lock must not be poisoned").insert(
        ConfirmationKey { chat_id: chat.0, message_id: message.id.0 },
        user,
        command,
        Instant::now(),
    );
    Ok(())
}

mod menu;
mod removal;

#[derive(Debug, PartialEq, Eq)]
enum Callback {
    Menu(menu::Action),
    Downloads(View),
    Details(View, DownloadId),
    Stop(DownloadId),
    Remove(DownloadId, bool),
    KeepFiles,
    Confirmation(bool),
}

fn parse_callback(
    policy: &TelegramAccessPolicy,
    chat: i64,
    user: u64,
    data: &str,
) -> Result<Callback, &'static str> {
    if !policy.is_allowed(chat, Some(user)) {
        return Err(ACCESS_DENIED);
    }
    if data.starts_with("menu:") {
        return menu::Action::parse(data, user).map(Callback::Menu);
    }
    if let Some((kind, rest)) = data.split_once(':')
        && matches!(kind, "stop" | "picker" | "rm" | "keep" | "remove-page" | "keep-page")
    {
        let (owner, value) = rest.split_once(':').ok_or("Invalid button.")?;
        if u64::from_str_radix(owner, 16) != Ok(user) {
            return Err(ACCESS_DENIED);
        }
        if matches!(kind, "picker" | "remove-page" | "keep-page") {
            let page = value.parse().map_err(|_| "Invalid page.")?;
            let view = if kind == "picker" {
                View::stop_picker(user, page)
            } else {
                View::remove_picker(user, page, kind == "remove-page")
            };
            return Ok(Callback::Downloads(view));
        }
        let id = DownloadId::new(value).map_err(|_| "Invalid download.")?;
        return Ok(if kind == "stop" {
            Callback::Stop(id)
        } else {
            Callback::Remove(id, kind == "rm")
        });
    }
    if let Some((view, id)) = View::parse_item(data) {
        return Ok(Callback::Details(view, id));
    }
    match data {
        KEEP_CALLBACK => Ok(Callback::KeepFiles),
        CONFIRM_CALLBACK => Ok(Callback::Confirmation(true)),
        CANCEL_CALLBACK => Ok(Callback::Confirmation(false)),
        _ => View::parse(data).map(Callback::Downloads).ok_or("Invalid button."),
    }
}

async fn update_downloads(
    bot: &Bot,
    query: CallbackQuery,
    chat_id: teloxide::types::ChatId,
    message_id: MessageId,
    view: View,
    selection: Option<DownloadId>,
    service: &CommandService,
) -> HandlerResult {
    let downloads = match service.execute(BotCommand::ListDownloads).await {
        Ok(CommandResponse::Downloads(downloads)) => downloads,
        Ok(_) => unreachable!("ListDownloads always returns downloads"),
        Err(error) => {
            log_app_error(&error);
            return answer_callback(bot, query, format_app_error(&error), true).await;
        }
    };
    let page = match selection {
        Some(id) => view.details(&downloads, &id, query.from.id.0, service),
        None => view.render(&downloads),
    };
    let keyboard = menu::with_home(page.keyboard, query.from.id.0);
    match bot.edit_message_text(chat_id, message_id, page.text).reply_markup(keyboard).await {
        Ok(_) => {
            bot.answer_callback_query(query.id).await?;
        }
        Err(teloxide::RequestError::Api(teloxide::ApiError::MessageNotModified)) => {
            answer_callback(bot, query, "Up to date.", false).await?;
        }
        Err(error) => {
            answer_callback(
                bot,
                query,
                "Could not update this message. Run the command again.",
                true,
            )
            .await?;
            return Err(error.into());
        }
    }
    Ok(())
}

async fn stop_selected(service: &CommandService, id: DownloadId) -> Result<String, AppError> {
    let command = BotCommand::StopDownload { id: id.clone() };
    service.authorize(&command)?;
    let CommandResponse::Downloads(downloads) = service.execute(BotCommand::ListDownloads).await?
    else {
        unreachable!("ListDownloads always returns downloads")
    };
    let Some(download) = downloads.iter().find(|row| row.id() == &id && is_active(row.state()))
    else {
        return Ok("That download is no longer active. Use /stop to choose again.".to_owned());
    };
    service.execute(command).await?;
    Ok(format!("Stopped {}", crate::format::truncate_utf16(download.name().to_owned(), 180)))
}

// Keep only the browser and menu navigation after consuming an action.
fn return_keyboard(keyboard: Option<&InlineKeyboardMarkup>) -> InlineKeyboardMarkup {
    let mut result = InlineKeyboardMarkup::default();
    for button in keyboard.into_iter().flat_map(|kb| kb.inline_keyboard.iter().flatten()) {
        if let InlineKeyboardButtonKind::CallbackData(data) = &button.kind
            && (View::parse(data).is_some()
                || (data.starts_with("menu:") && data.ends_with(":home")))
        {
            result.inline_keyboard.push(vec![button.clone()]);
        }
    }
    result
}

fn has_button(keyboard: &InlineKeyboardMarkup, data: &str) -> bool {
    keyboard
        .inline_keyboard
        .iter()
        .flatten()
        .any(|b| matches!(&b.kind, InlineKeyboardButtonKind::CallbackData(value) if value == data))
}

fn checked_callback(
    policy: &TelegramAccessPolicy,
    chat: i64,
    user: u64,
    data: &str,
    keyboard: Option<&InlineKeyboardMarkup>,
) -> Result<Callback, &'static str> {
    let callback = parse_callback(policy, chat, user, data)?;
    // A client can send callback data that was never offered on this message.
    let keyboard =
        keyboard.filter(|kb| has_button(kb, data)).ok_or("This button is no longer available.")?;
    menu::check_owner(keyboard, user)?;
    log::debug!("Telegram callback passed access and button validation");
    Ok(callback)
}

fn original_keyboard<'a>(message: &'a Message, me: &Me) -> Option<&'a InlineKeyboardMarkup> {
    if message.forward_origin().is_some() || message.from.as_ref()?.id != me.id {
        return None;
    }
    message.reply_markup()
}

async fn handle_callback(
    bot: Bot,
    me: Me,
    query: CallbackQuery,
    state: Arc<RuntimeState>,
) -> HandlerResult {
    log::debug!("Telegram callback received");
    let Some(message) = query.message.as_ref() else {
        answer_callback(&bot, query, "Confirmation is no longer available.", true).await?;
        return Ok(());
    };
    if !message.chat().is_private()
        && !group_access(&bot, &me, &state.access_policy, message.chat(), &query.from).await
    {
        return answer_callback(&bot, query, ACCESS_DENIED, true).await;
    }
    let chat_id = message.chat().id;
    let message_id = message.id();
    let user_id = query.from.id.0;
    let data = query.data.as_deref().unwrap_or_default();
    let keyboard = message.regular_message().and_then(|msg| original_keyboard(msg, &me));
    if data.starts_with(menu::LAUNCHER_PREFIX) {
        let trusted_message =
            message.regular_message().is_none() || keyboard.is_some_and(|kb| has_button(kb, data));
        if message.chat().is_private()
            || !trusted_message
            || !menu::verified_launcher(&bot, chat_id, message_id, data)
        {
            return answer_callback(&bot, query, "This button is no longer available.", true).await;
        }
        return menu::tap(&bot, &me, query, &state, menu::Action::Open).await;
    }
    let callback = match checked_callback(&state.access_policy, chat_id.0, user_id, data, keyboard)
    {
        Ok(callback) => callback,
        Err(reason) => return answer_callback(&bot, query, reason, true).await,
    };

    let confirm = match callback {
        Callback::Menu(action) => return menu::tap(&bot, &me, query, &state, action).await,
        Callback::Remove(id, delete_data) => {
            bot.answer_callback_query(query.id).await?;
            ask_confirmation(
                &bot,
                &state,
                chat_id,
                user_id,
                BotCommand::RemoveDownload { id, delete_data },
            )
            .await?;
            bot.edit_message_reply_markup(chat_id, message_id)
                .reply_markup(return_keyboard(keyboard))
                .await?;
            return Ok(());
        }
        Callback::KeepFiles => true,
        Callback::Stop(id) => {
            bot.answer_callback_query(query.id).await?;
            let text = match stop_selected(&state.command_service, id).await {
                Ok(text) => text,
                Err(error) => {
                    log_app_error(&error);
                    format_app_error(&error).to_owned()
                }
            };
            bot.edit_message_text(chat_id, message_id, text)
                .reply_markup(return_keyboard(keyboard))
                .await?;
            return Ok(());
        }
        Callback::Details(view, id) => {
            return update_downloads(
                &bot,
                query,
                chat_id,
                message_id,
                view,
                Some(id),
                &state.command_service,
            )
            .await;
        }
        Callback::Downloads(view) => {
            return update_downloads(
                &bot,
                query,
                chat_id,
                message_id,
                view,
                None,
                &state.command_service,
            )
            .await;
        }
        Callback::Confirmation(confirm) => confirm,
    };
    handle_confirmation(
        &bot,
        query,
        &state,
        ConfirmationKey { chat_id: chat_id.0, message_id: message_id.0 },
        confirm,
    )
    .await
}

async fn handle_confirmation(
    bot: &Bot,
    query: CallbackQuery,
    state: &RuntimeState,
    key: ConfirmationKey,
    confirm: bool,
) -> HandlerResult {
    let chat_id = teloxide::types::ChatId(key.chat_id);
    let message_id = MessageId(key.message_id);
    let user_id = query.from.id.0;
    let keep_files = query.data.as_deref() == Some(KEEP_CALLBACK);
    let resolution = state
        .confirmations
        .lock()
        .expect("confirmation store lock must not be poisoned")
        .resolve(key, user_id, confirm, Instant::now());

    match resolution {
        ConfirmationResolution::Confirmed(command) => {
            answer_callback(bot, query, "Confirmed.", false).await?;
            clear_keyboard(bot, chat_id, message_id).await?;
            let text = match removal::execute_confirmed(&state.command_service, command, keep_files)
                .await
            {
                Ok(text) => text,
                Err(error) => {
                    log_app_error(&error);
                    format_app_error(&error).to_owned()
                }
            };
            bot.edit_message_text(chat_id, message_id, text).await?;
        }
        ConfirmationResolution::Canceled => {
            answer_callback(bot, query, "Canceled.", false).await?;
            clear_keyboard(bot, chat_id, message_id).await?;
            bot.edit_message_text(chat_id, message_id, "Action canceled.").await?;
        }
        ConfirmationResolution::Expired => {
            answer_callback(bot, query, "Confirmation expired.", true).await?;
            clear_keyboard(bot, chat_id, message_id).await?;
            bot.edit_message_text(chat_id, message_id, "Confirmation expired.").await?;
        }
        ConfirmationResolution::Forbidden => {
            answer_callback(bot, query, ACCESS_DENIED, true).await?;
        }
        ConfirmationResolution::Missing => {
            answer_callback(bot, query, "Confirmation is no longer available.", true).await?;
            clear_keyboard(bot, chat_id, message_id).await?;
        }
    }
    Ok(())
}

async fn execute_and_reply(
    bot: &Bot,
    message: &Message,
    command: BotCommand,
    view: View,
    command_service: &CommandService,
    me: &Me,
) -> HandlerResult {
    let chat_id = message.chat.id;
    let text = match command_service.execute(command).await {
        Ok(CommandResponse::Help { available }) => crate::format::format_help(
            &available,
            (!message.chat.is_private()).then(|| me.username()),
        ),
        Ok(CommandResponse::Downloads(downloads)) => {
            let page = view.render(&downloads);
            let keyboard = if let Some(user) = &message.from {
                menu::with_home(page.keyboard, user.id.0)
            } else {
                page.keyboard
            };
            bot.send_message(chat_id, page.text).reply_markup(keyboard).await?;
            return Ok(());
        }
        Ok(response) => format_command_response(&response),
        Err(error) => {
            log_app_error(&error);
            format_app_error(&error).to_owned()
        }
    };
    bot.send_message(chat_id, text).await?;
    Ok(())
}

async fn send_app_error(
    bot: &Bot,
    chat_id: teloxide::types::ChatId,
    error: &AppError,
) -> HandlerResult {
    log_app_error(error);
    bot.send_message(chat_id, format_app_error(error)).await?;
    Ok(())
}

fn log_app_error(error: &AppError) {
    match error {
        AppError::Unauthorized { permission } => {
            log::debug!("Telegram permission denied: {permission:?}");
        }
        AppError::CapabilityFailed { capability, .. } => {
            log::error!("Telegram command failed: {capability:?}");
        }
        AppError::MissingCapability { capability } => {
            log::warn!("Telegram capability unavailable: {capability:?}");
        }
        AppError::WorkloadRejected { .. } => log::warn!("Telegram workload operation rejected"),
    }
}

async fn answer_callback(
    bot: &Bot,
    query: CallbackQuery,
    text: &'static str,
    show_alert: bool,
) -> HandlerResult {
    if text == ACCESS_DENIED {
        log::debug!("Telegram callback access denied");
    }
    bot.answer_callback_query(query.id).text(text).show_alert(show_alert).await?;
    Ok(())
}

async fn clear_keyboard(
    bot: &Bot,
    chat_id: teloxide::types::ChatId,
    message_id: MessageId,
) -> HandlerResult {
    bot.edit_message_reply_markup(chat_id, message_id)
        .reply_markup(InlineKeyboardMarkup::default())
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn telegram_errors_do_not_echo_response_data() {
        let error = teloxide::RequestError::InvalidJson {
            source: std::sync::Arc::new(serde_json::from_str::<bool>("private").unwrap_err()),
            raw: "private".into(),
        };
        assert_eq!(super::telegram_error(&error), "invalid Telegram response");
        assert!(
            super::telegram_error(&teloxide::ApiError::TerminatedByOtherGetUpdates.into())
                .contains("another process")
        );
    }

    use super::*;

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn unavailable_binding_never_retries_on_default_route() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        for (address, interface) in
            [(Some("192.0.2.123".parse().unwrap()), None), (None, Some("rb-missing0"))]
        {
            let bot =
                build_bot("test", address, interface).unwrap().set_api_url(url.parse().unwrap());
            assert!(bot.get_me().await.is_err());
            assert_eq!(listener.accept().unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        }
    }

    #[test]
    fn download_callbacks_require_access_and_only_accept_view_parameters() {
        let policy = TelegramAccessPolicy::new([], [42]);
        let data = "downloads:Active:1";
        assert_eq!(parse_callback(&policy, 1, 7, data), Err(ACCESS_DENIED));
        assert!(matches!(parse_callback(&policy, 1, 42, data), Ok(Callback::Downloads(_))));
        for invalid in ["downloads:remove:0", "downloads:Active:-1", "downloads:Active:1:stop"] {
            assert!(parse_callback(&policy, 1, 42, invalid).is_err());
        }
        assert_eq!(
            parse_callback(&policy, 1, 42, CONFIRM_CALLBACK),
            Ok(Callback::Confirmation(true))
        );
    }

    #[test]
    fn confirmation_callbacks_require_the_original_keyboard() {
        let policy = TelegramAccessPolicy::new([1], []);
        let picker = View::stop_picker(42, 0).render(&[]);
        let confirmation = InlineKeyboardMarkup::new([[
            InlineKeyboardButton::callback("Confirm", CONFIRM_CALLBACK),
            InlineKeyboardButton::callback("Cancel", CANCEL_CALLBACK),
        ]]);
        for (data, confirm) in [(CONFIRM_CALLBACK, true), (CANCEL_CALLBACK, false)] {
            assert!(checked_callback(&policy, 1, 7, data, Some(&picker.keyboard)).is_err());
            assert!(checked_callback(&policy, 1, 7, data, None).is_err());
            assert_eq!(
                checked_callback(&policy, 1, 42, data, Some(&confirmation)),
                Ok(Callback::Confirmation(confirm))
            );
        }
    }

    #[test]
    fn dispatcher_schema_can_be_constructed() {
        let _handler = handler_tree();
    }
}

#[cfg(test)]
mod stop_tests;

#[cfg(test)]
mod group_tests;

#[cfg(test)]
mod menu_tests;
