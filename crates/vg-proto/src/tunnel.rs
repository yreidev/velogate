use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use crate::Capabilities;
use crate::blobs::BlobSpan;

pub const ORIGIN_LINK_ALPN: &[u8] = b"velogate-link/1";
pub const ORIGIN_LINK_H2_CONTROL_PATH: &str = "/__vg/link/control";
pub const ORIGIN_LINK_HAS_BLOBS_PATH: &str = "/__vg/link/has-blobs";

/// Built-in static header name table for `origin-link` binary requests.
/// High-frequency AI gateway headers collapse into a 1-byte static ID.
pub const STATIC_HEADER_NAMES: &[&str] = &[
    "content-type",             // 0
    "authorization",            // 1
    "x-api-key",                // 2
    "x-goog-api-key",           // 3
    "user-agent",               // 4
    "accept",                   // 5
    "accept-encoding",          // 6
    "host",                     // 7
    "anthropic-version",        // 8
    "anthropic-beta",           // 9
    "x-claude-code-session-id", // 10
    "x-session-id",             // 11
    "x-request-id",             // 12
    "openai-beta",              // 13
    "openai-organization",      // 14
    "openai-project",           // 15
];

/// Compact header representation on the wire for `origin-link`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompactHeader {
    /// Reference to a previously negotiated `(name, value)` pair in the per-connection dynamic table.
    DynRef(u16),
    /// Static header name index + raw value bytes.
    StaticName { name_idx: u8, value: Vec<u8> },
    /// Arbitrary literal header name + value.
    Literal { name: String, value: Vec<u8> },
}

/// Dynamic `(name, value)` dictionary update sent inline in `RequestHead`.
/// Typically compresses repeated `Authorization` + `User-Agent` + `anthropic-version` (~320B)
/// down to 6 bytes (`3 * DynRef(u16)`) from Request #2 onward.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeaderDictInsert {
    pub id: u16,
    pub name: String,
    pub value: Vec<u8>,
}

/// Sender-side per-connection bounded LRU dynamic header table.
///
/// Tracks `confirmed_ids` so concurrent unordered QUIC streams never reference an ID
/// before Origin has confirmed receiving its `HeaderDictInsert` (idempotent inline
/// re-emission until confirmed; 100% wire-compatible with v0.2.x peers).
#[derive(Debug)]
pub struct HeaderDictEncoder {
    max_entries: usize,
    next_id: u16,
    lookup: HashMap<(String, Vec<u8>), u16>,
    order: VecDeque<(u16, String, Vec<u8>)>,
    confirmed_ids: HashSet<u16>,
}

