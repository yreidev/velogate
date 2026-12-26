use rusqlite::Connection;
use ulid::Ulid;
use vg_proto::{AnomalyEventPayload, MetricRollupPayload};

use super::{PanelDb, now_ms};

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
