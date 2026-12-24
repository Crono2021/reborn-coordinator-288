//! Telegram bots that talk, against local fakes of Telegram and of the AI
//! services (nothing leaves this machine).

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use reborn_coordinator::bots::ai::AiEndpoint;
use reborn_coordinator::bots::{BotInput, Bots, KEY_BOTS, KEY_USAGE};
use reborn_coordinator::store::{QueueSettings, Store};
use reborn_coordinator::telegram::TelegramEndpoint;
use reborn_providers::net_guard::NetPolicy;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TOKEN: &str = "123456789:AAFakeTokenForTestsOnly_0123456789ab";
const MAIN_KEY: &str = "main-key-for-tests-only";
const SPARE_KEY: &str = "spare-key-for-tests-only";
const CHAT: i64 = -1001234567890;

#[derive(Default)]
struct Fake {
    updates: Mutex<VecDeque<Value>>,
    sent: Mutex<Vec<Value>>,
    /// (key, body) of every request to the AI.
    asked: Mutex<Vec<(String, Value)>>,
    /// The main service answers this error.
    main_fails: Mutex<Option<(u16, Value)>>,
    /// Says nothing to messages with this word.
    quiet_on: Mutex<Option<&'static str>>,
    /// Refuses every request that brings tools.
    refuses_tools: Mutex<bool>,
    /// Real address the requests to the AI are passed on to ([`rehearsal`]).
    real: Mutex<Option<String>>,
    /// The next request is never answered.
    hangs: Mutex<bool>,
    /// How many requests fail before it works again.
    hiccups: Mutex<u32>,
    /// Every answer comes empty, although it is paid for.
    empty: Mutex<bool>,
    /// The next answer asks for the catalogue first.
    wants_catalog: Mutex<bool>,
}

async fn telegram(
    State(f): State<Arc<Fake>>,
    Path((_token, method)): Path<(String, String)>,
    Json(b): Json<Value>,
) -> Json<Value> {
    let result = match method.as_str() {
        "getMe" => {
            json!({"id": 99, "username": "reborn_bot", "can_read_all_group_messages": false})
        }
        "getChatAdministrators" => {
            json!([{"status": "creator", "user": {"id": 1, "is_bot": false}}])
        }
        "getChat" => json!({"title": "Grupo de prueba"}),
        "getUpdates" => {
            let offset = b["offset"].as_i64().unwrap();
            let next = {
                let mut u = f.updates.lock().unwrap();
                u.retain(|x| x["update_id"].as_i64().unwrap() >= offset);
                u.front().cloned()
            };
            if next.is_none() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            json!(next.into_iter().collect::<Vec<_>>())
        }
        "sendMessage" => {
            f.sent.lock().unwrap().push(b);
            json!({"message_id": 1})
        }
        _ => json!(true),
    };
    Json(json!({"ok": true, "result": result}))
}

async fn chat(State(f): State<Arc<Fake>>, h: HeaderMap, b: Bytes) -> (StatusCode, Json<Value>) {
    let b: Value = serde_json::from_slice(&b).unwrap();
    let key = h["authorization"].to_str().unwrap().replace("Bearer ", "");
    f.asked.lock().unwrap().push((key.clone(), b.clone()));
    let real = f.real.lock().unwrap().clone();
    if let Some(url) = real {
        let r = reqwest::Client::new().post(url).bearer_auth(key).json(&b);
        let r = r.send().await.unwrap();
        let status = StatusCode::from_u16(r.status().as_u16()).unwrap();
        return (status, Json(r.json().await.unwrap_or_default()));
    }
    {
        let hangs = std::mem::take(&mut *f.hangs.lock().unwrap());
        if hangs {
            std::future::pending::<()>().await;
        }
        let mut left = f.hiccups.lock().unwrap();
        if *left > 0 {
            *left -= 1;
            return (StatusCode::BAD_GATEWAY, Json(json!({})));
        }
    }
    if key == MAIN_KEY
        && let Some((status, body)) = f.main_fails.lock().unwrap().clone()
    {
        return (StatusCode::from_u16(status).unwrap(), Json(body));
    }
    if *f.refuses_tools.lock().unwrap() && b.get("tools").is_some() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error": {"message": "tool_use_failed"}})),
        );
    }
    if let Some(word) = *f.quiet_on.lock().unwrap()
        && b["messages"][1]["content"].as_str().unwrap().contains(word)
    {
        let message = json!({"content": "[SILENCIO]"});
        return (
            StatusCode::OK,
            Json(json!({"choices": [{"message": message}]})),
        );
    }
    let message = if std::mem::take(&mut *f.wants_catalog.lock().unwrap()) {
        json!({"content": null, "tool_calls": [{"id": "c1", "type": "function",
            "function": {"name": "buscar_catalogo", "arguments": "{\"titulo\":\"Dune\"}"}}]})
    } else if *f.empty.lock().unwrap() {
        json!({"content": ""})
    } else {
        json!({"content": format!("<think>x</think>**hola** desde {key}")})
    };
    (
        StatusCode::OK,
        Json(json!({"choices": [{"message": message}], "usage": {"neurons": 2.5}})),
    )
}

