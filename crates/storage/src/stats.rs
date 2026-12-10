//! M6 (W1): Shields statistics for manul://dashboard.
//!
//! CONTRACT (frozen for M6): `SCHEMA_V7`, the public types and the
//! `SessionStore` methods below. Only aggregate counts are stored: hourly
//! totals and per-day blocked counts per registrable domain. Private windows
//! never call these (the app's `Persist` gate drops their writes). Domain rows
//! older than `DOMAIN_RETENTION_DAYS` are pruned; hourly totals are kept.
//! The lifetime `shields_stats.blocked` counter stays the All-time blocked
//! total (it predates v7).

use std::{collections::HashMap, net::IpAddr};

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::{Result, SessionStore};

pub(crate) const SCHEMA_V7: &str = "
CREATE TABLE stats_hourly (
    hour INTEGER PRIMARY KEY,
    blocked INTEGER NOT NULL DEFAULT 0,
    upgraded INTEGER NOT NULL DEFAULT 0,
    stripped INTEGER NOT NULL DEFAULT 0,
    cookies_deleted INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE blocked_domains (
    day INTEGER NOT NULL,
    domain TEXT NOT NULL,
    count INTEGER NOT NULL,
    PRIMARY KEY (day, domain)
);
";

/// Per-domain rows older than this many days are deleted.
pub const DOMAIN_RETENTION_DAYS: i64 = 90;

/// Counts gathered in memory between flushes (one window's worth).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatsDelta {
    pub blocked: u32,
    pub upgraded: u32,
    pub stripped: u32,
    /// Sites whose cookies cookie auto-delete removed.
    pub cookies_deleted: u32,
    /// Blocked requests by request host (lowercased; normalized to the
    /// registrable domain by `record_stats`).
    pub domains: HashMap<String, u32>,
}

impl StatsDelta {
    /// Count one blocked request to `host` (`None` when the URL had no host).
    pub fn record_block(&mut self, host: Option<&str>) {
        self.blocked = self.blocked.saturating_add(1);
        if let Some(host) = host.filter(|host| !host.is_empty()) {
            let count = self.domains.entry(host.to_ascii_lowercase()).or_default();
            *count = count.saturating_add(1);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.blocked == 0 && self.upgraded == 0 && self.stripped == 0 && self.cookies_deleted == 0
    }
}

/// Dashboard range switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatsRange {
    /// Since local midnight, 24 hourly buckets.
    Today,
    /// Last 7 local days, daily buckets.
    Week,
    /// Last 30 local days, daily buckets.
    Month,
    /// Everything, monthly buckets.
    All,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct StatsTally {
    pub blocked: u64,
    pub upgraded: u64,
    pub stripped: u64,
    pub cookies_deleted: u64,
}

/// One chart bar: blocked requests in `[start, start + bucket length)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct StatsBucket {
    /// Unix seconds (local bucket boundary expressed in UTC).
    pub start: i64,
    pub blocked: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DomainCount {
    pub domain: String,
    pub count: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct StatsSummary {
    pub tally: StatsTally,
    /// The previous period of equal length (`None` for `All`).
    pub previous: Option<StatsTally>,
    /// Oldest first; empty buckets included so the chart has fixed slots.
    pub series: Vec<StatsBucket>,
    /// Top blocked domains in the range, most blocked first (at most 8).
    pub domains: Vec<DomainCount>,
}

const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;

impl StatsTally {
    fn add(&mut self, other: Self) {
        self.blocked += other.blocked;
        self.upgraded += other.upgraded;
        self.stripped += other.stripped;
        self.cookies_deleted += other.cookies_deleted;
    }

    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            blocked: read_count(row, 1)?,
            upgraded: read_count(row, 2)?,
            stripped: read_count(row, 3)?,
            cookies_deleted: read_count(row, 4)?,
        })
    }
}

fn read_count(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<u64> {
    let value: i64 = row.get(column)?;
    u64::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(column, value))
}

fn prune_domains(conn: &Connection, now: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM blocked_domains WHERE day < ?1",
        [now.div_euclid(DAY) - DOMAIN_RETENTION_DAYS],
    )?;
    Ok(())
}

