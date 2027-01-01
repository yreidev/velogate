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

#[test]
fn overview_resamples_30d_uniformly_across_hourly_and_minute_boundary_and_aligns_cutoff() {
    let dir = std::env::temp_dir().join(format!("vg-db-resample-{}", Ulid::generate()));
    let (db, _) = PanelDb::open(&dir, "admin", Some("secret-pass-01")).unwrap();

    // Pick a mid-hour timestamp so whole-hour fine_cutoff alignment is exercised explicitly.
    let hour_base = (now_ms() / 1000 / 3600) * 3600;
    let mid_hour_now = hour_base + 1800;

    // 1. Old day-10 hour (3 x 60s buckets -> compacted to 1 hourly row)
    let old_hour = hour_base - 10 * 86400;
    for m in [0, 60, 120] {
        db.upsert_rollup(&MetricRollupPayload {
            node_id: "node_r".into(),
            bucket_ts: old_hour + m,
            bucket_sec: 60,
            req_count: 10,
            raw_up_bytes: 100_000,
            ..Default::default()
        })
        .unwrap();
    }

    // 2. Boundary hour exactly 7 days ago: minute +1200 is inside `[hour_base - 7d, mid_hour_now - 7d)`.
    //    Whole-hour alignment MUST leave this partial hour untouched in fine 60s rows!
    let boundary_hour = hour_base - 7 * 86400;
    db.upsert_rollup(&MetricRollupPayload {
        node_id: "node_r".into(),
        bucket_ts: boundary_hour + 1200,
        bucket_sec: 60,
        req_count: 7,
        raw_up_bytes: 70_000,
        ..Default::default()
    })
    .unwrap();

    // 3. Recent fine 60s rows 2 hours ago (3 minutes in same 5-minute window + 1 in next 5-minute window)
    let recent_hour = hour_base - 2 * 3600;
    for m in [0, 60, 120, 300] {
        db.upsert_rollup(&MetricRollupPayload {
            node_id: "node_r".into(),
            bucket_ts: recent_hour + m,
            bucket_sec: 60,
            req_count: 10,
            raw_up_bytes: 100_000,
            ..Default::default()
        })
        .unwrap();
    }

    let rep = db
        .run_maintenance(mid_hour_now, 7 * 86400, 365 * 86400, 30 * 86400)
        .unwrap();
    assert_eq!(rep.compacted_hourly_rows, 1);
    assert_eq!(
        rep.deleted_fine_rows, 3,
        "partial boundary hour at 7d mark must NOT be split/compacted"
    );

    // 30d overview resamples BOTH compacted 3600s and recent 60s rows into exact 3600s hourly points
    let ov30 = db.query_overview("30d").unwrap();
    assert_eq!(ov30.series.len(), 3);
    assert_eq!(ov30.series[0].bucket_ts, old_hour);
    assert_eq!(ov30.series[0].req_count, 30);
    assert_eq!(ov30.series[1].bucket_ts, boundary_hour);
    assert_eq!(ov30.series[1].req_count, 7);
    assert_eq!(ov30.series[2].bucket_ts, recent_hour);
    assert_eq!(ov30.series[2].req_count, 40);

    // 24h overview resamples recent 60s rows into uniform 300s (5-minute) points
    let ov24 = db.query_overview("24h").unwrap();
    assert_eq!(ov24.series.len(), 2);
    assert_eq!(ov24.series[0].bucket_ts, recent_hour);
    assert_eq!(ov24.series[0].req_count, 30);
    assert_eq!(ov24.series[1].bucket_ts, recent_hour + 300);
    assert_eq!(ov24.series[1].req_count, 10);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn node_groups_metadata_update_and_filtered_overview_with_prev_totals() {
    use super::{UpdateNodeMeta, types::AlertChannelKind};
    use vg_proto::{BillingMode, NodeRole, NodeStatus, RuntimeNodeStats};

    let dir = std::env::temp_dir().join(format!("vg-db-groups-{}", Ulid::generate()));
    let (db, _) = PanelDb::open(&dir, "admin", Some("secret-pass-01")).unwrap();

    db.upsert_node_hello(
        "n_us",
        "dmit-lax",
        NodeRole::Edge,
        BillingMode::Bidirectional,
        NodeStatus::Online,
        1,
        &RuntimeNodeStats::default(),
    )
    .unwrap();
    db.upsert_node_hello(
        "n_hk",
        "hk-cn2",
        NodeRole::Edge,
        BillingMode::OutOnly,
        NodeStatus::Online,
        1,
        &RuntimeNodeStats::default(),
    )
    .unwrap();

    let updated = db
        .update_node_meta(
            "n_us",
            &UpdateNodeMeta {
                display_name: "美西主力".into(),
                group_name: "美西 GIA".into(),
                tags: vec!["dmit".into(), "prod".into(), "dmit".into()],
                note: "2TB/mo".into(),
                unit_price_per_gib: Some(0.85),
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(updated.display_name, "美西主力");
    assert_eq!(updated.group_name, "美西 GIA");
    assert_eq!(updated.tags, vec!["dmit", "prod"]);
    assert_eq!(updated.unit_price_per_gib, Some(0.85));

    // Subsequent Edge Hello must preserve Panel-managed metadata!
    db.upsert_node_hello(
        "n_us",
        "dmit-lax",
        NodeRole::Edge,
        BillingMode::Bidirectional,
        NodeStatus::Online,
        2,
        &RuntimeNodeStats::default(),
    )
    .unwrap();
    let after_hello = db.get_node("n_us").unwrap().unwrap();
    assert_eq!(after_hello.group_name, "美西 GIA");
    assert_eq!(after_hello.display_name, "美西主力");

    let now_sec = now_ms() / 1000;
    // Current 1h window rollups
    db.upsert_rollup(&MetricRollupPayload {
        node_id: "n_us".into(),
        bucket_ts: now_sec - 300,
        bucket_sec: 60,
        req_count: 100,
        raw_up_bytes: 1_000_000,
        wire_up_bytes: 10_000,
        ..Default::default()
    })
    .unwrap();
    db.upsert_rollup(&MetricRollupPayload {
        node_id: "n_hk".into(),
        bucket_ts: now_sec - 300,
        bucket_sec: 60,
        req_count: 50,
        raw_up_bytes: 500_000,
        wire_up_bytes: 5_000,
        ..Default::default()
    })
    .unwrap();
    // Previous 1h window rollup for n_us (for prev_totals comparison)
    db.upsert_rollup(&MetricRollupPayload {
        node_id: "n_us".into(),
        bucket_ts: now_sec - 4000,
        bucket_sec: 60,
        req_count: 80,
        raw_up_bytes: 800_000,
        wire_up_bytes: 8_000,
        ..Default::default()
    })
    .unwrap();

    let ov_group = db
        .query_overview_filtered("1h", Some("美西 GIA"), None)
        .unwrap();
    assert_eq!(ov_group.groups, vec!["美西 GIA"]);
    assert_eq!(ov_group.totals.req_count, 100);
    assert_eq!(ov_group.prev_totals.req_count, 80);
    assert_eq!(ov_group.leaderboard.len(), 1);
    assert_eq!(ov_group.leaderboard[0].node_id, "n_us");

    let ov_ungrouped = db
        .query_overview_filtered("1h", Some("__ungrouped__"), None)
        .unwrap();
    assert_eq!(ov_ungrouped.totals.req_count, 50);
    assert_eq!(ov_ungrouped.leaderboard.len(), 1);
    assert_eq!(ov_ungrouped.leaderboard[0].node_id, "n_hk");

    // Alert channels CRUD & masking
    let ch = db
        .create_alert_channel(
            "Ops Feishu",
            AlertChannelKind::Feishu,
            true,
            "https://open.feishu.cn/open-apis/bot/v2/hook/1234567890abcdef",
            "top-secret-sign",
            "",
        )
        .unwrap();
    let pub_ch = ch.to_public();
    assert!(pub_ch.has_secret);
    assert!(pub_ch.target_preview.ends_with("****cdef"));

    // Updating without providing target_url/secret keeps stored secrets intact
    let updated_ch = db
        .update_alert_channel(
            &ch.id,
            "Ops Feishu Renamed",
            AlertChannelKind::Feishu,
            false,
            None,
            None,
            false,
            "",
        )
        .unwrap()
        .unwrap();
    assert_eq!(updated_ch.secret, "top-secret-sign");
    assert_eq!(
        updated_ch.target_url,
        "https://open.feishu.cn/open-apis/bot/v2/hook/1234567890abcdef"
    );
    assert!(!updated_ch.enabled);
    assert!(db.delete_alert_channel(&ch.id).unwrap());

    // Rules clamping
    let mut r = db.get_alert_rules().unwrap();
    r.cooldown_secs = 5; // below min 30
    r.high_rss_mb = 10; // below min 64
    let saved_r = db.save_alert_rules(r).unwrap();
    assert_eq!(saved_r.cooldown_secs, 30);
    assert_eq!(saved_r.high_rss_mb, 64);

    // Delete node cleans rollups too
    assert!(db.delete_node("n_hk").unwrap());
    assert!(db.get_node("n_hk").unwrap().is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn single_admin_password_login_and_custom_profile_validation() {
    let dir = std::env::temp_dir().join(format!("vg-db-profile-{}", Ulid::generate()));
    let (db, _) = PanelDb::open(&dir, "admin", Some("initial-pass-1234")).unwrap();

    // Password-only single-admin login works without supplying a username
    assert_eq!(
        db.verify_single_admin_password("initial-pass-1234")
            .as_deref(),
        Some("admin")
    );
    assert!(db.verify_single_admin_password("wrong-pass").is_none());

    // Valid display name + preset / server-processed local avatar URL update cleanly
    let p1 = db
        .update_admin_profile("admin", Some("  Akuma Ops  "), Some("preset:emerald"))
        .unwrap();
    assert_eq!(p1.display_name, "Akuma Ops");
    assert_eq!(p1.avatar_url, "preset:emerald");

    let p2 = db
        .update_admin_profile("admin", None, Some("/api/auth/avatar?v=a1b2c3d4e5f6"))
        .unwrap();
    assert_eq!(p2.display_name, "Akuma Ops");
    assert_eq!(p2.avatar_url, "/api/auth/avatar?v=a1b2c3d4e5f6");

    // Reject untrusted external URLs and XSS vectors (SVG, javascript:, client data URI)
    assert!(
        db.update_admin_profile(
            "admin",
            None,
            Some("data:image/svg+xml;base64,PHN2Zz48c2NyaXB0Lz48L3N2Zz4="),
        )
        .is_err()
    );
    assert!(
        db.update_admin_profile("admin", None, Some("javascript:alert(1)"))
            .is_err()
    );
    assert!(
        db.update_admin_profile("admin", None, Some("https://evil.example/a.png"))
            .is_err()
    );

    let _ = std::fs::remove_dir_all(&dir);
}