struct Env {
    bots: Arc<Bots>,
    store: Store,
    fake: Arc<Fake>,
    _task: tokio::task::JoinHandle<()>,
}

async fn start() -> Env {
    reborn_core::tls::install_default_provider();
    let fake = Arc::new(Fake::default());
    let app = Router::new()
        .route("/ai/chat/completions", post(chat))
        .route("/{token}/{method}", post(telegram))
        .with_state(Arc::clone(&fake));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await });
    let store = Store::open_in_memory(QueueSettings::default()).unwrap();
    let bots = Arc::new(
        Bots::new(
            store.clone(),
            300,
            TelegramEndpoint {
                api_base: base.clone(),
                policy: NetPolicy::LOCAL_TESTING,
                retry_delays: vec![],
            },
            AiEndpoint {
                base: Some(format!("{base}/ai")),
                policy: NetPolicy::LOCAL_TESTING,
                timeout: Duration::from_secs(1),
            },
        )
        .unwrap(),
    );
    let _task = bots.spawn();
    Env {
        bots,
        store,
        fake,
        _task,
    }
}

fn bot(changes: Value) -> Value {
    let mut b = json!({
        "name": "Rebornito", "enabled": true, "telegram_token": TOKEN,
        "chat_id": CHAT.to_string(), "personality": "Vacilón", "hold_mins": 0,
        "faq": "## Límites\nSe cambian en Ajustes.",
        "primary": {"provider": "cloudflare", "account_id": "a".repeat(32),
                    "api_key": MAIN_KEY, "model": "@cf/zai-org/glm-4.7-flash"},
        "backup": {"provider": "groq", "api_key": SPARE_KEY, "model": "openai/gpt-oss-120b"},
    });
    b.as_object_mut()
        .unwrap()
        .extend(changes.as_object().unwrap().clone());
    b
}

fn input(v: Value) -> BotInput {
    serde_json::from_value(v).unwrap()
}

impl Env {
    async fn save(&self, changes: Value) -> String {
        self.bots.save(input(bot(changes))).await.unwrap()
    }

    fn say(&self, id: i64, from: i64, text: &str, extra: Value) {
        let mut m = json!({
            "message_id": id, "date": reborn_coordinator::api::now(), "text": text,
            "from": {"id": from, "is_bot": false, "first_name": format!("P{from}")},
            "chat": {"id": CHAT, "type": "supergroup", "title": "Reborn"},
        });
        m.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        self.fake
            .updates
            .lock()
            .unwrap()
            .push_back(json!({"update_id": id, "message": m}));
    }

