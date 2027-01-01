import { formatBytes, formatRatio, type LiveTraceSample } from '../../lib/api';
import type { Locale } from '../../lib/i18n';

export type QuickPillId =
  'failed' | 'retry409' | 'slow' | 'delta' | 'cdc' | 'blob' | 'transcode' | 'retrans';

export type SortKey = 'newest' | 'slowest' | 'largest' | 'ratio';
export type DrawerTab = 'overview' | 'chain' | 'perf';

export interface FieldFilters {
  path?: string;
  mode?: string;
  return_encoding?: string;
  key_fp?: string;
  ua?: string;
  transport?: string;
}

export const QUICK_PILLS: Array<{
  id: QuickPillId;
  label: string;
  labelEn: string;
  match: (s: LiveTraceSample) => boolean;
}> = [
  { id: 'failed', label: '失败请求', labelEn: 'HTTP >= 400', match: (s) => s.status >= 400 },
  {
    id: 'retry409',
    label: '缓存补传',
    labelEn: 'Auto-Recovered',
    match: (s) => s.retry_409,
  },
  {
    id: 'slow',
    label: '慢请求 (>3s)',
    labelEn: 'Slow (>3s)',
    match: (s) => s.timings.total_ms >= 3000,
  },
  {
    id: 'delta',
    label: '增量命中',
    labelEn: 'Delta Hit',
    match: (s) => s.mode.includes('delta'),
  },
  { id: 'cdc', label: '分块去重', labelEn: 'Chunk Dedup', match: (s) => s.mode.includes('cdc') },
  { id: 'blob', label: '附件去重', labelEn: 'Asset Dedup', match: (s) => s.blob_saved_bytes > 0 },
  {
    id: 'transcode',
    label: '下行转码',
    labelEn: 'Downstream Transcode',
    match: (s) => s.return_encoding.includes('->'),
  },
  {
    id: 'retrans',
    label: '网络重传',
    labelEn: 'Retransmits',
    match: (s) => s.conn_card.retrans_segs > 0,
  },
];

export const ALL_COLUMNS = [
  { id: 'time', label: '时间', labelEn: 'Time' },
  { id: 'status', label: '状态', labelEn: 'Status' },
  { id: 'path', label: '接口与压缩', labelEn: 'Endpoint & Mode' },
  { id: 'client', label: '客户端 / 凭证', labelEn: 'Client / Key' },
  { id: 'up', label: '上行流量', labelEn: 'Upload' },
  { id: 'down', label: '下行流量', labelEn: 'Download' },
  { id: 'perf', label: '响应耗时', labelEn: 'Latency' },
  { id: 'transport', label: '传输协议', labelEn: 'Transport' },
] as const;

export type ColumnId = (typeof ALL_COLUMNS)[number]['id'];

export const FIELD_FILTER_LABELS: Record<keyof FieldFilters, string> = {
  path: '接口路径',
  mode: '上行压缩',
  return_encoding: '下行压缩',
  key_fp: '凭证指纹',
  ua: '客户端',
  transport: '传输协议',
};

export const FIELD_FILTER_LABELS_EN: Record<keyof FieldFilters, string> = {
  path: 'Endpoint',
  mode: 'Upload Mode',
  return_encoding: 'Download Compression',
  key_fp: 'Key',
  ua: 'Client',
  transport: 'Transport',
};

export function formatDuration(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return '0 ms';
  if (ms >= 1000) return `${(ms / 1000).toFixed(2)} s`;
  return `${ms < 10 ? ms.toFixed(2) : ms.toFixed(0)} ms`;
}

export function describeUpMode(s: LiveTraceSample, lang: Locale = 'zh'): string {
  if (s.mode.includes('delta')) {
    return lang === 'en'
      ? `Matched multi-turn Zstd Prefix Delta: upload ${formatBytes(s.raw_up_bytes)} compressed to ${formatBytes(
          s.wire_up_bytes,
        )} (${formatRatio(s.raw_up_bytes, s.wire_up_bytes)}).`
      : `命中历史增量压缩（Zstd Prefix Delta），上行 ${formatBytes(
          s.raw_up_bytes,
        )} 压缩至 ${formatBytes(s.wire_up_bytes)}（${formatRatio(s.raw_up_bytes, s.wire_up_bytes)}）`;
  }
  if (s.mode.includes('cdc')) {
    return lang === 'en'
      ? `Triggered FastCDC content-defined chunk deduplication (shared system prompts / >4 MiB context / mid-prompt edits), compressed to ${formatBytes(
          s.wire_up_bytes,
        )}.`
      : `触发智能分块去重（FastCDC，适用于共享系统提示词、超 4 MiB 长上下文或中段改写），压缩至 ${formatBytes(
          s.wire_up_bytes,
        )}`;
  }
  if (s.mode.includes('zstd')) {
    return lang === 'en'
      ? `First-turn or full-payload Zstd compression stored as a dual-end baseline, compressed to ${formatBytes(
          s.wire_up_bytes,
        )}.`
      : `首轮或整包 Zstd 压缩并写入双端缓存基准，压缩至 ${formatBytes(s.wire_up_bytes)}`;
  }
  if (s.mode === 'passthrough') {
    return lang === 'en'
      ? 'Payload below compression threshold or read-only request; forwarded on zero-overhead passthrough.'
      : '请求体小于压缩阈值或为只读请求，走零开销直通路径';
  }
  return lang === 'en' ? `Compression mode: ${s.mode}` : `压缩模式：${s.mode}`;
}

