use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::header::{ACCEPT, HOST, LOCATION, USER_AGENT};
use http::{Method, Request, StatusCode, Uri};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::TokioIo;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::pki_types::ServerName;
use tokio_rustls::rustls::{ClientConfig, RootCertStore};
use tracing::{info, warn};
use vg_proto::{
    UpgradePhase, UpgradeStatusPayload, compute_sha256, encode_sha256_hex, is_valid_release_repo,
    is_valid_release_source, is_valid_release_version,
};

use crate::db::now_ms;

const MAX_RELEASE_JSON_BYTES: usize = 512 * 1024;
const MAX_TARBALL_BYTES: usize = 128 * 1024 * 1024;
const MAX_SHA_FILE_BYTES: usize = 4 * 1024;
const MAX_REDIRECTS: usize = 5;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseInfo {
    pub latest_version: String,
    pub html_url: String,
    pub published_at: Option<String>,
    pub source: String,
    pub repo: String,
    pub checked_at_ms: i64,
}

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

pub fn is_host_updater_ready() -> bool {
    Path::new("/usr/local/bin/velogate-updater").is_file()
        && Path::new("/etc/velogate/updater.conf").is_file()
}

pub fn consume_host_upgrade_result(data_dir: &Path) -> Option<UpgradeStatusPayload> {
    let path = data_dir.join("upgrade").join("result.json");
    let raw = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    serde_json::from_str(&raw).ok()
}

fn build_tls_connector() -> TlsConnector {
    let provider = Arc::new(tokio_rustls::rustls::crypto::aws_lc_rs::default_provider());
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let mut cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("rustls default protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    TlsConnector::from(Arc::new(cfg))
}

async fn get_https_bounded(
    start_url: &str,
    accept: Option<&str>,
    max_bytes: usize,
    timeout_secs: u64,
) -> anyhow::Result<Bytes> {
    let tls = build_tls_connector();
    let ua = format!("velogate-panel/{}", env!("CARGO_PKG_VERSION"));
    let mut url = start_url.to_string();

    for _ in 0..=MAX_REDIRECTS {
        let uri: Uri = url.parse()?;
        if uri.scheme_str() != Some("https") {
            anyhow::bail!("refusing non-HTTPS URL");
        }
        let host = uri
            .host()
            .ok_or_else(|| anyhow::anyhow!("URL missing host"))?
            .to_string();
        let port = uri.port_u16().unwrap_or(443);
        let pq = uri.path_and_query().map_or("/", |p| p.as_str()).to_string();
        let host_header = if port == 443 {
            host.clone()
        } else {
            format!("{host}:{port}")
        };

        let tcp = tokio::time::timeout(
            Duration::from_secs(10),
            TcpStream::connect((host.as_str(), port)),
        )
        .await
        .map_err(|_| anyhow::anyhow!("connect timed out"))??;
        let _ = tcp.set_nodelay(true);
        let sni = ServerName::try_from(host.trim_matches(['[', ']']).to_string())?;
        let tls_stream = tokio::time::timeout(Duration::from_secs(10), tls.connect(sni, tcp))
            .await
            .map_err(|_| anyhow::anyhow!("TLS handshake timed out"))??;

        let (mut sender, conn) =
            hyper::client::conn::http1::handshake(TokioIo::new(tls_stream)).await?;
        let conn_task = tokio::spawn(async move {
            let _ = conn.await;
        });

        let mut req_b = Request::builder()
            .method(Method::GET)
            .uri(&pq)
            .header(HOST, &host_header)
            .header(USER_AGENT, &ua);
        if let Some(a) = accept {
            req_b = req_b.header(ACCEPT, a);
        }
        let req = req_b.body(Full::new(Bytes::new()))?;
        let resp =
            tokio::time::timeout(Duration::from_secs(timeout_secs), sender.send_request(req))
                .await
                .map_err(|_| anyhow::anyhow!("request timed out"))??;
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
                .ok_or_else(|| anyhow::anyhow!("redirect missing Location header"))?
                .to_string();
            conn_task.abort();
            url = loc;
            continue;
        }
        if status != StatusCode::OK {
            conn_task.abort();
            anyhow::bail!("HTTP {status} from release endpoint");
        }
        let mut body = resp.into_body();
        let mut out = Vec::new();
        while let Some(frame) = body.frame().await {
            let frame = frame?;
            if let Some(chunk) = frame.data_ref() {
                if out.len().saturating_add(chunk.len()) > max_bytes {
                    conn_task.abort();
                    anyhow::bail!("response exceeds {max_bytes} byte limit");
                }
                out.extend_from_slice(chunk);
            }
        }
        conn_task.abort();
        return Ok(Bytes::from(out));
    }
    anyhow::bail!("too many redirects")
}