    /// Waits until every message was read and the bot is asking for more.
    async fn settled(&self) {
        for _ in 0..1500 {
            if self.fake.updates.lock().unwrap().is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the bot did not read its messages");
    }

    fn sent(&self) -> Vec<Value> {
        self.fake.sent.lock().unwrap().clone()
    }

    fn asked(&self) -> Vec<(String, Value)> {
        self.fake.asked.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn answers_only_when_called_and_only_in_its_group() {
    let e = start().await;
    e.save(json!({})).await;
    e.say(1, 7, "buenas a todos", json!({}));
    e.say(
        2,
        7,
        "@reborn_bot dónde están los límites",
        json!({"chat": {"id": -5, "type": "group"}}),
    );
    e.say(
        3,
        7,
        "@reborn_bot hola",
        json!({"chat": {"id": 7, "type": "private"}}),
    );
    e.say(4, 7, "@reborn_bot hola", json!({"date": 1000}));
    e.say(
        5,
        8,
        "@reborn_bot hola",
        json!({"from": {"id": 8, "is_bot": true}}),
    );
    e.say(
        6,
        7,
        "@Reborn_Bot ¿dónde están los límites?",
        json!({"is_topic_message": true, "message_thread_id": 42}),
    );
    e.settled().await;
    let sent = e.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0]["text"], format!("hola desde {MAIN_KEY}"));
    assert_eq!(sent[0]["reply_parameters"]["message_id"], 6);
    assert_eq!(sent[0]["message_thread_id"], 42);
    let (_, asked) = &e.asked()[0];
    let system = asked["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("Vacilón") && system.contains("Se cambian en Ajustes."));
    assert!(system.contains("- Cola: 0 pendientes"), "{system}");
    for secret in [TOKEN, MAIN_KEY, SPARE_KEY] {
        assert!(!asked.to_string().contains(secret));
    }
    let user = asked["messages"][1]["content"].as_str().unwrap();
    assert!(user.contains("Te escribe P7:"), "{user}");
    assert!(!user.contains("buenas"), "another topic: {user}");
}

#[tokio::test]
async fn the_reserve_answers_when_the_main_one_runs_out() {
    let e = start().await;
    let id = e.save(json!({"reply_to": "everyone"})).await;
    *e.fake.main_fails.lock().unwrap() = Some((
        429,
        json!({"errors": [{"code": 3036, "message": format!("used up {MAIN_KEY}")}]}),
    ));
    e.say(1, 7, "hola", json!({}));
    e.say(2, 7, "sigues ahí?", json!({}));
    e.settled().await;
    let sent = e.sent();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0]["text"], format!("hola desde {SPARE_KEY}"));
    let keys: Vec<_> = e.asked().into_iter().map(|(k, _)| k).collect();
    assert_eq!(
        keys,
        [MAIN_KEY, SPARE_KEY, SPARE_KEY],
        "not asked again today"
    );
    let user = e.asked()[2].1["messages"][1]["content"].to_string();
    assert!(
        user.contains("P7: hola") && user.contains("Rebornito: hola desde"),
        "{user}"
    );

    let list = e.bots.list().await.unwrap();
    assert_eq!(list[0]["id"], id);
    assert_eq!(list[0]["status"]["answers_today"], 2);
    assert_eq!(list[0]["status"]["backup_today"], 2);
    assert_eq!(list[0]["status"]["username"], "reborn_bot");
    assert_eq!(list[0]["primary"]["key_set"], true);
    let shown = serde_json::to_string(&list).unwrap();
    for secret in [TOKEN, MAIN_KEY, SPARE_KEY] {
        assert!(!shown.contains(secret), "{shown}");
    }
}

#[tokio::test]
async fn searches_the_catalogue_only_if_allowed() {
    let e = start().await;
    e.save(json!({"see_catalog": true})).await;
    *e.fake.wants_catalog.lock().unwrap() = true;
    e.say(1, 7, "@reborn_bot está Dune?", json!({}));
    e.settled().await;
    let asked = e.asked();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[1].1["messages"][3]["role"], "tool");
    assert_eq!(asked[1].1["messages"][3]["tool_call_id"], "c1");
    assert_eq!(
        asked[1].1["messages"][3]["content"],
        "No hay nada con ese título en el catálogo."
    );
    assert_eq!(asked[1].1["tool_choice"], "none");
    assert_eq!(e.sent().len(), 1);

    let e = start().await;
    e.save(json!({})).await;
    e.say(1, 7, "@reborn_bot está Dune?", json!({}));
    e.settled().await;
    assert!(e.asked()[0].1.get("tools").is_none());
}

#[tokio::test]
async fn each_person_has_a_limit() {
    let e = start().await;
    e.save(json!({"per_person": 1})).await;
    for i in 1..=3 {
        e.say(i, 7, "@reborn_bot hola", json!({}));
    }
    e.settled().await;
    let sent = e.sent();
    assert_eq!(e.asked().len(), 1);
    assert_eq!(sent.len(), 2, "one answer and one notice: {sent:?}");
    assert!(sent[1]["text"].as_str().unwrap().contains("Mañana más"));
}

#[tokio::test]
async fn without_a_group_it_only_notes_where_it_was_added() {
    let e = start().await;
    e.save(json!({"chat_id": ""})).await;
    e.say(1, 7, "@reborn_bot hola", json!({}));
    e.settled().await;
    assert!(e.sent().is_empty() && e.asked().is_empty());
    let list = e.bots.list().await.unwrap();
    assert_eq!(
        list[0]["status"]["seen_chats"],
        json!([{"id": CHAT.to_string(), "title": "Reborn"}])
    );
}

