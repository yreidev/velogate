use rusqlite::{OptionalExtension, params};
use vg_proto::{KeyOverrideRule, RuntimePolicySnapshot};

use super::{PanelDb, PolicyVersionRecord, now_ms, override_str};

impl PanelDb {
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
        let short_hash: String = rule.key_hash.chars().take(8).collect();
        let summary = format!(
            "Key override {} ({})",
            if rule.label.is_empty() {
                short_hash.as_str()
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
        let short_hash: String = key_hash.chars().take(8).collect();
        let summary = format!("Remove key override {short_hash}");
        self.save_new_policy(&summary, snap, created_by)
    }
}