#[derive(Deserialize)]
struct GhReleaseResp {
    tag_name: String,
    html_url: Option<String>,
    published_at: Option<String>,
}

/// Query latest release tag from GitHub Releases or CNB Releases.
pub async fn fetch_latest_release(source: &str, repo: &str) -> anyhow::Result<ReleaseInfo> {
    if !is_valid_release_source(source) || !is_valid_release_repo(repo) {
        anyhow::bail!("invalid release_source or release_repo configuration");
    }
    let (api_url, accept, fallback_html) = if source == "cnb" {
        (
            format!("https://api.cnb.cool/{repo}/-/releases/latest"),
            "application/json",
            format!("https://cnb.cool/{repo}/-/releases"),
        )
    } else {
        (
            format!("https://api.github.com/repos/{repo}/releases/latest"),
            "application/vnd.github+json",
            format!("https://github.com/{repo}/releases"),
        )
    };
    let bytes = get_https_bounded(&api_url, Some(accept), MAX_RELEASE_JSON_BYTES, 15).await?;
    let parsed: GhReleaseResp = serde_json::from_slice(&bytes)?;
    if !is_valid_release_version(&parsed.tag_name) {
        anyhow::bail!("unexpected release tag_name: {}", parsed.tag_name);
    }
    let html_url = parsed
        .html_url
        .unwrap_or_else(|| format!("{fallback_html}/tag/{}", parsed.tag_name));
    Ok(ReleaseInfo {
        latest_version: parsed.tag_name,
        html_url,
        published_at: parsed.published_at,
        source: source.to_string(),
        repo: repo.to_string(),
        checked_at_ms: now_ms(),
    })
}

#[derive(Serialize)]
struct HostUpgradeRequest<'a> {
    action: &'a str,
    job_id: &'a str,
    target_version: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    tarball: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_sha256: Option<&'a str>,
}

fn write_host_request_atomic(data_dir: &Path, req: &HostUpgradeRequest<'_>) -> anyhow::Result<()> {
    let dir = data_dir.join("upgrade");
    std::fs::create_dir_all(dir.join("staging"))?;
    let tmp = dir.join("request.json.tmp");
    let final_path = dir.join("request.json");
    std::fs::write(&tmp, serde_json::to_vec_pretty(req)?)?;
    std::fs::rename(&tmp, &final_path)?;
    Ok(())
}

fn update_slot(
    slot: &RwLock<Option<UpgradeStatusPayload>>,
    job_id: &str,
    target_version: &str,
    phase: UpgradePhase,
    msg: impl Into<String>,
) {
    *slot.write() = Some(UpgradeStatusPayload {
        job_id: job_id.to_string(),
        target_version: target_version.to_string(),
        phase,
        message: msg.into(),
        ts_ms: now_ms(),
    });
}