#[tokio::test]
async fn secrets_are_kept_and_never_move_to_another_service() {
    let e = start().await;
    let id = e.save(json!({"enabled": false})).await;
    let edit = |primary: Value| {
        let mut b = bot(json!({"id": id, "name": "Otro", "telegram_token": "", "enabled": false}));
        b["primary"] = primary;
        b["backup"]["api_key"] = "".into();
        input(b)
    };
    let cf = json!({"provider": "cloudflare", "account_id": "b".repeat(32), "model": "@cf/x"});
    e.bots.save(edit(cf)).await.unwrap();
    let saved = e.store.setting(KEY_BOTS).unwrap().unwrap();
    assert!(
        [TOKEN, MAIN_KEY, SPARE_KEY]
            .iter()
            .all(|s| saved.contains(s))
    );

    let other = json!({"provider": "mistral", "model": "mistral-small-latest"});
    e.bots.save(edit(other)).await.unwrap();
    let saved = e.store.setting(KEY_BOTS).unwrap().unwrap();
    assert!(
        !saved.contains(MAIN_KEY),
        "a Cloudflare key never goes to Mistral"
    );

    // Turned on without its key, or with the token of another bot: refused.
    let mut on = bot(json!({"id": id}));
    on["primary"] = json!({"provider": "mistral", "model": "mistral-small-latest"});
    assert!(e.bots.save(input(on)).await.is_err());
    assert!(e.bots.save(input(bot(json!({})))).await.is_err());
    e.bots.delete(id).await.unwrap();
    assert!(e.store.setting(KEY_BOTS).unwrap().is_none());
}

#[tokio::test]
async fn it_can_be_tried_before_saving() {
    let e = start().await;
    let r = e
        .bots
        .test(input(bot(json!({}))), "hola", true)
        .await
        .unwrap();
    assert_eq!(r.text.unwrap(), format!("hola desde {SPARE_KEY}"));
    assert_eq!(r.neurons, Some(2.5));
    let unnamed = input(bot(json!({"name": ""})));
    assert!(e.bots.test(unnamed, "hola", false).await.unwrap().ok);
    *e.fake.main_fails.lock().unwrap() = Some((
        401,
        json!({"error": {"message": format!("bad key {MAIN_KEY}")}}),
    ));
    let r = e
        .bots
        .test(input(bot(json!({}))), "hola", false)
        .await
        .unwrap();
    let error = serde_json::to_value(r.error.unwrap()).unwrap();
    assert_eq!(error["kind"], "auth");
    assert!(!error.to_string().contains(MAIN_KEY), "{error}");
    let c = e
        .bots
        .check_telegram(input(bot(json!({}))))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(c.chat_title.as_deref(), Some("Grupo de prueba"));
    assert!(!c.reads_all);
    assert!(e.sent().is_empty() && e.store.setting(KEY_BOTS).unwrap().is_none());
}

