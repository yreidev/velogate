import { Button, Chip } from '@heroui/react';
import { Check, Copy, Filter, GitBranch, Timer, Wifi, X } from 'lucide-react';
import { Segment } from '../../components/ui';
import { type LiveTraceSample, formatBytes, formatRatio, formatSavedPct } from '../../lib/api';
import { useI18n } from '../../lib/i18n';
import {
  type DrawerTab,
  type FieldFilters,
  describeReturnMode,
  describeUpMode,
  formatDuration,
} from './types';

interface TraceDrawerProps {
  sample: LiveTraceSample;
  tab: DrawerTab;
  copiedKey: string | null;
  onTabChange: (tab: DrawerTab) => void;
  onClose: () => void;
  onCopy: (key: string, value: string) => void;
  onFilterField: (key: keyof FieldFilters, value: string) => void;
}

export function TraceDrawer({
  sample: s,
  tab,
  copiedKey,
  onTabChange,
  onClose,
  onCopy,
  onFilterField,
}: TraceDrawerProps) {
  const { lang, bi } = useI18n();
  const rawTotal = s.raw_up_bytes + s.raw_down_bytes;
  const wireTotal = s.wire_up_bytes + s.wire_down_bytes;
  const savedTotal = Math.max(0, rawTotal - wireTotal);
  const clientOut = s.client_out_bytes || s.wire_down_bytes;
  const isQuic = s.conn_card.transport === 'quic';
  const t = s.timings;
  const overheadMs = Math.max(
    0,
    t.total_ms -
      (t.read_body_ms + t.blob_scan_ms + t.compress_ms + t.origin_ttfb_ms + t.return_stream_ms),
  );
  const compressPipelineMs = t.read_body_ms + t.blob_scan_ms + t.compress_ms;
  const stages = [
    {
      label: bi('1. 读取请求体 (L0)', '1. Read Request Body (L0)'),
      ms: t.read_body_ms,
      color: 'var(--chart-1)',
    },
    {
      label: bi('2. Blob 扫描抠图 (L1)', '2. Blob Scan & Strip (L1)'),
      ms: t.blob_scan_ms,
      color: 'var(--chart-4)',
    },
    {
      label: bi('3. 去程差分压缩 (L2)', '3. Outbound Delta / CDC (L2)'),
      ms: t.compress_ms,
      color: 'var(--chart-2)',
    },
    {
      label: bi('4. 协议封包与调度', '4. Framing & Dispatch'),
      ms: overheadMs,
      color: 'var(--muted)',
    },
    {
      label: bi('5. 回源 TTFB (含验真)', '5. Origin TTFB (incl. SHA-256)'),
      ms: t.origin_ttfb_ms,
      color: 'var(--chart-3)',
    },
    {
      label: bi('6. 回程流式吐字', '6. Return Streaming'),
      ms: t.return_stream_ms,
      color: 'var(--chart-5)',
    },
  ];

  return (
    <div className="fixed inset-0 z-50 flex justify-end bg-black/50 backdrop-blur-[1px]">
      <button
        aria-label={bi('关闭抽屉', 'Close drawer')}
        className="flex-1 cursor-default"
        type="button"
        onClick={onClose}
      />
      <aside
        aria-label={bi('请求详情抽屉', 'Request inspector drawer')}
        className="flex h-full w-full max-w-2xl flex-col border-l border-border bg-background shadow-2xl"
      >
        {/* Drawer Header */}
        <div className="flex items-start justify-between gap-3 border-b border-border px-5 py-4">
          <div className="min-w-0 space-y-1">
            <div className="flex flex-wrap items-center gap-2">
              <Chip
                color={s.status >= 500 ? 'danger' : s.status >= 400 ? 'warning' : 'success'}
                size="sm"
                variant="soft"
              >
                {s.status}
              </Chip>
              <span className="truncate font-mono text-sm font-semibold text-foreground">
                {s.method} {s.path}
              </span>
              {s.retry_409 ? (
                <Chip color="warning" size="sm" variant="soft">
                  {bi('409 自愈', '409 Recovered')} ({s.retry_reason || 'recovered'})
                </Chip>
              ) : null}
            </div>
            <div className="flex flex-wrap items-center gap-2 font-mono text-[11px] text-muted">
              <span>
                {new Date(s.ts_ms).toLocaleString(lang === 'en' ? 'en-US' : 'zh-CN', {
                  hour12: false,
                })}
              </span>
              <span>·</span>
              <span>req: {s.req_id}</span>
              <button
                className="inline-flex items-center gap-1 rounded px-1 py-0.5 text-muted hover:bg-surface-secondary hover:text-foreground"
                type="button"
                onClick={() => onCopy('req_id', s.req_id)}
              >
                {copiedKey === 'req_id' ? (
                  <Check className="size-3 text-success" />
                ) : (
                  <Copy className="size-3" />
                )}
                {bi('复制', 'Copy')}
              </button>
            </div>
          </div>
          <Button
            isIconOnly
            aria-label={bi('关闭详情抽屉', 'Close detail drawer')}
            size="sm"
            variant="ghost"
            onPress={onClose}
          >
            <X className="size-4" />
          </Button>
        </div>

        {/* Top 3 Hero Summary Tiles + 3-Tab Switcher */}
        <div className="flex flex-1 flex-col overflow-hidden">
          <div className="space-y-3 border-b border-border bg-surface-secondary/20 px-5 py-3.5">
            <div className="grid grid-cols-3 gap-2.5 tabular-nums">
              <div className="rounded-xl border border-border/70 bg-surface px-3 py-2">
                <div className="text-[11px] text-muted">{bi('本次总省流量', 'Total Saved')}</div>
                <div className="mt-0.5 text-base font-semibold text-success">
                  {formatBytes(savedTotal)}
                </div>
                <div className="text-[11px] text-muted">
                  {bi('省', 'Saved')} {formatSavedPct(rawTotal, wireTotal)}
                </div>
              </div>
              <div className="rounded-xl border border-border/70 bg-surface px-3 py-2">
                <div className="text-[11px] text-muted">{bi('去程压缩比', 'Outbound Ratio')}</div>
                <div className="mt-0.5 text-base font-semibold text-foreground">
                  {formatRatio(s.raw_up_bytes, s.wire_up_bytes)}
                </div>
                <div className="text-[11px] text-muted">
                  {formatBytes(s.raw_up_bytes)} → {formatBytes(s.wire_up_bytes)}
                </div>
              </div>
              <div className="rounded-xl border border-border/70 bg-surface px-3 py-2">
                <div className="text-[11px] text-muted">
                  {bi('端到端总耗时', 'End-to-End Latency')}
                </div>
                <div className="mt-0.5 text-base font-semibold text-foreground">
                  {formatDuration(t.total_ms)}
                </div>
                <div className="text-[11px] text-muted">
                  TTFB {formatDuration(t.origin_ttfb_ms)}
                </div>
              </div>
            </div>

            <Segment
              aria-label={bi('请求详情标签', 'Request detail tabs')}
              selectedKey={tab}
              size="sm"
              onSelectionChange={(k) => onTabChange(String(k) as DrawerTab)}
            >
              <Segment.Item id="overview">
                {bi('概览与 4 段计费', 'Overview & 4-Leg Billing')}
              </Segment.Item>
              <Segment.Item id="chain">
                <span className="inline-flex items-center gap-1">
                  <GitBranch className="size-3" />
                  {bi('压缩与传输链', 'Pipeline & Link')}
                </span>
              </Segment.Item>
              <Segment.Item id="perf">
                <span className="inline-flex items-center gap-1">
                  <Timer className="size-3" />
                  {bi('性能瀑布', 'Waterfall')}
                </span>
              </Segment.Item>
            </Segment>
          </div>

          {/* Drawer Scrollable Tab Body */}
          <div className="flex-1 space-y-4 overflow-y-auto px-5 py-4">
            {tab === 'overview' ? (
              <>
                <div className="rounded-2xl border border-border/80 bg-surface p-3.5">
                  <div className="mb-2 text-xs font-semibold text-foreground">
                    {bi(
                      '请求元信息（点击漏斗图标即刻按该字段精筛）',
                      'Request Metadata (click funnel icon to filter by field)',
                    )}
                  </div>
                  <div className="divide-y divide-border/50 text-xs">
                    <FilterableMetaRow
                      copied={copiedKey === 'path'}
                      label={bi('方法与路径', 'Method & Path')}
                      value={`${s.method} ${s.path}`}
                      onCopy={() => onCopy('path', `${s.method} ${s.path}`)}
                      onFilter={() => onFilterField('path', s.path)}
                    />
                    <FilterableMetaRow
                      copied={copiedKey === 'mode'}
                      label={bi('去程编码模式', 'Outbound Encoding')}
                      value={s.mode}
                      onCopy={() => onCopy('mode', s.mode)}
                      onFilter={() => onFilterField('mode', s.mode)}
                    />
                    <FilterableMetaRow
                      copied={copiedKey === 'ret'}
                      label={bi('回程编码策略', 'Return Strategy')}
                      value={s.return_encoding}
                      onCopy={() => onCopy('ret', s.return_encoding)}
                      onFilter={() => onFilterField('return_encoding', s.return_encoding)}
                    />
                    <FilterableMetaRow
                      copied={copiedKey === 'key'}
                      label={bi('脱敏 Key 指纹', 'Key Fingerprint')}
                      value={s.key_fp}
                      onCopy={() => onCopy('key', s.key_fp)}
                      onFilter={() => onFilterField('key_fp', s.key_fp)}
                    />
                    <FilterableMetaRow
                      copied={copiedKey === 'ua'}
                      label={bi('客户端 User-Agent', 'Client User-Agent')}
                      value={s.ua}
                      onCopy={() => onCopy('ua', s.ua)}
                      onFilter={() => onFilterField('ua', s.ua)}
                    />
                    <FilterableMetaRow
                      copied={copiedKey === 'trans'}
                      label={bi('回源传输后端', 'Origin Transport')}
                      value={isQuic ? 'QUIC origin-link (quinn)' : 'TCP / HTTP (TCP_INFO)'}
                      onCopy={() => onCopy('trans', s.conn_card.transport || 'tcp')}
                      onFilter={() => onFilterField('transport', s.conn_card.transport || 'tcp')}
                    />
                  </div>
                </div>

                <div className="rounded-2xl border border-border/80 bg-surface p-3.5">
                  <div className="mb-2.5 text-xs font-semibold text-foreground">
                    {bi('4 段双向计费逐字节拆解', '4-Leg Bidirectional Byte Accounting')}
                  </div>
                  <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 tabular-nums">
                    <MetricTile
                      label={bi('1. 客端 → Edge 入站 (明文)', '1. Client → Edge IN (Raw)')}
                      value={formatBytes(s.raw_up_bytes)}
                    />
                    <MetricTile
                      label={bi('2. Edge → Origin 去程出站', '2. Edge → Origin Outbound')}
                      value={`${formatBytes(s.wire_up_bytes)} (${formatRatio(
                        s.raw_up_bytes,
                        s.wire_up_bytes,
                      )} · ${bi('抠图省', 'Blobs')} ${formatBytes(s.blob_saved_bytes)})`}
                    />
                    <MetricTile
                      label={bi('3. Origin → Edge 回源入站', '3. Origin → Edge Return IN')}
                      value={`${formatBytes(s.wire_down_bytes)} / ${bi('明文', 'Raw')} ${formatBytes(
                        s.raw_down_bytes,
                      )}`}
                    />
                    <MetricTile
                      label={bi('4. Edge → 客端 回程出站 (OUT)', '4. Edge → Client Return OUT')}
                      value={
                        s.raw_down_bytes > 0
                          ? `${formatBytes(clientOut)} (${bi('省', 'Saved')} ${formatSavedPct(
                              s.raw_down_bytes,
                              clientOut,
                            )})`
                          : formatBytes(clientOut)
                      }
                    />
                  </div>
                </div>
              </>
            ) : null}

            {tab === 'chain' ? (
              <>
                <div className="space-y-2.5 rounded-2xl border border-border/80 bg-surface p-3.5">
                  <div className="text-xs font-semibold text-foreground">
                    {bi('VeloGate 四级瘦身与回程决策链', 'VeloGate L1–L3 Pipeline & Return Chain')}
                  </div>
                  <div className="space-y-2 text-xs">
                    <ChainStep
                      badge={
                        s.blob_saved_bytes > 0
                          ? bi('命中抠图', 'Blob Hit')
                          : bi('无大附件', 'No Large Blobs')
                      }
                      color={s.blob_saved_bytes > 0 ? 'success' : 'default'}
                      detail={
                        s.blob_saved_bytes > 0
                          ? bi(
                              `L1 内容寻址已切除重复附件，直接省去 ${formatBytes(
                                s.blob_saved_bytes,
                              )} 上传`,
                              `L1 content-addressed dedup stripped repeated attachments, saving ${formatBytes(
                                s.blob_saved_bytes,
                              )} of upload traffic.`,
                            )
                          : bi(
                              '未检出需切除的已入库 Base64 / Multipart 大附件',
                              'No previously indexed Base64 / Multipart attachments detected for stripping.',
                            )
                      }
                      title={bi('L1 附件内容寻址抠图', 'L1 Content-Addressed Blob Dedup')}
                    />
                    <ChainStep
                      badge={s.mode}
                      color={
                        s.mode.includes('delta') || s.mode.includes('cdc') ? 'accent' : 'default'
                      }
                      detail={describeUpMode(s, lang)}
                      title={bi('L2 去程差分 / 分块决策', 'L2 Outbound Delta / FastCDC Decision')}
                    />
                    <ChainStep
                      badge={
                        s.retry_409
                          ? bi('409 自愈重发', '409 Auto-Retry')
                          : bi('首发一次命中', 'First-Try Hit')
                      }
                      color={s.retry_409 ? 'warning' : 'success'}
                      detail={
                        s.retry_409
                          ? bi(
                              `Origin 返回 409 (${
                                s.retry_reason || 'cache-miss'
                              })，Edge 已静默自愈补传，客户端零报错`,
                              `Origin returned 409 (${
                                s.retry_reason || 'cache-miss'
                              }); Edge transparently retried with zero client error.`,
                            )
                          : bi(
                              'Origin 全文 SHA-256 逐字节验真通过，零重试',
                              'Origin verified full-body bit-exact SHA-256 on first attempt with zero retries.',
                            )
                      }
                      title={bi('L3 验真与 409 自愈状态', 'L3 SHA-256 Verification & 409 Recovery')}
                    />
                    <ChainStep
                      badge={s.return_encoding}
                      color={s.return_encoding.includes('->') ? 'accent' : 'success'}
                      detail={describeReturnMode(s.return_encoding, lang)}
                      title={bi('回程单/双向自适应策略', 'Adaptive Return Stream Policy')}
                    />
                  </div>
                </div>

                <div className="space-y-3 rounded-2xl border border-border/80 bg-surface p-3.5">
                  <div className="flex items-center justify-between gap-2">
                    <div className="flex items-center gap-1.5 text-xs font-semibold text-foreground">
                      <Wifi className="size-4 text-accent" />
                      {isQuic
                        ? bi(
                            '回源 QUIC (quinn) 真实连接流量卡',
                            'Origin QUIC (quinn) Connection Card',
                          )
                        : bi('回源 TCP_INFO 真实连接流量卡', 'Origin TCP_INFO Connection Card')}
                    </div>
                    <div className="flex items-center gap-1.5">
                      <Chip color={isQuic ? 'accent' : 'default'} size="sm" variant="soft">
                        {isQuic ? 'QUIC' : 'TCP'}
                      </Chip>
                      <Chip
                        color={s.conn_card.scope === 'per_request' ? 'success' : 'warning'}
                        size="sm"
                        variant="soft"
                      >
                        {s.conn_card.scope === 'per_request'
                          ? bi('精确单请求', 'Per-Request')
                          : bi('多路复用', 'Multiplexed')}
                      </Chip>
                    </div>
                  </div>
                  <div className="grid grid-cols-2 gap-2.5 text-xs tabular-nums">
                    <MetricTile
                      label={
                        isQuic
                          ? bi('隧道复用 (免握手)', 'Tunnel Reuse (0-RTT)')
                          : bi('连接复用 (免握手)', 'Connection Reuse')
                      }
                      value={
                        isQuic
                          ? s.conn_card.connection_reused
                            ? bi('是 (QUIC 长连接复用)', 'Yes (Persistent QUIC)')
                            : bi('否 (新建 QUIC 隧道)', 'No (New QUIC Tunnel)')
                          : s.conn_card.connection_reused
                            ? bi('是 (Keep-Alive)', 'Yes (Keep-Alive)')
                            : bi('否 (新建连接)', 'No (New Socket)')
                      }
                    />
                    <MetricTile
                      label={
                        isQuic
                          ? bi('QUIC 路径 RTT', 'QUIC Path RTT')
                          : bi('内核 TCP RTT', 'Kernel TCP RTT')
                      }
                      value={
                        s.conn_card.rtt_us > 0
                          ? `${(s.conn_card.rtt_us / 1000).toFixed(2)} ms`
                          : '—'
                      }
                    />
                    <MetricTile
                      label={
                        isQuic
                          ? bi('L3 出站估算 (含 IP+UDP 头)', 'Est. L3 OUT (incl. IP+UDP)')
                          : bi('L3 出站估算 (含 IP+TCP 头)', 'Est. L3 OUT (incl. IP+TCP)')
                      }
                      value={formatBytes(s.conn_card.l3_out_est)}
                    />
                    <MetricTile
                      label={bi('origin-link 上行 (应用层)', 'origin-link Up (App Layer)')}
                      value={formatBytes(s.conn_card.origin_link_up_bytes)}
                    />
                    <MetricTile
                      label={
                        isQuic
                          ? bi('UDP 出 / 入站实测', 'Measured UDP OUT / IN')
                          : bi('TCP 出 / 入站净荷', 'TCP Payload OUT / IN')
                      }
                      value={`${formatBytes(s.conn_card.tcp_out_bytes)} / ${formatBytes(
                        s.conn_card.tcp_in_bytes,
                      )}`}
                    />
                    <MetricTile
                      label={
                        isQuic
                          ? bi('出 / 入站 UDP 数据报', 'UDP Datagrams OUT / IN')
                          : bi('出 / 入站总段数', 'Total Segments OUT / IN')
                      }
                      value={`${s.conn_card.segs_out} / ${s.conn_card.segs_in}`}
                    />
                    <MetricTile
                      label={
                        isQuic
                          ? bi('TX STREAM / ACK 帧', 'TX STREAM / ACK Frames')
                          : bi('数据段 / 纯 ACK 估算', 'Data Segs / Est. Pure ACKs')
                      }
                      value={`${s.conn_card.data_segs_out} / ${s.conn_card.pure_ack_est}`}
                    />
                    <MetricTile
                      danger={s.conn_card.retrans_segs > 0}
                      label={
                        isQuic
                          ? bi(
                              'QUIC 丢包重传 (双倍计费预警)',
                              'QUIC Retransmits (Double-Billing Alert)',
                            )
                          : bi(
                              'TCP 重传段数 (双倍计费预警)',
                              'TCP Retransmits (Double-Billing Alert)',
                            )
                      }
                      value={`${s.conn_card.retrans_segs}`}
                    />
                  </div>
                </div>
              </>
            ) : null}

            {tab === 'perf' ? (
              <>
                <div className="grid grid-cols-3 gap-2.5 text-xs tabular-nums">
                  <MetricTile
                    label={bi('Edge 压缩管线 (L0+L1+L2)', 'Edge Pipeline (L0+L1+L2)')}
                    value={formatDuration(compressPipelineMs)}
                  />
                  <MetricTile
                    label={bi('回源 TTFB (含验真与首字)', 'Origin TTFB (incl. Verify)')}
                    value={formatDuration(t.origin_ttfb_ms)}
                  />
                  <MetricTile
                    label={bi('回程流式吐字', 'Return Streaming')}
                    value={formatDuration(t.return_stream_ms)}
                  />
                </div>

                <div className="space-y-3 rounded-2xl border border-border/80 bg-surface p-4 text-xs tabular-nums">
                  <div className="flex items-center justify-between">
                    <span className="font-semibold text-foreground">
                      {bi(
                        `耗时分解（总计 ${formatDuration(t.total_ms)}）`,
                        `Latency Breakdown (Total ${formatDuration(t.total_ms)})`,
                      )}
                    </span>
                    <span className="text-muted">
                      {bi('Edge 自身开销占比', 'Edge Overhead')}{' '}
                      {t.total_ms > 0
                        ? `${((compressPipelineMs / t.total_ms) * 100).toFixed(2)}%`
                        : '0%'}
                    </span>
                  </div>
                  <div className="flex h-3 w-full overflow-hidden rounded-full bg-surface-secondary">
                    {stages.map((st) => {
                      const pct = t.total_ms > 0 ? (st.ms / t.total_ms) * 100 : 0;
                      if (pct <= 0.05) return null;
                      return (
                        <div
                          key={st.label}
                          className="h-full"
                          style={{
                            width: `${Math.max(pct, 1)}%`,
                            backgroundColor: st.color,
                          }}
                          title={`${st.label}: ${st.ms.toFixed(2)} ms (${pct.toFixed(1)}%)`}
                        />
                      );
                    })}
                  </div>

                  <div className="divide-y divide-border/50 pt-1">
                    {stages.map((st) => {
                      const pct = t.total_ms > 0 ? Math.min(100, (st.ms / t.total_ms) * 100) : 0;
                      return (
                        <div
                          key={st.label}
                          className="flex items-center justify-between gap-3 py-2"
                        >
                          <span className="inline-flex items-center gap-2 text-foreground">
                            <span
                              className="size-2.5 rounded-full"
                              style={{ backgroundColor: st.color }}
                            />
                            {st.label}
                          </span>
                          <div className="flex items-center gap-3 font-mono">
                            <span className="text-muted">
                              {pct >= 10 ? pct.toFixed(1) : pct.toFixed(2)}%
                            </span>
                            <span className="w-20 text-right font-semibold text-foreground">
                              {st.ms.toFixed(2)} ms
                            </span>
                          </div>
                        </div>
                      );
                    })}
                  </div>
                </div>
              </>
            ) : null}
          </div>
        </div>
      </aside>
    </div>
  );
}

