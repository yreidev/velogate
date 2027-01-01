use rusqlite::{OptionalExtension, params};
use ulid::Ulid;

use super::{AlertChannel, AlertChannelKind, AlertEventRecord, AlertRuleConfig, PanelDb, now_ms};

impl PanelDb {
    pub fn list_alert_channels(&self) -> anyhow::Result<Vec<AlertChannel>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, name, kind, enabled, target_url, secret, chat_id, created_at_ms, updated_at_ms
             FROM alert_channels ORDER BY created_at_ms ASC, name ASC",
        )?;
        let rows = stmt.query_map([], map_channel_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_alert_channel(&self, id: &str) -> anyhow::Result<Option<AlertChannel>> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT id, name, kind, enabled, target_url, secret, chat_id, created_at_ms, updated_at_ms
             FROM alert_channels WHERE id = ?1",
            params![id],
            map_channel_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn create_alert_channel(
        &self,
        name: &str,
        kind: AlertChannelKind,
        enabled: bool,
        target_url: &str,
        secret: &str,
        chat_id: &str,
    ) -> anyhow::Result<AlertChannel> {
        let id = format!("ch_{}", Ulid::generate().to_string().to_lowercase());
        let now = now_ms();
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO alert_channels (id, name, kind, enabled, target_url, secret, chat_id, created_at_ms, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                id,
                name.trim(),
                kind.as_str(),
                if enabled { 1 } else { 0 },
                target_url.trim(),
                secret.trim(),
                chat_id.trim(),
                now,
                now
            ],
        )?;
        Ok(AlertChannel {
            id,
            name: name.trim().to_string(),
            kind,
            enabled,
            target_url: target_url.trim().to_string(),
            secret: secret.trim().to_string(),
            chat_id: chat_id.trim().to_string(),
            created_at_ms: now,
            updated_at_ms: now,
        })
    }

    /// Update an alert channel; empty `target_url` / `secret` keeps the existing stored value
    /// unless `clear_secret` is explicitly true (prevents accidental secret wipe from masked UI).
    #[allow(clippy::too_many_arguments)]
    pub fn update_alert_channel(
        &self,
        id: &str,
        name: &str,
        kind: AlertChannelKind,
        enabled: bool,
        target_url: Option<&str>,
        secret: Option<&str>,
        clear_secret: bool,
        chat_id: &str,
    ) -> anyhow::Result<Option<AlertChannel>> {
        let Some(existing) = self.get_alert_channel(id)? else {
            return Ok(None);
        };
        let next_url = target_url
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(existing.target_url);
        let next_secret = if clear_secret {
            String::new()
        } else {
            secret
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or(existing.secret)
        };
        let now = now_ms();
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE alert_channels
             SET name = ?1, kind = ?2, enabled = ?3, target_url = ?4, secret = ?5, chat_id = ?6, updated_at_ms = ?7
             WHERE id = ?8",
            params![
                name.trim(),
                kind.as_str(),
                if enabled { 1 } else { 0 },
                next_url,
                next_secret,
                chat_id.trim(),
                now,
                id
            ],
        )?;
        Ok(Some(AlertChannel {
            id: id.to_string(),
            name: name.trim().to_string(),
            kind,
            enabled,
            target_url: next_url,
            secret: next_secret,
            chat_id: chat_id.trim().to_string(),
            created_at_ms: existing.created_at_ms,
            updated_at_ms: now,
        }))
    }

    pub fn delete_alert_channel(&self, id: &str) -> anyhow::Result<bool> {
        let conn = self.conn.lock();
        let affected = conn.execute("DELETE FROM alert_channels WHERE id = ?1", params![id])?;
        Ok(affected > 0)
    }

    pub fn get_alert_rules(&self) -> anyhow::Result<AlertRuleConfig> {
        let conn = self.conn.lock();
        let raw: Option<String> = conn
            .query_row("SELECT rules_json FROM alert_rules WHERE id = 1", [], |r| {
                r.get(0)
            })
            .optional()?;
        match raw {
            Some(json) => Ok(serde_json::from_str::<AlertRuleConfig>(&json)
                .unwrap_or_default()
                .sanitize()),
            None => Ok(AlertRuleConfig::default()),
        }
    }

    pub fn save_alert_rules(&self, rules: AlertRuleConfig) -> anyhow::Result<AlertRuleConfig> {
        let clean = rules.sanitize();
        let json = serde_json::to_string(&clean)?;
        let now = now_ms();
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO alert_rules (id, rules_json, updated_at_ms)
             VALUES (1, ?1, ?2)
             ON CONFLICT(id) DO UPDATE SET rules_json = excluded.rules_json, updated_at_ms = excluded.updated_at_ms",
            params![json, now],
        )?;
        Ok(clean)
    }

    pub fn insert_alert_event(&self, ev: &AlertEventRecord) -> anyhow::Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT OR REPLACE INTO alert_events (
                id, rule_key, severity, state, node_id, node_name, group_name,
                title, message, delivered_channels, failed_channels, last_error, ts_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                ev.id,
                ev.rule_key,
                ev.severity,
                ev.state,
                ev.node_id,
                ev.node_name,
                ev.group_name,
                ev.title,
                ev.message,
                ev.delivered_channels as i64,
                ev.failed_channels as i64,
                ev.last_error,
                ev.ts_ms
            ],
        )?;
        Ok(())
    }

    pub fn list_alert_events(&self, limit: usize) -> anyhow::Result<Vec<AlertEventRecord>> {
        let conn = self.conn.lock();
        let lim = limit.clamp(1, 500) as i64;
        let mut stmt = conn.prepare(
            "SELECT id, rule_key, severity, state, node_id, node_name, group_name,
                    title, message, delivered_channels, failed_channels, last_error, ts_ms
             FROM alert_events ORDER BY ts_ms DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![lim], |r| {
            Ok(AlertEventRecord {
                id: r.get(0)?,
                rule_key: r.get(1)?,
                severity: r.get(2)?,
                state: r.get(3)?,
                node_id: r.get(4)?,
                node_name: r.get(5)?,
                group_name: r.get(6)?,
                title: r.get(7)?,
                message: r.get(8)?,
                delivered_channels: r.get::<_, i64>(9)?.max(0) as u32,
                failed_channels: r.get::<_, i64>(10)?.max(0) as u32,
                last_error: r.get(11)?,
                ts_ms: r.get(12)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn count_recent_firing_alerts(&self, window_secs: i64) -> anyhow::Result<u64> {
        let since_ms = now_ms() - window_secs.max(60) * 1000;
        let conn = self.conn.lock();
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM alert_events WHERE state = 'firing' AND ts_ms >= ?1",
            params![since_ms],
            |r| r.get(0),
        )?;
        Ok(count.max(0) as u64)
    }

    pub fn clear_alert_events(&self) -> anyhow::Result<usize> {
        let conn = self.conn.lock();
        Ok(conn.execute("DELETE FROM alert_events", [])?)
    }
}

fn map_channel_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AlertChannel> {
    let kind_s: String = r.get(2)?;
    Ok(AlertChannel {
        id: r.get(0)?,
        name: r.get(1)?,
        kind: AlertChannelKind::parse(&kind_s).unwrap_or(AlertChannelKind::Webhook),
        enabled: r.get::<_, i64>(3)? != 0,
        target_url: r.get(4)?,
        secret: r.get(5)?,
        chat_id: r.get(6)?,
        created_at_ms: r.get(7)?,
        updated_at_ms: r.get(8)?,
    })
}