impl SessionStore {
    /// Add `delta` to the bucket for `now` (Unix seconds).
    pub fn record_stats(&self, now: i64, delta: &StatsDelta) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO stats_hourly VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(hour) DO UPDATE SET blocked = blocked + excluded.blocked,
                 upgraded = upgraded + excluded.upgraded, stripped = stripped + excluded.stripped,
                 cookies_deleted = cookies_deleted + excluded.cookies_deleted",
            params![
                now.div_euclid(HOUR),
                delta.blocked,
                delta.upgraded,
                delta.stripped,
                delta.cookies_deleted
            ],
        )?;
        {
            let mut insert = tx.prepare_cached(
                "INSERT INTO blocked_domains VALUES (?1, ?2, ?3)
                 ON CONFLICT(day, domain) DO UPDATE SET count = count + excluded.count",
            )?;
            for (host, count) in &delta.domains {
                let host = host.trim_end_matches('.').to_ascii_lowercase();
                if host.is_empty() || *count == 0 {
                    continue;
                }
                let domain = if host.trim_matches(['[', ']']).parse::<IpAddr>().is_ok() {
                    &host
                } else {
                    psl::domain_str(&host).unwrap_or(&host)
                };
                insert.execute(params![now.div_euclid(DAY), domain, count])?;
            }
        }
        prune_domains(&tx, now)?;
        tx.commit()?;
        Ok(())
    }

    /// Summarize using a fixed local offset, east of UTC positive.
    pub fn stats_summary(
        &self,
        range: StatsRange,
        now: i64,
        utc_offset_secs: i32,
    ) -> Result<StatsSummary> {
        let offset = i64::from(utc_offset_secs);
        let midnight = (now + offset).div_euclid(DAY) * DAY - offset;
        let (slots, width) = match range {
            StatsRange::Today => (24, HOUR),
            StatsRange::Week => (7, DAY),
            StatsRange::Month => (30, DAY),
            StatsRange::All => (0, 0),
        };
        let mut summary = StatsSummary::default();
        let first_day = if range == StatsRange::All {
            self.monthly_stats(&mut summary, now, offset)?;
            summary.tally.blocked = summary
                .tally
                .blocked
                .max(self.blocked_requests()?.max(0) as u64);
            i64::MIN
        } else {
            let start = midnight + DAY - slots * width;
            let previous_start = start - slots * width;
            let previous_end = if range == StatsRange::Today {
                (now - DAY).div_euclid(HOUR) * HOUR
            } else {
                start - 1
            };
            summary.series = (0..slots)
                .map(|slot| StatsBucket {
                    start: start + slot * width,
                    blocked: 0,
                })
                .collect();
            let mut previous = StatsTally::default();
            let mut query = self.conn.prepare_cached(
                "SELECT hour, blocked, upgraded, stripped, cookies_deleted
                 FROM stats_hourly WHERE hour BETWEEN ?1 AND ?2",
            )?;
            // The stored UTC hour starts determine placement. With fractional offsets,
            // an aggregate spanning a local boundary cannot be split.
            let mut rows = query.query(params![
                previous_start.div_euclid(HOUR) + i64::from(previous_start.rem_euclid(HOUR) != 0),
                now.div_euclid(HOUR),
            ])?;
            while let Some(row) = rows.next()? {
                let at = row.get::<_, i64>(0)? * HOUR;
                let tally = StatsTally::read(row)?;
                if at <= previous_end {
                    previous.add(tally);
                } else if at >= start {
                    summary.tally.add(tally);
                    summary.series[((at - start) / width) as usize].blocked += tally.blocked;
                }
            }
            summary.previous = Some(previous);
            // Only UTC-day aggregates exist, so include days overlapping the local window.
            start.div_euclid(DAY)
        };
        let mut query = self.conn.prepare_cached(
            "SELECT domain, SUM(count) AS total FROM blocked_domains
             WHERE day BETWEEN ?1 AND ?2 GROUP BY domain
             ORDER BY total DESC, domain ASC LIMIT 8",
        )?;
        summary.domains = query
            .query_map(params![first_day, now.div_euclid(DAY)], |row| {
                Ok(DomainCount {
                    domain: row.get(0)?,
                    count: read_count(row, 1)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(summary)
    }

    fn monthly_stats(&self, summary: &mut StatsSummary, now: i64, offset: i64) -> Result<()> {
        let mut query = self.conn.prepare_cached(
            "WITH RECURSIVE totals AS (
                 SELECT date(hour * 3600 + ?1, 'unixepoch', 'start of month') AS month,
                        SUM(blocked) AS blocked, SUM(upgraded) AS upgraded,
                        SUM(stripped) AS stripped, SUM(cookies_deleted) AS cookies_deleted
                 FROM stats_hourly WHERE hour <= ?2 GROUP BY month
             ), months(month) AS (
                 SELECT MIN(month) FROM totals
                 UNION ALL
                 SELECT date(month, '+1 month') FROM months
                 WHERE month < date(?3 + ?1, 'unixepoch', 'start of month')
             )
             SELECT unixepoch(months.month) - ?1, COALESCE(blocked, 0), COALESCE(upgraded, 0),
                    COALESCE(stripped, 0), COALESCE(cookies_deleted, 0)
             FROM months LEFT JOIN totals USING (month)
             WHERE months.month IS NOT NULL ORDER BY months.month",
        )?;
        let mut rows = query.query(params![offset, now.div_euclid(HOUR), now])?;
        while let Some(row) = rows.next()? {
            let tally = StatsTally::read(row)?;
            summary.tally.add(tally);
            summary.series.push(StatsBucket {
                start: row.get(0)?,
                blocked: tally.blocked,
            });
        }
        Ok(())
    }

    /// Delete per-domain rows older than `DOMAIN_RETENTION_DAYS` before `now`.
    pub fn prune_blocked_domains(&self, now: i64) -> Result<()> {
        prune_domains(&self.conn, now)
    }

    /// Clear per-site blocked-domain rows at or after `since` (all of them
    /// when `None`), keeping the aggregate hourly/lifetime counters. Rows
    /// are bucketed by whole UTC day, so honouring `since` at day
    /// granularity may also drop earlier counts from that same day.
    pub fn clear_blocked_domains(&self, since: Option<i64>) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM blocked_domains WHERE ?1 IS NULL OR day >= ?1",
            [since.map(|at| at.div_euclid(DAY))],
        )?;
        tx.commit()?;
        self.checkpoint();
        Ok(())
    }

    /// Clear the v7 tables and reset the lifetime blocked counter atomically.
    pub fn clear_stats(&self) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute_batch(
            "DELETE FROM stats_hourly; DELETE FROM blocked_domains;
             UPDATE shields_stats SET blocked = 0 WHERE id = 1;",
        )?;
        tx.commit()?;
        self.checkpoint();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delta(blocked: u32) -> StatsDelta {
        StatsDelta {
            blocked,
            upgraded: blocked * 2,
            stripped: blocked * 3,
            cookies_deleted: blocked * 4,
            ..StatsDelta::default()
        }
    }

    #[test]
    fn flushes_accumulate_within_an_hour() {
        let store = SessionStore::open_in_memory().unwrap();
        for (time, count) in [(HOUR, 2), (2 * HOUR - 1, 3), (2 * HOUR, 7)] {
            store.record_stats(time, &delta(count)).unwrap();
        }
        let summary = store.stats_summary(StatsRange::Today, 2 * HOUR, 0).unwrap();
        assert_eq!(summary.series[1].blocked, 5);
        assert_eq!(summary.series[2].blocked, 7);
        assert_eq!(summary.tally.blocked, 12);
    }

    #[test]
    fn ranges_compare_with_the_immediately_preceding_period() {
        let store = SessionStore::open_in_memory().unwrap();
        let now = 100 * DAY + HOUR;
        for (days_ago, count) in [(0, 1), (1, 2), (6, 4), (7, 8), (29, 16), (30, 32), (60, 64)] {
            store
                .record_stats(now - days_ago * DAY, &delta(count))
                .unwrap();
        }
        for (range, slots, current, previous) in [
            (StatsRange::Today, 24, 1, 2),
            (StatsRange::Week, 7, 7, 8),
            (StatsRange::Month, 30, 31, 32),
        ] {
            let summary = store.stats_summary(range, now, 0).unwrap();
            assert_eq!(summary.series.len(), slots);
            assert_eq!(
                summary.tally,
                StatsTally {
                    blocked: current,
                    upgraded: current * 2,
                    stripped: current * 3,
                    cookies_deleted: current * 4
                }
            );
            assert_eq!(summary.previous.unwrap().blocked, previous);
        }
    }

    #[test]
    fn today_compares_only_the_elapsed_hours_of_yesterday() {
        let store = SessionStore::open_in_memory().unwrap();
        let now = 100 * DAY + 2 * HOUR + 30;
        for (at, count) in [(now, 5), (now - DAY, 7), (now - DAY + HOUR, 29)] {
            store.record_stats(at, &delta(count)).unwrap();
        }
        let summary = store.stats_summary(StatsRange::Today, now, 0).unwrap();
        assert_eq!(summary.tally.blocked, 5);
        assert_eq!(summary.previous.unwrap().blocked, 7);
    }

    #[test]
    fn buckets_follow_local_midnight_and_calendar_months() {
        let store = SessionStore::open_in_memory().unwrap();
        let offset = 5 * HOUR + HOUR / 2;
        let local_midnight = 90 * DAY - offset;
        let now = local_midnight + 3 * HOUR;
        store
            .record_stats(local_midnight + HOUR, &delta(9))
            .unwrap();
        let today = store
            .stats_summary(StatsRange::Today, now, offset as i32)
            .unwrap();
        assert_eq!(today.series.len(), 24);
        assert_eq!(today.series[0].start, local_midnight);
        assert_eq!(today.series[1].start, local_midnight + HOUR);
        // The whole UTC hour starts half an hour before the affected local hour.
        assert_eq!(today.series[0].blocked, 9);
        let week = store
            .stats_summary(StatsRange::Week, now, offset as i32)
            .unwrap();
        assert_eq!(week.series[0].start, local_midnight - 6 * DAY);
        assert_eq!(week.series[6].blocked, 9);

        store.record_stats(DAY, &delta(4)).unwrap();
        let all = store
            .stats_summary(StatsRange::All, now, offset as i32)
            .unwrap();
        assert_eq!(
            all.series.iter().map(|bar| bar.start).collect::<Vec<_>>(),
            [0, 31 * DAY, 59 * DAY, 90 * DAY].map(|start| start - offset)
        );
        assert_eq!(
            all.series.iter().map(|bar| bar.blocked).collect::<Vec<_>>(),
            [4, 0, 0, 9]
        );
        assert_eq!(all.previous, None);
    }

    #[test]
    fn domain_counts_normalize_and_rank_with_stable_ties() {
        let store = SessionStore::open_in_memory().unwrap();
        let now = 100 * DAY;
        let mut data = delta(80);
        data.domains.extend(
            [
                ("AD.Example.co.uk.", 7),
                ("b.example.co.uk", 8),
                ("127.0.0.1", 11),
                ("[::1]", 10),
                ("localhost", 9),
            ]
            .map(|(host, count)| (host.to_owned(), count)),
        );
        for i in 0..8 {
            data.domains.insert(format!("site{i}.com"), 1);
        }
        store.record_stats(now, &data).unwrap();
        let actual = store
            .stats_summary(StatsRange::Today, now, 0)
            .unwrap()
            .domains;
        assert_eq!(
            actual
                .iter()
                .map(|domain| (domain.domain.as_str(), domain.count))
                .collect::<Vec<_>>(),
            [
                ("example.co.uk", 15),
                ("127.0.0.1", 11),
                ("[::1]", 10),
                ("localhost", 9),
                ("site0.com", 1),
                ("site1.com", 1),
                ("site2.com", 1),
                ("site3.com", 1)
            ]
        );
    }

    #[test]
    fn prune_on_flush_and_startup_keeps_the_cutoff_day_and_hourly_totals() {
        let store = SessionStore::open_in_memory().unwrap();
        let mut data = StatsDelta::default();
        data.record_block(Some("example.com"));
        store.record_stats(DAY, &data).unwrap();
        store.record_stats(2 * DAY, &data).unwrap();
        store.record_stats(92 * DAY, &data).unwrap();
        let all = || store.stats_summary(StatsRange::All, 95 * DAY, 0).unwrap();
        assert_eq!(all().domains[0].count, 2);
        store.prune_blocked_domains(93 * DAY).unwrap();
        assert_eq!(all().domains[0].count, 1);
        assert_eq!(all().tally.blocked, 3);
    }

    #[test]
    fn all_time_tally_covers_lifetime_counts_from_before_v7() {
        let store = SessionStore::open_in_memory().unwrap();
        store.add_blocked_requests(60).unwrap();
        let all = || store.stats_summary(StatsRange::All, DAY, 0).unwrap();
        assert_eq!(all().tally.blocked, 60);
        assert!(all().series.is_empty());
        store.record_stats(DAY, &delta(20)).unwrap();
        assert_eq!(all().tally.blocked, 60);
        assert_eq!(all().series[0].blocked, 20);
        store.record_stats(DAY, &delta(70)).unwrap();
        assert_eq!(all().tally.blocked, 90);
    }

    #[test]
    fn clearing_blocked_domains_honours_since_and_keeps_aggregates() {
        let store = SessionStore::open_in_memory().unwrap();
        let mut data = StatsDelta::default();
        data.record_block(Some("old.example.com"));
        store.record_stats(10 * DAY, &data).unwrap();
        let mut data = StatsDelta::default();
        data.record_block(Some("new.example.com"));
        store.record_stats(20 * DAY, &data).unwrap();
        store.add_blocked_requests(5).unwrap();
        store.clear_blocked_domains(Some(15 * DAY)).unwrap();
        let summary = store.stats_summary(StatsRange::All, 25 * DAY, 0).unwrap();
        assert_eq!(
            summary
                .domains
                .iter()
                .map(|d| d.domain.as_str())
                .collect::<Vec<_>>(),
            ["example.com"]
        );
        // Aggregate counters are untouched by a per-site clear.
        assert_eq!(summary.tally.blocked, 5);
        assert_eq!(store.blocked_requests().unwrap(), 5);
        store.clear_blocked_domains(None).unwrap();
        assert!(
            store
                .stats_summary(StatsRange::All, 25 * DAY, 0)
                .unwrap()
                .domains
                .is_empty()
        );
    }

    #[test]
    fn clear_empties_both_tables_and_the_lifetime_counter() {
        let store = SessionStore::open_in_memory().unwrap();
        let mut data = StatsDelta::default();
        data.record_block(Some("example.org"));
        store.record_stats(0, &data).unwrap();
        store.add_blocked_requests(20).unwrap();
        store.clear_stats().unwrap();
        assert_eq!(store.blocked_requests().unwrap(), 0);
        assert_eq!(
            store.stats_summary(StatsRange::All, 0, 0).unwrap(),
            StatsSummary::default()
        );
    }

    #[test]
    fn v6_upgrade_preserves_history_and_the_lifetime_counter() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("migration.db");
        {
            let store = SessionStore::open(&path).unwrap();
            store
                .record_visit("https://example.com/", "Example", 1)
                .unwrap();
            store.add_blocked_requests(19).unwrap();
            store
                .conn
                .execute_batch(
                    "DROP TABLE stats_hourly; DROP TABLE blocked_domains; DROP TABLE favicons;
                     PRAGMA user_version = 6;",
                )
                .unwrap();
        }
        let store = SessionStore::open(&path).unwrap();
        assert_eq!(store.suggest_history("", 1, 1).unwrap()[0].title, "Example");
        assert_eq!(
            store
                .stats_summary(StatsRange::All, 1, 0)
                .unwrap()
                .tally
                .blocked,
            19
        );
    }
}
