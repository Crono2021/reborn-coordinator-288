//! Hoster accounts their worker reported as refused by AllDebrid
//! (`FailRequest::source_banned`): no hoster jobs until the block expires.
//!
//! Workers call a ban anything AllDebrid refuses the account for, also a full
//! magnet list or a blocked IP address, so the code in their reason decides
//! how long the block lasts and whether their dead links are to be believed.
//! Both are worked out from the stored reason and date, so blocks from before
//! they expired follow the same terms.

use super::{Store, StoreError};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::HashSet;

/// How long an account AllDebrid suspended gets no hoster jobs.
pub const ACCOUNT_BAN_SECS: i64 = 24 * 60 * 60;
/// The same for any other refusal (full magnet list, IP address or VPN not
/// accepted, no premium, unknown codes): it may be over soon.
pub const ACCOUNT_REFUSED_SECS: i64 = 60 * 60;

/// AllDebrid's codes for a suspended account.
const BAN_CODES: [&str; 2] = ["ACCOUNT_INVALID", "AUTH_USER_BANNED"];
/// What a worker sends, without any code, once it knows it is suspended.
const SUSPENDED: &str = "AllDebrid account suspended";

/// AllDebrid's code in a worker's reason: the first `UPPER_CASE` word. What
/// follows it is AllDebrid's free text.
fn code_of(reason: &str) -> Option<&str> {
    reason
        .split(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
        .find(|w| w.contains('_') && w.starts_with(|c: char| c.is_ascii_uppercase()))
}

/// Whether AllDebrid suspended the account, rather than refusing it for
/// something that passes.
pub fn is_account_ban(reason: &str) -> bool {
    code_of(reason).map_or_else(|| reason.contains(SUSPENDED), |c| BAN_CODES.contains(&c))
}

/// When a block that started at `banned_at` ends.
fn end_of(reason: &str, banned_at: i64) -> i64 {
    banned_at
        + if is_account_ban(reason) {
            ACCOUNT_BAN_SECS
        } else {
            ACCOUNT_REFUSED_SECS
        }
}

/// A blocked account, for the panel.
#[derive(Debug, Clone, Serialize)]
pub struct BlockedAccount {
    /// `ad:<anonymous fingerprint>`, or `worker:<id>` when it sent none.
    pub account: String,
    pub worker_id: String,
    /// Nick or name of the worker that reported it.
    pub worker: Option<String>,
    pub reason: String,
    /// AllDebrid's code, when the reason has one.
    pub code: Option<String>,
    /// Suspended by AllDebrid (else: refused for something that passes).
    pub suspended: bool,
    pub banned_at: i64,
    pub expires_at: i64,
}

/// End of the last block of `account`, which may be over.
fn last_end(conn: &Connection, account: &str) -> Result<Option<i64>, StoreError> {
    Ok(conn
        .query_row(
            "SELECT reason, banned_at FROM banned_source_accounts WHERE account = ?1",
            [account],
            |r| Ok(end_of(&r.get::<_, String>(0)?, r.get(1)?)),
        )
        .optional()?)
}

/// Blocks `account` from `now` on. A lesser refusal does not shorten a ban
/// still in force.
pub(super) fn block(
    conn: &Connection,
    account: &str,
    worker_id: &str,
    reason: &str,
    now: i64,
) -> Result<(), StoreError> {
    if last_end(conn, account)?.is_some_and(|end| end > end_of(reason, now)) {
        return Ok(());
    }
    conn.execute(
        "INSERT INTO banned_source_accounts (account, worker_id, reason, banned_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (account) DO UPDATE
         SET worker_id = excluded.worker_id, reason = excluded.reason,
             banned_at = excluded.banned_at",
        params![account, worker_id, reason, now],
    )?;
    Ok(())
}

pub(super) fn is_blocked(conn: &Connection, account: &str, now: i64) -> Result<bool, StoreError> {
    Ok(last_end(conn, account)?.is_some_and(|end| end > now))
}

/// How many accounts and workers reported the link of `job` down. A suspended
/// account answers "link down" for live links: its reports from before the end
/// of the ban do not count, also once it is over.
pub(super) fn down_reports(conn: &Connection, job: &str) -> Result<(usize, usize), StoreError> {
    let mut st = conn.prepare_cached(
        "SELECT r.account, r.worker_id, r.reported_at, b.reason, b.banned_at
         FROM job_unavailable_reports r
         LEFT JOIN banned_source_accounts b ON b.account = r.account
         WHERE r.job_id = ?1",
    )?;
    let mut rows = st.query([job])?;
    let (mut accounts, mut workers) = (HashSet::new(), HashSet::new());
    while let Some(r) = rows.next()? {
        let reported_at: i64 = r.get(2)?;
        if let Some(reason) = r.get::<_, Option<String>>(3)?
            && is_account_ban(&reason)
            && reported_at < end_of(&reason, r.get(4)?)
        {
            continue;
        }
        accounts.insert(r.get::<_, String>(0)?);
        workers.insert(r.get::<_, String>(1)?);
    }
    Ok((accounts.len(), workers.len()))
}

impl Store {
    /// Accounts blocked right now, latest first.
    pub fn blocked_accounts(&self, now: i64) -> Result<Vec<BlockedAccount>, StoreError> {
        let c = self.read();
        let mut st = c.prepare(
            "SELECT b.account, b.worker_id, COALESCE(w.nick, w.name), b.reason, b.banned_at
             FROM banned_source_accounts b LEFT JOIN workers w ON w.id = b.worker_id
             ORDER BY b.banned_at DESC, b.account",
        )?;
        let rows = st.query_map([], |r| {
            let reason: String = r.get(3)?;
            let banned_at = r.get(4)?;
            Ok(BlockedAccount {
                account: r.get(0)?,
                worker_id: r.get(1)?,
                worker: r.get(2)?,
                code: code_of(&reason).map(str::to_owned),
                suspended: is_account_ban(&reason),
                banned_at,
                expires_at: end_of(&reason, banned_at),
                reason,
            })
        })?;
        let mut all: Vec<BlockedAccount> = rows.collect::<Result<_, _>>()?;
        all.retain(|b| b.expires_at > now);
        Ok(all)
    }

    /// Lifts a block by hand: the account gets hoster jobs again and its
    /// "link down" reports count.
    pub fn unblock_account(&self, account: &str, now: i64) -> Result<(), StoreError> {
        let mut c = self.conn.lock().unwrap();
        let tx = c.transaction()?;
        let worker: String = tx
            .query_row(
                "DELETE FROM banned_source_accounts WHERE account = ?1 RETURNING worker_id",
                [account],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(StoreError::NotFound)?;
        Self::event(
            &tx,
            now,
            None,
            Some(&worker),
            "source_unblocked",
            Some(account),
        );
        tx.commit()?;
        Ok(())
    }
}