function FilterableMetaRow({
  label,
  value,
  copied,
  onFilter,
  onCopy,
}: {
  label: string;
  value: string;
  copied: boolean;
  onFilter: () => void;
  onCopy: () => void;
}) {
  const { bi } = useI18n();
  return (
    <div className="flex items-center justify-between gap-3 py-2">
      <span className="shrink-0 text-muted">{label}</span>
      <div className="flex min-w-0 items-center gap-1.5">
        <span className="truncate font-mono text-foreground" title={value}>
          {value}
        </span>
        <button
          aria-label={bi(`按此${label}筛选`, `Filter by ${label}`)}
          className="shrink-0 rounded p-1 text-muted hover:bg-accent/15 hover:text-accent"
          title={bi(`按此${label}筛选`, `Filter by ${label}`)}
          type="button"
          onClick={onFilter}
        >
          <Filter className="size-3" />
        </button>
        <button
          aria-label={bi(`复制${label}`, `Copy ${label}`)}
          className="shrink-0 rounded p-1 text-muted hover:bg-surface-secondary hover:text-foreground"
          title={bi('复制', 'Copy')}
          type="button"
          onClick={onCopy}
        >
          {copied ? <Check className="size-3 text-success" /> : <Copy className="size-3" />}
        </button>
      </div>
    </div>
  );
}

function ChainStep({
  title,
  badge,
  detail,
  color,
}: {
  title: string;
  badge: string;
  detail: string;
  color: 'success' | 'warning' | 'accent' | 'default';
}) {
  return (
    <div className="rounded-xl bg-surface-secondary/45 px-3 py-2.5">
      <div className="flex items-center justify-between gap-2">
        <span className="font-medium text-foreground">{title}</span>
        <Chip color={color} size="sm" variant="soft">
          {badge}
        </Chip>
      </div>
      <p className="mt-1 text-[11px] leading-relaxed text-muted">{detail}</p>
    </div>
  );
}

function MetricTile({
  label,
  value,
  danger,
}: {
  label: string;
  value: string;
  danger?: boolean;
}) {
  return (
    <div className="rounded-xl bg-surface-secondary/50 px-3 py-2">
      <div className="text-[11px] text-muted">{label}</div>
      <div
        className={`mt-0.5 font-mono text-xs font-semibold ${
          danger ? 'text-danger' : 'text-foreground'
        }`}
      >
        {value}
      </div>
    </div>
  );
}
