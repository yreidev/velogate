use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::Context;
use bytes::Bytes;
use http::header::{ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_LENGTH, HOST, TRANSFER_ENCODING};
use http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Uri};
use http_body_util::BodyExt;
use tokio::sync::{Mutex, mpsc};
use tracing::{debug, info, warn};
use vg_proto::auth::now_unix_secs;
use vg_proto::headers::{X_VG_ACK_BASE, X_VG_ACK_BLOBS, X_VG_ACK_CHUNKS, X_VG_RESP_DICT};
use vg_proto::{
    ControlFrame, HeaderDictDecoder, RespPref, TLS_CHANNEL_BINDING_LABEL, TunnelRequestHead,
    TunnelResponseHead, VgEncoding, decode_payload, encode_framed, sign_server_challenge,
    sign_server_challenge_bound, strip_vg_headers, tenant_scope_from_request, verify_auth,
    verify_auth_bound,
};
use vg_sse::{BoxedBody, boxed_full};

use crate::router::OriginRouter;
use crate::server::{
    DecodeInput, DecodeRejection, OriginState, build_return_response, decode_vg_payload,
    strip_hop_by_hop,
};
use crate::tls::build_quic_server_config;

const MAX_CONTROL_FRAME_BYTES: usize = 4 * 1024 * 1024;
const MAX_REQ_HEAD_BYTES: usize = 4 * 1024 * 1024;

pub struct QuicLinkListener {
    pub local_addr: SocketAddr,
    endpoint: quinn::Endpoint,
    state: Arc<OriginState>,
}

impl QuicLinkListener {
    pub fn bind(addr_str: &str, state: Arc<OriginState>) -> anyhow::Result<Self> {
        let addr: SocketAddr = addr_str
            .parse()
            .with_context(|| format!("invalid quic_listen_addr '{addr_str}'"))?;
        let server_cfg = build_quic_server_config(
            state.config.origin.tls_cert_path.as_deref(),
            state.config.origin.tls_key_path.as_deref(),
        )?;
        let endpoint = quinn::Endpoint::server(server_cfg, addr)
            .with_context(|| format!("failed to bind QUIC origin-link on {addr}"))?;
        let local_addr = endpoint.local_addr()?;
        Ok(Self {
            local_addr,
            endpoint,
            state,
        })
    }

    pub async fn serve(self) {
        let (_tx, rx) = tokio::sync::oneshot::channel::<()>();
        self.serve_until(rx).await;
    }

    pub async fn serve_until(self, mut shutdown: tokio::sync::oneshot::Receiver<()>) {
        info!(addr = %self.local_addr, "VeloGate Origin QUIC origin-link listening");

        loop {
            tokio::select! {
                _ = &mut shutdown => {
                    info!(addr = %self.local_addr, "Shutting down QUIC origin-link cleanly (sending CONNECTION_CLOSE)");
                    self.endpoint.close(0u32.into(), b"origin-restart");
                    let _ = tokio::time::timeout(Duration::from_millis(200), self.endpoint.wait_idle()).await;
                    break;
                }
                incoming_opt = self.endpoint.accept() => {
                    let Some(incoming) = incoming_opt else {
                        break;
                    };
                    let state = Arc::clone(&self.state);
                    tokio::spawn(async move {
                        match incoming.await {
                            Ok(conn) => {
                                if let Err(e) = handle_quic_connection(state, conn).await {
                                    debug!(error = %e, "QUIC origin-link connection ended");
                                }
                            }
                            Err(e) => {
                                debug!(error = %e, "QUIC origin-link handshake failed");
                            }
                        }
                    });
                }
            }
        }
    }
}

async fn read_framed<T: for<'de> serde::Deserialize<'de>>(
    recv: &mut quinn::RecvStream,
    max_len: usize,
) -> anyhow::Result<T> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf)
        .await
        .context("failed reading frame length")?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > max_len {
        anyhow::bail!("frame length {len} exceeds max {max_len}");
    }
    let mut payload = vec![0u8; len];
    recv.read_exact(&mut payload)
        .await
        .context("failed reading frame payload")?;
    decode_payload(&payload).map_err(|e| anyhow::anyhow!(e))
}