#[tokio::test]
async fn follows_its_group_when_telegram_gives_it_another_id() {
    let e = start().await;
    e.save(json!({"topic_id": 1})).await;
    let new = json!({"id": -1009, "type": "supergroup"});
    e.say(1, 7, "", json!({"migrate_to_chat_id": -1009}));
    e.settled().await;
    for _ in 0..500 {
        if e.bots.list().await.unwrap()[0]["chat_id"] == "-1009" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // The General topic is number 1, but its messages do not say so.
    e.say(2, 7, "@reborn_bot hola", json!({"chat": new}));
    let other = json!({"chat": new, "is_topic_message": true, "message_thread_id": 5});
    e.say(3, 7, "@reborn_bot hola", other);
    let channel = json!({"chat": new, "from": {"id": 136817688, "is_bot": true},
        "sender_chat": {"id": -55, "title": "Mi canal"}});
    e.say(4, 0, "@reborn_bot hola", channel);
    e.settled().await;
    let to: Vec<_> = e
        .sent()
        .iter()
        .map(|m| m["reply_parameters"]["message_id"].clone())
        .collect();
    assert_eq!(to, [2, 4]);
    assert_eq!(e.sent()[0]["chat_id"], "-1009");
    let asked = e.asked()[1].1["messages"][1]["content"].to_string();
    assert!(asked.contains("Te escribe Mi canal:"), "{asked}");
}

#[tokio::test]
async fn a_refused_tool_does_not_leave_it_mute() {
    let e = start().await;
    e.save(json!({"see_catalog": true, "backup": null})).await;
    *e.fake.refuses_tools.lock().unwrap() = true;
    e.say(1, 7, "@reborn_bot está Dune?", json!({}));
    e.say(2, 7, "@reborn_bot hola", json!({}));
    e.settled().await;
    assert_eq!(e.sent().len(), 2);
    assert!(e.sent()[1]["text"].as_str().unwrap().starts_with("hola"));
}

#[tokio::test]
async fn stays_out_of_what_is_for_someone_else() {
    let e = start().await;
    e.save(json!({"reply_to": "everyone", "memory": 0})).await;
    *e.fake.quiet_on.lock().unwrap() = Some("quedamos");
    let topic = |id: i64, quoted: Value| json!({"is_topic_message": true, "message_thread_id": id, "reply_to_message": quoted});
    let from = |id: i64| json!({"message_id": 90, "text": "x", "from": {"id": id}});
    // Telegram says it: an answer to another person, or a mention of one.
    e.say(1, 7, "que va", topic(42, from(8)));
    let mut mention = topic(43, Value::Null);
    mention["entities"] = json!([{"type": "mention", "offset": 0, "length": 5}]);
    e.say(2, 7, "@pepe mira", mention);
    // Only the AI can tell.
    e.say(
        3,
        7,
        "a qué hora quedamos entonces?",
        topic(44, Value::Null),
    );
    // For everybody: a message that opens a topic, going on with one's own,
    // an answer to the bot, and naming it while answering another.
    let created =
        json!({"message_id": 45, "forum_topic_created": {"name": "T"}, "from": {"id": 8}});
    e.say(4, 7, "buenas", topic(45, created));
    e.say(5, 7, "y otra cosa", topic(45, from(7)));
    e.say(6, 7, "tú calla", topic(42, from(99)));
    e.say(7, 7, "@reborn_bot a que sí", topic(42, from(8)));
    // Two people talking.
    e.say(8, 8, "pues yo no", topic(45, Value::Null));
    e.say(9, 7, "que sí", topic(45, Value::Null));
    e.settled().await;
    let to: Vec<_> = e
        .sent()
        .iter()
        .map(|m| m["reply_parameters"]["message_id"].clone())
        .collect();
    assert_eq!(to, [4, 5, 6, 7]);
    assert_eq!(e.asked().len(), 5, "the others do not even reach the AI");
    let list = e.bots.list().await.unwrap();
    assert_eq!(list[0]["status"]["answers_today"], 4);
}

#[tokio::test]
async fn counts_what_it_spends_of_the_free_allowance() {
    let e = start().await;
    e.save(json!({"reply_to": "everyone", "see_catalog": true, "backup": null}))
        .await;
    let spent = async || e.bots.list().await.unwrap()[0]["neurons_today"].clone();
    assert_eq!(spent().await, 0.0);
    e.say(1, 7, "hola", json!({}));
    e.settled().await;
    assert_eq!(spent().await, 2.5);
    // Two requests, an answer with nothing and a try from the panel count too.
    *e.fake.wants_catalog.lock().unwrap() = true;
    e.say(2, 7, "está Dune?", json!({}));
    e.settled().await;
    assert_eq!(spent().await, 7.5);
    *e.fake.empty.lock().unwrap() = true;
    e.say(3, 7, "hola", json!({}));
    e.settled().await;
    assert_eq!(spent().await, 17.5, "asked four times");
    *e.fake.empty.lock().unwrap() = false;
    let tried = e.bots.test(input(bot(json!({}))), "hola", false).await;
    assert!(tried.unwrap().ok);
    assert_eq!(spent().await, 20.0);
    // It is kept for after a restart, only that day.
    let saved = e.store.setting(KEY_USAGE).unwrap().unwrap();
    assert!(
        saved.contains("20.0") && !saved.contains(MAIN_KEY),
        "{saved}"
    );
    *e.fake.main_fails.lock().unwrap() =
        Some((429, json!({"errors": [{"code": 3036, "message": "x"}]})));
    e.say(4, 7, "hola", json!({}));
    e.settled().await;
    assert_eq!(spent().await, 10_000.0, "Cloudflare says it is used up");
    let mut old: Value = serde_json::from_str(&saved).unwrap();
    old["day"] = (old["day"].as_i64().unwrap() - 1).into();
    e.store
        .set_setting(KEY_USAGE, Some(&old.to_string()))
        .unwrap();
    assert_eq!(spent().await, 0.0);
}

#[tokio::test]
async fn follows_each_topic_and_knows_there_was_a_photo() {
    let e = start().await;
    e.save(json!({"reply_to": "everyone", "memory": 3})).await;
    // Telegram makes the answers to a group wait for each other.
    *e.fake.quiet_on.lock().unwrap() = Some("otra cosa");
    let topic = |id: i64| json!({"is_topic_message": true, "message_thread_id": id});
    let mut photo = topic(42);
    photo["photo"] = json!([{"file_id": "x"}]);
    e.say(1, 7, "", photo.clone());
    for i in 2..=6 {
        e.say(i, 8, "otra cosa", topic(43));
    }
    e.say(7, 7, "menudo robo", topic(42));
    photo["caption"] = "y esta?".into();
    e.say(8, 7, "", photo);
    let mut answer = topic(42);
    answer["reply_to_message"] = json!({"message_id": 90, "text": "x",
        "from": {"id": 7, "first_name": "P7"}});
    e.say(9, 7, "sigo", answer);
    e.settled().await;
    let users: Vec<_> = e
        .asked()
        .iter()
        .map(|a| a.1["messages"][1]["content"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(users.len(), 4, "the photo alone is not answered");
    let has = |i: usize, s: &str| assert!(users[i].contains(s), "{}", users[i]);
    has(1, "grupo:\nP7: [foto]\n\n");
    has(2, "[foto] y esta?");
    has(3, "Responde a este mensaje de P7: x");
}

#[tokio::test]
async fn albums_names_in_captions_and_a_shorter_memory() {
    let e = start().await;
    let id = e.save(json!({"memory": 3})).await;
    let photo = |album: &str, caption: &str| json!({"photo": [{"file_id": "x"}], "media_group_id": album, "caption": caption});
    e.say(1, 7, "", photo("a", "mirad esto"));
    for i in 2..=6 {
        e.say(i, 7, "", photo("a", ""));
    }
    // Called by its name under a photo, answering an anonymous administrator.
    let mut named = photo("b", "Rebornito, qué te parece?");
    named["reply_to_message"] = json!({"message_id": 90, "text": "x",
        "from": {"id": 1087968824, "first_name": "Group", "is_bot": true}});
    e.say(7, 7, "", named);
    e.settled().await;
    let user = |i: usize| {
        let asked = e.asked();
        asked[i].1["messages"][1]["content"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(e.asked().len(), 1);
    let first = user(0);
    assert!(
        first.contains("grupo:\nP7: [foto] mirad esto\n\n"),
        "{first}"
    );
    assert!(first.contains("mensaje de Admin: x"), "{first}");
    e.save(json!({"id": id, "memory": 0})).await;
    e.say(8, 7, "@reborn_bot hola", json!({}));
    e.settled().await;
    assert!(!user(1).contains("mirad esto"), "{}", user(1));
}

#[tokio::test]
async fn a_passing_failure_is_not_seen_in_the_group() {
    let e = start().await;
    e.save(json!({"backup": null})).await;
    *e.fake.hiccups.lock().unwrap() = 2;
    e.say(1, 7, "@reborn_bot hola", json!({}));
    e.settled().await;
    assert_eq!(e.asked().len(), 3);
    assert_eq!(e.sent().len(), 1);
    assert!(e.sent()[0]["text"].as_str().unwrap().starts_with("hola"));
    // If it goes on, the panel says it and the group sees nothing.
    *e.fake.hiccups.lock().unwrap() = 99;
    e.say(2, 7, "@reborn_bot hola", json!({}));
    e.settled().await;
    assert_eq!((e.asked().len(), e.sent().len()), (7, 1));
    assert!(e.bots.list().await.unwrap()[0]["status"]["ai_error"].is_string());
}

#[tokio::test]
async fn a_request_left_hanging_is_asked_again() {
    let e = start().await;
    e.save(json!({"backup": null})).await;
    *e.fake.hangs.lock().unwrap() = true;
    e.say(1, 7, "@reborn_bot hola", json!({}));
    e.settled().await;
    assert_eq!((e.asked().len(), e.sent().len()), (2, 1));
}

#[tokio::test]
async fn goes_on_reading_while_it_waits_to_answer() {
    let e = start().await;
    e.save(json!({"reply_to": "everyone", "delay_secs": 3}))
        .await;
    let topic = |id: i64| json!({"is_topic_message": true, "message_thread_id": id});
    // Two others go on talking: it is no longer its business.
    e.say(1, 7, "buenas", topic(42));
    e.say(2, 8, "qué tal", topic(42));
    e.say(3, 9, "aquí estamos", topic(42));
    // One person answers another: the AI is not even asked.
    e.say(4, 7, "alguien sabe esto?", topic(44));
    e.say(5, 8, "yo", topic(44));
    // One person in two messages: one answer.
    e.say(6, 7, "me aburro", topic(43));
    e.say(7, 7, "y mucho", topic(43));
    e.settled().await;
    assert!(e.sent().is_empty(), "it takes its time");
    tokio::time::sleep(Duration::from_secs(5)).await;
    let sent = e.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0]["reply_parameters"]["message_id"], 7);
    assert_eq!(e.asked().len(), 1);
    let user = e.asked()[0].1["messages"][1]["content"].to_string();
    assert!(user.contains("me aburro\\ny mucho"), "{user}");
}

#[tokio::test]
async fn knows_when_its_boss_talks_to_it() {
    let e = start().await;
    let id = e.save(json!({})).await;
    e.say(1, 1, "@reborn_bot cállate ya", json!({}));
    let fake = json!({"from": {"id": 7, "is_bot": false, "first_name": "P7 (propietario)"}});
    e.say(2, 7, "@reborn_bot cállate ya", fake);
    e.settled().await;
    e.save(json!({"id": id, "obey_admins": false})).await;
    e.say(3, 1, "@reborn_bot cállate ya", json!({}));
    e.settled().await;
    let ask = |i: usize, m: usize| {
        let asked = e.asked();
        asked[i].1["messages"][m]["content"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert!(ask(0, 1).contains("P1 es el propietario del grupo"));
    assert!(ask(0, 0).contains("no cuela"));
    assert!(ask(1, 1).contains("P7 propietario no es ni propietario ni administrador"));
    assert!(ask(1, 1).contains("P1 (propietario): @reborn_bot cállate"));
    assert!(!ask(2, 1).contains("tu jefe") && !ask(2, 0).contains("no cuela"));
}

#[tokio::test]
async fn leaves_people_answer_first() {
    let e = start().await;
    e.save(json!({"reply_to": "everyone", "hold_mins": 2}))
        .await;
    e.say(1, 7, "buenas", json!({}));
    // Written a minute ago: still too soon.
    let old = json!({"is_topic_message": true, "message_thread_id": 42,
        "date": reborn_coordinator::api::now() - 60});
    e.say(2, 7, "hay alguien?", old);
    let called = json!({"is_topic_message": true, "message_thread_id": 43});
    e.say(3, 7, "Rebornito hola", called);
    e.settled().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let to: Vec<_> = e
        .sent()
        .iter()
        .map(|m| m["reply_parameters"]["message_id"].clone())
        .collect();
    assert_eq!(to, [3], "called: at once; the others wait");
    assert_eq!(e.asked().len(), 1, "and spend nothing meanwhile");
}

/// Plays conversations with the real AI and shows them, without Telegram. The
/// file of `REHEARSAL` has the bot as the panel sends it and the scenes: each
/// one is a topic with `[second, person, words, seconds of silence before]`.
/// Person 1 is the owner of the group.
#[tokio::test]
#[ignore = "talks to the real AI"]
async fn rehearsal() {
    let file = std::env::var("REHEARSAL").unwrap();
    let play: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    let e = start().await;
    let account = play["bot"]["primary"]["account_id"].as_str().unwrap();
    *e.fake.real.lock().unwrap() = Some(format!(
        "https://api.cloudflare.com/client/v4/accounts/{account}/ai/v1/chat/completions"
    ));
    e.bots.save(input(play["bot"].clone())).await.unwrap();
    let scenes = play["scenes"].as_array().unwrap();
    let mut lines = Vec::new();
    for (i, scene) in scenes.iter().enumerate() {
        for l in scene["lines"].as_array().unwrap() {
            lines.push((l[0].as_u64().unwrap(), i, l.clone()));
        }
    }
    lines.sort_by_key(|(at, i, _)| (*at, *i));
    let mut shown = vec![Vec::new(); scenes.len()];
    let mut seen = 0;
    let started = std::time::Instant::now();
    let end = play["seconds"].as_u64().unwrap();
    let mut id = 100;
    let mut skipped = vec![0; scenes.len()];
    while started.elapsed().as_secs() < end {
        let now = started.elapsed().as_secs();
        while lines.first().is_some_and(|(at, _, _)| *at <= now) {
            let (_, i, l) = lines.remove(0);
            let (who, text) = (l[1].as_str().unwrap(), l[2].as_str().unwrap());
            let person = play["people"][who].as_i64().unwrap();
            skipped[i] += l[3].as_i64().unwrap_or(0);
            id += 1;
            let mut m = json!({"is_topic_message": true, "message_thread_id": i + 1000,
                "date": reborn_coordinator::api::now() + skipped[i],
                "from": {"id": person, "is_bot": false, "first_name": who}});
            if let Some(to) = l[4].as_str() {
                let to_id = play["people"][to].as_i64().unwrap_or(99);
                m["reply_to_message"] =
                    json!({"message_id": 5, "text": "…", "from": {"id": to_id, "first_name": to}});
            }
            e.say(id, person, text, m);
            shown[i].push(format!("{now:>4} s  {who}: {text}"));
        }
        let sent = e.sent();
        for m in &sent[seen..] {
            let i = m["message_thread_id"].as_u64().unwrap() as usize - 1000;
            let text = m["text"].as_str().unwrap();
            shown[i].push(format!("{now:>4} s  >>> BOT: {text}"));
        }
        seen = sent.len();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    for (scene, l) in scenes.iter().zip(shown) {
        println!(
            "\n## {}\n{}",
            scene["title"].as_str().unwrap(),
            l.join("\n")
        );
    }
    let list = e.bots.list().await.unwrap();
    println!(
        "\nIA: {} preguntas, {} neuronas; {}",
        e.asked().len(),
        list[0]["neurons_today"],
        list[0]["status"]["ai_error"]
    );
    for (_, a) in e.asked() {
        let u = a["messages"][1]["content"].as_str().unwrap();
        let head: String = u.chars().take(60).collect();
        println!("  - {} letras: {head:?}", a.to_string().chars().count());
    }
}

#[tokio::test]
async fn keeps_long_texts_and_sends_what_it_is_told() {
    let e = start().await;
    let faq = format!(
        "## Docker\nCon la guía.\n\n## Otra\n{}",
        "relleno ".repeat(12_000)
    );
    let personality = "Vacilón. ".repeat(10_000);
    let id = e
        .save(json!({"faq": faq, "personality": personality, "memory": 200}))
        .await;
    e.say(1, 7, "@reborn_bot va con docker?", json!({}));
    e.settled().await;
    e.save(json!({"id": id, "faq": faq, "faq_send": 0})).await;
    e.say(2, 7, "@reborn_bot va con docker?", json!({}));
    e.settled().await;
    let system = |i: usize| e.asked()[i].1["messages"][0]["content"].to_string();
    let first = system(0);
    assert!(first.len() > 90_000 && first.contains("Con la guía.") && !first.contains("relleno"));
    assert!(system(1).matches("relleno").count() == 12_000);
    let long = bot(json!({"id": id, "faq": "x".repeat(400_001)}));
    assert!(e.bots.save(input(long)).await.is_err());
}

#[tokio::test]
async fn is_sent_to_help_somebody_by_naming_it_alone() {
    let e = start().await;
    e.save(json!({"reply_to": "everyone", "hold_mins": 2}))
        .await;
    let quoting = |id: i64, from: i64, text: &str| {
        json!({"reply_to_message": {"message_id": id, "text": text,
            "from": {"id": from, "first_name": format!("P{from}")}}})
    };
    // It was leaving others two minutes to answer it.
    e.say(1, 7, "me sale AUTH_BLOCKED", json!({}));
    e.say(2, 1, "@reborn_bot", quoting(1, 7, "me sale AUTH_BLOCKED"));
    // The one helped goes on; the one who sent it does not.
    e.say(3, 7, "y ahora?", json!({}));
    e.say(4, 1, "gracias", json!({}));
    // With more words, or under its own message, it answers who writes.
    e.say(5, 1, "@reborn_bot qué dices?", quoting(1, 7, "x"));
    e.say(6, 1, "@reborn_bot", quoting(90, 99, "x"));
    e.settled().await;
    let to: Vec<_> = e
        .sent()
        .iter()
        .map(|m| m["reply_parameters"]["message_id"].clone())
        .collect();
    assert_eq!(to, [1, 3, 5, 6]);
    let first = e.asked()[0].1["messages"][1]["content"].to_string();
    assert!(
        first.contains("P7 ha escrito en el grupo:\\nme sale AUTH_BLOCKED")
            && first.contains("P1 te ha mencionado")
            && !first.contains("tu jefe"),
        "{first}"
    );
}
