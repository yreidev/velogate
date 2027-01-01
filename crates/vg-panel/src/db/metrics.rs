use std::collections::BTreeSet;

use rusqlite::params;
use vg_proto::{AnomalyEventPayload, MetricRollupPayload, NodeStatus};

use super::{
    MaintenanceReport, NodeEfficiencyRow, OverviewPoint, OverviewResponse, OverviewTotals, PanelDb,
    now_ms, parse_billing_mode, parse_status,
};

impl PanelDb {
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
        self.query_overview_filtered(range, None, None)
    }

    pub fn query_overview_filtered(
        &self,
        range: &str,
        group_filter: Option<&str>,
        node_id_filter: Option<&str>,
    ) -> anyhow::Result<OverviewResponse> {
        let (window_secs, series_bucket_sec): (i64, i64) = match range {
            "1h" => (3600, 60),
            "7d" => (7 * 86400, 3600),
            "30d" => (30 * 86400, 3600),
            _ => (86400, 300),
        };
        let now_secs = now_ms() / 1000;
        let since_ts = now_secs - window_secs;
        let prev_since_ts = since_ts - window_secs;

        let group_opt = group_filter
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let node_opt = node_id_filter
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let all_nodes = self.list_nodes()?;
        let groups: Vec<String> = all_nodes
            .iter()
            .filter_map(|n| {
                let g = n.group_name.trim();
                if g.is_empty() {
                    None
                } else {
                    Some(g.to_string())
                }
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();

        let scoped_nodes: Vec<_> = all_nodes
            .iter()
            .filter(|n| {
                if let Some(ref nid) = node_opt
                    && n.id != *nid
                {
                    return false;
                }
                if let Some(ref grp) = group_opt {
                    if grp == "__ungrouped__" {
                        if !n.group_name.trim().is_empty() {
                            return false;
                        }
                    } else if n.group_name.trim() != grp {
                        return false;
                    }
                }
                true
            })
            .collect();

        let online_nodes = scoped_nodes
            .iter()
            .filter(|n| n.status != NodeStatus::Offline)
            .count();
        let total_nodes = scoped_nodes.len();
        let recent_alerts_24h = self.count_recent_firing_alerts(86_400).unwrap_or(0);

        let has_scope_filter = group_opt.is_some() || node_opt.is_some();
        let filter_node_ids: Vec<String> = scoped_nodes.iter().map(|n| n.id.clone()).collect();

        let conn = self.conn.lock();

        // Build safe dynamic `m.node_id IN (?, ?, ...)` filter only when a group/node filter is active.
        let (totals, prev_totals, series) = if has_scope_filter && filter_node_ids.is_empty() {
            (
                OverviewTotals::default(),
                OverviewTotals::default(),
                Vec::new(),
            )
        } else {
            let totals = query_totals_window(
                &conn,
                since_ts,
                None,
                if has_scope_filter {
                    Some(&filter_node_ids)
                } else {
                    None
                },
            )?;
            let prev_totals = query_totals_window(
                &conn,
                prev_since_ts,
                Some(since_ts),
                if has_scope_filter {
                    Some(&filter_node_ids)
                } else {
                    None
                },
            )?;
            let series = query_series_window(
                &conn,
                since_ts,
                series_bucket_sec,
                if has_scope_filter {
                    Some(&filter_node_ids)
                } else {
                    None
                },
            )?;
            (totals, prev_totals, series)
        };

        let mut stmt_lb = conn.prepare(
            "SELECT
                n.id, n.name, n.display_name, n.group_name, n.tags_json, n.unit_price_per_gib,
                n.billing_mode, n.status,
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
            let tags_s: String = r.get(4)?;
            let bm_s: String = r.get(6)?;
            let st_s: String = r.get(7)?;
            Ok(NodeEfficiencyRow {
                node_id: r.get(0)?,
                name: r.get(1)?,
                display_name: r.get(2)?,
                group_name: r.get(3)?,
                tags: serde_json::from_str(&tags_s).unwrap_or_default(),
                unit_price_per_gib: r.get(5)?,
                billing_mode: parse_billing_mode(&bm_s),
                status: parse_status(&st_s),
                req_count: r.get::<_, i64>(8)? as u64,
                raw_up_bytes: r.get::<_, i64>(9)? as u64,
                wire_up_bytes: r.get::<_, i64>(10)? as u64,
                blob_saved_bytes: r.get::<_, i64>(11)? as u64,
                raw_down_bytes: r.get::<_, i64>(12)? as u64,
                wire_down_bytes: r.get::<_, i64>(13)? as u64,
                client_out_bytes: r.get::<_, i64>(14)? as u64,
                steady_raw_up_bytes: r.get::<_, i64>(15)? as u64,
                steady_wire_up_bytes: r.get::<_, i64>(16)? as u64,
                origin_l3_out_est_bytes: r.get::<_, i64>(17)? as u64,
                nic_tx_bytes: r.get::<_, i64>(18)? as u64,
                retry_409_count: r.get::<_, i64>(19)? as u64,
                origin_retrans_segs: r.get::<_, i64>(20)? as u64,
            })
        })?;
        let mut leaderboard = Vec::new();
        for row in lb_rows {
            let row = row?;
            if let Some(ref nid) = node_opt
                && row.node_id != *nid
            {
                continue;
            }
            if let Some(ref grp) = group_opt {
                if grp == "__ungrouped__" {
                    if !row.group_name.trim().is_empty() {
                        continue;
                    }
                } else if row.group_name.trim() != grp {
                    continue;
                }
            }
            leaderboard.push(row);
        }

        Ok(OverviewResponse {
            range: range.to_string(),
            active_group: group_opt,
            active_node_id: node_opt,
            groups,
            totals,
            prev_totals,
            series,
            leaderboard,
            online_nodes,
            total_nodes,
            recent_alerts_24h,
        })
    }

    /// Periodic SQLite WAL maintenance:
    /// 1. Downsample fine-grained (`bucket_sec < 3600`) rollups older than `fine_retention_secs`
    ///    into exact `3600s` hourly buckets without losing any byte totals;
    /// 2. Delete compacted fine rows and hourly rows older than `hourly_retention_secs`;
    /// 3. Prune expired anomalies, alert events, and old bootstrap tokens, then run `PRAGMA optimize`.
    pub fn run_maintenance(
        &self,
        now_secs: i64,
        fine_retention_secs: i64,
        hourly_retention_secs: i64,
        anomaly_retention_secs: i64,
    ) -> anyhow::Result<MaintenanceReport> {
        let fine_cutoff = (now_secs.saturating_sub(fine_retention_secs.max(3600)) / 3600) * 3600;
        let hourly_cutoff =
            (now_secs.saturating_sub(hourly_retention_secs.max(86400)) / 3600) * 3600;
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

        let deleted_alert_events = tx.execute(
            "DELETE FROM alert_events WHERE ts_ms < ?1",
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
            deleted_alert_events,
        })
    }
}

