use anyhow::bail;
use rusqlite::{OptionalExtension, params};
use ulid::Ulid;
use vg_proto::{
    BillingMode, NodeRole, NodeStatus, RegisterNodeRequest, RegisterNodeResponse, RuntimeNodeStats,
    compute_sha256, encode_sha256_hex,
};

use super::{
    NodeRecord, PanelDb, billing_mode_str, now_ms, parse_billing_mode, parse_role, parse_status,
    random_hex, role_str, status_str,
};

impl PanelDb {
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
}
