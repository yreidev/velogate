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
  { id: 'failed', label: '非 200 失败', labelEn: 'HTTP >= 400', match: (s) => s.status >= 400 },
  { id: 'retry409', label: '409 自愈', labelEn: '409 Recovered', match: (s) => s.retry_409 },
  {
    id: 'slow',
    label: '慢请求 (>3s)',
    labelEn: 'Slow (>3s)',
    match: (s) => s.timings.total_ms >= 3000,
  },
  {
    id: 'delta',
    label: 'Delta 命中',
    labelEn: 'Delta Hit',
    match: (s) => s.mode.includes('delta'),
  },
  { id: 'cdc', label: 'FastCDC', labelEn: 'FastCDC', match: (s) => s.mode.includes('cdc') },
  { id: 'blob', label: '抠图命中', labelEn: 'Blob Dedup', match: (s) => s.blob_saved_bytes > 0 },
  {
    id: 'transcode',
    label: '回程转码',
    labelEn: 'Return Transcode',
    match: (s) => s.return_encoding.includes('->'),
  },
  {
    id: 'retrans',
    label: '有丢包重传',
    labelEn: 'Retransmits',
    match: (s) => s.conn_card.retrans_segs > 0,
  },
];

export const ALL_COLUMNS = [
  { id: 'time', label: '时间', labelEn: 'Time' },
  { id: 'status', label: '状态', labelEn: 'Status' },
  { id: 'path', label: '路径与模式', labelEn: 'Path & Mode' },
  { id: 'client', label: '客户端 / Key', labelEn: 'Client / Key' },
  { id: 'up', label: '去程流量', labelEn: 'Outbound' },
  { id: 'down', label: '回程流量', labelEn: 'Return' },
  { id: 'perf', label: '性能', labelEn: 'Latency' },
  { id: 'transport', label: '传输链路', labelEn: 'Transport' },
] as const;

export type ColumnId = (typeof ALL_COLUMNS)[number]['id'];

export const FIELD_FILTER_LABELS: Record<keyof FieldFilters, string> = {
  path: '路径',
  mode: '去程模式',
  return_encoding: '回程编码',
  key_fp: 'Key',
  ua: 'UA',
  transport: '传输',
};

export const FIELD_FILTER_LABELS_EN: Record<keyof FieldFilters, string> = {
  path: 'Path',
  mode: 'Outbound Mode',
  return_encoding: 'Return Encoding',
  key_fp: 'Key',
  ua: 'UA',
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
      ? `Matched multi-base Zstd Prefix Delta: ${formatBytes(s.raw_up_bytes)} compressed to ${formatBytes(
          s.wire_up_bytes,
        )} (${formatRatio(s.raw_up_bytes, s.wire_up_bytes)}).`
      : `命中多基准 Zstd Prefix Delta，去程 ${formatBytes(
          s.raw_up_bytes,
        )} 压缩至 ${formatBytes(s.wire_up_bytes)}（${formatRatio(s.raw_up_bytes, s.wire_up_bytes)}）`;
  }
  if (s.mode.includes('cdc')) {
    return lang === 'en'
      ? `Triggered FastCDC hybrid content-defined chunking (cold-start shared prompt / >4 MiB window / mid-prompt edits), compressed to ${formatBytes(
          s.wire_up_bytes,
        )}.`
      : `触发 FastCDC 内容寻址分块混合引擎（冷启动共享提示词 / 超 4M 窗口 / 中段编辑），压缩至 ${formatBytes(
          s.wire_up_bytes,
        )}`;
  }
  if (s.mode.includes('zstd')) {
    return lang === 'en'
      ? `First-turn or full-payload Zstd compression persisted as a dual-end base, compressed to ${formatBytes(
          s.wire_up_bytes,
        )}.`
      : `首轮或整包 Zstd 压缩并写入双端缓存基准，压缩至 ${formatBytes(s.wire_up_bytes)}`;
  }
  if (s.mode === 'passthrough') {
    return lang === 'en'
      ? 'Payload below compression threshold or non-mutating method; forwarded on zero-overhead passthrough.'
      : '请求体小于压缩阈值或非写方法，走零开销直通路径';
  }
  return lang === 'en' ? `Encoding mode: ${s.mode}` : `编码模式：${s.mode}`;
}

export function describeReturnMode(enc: string, lang: Locale = 'zh'): string {
  if (enc.includes('zstd') && enc.includes('->gzip')) {
    return lang === 'en'
      ? 'Bidirectional mode: Origin compresses with static sse-v1 zstd dict to save return IN; Edge streams gzip (Z_SYNC_FLUSH) to save return OUT.'
      : '双向计费模式：Origin 用静态字典 zstd(sse-v1) 省回程 IN，Edge 实时流式转码 gzip (Z_SYNC_FLUSH) 省回程 OUT';
  }
  if (enc.includes('zstd') && enc.includes('->raw')) {
    return lang === 'en'
      ? 'Bidirectional mode: Origin compresses return stream with zstd(sse-v1) to save IN; Edge decompresses to plaintext for non-whitelisted clients.'
      : '双向计费模式：Origin 用 zstd(sse-v1) 压缩回程省 IN，Edge 实时解压为明文兼容未加白名单客户端';
  }
  if (enc === 'gzip' || enc === 'br' || enc === 'zstd') {
    return lang === 'en'
      ? `Passthrough streaming ${enc} return compression; plaintext bytes accounted via Trailer/RespStats.`
      : `回程直通 ${enc} 流式压缩，客户端原生支持并已通过 Trailer/RespStats 精确核算压缩前明文字节`;
  }
  return lang === 'en' ? `Return stream passed through (${enc}).` : `回程原样透传（${enc}）`;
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
