use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use crate::ProtoError;
use crate::headers::{X_VG_ACK_BLOBS, X_VG_MISSING_BLOBS, decode_sha256_hex, encode_sha256_hex};

/// A blob span expressed in **original full-body byte coordinates**.
///
/// Using original body coordinates for both `X-VG-Blobs` (stripped blobs) and
/// `X-VG-New-Blobs` (inline blobs) ensures a deterministic, off-by-one-free
/// reconstruction and Turn-1 canonical skeleton alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BlobSpan {
    pub offset: usize,
    pub len: usize,
    pub sha256: [u8; 32],
}

const COMPACT_THRESHOLD: usize = 4;
const COMPACT_PREFIX: &str = "b64:";
const RECORD_BYTES: usize = 4 + 4 + 32;

/// Validate that spans are non-empty, strictly ordered, and non-overlapping.
pub fn validate_spans(spans: &[BlobSpan]) -> Result<(), ProtoError> {
    let mut prev_end = 0usize;
    for (idx, span) in spans.iter().enumerate() {
        if span.len == 0 {
            return Err(ProtoError::InvalidBlobSpec(format!(
                "blob[{idx}] has zero length"
            )));
        }
        let end = span
            .offset
            .checked_add(span.len)
            .ok_or_else(|| ProtoError::InvalidBlobSpec(format!("blob[{idx}] offset overflow")))?;
        if idx > 0 && span.offset < prev_end {
            return Err(ProtoError::InvalidBlobSpec(format!(
                "blob[{idx}] overlaps or is unsorted (offset {} < prev_end {prev_end})",
                span.offset
            )));
        }
        prev_end = end;
    }
    Ok(())
}

/// Encode blob spans for `X-VG-Blobs` or `X-VG-New-Blobs`.
///
/// Uses human-readable `offset:len:sha256,...` up to 4 blobs and switches to
/// `b64:<base64url>` compact binary framing for larger lists.
pub fn encode_blob_spans(spans: &[BlobSpan]) -> Result<String, ProtoError> {
    validate_spans(spans)?;
    if spans.is_empty() {
        return Ok(String::new());
    }
    if spans.len() <= COMPACT_THRESHOLD {
        let mut out = String::with_capacity(spans.len() * 80);
        for (i, s) in spans.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            use std::fmt::Write as _;
            let _ = write!(
                out,
                "{}:{}:{}",
                s.offset,
                s.len,
                encode_sha256_hex(&s.sha256)
            );
        }
        return Ok(out);
    }

    let count = u16::try_from(spans.len())
        .map_err(|_| ProtoError::InvalidBlobSpec("too many blobs (> 65535)".into()))?;
    let mut buf = Vec::with_capacity(2 + spans.len() * RECORD_BYTES);
    buf.extend_from_slice(&count.to_be_bytes());
    for s in spans {
        let off = u32::try_from(s.offset)
            .map_err(|_| ProtoError::InvalidBlobSpec("blob offset exceeds u32".into()))?;
        let len = u32::try_from(s.len)
            .map_err(|_| ProtoError::InvalidBlobSpec("blob len exceeds u32".into()))?;
        buf.extend_from_slice(&off.to_be_bytes());
        buf.extend_from_slice(&len.to_be_bytes());
        buf.extend_from_slice(&s.sha256);
    }
    let mut out = String::with_capacity(COMPACT_PREFIX.len() + (buf.len() * 4).div_ceil(3));
    out.push_str(COMPACT_PREFIX);
    URL_SAFE_NO_PAD.encode_string(&buf, &mut out);
    Ok(out)
}