async fn write_framed<T: serde::Serialize>(
    send: &mut quinn::SendStream,
    msg: &T,
) -> anyhow::Result<()> {
    let bytes = encode_framed(msg).map_err(|e| anyhow::anyhow!(e))?;
    send.write_all(&bytes)
        .await
        .context("failed writing framed message")?;
    Ok(())
}

async fn handle_quic_connection(
    state: Arc<OriginState>,
    conn: quinn::Connection,
) -> anyhow::Result<()> {
    let remote = conn.remote_address();

    // Stream 0: Mandatory authenticated control channel with strict 5s handshake timeout
    // to prevent unauthenticated QUIC Slowloris connection pinning.
    let (mut ctrl_send, mut ctrl_recv) =
        match tokio::time::timeout(Duration::from_secs(5), conn.accept_bi()).await {
            Ok(Ok(pair)) => pair,
            Ok(Err(e)) => anyhow::bail!("failed accepting control stream: {e}"),
            Err(_) => {
                conn.close(1u32.into(), b"auth-timeout");
                anyhow::bail!("QUIC control stream accept timed out");
            }
        };
    let hello: ControlFrame = match tokio::time::timeout(
        Duration::from_secs(5),
        read_framed(&mut ctrl_recv, MAX_CONTROL_FRAME_BYTES),
    )
    .await
    {
        Ok(Ok(frame)) => frame,
        Ok(Err(e)) => {
            conn.close(1u32.into(), b"auth-read-err");
            return Err(e);
        }
        Err(_) => {
            conn.close(1u32.into(), b"auth-timeout");
            anyhow::bail!("QUIC AuthHello timed out");
        }
    };
    let mut tls_ekm = [0u8; 32];
    conn.export_keying_material(&mut tls_ekm, TLS_CHANNEL_BINDING_LABEL, b"")
        .map_err(|_| {
            anyhow::anyhow!("failed exporting QUIC TLS 1.3 channel binding keying material")
        })?;

    enum AuthReplyMode {
        V1,
        V2([u8; 32]),
        V3([u8; 32]),
    }

    let (node_id, reply_mode) = match hello {
        ControlFrame::AuthHello {
            node_id,
            req_id,
            auth_token,
        } => {
            if !state.config.origin.shared_secret.is_empty()
                && let Err(e) = verify_auth(
                    &state.config.origin.shared_secret,
                    &node_id,
                    &req_id,
                    &auth_token,
                    now_unix_secs(),
                    state.config.origin.auth_max_skew_secs,
                )
            {
                let _ = write_framed(
                    &mut ctrl_send,
                    &ControlFrame::AuthErr {
                        reason: e.to_string(),
                    },
                )
                .await;
                let _ = ctrl_send.finish();
                anyhow::bail!("QUIC origin-link auth failed: {e}");
            }
            (node_id, AuthReplyMode::V1)
        }
        ControlFrame::AuthHelloV2 {
            node_id,
            req_id,
            auth_token,
            client_nonce,
        } => {
            if !state.config.origin.shared_secret.is_empty()
                && let Err(e) = verify_auth(
                    &state.config.origin.shared_secret,
                    &node_id,
                    &req_id,
                    &auth_token,
                    now_unix_secs(),
                    state.config.origin.auth_max_skew_secs,
                )
            {
                let _ = write_framed(
                    &mut ctrl_send,
                    &ControlFrame::AuthErr {
                        reason: e.to_string(),
                    },
                )
                .await;
                let _ = ctrl_send.finish();
                anyhow::bail!("QUIC origin-link mutual auth failed: {e}");
            }
            let sig = sign_server_challenge(
                &state.config.origin.shared_secret,
                &node_id,
                &req_id,
                &client_nonce,
            );
            (node_id, AuthReplyMode::V2(sig))
        }
        ControlFrame::AuthHelloV3 {
            node_id,
            req_id,
            auth_token,
            client_nonce,
        } => {
            if !state.config.origin.shared_secret.is_empty()
                && let Err(e) = verify_auth_bound(
                    &state.config.origin.shared_secret,
                    &node_id,
                    &req_id,
                    &auth_token,
                    &tls_ekm,
                    now_unix_secs(),
                    state.config.origin.auth_max_skew_secs,
                )
            {
                let _ = write_framed(
                    &mut ctrl_send,
                    &ControlFrame::AuthErr {
                        reason: e.to_string(),
                    },
                )
                .await;
                let _ = ctrl_send.finish();
                anyhow::bail!("QUIC origin-link TLS-bound mutual auth failed: {e}");
            }
            let sig = sign_server_challenge_bound(
                &state.config.origin.shared_secret,
                &node_id,
                &req_id,
                &client_nonce,
                &tls_ekm,
            );
            (node_id, AuthReplyMode::V3(sig))
        }
        _ => {
            let _ = write_framed(
                &mut ctrl_send,
                &ControlFrame::AuthErr {
                    reason: "expected AuthHello on stream 0".into(),
                },
            )
            .await;
            let _ = ctrl_send.finish();
            anyhow::bail!("unexpected first control frame");
        }
    };

    let (ok_frame, mutual_auth, tls_bound) = match reply_mode {
        AuthReplyMode::V3(server_sig) => (
            ControlFrame::AuthOkV3 {
                capabilities: state.capabilities.clone(),
                server_sig,
            },
            true,
            true,
        ),
        AuthReplyMode::V2(server_sig) => (
            ControlFrame::AuthOkV2 {
                capabilities: state.capabilities.clone(),
                server_sig,
            },
            true,
            false,
        ),
        AuthReplyMode::V1 => (
            ControlFrame::AuthOk {
                capabilities: state.capabilities.clone(),
            },
            false,
            false,
        ),
    };
    write_framed(&mut ctrl_send, &ok_frame).await?;
    info!(
        node = %node_id,
        %remote,
        mutual_auth,
        tls_bound,
        "Authenticated Edge QUIC origin-link tunnel"
    );

    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<ControlFrame>(256);

    // Control writer task (pushes async AckBlobs, HasBlobsResp, Pong)
    let ctrl_writer = tokio::spawn(async move {
        while let Some(frame) = ctrl_rx.recv().await {
            if write_framed(&mut ctrl_send, &frame).await.is_err() {
                break;
            }
        }
    });

    // Control reader task (handles HasBlobsReq pre-probes & Pings)
    let ctrl_state = Arc::clone(&state);
    let ctrl_tx_reader = ctrl_tx.clone();
    let ctrl_reader = tokio::spawn(async move {
        while let Ok(frame) =
            read_framed::<ControlFrame>(&mut ctrl_recv, MAX_CONTROL_FRAME_BYTES).await
        {
            match frame {
                ControlFrame::HasBlobsReq {
                    probe_id,
                    tenant_scope,
                    hashes,
                } => {
                    let present = hashes
                        .iter()
                        .map(|h| ctrl_state.blob_cache.get(tenant_scope, *h).is_some())
                        .collect();
                    let _ = ctrl_tx_reader
                        .send(ControlFrame::HasBlobsResp { probe_id, present })
                        .await;
                }
                ControlFrame::Ping(seq) => {
                    let _ = ctrl_tx_reader.send(ControlFrame::Pong(seq)).await;
                }
                _ => {}
            }
        }
    });

    // Per-connection dynamic header dictionary shared across multiplexed streams.
    let header_dict = Arc::new(Mutex::new(HeaderDictDecoder::new()));

    // Accept concurrent multiplexed AI request streams on this single QUIC connection.
    loop {
        let (send, recv) = match conn.accept_bi().await {
            Ok(pair) => pair,
            Err(_) => break,
        };
        let st = Arc::clone(&state);
        let dict = Arc::clone(&header_dict);
        let ack_tx = ctrl_tx.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_quic_request_stream(st, dict, ack_tx, send, recv).await {
                debug!(error = %e, "QUIC request stream failed");
            }
        });
    }

    ctrl_writer.abort();
    ctrl_reader.abort();
    Ok(())
}

