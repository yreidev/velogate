use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::header::{LOCATION, USER_AGENT};
use http::{Method, Request, StatusCode, Uri};
use http_body_util::BodyExt;
use serde::Serialize;
use tokio::sync::mpsc;
use tracing::{info, warn};
use vg_proto::{
    UpgradePhase, UpgradeStatusPayload, compute_sha256, encode_sha256_hex, is_valid_release_repo,
    is_valid_release_source, is_valid_release_version,
};
use vg_sse::boxed_full;

use crate::http_client::build_origin_client;
use crate::server::EdgeState;
use crate::telemetry::now_unix_ms;

const MAX_TARBALL_BYTES: usize = 128 * 1024 * 1024;
const MAX_SHA_FILE_BYTES: usize = 4 * 1024;
const MAX_REDIRECTS: usize = 5;

pub fn current_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => other,
    }
}

pub fn current_libc() -> &'static str {
    if cfg!(target_env = "musl") {
        "musl"
    } else {
        "gnu"
    }
}

/// Returns `true` when the root-owned minimal-privilege host updater helper is installed & configured.
pub fn is_updater_ready() -> bool {
    Path::new("/usr/local/bin/velogate-updater").is_file()
        && Path::new("/etc/velogate/updater.conf").is_file()
}

fn upgrade_dir(state_dir: &Path) -> PathBuf {
    state_dir.join("upgrade")
}

/// Read and consume `{state_dir}/upgrade/result.json` emitted by `velogate-updater` after
/// an A/B switch, restart, or rollback completes.
pub fn consume_upgrade_result(state_dir: &Path) -> Option<UpgradeStatusPayload> {
    let path = upgrade_dir(state_dir).join("result.json");
    let raw = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    serde_json::from_str(&raw).ok()
}

#[derive(Serialize)]
struct UpgradeRequestFile<'a> {
    action: &'a str,
    job_id: &'a str,
    target_version: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    tarball: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_sha256: Option<&'a str>,
}

fn write_request_atomic(state_dir: &Path, req: &UpgradeRequestFile<'_>) -> anyhow::Result<()> {
    let dir = upgrade_dir(state_dir);
    std::fs::create_dir_all(dir.join("staging"))?;
    let json = serde_json::to_vec_pretty(req)?;
    let tmp = dir.join("request.json.tmp");
    let final_path = dir.join("request.json");
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, &final_path)?;
    Ok(())
}

fn build_download_url(source: &str, repo: &str, version: &str, asset: &str) -> String {
    if source == "cnb" {
        format!("https://cnb.cool/{repo}/-/releases/download/{version}/{asset}")
    } else {
        format!("https://github.com/{repo}/releases/download/{version}/{asset}")
    }
}

/// Download a release artifact over HTTPS, following up to `MAX_REDIRECTS` strictly-HTTPS
/// redirects and enforcing a hard byte cap (`max_bytes`).
async fn download_https_bounded(start_url: &str, max_bytes: usize) -> anyhow::Result<Bytes> {
    let client = build_origin_client();
    let mut url = start_url.to_string();
    let ua = format!("velogate-updater/{}", env!("CARGO_PKG_VERSION"));

    for _ in 0..=MAX_REDIRECTS {
        let uri: Uri = url.parse()?;
        if uri.scheme_str() != Some("https") {
            anyhow::bail!("refusing non-HTTPS release download URL");
        }
        let req = Request::builder()
            .method(Method::GET)
            .uri(&url)
            .header(USER_AGENT, &ua)
            .body(boxed_full(Bytes::new()))?;
        let resp = tokio::time::timeout(Duration::from_secs(120), client.request(req))
            .await
            .map_err(|_| anyhow::anyhow!("download timed out for {url}"))??;
        let status = resp.status();
        if matches!(
            status,
            StatusCode::MOVED_PERMANENTLY
                | StatusCode::FOUND
                | StatusCode::SEE_OTHER
                | StatusCode::TEMPORARY_REDIRECT
                | StatusCode::PERMANENT_REDIRECT
        ) {
            let loc = resp
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| anyhow::anyhow!("redirect missing Location header"))?;
            url = loc.to_string();
            continue;
        }
        if status != StatusCode::OK {
            anyhow::bail!("release server returned HTTP {status} for {url}");
        }
        let mut body = resp.into_body();
        let mut out = Vec::new();
        while let Some(frame) = body.frame().await {
            let frame = frame?;
            if let Some(chunk) = frame.data_ref() {
                if out.len().saturating_add(chunk.len()) > max_bytes {
                    anyhow::bail!("downloaded artifact exceeds {max_bytes} byte safety cap");
                }
                out.extend_from_slice(chunk);
            }
        }
        return Ok(Bytes::from(out));
    }
    anyhow::bail!("too many redirects downloading {start_url}")
}

