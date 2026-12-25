use bytes::{Bytes, BytesMut};
use memchr::{memchr, memmem};
use vg_proto::{BlobSpan, compute_sha256};

use crate::CodecError;

pub const DEFAULT_MIN_BLOB_BYTES: usize = 32 * 1024;

#[derive(Debug, Clone, Copy)]
pub struct BlobScanConfig {
    pub min_blob_bytes: usize,
    /// Minimum Shannon entropy (bits/byte) for bare (non `data:...;base64,`) Base64 runs.
    pub bare_min_entropy: f64,
    /// Minimum Shannon entropy (bits/byte) for explicit `data:...;base64,` payloads.
    pub data_uri_min_entropy: f64,
}

impl Default for BlobScanConfig {
    fn default() -> Self {
        Self {
            min_blob_bytes: DEFAULT_MIN_BLOB_BYTES,
            bare_min_entropy: 4.5,
            data_uri_min_entropy: 2.5,
        }
    }
}

/// Dispatch protocol-agnostic blob scanning based on `Content-Type`.
pub fn scan_blobs(body: &[u8], content_type: Option<&str>, cfg: BlobScanConfig) -> Vec<BlobSpan> {
    if body.len() < cfg.min_blob_bytes {
        return Vec::new();
    }
    let Some(ct) = content_type else {
        return scan_json_blobs(body, cfg);
    };
    let lower = ct.to_ascii_lowercase();
    if lower.contains("multipart/form-data") {
        if let Some(boundary) = extract_multipart_boundary(ct) {
            return scan_multipart_blobs(body, &boundary, cfg);
        }
        return Vec::new();
    }
    if lower.contains("json") || lower.is_empty() {
        return scan_json_blobs(body, cfg);
    }
    Vec::new()
}

/// Single-pass SIMD-assisted scanner for `>= min_blob_bytes` Base64 string values in JSON.
///
/// Supports:
/// - `data:<mime>;base64,<payload>` data URIs (keeps the prefix intact, strips only `<payload>`)
/// - Raw Base64 JSON strings (e.g. Anthropic `source.data`)
/// - Legacy JSON serializers that escape `/` as `\/`
pub fn scan_json_blobs(body: &[u8], cfg: BlobScanConfig) -> Vec<BlobSpan> {
    let mut out = Vec::new();
    let len = body.len();
    let mut pos = 0usize;

    while pos < len {
        let Some(rel_open) = memchr(b'"', &body[pos..]) else {
            break;
        };
        let str_start = pos + rel_open + 1;
        let Some(str_end) = find_unescaped_quote(body, str_start) else {
            break;
        };

        let raw_len = str_end - str_start;
        if raw_len >= cfg.min_blob_bytes {
            let slice = &body[str_start..str_end];
            let (payload_offset_rel, is_data_uri) = match detect_data_uri_base64_prefix(slice) {
                Some(prefix_len) => (prefix_len, true),
                None => (0, false),
            };
            let payload = &slice[payload_offset_rel..];
            if payload.len() >= cfg.min_blob_bytes
                && is_likely_base64_blob(payload, is_data_uri, cfg)
            {
                let abs_offset = str_start + payload_offset_rel;
                out.push(BlobSpan {
                    offset: abs_offset,
                    len: payload.len(),
                    sha256: compute_sha256(payload),
                });
            }
        }

        pos = str_end + 1;
    }

    out
}

/// Find the closing `"` of a JSON string starting right after the opening `"`.
/// Skips escaped quotes `\"` (counting consecutive preceding backslashes).
#[inline]
fn find_unescaped_quote(data: &[u8], start: usize) -> Option<usize> {
    let mut cursor = start;
    while cursor < data.len() {
        let rel = memchr(b'"', &data[cursor..])?;
        let idx = cursor + rel;
        let mut backslashes = 0usize;
        let mut b = idx;
        while b > start && data[b - 1] == b'\\' {
            backslashes += 1;
            b -= 1;
        }
        if backslashes.is_multiple_of(2) {
            return Some(idx);
        }
        cursor = idx + 1;
    }
    None
}

/// Detect `data:<mime>;base64,` (including JSON-escaped `\/` inside `<mime>`) in the first 128 bytes.
fn detect_data_uri_base64_prefix(slice: &[u8]) -> Option<usize> {
    if slice.len() < 13 || !slice[..5].eq_ignore_ascii_case(b"data:") {
        return None;
    }
    let head = &slice[..slice.len().min(128)];
    let comma = memchr(b',', head)?;
    if comma < 12 {
        return None;
    }
    if head[comma - 7..comma].eq_ignore_ascii_case(b";base64") {
        Some(comma + 1)
    } else {
        None
    }
}

#[inline]
fn is_base64_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'-' | b'_')
}

