//! Community summary posted to a Telegram group, optionally to one forum
//! topic: published contents, total uploaded, the first ones of the all-time
//! ranking with what changed since the previous summary, and the fastest ones
//! between two summaries.
//!
//! Configured from the admin panel: chat and topic, at which hours it is sent
//! (Madrid time) and what it says ([`Options`]). It has its own bot token or,
//! without one, uses the NZB backup's. Without a chat id the task stays idle.
//! Sending never affects the rest of the coordinator: failures are only logged.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use reborn_protocol::RankingEntry;
use serde::{Deserialize, Serialize};

use crate::store::{
    CommunitySnapshot, SAMPLE_RETENTION_SECS, SPEED_WINDOW_SECS, Store, StoreError,
};
use crate::telegram::{TelegramClient, TelegramConfig};

/// Bot that posts the summary; absent = the NZB backup's.
pub const KEY_TOKEN: &str = "telegram_stats_bot_token";
/// Group (or channel) that receives the summary.
pub const KEY_CHAT: &str = "telegram_stats_chat_id";
/// Forum topic inside that group (`message_thread_id`); absent = general.
pub const KEY_TOPIC: &str = "telegram_stats_topic_id";
/// Figures of the last scheduled summary (JSON [`Previous`]).
const KEY_LAST: &str = "telegram_stats_last";

/// Shown time zone; UTC if the system lacks time zone data.
const TIME_ZONE: &str = "Europe/Madrid";

/// When the summary is sent and what it says (JSON [`Options`]).
pub const KEY_OPTIONS: &str = "telegram_stats_options";
/// Most ranking places in one message (Telegram cuts it at 4096 characters).
pub const MAX_TOP: u8 = 20;

/// Everything the administrator chooses about the summary. Missing fields
/// take their default, so options added later need no migration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    /// Local hours (in [`TIME_ZONE`]), 0 to 23. Empty = only by hand.
    pub hours: Vec<u8>,
    /// Places of the ranking shown (0 = no ranking).
    pub top: u8,
    /// «Contenidos» line.
    pub contents: bool,
    /// «Subido» line.
    pub uploaded: bool,
    /// Who is uploading at that moment, and the speed of everyone.
    pub now: bool,
    /// Contents of each person in the ranking.
    pub top_contents: bool,
    /// What changed since the last scheduled summary: `(+…)` and ⬆️.
    pub gains: bool,
    /// Second ranking: the fastest ones between two summaries. A coordinator up to
    /// 0.1.65 reads this as its line with the first one only.
    pub fastest: bool,
    /// Places of that second ranking.
    pub fastest_top: u8,
    /// Speeds in bits (`Mb/s`) instead of bytes (`MB/s`). Sizes stay in bytes.
    pub bits: bool,
    /// Two decimals in sizes and speeds.
    pub decimals: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            hours: vec![10, 22],
            top: 10,
            contents: true,
            uploaded: true,
            now: false,
            top_contents: true,
            gains: true,
            fastest: true,
            fastest_top: 5,
            bits: false,
            decimals: false,
        }
    }
}

impl Options {
    pub fn load(s: &Store) -> Result<Self, StoreError> {
        Ok(s.setting(KEY_OPTIONS)?
            .and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or_default())
    }

    /// Hours in order and once each; an error for what cannot be sent.
    pub fn checked(mut self) -> Result<Self, &'static str> {
        if self.hours.iter().any(|h| *h > 23) {
            return Err("the summary's hours go from 0 to 23");
        }
        self.hours.sort_unstable();
        self.hours.dedup();
        if self.fastest_top == 0 {
            self.fastest = false;
        }
        if self.top > MAX_TOP || self.fastest_top > MAX_TOP {
            return Err("the summary shows at most 20 places of the ranking");
        }
        if self.top == 0 && !(self.contents || self.uploaded || self.now || self.fastest) {
            return Err("choose at least one line for the summary");
        }
        Ok(self)
    }
}

fn time_zone() -> jiff::tz::TimeZone {
    jiff::tz::TimeZone::get(TIME_ZONE).unwrap_or(jiff::tz::TimeZone::UTC)
}

