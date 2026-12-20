//! Exercise Telegram menus across the actual message and callback handlers.
use super::{
    group_tests::{group_message, identity, respond},
    stop_tests::MockDownloads,
    *,
};
use routerbot_app::{AuthzService, CapabilityRegistry};
use serde_json::{Value, json};
use std::{net::TcpListener, thread};

fn setup() -> (Bot, Arc<RuntimeState>, TcpListener) {
    let mut policy = TelegramAccessPolicy::new([], [7]);
    policy.allow_group_users(-10, [7, 8]);
    let adapter = TelegramAdapter::new(
        "test",
        CommandService::new(
            CapabilityRegistry::new().with_downloads(MockDownloads::default()),
            AuthzService::allow_permissions([
                Permission::ViewHelp,
                Permission::ViewStatus,
                Permission::ListDownloads,
                Permission::AddTorrent,
            ]),
        ),
        policy,
    );
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    (adapter.bot.set_api_url(url.parse().unwrap()), adapter.state, listener)
}

fn outgoing(request: &Value) -> Value {
    let mut message = json!(group_message("Menu"));
    message["from"] = json!(identity().user);
    if request["chat_id"] == 7 {
        message["chat"] = json!({"id":7, "type":"private", "first_name":"Test"});
    }
    message["reply_markup"] = request["reply_markup"].clone();
    message
}

fn tap(user: u64, message: &Value, data: &str) -> CallbackQuery {
    serde_json::from_value(json!({
        "id":"query", "chat_instance":"test",
        "from":{"id":user, "is_bot":false, "first_name":"Test"},
        "message":message, "data":data
    }))
    .unwrap()
}

async fn start(
    bot: &Bot,
    state: &Arc<RuntimeState>,
    listener: TcpListener,
    group: bool,
) -> (TcpListener, Value) {
    let input = if group {
        group_message("/start@ExampleBot")
    } else {
        let mut private = json!(group_message("/start"));
        private["chat"] = json!({"id":7,"type":"private","first_name":"Test"});
        serde_json::from_value(private).unwrap()
    };
    let server = thread::spawn(move || {
        let request = respond(&listener, "sendmessage", &json!(group_message("Menu")));
        (listener, outgoing(&request))
    });
    handle_message(bot.clone(), identity(), input, state.clone()).await.unwrap();
    server.join().unwrap()
}

#[tokio::test]
async fn shared_group_launcher_creates_separate_personal_menus() {
    let (bot, state, listener) = setup();
    let (listener, launcher) = start(&bot, &state, listener, true).await;
    assert_eq!(launcher["reply_markup"]["inline_keyboard"][0][0]["text"], "Open Routerbot");
    let server = thread::spawn(move || {
        for user in [7, 8] {
            respond(&listener, "answercallbackquery", &json!(true));
            let request = respond(&listener, "sendmessage", &json!(group_message("Controls")));
            assert_eq!(request["chat_id"], -10);
            let keyboard = request["reply_markup"].to_string();
            for action in ["downloads", "status", "add", "help"] {
                assert!(keyboard.contains(&format!("menu:{user}:{action}")));
            }
            assert!(!keyboard.contains("reboot"));
            assert!(!keyboard.contains("rescan"));
        }
        let denied = respond(&listener, "answercallbackquery", &json!(true));
        assert_eq!(denied["text"], ACCESS_DENIED);
    });
    for user in [7, 8, 9] {
        handle_callback(
            bot.clone(),
            identity(),
            tap(user, &launcher, "menu:open:-10"),
            state.clone(),
        )
        .await
        .unwrap();
    }
    server.join().unwrap();
}

#[tokio::test]
async fn private_start_opens_downloads_and_returns_to_menu() {
    let (bot, state, listener) = setup();
    let (listener, personal) = start(&bot, &state, listener, false).await;
    let server = thread::spawn(move || {
        let request = respond(&listener, "editmessagetext", &json!(group_message("Downloads")));
        respond(&listener, "answercallbackquery", &json!(true));
        (listener, outgoing(&request))
    });
    handle_callback(bot.clone(), identity(), tap(7, &personal, "menu:7:downloads"), state.clone())
        .await
        .unwrap();
    let (listener, page) = server.join().unwrap();
    let server = thread::spawn(move || {
        respond(&listener, "answercallbackquery", &json!(true));
        let result = respond(&listener, "editmessagetext", &json!(group_message("Menu")));
        assert_eq!(result["reply_markup"], personal["reply_markup"]);
    });
    handle_callback(bot, identity(), tap(7, &page, "menu:7:home"), state).await.unwrap();
    server.join().unwrap();
}