fn parse_expected_sha256(sha_file: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(sha_file).ok()?;
    let hex_part = text.split_whitespace().next()?.trim().to_ascii_lowercase();
    if hex_part.len() == 64 && hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(hex_part)
    } else {
        None
    }
}

async fn emit_status(
    tx: &mpsc::Sender<UpgradeStatusPayload>,
    job_id: &str,
    target_version: &str,
    phase: UpgradePhase,
    message: impl Into<String>,
) {
    let _ = tx
        .send(UpgradeStatusPayload {
            job_id: job_id.to_string(),
            target_version: target_version.to_string(),
            phase,
            message: message.into(),
            ts_ms: now_unix_ms(),
        })
        .await;
}

pub async fn execute_remote_upgrade(
    state: Arc<EdgeState>,
    job_id: String,
    target_version: String,
    status_tx: mpsc::Sender<UpgradeStatusPayload>,
) {
    if !state.config.upgrade.enabled {
        emit_status(
            &status_tx,
            &job_id,
            &target_version,
            UpgradePhase::Failed,
            "节点已在 edge.toml 中禁用远程升级 (upgrade.enabled = false)",
        )
        .await;
        return;
    }
    if !is_updater_ready() {
        emit_status(
            &status_tx,
            &job_id,
            &target_version,
            UpgradePhase::Failed,
            "本机尚未安装 velogate-updater 服务，请先用新版 install.sh 安装一次",
        )
        .await;
        return;
    }
    if !is_valid_release_version(&target_version) {
        emit_status(
            &status_tx,
            &job_id,
            &target_version,
            UpgradePhase::Failed,
            "非法目标版本号格式",
        )
        .await;
        return;
    }
    let source = state.config.upgrade.source.trim();
    let repo = state.config.upgrade.repo.trim();
    if !is_valid_release_source(source) || !is_valid_release_repo(repo) {
        emit_status(
            &status_tx,
            &job_id,
            &target_version,
            UpgradePhase::Failed,
            "本地 upgrade.source 或 upgrade.repo 配置不合法",
        )
        .await;
        return;
    }

    let arch = current_arch();
    let use_musl = state.config.upgrade.libc.eq_ignore_ascii_case("musl")
        || (state.config.upgrade.libc.eq_ignore_ascii_case("auto") && current_libc() == "musl");
    let asset = if use_musl {
        format!("velogate-{target_version}-linux-{arch}-musl.tar.gz")
    } else {
        format!("velogate-{target_version}-linux-{arch}.tar.gz")
    };
    let sha_asset = format!("{asset}.sha256");

    let tarball_url = build_download_url(source, repo, &target_version, &asset);
    let sha_url = build_download_url(source, repo, &target_version, &sha_asset);

    info!(
        job_id = %job_id,
        target = %target_version,
        asset = %asset,
        source = %source,
        "Starting zero-SSH Edge OTA download"
    );
    emit_status(
        &status_tx,
        &job_id,
        &target_version,
        UpgradePhase::Downloading,
        format!("正在从 {source} 下载 {asset} …"),
    )
    .await;

    let sha_bytes = match download_https_bounded(&sha_url, MAX_SHA_FILE_BYTES).await {
        Ok(b) => b,
        Err(e) => {
            warn!(error = %e, "Failed downloading release .sha256");
            emit_status(
                &status_tx,
                &job_id,
                &target_version,
                UpgradePhase::Failed,
                format!("下载校验文件失败: {e}"),
            )
            .await;
            return;
        }
    };
    let Some(expected_sha) = parse_expected_sha256(&sha_bytes) else {
        emit_status(
            &status_tx,
            &job_id,
            &target_version,
            UpgradePhase::Failed,
            "校验文件 .sha256 格式无效，已中止升级",
        )
        .await;
        return;
    };

    let tarball_bytes = match download_https_bounded(&tarball_url, MAX_TARBALL_BYTES).await {
        Ok(b) => b,
        Err(e) => {
            warn!(error = %e, "Failed downloading release tarball");
            emit_status(
                &status_tx,
                &job_id,
                &target_version,
                UpgradePhase::Failed,
                format!("下载安装包失败: {e}"),
            )
            .await;
            return;
        }
    };

    emit_status(
        &status_tx,
        &job_id,
        &target_version,
        UpgradePhase::Verifying,
        "正在核验安装包 SHA-256 完整性…",
    )
    .await;

    let actual_sha = encode_sha256_hex(&compute_sha256(&tarball_bytes));
    if actual_sha != expected_sha {
        warn!(expected = %expected_sha, actual = %actual_sha, "Release tarball SHA-256 mismatch");
        emit_status(
            &status_tx,
            &job_id,
            &target_version,
            UpgradePhase::Failed,
            "SHA-256 校验不匹配，已拦截并中止升级",
        )
        .await;
        return;
    }

    emit_status(
        &status_tx,
        &job_id,
        &target_version,
        UpgradePhase::Staging,
        "校验通过，正在写入暂存包并唤醒升级器…",
    )
    .await;

    let staging_dir = upgrade_dir(&state.config.node.state_dir).join("staging");
    if let Err(e) = std::fs::create_dir_all(&staging_dir)
        .and_then(|_| std::fs::write(staging_dir.join(&asset), &tarball_bytes))
    {
        emit_status(
            &status_tx,
            &job_id,
            &target_version,
            UpgradePhase::Failed,
            format!("写入暂存包失败: {e}"),
        )
        .await;
        return;
    }

    let req_file = UpgradeRequestFile {
        action: "upgrade",
        job_id: &job_id,
        target_version: &target_version,
        tarball: Some(&asset),
        expected_sha256: Some(&expected_sha),
    };
    if let Err(e) = write_request_atomic(&state.config.node.state_dir, &req_file) {
        emit_status(
            &status_tx,
            &job_id,
            &target_version,
            UpgradePhase::Failed,
            format!("提交升级请求失败: {e}"),
        )
        .await;
        return;
    }

    emit_status(
        &status_tx,
        &job_id,
        &target_version,
        UpgradePhase::Switching,
        format!("正在执行 A/B 零中断切槽至 {target_version}…"),
    )
    .await;
}