/// The slot instants (unix seconds) of the day before, the day of and the
/// day after `now`, in order.
fn slots_around(now: i64, hours: &[u8]) -> Vec<i64> {
    let tz = time_zone();
    let Ok(ts) = jiff::Timestamp::from_second(now) else {
        return Vec::new();
    };
    let today = ts.to_zoned_datetime(tz.clone()).date();
    let mut out = Vec::new();
    for day in [today.yesterday(), Ok(today), today.tomorrow()] {
        let Ok(day) = day else { continue };
        for &h in hours {
            if let Ok(z) = day.at(h as i8, 0, 0, 0).to_zoned_datetime(tz.clone()) {
                out.push(z.timestamp().as_second());
            }
        }
    }
    out
}

/// Start of the latest slot at or before `now`.
pub fn slot_start(now: i64, hours: &[u8]) -> i64 {
    slots_around(now, hours)
        .into_iter()
        .rfind(|&s| s <= now)
        .unwrap_or(now - now.rem_euclid(3600))
}

/// Seconds the ranking of the fastest ones covers while there is no previous
/// summary to count from: from one slot to the next, or the last day when
/// they are only sent by hand.
pub fn fastest_window(now: i64, hours: &[u8]) -> i64 {
    if hours.is_empty() {
        return 86_400;
    }
    let slot = slot_start(now, hours);
    slot - slot_start(slot - 1, hours)
}

/// The moment the figures of change count from: the last scheduled summary,
/// however long ago it was and whatever the hours are now.
fn baseline(prev: Option<&Previous>, now: i64) -> Option<&Previous> {
    prev.filter(|p| p.hour <= now)
}

/// The moment the ranking of the fastest ones counts from: the same as the
/// gains, unless the last summary is a moment ago (a few seconds give absurd
/// speeds) or older than the uploads remembered.
pub fn fastest_since(prev: Option<&Previous>, now: i64, hours: &[u8]) -> i64 {
    match baseline(prev, now) {
        Some(p) if now - p.hour <= SAMPLE_RETENTION_SECS => p.hour.min(now - SPEED_WINDOW_SECS),
        Some(_) => now - 86_400,
        None => now - fastest_window(now, hours),
    }
}

/// The figures these options need. `prev` must be the one given to [`render`].
pub fn report(
    s: &Store,
    options: &Options,
    prev: Option<&Previous>,
    offline_after: i64,
    now: i64,
) -> Result<CommunitySnapshot, StoreError> {
    let mut snap = s.community_report(now, offline_after)?;
    if options.fastest {
        snap.fastest = s.fastest_over(now, now - fastest_since(prev, now, &options.hours))?;
    }
    Ok(snap)
}

/// Seconds until the next slot (always > 0), `None` without hours.
pub fn secs_until_next_slot(now: i64, hours: &[u8]) -> Option<u64> {
    let next = slots_around(now, hours).into_iter().find(|&s| s > now)?;
    Some((next - now) as u64)
}

/// A topic id is a positive integer (`message_thread_id`).
pub fn valid_topic_id(t: &str) -> bool {
    let t = t.trim();
    (1..=12).contains(&t.len())
        && t.bytes().all(|b| b.is_ascii_digit())
        && t.parse::<i64>().is_ok_and(|n| n > 0)
}

#[derive(Debug, Clone)]
pub struct StatsConfig {
    pub telegram: TelegramConfig,
    pub topic: Option<i64>,
}

/// The summary's bot token (its own, or else the NZB backup's), chat and topic.
pub fn config(s: &Store) -> Result<Option<StatsConfig>, StoreError> {
    let token = match s.setting(KEY_TOKEN)? {
        Some(own) => Some(own),
        None => s.setting(crate::telegram::KEY_TOKEN)?,
    };
    let (Some(token), Some(chat)) = (token, s.setting(KEY_CHAT)?) else {
        return Ok(None);
    };
    Ok(Some(StatsConfig {
        telegram: TelegramConfig {
            bot_token: reborn_core::Secret::new(token),
            chat_id: chat,
        },
        topic: s.setting(KEY_TOPIC)?.and_then(|t| t.trim().parse().ok()),
    }))
}

