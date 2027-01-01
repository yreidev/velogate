import { describe, expect, it } from 'vitest';
import type { LiveTraceSample } from '../../../lib/api';
import {
  buildTracesCsv,
  describeReturnMode,
  describeUpMode,
  formatDuration,
  mergeTraceBatch,
  QUICK_PILLS,
  sanitizeCsvCell,
} from '../types';

function makeSample(overrides: Partial<LiveTraceSample> = {}): LiveTraceSample {
  return {
    req_id: '01JTEST',
    node_id: 'node_1',
    ts_ms: 1_798_200_000_000,
    method: 'POST',
    path: '/v1/messages',
    status: 200,
    mode: 'x-vg-skel+delta+zstd',
    return_encoding: 'zstd(sse-v1)->gzip',
    raw_up_bytes: 1_000_000,
    blob_saved_bytes: 500_000,
    wire_up_bytes: 2_000,
    raw_down_bytes: 40_000,
    wire_down_bytes: 5_000,
    client_out_bytes: 7_000,
    retry_409: false,
    retry_reason: null,
    key_fp: 'k:abcdef12',
    ua: 'claude-code/2.0',
    conn_card: {
      transport: 'quic',
      scope: 'conn_shared',
      connection_reused: true,
      tcp_out_bytes: 2400,
      tcp_in_bytes: 5400,
      segs_out: 3,
      segs_in: 6,
      data_segs_out: 3,
      pure_ack_est: 0,
      retrans_segs: 0,
      l3_out_est: 2484,
      origin_link_up_bytes: 2000,
      rtt_us: 62_000,
    },
    timings: {
      read_body_ms: 1.2,
      blob_scan_ms: 0.8,
      compress_ms: 2.1,
      origin_ttfb_ms: 420,
      return_stream_ms: 850,
      total_ms: 1280,
    },
    ...overrides,
  };
}

describe('LiveInspector helpers', () => {
  it('formats durations cleanly across ms and seconds', () => {
    expect(formatDuration(0)).toBe('0 ms');
    expect(formatDuration(3.456)).toBe('3.46 ms');
    expect(formatDuration(420.4)).toBe('420 ms');
    expect(formatDuration(3450)).toBe('3.45 s');
  });

  it('matches quick filter pills accurately', () => {
    const happy = makeSample();
    const matchById = (id: string, s: LiveTraceSample) =>
      QUICK_PILLS.find((p) => p.id === id)?.match(s);

    expect(matchById('delta', happy)).toBe(true);
    expect(matchById('blob', happy)).toBe(true);
    expect(matchById('transcode', happy)).toBe(true);
    expect(matchById('failed', happy)).toBe(false);
    expect(matchById('slow', happy)).toBe(false);
    expect(matchById('retrans', happy)).toBe(false);

    const errSlow = makeSample({
      status: 502,
      retry_409: true,
      timings: { ...happy.timings, total_ms: 4500 },
      conn_card: { ...happy.conn_card, retrans_segs: 3 },
    });
    expect(matchById('failed', errSlow)).toBe(true);
    expect(matchById('retry409', errSlow)).toBe(true);
    expect(matchById('slow', errSlow)).toBe(true);
    expect(matchById('retrans', errSlow)).toBe(true);
  });

  it('describes outbound and return modes cleanly in zh and en', () => {
    const s = makeSample();
    expect(describeUpMode(s)).toContain('Prefix Delta');
    expect(describeUpMode(s, 'en')).toContain('Matched multi-turn Zstd Prefix Delta');
    expect(describeUpMode(makeSample({ mode: 'x-vg-cdc+zstd' }))).toContain('FastCDC');
    expect(describeUpMode(makeSample({ mode: 'x-vg-cdc+zstd' }), 'en')).toContain('FastCDC');
    expect(describeReturnMode('zstd(sse-v1)->gzip')).toContain('Z_SYNC_FLUSH');
    expect(describeReturnMode('zstd(sse-v1)->gzip', 'en')).toContain('Bidirectional billing mode');
    expect(describeReturnMode('zstd(sse-v1)->raw')).toContain('明文');
    expect(describeReturnMode('zstd(sse-v1)->raw', 'en')).toContain('plaintext');
  });

  it('neutralizes CSV formula injection while keeping numeric fields intact', () => {
    expect(sanitizeCsvCell('=CMD|" /C calc"!A0')).toBe('"\'=CMD|"" /C calc""!A0"');
    expect(sanitizeCsvCell('+SUM(A1:A2)')).toBe('"\'+SUM(A1:A2)"');
    expect(sanitizeCsvCell('-2+3')).toBe('"\'-2+3"');
    expect(sanitizeCsvCell('@HYPERLINK("http://evil")')).toBe('"\'@HYPERLINK(""http://evil"")"');
    expect(sanitizeCsvCell(-42)).toBe('"-42"');
    expect(sanitizeCsvCell('/v1/messages')).toBe('"/v1/messages"');

    const csv = buildTracesCsv([
      makeSample({ ua: '=HYPERLINK("https://evil.example")', path: '/v1/messages' }),
    ]);
    expect(csv).toContain('"\'=HYPERLINK(""https://evil.example"")"');
  });

  it('merges batches in O(N+M) deduplicating req_id and preserving newest timestamps', () => {
    const oldestFirst = Array.from({ length: 10 }, (_, idx) =>
      makeSample({ req_id: `req-${idx}`, ts_ms: 1000 + idx * 100 }),
    );
    const merged = mergeTraceBatch([], oldestFirst, 5);
    expect(merged).toHaveLength(5);
    expect(merged.map((s) => s.req_id)).toEqual(['req-9', 'req-8', 'req-7', 'req-6', 'req-5']);

    // Deduplicates existing req_id and keeps newest on subsequent update
    const next = mergeTraceBatch(
      merged,
      [
        makeSample({ req_id: 'req-9', ts_ms: 1900, status: 502 }),
        makeSample({ req_id: 'req-10', ts_ms: 2000 }),
      ],
      5,
    );
    expect(next.map((s) => s.req_id)).toEqual(['req-10', 'req-9', 'req-8', 'req-7', 'req-6']);
    expect(next[1].status).toBe(502);
  });
});