#[tokio::test]
async fn rejects_forwarded_or_stale_controls_and_other_users() {
    let (bot, state, listener) = setup();
    let mut message = outgoing(&json!({"reply_markup":{"inline_keyboard":[[
        {"text":"Reboot", "callback_data":"menu:7:reboot"},
        {"text":"Status", "callback_data":"menu:7:status"}
    ]]}}));
    let server = thread::spawn(move || {
        for expected in [
            ACCESS_DENIED,
            "This action is no longer available.",
            "This button is no longer available.",
            "This button is no longer available.",
        ] {
            let reply = respond(&listener, "answercallbackquery", &json!(true));
            assert_eq!(reply["text"], expected);
        }
    });
    for (user, data) in [(8, "menu:7:status"), (7, "menu:7:reboot"), (7, "menu:7:add")] {
        handle_callback(bot.clone(), identity(), tap(user, &message, data), state.clone())
            .await
            .unwrap();
    }
    message["forward_origin"] =
        json!({"type":"hidden_user","date":123_456,"sender_user_name":"Test"});
    handle_callback(bot, identity(), tap(7, &message, "menu:7:status"), state).await.unwrap();
    server.join().unwrap();
}

#[test]
fn shared_download_pages_keep_the_requester_through_navigation() {
    let mut policy = TelegramAccessPolicy::default();
    policy.allow_group_users(-10, [7, 8]);
    let keyboard = menu::with_home(View::default().render(&[]).keyboard, 7);
    for kb in [&keyboard, &return_keyboard(Some(&keyboard))] {
        assert!(has_button(kb, "menu:7:home"));
        assert_eq!(
            checked_callback(&policy, -10, 8, "downloads:All:0", Some(kb)),
            Err(ACCESS_DENIED)
        );
        assert!(checked_callback(&policy, -10, 7, "downloads:All:0", Some(kb)).is_ok());
    }
    assert!(parse_callback(&policy, -10, 7, "menu:open:-11").is_err());
}

#[tokio::test]
async fn registers_start_once_and_keeps_private_shortcuts() {
    let (bot, _, listener) = setup();
    let server = thread::spawn(move || {
        let old = json!({"command":"status","description":"Show status"});
        let scope = json!({"type":"all_private_chats"});
        let lookup = respond(&listener, "getmycommands", &json!([old]));
        assert_eq!(lookup["scope"], scope);
        let update = respond(&listener, "setmycommands", &json!(true));
        assert_eq!(update["scope"], scope);
        assert_eq!(update["commands"][0]["command"], "start");
        assert_eq!(update["commands"][1], old);
        respond(&listener, "getmycommands", &update["commands"]);
    });
    menu::register(&bot).await.unwrap();
    menu::register(&bot).await.unwrap();
    server.join().unwrap();
}

#[tokio::test]
async fn group_add_offers_the_addressed_command_and_a_way_back() {
    let (bot, state, listener) = setup();
    let personal = outgoing(&json!({"reply_markup":{"inline_keyboard":[[
        {"text":"Add", "callback_data":"menu:7:add"}
    ]]}}));
    let server = thread::spawn(move || {
        respond(&listener, "answercallbackquery", &json!(true));
        let edit = respond(&listener, "editmessagetext", &json!(group_message("Add")));
        let rows = &edit["reply_markup"]["inline_keyboard"];
        assert_eq!(rows[0][0]["copy_text"]["text"], "/add@ExampleBot");
        assert_eq!(rows[1][0]["callback_data"], "menu:7:home");
    });
    handle_callback(bot, identity(), tap(7, &personal, "menu:7:add"), state).await.unwrap();
    server.join().unwrap();
}
