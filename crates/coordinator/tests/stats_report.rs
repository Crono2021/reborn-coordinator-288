//! Telegram summary (D41): contents, terabytes and the first of the ranking.

use axum::extract::State;
use axum::routing::post;
use axum::{Json, Router};
use reborn_coordinator::stats_report::{self, KEY_CHAT, KEY_TOPIC, Options, Previous};
use reborn_coordinator::store::*;
use reborn_coordinator::telegram::{KEY_TOKEN, TelegramClient, TelegramEndpoint};
use reborn_protocol::{Assignment, CompleteRequest, CompletedFile};
use reborn_providers::net_guard::NetPolicy;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

/// A summary slot: 2027-01-15 10:00 in Madrid (CET).
const T0: i64 = 1_800_003_600;
/// From one slot to the next (10:00 → 22:00 in winter).
const SLOT: i64 = 12 * 3600;
const OFFLINE: i64 = 300;
const TB: u64 = 1_000_000_000_000;

fn store() -> Store {
    Store::open_in_memory(QueueSettings {
        lease_secs: 100,
        heartbeat_secs: 30,
        max_attempts: 3,
    })
    .unwrap()
}

fn worker(s: &Store, name: &str, nick: Option<&str>) -> String {
    let e = s.create_enrollment_token("t", 3600, T0).unwrap();
    let w = s.register_worker(&e, name, "test", "0.1", T0).unwrap().0;
    s.set_worker_nick(&w, nick).unwrap();
    w
}

fn complete(s: &Store, w: &str, a: &Assignment, uploaded: u64, at: i64) {
    let dir = tempfile::tempdir().unwrap();
    let xml = format!(
        r#"<?xml version="1.0"?><nzb xmlns="http://www.newzbin.com/DTD/2003/nzb"><file poster="p" date="1" subject="&quot;p0&quot; yEnc (1/1)"><groups><group>alt.binaries.test</group></groups><segments><segment bytes="10" number="1">{}@x</segment></segments></file></nzb>"#,
        a.job_id
    );
    let req = CompleteRequest {
        assignment_id: a.assignment_id.clone(),
        lease_token: a.lease_token.clone(),
        nzb_xml: xml,
        files: vec![CompletedFile {
            original_name: format!("{}.mkv", a.job_id),
            publish_name: "p0".into(),
            size: 10,
            sha256: format!("{:064x}", 1),
            sample_hash: None,
            original_path: Vec::new(),
            media_info: None,
        }],
        source_id: None,
        bytes_downloaded: uploaded,
        bytes_uploaded: uploaded,
        verification: None,
    };
    s.complete(w, &req, dir.path(), at).unwrap();
}

/// `w` claims the next job and finishes it having uploaded `bytes`.
fn upload(s: &Store, w: &str, bytes: u64, at: i64) {
    let a = s.claim(w, at).unwrap().expect("a job").assignment;
    complete(s, w, &a, bytes, at);
}

/// With decimals, to check the exact figures.
fn exact() -> Options {
    Options {
        decimals: true,
        ..Default::default()
    }
}

fn top3() -> Options {
    Options {
        top: 3,
        fastest: false,
        decimals: true,
        ..Default::default()
    }
}

fn links(s: &Store, n: usize) {
    let text: Vec<String> = (0..n).map(|i| format!("https://h.example/{i}")).collect();
    s.import_links(&text.join("\n"), 0, T0).unwrap();
}