impl HeaderDictEncoder {
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.clamp(16, 4096),
            next_id: 1,
            lookup: HashMap::new(),
            order: VecDeque::new(),
            confirmed_ids: HashSet::new(),
        }
    }

    /// Mark header dictionary IDs as confirmed received by Origin (safe to reference via `DynRef`
    /// without inline `HeaderDictInsert` on subsequent concurrent QUIC streams).
    pub fn confirm_ids(&mut self, ids: &[u16]) {
        for &id in ids {
            if self.order.iter().any(|(eid, _, _)| *eid == id) {
                self.confirmed_ids.insert(id);
            }
        }
    }

    /// Encode HTTP headers into compact references + any newly inserted (or still unconfirmed)
    /// dynamic table entries.
    pub fn encode_headers(
        &mut self,
        headers: &[(String, Vec<u8>)],
    ) -> (Vec<HeaderDictInsert>, Vec<CompactHeader>) {
        let mut updates = Vec::new();
        let mut out = Vec::with_capacity(headers.len());

        for (name, value) in headers {
            let lower = name.to_ascii_lowercase();
            // Cache frequently repeated headers of moderate size (Authorization, User-Agent, etc.)
            let cacheable = value.len() >= 12
                && value.len() <= 512
                && matches!(
                    lower.as_str(),
                    "authorization"
                        | "x-api-key"
                        | "x-goog-api-key"
                        | "user-agent"
                        | "anthropic-version"
                        | "anthropic-beta"
                        | "openai-organization"
                        | "openai-project"
                        | "host"
                        | "content-type"
                );

            if cacheable {
                let key = (lower.clone(), value.clone());
                if let Some(&id) = self.lookup.get(&key) {
                    if !self.confirmed_ids.contains(&id) {
                        updates.push(HeaderDictInsert {
                            id,
                            name: lower,
                            value: value.clone(),
                        });
                    }
                    out.push(CompactHeader::DynRef(id));
                    continue;
                }
                let id = self.insert(lower.clone(), value.clone());
                updates.push(HeaderDictInsert {
                    id,
                    name: lower,
                    value: value.clone(),
                });
                out.push(CompactHeader::DynRef(id));
                continue;
            }

            if let Some(idx) = STATIC_HEADER_NAMES.iter().position(|&n| n == lower) {
                out.push(CompactHeader::StaticName {
                    name_idx: idx as u8,
                    value: value.clone(),
                });
            } else {
                out.push(CompactHeader::Literal {
                    name: lower,
                    value: value.clone(),
                });
            }
        }

        (updates, out)
    }

    fn insert(&mut self, name: String, value: Vec<u8>) -> u16 {
        if self.order.len() >= self.max_entries
            && let Some((old_id, old_n, old_v)) = self.order.pop_front()
        {
            self.lookup.remove(&(old_n, old_v));
            self.confirmed_ids.remove(&old_id);
        }
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.lookup.insert((name.clone(), value.clone()), id);
        self.order.push_back((id, name, value));
        id
    }
}

const DECODER_MAX_ENTRIES: usize = 2048;

/// Receiver-side dynamic header table mirrored on Origin per tunnel connection.
///
/// Uses bounded FIFO eviction (2,048 entries vs encoder's 256) so old IDs age out
/// smoothly without ever wiping active entries with `table.clear()`.
#[derive(Debug, Default)]
pub struct HeaderDictDecoder {
    table: HashMap<u16, (String, Vec<u8>)>,
    order: VecDeque<u16>,
}

impl HeaderDictDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply_and_decode(
        &mut self,
        updates: &[HeaderDictInsert],
        headers: &[CompactHeader],
    ) -> Result<Vec<(String, Vec<u8>)>, String> {
        for u in updates {
            let is_new = self
                .table
                .insert(u.id, (u.name.clone(), u.value.clone()))
                .is_none();
            if is_new {
                self.order.push_back(u.id);
                while self.order.len() > DECODER_MAX_ENTRIES {
                    if let Some(old_id) = self.order.pop_front() {
                        self.table.remove(&old_id);
                    }
                }
            }
        }
        let mut out = Vec::with_capacity(headers.len());
        for h in headers {
            match h {
                CompactHeader::DynRef(id) => {
                    let (n, v) = self
                        .table
                        .get(id)
                        .ok_or_else(|| format!("unknown header dict id {id}"))?;
                    out.push((n.clone(), v.clone()));
                }
                CompactHeader::StaticName { name_idx, value } => {
                    let name = STATIC_HEADER_NAMES
                        .get(*name_idx as usize)
                        .ok_or_else(|| format!("unknown static header idx {name_idx}"))?;
                    out.push(((*name).to_string(), value.clone()));
                }
                CompactHeader::Literal { name, value } => {
                    out.push((name.clone(), value.clone()));
                }
            }
        }
        Ok(out)
    }
}

/// Compact VeloGate metadata transmitted in binary inside `origin-link` `RequestHead`
/// instead of verbose hex-encoded HTTP headers.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TunnelVgMeta {
    pub encoding: Option<String>,
    pub body_sha256: Option<[u8; 32]>,
    pub skel_sha256: Option<[u8; 32]>,
    pub base_sha256: Option<[u8; 32]>,
    pub stripped_blobs: Vec<BlobSpan>,
    pub new_blobs: Vec<BlobSpan>,
    pub resp_pref: String,
}