/// One ranking entry as remembered from the previous summary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrevEntry {
    pub bytes: u64,
    pub position: u64,
}

/// Figures of the previous scheduled summary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Previous {
    /// Start of the slot it was sent for (unix seconds). Named `hour`
    /// because summaries used to be hourly; the stored JSON keeps the name.
    pub hour: i64,
    /// Contents from the queue.
    pub contents: u64,
    /// Contents uploaded manually. `None` in summaries from before they were
    /// counted: the first one that does shows no jump for the old ones.
    #[serde(default)]
    pub manual_contents: Option<u64>,
    pub total_bytes: u64,
    /// Ranking key → bytes and position.
    pub ranking: HashMap<String, PrevEntry>,
    /// Whether `ranking` holds every entry, so a key missing from it is
    /// someone who had uploaded nothing yet. Older summaries kept only the
    /// first 50: there a missing key says nothing about the previous hour.
    #[serde(default)]
    pub complete: bool,
}

impl Previous {
    pub fn of(snap: &CommunitySnapshot, hour: i64) -> Self {
        Self {
            hour,
            contents: snap.catalog.done,
            manual_contents: Some(snap.manual_contents),
            total_bytes: snap.total_bytes_uploaded,
            ranking: snap
                .ranking_with_keys()
                .iter()
                .map(|(k, e)| {
                    (
                        k.clone(),
                        PrevEntry {
                            bytes: e.bytes_uploaded,
                            position: e.position,
                        },
                    )
                })
                .collect(),
            complete: true,
        }
    }
}

/// `12345` → `12.345`.
fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(c);
    }
    out
}

/// `n` in units of `scale`, rounded: `1.248`.
fn whole(n: u64, scale: u64) -> String {
    thousands(n.saturating_add(scale / 2) / scale)
}

/// Sizes as written in Spanish: `1,23 TB` with decimals. Without them, below
/// 10 TB they are in GB (`2.490 GB`): «2 TB» would say too little.
fn size(b: u64, decimals: bool) -> String {
    const U: [(&str, u64); 4] = [
        ("TB", 1_000_000_000_000),
        ("GB", 1_000_000_000),
        ("MB", 1_000_000),
        ("KB", 1_000),
    ];
    for (unit, scale) in U {
        if decimals && b >= scale {
            return format!("{:.2} {unit}", b as f64 / scale as f64).replace('.', ",");
        }
        if !decimals && b >= if unit == "TB" { 10 * scale } else { scale } {
            return format!("{} {unit}", whole(b, scale));
        }
    }
    format!("{b} B")
}

/// Always in MB/s (or Mb/s), so the figures of a list can be compared at a
/// glance.
fn speed(bytes_per_sec: u64, options: &Options) -> String {
    let (n, unit) = if options.bits { (8, "Mb") } else { (1, "MB") };
    let per_sec = bytes_per_sec.saturating_mul(n);
    if options.decimals {
        format!("{:.2} {unit}/s", per_sec as f64 / 1e6).replace('.', ",")
    } else if (1..500_000).contains(&per_sec) {
        // «0 MB/s» would say that nothing is being uploaded
        format!("&lt;1 {unit}/s")
    } else {
        format!("{} {unit}/s", whole(per_sec, 1_000_000))
    }
}

/// The speed of everyone. With decimals, in the unit that suits it:
/// `1,23 GB/s`, `9,84 Gb/s`.
fn total_speed(bytes_per_sec: u64, options: &Options) -> String {
    if !options.decimals {
        speed(bytes_per_sec, options)
    } else if options.bits {
        format!(
            "{}/s",
            size(bytes_per_sec.saturating_mul(8), true).replace('B', "b")
        )
    } else {
        format!("{}/s", size(bytes_per_sec, true))
    }
}