fn query_totals_window(
    conn: &rusqlite::Connection,
    since_ts: i64,
    until_ts: Option<i64>,
    node_ids: Option<&[String]>,
) -> anyhow::Result<OverviewTotals> {
    let mut sql = String::from(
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
         FROM metric_rollups WHERE bucket_ts >= ?",
    );
    let mut bound: Vec<rusqlite::types::Value> = vec![since_ts.into()];
    if let Some(u) = until_ts {
        sql.push_str(" AND bucket_ts < ?");
        bound.push(u.into());
    }
    if let Some(ids) = node_ids {
        let placeholders = vec!["?"; ids.len()].join(",");
        sql.push_str(&format!(" AND node_id IN ({placeholders})"));
        for id in ids {
            bound.push(id.clone().into());
        }
    }
    let row = conn.query_row(&sql, rusqlite::params_from_iter(bound.iter()), |r| {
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
    })?;
    Ok(row)
}

fn query_series_window(
    conn: &rusqlite::Connection,
    since_ts: i64,
    series_bucket_sec: i64,
    node_ids: Option<&[String]>,
) -> anyhow::Result<Vec<OverviewPoint>> {
    let mut sql = String::from(
        "SELECT
            (bucket_ts / ?) * ? AS resampled_ts,
            SUM(req_count),
            SUM(raw_up_bytes),
            SUM(wire_up_bytes),
            SUM(raw_down_bytes),
            SUM(wire_down_bytes),
            SUM(client_out_bytes),
            SUM(nic_tx_bytes),
            SUM(nic_rx_bytes),
            SUM(origin_l3_out_est_bytes),
            SUM(retry_409_count),
            SUM(origin_retrans_segs)
         FROM metric_rollups
         WHERE bucket_ts >= ?",
    );
    let mut bound: Vec<rusqlite::types::Value> = vec![
        series_bucket_sec.into(),
        series_bucket_sec.into(),
        since_ts.into(),
    ];
    if let Some(ids) = node_ids {
        let placeholders = vec!["?"; ids.len()].join(",");
        sql.push_str(&format!(" AND node_id IN ({placeholders})"));
        for id in ids {
            bound.push(id.clone().into());
        }
    }
    sql.push_str(" GROUP BY resampled_ts ORDER BY resampled_ts ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(bound.iter()), |r| {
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
            origin_retrans_segs: r.get::<_, i64>(11)? as u64,
        })
    })?;
    let mut series = Vec::new();
    for p in rows {
        series.push(p?);
    }
    Ok(series)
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