/// Decode `X-VG-Blobs` or `X-VG-New-Blobs` (both text and compact `b64:` formats).
pub fn decode_blob_spans(raw: &str) -> Result<Vec<BlobSpan>, ProtoError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    let spans = if let Some(b64) = trimmed.strip_prefix(COMPACT_PREFIX) {
        let bytes = URL_SAFE_NO_PAD
            .decode(b64)
            .map_err(|e| ProtoError::InvalidBlobSpec(format!("invalid base64url: {e}")))?;
        if bytes.len() < 2 {
            return Err(ProtoError::InvalidBlobSpec("truncated header".into()));
        }
        let count = u16::from_be_bytes([bytes[0], bytes[1]]) as usize;
        let expected_len = 2 + count * RECORD_BYTES;
        if bytes.len() != expected_len {
            return Err(ProtoError::InvalidBlobSpec(format!(
                "length mismatch: expected {expected_len}, got {}",
                bytes.len()
            )));
        }
        let mut out = Vec::with_capacity(count);
        for chunk in bytes[2..].as_chunks::<RECORD_BYTES>().0 {
            let offset = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as usize;
            let len = u32::from_be_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]) as usize;
            let mut sha256 = [0u8; 32];
            sha256.copy_from_slice(&chunk[8..40]);
            out.push(BlobSpan {
                offset,
                len,
                sha256,
            });
        }
        out
    } else {
        let mut out = Vec::new();
        for item in trimmed.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let mut parts = item.splitn(3, ':');
            let off_s = parts
                .next()
                .ok_or_else(|| ProtoError::InvalidBlobSpec("missing offset".into()))?;
            let len_s = parts
                .next()
                .ok_or_else(|| ProtoError::InvalidBlobSpec("missing len".into()))?;
            let sha_s = parts
                .next()
                .ok_or_else(|| ProtoError::InvalidBlobSpec("missing sha256".into()))?;
            let offset = off_s
                .parse::<usize>()
                .map_err(|_| ProtoError::InvalidBlobSpec(format!("bad offset: {off_s}")))?;
            let len = len_s
                .parse::<usize>()
                .map_err(|_| ProtoError::InvalidBlobSpec(format!("bad len: {len_s}")))?;
            let sha256 =
                decode_sha256_hex(sha_s).map_err(|e| ProtoError::InvalidBlobSpec(e.to_string()))?;
            out.push(BlobSpan {
                offset,
                len,
                sha256,
            });
        }
        out
    };

    validate_spans(&spans)?;
    Ok(spans)
}

pub fn encode_missing_blobs(indices: &[usize]) -> String {
    indices
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

pub fn decode_missing_blobs(raw: &str) -> Result<Vec<usize>, ProtoError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    trimmed
        .split(',')
        .map(|s| {
            s.trim()
                .parse::<usize>()
                .map_err(|_| ProtoError::InvalidHeader {
                    name: X_VG_MISSING_BLOBS,
                    reason: format!("invalid index: {s}"),
                })
        })
        .collect()
}

pub fn encode_ack_blobs(hashes: &[[u8; 32]]) -> String {
    hashes
        .iter()
        .map(encode_sha256_hex)
        .collect::<Vec<_>>()
        .join(",")
}

pub fn decode_ack_blobs(raw: &str) -> Result<Vec<[u8; 32]>, ProtoError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    trimmed
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            decode_sha256_hex(s).map_err(|e| ProtoError::InvalidHeader {
                name: X_VG_ACK_BLOBS,
                reason: e.to_string(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_span(offset: usize, len: usize, seed: u8) -> BlobSpan {
        BlobSpan {
            offset,
            len,
            sha256: [seed; 32],
        }
    }

    #[test]
    fn text_and_compact_roundtrip() {
        let small = vec![mk_span(10, 100, 1), mk_span(150, 200, 2)];
        let enc_small = encode_blob_spans(&small).unwrap();
        assert!(!enc_small.starts_with("b64:"));
        assert_eq!(decode_blob_spans(&enc_small).unwrap(), small);

        let large: Vec<BlobSpan> = (0..8)
            .map(|i| mk_span(i * 500 + 10, 400, i as u8))
            .collect();
        let enc_large = encode_blob_spans(&large).unwrap();
        assert!(enc_large.starts_with("b64:"));
        assert_eq!(decode_blob_spans(&enc_large).unwrap(), large);
    }

    #[test]
    fn rejects_overlapping_spans() {
        let bad = vec![mk_span(10, 100, 1), mk_span(50, 100, 2)];
        assert!(encode_blob_spans(&bad).is_err());
    }
}
