//! Exercise group access against synthetic Telegram updates and a local Bot API.
use super::*;
use routerbot_app::{AuthzService, BoxFuture, CapabilityRegistry, DeviceControl};
use serde_json::json;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::Duration,
};

pub(super) fn identity() -> Me {
    serde_json::from_value(json!({
        "id": 123, "first_name": "Test", "username": "ExampleBot", "is_bot": true,
        "can_join_groups": true, "can_read_all_group_messages": false,
        "supports_inline_queries": false, "has_main_web_app": false
    }))
    .unwrap()
}

pub(super) fn group_message(text: &str) -> Message {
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

pub(super) fn respond(
    listener: &TcpListener,
    method: &str,
    result: &serde_json::Value,
) -> serde_json::Value {
    let timeout = Duration::from_secs(5);
    let deadline = Instant::now() + timeout;
    listener.set_nonblocking(true).unwrap();
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "timed out waiting for {method}");
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("accepting {method}: {error}"),
        }
    };
    stream.set_nonblocking(false).unwrap();
    stream.set_read_timeout(Some(timeout)).unwrap();
    stream.set_write_timeout(Some(timeout)).unwrap();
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
    let body = if result.is_null() {
        json!({"ok":false, "error_code":400, "description":"Bad Request: user not found"})
    } else {
        json!({"ok":true,"result":result})
    }
    .to_string();
    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
    if data.is_empty() {
        return json!({});
    }
    serde_json::from_slice(&data).unwrap()
}

#[derive(Clone, Default)]
struct MockDevice(Arc<AtomicUsize>);

impl DeviceControl for MockDevice {
    fn reboot(&self) -> BoxFuture<'_, Result<(), AppError>> {
        Box::pin(async {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    }

    fn uptime(&self) -> BoxFuture<'_, Result<Option<Duration>, AppError>> {
        panic!("confirmation should not query uptime")
    }
}

fn confirmation(user: u64, message: &serde_json::Value) -> CallbackQuery {
    serde_json::from_value(json!({
        "id": "test", "chat_instance": "group",
        "from": {"id": user, "first_name":"Test", "is_bot":false},
        "message": message, "data": CONFIRM_CALLBACK
    }))
    .unwrap()
}

fn check_tap(listener: &TcpListener, user: u64, status: Option<&str>, expected: &str) {
    let member = match status {
        Some(status) => json!({
            "status":status, "user":{"id":user,"first_name":"Test","is_bot":false}
        }),
        None => serde_json::Value::Null,
    };
    let lookup = respond(listener, "getchatmember", &member);
    assert_eq!(lookup["chat_id"], -10);
    assert_eq!(lookup["user_id"], user);
    let answer = respond(listener, "answercallbackquery", &json!(true));
    assert_eq!(answer["text"], expected);
}

#[tokio::test]
async fn ordinary_member_can_request_reboot_but_only_the_requester_can_confirm() {
    let mut policy = TelegramAccessPolicy::default();
    policy.allow_all_members(-10);
    let device = MockDevice::default();
    let adapter = TelegramAdapter::new(
        "test",
        CommandService::new(
            CapabilityRegistry::new().with_device(device.clone()),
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
        let mut message = json!(group_message("Confirm"));
        message["reply_markup"] = prompt["reply_markup"].clone();
        message["from"] = json!(identity().user);
        (listener, message)
    });
    handle_message(
        bot.clone(),
        identity(),
        group_message("/reboot@ExampleBot"),
        adapter.state.clone(),
    )
    .await
    .unwrap();
    let (listener, message) = server.join().unwrap();

    // All four taps target the same pending confirmation.
    let server = thread::spawn(move || {
        check_tap(&listener, 8, Some("member"), ACCESS_DENIED);
        check_tap(&listener, 7, Some("left"), ACCESS_DENIED);
        check_tap(&listener, 7, None, ACCESS_DENIED);
        check_tap(&listener, 7, Some("member"), "Confirmed.");
        let edited = json!(group_message("Updated"));
        respond(&listener, "editmessagereplymarkup", &edited);
        respond(&listener, "editmessagetext", &edited);
    });
    for user in [8, 7, 7] {
        handle_callback(
            bot.clone(),
            identity(),
            confirmation(user, &message),
            adapter.state.clone(),
        )
        .await
        .unwrap();
        assert_eq!(device.0.load(Ordering::SeqCst), 0);
    }
    handle_callback(bot, identity(), confirmation(7, &message), adapter.state).await.unwrap();
    server.join().unwrap();
    assert_eq!(device.0.load(Ordering::SeqCst), 1);
}
