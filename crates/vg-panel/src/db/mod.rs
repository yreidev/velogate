mod alerts;
mod metrics;
mod nodes;
mod policies;
#[cfg(test)]
mod tests;
mod types;

use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};
use parking_lot::Mutex;
use rand::RngExt;
use rusqlite::{Connection, OptionalExtension, params};
use vg_proto::{BillingMode, NodeRole, NodeStatus, OverrideMode, RuntimePolicySnapshot};

pub use self::types::{
    AlertChannel, AlertChannelKind, AlertChannelPublic, AlertEventRecord, AlertRuleConfig,
    MaintenanceReport, NodeEfficiencyRow, NodeRecord, OverviewPoint, OverviewResponse,
    OverviewTotals, PolicyVersionRecord, UpdateNodeMeta,
};

#[derive(Debug, Clone, serde::Serialize)]
pub struct AdminProfile {
    pub username: String,
    pub display_name: String,
    pub avatar_url: String,
}

const MAX_DISPLAY_NAME_CHARS: usize = 48;

pub fn validate_avatar_url(raw: &str) -> anyhow::Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if matches!(
        trimmed,
        "preset:indigo"
            | "preset:emerald"
            | "preset:amber"
            | "preset:rose"
            | "preset:cyan"
            | "preset:violet"
    ) {
        return Ok(trimmed.to_string());
    }
    if let Some(ver) = trimmed.strip_prefix("/api/auth/avatar?v=")
        && !ver.is_empty()
        && ver.len() <= 32
        && ver.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Ok(trimmed.to_string());
    }
    bail!("avatar must be a server-uploaded image or a built-in preset")
}

pub struct PanelDb {
    pub(super) conn: Mutex<Connection>,
}

impl PanelDb {
    /// Flush SQLite WAL cleanly on graceful Panel shutdown.
    pub fn checkpoint_wal(&self) {
        let conn = self.conn.lock();
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    }