/// Validate Base64 syntax (including JSON `\/` escaped slash) and run anti-pollution
/// character-class & Shannon entropy heuristics.
fn is_likely_base64_blob(payload: &[u8], is_data_uri: bool, cfg: BlobScanConfig) -> bool {
    let mut freq = [0u32; 256];
    let mut i = 0usize;
    let n = payload.len();
    let mut has_upper = false;
    let mut has_lower = false;
    let mut has_digit = false;
    let mut eq_count = 0usize;
    let mut effective_chars = 0usize;

    while i < n {
        let b = payload[i];
        if b == b'\\' {
            // Only JSON-escaped forward slash `\/` is allowed inside Base64 JSON strings.
            if i + 1 < n && payload[i + 1] == b'/' && eq_count == 0 {
                freq[b'/' as usize] += 1;
                effective_chars += 1;
                i += 2;
                continue;
            }
            return false;
        }
        if b == b'=' {
            eq_count += 1;
            if eq_count > 2 {
                return false;
            }
            freq[b as usize] += 1;
            effective_chars += 1;
            i += 1;
            continue;
        }
        if eq_count > 0 {
            // Padding `=` may only appear at the end of a Base64 stream.
            return false;
        }
        if !is_base64_char(b) {
            return false;
        }
        if b.is_ascii_uppercase() {
            has_upper = true;
        } else if b.is_ascii_lowercase() {
            has_lower = true;
        } else if b.is_ascii_digit() {
            has_digit = true;
        }
        freq[b as usize] += 1;
        effective_chars += 1;
        i += 1;
    }

    if effective_chars < 64 {
        return false;
    }

    if !(is_data_uri || (has_upper && has_lower && has_digit)) {
        return false;
    }

    let total = effective_chars as f64;
    let mut entropy = 0.0f64;
    for &count in &freq {
        if count > 0 {
            let p = (count as f64) / total;
            entropy -= p * p.log2();
        }
    }

    let min_entropy = if is_data_uri {
        cfg.data_uri_min_entropy
    } else {
        cfg.bare_min_entropy
    };
    entropy >= min_entropy
}

fn extract_multipart_boundary(content_type: &str) -> Option<String> {
    for part in content_type.split(';').skip(1) {
        let trimmed = part.trim();
        if let Some((k, v)) = trimmed.split_once('=')
            && k.trim().eq_ignore_ascii_case("boundary")
        {
            let unquoted = v.trim().trim_matches('"');
            if !unquoted.is_empty() {
                return Some(unquoted.to_string());
            }
        }
    }
    None
}

/// Scan `multipart/form-data` bodies for part payloads `>= min_blob_bytes`.
pub fn scan_multipart_blobs(body: &[u8], boundary: &str, cfg: BlobScanConfig) -> Vec<BlobSpan> {
    let mut marker = Vec::with_capacity(boundary.len() + 2);
    marker.extend_from_slice(b"--");
    marker.extend_from_slice(boundary.as_bytes());

    let finder = memmem::Finder::new(&marker);
    let header_sep = memmem::Finder::new(b"\r\n\r\n");

    let mut positions: Vec<usize> = finder.find_iter(body).collect();
    if positions.len() < 2 {
        return Vec::new();
    }
    positions.dedup();

    let mut out = Vec::new();
    for pair in positions.windows(2) {
        let start_marker = pair[0];
        let next_marker = pair[1];
        let after_marker = start_marker + marker.len();
        if after_marker + 2 > next_marker {
            continue;
        }
        // Skip closing `--` marker.
        if &body[after_marker..after_marker + 2] == b"--" {
            break;
        }
        let part_slice = &body[after_marker..next_marker];
        let Some(sep_rel) = header_sep.find(part_slice) else {
            continue;
        };
        let payload_start = after_marker + sep_rel + 4;
        // Trim the single `\r\n` immediately preceding `--<boundary>`.
        let payload_end = if next_marker >= 2 && &body[next_marker - 2..next_marker] == b"\r\n" {
            next_marker - 2
        } else {
            next_marker
        };
        if payload_end > payload_start {
            let payload_len = payload_end - payload_start;
            if payload_len >= cfg.min_blob_bytes {
                let payload = &body[payload_start..payload_end];
                out.push(BlobSpan {
                    offset: payload_start,
                    len: payload_len,
                    sha256: compute_sha256(payload),
                });
            }
        }
    }
    out
}

