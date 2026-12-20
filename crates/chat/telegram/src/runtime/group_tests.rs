//! Exercise group access against synthetic Telegram updates and a local Bot API.
use super::*;
use routerbot_app::{AuthzService, CapabilityRegistry};
use serde_json::json;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread,
};

fn identity() -> Me {
    serde_json::from_value(json!({
        "id": 123, "first_name": "Test", "username": "ExampleBot", "is_bot": true,
        "can_join_groups": true, "can_read_all_group_messages": false,
        "supports_inline_queries": false, "has_main_web_app": false
    }))
    .unwrap()
}

fn group_message(text: &str) -> Message {
    serde_json::from_value(json!({
        "message_id": 1, "date": 123_456,
        "from": {"id": 7, "first_name": "Test", "is_bot": false},
        "chat": {"id": -10, "type": "group", "title": "Test"},
        "text": text
    }))
    .unwrap()
}

#[test]
fn group_commands_require_the_exact_bot_name() {
    for name in
        ["start", "help", "status", "downloads", "add", "stop", "remove", "rescan", "reboot"]
    {
        assert!(addressed_to(&format!("/{name}@examplebot arg"), "ExampleBot"));
        assert!(!addressed_to(&format!("/{name}"), "ExampleBot"));
    }
    for text in [
        "hello",
        "magnet:?xt=a",
        "/help@OtherBot",
        "/add link@ExampleBot",
        "/help@",
        "/@ExampleBot",
    ] {
        assert!(!addressed_to(text, "ExampleBot"));
    }
}

#[tokio::test]
async fn ignores_unaddressed_anonymous_and_privacy_disabled_updates() {
    let mut policy = TelegramAccessPolicy::default();
    policy.allow_group_users(-10, [7]);
    let adapter = TelegramAdapter::new(
        "test",
        CommandService::new(
            CapabilityRegistry::new(),
            AuthzService::allow_permissions([Permission::ViewHelp]),
        ),
        policy,
    );
    let bot = adapter.bot.set_api_url("http://127.0.0.1:1".parse().unwrap());
    for text in ["/help", "/help@OtherBot", "magnet:?xt=a", "ordinary reply"] {
        handle_message(bot.clone(), identity(), group_message(text), adapter.state.clone())
            .await
            .unwrap();
    }
    let mut anonymous = group_message("/help@ExampleBot");
    anonymous.sender_chat = Some(anonymous.chat.clone());
    handle_message(bot.clone(), identity(), anonymous, adapter.state.clone()).await.unwrap();
    let mut me = identity();
    me.can_read_all_group_messages = true;
    handle_message(bot, me, group_message("/help@ExampleBot"), adapter.state).await.unwrap();
}

#[tokio::test]
async fn verifies_live_membership_for_each_all_member_action() {
    let mut policy = TelegramAccessPolicy::default();
    policy.allow_all_members(-10);
    let message = group_message("/reboot@ExampleBot");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let bot = Bot::new("test").set_api_url(url.parse().unwrap());
    let server = thread::spawn(move || {
        for status in ["member", "left", "kicked"] {
            let result =
                json!({"status":status,"user":{"id":7,"first_name":"Test","is_bot":false}});
            respond(&listener, "getchatmember", &result);
        }
    });
    for expected in [true, false, false] {
        assert_eq!(
            group_access(&bot, &identity(), &policy, &message.chat, message.from.as_ref().unwrap())
                .await,
            expected
        );
    }
    server.join().unwrap();
    assert!(
        !group_access(&bot, &identity(), &policy, &message.chat, message.from.as_ref().unwrap())
            .await
    );
}

#[test]
fn group_controls_retain_ownership_and_help_lists_enabled_actions() {
    let mut policy = TelegramAccessPolicy::default();
    policy.allow_all_members(-10);
    let data = "stop:7:abc";
    let keyboard = InlineKeyboardMarkup::new([[InlineKeyboardButton::callback("Stop", data)]]);
    assert!(matches!(
        checked_callback(&policy, -10, 7, data, Some(&keyboard)),
        Ok(Callback::Stop(_))
    ));
    assert_eq!(checked_callback(&policy, -10, 8, data, Some(&keyboard)), Err(ACCESS_DENIED));
    assert_eq!(checked_callback(&policy, -11, 7, data, Some(&keyboard)), Err(ACCESS_DENIED));
    let help = crate::format::format_help(
        &[
            Permission::AddTorrent,
            Permission::StopDownload,
            Permission::RemoveDownload,
            Permission::RebootDevice,
            Permission::RescanMedia,
        ],
        Some("ExampleBot"),
    );
    for command in ["add", "stop", "remove", "reboot", "rescan"] {
        assert!(help.contains(&format!("/{command}@ExampleBot")));
    }
    assert!(!help.contains(".torrent"));
}

fn respond(listener: &TcpListener, method: &str, result: &serde_json::Value) -> serde_json::Value {
    let (mut stream, _) = listener.accept().unwrap();
    let mut reader = BufReader::new(&mut stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert!(line.to_ascii_lowercase().contains(method));
    let mut size = 0;
    loop {
        line.clear();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            size = value.trim().parse().unwrap();
        }
    }
    let mut data = vec![0; size];
    reader.read_exact(&mut data).unwrap();
    let body = json!({"ok":true,"result":result}).to_string();
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
    serde_json::from_slice(&data).unwrap()
}

#[tokio::test]
async fn ordinary_member_can_request_reboot_but_only_the_requester_can_confirm() {
    let mut policy = TelegramAccessPolicy::default();
    policy.allow_all_members(-10);
    let adapter = TelegramAdapter::new(
        "test",
        CommandService::new(
            CapabilityRegistry::new(),
            AuthzService::allow_permissions([Permission::RebootDevice]),
        ),
        policy,
    );
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let bot = adapter.bot.set_api_url(url.parse().unwrap());
    let server = thread::spawn(move || {
        let member = json!({"status":"member","user":{"id":7,"first_name":"Test","is_bot":false}});
        let lookup = respond(&listener, "getchatmember", &member);
        assert_eq!(lookup["user_id"], 7);
        let prompt = respond(&listener, "sendmessage", &json!(group_message("Confirm")));
        assert_eq!(prompt["chat_id"], -10);
        assert!(prompt["reply_markup"].to_string().contains(CONFIRM_CALLBACK));
    });
    handle_message(bot, identity(), group_message("/reboot@ExampleBot"), adapter.state.clone())
        .await
        .unwrap();
    server.join().unwrap();
    let key = ConfirmationKey { chat_id: -10, message_id: 1 };
    let mut store = adapter.state.confirmations.lock().unwrap();
    assert!(matches!(
        store.resolve(key, 8, true, Instant::now()),
        ConfirmationResolution::Forbidden
    ));
    assert!(matches!(
        store.resolve(key, 7, true, Instant::now()),
        ConfirmationResolution::Confirmed(BotCommand::RebootDevice)
    ));
}