#[test]
fn renders_contents_terabytes_and_top_three() {
    let s = store();
    links(&s, 6);
    let marta = worker(&s, "a", Some("marta"));
    let pepe = worker(&s, "b", Some("pepe"));
    let anon = worker(&s, "c", None);
    let luis = worker(&s, "d", Some("luis"));
    upload(&s, &marta, 3 * TB, T0 + 1);
    upload(&s, &marta, 2 * TB, T0 + 2);
    upload(&s, &pepe, 4 * TB, T0 + 3);
    upload(&s, &anon, TB, T0 + 4);
    upload(&s, &luis, TB / 2, T0 + 5);

    let snap = s.community_report(T0 + 10, OFFLINE).unwrap();
    let text = stats_report::render(&snap, None, T0 + 10, &top3());
    assert!(text.contains("Contenidos: <b>5</b>"), "{text}");
    assert!(text.contains("Subido: <b>10,50 TB</b>"), "{text}");
    assert!(
        text.contains("🥇 <b>marta</b> — 5,00 TB · 2 contenidos"),
        "{text}"
    );
    assert!(
        text.contains("🥈 <b>pepe</b> — 4,00 TB"),
        "nicks are escaped: {text}"
    );
    assert!(text.contains("🥉 <b>Anónimos</b> — 1,00 TB"), "{text}");
    assert!(!text.contains("luis"), "only the top 3: {text}");
    assert!(
        !text.contains("(+"),
        "no gains without a previous summary: {text}"
    );

    // At 22:00 pepe has overtaken marta.
    let prev = Previous::of(&snap, T0);
    links(&s, 1);
    upload(&s, &pepe, 3 * TB / 2, T0 + SLOT);
    let snap = s.community_report(T0 + SLOT + 1, OFFLINE).unwrap();
    let text = stats_report::render(&snap, Some(&prev), T0 + SLOT + 1, &top3());
    assert!(text.contains("Contenidos: <b>6</b> (+1)"), "{text}");
    assert!(
        text.contains("Subido: <b>12,00 TB</b> (+1,50 TB)"),
        "{text}"
    );
    assert!(
        text.contains("🥇 <b>pepe</b> — 5,50 TB · 2 contenidos (+1,50 TB) ⬆️"),
        "{text}"
    );
    assert!(
        text.contains("🥈 <b>marta</b> — 5,00 TB · 2 contenidos\n"),
        "{text}"
    );
}

/// `w` publishes a manual upload («Subir» in the app).
fn publish(s: &Store, w: &str, id: &str, at: i64) {
    let dir = tempfile::tempdir().unwrap();
    let xml = format!(
        r#"<?xml version="1.0"?><nzb xmlns="http://www.newzbin.com/DTD/2003/nzb"><file poster="p" date="1" subject="&quot;{id}.mkv&quot; yEnc (1/1)"><groups><group>alt.binaries.test</group></groups><segments><segment bytes="10" number="1">{id}@x</segment></segments></file></nzb>"#
    );
    let req = reborn_protocol::LocalPublicationRequest {
        title: id.into(),
        metadata: None,
        nzb_xml: xml,
        manifest: reborn_protocol::LocalPublicationManifest {
            format: "reborn-manifest/1".into(),
            job_id: id.into(),
            created_at: at,
            files: vec![reborn_protocol::LocalPublicationFile {
                publish_name: format!("{id}.mkv"),
                original_name: format!("{id}.mkv"),
                path: vec![],
                size: 10,
                sha256: "a".repeat(64),
                sample_hash: None,
                media_info: None,
            }],
        },
        confidence: reborn_protocol::LocalPublicationConfidence::Unverified,
    };
    s.publish_local(w, &req, dir.path(), at).unwrap();
}

#[test]
fn manual_uploads_are_contents_too() {
    let s = store();
    links(&s, 2);
    let marta = worker(&s, "a", Some("marta"));
    upload(&s, &marta, TB, T0 + 1);
    publish(&s, &marta, "one", T0 + 2);
    publish(&s, &marta, "two", T0 + 3);
    let snap = s.community_report(T0 + 4, OFFLINE).unwrap();
    let text = stats_report::render(&snap, None, T0 + 4, &top3());
    assert!(text.contains("Contenidos: <b>3</b>"), "{text}");
    assert!(text.contains("· 3 contenidos"), "same as the top 3: {text}");

    // The first summary after the change: the old ones are no gain.
    let mut old = serde_json::to_value(Previous::of(&snap, T0)).unwrap();
    old.as_object_mut().unwrap().remove("manual_contents");
    let old: Previous = serde_json::from_value(old).unwrap();
    let text = stats_report::render(&snap, Some(&old), T0 + SLOT, &top3());
    assert!(text.contains("Contenidos: <b>3</b>\n"), "{text}");
    // From then on they are.
    let prev = Previous::of(&snap, T0);
    publish(&s, &marta, "three", T0 + 5);
    upload(&s, &marta, TB, T0 + 6);
    let snap = s.community_report(T0 + SLOT, OFFLINE).unwrap();
    let text = stats_report::render(&snap, Some(&prev), T0 + SLOT, &top3());
    assert!(text.contains("Contenidos: <b>5</b> (+2)"), "{text}");
}