/// Always in terabytes, since that is what the group compares; without
/// decimals, whoever has not reached the first one is shown in GB.
fn terabytes(b: u64, decimals: bool) -> String {
    const TB: u64 = 1_000_000_000_000;
    if decimals {
        format!("{:.2} TB", b as f64 / TB as f64).replace('.', ",")
    } else if b < TB {
        size(b, false)
    } else {
        format!("{} TB", whole(b, TB))
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn local_time(now: i64) -> String {
    let Ok(ts) = jiff::Timestamp::from_second(now) else {
        return String::new();
    };
    match jiff::tz::TimeZone::get(TIME_ZONE) {
        Ok(tz) => ts.to_zoned_datetime(tz).strftime("%H:%M").to_string(),
        Err(_) => ts.strftime("%H:%M UTC").to_string(),
    }
}

/// The time the message covers: `08:00 → 09:00`, `ayer 22:00 → 10:00` or
/// `21/12 22:00 → 10:00`. They are the real moments, so it is right with any
/// hours. Only the end within the same minute.
fn time_range(then: i64, now: i64) -> String {
    let end = local_time(now);
    let tz = time_zone();
    let local = |at| {
        jiff::Timestamp::from_second(at)
            .ok()
            .map(|t| t.to_zoned_datetime(tz.clone()))
    };
    let (Some(from), Some(to)) = (local(then), local(now)) else {
        return end;
    };
    if now - then < 60 {
        return end;
    }
    let (day, today) = (from.date(), to.date());
    let day = if day == today {
        String::new()
    } else if today.yesterday().is_ok_and(|y| y == day) {
        "ayer ".into()
    } else if day.year() == today.year() {
        day.strftime("%d/%m ").to_string()
    } else {
        day.strftime("%d/%m/%Y ").to_string()
    };
    format!("{day}{} → {end}", from.strftime("%H:%M"))
}

/// Separates two blocks, whichever ones are shown.
fn blank_line(s: &mut String) {
    while !s.ends_with("\n\n") {
        s.push('\n');
    }
}

fn place(position: usize) -> String {
    match position {
        1 => "🥇".into(),
        2 => "🥈".into(),
        3 => "🥉".into(),
        n => format!("{n}."),
    }
}

fn name(e: &RankingEntry) -> String {
    match &e.nick {
        Some(n) => escape(n),
        None => "Anónimos".into(),
    }
}

/// The message. `prev` is the last scheduled summary: the gains count from it.
pub fn render(
    snap: &CommunitySnapshot,
    prev: Option<&Previous>,
    now: i64,
    options: &Options,
) -> String {
    let gains = baseline(prev, now).filter(|_| options.gains);
    // The title says once which time the gains and the fastest ones cover.
    let fastest_from = options
        .fastest
        .then(|| fastest_since(prev, now, &options.hours));
    let from = gains.map(|p| p.hour).or(fastest_from);
    let mut s = format!(
        "📊 <b>Reborn · {}</b>\n\n",
        from.map_or_else(|| local_time(now), |from| time_range(from, now))
    );

    if options.contents {
        let contents = snap.catalog.done + snap.manual_contents;
        s.push_str(&format!("🎬 Contenidos: <b>{}</b>", thousands(contents)));
        if let Some(p) = gains {
            let before = p.contents + p.manual_contents.unwrap_or(snap.manual_contents);
            if contents > before {
                s.push_str(&format!(" (+{})", thousands(contents - before)));
            }
        }
        s.push('\n');
    }
    if options.uploaded {
        s.push_str(&format!(
            "💾 Subido: <b>{}</b>",
            terabytes(snap.total_bytes_uploaded, options.decimals)
        ));
        if let Some(p) = gains
            && snap.total_bytes_uploaded > p.total_bytes
        {
            s.push_str(&format!(
                " (+{})",
                size(snap.total_bytes_uploaded - p.total_bytes, options.decimals)
            ));
        }
        s.push('\n');
    }
    if options.now {
        s.push_str(&format!(
            "🚀 Ahora: <b>{}</b> subiendo a {}\n",
            thousands(snap.uploading_now() as u64),
            total_speed(snap.upload_bytes_per_sec, options)
        ));
    }

    let top: Vec<_> = snap
        .ranking_with_keys()
        .iter()
        .take(options.top.into())
        .collect();
    if options.top > 0 {
        blank_line(&mut s);
        s.push_str(&format!("🏆 <b>Top {} histórico</b>\n", options.top));
        if top.is_empty() {
            s.push_str("Aún no ha subido nadie. ¿Quién abre el marcador?");
        }
    }
    for (key, e) in &top {
        s.push_str(&format!(
            "{} <b>{}</b> — {}",
            place(e.position as usize),
            name(e),
            terabytes(e.bytes_uploaded, options.decimals)
        ));
        if options.top_contents {
            s.push_str(&format!(" · {} contenidos", thousands(e.jobs_completed)));
        }
        let before = gains.and_then(|p| p.ranking.get(key));
        if let Some(b) = before
            && e.bytes_uploaded > b.bytes
        {
            s.push_str(&format!(
                " (+{})",
                size(e.bytes_uploaded - b.bytes, options.decimals)
            ));
        }
        // climbed since the previous summary (or entered the remembered list)
        if gains.is_some() && before.is_none_or(|b| e.position < b.position) {
            s.push_str(" ⬆️");
        }
        s.push('\n');
    }

    if let Some(start) = fastest_from {
        blank_line(&mut s);
        // Only when it cannot cover the same time as the title.
        let other = match now - start {
            _ if from == fastest_from => "",
            SPEED_WINDOW_SECS => " · últimos 5 min",
            _ => " · últimas 24 h",
        };
        s.push_str(&format!("⚡ <b>Más rápidos{other}</b>\n"));
        if snap.fastest.is_empty() {
            s.push_str("Nadie ha subido en este rato.");
        }
        let shown = snap.fastest.iter().take(options.fastest_top.into());
        for (i, f) in shown.enumerate() {
            s.push_str(&format!(
                "{} <b>{}</b> — {}\n",
                place(i + 1),
                escape(&f.nick),
                speed(f.bytes_per_sec, options)
            ));
        }
    }
    s.trim_end().to_string()
}

fn previous(s: &Store) -> Result<Option<Previous>, StoreError> {
    Ok(s.setting(KEY_LAST)?
        .and_then(|v| serde_json::from_str(&v).ok()))
}

/// The message these options would send now, without sending it.
pub fn preview(
    s: &Store,
    options: &Options,
    offline_after: i64,
    now: i64,
) -> Result<String, StoreError> {
    let prev = previous(s)?;
    let snap = report(s, options, prev.as_ref(), offline_after, now)?;
    Ok(render(&snap, prev.as_ref(), now, options))
}

/// Builds and sends the summary. `scheduled` summaries are sent at most
/// once per slot (a restart does not repeat one) and become the baseline
/// for the next slot's gains; manual ones (the admin's "send now") do not.
/// Returns whether a message was sent.
pub async fn send(
    store: &Store,
    client: &TelegramClient,
    offline_after: i64,
    now: i64,
    scheduled: bool,
) -> Result<bool, String> {
    let loaded = store
        .run(move |s| {
            let Some(cfg) = config(s)? else {
                return Ok(None);
            };
            let options = Options::load(s)?;
            let prev = previous(s)?;
            let snap = report(s, &options, prev.as_ref(), offline_after, now)?;
            Ok(Some((cfg, prev, options, snap)))
        })
        .await
        .map_err(|e| e.to_string())?;
    let Some((cfg, prev, options, snap)) = loaded else {
        return Ok(false);
    };
    let hour = slot_start(now, &options.hours);
    if scheduled && prev.as_ref().is_some_and(|p| p.hour >= hour) {
        return Ok(false);
    }
    let text = render(&snap, prev.as_ref(), now, &options);
    client
        .send_html(&cfg.telegram, cfg.topic, &text)
        .await
        .map_err(|e| e.to_string())?;
    if scheduled {
        let last = serde_json::to_string(&Previous::of(&snap, hour)).map_err(|e| e.to_string())?;
        store
            .run(move |s| s.set_setting(KEY_LAST, Some(&last)))
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(true)
}

/// Sends the summary at every slot ([`Options::hours`]) while it is
/// configured. `changed` wakes it up when the hours may have changed.
pub fn spawn(
    store: Store,
    client: Arc<TelegramClient>,
    offline_after: i64,
    changed: Arc<tokio::sync::Notify>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let options = store.run(Options::load).await.unwrap_or_else(|e| {
                tracing::warn!(error = %e, "could not read the summary's options");
                Options::default()
            });
            let slot = async {
                match secs_until_next_slot(crate::api::now(), &options.hours) {
                    // a second late, so the clock is surely past the slot
                    Some(wait) => tokio::time::sleep(Duration::from_secs(wait + 1)).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = slot => {}
                _ = changed.notified() => continue,
            }
            let now = crate::api::now();
            match send(&store, &client, offline_after, now, true).await {
                Ok(true) => tracing::info!("Telegram summary sent"),
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!(error = %e, "Telegram summary failed");
                    let detail = e.clone();
                    let _ = store
                        .run(move |s| {
                            s.log_event(None, "telegram_stats_failed", Some(&detail), now);
                            Ok(())
                        })
                        .await;
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting_helpers() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_234_567), "1.234.567");
        assert_eq!(escape("<a&b>"), "&lt;a&amp;b&gt;");
        assert_eq!(size(1_500_000_000, true), "1,50 GB");
        assert_eq!(size(512, true), "512 B");
        assert_eq!(terabytes(123_450_000_000_000, true), "123,45 TB");
        let options = |bits, decimals| Options {
            bits,
            decimals,
            ..Default::default()
        };
        let (bytes, bits) = (&options(false, true), &options(true, true));
        assert_eq!(speed(99_070_000, bytes), "99,07 MB/s");
        assert_eq!(speed(99_070_000, bits), "792,56 Mb/s");
        assert_eq!(total_speed(695_530_000, bytes), "695,53 MB/s");
        assert_eq!(total_speed(695_530_000, bits), "5,56 Gb/s");
        assert_eq!(total_speed(0, bits), "0 b/s");
    }

    #[test]
    fn figures_without_decimals() {
        const GB: u64 = 1_000_000_000;
        for (b, shown) in [
            (12_400 * GB, "12 TB"),
            (10_000 * GB, "10 TB"),
            (2_490 * GB, "2.490 GB"),
            (394_610_000_000, "395 GB"),
            (999_900_000_000, "1.000 GB"),
            (49_830_000_000, "50 GB"),
            (GB, "1 GB"),
            (400_000_000, "400 MB"),
            (512, "512 B"),
        ] {
            assert_eq!(size(b, false), shown);
        }
        assert_eq!(terabytes(1_247_700 * GB, false), "1.248 TB");
        assert_eq!(terabytes(91_900 * GB, false), "92 TB");
        assert_eq!(terabytes(1_400 * GB, false), "1 TB");
        assert_eq!(terabytes(620 * GB, false), "620 GB");
        assert_eq!(terabytes(0, false), "0 B");
        let (bytes, bits) = (
            &Options::default(),
            &Options {
                bits: true,
                ..Default::default()
            },
        );
        assert_eq!(speed(99_070_000, bytes), "99 MB/s");
        assert_eq!(speed(99_070_000, bits), "793 Mb/s");
        assert_eq!(total_speed(695_530_000, bytes), "696 MB/s");
        assert_eq!(total_speed(695_530_000, bits), "5.564 Mb/s");
        assert_eq!(speed(500_000, bytes), "1 MB/s");
        assert_eq!(speed(10_000, bytes), "&lt;1 MB/s", "it is HTML");
        assert_eq!(total_speed(0, bytes), "0 MB/s");
    }

    #[test]
    fn topic_ids() {
        assert!(valid_topic_id("42"));
        assert!(!valid_topic_id("0"));
        assert!(!valid_topic_id("-5"));
        assert!(!valid_topic_id("abc"));
    }

    #[test]
    fn slots_at_ten_and_twenty_two_madrid_time() {
        let hours = &Options::default().hours;
        let slot_start = |now| slot_start(now, hours);
        let secs_until_next_slot = |now| secs_until_next_slot(now, hours).unwrap();
        // 2027-01-15 10:00 and 22:00 CET (UTC+1)
        let morning = 1_800_003_600;
        let evening = 1_800_046_800;
        assert_eq!(slot_start(morning), morning);
        assert_eq!(slot_start(morning + 5), morning);
        assert_eq!(slot_start(morning - 1), evening - 86_400);
        assert_eq!(slot_start(evening + 3_600), evening);
        assert_eq!(secs_until_next_slot(morning), 12 * 3_600);
        assert_eq!(secs_until_next_slot(morning - 1), 1);
        assert_eq!(secs_until_next_slot(evening + 1), 12 * 3_600 - 1);
        // 2027-07-01 10:00 CEST (UTC+2)
        assert_eq!(slot_start(1_814_428_800 + 60), 1_814_428_800);
        // The clocks go forward on 2027-03-28: 22:00 CET → 10:00 CEST is 11 h.
        assert_eq!(secs_until_next_slot(1_806_181_200), 11 * 3_600);
        assert_eq!(slot_start(1_806_220_800 - 1), 1_806_181_200);
    }
    #[test]
    fn the_hours_are_configurable() {
        let morning = 1_800_003_600; // 10:00 CET
        let hourly: Vec<u8> = (0..24).collect();
        assert_eq!(slot_start(morning + 1_801, &hourly), morning);
        assert_eq!(secs_until_next_slot(morning + 1_800, &hourly), Some(1_800));
        // midnight belongs to the next day
        assert_eq!(secs_until_next_slot(morning, &[0]), Some(14 * 3_600));
        assert_eq!(secs_until_next_slot(morning, &[]), None);
        // The clocks go forward on 2027-03-28: there is no 02:00 that day.
        let midnight = 1_806_188_400;
        assert_eq!(secs_until_next_slot(midnight + 3_600, &hourly), Some(3_600));
    }

    #[test]
    fn the_fastest_ones_cover_the_time_between_summaries() {
        let ten = 1_800_003_600; // 10:00 CET
        let every = |n: usize| (0..24).step_by(n).collect::<Vec<u8>>();
        let hours = |now, list: &[u8]| fastest_window(now, list) as f64 / 3_600.0;
        for n in [1, 2, 3, 6, 12] {
            assert_eq!(hours(ten + 1, &every(n)), n as f64);
        }
        assert_eq!(hours(ten + 1, &[10, 22]), 12.0);
        assert_eq!(hours(ten + 1, &[10]), 24.0);
        assert_eq!(hours(ten + 1, &[]), 24.0);
        // uneven hours: 9:00 → 10:00, 10:00 → 14:00, 14:00 → 9:00
        let uneven = &[9, 10, 14];
        assert_eq!(hours(ten + 1, uneven), 1.0);
        assert_eq!(hours(ten + 4 * 3_600 + 1, uneven), 4.0);
        assert_eq!(hours(ten + 23 * 3_600 + 1, uneven), 19.0);
    }

    #[test]
    fn options_are_checked_and_old_ones_still_load() {
        let o: Options = serde_json::from_str(r#"{"hours":[22,8,22],"top":20}"#).unwrap();
        let o = o.checked().unwrap();
        assert_eq!((o.hours.as_slice(), o.top), (&[8, 22][..], 20));
        assert!(o.contents && o.fastest, "the rest keeps its default");
        assert_eq!(o.fastest_top, 5, "saved before the second ranking");
        assert!(!o.bits && !o.decimals, "saved before the choices");
        let off: Options = serde_json::from_str(r#"{"fastest":false}"#).unwrap();
        assert!(!off.checked().unwrap().fastest, "it stays off");
        let none = Options {
            fastest_top: 0,
            ..Default::default()
        };
        assert!(!none.checked().unwrap().fastest);
        let bad = |f: fn(&mut Options)| {
            let mut o = Options::default();
            f(&mut o);
            o.checked().is_err()
        };
        assert!(bad(|o| o.hours = vec![24]));
        assert!(bad(|o| o.top = 21));
        assert!(bad(|o| {
            (o.top, o.contents, o.uploaded, o.fastest) = (0, false, false, false);
        }));
        assert!(!bad(|o| o.hours.clear()), "only by hand");
    }
}