    pub fn open(
        data_dir: &Path,
        admin_username: &str,
        initial_password: Option<&str>,
    ) -> anyhow::Result<(Arc<Self>, Option<String>)> {
        std::fs::create_dir_all(data_dir)
            .with_context(|| format!("failed to create data_dir {}", data_dir.display()))?;
        let db_path = data_dir.join("velogate-panel.db");
        let conn = Connection::open(&db_path)
            .with_context(|| format!("failed to open SQLite db {}", db_path.display()))?;

        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;

            CREATE TABLE IF NOT EXISTS admin_users (
                username TEXT PRIMARY KEY,
                password_hash TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS bootstrap_tokens (
                token_hash TEXT PRIMARY KEY,
                label TEXT NOT NULL,
                billing_mode TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL,
                expires_at_ms INTEGER NOT NULL,
                used_at_ms INTEGER
            );

            CREATE TABLE IF NOT EXISTS nodes (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                role TEXT NOT NULL,
                billing_mode TEXT NOT NULL,
                status TEXT NOT NULL,
                synced_version INTEGER NOT NULL DEFAULT 0,
                last_heartbeat_ms INTEGER NOT NULL DEFAULT 0,
                runtime_stats_json TEXT NOT NULL DEFAULT '{}',
                node_token_hash TEXT NOT NULL DEFAULT ''
            );

            CREATE TABLE IF NOT EXISTS config_versions (
                version INTEGER PRIMARY KEY AUTOINCREMENT,
                summary TEXT NOT NULL,
                snapshot_json TEXT NOT NULL,
                created_by TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS key_overrides (
                key_hash TEXT NOT NULL,
                config_version INTEGER NOT NULL,
                label TEXT NOT NULL DEFAULT '',
                force_return_encoding TEXT NOT NULL DEFAULT 'auto',
                force_delta TEXT NOT NULL DEFAULT 'auto',
                note TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (key_hash, config_version),
                FOREIGN KEY (config_version) REFERENCES config_versions(version)
            );

            CREATE TABLE IF NOT EXISTS metric_rollups (
                node_id TEXT NOT NULL,
                bucket_ts INTEGER NOT NULL,
                bucket_sec INTEGER NOT NULL,
                req_count INTEGER NOT NULL DEFAULT 0,
                raw_up_bytes INTEGER NOT NULL DEFAULT 0,
                blob_saved_bytes INTEGER NOT NULL DEFAULT 0,
                wire_up_bytes INTEGER NOT NULL DEFAULT 0,
                raw_down_bytes INTEGER NOT NULL DEFAULT 0,
                wire_down_bytes INTEGER NOT NULL DEFAULT 0,
                client_out_bytes INTEGER NOT NULL DEFAULT 0,
                steady_raw_up_bytes INTEGER NOT NULL DEFAULT 0,
                steady_wire_up_bytes INTEGER NOT NULL DEFAULT 0,
                nic_tx_bytes INTEGER NOT NULL DEFAULT 0,
                nic_rx_bytes INTEGER NOT NULL DEFAULT 0,
                origin_l3_out_est_bytes INTEGER NOT NULL DEFAULT 0,
                origin_retrans_segs INTEGER NOT NULL DEFAULT 0,
                retry_409_count INTEGER NOT NULL DEFAULT 0,
                delta_hits INTEGER NOT NULL DEFAULT 0,
                blob_hits INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (node_id, bucket_ts, bucket_sec)
            );

            CREATE TABLE IF NOT EXISTS anomaly_events (
                req_id TEXT PRIMARY KEY,
                node_id TEXT NOT NULL,
                ts_ms INTEGER NOT NULL,
                event_type TEXT NOT NULL,
                path TEXT NOT NULL,
                key_fp TEXT NOT NULL,
                detail_json TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_anomalies_ts ON anomaly_events(ts_ms DESC);
            CREATE INDEX IF NOT EXISTS idx_rollups_ts ON metric_rollups(bucket_ts);

            CREATE TABLE IF NOT EXISTS alert_channels (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                kind TEXT NOT NULL,
                enabled INTEGER NOT NULL DEFAULT 1,
                target_url TEXT NOT NULL DEFAULT '',
                secret TEXT NOT NULL DEFAULT '',
                chat_id TEXT NOT NULL DEFAULT '',
                created_at_ms INTEGER NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS alert_rules (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                rules_json TEXT NOT NULL,
                updated_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS alert_events (
                id TEXT PRIMARY KEY,
                rule_key TEXT NOT NULL,
                severity TEXT NOT NULL,
                state TEXT NOT NULL,
                node_id TEXT NOT NULL DEFAULT '',
                node_name TEXT NOT NULL DEFAULT '',
                group_name TEXT NOT NULL DEFAULT '',
                title TEXT NOT NULL,
                message TEXT NOT NULL,
                delivered_channels INTEGER NOT NULL DEFAULT 0,
                failed_channels INTEGER NOT NULL DEFAULT 0,
                last_error TEXT NOT NULL DEFAULT '',
                ts_ms INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_alert_events_ts ON alert_events(ts_ms DESC);
            "#,
        )?;

        // Zero-downtime idempotent column migration for existing v0.1.0-v0.1.3 SQLite databases.
        {
            let mut stmt = conn.prepare("PRAGMA table_info(metric_rollups)")?;
            let existing: std::collections::HashSet<String> = stmt
                .query_map([], |r| r.get::<_, String>(1))?
                .filter_map(Result::ok)
                .collect();
            for col in [
                "client_out_bytes",
                "steady_raw_up_bytes",
                "steady_wire_up_bytes",
            ] {
                if !existing.contains(col) {
                    conn.execute(
                        &format!(
                            "ALTER TABLE metric_rollups ADD COLUMN {col} INTEGER NOT NULL DEFAULT 0"
                        ),
                        [],
                    )?;
                }
            }
        }

        // Zero-downtime idempotent column migration for v0.3.1 node grouping, tags, notes & pricing.
        {
            let mut stmt = conn.prepare("PRAGMA table_info(nodes)")?;
            let existing: std::collections::HashSet<String> = stmt
                .query_map([], |r| r.get::<_, String>(1))?
                .filter_map(Result::ok)
                .collect();
            for (col, ddl) in [
                ("display_name", "TEXT NOT NULL DEFAULT ''"),
                ("group_name", "TEXT NOT NULL DEFAULT ''"),
                ("tags_json", "TEXT NOT NULL DEFAULT '[]'"),
                ("note", "TEXT NOT NULL DEFAULT ''"),
                ("unit_price_per_gib", "REAL"),
            ] {
                if !existing.contains(col) {
                    conn.execute(&format!("ALTER TABLE nodes ADD COLUMN {col} {ddl}"), [])?;
                }
            }
        }

        // Zero-downtime idempotent column migration for single-admin display name & custom avatar.
        {
            let mut stmt = conn.prepare("PRAGMA table_info(admin_users)")?;
            let existing: std::collections::HashSet<String> = stmt
                .query_map([], |r| r.get::<_, String>(1))?
                .filter_map(Result::ok)
                .collect();
            for (col, ddl) in [
                ("display_name", "TEXT NOT NULL DEFAULT ''"),
                ("avatar_url", "TEXT NOT NULL DEFAULT ''"),
            ] {
                if !existing.contains(col) {
                    conn.execute(
                        &format!("ALTER TABLE admin_users ADD COLUMN {col} {ddl}"),
                        [],
                    )?;
                }
            }
        }

        let db = Arc::new(Self {
            conn: Mutex::new(conn),
        });

        let generated_pwd = db.ensure_seed_data(admin_username, initial_password)?;
        Ok((db, generated_pwd))
    }

    fn ensure_seed_data(
        &self,
        admin_username: &str,
        initial_password: Option<&str>,
    ) -> anyhow::Result<Option<String>> {
        let conn = self.conn.lock();

        // Seed version 1 policy snapshot if table is empty.
        let version_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM config_versions", [], |r| r.get(0))?;
        if version_count == 0 {
            let snap = RuntimePolicySnapshot::default();
            let json = serde_json::to_string(&snap)?;
            conn.execute(
                "INSERT INTO config_versions (version, summary, snapshot_json, created_by, created_at_ms) VALUES (1, ?1, ?2, 'system', ?3)",
                params![snap.summary, json, now_ms()],
            )?;
        }

        // Seed admin user if none exist.
        let user_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM admin_users", [], |r| r.get(0))?;
        let mut generated = None;
        if user_count == 0 {
            let password = match initial_password {
                Some(p) if !p.trim().is_empty() => p.to_string(),
                _ => {
                    let rnd = random_hex(12);
                    generated = Some(rnd.clone());
                    rnd
                }
            };
            let hash = hash_password(&password)?;
            conn.execute(
                "INSERT INTO admin_users (username, password_hash, created_at_ms) VALUES (?1, ?2, ?3)",
                params![admin_username, hash, now_ms()],
            )?;
        }

        Ok(generated)
    }

    pub fn verify_admin_login(&self, username: &str, password: &str) -> bool {
        let hash_str: Option<String> = {
            let conn = self.conn.lock();
            conn.query_row(
                "SELECT password_hash FROM admin_users WHERE username = ?1",
                params![username],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
        };
        let Some(hash_str) = hash_str else {
            return false;
        };
        let Ok(parsed) = PasswordHash::new(&hash_str) else {
            return false;
        };
        Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok()
    }

    /// Single-admin password-only login: verifies the password against the primary admin account
    /// and returns its canonical username on success.
    pub fn verify_single_admin_password(&self, password: &str) -> Option<String> {
        let row: Option<(String, String)> = {
            let conn = self.conn.lock();
            conn.query_row(
                "SELECT username, password_hash FROM admin_users ORDER BY created_at_ms ASC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()
        };
        let (username, hash_str) = row?;
        let parsed = PasswordHash::new(&hash_str).ok()?;
        Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .ok()?;
        Some(username)
    }

    pub fn get_admin_profile(&self, username: &str) -> AdminProfile {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT username, display_name, avatar_url FROM admin_users WHERE username = ?1",
            params![username],
            |r| {
                Ok(AdminProfile {
                    username: r.get(0)?,
                    display_name: r.get(1)?,
                    avatar_url: r.get(2)?,
                })
            },
        )
        .optional()
        .ok()
        .flatten()
        .unwrap_or_else(|| AdminProfile {
            username: username.to_string(),
            display_name: String::new(),
            avatar_url: String::new(),
        })
    }

    pub fn update_admin_profile(
        &self,
        username: &str,
        display_name: Option<&str>,
        avatar_url: Option<&str>,
    ) -> anyhow::Result<AdminProfile> {
        let mut current = self.get_admin_profile(username);
        if let Some(dn) = display_name {
            let clean = dn.trim();
            if clean.chars().count() > MAX_DISPLAY_NAME_CHARS {
                bail!("display_name must be at most {MAX_DISPLAY_NAME_CHARS} characters");
            }
            if clean.chars().any(char::is_control) {
                bail!("display_name cannot contain control characters");
            }
            current.display_name = clean.to_string();
        }
        if let Some(av) = avatar_url {
            current.avatar_url = validate_avatar_url(av)?;
        }
        let conn = self.conn.lock();
        let updated = conn.execute(
            "UPDATE admin_users SET display_name = ?1, avatar_url = ?2 WHERE username = ?3",
            params![current.display_name, current.avatar_url, username],
        )?;
        if updated == 0 {
            bail!("admin user not found");
        }
        Ok(current)
    }

    pub fn change_admin_password(
        &self,
        username: &str,
        old_password: &str,
        new_password: &str,
    ) -> anyhow::Result<()> {
        if new_password.len() < 10 {
            bail!("new password must be at least 10 characters");
        }
        if !self.verify_admin_login(username, old_password) {
            bail!("current password is incorrect");
        }
        let new_hash = hash_password(new_password)?;
        let conn = self.conn.lock();
        let updated = conn.execute(
            "UPDATE admin_users SET password_hash = ?1 WHERE username = ?2",
            params![new_hash, username],
        )?;
        if updated == 0 {
            bail!("admin user not found");
        }
        Ok(())
    }
}

fn hash_password(password: &str) -> anyhow::Result<String> {
    let hash = Argon2::default()
        .hash_password(password.as_bytes())
        .map_err(|e| anyhow::anyhow!("argon2 hash failed: {e}"))?;
    Ok(hash.to_string())
}

pub fn random_hex(num_bytes: usize) -> String {
    let mut bytes = vec![0u8; num_bytes];
    rand::rng().fill(&mut bytes[..]);
    hex::encode(bytes)
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub(super) fn role_str(r: NodeRole) -> &'static str {
    match r {
        NodeRole::Edge => "edge",
        NodeRole::Origin => "origin",
    }
}

pub(super) fn parse_role(s: &str) -> NodeRole {
    match s {
        "origin" => NodeRole::Origin,
        _ => NodeRole::Edge,
    }
}

pub(super) fn billing_mode_str(b: BillingMode) -> &'static str {
    match b {
        BillingMode::OutOnly => "out_only",
        BillingMode::Bidirectional => "bidirectional",
    }
}

pub(super) fn parse_billing_mode(s: &str) -> BillingMode {
    match s {
        "bidirectional" => BillingMode::Bidirectional,
        _ => BillingMode::OutOnly,
    }
}

pub(super) fn status_str(s: NodeStatus) -> &'static str {
    match s {
        NodeStatus::Online => "online",
        NodeStatus::Bypass => "bypass",
        NodeStatus::Draining => "draining",
        NodeStatus::Offline => "offline",
    }
}

pub(super) fn parse_status(s: &str) -> NodeStatus {
    match s {
        "bypass" => NodeStatus::Bypass,
        "draining" => NodeStatus::Draining,
        "offline" => NodeStatus::Offline,
        _ => NodeStatus::Online,
    }
}

pub(super) fn override_str(m: OverrideMode) -> &'static str {
    match m {
        OverrideMode::Auto => "auto",
        OverrideMode::Off => "off",
    }
}