/// Strip sorted, non-overlapping spans (expressed in original body byte coordinates).
pub fn strip_blobs(body: &[u8], spans: &[BlobSpan]) -> Result<Bytes, CodecError> {
    if spans.is_empty() {
        return Ok(Bytes::copy_from_slice(body));
    }
    let mut removed = 0usize;
    let mut prev_end = 0usize;
    for s in spans {
        let end = s
            .offset
            .checked_add(s.len)
            .ok_or_else(|| CodecError::BlobReassembly("blob span overflow".into()))?;
        if s.offset < prev_end || end > body.len() {
            return Err(CodecError::BlobReassembly(format!(
                "invalid blob span {}..{} for body len {}",
                s.offset,
                end,
                body.len()
            )));
        }
        removed += s.len;
        prev_end = end;
    }

    let mut out = BytesMut::with_capacity(body.len() - removed);
    let mut cursor = 0usize;
    for s in spans {
        if s.offset > cursor {
            out.extend_from_slice(&body[cursor..s.offset]);
        }
        cursor = s.offset + s.len;
    }
    if cursor < body.len() {
        out.extend_from_slice(&body[cursor..]);
    }
    Ok(out.freeze())
}

/// Result of partitioning scanned blobs into ACK'd (stripped) vs New (inline),
/// plus the canonical fully-stripped skeleton used for Turn-1 `BaseCache` alignment.
#[derive(Debug, Clone)]
pub struct SkeletonPlan {
    /// Blobs already confirmed on Origin (`X-VG-Blobs`), stripped from `wire_body`.
    pub stripped_spans: Vec<BlobSpan>,
    /// Newly discovered blobs (`X-VG-New-Blobs`), kept inline in `wire_body`.
    pub new_spans: Vec<BlobSpan>,
    /// Payload to feed into L2 compression (only `stripped_spans` removed).
    pub wire_body: Bytes,
    /// SHA-256 of `wire_body`.
    pub wire_sha256: [u8; 32],
    /// Canonical skeleton with BOTH `stripped_spans` and `new_spans` removed
    /// (cached into `BaseCache` on both Edge and Origin for Turn-1 -> Turn-2 alignment).
    pub canonical_skeleton: Bytes,
    /// SHA-256 of `canonical_skeleton`.
    pub canonical_skel_sha256: [u8; 32],
}

pub fn partition_and_build_skeletons(
    body: &Bytes,
    scanned: &[BlobSpan],
    mut is_acked: impl FnMut(&[u8; 32]) -> bool,
) -> Result<SkeletonPlan, CodecError> {
    let mut stripped_spans = Vec::new();
    let mut new_spans = Vec::new();
    for &span in scanned {
        if is_acked(&span.sha256) {
            stripped_spans.push(span);
        } else {
            new_spans.push(span);
        }
    }

    let wire_body = if stripped_spans.is_empty() {
        body.clone()
    } else {
        strip_blobs(body, &stripped_spans)?
    };
    let wire_sha256 = compute_sha256(&wire_body);

    let (canonical_skeleton, canonical_skel_sha256) = if new_spans.is_empty() {
        (wire_body.clone(), wire_sha256)
    } else {
        let skel = strip_blobs(body, scanned)?;
        let hash = compute_sha256(&skel);
        (skel, hash)
    };

    Ok(SkeletonPlan {
        stripped_spans,
        new_spans,
        wire_body,
        wire_sha256,
        canonical_skeleton,
        canonical_skel_sha256,
    })
}

