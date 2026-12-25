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
use serde::{Deserialize, Serialize};
use ulid::Ulid;
use vg_proto::{
    AnomalyEventPayload, BillingMode, KeyOverrideRule, MetricRollupPayload, NodeRole, NodeStatus,
    OverrideMode, RegisterNodeRequest, RegisterNodeResponse, RuntimeNodeStats,
    RuntimePolicySnapshot, compute_sha256, encode_sha256_hex,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeRecord {
    pub id: String,
    pub name: String,
    pub role: NodeRole,
    pub billing_mode: BillingMode,
    pub status: NodeStatus,
    pub synced_version: i64,
    pub last_heartbeat_ms: i64,
    pub runtime_stats: RuntimeNodeStats,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolicyVersionRecord {
    pub version: i64,
    pub summary: String,
    pub snapshot: RuntimePolicySnapshot,
    pub created_by: String,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OverviewTotals {
    pub req_count: u64,
    pub raw_up_bytes: u64,
    pub blob_saved_bytes: u64,
    pub wire_up_bytes: u64,
    pub raw_down_bytes: u64,
    pub wire_down_bytes: u64,
    pub client_out_bytes: u64,
    pub steady_raw_up_bytes: u64,
    pub steady_wire_up_bytes: u64,
    pub nic_tx_bytes: u64,
    pub nic_rx_bytes: u64,
    pub origin_l3_out_est_bytes: u64,
    pub origin_retrans_segs: u64,
    pub retry_409_count: u64,
    pub delta_hits: u64,
    pub blob_hits: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverviewPoint {
    pub bucket_ts: i64,
    pub req_count: u64,
    pub raw_up_bytes: u64,
    pub wire_up_bytes: u64,
    pub raw_down_bytes: u64,
    pub wire_down_bytes: u64,
    pub client_out_bytes: u64,
    pub nic_tx_bytes: u64,
    pub nic_rx_bytes: u64,
    pub origin_l3_out_est_bytes: u64,
    pub retry_409_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeEfficiencyRow {
    pub node_id: String,
    pub name: String,
    pub billing_mode: BillingMode,
    pub status: NodeStatus,
    pub req_count: u64,
    pub raw_up_bytes: u64,
    pub wire_up_bytes: u64,
    pub blob_saved_bytes: u64,
    pub raw_down_bytes: u64,
    pub wire_down_bytes: u64,
    pub client_out_bytes: u64,
    pub steady_raw_up_bytes: u64,
    pub steady_wire_up_bytes: u64,
    pub origin_l3_out_est_bytes: u64,
    pub nic_tx_bytes: u64,
    pub retry_409_count: u64,
    pub origin_retrans_segs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverviewResponse {
    pub range: String,
    pub totals: OverviewTotals,
    pub series: Vec<OverviewPoint>,
    pub leaderboard: Vec<NodeEfficiencyRow>,
    pub online_nodes: usize,
    pub total_nodes: usize,
}

pub struct PanelDb {
    conn: Mutex<Connection>,
}

impl PanelDb {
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

    pub fn create_bootstrap_token(
        &self,
        label: &str,
        billing_mode: BillingMode,
        ttl_secs: i64,
    ) -> anyhow::Result<String> {
        let token = format!("vgk_boot_{}", random_hex(16));
        let token_hash = encode_sha256_hex(&compute_sha256(token.as_bytes()));
        let now = now_ms();
        let expires = now + ttl_secs.max(60) * 1000;
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO bootstrap_tokens (token_hash, label, billing_mode, created_at_ms, expires_at_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![token_hash, label, billing_mode_str(billing_mode), now, expires],
        )?;
        Ok(token)
    }

    pub fn register_node_with_bootstrap(
        &self,
        req: &RegisterNodeRequest,
    ) -> anyhow::Result<RegisterNodeResponse> {
        let token_hash = encode_sha256_hex(&compute_sha256(req.bootstrap_token.trim().as_bytes()));
        let now = now_ms();
        let conn = self.conn.lock();

        let row: Option<(i64, Option<i64>)> = conn
            .query_row(
                "SELECT expires_at_ms, used_at_ms FROM bootstrap_tokens WHERE token_hash = ?1",
                params![token_hash],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;

        let Some((expires_at_ms, used_at_ms)) = row else {
            bail!("invalid bootstrap token");
        };
        if used_at_ms.is_some() {
            bail!("bootstrap token already consumed");
        }
        if now > expires_at_ms {
            bail!("bootstrap token expired");
        }

        conn.execute(
            "UPDATE bootstrap_tokens SET used_at_ms = ?1 WHERE token_hash = ?2",
            params![now, token_hash],
        )?;

        let node_id = format!("node_{}", Ulid::generate().to_string().to_lowercase());
        let node_token = format!("vgk_node_{}", random_hex(24));
        let node_token_hash = encode_sha256_hex(&compute_sha256(node_token.as_bytes()));

        conn.execute(
            "INSERT INTO nodes (id, name, role, billing_mode, status, synced_version, last_heartbeat_ms, runtime_stats_json, node_token_hash)
             VALUES (?1, ?2, ?3, ?4, 'online', 0, ?5, '{}', ?6)",
            params![
                node_id,
                req.name,
                role_str(req.role),
                billing_mode_str(req.billing_mode),
                now,
                node_token_hash
            ],
        )?;

        drop(conn);
        let policy = self.latest_policy()?;
        Ok(RegisterNodeResponse {
            node_id,
            node_token,
            policy,
        })
    }

    pub fn verify_node_token(&self, node_id: &str, token: &str) -> bool {
        let provided_hash = encode_sha256_hex(&compute_sha256(token.trim().as_bytes()));
        let conn = self.conn.lock();
        let stored: Option<String> = conn
            .query_row(
                "SELECT node_token_hash FROM nodes WHERE id = ?1",
                params![node_id],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        stored.is_some_and(|h| h == provided_hash)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_node_hello(
        &self,
        node_id: &str,
        name: &str,
        role: NodeRole,
        billing_mode: BillingMode,
        status: NodeStatus,
        synced_version: i64,
        stats: &RuntimeNodeStats,
    ) -> anyhow::Result<()> {
        let stats_json = serde_json::to_string(stats)?;
        let now = now_ms();
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO nodes (id, name, role, billing_mode, status, synced_version, last_heartbeat_ms, runtime_stats_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               role = excluded.role,
               billing_mode = excluded.billing_mode,
               status = excluded.status,
               synced_version = excluded.synced_version,
               last_heartbeat_ms = excluded.last_heartbeat_ms,
               runtime_stats_json = excluded.runtime_stats_json",
            params![
                node_id,
                name,
                role_str(role),
                billing_mode_str(billing_mode),
                status_str(status),
                synced_version,
                now,
                stats_json
            ],
        )?;
        Ok(())
    }

    pub fn update_node_heartbeat(
        &self,
        node_id: &str,
        status: NodeStatus,
        synced_version: i64,
        stats: &RuntimeNodeStats,
    ) -> anyhow::Result<()> {
        let stats_json = serde_json::to_string(stats)?;
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE nodes SET status = ?1, synced_version = ?2, last_heartbeat_ms = ?3, runtime_stats_json = ?4 WHERE id = ?5",
            params![status_str(status), synced_version, now_ms(), stats_json, node_id],
        )?;
        Ok(())
    }

    pub fn set_node_status(&self, node_id: &str, status: NodeStatus) -> anyhow::Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "UPDATE nodes SET status = ?1 WHERE id = ?2",
            params![status_str(status), node_id],
        )?;
        Ok(())
    }

    pub fn list_nodes(&self) -> anyhow::Result<Vec<NodeRecord>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT id, name, role, billing_mode, status, synced_version, last_heartbeat_ms, runtime_stats_json
             FROM nodes ORDER BY last_heartbeat_ms DESC, name ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let role_s: String = r.get(2)?;
            let bm_s: String = r.get(3)?;
            let st_s: String = r.get(4)?;
            let stats_s: String = r.get(7)?;
            Ok(NodeRecord {
                id: r.get(0)?,
                name: r.get(1)?,
                role: parse_role(&role_s),
                billing_mode: parse_billing_mode(&bm_s),
                status: parse_status(&st_s),
                synced_version: r.get(5)?,
                last_heartbeat_ms: r.get(6)?,
                runtime_stats: serde_json::from_str(&stats_s).unwrap_or_default(),
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn upsert_rollup(&self, r: &MetricRollupPayload) -> anyhow::Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO metric_rollups (
                node_id, bucket_ts, bucket_sec, req_count, raw_up_bytes, blob_saved_bytes, wire_up_bytes,
                raw_down_bytes, wire_down_bytes, client_out_bytes, steady_raw_up_bytes, steady_wire_up_bytes,
                nic_tx_bytes, nic_rx_bytes, origin_l3_out_est_bytes,
                origin_retrans_segs, retry_409_count, delta_hits, blob_hits
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)
             ON CONFLICT(node_id, bucket_ts, bucket_sec) DO UPDATE SET
                req_count = req_count + excluded.req_count,
                raw_up_bytes = raw_up_bytes + excluded.raw_up_bytes,
                blob_saved_bytes = blob_saved_bytes + excluded.blob_saved_bytes,
                wire_up_bytes = wire_up_bytes + excluded.wire_up_bytes,
                raw_down_bytes = raw_down_bytes + excluded.raw_down_bytes,
                wire_down_bytes = wire_down_bytes + excluded.wire_down_bytes,
                client_out_bytes = client_out_bytes + excluded.client_out_bytes,
                steady_raw_up_bytes = steady_raw_up_bytes + excluded.steady_raw_up_bytes,
                steady_wire_up_bytes = steady_wire_up_bytes + excluded.steady_wire_up_bytes,
                nic_tx_bytes = nic_tx_bytes + excluded.nic_tx_bytes,
                nic_rx_bytes = nic_rx_bytes + excluded.nic_rx_bytes,
                origin_l3_out_est_bytes = origin_l3_out_est_bytes + excluded.origin_l3_out_est_bytes,
                origin_retrans_segs = origin_retrans_segs + excluded.origin_retrans_segs,
                retry_409_count = retry_409_count + excluded.retry_409_count,
                delta_hits = delta_hits + excluded.delta_hits,
                blob_hits = blob_hits + excluded.blob_hits",
            params![
                r.node_id,
                r.bucket_ts,
                r.bucket_sec,
                r.req_count as i64,
                r.raw_up_bytes as i64,
                r.blob_saved_bytes as i64,
                r.wire_up_bytes as i64,
                r.raw_down_bytes as i64,
                r.wire_down_bytes as i64,
                r.client_out_bytes as i64,
                r.steady_raw_up_bytes as i64,
                r.steady_wire_up_bytes as i64,
                r.nic_tx_bytes as i64,
                r.nic_rx_bytes as i64,
                r.origin_l3_out_est_bytes as i64,
                r.origin_retrans_segs as i64,
                r.retry_409_count as i64,
                r.delta_hits as i64,
                r.blob_hits as i64
            ],
        )?;
        Ok(())
    }

    pub fn insert_anomaly(&self, ev: &AnomalyEventPayload) -> anyhow::Result<()> {
        let detail_json = serde_json::to_string(&ev.detail)?;
        let conn = self.conn.lock();
        conn.execute(
            "INSERT OR REPLACE INTO anomaly_events (req_id, node_id, ts_ms, event_type, path, key_fp, detail_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                ev.req_id,
                ev.node_id,
                ev.ts_ms,
                ev.event_type,
                ev.path,
                ev.key_fp,
                detail_json
            ],
        )?;
        Ok(())
    }

    pub fn list_anomalies(
        &self,
        node_id: Option<&str>,
        limit: usize,
    ) -> anyhow::Result<Vec<AnomalyEventPayload>> {
        let conn = self.conn.lock();
        let lim = limit.clamp(1, 500) as i64;
        let mut out = Vec::new();
        if let Some(nid) = node_id {
            let mut stmt = conn.prepare(
                "SELECT req_id, node_id, ts_ms, event_type, path, key_fp, detail_json
                 FROM anomaly_events WHERE node_id = ?1 ORDER BY ts_ms DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![nid, lim], map_anomaly_row)?;
            for r in rows {
                out.push(r?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT req_id, node_id, ts_ms, event_type, path, key_fp, detail_json
                 FROM anomaly_events ORDER BY ts_ms DESC LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![lim], map_anomaly_row)?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    pub fn query_overview(&self, range: &str) -> anyhow::Result<OverviewResponse> {
        let window_secs: i64 = match range {
            "1h" => 3600,
            "7d" => 7 * 86400,
            "30d" => 30 * 86400,
            _ => 86400,
        };
        let now_secs = now_ms() / 1000;
        let since_ts = now_secs - window_secs;

        let nodes = self.list_nodes()?;
        let online_nodes = nodes
            .iter()
            .filter(|n| n.status != NodeStatus::Offline)
            .count();
        let total_nodes = nodes.len();

        let conn = self.conn.lock();
        let totals = conn.query_row(
            "SELECT
                COALESCE(SUM(req_count), 0),
                COALESCE(SUM(raw_up_bytes), 0),
                COALESCE(SUM(blob_saved_bytes), 0),
                COALESCE(SUM(wire_up_bytes), 0),
                COALESCE(SUM(raw_down_bytes), 0),
                COALESCE(SUM(wire_down_bytes), 0),
                COALESCE(SUM(client_out_bytes), 0),
                COALESCE(SUM(steady_raw_up_bytes), 0),
                COALESCE(SUM(steady_wire_up_bytes), 0),
                COALESCE(SUM(nic_tx_bytes), 0),
                COALESCE(SUM(nic_rx_bytes), 0),
                COALESCE(SUM(origin_l3_out_est_bytes), 0),
                COALESCE(SUM(origin_retrans_segs), 0),
                COALESCE(SUM(retry_409_count), 0),
                COALESCE(SUM(delta_hits), 0),
                COALESCE(SUM(blob_hits), 0)
             FROM metric_rollups WHERE bucket_ts >= ?1",
            params![since_ts],
            |r| {
                Ok(OverviewTotals {
                    req_count: r.get::<_, i64>(0)? as u64,
                    raw_up_bytes: r.get::<_, i64>(1)? as u64,
                    blob_saved_bytes: r.get::<_, i64>(2)? as u64,
                    wire_up_bytes: r.get::<_, i64>(3)? as u64,
                    raw_down_bytes: r.get::<_, i64>(4)? as u64,
                    wire_down_bytes: r.get::<_, i64>(5)? as u64,
                    client_out_bytes: r.get::<_, i64>(6)? as u64,
                    steady_raw_up_bytes: r.get::<_, i64>(7)? as u64,
                    steady_wire_up_bytes: r.get::<_, i64>(8)? as u64,
                    nic_tx_bytes: r.get::<_, i64>(9)? as u64,
                    nic_rx_bytes: r.get::<_, i64>(10)? as u64,
                    origin_l3_out_est_bytes: r.get::<_, i64>(11)? as u64,
                    origin_retrans_segs: r.get::<_, i64>(12)? as u64,
                    retry_409_count: r.get::<_, i64>(13)? as u64,
                    delta_hits: r.get::<_, i64>(14)? as u64,
                    blob_hits: r.get::<_, i64>(15)? as u64,
                })
            },
        )?;

        let mut stmt_series = conn.prepare(
            "SELECT
                bucket_ts,
                SUM(req_count),
                SUM(raw_up_bytes),
                SUM(wire_up_bytes),
                SUM(raw_down_bytes),
                SUM(wire_down_bytes),
                SUM(client_out_bytes),
                SUM(nic_tx_bytes),
                SUM(nic_rx_bytes),
                SUM(origin_l3_out_est_bytes),
                SUM(retry_409_count)
             FROM metric_rollups
             WHERE bucket_ts >= ?1
             GROUP BY bucket_ts
             ORDER BY bucket_ts ASC",
        )?;
        let series_rows = stmt_series.query_map(params![since_ts], |r| {
            Ok(OverviewPoint {
                bucket_ts: r.get(0)?,
                req_count: r.get::<_, i64>(1)? as u64,
                raw_up_bytes: r.get::<_, i64>(2)? as u64,
                wire_up_bytes: r.get::<_, i64>(3)? as u64,
                raw_down_bytes: r.get::<_, i64>(4)? as u64,
                wire_down_bytes: r.get::<_, i64>(5)? as u64,
                client_out_bytes: r.get::<_, i64>(6)? as u64,
                nic_tx_bytes: r.get::<_, i64>(7)? as u64,
                nic_rx_bytes: r.get::<_, i64>(8)? as u64,
                origin_l3_out_est_bytes: r.get::<_, i64>(9)? as u64,
                retry_409_count: r.get::<_, i64>(10)? as u64,
            })
        })?;
        let mut series = Vec::new();
        for p in series_rows {
            series.push(p?);
        }

        let mut stmt_lb = conn.prepare(
            "SELECT
                n.id, n.name, n.billing_mode, n.status,
                COALESCE(SUM(m.req_count), 0),
                COALESCE(SUM(m.raw_up_bytes), 0),
                COALESCE(SUM(m.wire_up_bytes), 0),
                COALESCE(SUM(m.blob_saved_bytes), 0),
                COALESCE(SUM(m.raw_down_bytes), 0),
                COALESCE(SUM(m.wire_down_bytes), 0),
                COALESCE(SUM(m.client_out_bytes), 0),
                COALESCE(SUM(m.steady_raw_up_bytes), 0),
                COALESCE(SUM(m.steady_wire_up_bytes), 0),
                COALESCE(SUM(m.origin_l3_out_est_bytes), 0),
                COALESCE(SUM(m.nic_tx_bytes), 0),
                COALESCE(SUM(m.retry_409_count), 0),
                COALESCE(SUM(m.origin_retrans_segs), 0)
             FROM nodes n
             LEFT JOIN metric_rollups m ON m.node_id = n.id AND m.bucket_ts >= ?1
             GROUP BY n.id
             ORDER BY COALESCE(SUM(m.raw_up_bytes), 0) DESC, n.name ASC",
        )?;
        let lb_rows = stmt_lb.query_map(params![since_ts], |r| {
            let bm_s: String = r.get(2)?;
            let st_s: String = r.get(3)?;
            Ok(NodeEfficiencyRow {
                node_id: r.get(0)?,
                name: r.get(1)?,
                billing_mode: parse_billing_mode(&bm_s),
                status: parse_status(&st_s),
                req_count: r.get::<_, i64>(4)? as u64,
                raw_up_bytes: r.get::<_, i64>(5)? as u64,
                wire_up_bytes: r.get::<_, i64>(6)? as u64,
                blob_saved_bytes: r.get::<_, i64>(7)? as u64,
                raw_down_bytes: r.get::<_, i64>(8)? as u64,
                wire_down_bytes: r.get::<_, i64>(9)? as u64,
                client_out_bytes: r.get::<_, i64>(10)? as u64,
                steady_raw_up_bytes: r.get::<_, i64>(11)? as u64,
                steady_wire_up_bytes: r.get::<_, i64>(12)? as u64,
                origin_l3_out_est_bytes: r.get::<_, i64>(13)? as u64,
                nic_tx_bytes: r.get::<_, i64>(14)? as u64,
                retry_409_count: r.get::<_, i64>(15)? as u64,
                origin_retrans_segs: r.get::<_, i64>(16)? as u64,
            })
        })?;
        let mut leaderboard = Vec::new();
        for row in lb_rows {
            leaderboard.push(row?);
        }

        Ok(OverviewResponse {
            range: range.to_string(),
            totals,
            series,
            leaderboard,
            online_nodes,
            total_nodes,
        })
    }

    pub fn latest_policy(&self) -> anyhow::Result<RuntimePolicySnapshot> {
        let conn = self.conn.lock();
        let (version, json): (i64, String) = conn.query_row(
            "SELECT version, snapshot_json FROM config_versions ORDER BY version DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let mut snap: RuntimePolicySnapshot = serde_json::from_str(&json)?;
        snap.version = version;
        Ok(snap)
    }

    pub fn list_policy_versions(&self, limit: usize) -> anyhow::Result<Vec<PolicyVersionRecord>> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT version, summary, snapshot_json, created_by, created_at_ms
             FROM config_versions ORDER BY version DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit.clamp(1, 50) as i64], |r| {
            let version: i64 = r.get(0)?;
            let summary: String = r.get(1)?;
            let json: String = r.get(2)?;
            let mut snapshot: RuntimePolicySnapshot =
                serde_json::from_str(&json).unwrap_or_default();
            snapshot.version = version;
            Ok(PolicyVersionRecord {
                version,
                summary,
                snapshot,
                created_by: r.get(3)?,
                created_at_ms: r.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn save_new_policy(
        &self,
        summary: &str,
        mut snap: RuntimePolicySnapshot,
        created_by: &str,
    ) -> anyhow::Result<RuntimePolicySnapshot> {
        let now = now_ms();
        let conn = self.conn.lock();
        snap.summary = summary.to_string();
        let tmp_json = serde_json::to_string(&snap)?;
        conn.execute(
            "INSERT INTO config_versions (summary, snapshot_json, created_by, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![summary, tmp_json, created_by, now],
        )?;
        let version = conn.last_insert_rowid();
        snap.version = version;
        let final_json = serde_json::to_string(&snap)?;
        conn.execute(
            "UPDATE config_versions SET snapshot_json = ?1 WHERE version = ?2",
            params![final_json, version],
        )?;

        for ov in &snap.key_overrides {
            conn.execute(
                "INSERT OR REPLACE INTO key_overrides (key_hash, config_version, label, force_return_encoding, force_delta, note)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    ov.key_hash,
                    version,
                    ov.label,
                    override_str(ov.force_return_encoding),
                    override_str(ov.force_delta),
                    ov.note
                ],
            )?;
        }

        Ok(snap)
    }

    pub fn rollback_policy(
        &self,
        target_version: i64,
        created_by: &str,
    ) -> anyhow::Result<RuntimePolicySnapshot> {
        let target_json: String = {
            let conn = self.conn.lock();
            conn.query_row(
                "SELECT snapshot_json FROM config_versions WHERE version = ?1",
                params![target_version],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| anyhow::anyhow!("policy version {target_version} not found"))?
        };
        let snap: RuntimePolicySnapshot = serde_json::from_str(&target_json)?;
        let summary = format!("Rollback to v{target_version}");
        self.save_new_policy(&summary, snap, created_by)
    }

    /// Helper for adding or updating a single API Key kill-switch / override rule.
    pub fn upsert_key_override(
        &self,
        rule: KeyOverrideRule,
        created_by: &str,
    ) -> anyhow::Result<RuntimePolicySnapshot> {
        let mut snap = self.latest_policy()?;
        if let Some(existing) = snap
            .key_overrides
            .iter_mut()
            .find(|r| r.key_hash == rule.key_hash)
        {
            *existing = rule.clone();
        } else {
            snap.key_overrides.push(rule.clone());
        }
        let summary = format!(
            "Key override {} ({})",
            if rule.label.is_empty() {
                &rule.key_hash[..8.min(rule.key_hash.len())]
            } else {
                &rule.label
            },
            override_str(rule.force_return_encoding)
        );
        self.save_new_policy(&summary, snap, created_by)
    }

    pub fn delete_key_override(
        &self,
        key_hash: &str,
        created_by: &str,
    ) -> anyhow::Result<RuntimePolicySnapshot> {
        let mut snap = self.latest_policy()?;
        snap.key_overrides.retain(|r| r.key_hash != key_hash);
        let summary = format!("Remove key override {}", &key_hash[..8.min(key_hash.len())]);
        self.save_new_policy(&summary, snap, created_by)
    }

    /// Periodic SQLite WAL maintenance:
    /// 1. Downsample fine-grained (`bucket_sec < 3600`) rollups older than `fine_retention_secs`
    ///    into exact `3600s` hourly buckets without losing any byte totals;
    /// 2. Delete compacted fine rows and hourly rows older than `hourly_retention_secs`;
    /// 3. Prune expired anomalies and old bootstrap tokens, then run `PRAGMA optimize`.
    pub fn run_maintenance(
        &self,
        now_secs: i64,
        fine_retention_secs: i64,
        hourly_retention_secs: i64,
        anomaly_retention_secs: i64,
    ) -> anyhow::Result<MaintenanceReport> {
        let fine_cutoff = now_secs.saturating_sub(fine_retention_secs.max(3600));
        let hourly_cutoff = now_secs.saturating_sub(hourly_retention_secs.max(86400));
        let anomaly_cutoff_ms = now_secs
            .saturating_sub(anomaly_retention_secs.max(86400))
            .saturating_mul(1000);
        let token_cutoff_ms = now_secs.saturating_sub(7 * 86400).saturating_mul(1000);

        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;

        let compacted_hourly_rows = tx.execute(
            "INSERT INTO metric_rollups (
                node_id, bucket_ts, bucket_sec, req_count, raw_up_bytes, blob_saved_bytes, wire_up_bytes,
                raw_down_bytes, wire_down_bytes, client_out_bytes, steady_raw_up_bytes, steady_wire_up_bytes,
                nic_tx_bytes, nic_rx_bytes, origin_l3_out_est_bytes,
                origin_retrans_segs, retry_409_count, delta_hits, blob_hits
             )
             SELECT
                node_id,
                (bucket_ts / 3600) * 3600 AS hour_ts,
                3600,
                SUM(req_count),
                SUM(raw_up_bytes),
                SUM(blob_saved_bytes),
                SUM(wire_up_bytes),
                SUM(raw_down_bytes),
                SUM(wire_down_bytes),
                SUM(client_out_bytes),
                SUM(steady_raw_up_bytes),
                SUM(steady_wire_up_bytes),
                SUM(nic_tx_bytes),
                SUM(nic_rx_bytes),
                SUM(origin_l3_out_est_bytes),
                SUM(origin_retrans_segs),
                SUM(retry_409_count),
                SUM(delta_hits),
                SUM(blob_hits)
             FROM metric_rollups
             WHERE bucket_sec < 3600 AND bucket_ts < ?1
             GROUP BY node_id, hour_ts
             ON CONFLICT(node_id, bucket_ts, bucket_sec) DO UPDATE SET
                req_count = req_count + excluded.req_count,
                raw_up_bytes = raw_up_bytes + excluded.raw_up_bytes,
                blob_saved_bytes = blob_saved_bytes + excluded.blob_saved_bytes,
                wire_up_bytes = wire_up_bytes + excluded.wire_up_bytes,
                raw_down_bytes = raw_down_bytes + excluded.raw_down_bytes,
                wire_down_bytes = wire_down_bytes + excluded.wire_down_bytes,
                client_out_bytes = client_out_bytes + excluded.client_out_bytes,
                steady_raw_up_bytes = steady_raw_up_bytes + excluded.steady_raw_up_bytes,
                steady_wire_up_bytes = steady_wire_up_bytes + excluded.steady_wire_up_bytes,
                nic_tx_bytes = nic_tx_bytes + excluded.nic_tx_bytes,
                nic_rx_bytes = nic_rx_bytes + excluded.nic_rx_bytes,
                origin_l3_out_est_bytes = origin_l3_out_est_bytes + excluded.origin_l3_out_est_bytes,
                origin_retrans_segs = origin_retrans_segs + excluded.origin_retrans_segs,
                retry_409_count = retry_409_count + excluded.retry_409_count,
                delta_hits = delta_hits + excluded.delta_hits,
                blob_hits = blob_hits + excluded.blob_hits",
            params![fine_cutoff],
        )?;

        let deleted_fine_rows = tx.execute(
            "DELETE FROM metric_rollups WHERE bucket_sec < 3600 AND bucket_ts < ?1",
            params![fine_cutoff],
        )?;

        let deleted_hourly_rows = tx.execute(
            "DELETE FROM metric_rollups WHERE bucket_sec >= 3600 AND bucket_ts < ?1",
            params![hourly_cutoff],
        )?;

        let deleted_anomalies = tx.execute(
            "DELETE FROM anomaly_events WHERE ts_ms < ?1",
            params![anomaly_cutoff_ms],
        )?;

        let _ = tx.execute(
            "DELETE FROM bootstrap_tokens WHERE expires_at_ms < ?1",
            params![token_cutoff_ms],
        )?;

        tx.commit()?;
        let _ = conn.execute_batch("PRAGMA optimize; PRAGMA wal_checkpoint(PASSIVE);");

        Ok(MaintenanceReport {
            compacted_hourly_rows,
            deleted_fine_rows,
            deleted_hourly_rows,
            deleted_anomalies,
        })
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MaintenanceReport {
    pub compacted_hourly_rows: usize,
    pub deleted_fine_rows: usize,
    pub deleted_hourly_rows: usize,
    pub deleted_anomalies: usize,
}

fn map_anomaly_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AnomalyEventPayload> {
    let detail_s: String = r.get(6)?;
    Ok(AnomalyEventPayload {
        req_id: r.get(0)?,
        node_id: r.get(1)?,
        ts_ms: r.get(2)?,
        event_type: r.get(3)?,
        path: r.get(4)?,
        key_fp: r.get(5)?,
        detail: serde_json::from_str(&detail_s).unwrap_or(serde_json::Value::Null),
    })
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

fn role_str(r: NodeRole) -> &'static str {
    match r {
        NodeRole::Edge => "edge",
        NodeRole::Origin => "origin",
    }
}

fn parse_role(s: &str) -> NodeRole {
    match s {
        "origin" => NodeRole::Origin,
        _ => NodeRole::Edge,
    }
}

fn billing_mode_str(b: BillingMode) -> &'static str {
    match b {
        BillingMode::OutOnly => "out_only",
        BillingMode::Bidirectional => "bidirectional",
    }
}

fn parse_billing_mode(s: &str) -> BillingMode {
    match s {
        "bidirectional" => BillingMode::Bidirectional,
        _ => BillingMode::OutOnly,
    }
}

fn status_str(s: NodeStatus) -> &'static str {
    match s {
        NodeStatus::Online => "online",
        NodeStatus::Bypass => "bypass",
        NodeStatus::Draining => "draining",
        NodeStatus::Offline => "offline",
    }
}

fn parse_status(s: &str) -> NodeStatus {
    match s {
        "bypass" => NodeStatus::Bypass,
        "draining" => NodeStatus::Draining,
        "offline" => NodeStatus::Offline,
        _ => NodeStatus::Online,
    }
}

fn override_str(m: OverrideMode) -> &'static str {
    match m {
        OverrideMode::Auto => "auto",
        OverrideMode::Off => "off",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_legacy_v013_metric_rollups_schema_idempotently() {
        let dir = std::env::temp_dir().join(format!("vg-db-mig-{}", Ulid::generate()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("velogate-panel.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                r#"
                CREATE TABLE metric_rollups (
                    node_id TEXT NOT NULL,
                    bucket_ts INTEGER NOT NULL,
                    bucket_sec INTEGER NOT NULL,
                    req_count INTEGER NOT NULL DEFAULT 0,
                    raw_up_bytes INTEGER NOT NULL DEFAULT 0,
                    blob_saved_bytes INTEGER NOT NULL DEFAULT 0,
                    wire_up_bytes INTEGER NOT NULL DEFAULT 0,
                    raw_down_bytes INTEGER NOT NULL DEFAULT 0,
                    wire_down_bytes INTEGER NOT NULL DEFAULT 0,
                    nic_tx_bytes INTEGER NOT NULL DEFAULT 0,
                    nic_rx_bytes INTEGER NOT NULL DEFAULT 0,
                    origin_l3_out_est_bytes INTEGER NOT NULL DEFAULT 0,
                    origin_retrans_segs INTEGER NOT NULL DEFAULT 0,
                    retry_409_count INTEGER NOT NULL DEFAULT 0,
                    delta_hits INTEGER NOT NULL DEFAULT 0,
                    blob_hits INTEGER NOT NULL DEFAULT 0,
                    PRIMARY KEY (node_id, bucket_ts, bucket_sec)
                );
                "#,
            )
            .unwrap();
        }

        // Open twice to verify migration runs once cleanly and is 100% idempotent
        let (db, _) = PanelDb::open(&dir, "admin", Some("secret")).unwrap();
        let now_sec = now_ms() / 1000;
        db.upsert_rollup(&MetricRollupPayload {
            node_id: "node_mig".into(),
            bucket_ts: now_sec,
            bucket_sec: 60,
            req_count: 3,
            raw_up_bytes: 500_000,
            blob_saved_bytes: 200_000,
            wire_up_bytes: 5_000,
            raw_down_bytes: 40_000,
            wire_down_bytes: 12_000,
            client_out_bytes: 16_000,
            steady_raw_up_bytes: 480_000,
            steady_wire_up_bytes: 4_000,
            nic_tx_bytes: 90_000_000,
            nic_rx_bytes: 10_000_000,
            origin_l3_out_est_bytes: 6_400,
            origin_retrans_segs: 1,
            retry_409_count: 0,
            delta_hits: 2,
            blob_hits: 1,
        })
        .unwrap();

        let ov = db.query_overview("1h").unwrap();
        assert_eq!(ov.totals.client_out_bytes, 16_000);
        assert_eq!(ov.totals.steady_raw_up_bytes, 480_000);
        assert_eq!(ov.totals.steady_wire_up_bytes, 4_000);

        drop(db);
        let (db2, _) = PanelDb::open(&dir, "admin", Some("secret")).unwrap();
        let ov2 = db2.query_overview("1h").unwrap();
        assert_eq!(ov2.totals.client_out_bytes, 16_000);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn downsamples_old_60s_rollups_into_3600s_hourly_buckets_and_prunes_expired() {
        let dir = std::env::temp_dir().join(format!("vg-db-maint-{}", Ulid::generate()));
        let (db, _) = PanelDb::open(&dir, "admin", Some("old-secret-123")).unwrap();

        let now_sec = (now_ms() / 1000 / 3600) * 3600;
        let old_hour = now_sec - 10 * 86400; // 10 days ago -> compacted to 3600s
        let ancient_hour = now_sec - 400 * 86400; // 400 days ago -> deleted

        for minute in [0, 60, 120] {
            db.upsert_rollup(&MetricRollupPayload {
                node_id: "node_m".into(),
                bucket_ts: old_hour + minute,
                bucket_sec: 60,
                req_count: 10,
                raw_up_bytes: 100_000,
                blob_saved_bytes: 20_000,
                wire_up_bytes: 1_000,
                raw_down_bytes: 15_000,
                wire_down_bytes: 3_000,
                client_out_bytes: 4_000,
                steady_raw_up_bytes: 90_000,
                steady_wire_up_bytes: 900,
                nic_tx_bytes: 50_000,
                nic_rx_bytes: 20_000,
                origin_l3_out_est_bytes: 1_400,
                origin_retrans_segs: 1,
                retry_409_count: 0,
                delta_hits: 9,
                blob_hits: 1,
            })
            .unwrap();
        }
        // Ancient hourly row + old anomaly
        db.upsert_rollup(&MetricRollupPayload {
            node_id: "node_m".into(),
            bucket_ts: ancient_hour,
            bucket_sec: 3600,
            req_count: 5,
            raw_up_bytes: 50_000,
            ..Default::default()
        })
        .unwrap();
        db.insert_anomaly(&AnomalyEventPayload {
            req_id: "old-anom".into(),
            node_id: "node_m".into(),
            ts_ms: (now_sec - 45 * 86400) * 1000,
            event_type: "retry_409".into(),
            path: "/v1/messages".into(),
            key_fp: "k:12345".into(),
            detail: serde_json::json!({}),
        })
        .unwrap();

        let rep = db
            .run_maintenance(now_sec, 7 * 86400, 365 * 86400, 30 * 86400)
            .unwrap();
        assert_eq!(rep.compacted_hourly_rows, 1);
        assert_eq!(rep.deleted_fine_rows, 3);
        assert_eq!(rep.deleted_hourly_rows, 1);
        assert_eq!(rep.deleted_anomalies, 1);

        // Totals across 30d window preserve exact sum of the 3 compacted minute buckets!
        let ov = db.query_overview("30d").unwrap();
        assert_eq!(ov.totals.req_count, 30);
        assert_eq!(ov.totals.raw_up_bytes, 300_000);
        assert_eq!(ov.totals.client_out_bytes, 12_000);
        assert_eq!(ov.totals.steady_raw_up_bytes, 270_000);
        assert_eq!(ov.series.len(), 1);
        assert_eq!(ov.series[0].bucket_ts, old_hour);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn changes_admin_password_with_old_password_verification() {
        let dir = std::env::temp_dir().join(format!("vg-db-pwd-{}", Ulid::generate()));
        let (db, _) = PanelDb::open(&dir, "admin", Some("initial-pass-001")).unwrap();

        assert!(
            db.change_admin_password("admin", "wrong-pass", "brand-new-pass-002")
                .is_err()
        );
        assert!(
            db.change_admin_password("admin", "initial-pass-001", "short")
                .is_err()
        );
        db.change_admin_password("admin", "initial-pass-001", "brand-new-pass-002")
            .unwrap();
        assert!(!db.verify_admin_login("admin", "initial-pass-001"));
        assert!(db.verify_admin_login("admin", "brand-new-pass-002"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