/// Stage and trigger zero-SSH Origin/Panel self-upgrade via the minimal-privilege host updater.
pub async fn execute_host_upgrade(
    data_dir: PathBuf,
    source: String,
    repo: String,
    job_id: String,
    target_version: String,
    status_slot: Arc<RwLock<Option<UpgradeStatusPayload>>>,
) {
    if !is_host_updater_ready() {
        update_slot(
            &status_slot,
            &job_id,
            &target_version,
            UpgradePhase::Failed,
            "源站尚未安装 velogate-updater 服务，请先用新版 install.sh 安装一次",
        );
        return;
    }
    if !is_valid_release_version(&target_version)
        || !is_valid_release_source(&source)
        || !is_valid_release_repo(&repo)
    {
        update_slot(
            &status_slot,
            &job_id,
            &target_version,
            UpgradePhase::Failed,
            "非法版本号或发布源配置",
        );
        return;
    }
    let arch = current_arch();
    let asset = if current_libc() == "musl" {
        format!("velogate-{target_version}-linux-{arch}-musl.tar.gz")
    } else {
        format!("velogate-{target_version}-linux-{arch}.tar.gz")
    };
    let dl_base = if source == "cnb" {
        format!("https://cnb.cool/{repo}/-/releases/download/{target_version}")
    } else {
        format!("https://github.com/{repo}/releases/download/{target_version}")
    };

    info!(job_id = %job_id, target = %target_version, asset = %asset, "Starting Origin/Panel host OTA");
    update_slot(
        &status_slot,
        &job_id,
        &target_version,
        UpgradePhase::Downloading,
        format!("正在下载源站安装包 {asset} …"),
    );

    let sha_bytes = match get_https_bounded(
        &format!("{dl_base}/{asset}.sha256"),
        None,
        MAX_SHA_FILE_BYTES,
        30,
    )
    .await
    {
        Ok(b) => b,
        Err(e) => {
            warn!(error = %e, "Origin/Panel OTA sha256 download failed");
            update_slot(
                &status_slot,
                &job_id,
                &target_version,
                UpgradePhase::Failed,
                format!("下载校验文件失败: {e}"),
            );
            return;
        }
    };
    let expected_sha = std::str::from_utf8(&sha_bytes)
        .ok()
        .and_then(|s| s.split_whitespace().next())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()));
    let Some(expected_sha) = expected_sha else {
        update_slot(
            &status_slot,
            &job_id,
            &target_version,
            UpgradePhase::Failed,
            "校验文件 .sha256 格式无效",
        );
        return;
    };

    let tarball_bytes = match get_https_bounded(
        &format!("{dl_base}/{asset}"),
        None,
        MAX_TARBALL_BYTES,
        120,
    )
    .await
    {
        Ok(b) => b,
        Err(e) => {
            warn!(error = %e, "Origin/Panel OTA tarball download failed");
            update_slot(
                &status_slot,
                &job_id,
                &target_version,
                UpgradePhase::Failed,
                format!("下载安装包失败: {e}"),
            );
            return;
        }
    };

    update_slot(
        &status_slot,
        &job_id,
        &target_version,
        UpgradePhase::Verifying,
        "正在校验安装包 SHA-256…",
    );
    let actual_sha = encode_sha256_hex(&compute_sha256(&tarball_bytes));
    if actual_sha != expected_sha {
        update_slot(
            &status_slot,
            &job_id,
            &target_version,
            UpgradePhase::Failed,
            "SHA-256 校验失败，已拒绝安装",
        );
        return;
    }

    update_slot(
        &status_slot,
        &job_id,
        &target_version,
        UpgradePhase::Staging,
        "校验通过，正在写入暂存包并唤醒升级器…",
    );
    let staging_dir = data_dir.join("upgrade").join("staging");
    if let Err(e) = std::fs::create_dir_all(&staging_dir)
        .and_then(|_| std::fs::write(staging_dir.join(&asset), &tarball_bytes))
    {
        update_slot(
            &status_slot,
            &job_id,
            &target_version,
            UpgradePhase::Failed,
            format!("写入暂存包失败: {e}"),
        );
        return;
    }

    let req = HostUpgradeRequest {
        action: "upgrade",
        job_id: &job_id,
        target_version: &target_version,
        tarball: Some(&asset),
        expected_sha256: Some(&expected_sha),
    };
    if let Err(e) = write_host_request_atomic(&data_dir, &req) {
        update_slot(
            &status_slot,
            &job_id,
            &target_version,
            UpgradePhase::Failed,
            format!("提交升级请求失败: {e}"),
        );
        return;
    }

    update_slot(
        &status_slot,
        &job_id,
        &target_version,
        UpgradePhase::Switching,
        format!("正在平滑重启源站与面板至 {target_version}（几秒后自动恢复）…"),
    );
}

pub fn execute_host_rollback(
    data_dir: &Path,
    job_id: &str,
    status_slot: &RwLock<Option<UpgradeStatusPayload>>,
) -> anyhow::Result<()> {
    if !is_host_updater_ready() {
        anyhow::bail!("源站未启用 velogate-updater，无法执行远程回滚");
    }
    let req = HostUpgradeRequest {
        action: "rollback",
        job_id,
        target_version: "prev",
        tarball: None,
        expected_sha256: None,
    };
    write_host_request_atomic(data_dir, &req)?;
    update_slot(
        status_slot,
        job_id,
        "prev",
        UpgradePhase::Switching,
        "正在将源站与面板回滚至上一版本…",
    );
    Ok(())
}