/// Reassemble the exact original body from a skeleton and fetched blobs.
///
/// Each `BlobSpan.offset` is expressed in **original full-body coordinates**.
pub fn reassemble_body(
    skeleton: &[u8],
    blobs: &[(BlobSpan, Bytes)],
    max_output_bytes: usize,
) -> Result<Bytes, CodecError> {
    let mut total_blob_bytes = 0usize;
    let mut prev_end = 0usize;
    for (idx, (span, data)) in blobs.iter().enumerate() {
        if data.len() != span.len {
            return Err(CodecError::BlobReassembly(format!(
                "blob[{idx}] length mismatch: header {}, cache {}",
                span.len,
                data.len()
            )));
        }
        let end = span
            .offset
            .checked_add(span.len)
            .ok_or_else(|| CodecError::BlobReassembly("offset overflow".into()))?;
        if idx > 0 && span.offset < prev_end {
            return Err(CodecError::BlobReassembly(
                "unsorted or overlapping blobs".into(),
            ));
        }
        total_blob_bytes = total_blob_bytes
            .checked_add(span.len)
            .ok_or_else(|| CodecError::BlobReassembly("total length overflow".into()))?;
        prev_end = end;
    }

    let total_len = skeleton
        .len()
        .checked_add(total_blob_bytes)
        .ok_or_else(|| CodecError::BlobReassembly("output length overflow".into()))?;
    if total_len > max_output_bytes {
        return Err(CodecError::PayloadTooLarge {
            limit: max_output_bytes,
        });
    }

    let mut out = BytesMut::with_capacity(total_len);
    let mut orig_cursor = 0usize;
    let mut skel_cursor = 0usize;

    for (span, data) in blobs {
        let gap = span.offset.checked_sub(orig_cursor).ok_or_else(|| {
            CodecError::BlobReassembly("negative gap during blob reassembly".into())
        })?;
        let next_skel = skel_cursor
            .checked_add(gap)
            .ok_or_else(|| CodecError::BlobReassembly("skeleton cursor overflow".into()))?;
        if next_skel > skeleton.len() {
            return Err(CodecError::BlobReassembly(format!(
                "skeleton too short: need {next_skel}, have {}",
                skeleton.len()
            )));
        }
        out.extend_from_slice(&skeleton[skel_cursor..next_skel]);
        out.extend_from_slice(data);
        skel_cursor = next_skel;
        orig_cursor = span.offset + span.len;
    }

    if skel_cursor < skeleton.len() {
        out.extend_from_slice(&skeleton[skel_cursor..]);
    }
    if out.len() != total_len {
        return Err(CodecError::BlobReassembly(format!(
            "reassembled len {} != expected {}",
            out.len(),
            total_len
        )));
    }
    Ok(out.freeze())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pseudo_base64(len: usize, escaped_slash: bool) -> String {
        const ALPHA: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::with_capacity(len + 64);
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        while s.len() < len {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let ch = ALPHA[((state >> 32) as usize) & 63];
            if escaped_slash && ch == b'/' {
                s.push_str("\\/");
            } else {
                s.push(ch as char);
            }
        }
        s
    }

    #[test]
    fn scans_data_uri_and_escaped_slash_and_reassembles_losslessly() {
        let img1 = pseudo_base64(40_000, true);
        let img2 = pseudo_base64(36_000, false);
        let body_str = format!(
            r#"{{"model":"claude-sonnet-4","messages":[{{"role":"user","content":[{{"type":"image_url","image_url":{{"url":"data:image\/png;base64,{img1}"}}}},{{"type":"image","source":{{"type":"base64","data":"{img2}"}}}}]}}]}}"#
        );
        let body = Bytes::from(body_str);
        let spans = scan_blobs(&body, Some("application/json"), BlobScanConfig::default());
        assert_eq!(spans.len(), 2);
        assert_eq!(
            &body[spans[0].offset..spans[0].offset + spans[0].len],
            img1.as_bytes()
        );
        assert_eq!(
            &body[spans[1].offset..spans[1].offset + spans[1].len],
            img2.as_bytes()
        );

        // Turn 1: neither blob acked yet -> wire_body is full, canonical_skeleton strips both.
        let plan1 = partition_and_build_skeletons(&body, &spans, |_| false).unwrap();
        assert_eq!(plan1.stripped_spans.len(), 0);
        assert_eq!(plan1.new_spans.len(), 2);
        assert_eq!(plan1.wire_body, body);
        assert!(plan1.canonical_skeleton.len() < 300);

        // Turn 2: both blobs acked -> wire_body equals Turn-1 canonical_skeleton byte-for-byte!
        let plan2 = partition_and_build_skeletons(&body, &spans, |_| true).unwrap();
        assert_eq!(plan2.stripped_spans.len(), 2);
        assert_eq!(plan2.new_spans.len(), 0);
        assert_eq!(plan2.wire_body, plan1.canonical_skeleton);

        // Reassembly matches original byte-for-byte.
        let blob_pairs: Vec<(BlobSpan, Bytes)> = plan2
            .stripped_spans
            .iter()
            .map(|s| (*s, body.slice(s.offset..s.offset + s.len)))
            .collect();
        let rebuilt = reassemble_body(&plan2.wire_body, &blob_pairs, 10 * 1024 * 1024).unwrap();
        assert_eq!(rebuilt, body);
    }

    #[test]
    fn skips_low_entropy_bare_text() {
        let repeated = "a".repeat(40_000);
        let body = format!(r#"{{"content":"{repeated}"}}"#);
        let spans = scan_blobs(
            body.as_bytes(),
            Some("application/json"),
            BlobScanConfig::default(),
        );
        assert!(spans.is_empty());
    }

    #[test]
    fn scans_multipart_form_data() {
        let payload = vec![0xABu8; 40_000];
        let mut body = Vec::new();
        body.extend_from_slice(b"--mybound\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n");
        body.extend_from_slice(&payload);
        body.extend_from_slice(b"\r\n--mybound--\r\n");

        let spans = scan_blobs(
            &body,
            Some("multipart/form-data; boundary=\"mybound\""),
            BlobScanConfig::default(),
        );
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].len, payload.len());
        assert_eq!(spans[0].sha256, compute_sha256(&payload));
    }
}