#[test]
fn hidden_community_still_reports_and_empty_ranking_is_friendly() {
    let s = store();
    s.set_setting(KEY_COMMUNITY_HIDDEN, Some("1")).unwrap();
    let text = stats_report::render(&s.community_report(T0, OFFLINE).unwrap(), None, T0, &top3());
    assert!(text.contains("Aún no ha subido nadie"), "{text}");
    links(&s, 1);
    let w = worker(&s, "a", Some("marta"));
    upload(&s, &w, TB, T0 + 1);
    let snap = s.community_report(T0 + 2, OFFLINE).unwrap();
    assert!(stats_report::render(&snap, None, T0 + 2, &top3()).contains("marta"));
    assert!(
        s.community(T0 + 2, OFFLINE)
            .unwrap()
            .view(&w)
            .ranking
            .is_empty()
    );
}

#[tokio::test]
async fn sends_to_the_topic_once_per_slot() {
    let sent: Arc<Mutex<Vec<Value>>> = Arc::default();
    let app = Router::new()
        .route(
            "/botmock/sendMessage",
            post(
                |State(sent): State<Arc<Mutex<Vec<Value>>>>, Json(body): Json<Value>| async move {
                    sent.lock().unwrap().push(body);
                    Json(json!({"ok": true, "result": {"message_id": 1}}))
                },
            ),
        )
        .with_state(sent.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = TelegramClient::new(TelegramEndpoint {
        api_base: base,
        policy: NetPolicy::LOCAL_TESTING,
        retry_delays: vec![],
    })
    .unwrap();

    let s = store();
    // Not configured: nothing is sent.
    assert!(
        !stats_report::send(&s, &client, OFFLINE, T0, true)
            .await
            .unwrap()
    );
    s.set_setting(KEY_TOKEN, Some("mock")).unwrap();
    s.set_setting(KEY_CHAT, Some("-1001234567890")).unwrap();
    s.set_setting(KEY_TOPIC, Some("42")).unwrap();
    links(&s, 1);
    let w = worker(&s, "a", Some("marta"));
    upload(&s, &w, 2 * TB, T0 + 1);

    assert!(
        stats_report::send(&s, &client, OFFLINE, T0 + 1, true)
            .await
            .unwrap()
    );
    // A restart within the same slot does not repeat it…
    assert!(
        !stats_report::send(&s, &client, OFFLINE, T0 + 5, true)
            .await
            .unwrap()
    );
    // …nor does the next hour: the next one is at 22:00…
    assert!(
        !stats_report::send(&s, &client, OFFLINE, T0 + 3601, true)
            .await
            .unwrap()
    );
    // …but a manual one is always sent and does not reset the baseline.
    assert!(
        stats_report::send(&s, &client, OFFLINE, T0 + 6, false)
            .await
            .unwrap()
    );
    assert!(
        stats_report::send(&s, &client, OFFLINE, T0 + SLOT + 1, true)
            .await
            .unwrap()
    );

    let sent = sent.lock().unwrap();
    assert_eq!(sent.len(), 3);
    for m in sent.iter() {
        assert_eq!(m["chat_id"], "-1001234567890");
        assert_eq!(m["message_thread_id"], 42);
        assert_eq!(m["parse_mode"], "HTML");
        assert!(
            m["text"]
                .as_str()
                .unwrap()
                .contains("🥇 <b>marta</b> — 2 TB")
        );
    }
}

fn beat(s: &Store, w: &str, a: &Assignment, uploaded: u64, at: i64) {
    let p = reborn_protocol::ProgressReport {
        bytes_total: uploaded,
        bytes_confirmed: uploaded,
        bytes_downloaded: uploaded,
        bytes_uploaded: uploaded,
        segments_total: 1,
        segments_confirmed: 0,
    };
    s.heartbeat(w, &a.assignment_id, &a.lease_token, &p, None, at)
        .unwrap();
}

/// The second ranking counts what was sent since the summary before, whether
/// or not the file is finished.
#[test]
fn the_fastest_ones() {
    const GB: u64 = 1_000_000_000;
    let s = store();
    links(&s, 7);
    let only = |n| Options {
        top: 0,
        contents: false,
        uploaded: false,
        fastest_top: n,
        hours: (0..24).collect(),
        decimals: true,
        ..Default::default()
    };
    let text = |now, n| {
        let o = only(n);
        let snap = stats_report::report(&s, &o, None, OFFLINE, now).unwrap();
        stats_report::render(&snap, None, now, &o)
    };
    assert!(
        text(T0, 5)
            .eq("📊 <b>Reborn · 09:00 → 10:00</b>\n\n⚡ <b>Más rápidos</b>\nNadie ha subido en este rato."),
        "{}",
        text(T0, 5)
    );

    let marta = worker(&s, "a", Some("marta"));
    let laptop = worker(&s, "b", Some("Marta"));
    let pepe = worker(&s, "c", Some("pepe"));
    let luis = worker(&s, "d", Some("luis"));
    let anon = worker(&s, "e", None);
    // Before the hour: it counts for the all-time ranking only.
    upload(&s, &pepe, 900 * GB, T0 - 3_600);
    // Two computers of one person add up.
    upload(&s, &marta, 180 * GB, T0 - 600);
    upload(&s, &laptop, 180 * GB, T0 - 500);
    upload(&s, &pepe, 36 * GB, T0 - 400);
    // Not finished, and nothing finished before either.
    let a = s.claim(&luis, T0 - 60).unwrap().unwrap().assignment;
    beat(&s, &luis, &a, 72 * GB, T0 - 30);
    upload(&s, &anon, 720 * GB, T0 - 20);

    let shown = text(T0, 5);
    let (_, list) = shown.split_once("Más rápidos</b>\n").unwrap();
    let list = list.to_lowercase();
    assert_eq!(
        list,
        "🥇 <b>marta</b> — 100,00 mb/s\n🥈 <b>luis</b> — 20,00 mb/s\n🥉 <b>pepe</b> — 10,00 mb/s"
    );
    let two = text(T0, 2);
    assert!(two.contains("luis") && !two.contains("pepe"), "{two}");
    // Reports after the hour do not take away what is still inside it.
    beat(&s, &luis, &a, 73 * GB, T0 + 5);
    assert!(text(T0, 5).contains("<b>luis</b> — 20,00 MB/s"));
    assert!(text(T0 + 4_000, 5).contains("Nadie ha subido"));

    // With other hours it covers the time between those.
    let every = |hours: &[u8], now| {
        let o = Options {
            hours: hours.to_vec(),
            ..only(5)
        };
        stats_report::preview(&s, &o, OFFLINE, now).unwrap()
    };
    let twelve: Vec<u8> = vec![10, 22];
    assert!(every(&twelve, T0).contains("🥇 <b>pepe</b> — 21,67 MB/s"));
    let two: Vec<u8> = (0..24).step_by(2).collect();
    assert!(every(&two, T0).contains("🥇 <b>pepe</b> — 130,00 MB/s"));
    assert!(every(&[], T0).contains("🥇 <b>pepe</b> — 10,83 MB/s"));
    // Reports the next day keep what a summary a day needs.
    upload(&s, &pepe, GB, T0 + 80_000);
    assert!(every(&[], T0 + 80_000).contains("<b>pepe</b> — 10,84 MB/s"));
}

/// Both rankings at their longest fit in one Telegram message.
#[test]
fn two_full_rankings_fit_in_a_message() {
    let s = store();
    links(&s, 40);
    let workers: Vec<_> = (0..20)
        .map(|i| {
            worker(
                &s,
                &format!("w{i}"),
                Some(&format!("{i:02}{}", "x".repeat(30))),
            )
        })
        .collect();
    for w in &workers {
        upload(&s, w, 900 * TB, T0 + 1);
    }
    let prev = Previous::of(&s.community_report(T0 + 1, OFFLINE).unwrap(), T0);
    for (i, w) in workers.iter().enumerate() {
        upload(&s, w, (100 + i as u64) * TB, T0 + SLOT);
    }
    let all = Options {
        top: 20,
        now: true,
        fastest_top: 20,
        ..exact()
    };
    let snap = stats_report::report(&s, &all, Some(&prev), OFFLINE, T0 + SLOT).unwrap();
    let text = stats_report::render(&snap, Some(&prev), T0 + SLOT, &all);
    assert_eq!(text.matches("20. <b>").count(), 2, "{text}");
    assert!(text.encode_utf16().count() < 4_096, "{}", text.len());
}

/// The summary can have its own bot; without one the backup's posts it.
#[test]
fn the_summary_can_have_its_own_bot() {
    let s = store();
    let bot = || {
        stats_report::config(&s)
            .unwrap()
            .map(|c| c.telegram.bot_token.expose().to_string())
    };
    s.set_setting(KEY_CHAT, Some("-1001234567890")).unwrap();
    assert_eq!(bot(), None);
    s.set_setting(KEY_TOKEN, Some("backup")).unwrap();
    assert_eq!(bot().as_deref(), Some("backup"));
    s.set_setting(stats_report::KEY_TOKEN, Some("own")).unwrap();
    assert_eq!(bot().as_deref(), Some("own"));
    s.set_setting(KEY_TOKEN, None).unwrap();
    assert_eq!(bot().as_deref(), Some("own"));
}

/// The gains count from the last scheduled summary whatever the hours are now
/// and however long ago it was, and the message says since when.
#[test]
fn the_gains_say_since_when() {
    let s = store();
    links(&s, 2);
    let w = worker(&s, "a", Some("marta"));
    upload(&s, &w, TB, T0 - 4 * 3600);
    let snap = s.community_report(T0 - 3 * 3600, OFFLINE).unwrap();
    // sent at 07:00 by an hourly coordinator
    let hourly = Previous::of(&snap, T0 - 3 * 3600);
    upload(&s, &w, TB, T0 - 60);
    let snap = s.community_report(T0 + 1, OFFLINE).unwrap();
    let text = stats_report::render(&snap, Some(&hourly), T0 + 1, &top3());
    assert!(text.contains("Subido: <b>2,00 TB</b> (+1,00 TB)"), "{text}");

    let at = |hour, now, options: &Options| {
        let prev = Previous {
            hour,
            ..hourly.clone()
        };
        stats_report::render(&snap, Some(&prev), now, options)
    };
    let every = |n: usize| Options {
        hours: (0..24).step_by(n).collect(),
        ..top3()
    };
    let by_hand = Options {
        hours: vec![],
        ..top3()
    };
    for options in [top3(), every(1), every(6), by_hand] {
        for (hour, since) in [
            (T0 - 3_600, "09:00"),
            (T0 - 9 * 3_600, "01:00"),
            (T0 - 10 * 3_600, "00:00"),
            (T0 - 11 * 3_600, "ayer 23:00"),
            (T0 - 24 * 3_600, "ayer 10:00"),
            (T0 - 33 * 3_600, "ayer 01:00"),
            (T0 - 35 * 3_600, "13/01 23:00"),
            (T0 - 20 * 86_400, "26/12/2026 10:00"),
        ] {
            let text = at(hour, T0 + 1, &options);
            assert!(
                text.starts_with(&format!("📊 <b>Reborn · {since} → 10:00</b>\n\n🎬 ")),
                "{text}"
            );
            assert!(text.contains("(+1,00 TB)"), "{text}");
        }
    }

    // Nothing that covers a time: no gains shown, or no summary before.
    let plain = "📊 <b>Reborn · 10:00</b>\n\n🎬 ";
    let off = Options {
        gains: false,
        ..top3()
    };
    assert!(at(T0 - 3_600, T0 + 1, &off).starts_with(plain));
    let same = Previous::of(&snap, T0 - 3_600);
    let text = stats_report::render(&snap, Some(&same), T0 + 1, &top3());
    assert!(!text.contains("(+"), "{text}");
    assert!(text.starts_with("📊 <b>Reborn · 09:00 → 10:00</b>\n\n🎬 "));
    // By hand within the minute of the last one: no «10:00 → 10:00».
    assert!(at(T0, T0 + 30, &top3()).starts_with(plain));
    assert!(stats_report::render(&snap, None, T0 + 1, &top3()).starts_with(plain));
    // One from the future (the clock was wrong) is no baseline.
    assert!(at(T0 + 3_600, T0 + 1, &top3()).starts_with(plain));
}

/// The fastest ones count from the same moment as the gains, also when sent
/// by hand or after changing the hours, and speeds can be in bits.
#[test]
fn the_fastest_ones_since_the_last_summary() {
    const GB: u64 = 1_000_000_000;
    let s = store();
    links(&s, 3);
    let w = worker(&s, "a", Some("marta"));
    let hourly = Options {
        hours: (0..24).collect(),
        decimals: true,
        ..Default::default()
    };
    let show = |hour, now, options: &Options| {
        let prev = Previous {
            hour,
            ..Default::default()
        };
        let snap = stats_report::report(&s, options, Some(&prev), OFFLINE, now).unwrap();
        stats_report::render(&snap, Some(&prev), now, options)
    };
    upload(&s, &w, 500 * GB, T0 - 1_800);
    upload(&s, &w, 120 * GB, T0 + 600);
    // By hand at 10:20: only what came after 10:00.
    let text = show(T0, T0 + 1_200, &hourly);
    assert!(text.contains("Reborn · 10:00 → 10:20</b>"), "{text}");
    assert!(
        text.contains("⚡ <b>Más rápidos</b>\n🥇 <b>marta</b> — 100,00 MB/s"),
        "{text}"
    );
    // A summary every hour after one of 6 hours ago.
    let text = show(T0 - 5 * 3_600, T0 + 3_600, &hourly);
    assert!(text.contains("Reborn · 05:00 → 11:00</b>"), "{text}");
    assert!(
        text.contains("Más rápidos</b>\n🥇 <b>marta</b> — 28,70 MB/s"),
        "{text}"
    );
    // A moment after a summary, at least five minutes: no absurd speeds.
    let text = show(T0 + 595, T0 + 605, &hourly);
    assert!(
        text.contains("Más rápidos · últimos 5 min</b>\n🥇 <b>marta</b> — 400,00 MB/s"),
        "{text}"
    );
    // Uploads are remembered for 26 hours: longer ago, the last day.
    let text = show(T0 - 5 * 86_400, T0 + 1_200, &hourly);
    assert!(text.contains("Reborn · 10/01 10:00 → 10:20</b>"), "{text}");
    assert!(
        text.contains("⚡ <b>Más rápidos · últimas 24 h</b>"),
        "{text}"
    );

    let bits = Options {
        bits: true,
        now: true,
        ..hourly
    };
    let text = show(T0, T0 + 1_200, &bits);
    assert!(text.contains("<b>marta</b> — 800,00 Mb/s"), "{text}");
    assert!(text.contains("subiendo a 0 b/s"), "{text}");
    assert!(text.contains("Subido: <b>0,62 TB</b>"), "{text}");

    // The whole message without decimals, as it comes by default.
    let clean = Options {
        decimals: false,
        bits: false,
        top_contents: false,
        ..bits
    };
    assert_eq!(
        show(T0, T0 + 1_200, &clean),
        "📊 <b>Reborn · 10:00 → 10:20</b>\n\n🎬 Contenidos: <b>2</b> (+2)\n💾 Subido: <b>620 GB</b> (+620 GB)\n🚀 Ahora: <b>0</b> subiendo a 0 MB/s\n\n🏆 <b>Top 10 histórico</b>\n🥇 <b>marta</b> — 620 GB ⬆️\n\n⚡ <b>Más rápidos</b>\n🥇 <b>marta</b> — 100 MB/s"
    );
    // Without gains the title is about the fastest ones alone.
    let alone = Options {
        gains: false,
        ..clean
    };
    let text = show(T0 - 5 * 86_400, T0 + 1_200, &alone);
    assert!(text.contains("Reborn · ayer 10:20 → 10:20</b>"), "{text}");
    assert!(text.contains("⚡ <b>Más rápidos</b>\n"), "{text}");
}

#[test]
fn every_part_can_be_chosen() {
    let s = store();
    links(&s, 26);
    let mut first = String::new();
    for i in 0..25u64 {
        let w = worker(&s, &format!("w{i}"), Some(&format!("w{i}")));
        upload(&s, &w, (100 - i) * TB, T0 + 1);
        if i == 0 {
            first = w;
        }
    }
    let snap = s.community_report(T0 + 10, OFFLINE).unwrap();
    let text = stats_report::render(&snap, None, T0 + 10, &exact());
    assert!(text.contains("🏆 <b>Top 10 histórico</b>"), "{text}");
    assert!(
        text.contains("🥉 <b>w2</b> — 98,00 TB · 1 contenidos\n4. <b>w3</b>"),
        "{text}"
    );
    assert!(
        text.contains("10. <b>w9</b>") && !text.contains("w10"),
        "{text}"
    );

    // Everything at its longest still fits in one Telegram message.
    let prev = Previous::of(&snap, T0);
    s.set_worker_status(&first, "available", None, T0 + SLOT)
        .unwrap();
    s.report_live_upload(
        &first,
        &LiveUploadReport {
            upload_id: "film".into(),
            title: None,
            bytes_total: 100,
            bytes_confirmed: 10,
            bytes_uploaded: 3_000_000_000,
            elapsed_secs: 30,
            ended: false,
        },
        T0 + SLOT,
    )
    .unwrap();
    upload(&s, &first, TB, T0 + SLOT);
    let snap = s.community_report(T0 + SLOT, OFFLINE).unwrap();
    let all = Options {
        top: 20,
        now: true,
        ..exact()
    };
    let text = stats_report::render(&snap, Some(&prev), T0 + SLOT, &all);
    assert!(text.contains("🚀 Ahora: <b>1</b> subiendo a "), "{text}");
    assert!(text.contains("20. <b>w19</b>"), "{text}");
    assert!(text.contains("(+1,00 TB)") && text.contains("⚡"), "{text}");
    assert!(text.chars().count() < 4_096, "{}", text.chars().count());

    // Only the ranking, without figures of change.
    let few = Options {
        top: 5,
        contents: false,
        uploaded: false,
        top_contents: false,
        gains: false,
        fastest: false,
        ..exact()
    };
    let text = stats_report::render(&snap, Some(&prev), T0 + SLOT, &few);
    assert_eq!(
        text,
        "📊 <b>Reborn · 22:00</b>\n\n🏆 <b>Top 5 histórico</b>\n🥇 <b>w0</b> — 101,00 TB\n🥈 <b>w1</b> — 99,00 TB\n🥉 <b>w2</b> — 98,00 TB\n4. <b>w3</b> — 97,00 TB\n5. <b>w4</b> — 96,00 TB"
    );
}