async fn handle_quic_request_stream(
    state: Arc<OriginState>,
    header_dict: Arc<Mutex<HeaderDictDecoder>>,
    ctrl_tx: mpsc::Sender<ControlFrame>,
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
) -> anyhow::Result<()> {
    let head: TunnelRequestHead = read_framed(&mut recv, MAX_REQ_HEAD_BYTES).await?;

    // Reconstruct HTTP headers IMMEDIATELY upon receiving TunnelRequestHead (BEFORE reading
    // potentially multi-MB request bodies) so concurrent small streams never race ahead of a
    // large stream's header dictionary inserts.
    let raw_headers = {
        let mut guard = header_dict.lock().await;
        guard
            .apply_and_decode(&head.dict_updates, &head.headers)
            .map_err(|e| anyhow::anyhow!(e))?
    };

    let wire_body = recv
        .read_to_end(state.max_decompressed_bytes + 2 * 1024 * 1024)
        .await
        .context("failed reading QUIC request body")?;
    let wire_bytes = Bytes::from(wire_body);

    let mut headers = HeaderMap::new();
    for (k, v) in raw_headers {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_bytes(&v),
        ) {
            headers.append(name, val);
        }
    }
    strip_vg_headers(&mut headers);
    let tenant_scope = tenant_scope_from_request(&headers, &head.uri);

    let resp_pref = RespPref::parse(&head.vg.resp_pref).unwrap_or_else(|_| RespPref::raw());
    let vg_enc = match head.vg.encoding.as_deref() {
        Some(raw) => match VgEncoding::parse_header_value(raw) {
            Ok(enc) => enc,
            Err(e) => {
                let err_head = TunnelResponseHead {
                    status: 415,
                    headers: vec![("content-type".into(), b"text/plain".to_vec())],
                    ack_base: None,
                    ack_blobs: Vec::new(),
                    ack_chunks: Vec::new(),
                    resp_dict: None,
                    retry_reason: None,
                    missing_indices: Vec::new(),
                };
                write_framed(&mut send, &err_head).await?;
                send.write_all(e.to_string().as_bytes()).await?;
                let _ = send.finish();
                return Ok(());
            }
        },
        None => None,
    };

    let mut acked_base = None;
    let mut acked_blobs = Vec::new();
    let mut acked_chunks = Vec::new();

    let upstream_body: BoxedBody = match vg_enc {
        None => boxed_full(wire_bytes),
        Some(enc) => {
            let Some(expected_body_sha) = head.vg.body_sha256 else {
                write_simple_error(&mut send, 400, "missing body_sha256").await?;
                return Ok(());
            };
            let input = DecodeInput {
                enc,
                tenant_scope,
                expected_body_sha,
                expected_skel_sha: head.vg.skel_sha256,
                base_sha: head.vg.base_sha256,
                stripped_spans: head.vg.stripped_blobs,
                new_blob_hints: head.vg.new_blobs,
                wire_bytes,
            };
            match decode_vg_payload(&state, input).await {
                Ok(decoded) => {
                    acked_base = decoded.acked_base;
                    acked_blobs = decoded.acked_blobs;
                    acked_chunks = decoded.acked_chunks;

                    // M3 Async AckBlobs control frame: push immediately BEFORE slow AI gateway runs!
                    if acked_base.is_some() || !acked_blobs.is_empty() || !acked_chunks.is_empty() {
                        let _ = ctrl_tx.try_send(ControlFrame::AckBlobs {
                            tenant_scope,
                            blob_hashes: acked_blobs.clone(),
                            chunk_hashes: acked_chunks.clone(),
                            base_hash: acked_base,
                        });
                    }

                    headers.remove(CONTENT_ENCODING);
                    headers.remove(TRANSFER_ENCODING);
                    if let Ok(hv) = HeaderValue::from_str(&decoded.full_body.len().to_string()) {
                        headers.insert(CONTENT_LENGTH, hv);
                    }
                    boxed_full(decoded.full_body)
                }
                Err(DecodeRejection::Conflict {
                    reason,
                    missing_indices,
                }) => {
                    let resp_head = TunnelResponseHead {
                        status: 409,
                        headers: vec![("content-type".into(), b"text/plain".to_vec())],
                        ack_base: None,
                        ack_blobs: Vec::new(),
                        ack_chunks: Vec::new(),
                        resp_dict: None,
                        retry_reason: Some(reason.as_str().to_string()),
                        missing_indices,
                    };
                    write_framed(&mut send, &resp_head).await?;
                    send.write_all(b"velogate cache miss").await?;
                    let _ = send.finish();
                    return Ok(());
                }
                Err(DecodeRejection::Http { status, message }) => {
                    write_simple_error(&mut send, status.as_u16(), &message).await?;
                    return Ok(());
                }
            }
        }
    };

    // Route to matching local AI gateway
    let incoming_host = headers
        .get(HOST)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let resolved = state.router.resolve(incoming_host.as_deref());
    let req_uri: Uri = head.uri.parse().unwrap_or_else(|_| Uri::from_static("/"));
    let target_uri = OriginRouter::build_target_uri(&resolved.base_url, &req_uri)
        .map_err(|e| anyhow::anyhow!(e))?;

    strip_hop_by_hop(&mut headers);
    if let Some(rewrite_host) = resolved.rewrite_host {
        if let Ok(hv) = HeaderValue::from_str(&rewrite_host) {
            headers.insert(HOST, hv);
        }
    } else if !headers.contains_key(HOST)
        && let Some(auth) = resolved.base_url.authority()
        && let Ok(hv) = HeaderValue::from_str(auth.as_str())
    {
        headers.insert(HOST, hv);
    }
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));

    let method = Method::from_bytes(head.method.as_bytes()).unwrap_or(Method::POST);
    let is_head = method == Method::HEAD;
    let mut req_builder = Request::builder().method(method).uri(target_uri);
    if let Some(h) = req_builder.headers_mut() {
        *h = headers;
    }
    let upstream_req = req_builder.body(upstream_body)?;

    let timeout = Duration::from_secs(state.config.origin.request_timeout_secs.max(10));
    let upstream_resp =
        match tokio::time::timeout(timeout, state.client.request(upstream_req)).await {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                warn!(error = %e, "Origin QUIC upstream request failed");
                write_simple_error(&mut send, 502, &format!("upstream error: {e}")).await?;
                return Ok(());
            }
            Err(_) => {
                write_simple_error(&mut send, 504, "upstream timeout").await?;
                return Ok(());
            }
        };

    // Apply SSE coalescing + streaming gzip/br/zstd+dict return transform
    let built = build_return_response(
        upstream_resp,
        &resp_pref,
        acked_base,
        &acked_blobs,
        &acked_chunks,
        false,
        is_head,
    );
    let (rparts, mut rbody) = built.response.into_parts();
    let resp_dict = rparts
        .headers
        .get(X_VG_RESP_DICT)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    let mut out_headers = Vec::new();
    for (k, v) in &rparts.headers {
        let ks = k.as_str();
        if ks == X_VG_ACK_BASE
            || ks == X_VG_ACK_BLOBS
            || ks == X_VG_ACK_CHUNKS
            || ks == X_VG_RESP_DICT
        {
            continue;
        }
        out_headers.push((ks.to_string(), v.as_bytes().to_vec()));
    }

    let resp_head = TunnelResponseHead {
        status: rparts.status.as_u16(),
        headers: out_headers,
        ack_base: acked_base,
        ack_blobs: acked_blobs,
        ack_chunks: acked_chunks,
        resp_dict,
        retry_reason: None,
        missing_indices: Vec::new(),
    };
    write_framed(&mut send, &resp_head).await?;

    let mut stream_aborted = false;
    while let Some(frame_res) = rbody.frame().await {
        match frame_res {
            Ok(frame) => {
                if let Ok(data) = frame.into_data()
                    && !data.is_empty()
                {
                    send.write_all(&data).await?;
                }
            }
            Err(e) => {
                warn!(error = %e, "QUIC upstream response stream error; resetting stream");
                let _ = send.reset(1u32.into());
                stream_aborted = true;
                break;
            }
        }
    }
    if stream_aborted {
        return Ok(());
    }
    if built.compressed_by_origin && !built.raw_down_in_header {
        let raw_down_bytes = built.raw_down_counter.load(Ordering::Relaxed);
        if raw_down_bytes > 0 {
            let _ = ctrl_tx.try_send(ControlFrame::RespStats {
                req_id: head.req_id,
                raw_down_bytes,
            });
        }
    }
    let _ = send.finish();
    Ok(())
}

async fn write_simple_error(
    send: &mut quinn::SendStream,
    status: u16,
    msg: &str,
) -> anyhow::Result<()> {
    let head = TunnelResponseHead {
        status,
        headers: vec![("content-type".into(), b"text/plain; charset=utf-8".to_vec())],
        ack_base: None,
        ack_blobs: Vec::new(),
        ack_chunks: Vec::new(),
        resp_dict: None,
        retry_reason: None,
        missing_indices: Vec::new(),
    };
    write_framed(send, &head).await?;
    send.write_all(msg.as_bytes()).await?;
    let _ = send.finish();
    Ok(())
}