export function describeReturnMode(enc: string, lang: Locale = 'zh'): string {
  if (enc.includes('zstd') && enc.includes('->gzip')) {
    return lang === 'en'
      ? 'Bidirectional billing mode: Origin compresses with static sse-v1 zstd dict to save inbound traffic; Edge streams gzip (Z_SYNC_FLUSH) to save outbound traffic.'
      : '双向计费模式：源站用静态字典 zstd(sse-v1) 压缩省节点入站，边缘节点实时转码 gzip (Z_SYNC_FLUSH) 省出站流量';
  }
  if (enc.includes('zstd') && enc.includes('->raw')) {
    return lang === 'en'
      ? 'Bidirectional billing mode: Origin compresses downstream with zstd(sse-v1) to save inbound traffic; Edge decompresses to plaintext for standard clients.'
      : '双向计费模式：源站用 zstd(sse-v1) 压缩省节点入站，边缘节点实时解压为明文兼容普通客户端';
  }
  if (enc === 'gzip' || enc === 'br' || enc === 'zstd') {
    return lang === 'en'
      ? `Passthrough streaming ${enc} downstream compression; raw plaintext bytes accounted accurately.`
      : `下行直通 ${enc} 流式压缩，客户端原生支持并已精确统计压缩前原始体积`;
  }
  return lang === 'en' ? `Downstream passed through (${enc}).` : `下行原样透传（${enc}）`;
}

/**
 * Escape a CSV cell value and neutralize spreadsheet formula injection (OWASP CSV Injection):
 * any string starting with `=`, `+`, `-`, `@`, `\t`, or `\r` is prefixed with a single quote `'`.
 */
export function sanitizeCsvCell(v: string | number | boolean): string {
  let s = String(v);
  if (typeof v === 'string' && /^[=+\-@\t\r]/.test(s)) {
    s = `'${s}`;
  }
  return `"${s.replace(/"/g, '""')}"`;
}

/**
 * Merge a batch of incoming LiveTrace samples in O(N + M) using a Map, deduplicating by `req_id`
 * and always keeping the newest `maxStored` entries sorted by `ts_ms DESC`.
 */
export function mergeTraceBatch(
  prev: LiveTraceSample[],
  incoming: LiveTraceSample[],
  maxStored: number,
): LiveTraceSample[] {
  if (incoming.length === 0) return prev;
  const byId = new Map<string, LiveTraceSample>();
  for (const s of prev) {
    byId.set(s.req_id, s);
  }
  for (const s of incoming) {
    byId.set(s.req_id, s);
  }
  const merged = Array.from(byId.values());
  merged.sort((a, b) => b.ts_ms - a.ts_ms);
  return merged.length > maxStored ? merged.slice(0, maxStored) : merged;
}

export function buildTracesCsv(filtered: LiveTraceSample[]): string {
  const header = [
    'ts_iso',
    'req_id',
    'status',
    'method',
    'path',
    'mode',
    'return_encoding',
    'raw_up_bytes',
    'wire_up_bytes',
    'blob_saved_bytes',
    'raw_down_bytes',
    'wire_down_bytes',
    'client_out_bytes',
    'transport',
    'l3_out_est',
    'retrans_segs',
    'rtt_ms',
    'ttfb_ms',
    'total_ms',
    'retry_409',
    'key_fp',
    'ua',
  ].join(',');
  const rows = filtered.map((s) =>
    [
      new Date(s.ts_ms).toISOString(),
      s.req_id,
      s.status,
      s.method,
      s.path,
      s.mode,
      s.return_encoding,
      s.raw_up_bytes,
      s.wire_up_bytes,
      s.blob_saved_bytes,
      s.raw_down_bytes,
      s.wire_down_bytes,
      s.client_out_bytes || s.wire_down_bytes,
      s.conn_card.transport || 'tcp',
      s.conn_card.l3_out_est,
      s.conn_card.retrans_segs,
      (s.conn_card.rtt_us / 1000).toFixed(2),
      s.timings.origin_ttfb_ms.toFixed(2),
      s.timings.total_ms.toFixed(2),
      s.retry_409,
      s.key_fp,
      s.ua,
    ]
      .map(sanitizeCsvCell)
      .join(','),
  );
  return [header, ...rows].join('\n');
}

export function exportTracesFile(filtered: LiveTraceSample[], format: 'json' | 'csv'): void {
  if (filtered.length === 0) return;
  let content = '';
  let mime = 'application/json;charset=utf-8';
  if (format === 'json') {
    content = JSON.stringify(filtered, null, 2);
  } else {
    mime = 'text/csv;charset=utf-8';
    content = buildTracesCsv(filtered);
  }
  const blob = new Blob([content], { type: mime });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = `velogate-traces-${Date.now()}.${format}`;
  a.click();
  URL.revokeObjectURL(url);
}