pub async fn execute_remote_rollback(
    state: Arc<EdgeState>,
    job_id: String,
    status_tx: mpsc::Sender<UpgradeStatusPayload>,
) {
    if !state.config.upgrade.enabled || !is_updater_ready() {
        emit_status(
            &status_tx,
            &job_id,
            "prev",
            UpgradePhase::Failed,
            "本机未启用 velogate-updater，无法执行远程回滚",
        )
        .await;
        return;
    }
    let req_file = UpgradeRequestFile {
        action: "rollback",
        job_id: &job_id,
        target_version: "prev",
        tarball: None,
        expected_sha256: None,
    };
    if let Err(e) = write_request_atomic(&state.config.node.state_dir, &req_file) {
        emit_status(
            &status_tx,
            &job_id,
            "prev",
            UpgradePhase::Failed,
            format!("提交回滚请求失败: {e}"),
        )
        .await;
        return;
    }
    emit_status(
        &status_tx,
        &job_id,
        "prev",
        UpgradePhase::Switching,
        "正在执行 A/B 回滚至上一版本备份…",
    )
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_sha256_file_and_rejects_corrupt() {
        let valid = b"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  velogate-v0.3.0-linux-amd64.tar.gz\n";
        assert_eq!(
            parse_expected_sha256(valid).as_deref(),
            Some("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
        );
        assert!(parse_expected_sha256(b"not-a-hash file.tar.gz").is_none());
    }

    #[test]
    fn request_atomic_write_and_result_consume_roundtrip() {
        let dir =
            std::env::temp_dir().join(format!("vg-edge-upgrade-test-{}", ulid::Ulid::generate()));
        let req = UpgradeRequestFile {
            action: "upgrade",
            job_id: "01JTESTJOB",
            target_version: "v0.3.0",
            tarball: Some("velogate-v0.3.0-linux-amd64.tar.gz"),
            expected_sha256: Some(
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
        };
        write_request_atomic(&dir, &req).expect("write request.json");
        let raw_req =
            std::fs::read_to_string(dir.join("upgrade/request.json")).expect("read request.json");
        assert!(raw_req.contains("\"target_version\": \"v0.3.0\""));
        assert!(!dir.join("upgrade/request.json.tmp").exists());

        let result_payload = UpgradeStatusPayload {
            job_id: "01JTESTJOB".into(),
            target_version: "v0.3.0".into(),
            phase: UpgradePhase::Completed,
            message: "ok".into(),
            ts_ms: 1_798_200_000_000,
        };
        std::fs::write(
            dir.join("upgrade/result.json"),
            serde_json::to_vec(&result_payload).expect("serialize result"),
        )
        .expect("write result.json");

        let consumed = consume_upgrade_result(&dir).expect("consume result.json");
        assert_eq!(consumed.job_id, "01JTESTJOB");
        assert_eq!(consumed.phase, UpgradePhase::Completed);
        assert!(
            consume_upgrade_result(&dir).is_none(),
            "result.json must be deleted after first read"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
