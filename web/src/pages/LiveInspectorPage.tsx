import { Button, Card, Chip, Input, TextField } from '@heroui/react';
import { useQuery } from '@tanstack/react-query';
import {
  AlertTriangle,
  Pause,
  Play,
  Radio,
  Trash2,
  Wifi,
} from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import {
  api,
  formatBytes,
  formatRatio,
  formatSavedPct,
  formatTimeShort,
  liveWsUrl,
  type LiveTraceSample,
} from '../lib/api';
import { EmptyState, Segment } from '../ui-pro';

export function LiveInspectorPage() {
  const { data: nodesData } = useQuery({
    queryKey: ['nodes'],
    queryFn: api.nodes,
    refetchInterval: 15_000,
  });
  const nodes = nodesData?.nodes ?? [];

  const [selectedNodeId, setSelectedNodeId] = useState<string>('');
  const [viewMode, setViewMode] = useState<'live' | 'anomalies'>('live');
  const [paused, setPaused] = useState(false);
  const [onlyRetry409, setOnlyRetry409] = useState(false);
  const [pathFilter, setPathFilter] = useState('');
  const [wsConnected, setWsConnected] = useState(false);
  const [samples, setSamples] = useState<LiveTraceSample[]>([]);
  const [selectedSample, setSelectedSample] = useState<LiveTraceSample | null>(null);
  const pausedRef = useRef(paused);
  pausedRef.current = paused;

  const effectiveNodeId = selectedNodeId || nodes[0]?.id || '';

  const { data: anomaliesData } = useQuery({
    queryKey: ['anomalies', effectiveNodeId],
    queryFn: () => api.anomalies(effectiveNodeId || undefined),
    enabled: viewMode === 'anomalies',
    refetchInterval: 10_000,
  });

  // Zero-leak on-demand subscription: connect ONLY when this page is mounted in live mode;
  // closing/switching page closes the WebSocket and Panel immediately turns off Edge live push.
  useEffect(() => {
    if (viewMode !== 'live' || !effectiveNodeId) {
      setWsConnected(false);
      return;
    }
    const ws = new WebSocket(liveWsUrl(effectiveNodeId));
    ws.onopen = () => setWsConnected(true);
    ws.onclose = () => setWsConnected(false);
    ws.onerror = () => setWsConnected(false);
    ws.onmessage = (ev) => {
      if (pausedRef.current) return;
      try {
        const sample = JSON.parse(ev.data) as LiveTraceSample;
        setSamples((prev) => {
          const next = [sample, ...prev.filter((x) => x.req_id !== sample.req_id)];
          return next.slice(0, 200);
        });
      } catch {
        // ignore malformed frame
      }
    };
    return () => {
      ws.close();
      setWsConnected(false);
    };
  }, [effectiveNodeId, viewMode]);

  const filtered = useMemo(() => {
    const q = pathFilter.trim().toLowerCase();
    return samples.filter((s) => {
      if (onlyRetry409 && !s.retry_409) return false;
      if (
        q &&
        !s.path.toLowerCase().includes(q) &&
        !s.mode.toLowerCase().includes(q) &&
        !s.key_fp.toLowerCase().includes(q) &&
        !s.ua.toLowerCase().includes(q)
      ) {
        return false;
      }
      return true;
    });
  }, [samples, onlyRetry409, pathFilter]);

  const activeDetail = selectedSample ?? filtered[0] ?? null;

  return (
    <div className="mx-auto flex max-w-7xl flex-col gap-4 px-5 py-5">
      {/* Toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-2">
          <Segment
            aria-label="诊断模式"
            selectedKey={viewMode}
            size="sm"
            onSelectionChange={(k) => setViewMode(String(k) as 'live' | 'anomalies')}
          >
            <Segment.Item id="live">按需实时请求流</Segment.Item>
            <Segment.Item id="anomalies">历史异常事件</Segment.Item>
          </Segment>

          <select
            aria-label="选择目标前置节点"
            className="h-8 rounded-lg border border-border bg-surface px-2.5 text-xs text-foreground"
            value={effectiveNodeId}
            onChange={(e) => {
              setSelectedNodeId(e.target.value);
              setSamples([]);
              setSelectedSample(null);
            }}
          >
            {nodes.length === 0 ? (
              <option value="">暂无可用节点</option>
            ) : (
              nodes.map((n) => (
                <option key={n.id} value={n.id}>
                  {n.name} ({n.status})
                </option>
              ))
            )}
          </select>

          {viewMode === 'live' ? (
            <Chip color={wsConnected ? 'success' : 'default'} size="sm" variant="soft">
              <Radio className="size-3" />
              {wsConnected
                ? '按需拉流中（离页自动停推 · 零偷流）'
                : '未订阅'}
            </Chip>
          ) : null}
        </div>

        {viewMode === 'live' ? (
          <div className="flex flex-wrap items-center gap-2">
            <TextField
              aria-label="过滤路径或指纹"
              className="w-52"
              value={pathFilter}
              onChange={setPathFilter}
            >
              <Input placeholder="筛选路径 / 模式 / Key / UA" />
            </TextField>
            <Button
              size="sm"
              variant={onlyRetry409 ? 'danger' : 'secondary'}
              onPress={() => setOnlyRetry409((v) => !v)}
            >
              <AlertTriangle className="size-3.5" />
              仅 409
            </Button>
            <Button
              size="sm"
              variant="secondary"
              onPress={() => setPaused((v) => !v)}
            >
              {paused ? <Play className="size-3.5" /> : <Pause className="size-3.5" />}
              {paused ? '继续' : '暂停'}
            </Button>
            <Button
              size="sm"
              variant="tertiary"
              onPress={() => {
                setSamples([]);
                setSelectedSample(null);
              }}
            >
              <Trash2 className="size-3.5" />
              清空
            </Button>
          </div>
        ) : null}
      </div>

      {viewMode === 'anomalies' ? (
        <Card className="rounded-2xl">
          <Card.Header>
            <Card.Title className="text-base">
              持久化异常事件（409 回退 / 队列超时 / 高重传）
            </Card.Title>
            <Card.Description>
              仅主动记录脱敏异常元数据，绝不保存 Prompt 原文或明文 API Key。
            </Card.Description>
          </Card.Header>
          <Card.Content>
            {(anomaliesData?.events ?? []).length === 0 ? (
              <EmptyState className="py-10">
                <EmptyState.Title>暂无异常事件</EmptyState.Title>
                <EmptyState.Description>当前链路运行平稳，零异常上报。</EmptyState.Description>
              </EmptyState>
            ) : (
              <div className="overflow-x-auto">
                <table className="w-full text-left text-xs">
                  <thead>
                    <tr className="border-b border-border text-muted">
                      <th className="py-2 pr-3">时间</th>
                      <th className="py-2 pr-3">类型</th>
                      <th className="py-2 pr-3">路径</th>
                      <th className="py-2 pr-3">Key 指纹</th>
                      <th className="py-2">详情</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-border/60 font-mono">
                    {(anomaliesData?.events ?? []).map((ev) => (
                      <tr key={ev.req_id}>
                        <td className="py-2.5 pr-3 text-muted">
                          {formatTimeShort(ev.ts_ms, true)}
                        </td>
                        <td className="py-2.5 pr-3">
                          <Chip color="warning" size="sm" variant="soft">
                            {ev.event_type}
                          </Chip>
                        </td>
                        <td className="py-2.5 pr-3">{ev.path}</td>
                        <td className="py-2.5 pr-3 text-muted">{ev.key_fp}</td>
                        <td className="py-2.5 text-muted">
                          {JSON.stringify(ev.detail)}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </Card.Content>
        </Card>
      ) : (
        <div className="grid grid-cols-1 gap-4 xl:grid-cols-12">
          {/* Left: Live Stream List */}
          <Card className="rounded-2xl xl:col-span-7">
            <Card.Header className="flex-row items-center justify-between">
              <Card.Title className="text-base">
                实时请求列表（{filtered.length}）
              </Card.Title>
              <span className="text-xs text-muted">
                点击任意行查看 QUIC / TCP_INFO 连接流量卡与耗时瀑布
              </span>
            </Card.Header>
            <Card.Content>
              {filtered.length === 0 ? (
                <EmptyState className="py-16">
                  <EmptyState.Title>等待实时请求…</EmptyState.Title>
                  <EmptyState.Description>
                    发往该 Edge 节点的新请求会即时呈现在这里（包含本地环形缓冲最近 50 条回放）。
                  </EmptyState.Description>
                </EmptyState>
              ) : (
                <div className="max-h-[540px] divide-y divide-border/60 overflow-y-auto">
                  {filtered.map((item) => {
                    const isActive = activeDetail?.req_id === item.req_id;
                    return (
                      <button
                        key={item.req_id}
                        className={`flex w-full items-center justify-between gap-3 px-3 py-2.5 text-left text-xs transition-colors ${
                          isActive
                            ? 'bg-accent/12 text-foreground'
                            : 'hover:bg-surface-secondary/50'
                        }`}
                        type="button"
                        onClick={() => setSelectedSample(item)}
                      >
                        <div className="min-w-0 flex-1 space-y-1">
                          <div className="flex items-center gap-2">
                            <span className="font-mono font-semibold text-foreground">
                              {item.status}
                            </span>
                            <span className="truncate font-mono text-foreground">
                              {item.method} {item.path}
                            </span>
                            {item.retry_409 ? (
                              <Chip color="warning" size="sm" variant="soft">
                                409 自愈
                              </Chip>
                            ) : null}
                          </div>
                          <div className="flex flex-wrap items-center gap-2 text-[11px] text-muted">
                            <span
                              className={`rounded px-1.5 py-0.5 font-mono ${
                                item.mode.includes('cdc')
                                  ? 'bg-accent/15 text-accent'
                                  : 'bg-surface-secondary text-foreground/80'
                              }`}
                            >
                              {item.mode}
                            </span>
                            <span>回程: {item.return_encoding}</span>
                            {item.conn_card.transport === 'quic' ? (
                              <span className="rounded bg-accent/15 px-1.5 py-0.5 font-mono text-accent">
                                QUIC origin-link
                              </span>
                            ) : item.conn_card.scope === 'conn_shared' ? (
                              <span className="rounded bg-warning/15 px-1.5 py-0.5 font-mono text-warning">
                                H2 origin-link
                              </span>
                            ) : null}
                            <span className="font-mono">{item.key_fp}</span>
                            <span>{formatTimeShort(item.ts_ms, true)}</span>
                          </div>
                        </div>

                        <div className="shrink-0 text-right tabular-nums">
                          <div className="font-medium text-foreground">
                            {formatBytes(item.raw_up_bytes)} →{' '}
                            <span className="text-success">
                              {formatBytes(item.wire_up_bytes)}
                            </span>
                          </div>
                          <div className="text-[11px] text-muted">
                            {formatRatio(item.raw_up_bytes, item.wire_up_bytes)} ·{' '}
                            {item.timings.total_ms.toFixed(1)} ms
                          </div>
                        </div>
                      </button>
                    );
                  })}
                </div>
              )}
            </Card.Content>
          </Card>

          {/* Right: Dual-Section Detail Drawer (TCP_INFO Card + 6-Stage Waterfall) */}
          <div className="flex flex-col gap-4 xl:col-span-5">
            {!activeDetail ? (
              <Card className="rounded-2xl">
                <Card.Content>
                  <EmptyState className="py-16">
                    <EmptyState.Title>未选中请求</EmptyState.Title>
                    <EmptyState.Description>
                      在左侧选择一条实时请求，查看内核 <code>TCP_INFO</code> 连接流量卡与 6 段耗时瀑布。
                    </EmptyState.Description>
                  </EmptyState>
                </Card.Content>
              </Card>
            ) : (
              <>
                {/* Real QUIC (quinn) / TCP_INFO Connection Card */}
                {(() => {
                  const card = activeDetail.conn_card;
                  const isQuic = card.transport === 'quic';
                  return (
                    <Card className="rounded-2xl">
                      <Card.Header className="flex-row items-center justify-between gap-2">
                        <div>
                          <Card.Title className="flex items-center gap-1.5 text-base">
                            <Wifi className="size-4 text-accent" />
                            {isQuic
                              ? '回源 QUIC (quinn) 真实连接流量卡'
                              : '回源 TCP_INFO 连接流量卡'}
                          </Card.Title>
                          <Card.Description className="font-mono text-[11px]">
                            req: {activeDetail.req_id}
                          </Card.Description>
                        </div>
                        <div className="flex items-center gap-1.5">
                          <Chip
                            color={isQuic ? 'accent' : 'default'}
                            size="sm"
                            variant="soft"
                          >
                            {isQuic ? 'QUIC' : 'TCP'}
                          </Chip>
                          <Chip
                            color={
                              card.scope === 'per_request' ? 'success' : 'warning'
                            }
                            size="sm"
                            variant="soft"
                          >
                            {card.scope === 'per_request'
                              ? '精确单请求'
                              : '多路复用'}
                          </Chip>
                        </div>
                      </Card.Header>
                      <Card.Content>
                        <div className="grid grid-cols-2 gap-2.5 text-xs tabular-nums">
                          <MetricTile
                            label={isQuic ? '隧道复用 (免握手)' : '连接复用 (免握手)'}
                            value={
                              isQuic
                                ? card.connection_reused
                                  ? '是 (QUIC 长连接复用)'
                                  : '否 (新建 QUIC 隧道)'
                                : card.connection_reused
                                  ? '是 (Keep-Alive)'
                                  : '否 (新建连接)'
                            }
                          />
                          <MetricTile
                            label={isQuic ? 'QUIC 路径 RTT' : '内核 TCP RTT'}
                            value={
                              card.rtt_us > 0
                                ? `${(card.rtt_us / 1000).toFixed(2)} ms`
                                : '—'
                            }
                          />
                          <MetricTile
                            label={
                              isQuic
                                ? 'L3 出站估算 (含 IP+UDP 头)'
                                : 'L3 出站估算 (含 IP+TCP 头)'
                            }
                            value={formatBytes(card.l3_out_est)}
                          />
                          <MetricTile
                            label="origin-link 上行 (应用层)"
                            value={formatBytes(card.origin_link_up_bytes)}
                          />
                          <MetricTile
                            label={isQuic ? 'UDP 出 / 入站实测' : 'TCP 出 / 入站净荷'}
                            value={`${formatBytes(card.tcp_out_bytes)} / ${formatBytes(card.tcp_in_bytes)}`}
                          />
                          <MetricTile
                            label={isQuic ? '出 / 入站 UDP 数据报' : '出 / 入站总段数'}
                            value={`${card.segs_out} / ${card.segs_in}`}
                          />
                          <MetricTile
                            label={
                              isQuic
                                ? 'TX STREAM / ACK 帧'
                                : '数据段 / 纯 ACK 估算'
                            }
                            value={`${card.data_segs_out} / ${card.pure_ack_est}`}
                          />
                          <MetricTile
                            danger={card.retrans_segs > 0}
                            label={
                              isQuic
                                ? 'QUIC 丢包重传 (双倍计费预警)'
                                : 'TCP 重传段数 (双倍计费预警)'
                            }
                            value={`${card.retrans_segs}`}
                          />
                        </div>
                      </Card.Content>
                    </Card>
                  );
                })()}

                {/* 4-Leg Bidirectional Billing + 6-Stage Timing Waterfall */}
                <Card className="rounded-2xl">
                  <Card.Header>
                    <Card.Title className="text-base">
                      4 段双向计费与 6 段耗时瀑布（总计 {activeDetail.timings.total_ms.toFixed(2)} ms）
                    </Card.Title>
                    <Card.Description className="truncate font-mono text-[11px]">
                      UA: {activeDetail.ua} · 抠图省 {formatBytes(activeDetail.blob_saved_bytes)} ·
                      回程 {activeDetail.return_encoding}
                    </Card.Description>
                  </Card.Header>
                  <Card.Content className="space-y-3 text-xs tabular-nums">
                    <div className="grid grid-cols-2 gap-2">
                      <MetricTile
                        label="1. 客端→Edge 入站 (明文)"
                        value={formatBytes(activeDetail.raw_up_bytes)}
                      />
                      <MetricTile
                        label="2. Edge→Origin 出站 (去程)"
                        value={`${formatBytes(activeDetail.wire_up_bytes)} (${formatRatio(
                          activeDetail.raw_up_bytes,
                          activeDetail.wire_up_bytes,
                        )})`}
                      />
                      <MetricTile
                        label="3. Origin→Edge 回源入站"
                        value={`${formatBytes(activeDetail.wire_down_bytes)} / 明文 ${formatBytes(
                          activeDetail.raw_down_bytes,
                        )}`}
                      />
                      <MetricTile
                        label="4. Edge→客端 出站 (回程 OUT)"
                        value={
                          activeDetail.raw_down_bytes > 0
                            ? `${formatBytes(
                                activeDetail.client_out_bytes || activeDetail.wire_down_bytes,
                              )} (省 ${formatSavedPct(
                                activeDetail.raw_down_bytes,
                                activeDetail.client_out_bytes || activeDetail.wire_down_bytes,
                              )})`
                            : formatBytes(
                                activeDetail.client_out_bytes || activeDetail.wire_down_bytes,
                              )
                        }
                      />
                    </div>
                    <div className="space-y-2.5">
                    {(() => {
                      const t = activeDetail.timings;
                      const overheadMs = Math.max(
                        0,
                        t.total_ms -
                          (t.read_body_ms +
                            t.blob_scan_ms +
                            t.compress_ms +
                            t.origin_ttfb_ms +
                            t.return_stream_ms),
                      );
                      return [
                        {
                          label: '1. 读取请求体 (L0)',
                          ms: t.read_body_ms,
                          color: 'var(--chart-1)',
                        },
                        {
                          label: '2. Blob 扫描抠图 (L1)',
                          ms: t.blob_scan_ms,
                          color: 'var(--chart-4)',
                        },
                        {
                          label: '3. Zstd Prefix Delta (L2)',
                          ms: t.compress_ms,
                          color: 'var(--chart-2)',
                        },
                        {
                          label: '4. 协议封包与调度开销',
                          ms: overheadMs,
                          color: 'var(--muted)',
                        },
                        {
                          label: '5. 回源 TTFB (含 Origin 验真)',
                          ms: t.origin_ttfb_ms,
                          color: 'var(--chart-3)',
                        },
                        {
                          label: '6. 回程流式吐字',
                          ms: t.return_stream_ms,
                          color: 'var(--chart-5)',
                        },
                      ];
                    })().map((stage) => {
                      const pct =
                        activeDetail.timings.total_ms > 0
                          ? Math.min(100, (stage.ms / activeDetail.timings.total_ms) * 100)
                          : 0;
                      return (
                        <div key={stage.label} className="space-y-1">
                          <div className="flex justify-between">
                            <span className="text-muted">{stage.label}</span>
                            <span className="font-mono font-medium text-foreground">
                              {stage.ms.toFixed(2)} ms
                            </span>
                          </div>
                          <div className="h-1.5 w-full overflow-hidden rounded-full bg-surface-secondary">
                            <div
                              className="h-full rounded-full"
                              style={{
                                width: `${Math.max(pct, stage.ms > 0 ? 2 : 0)}%`,
                                backgroundColor: stage.color,
                              }}
                            />
                          </div>
                        </div>
                      );
                    })}
                    </div>
                  </Card.Content>
                </Card>
              </>
            )}
          </div>
        </div>
      )}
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