/// Binary control frames exchanged on `origin-link` Control Stream 0.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ControlFrame {
    AuthHello {
        node_id: String,
        req_id: String,
        auth_token: String,
    },
    AuthOk {
        capabilities: Capabilities,
    },
    AuthErr {
        reason: String,
    },
    /// Origin pushes immediately after verifying & caching new blobs/chunks/bases,
    /// BEFORE the upstream AI gateway finishes thinking!
    AckBlobs {
        tenant_scope: [u8; 8],
        blob_hashes: Vec<[u8; 32]>,
        chunk_hashes: Vec<[u8; 32]>,
        base_hash: Option<[u8; 32]>,
    },
    /// Lightweight pre-probe from Edge for huge (`>= 2 MiB`) attachments.
    HasBlobsReq {
        probe_id: u64,
        tenant_scope: [u8; 8],
        hashes: Vec<[u8; 32]>,
    },
    HasBlobsResp {
        probe_id: u64,
        /// `true` at index `i` means Origin already caches `hashes[i]`.
        present: Vec<bool>,
    },
    Ping(u64),
    Pong(u64),
    /// Origin reports exact pre-compression plaintext response bytes for passthrough
    /// streaming responses so Panel billing reflects true end-to-end return savings.
    RespStats {
        req_id: String,
        raw_down_bytes: u64,
    },
    /// Mutually-authenticated QUIC handshake (v0.1.5+): Edge supplies a 16-byte nonce so Origin
    /// proves possession of `shared_secret` in `AuthOkV2`, blocking UDP MitM impersonation.
    AuthHelloV2 {
        node_id: String,
        req_id: String,
        auth_token: String,
        client_nonce: [u8; 16],
    },
    AuthOkV2 {
        capabilities: Capabilities,
        server_sig: [u8; 32],
    },
    /// TLS-1.3-channel-bound mutual authentication (v0.2.3+): binds both `auth_token` and
    /// `server_sig` to the connection's RFC 9266 `export_keying_material`, defeating active
    /// UDP MitM relay attacks even with ephemeral self-signed Origin certificates.
    AuthHelloV3 {
        node_id: String,
        req_id: String,
        auth_token: String,
        client_nonce: [u8; 16],
    },
    AuthOkV3 {
        capabilities: Capabilities,
        server_sig: [u8; 32],
    },
}

/// Binary request header frame sent at the start of each QUIC bidirectional request stream.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TunnelRequestHead {
    pub req_id: String,
    pub method: String,
    pub uri: String,
    pub dict_updates: Vec<HeaderDictInsert>,
    pub headers: Vec<CompactHeader>,
    pub vg: TunnelVgMeta,
}

/// Binary response header frame sent back on the same QUIC bidirectional stream.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TunnelResponseHead {
    pub status: u16,
    pub headers: Vec<(String, Vec<u8>)>,
    pub ack_base: Option<[u8; 32]>,
    pub ack_blobs: Vec<[u8; 32]>,
    pub ack_chunks: Vec<[u8; 32]>,
    pub resp_dict: Option<String>,
    pub retry_reason: Option<String>,
    pub missing_indices: Vec<usize>,
}

/// Length-prefixed binary framing helper (`u32 BE length` + `postcard` payload).
pub fn encode_framed<T: Serialize>(msg: &T) -> Result<Vec<u8>, String> {
    let body = postcard::to_allocvec(msg).map_err(|e| e.to_string())?;
    let len = u32::try_from(body.len()).map_err(|_| "frame too large".to_string())?;
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

pub fn decode_payload<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> Result<T, String> {
    postcard::from_bytes(bytes).map_err(|e| e.to_string())
}

/// HTTP JSON payload for `POST /__vg/link/has-blobs` (used in `origin-link` H2 mode).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HasBlobsHttpReq {
    pub tenant_scope_hex: String,
    pub hashes_hex: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HasBlobsHttpResp {
    pub present: Vec<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dynamic_header_dict_compresses_repeated_ai_headers() {
        let mut enc = HeaderDictEncoder::new(64);
        let mut dec = HeaderDictDecoder::new();

        let headers = vec![
            (
                "authorization".to_string(),
                b"Bearer sk-ant-api03-long-secret-token-value-1234567890".to_vec(),
            ),
            (
                "user-agent".to_string(),
                b"claude-code/2.4.1 anthropic-sdk-typescript/0.55.0".to_vec(),
            ),
            ("anthropic-version".to_string(), b"2023-06-01".to_vec()),
            ("content-type".to_string(), b"application/json".to_vec()),
        ];

        // Request 1 populates dictionary; concurrent Request 1b before confirmation safely
        // re-emits idempotent updates so out-of-order QUIC streams never fail!
        let (u1, h1) = enc.encode_headers(&headers);
        assert!(!u1.is_empty());
        let (u1b, h1b) = enc.encode_headers(&headers);
        assert_eq!(u1b.len(), u1.len());
        // Stream 1b arrives BEFORE Stream 1 on Origin -> still decodes cleanly!
        let decoded1b = dec.apply_and_decode(&u1b, &h1b).unwrap();
        assert_eq!(decoded1b, headers);
        let decoded1 = dec.apply_and_decode(&u1, &h1).unwrap();
        assert_eq!(decoded1, headers);

        // After Stream 1 confirmation, Request 2 sends ZERO updates and only tiny u16 IDs!
        let ids: Vec<u16> = u1.iter().map(|u| u.id).collect();
        enc.confirm_ids(&ids);
        let (u2, h2) = enc.encode_headers(&headers);
        assert!(u2.is_empty());
        let wire2 = postcard::to_allocvec(&h2).unwrap();
        let raw_len: usize = headers.iter().map(|(k, v)| k.len() + v.len()).sum();
        assert!(
            wire2.len() * 4 < raw_len,
            "expected >4x header compaction, got {raw_len} -> {}",
            wire2.len()
        );
        let decoded2 = dec.apply_and_decode(&u2, &h2).unwrap();
        assert_eq!(decoded2, headers);
    }

    #[test]
    fn header_dict_decoder_fifo_never_wipes_live_entries_past_8192() {
        let mut enc = HeaderDictEncoder::new(256);
        let mut dec = HeaderDictDecoder::new();

        // Populate 9,000 distinct headers over a long-lived tunnel.
        let mut last_confirmed_headers = Vec::new();
        for i in 0..9_000u32 {
            let hdrs = vec![(
                "authorization".to_string(),
                format!("Bearer sk-long-lived-tenant-token-{i:08}").into_bytes(),
            )];
            let (u, h) = enc.encode_headers(&hdrs);
            let out = dec.apply_and_decode(&u, &h).unwrap();
            assert_eq!(out, hdrs);
            let ids: Vec<u16> = u.iter().map(|x| x.id).collect();
            enc.confirm_ids(&ids);
            if i == 8_900 {
                last_confirmed_headers = hdrs;
            }
        }

        // An active confirmed entry from the encoder's 256-entry window (100 entries ago)
        // must STILL decode cleanly via DynRef with zero updates!
        let (u_reuse, h_reuse) = enc.encode_headers(&last_confirmed_headers);
        assert!(u_reuse.is_empty());
        let out = dec.apply_and_decode(&u_reuse, &h_reuse).unwrap();
        assert_eq!(out, last_confirmed_headers);
    }

    #[test]
    fn control_frame_roundtrip() {
        let frame = ControlFrame::AckBlobs {
            tenant_scope: [7u8; 8],
            blob_hashes: vec![[1u8; 32], [2u8; 32]],
            chunk_hashes: vec![[3u8; 32]],
            base_hash: Some([9u8; 32]),
        };
        let encoded = encode_framed(&frame).unwrap();
        let len = u32::from_be_bytes(encoded[..4].try_into().unwrap()) as usize;
        let decoded: ControlFrame = decode_payload(&encoded[4..4 + len]).unwrap();
        match decoded {
            ControlFrame::AckBlobs {
                blob_hashes,
                chunk_hashes,
                base_hash,
                ..
            } => {
                assert_eq!(blob_hashes.len(), 2);
                assert_eq!(chunk_hashes.len(), 1);
                assert_eq!(base_hash, Some([9u8; 32]));
            }
            _ => panic!("wrong variant"),
        }
    }
}
