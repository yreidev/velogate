import { Button, Card, Chip, Input, TextField } from '@heroui/react';
import { useQuery } from '@tanstack/react-query';
import {
  AlertTriangle,
  Check,
  Columns3,
  Copy,
  Download,
  Filter,
  GitBranch,
  Maximize2,
  Minimize2,
  Pause,
  Play,
  Radio,
  RotateCcw,
  SlidersHorizontal,
  Timer,
  Trash2,
  Wifi,
  X,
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
import { EmptyState, Segment } from '../components/ui';

type QuickPillId =
  | 'failed'
  | 'retry409'
  | 'slow'
  | 'delta'
  | 'cdc'
  | 'blob'
  | 'transcode'
  | 'retrans';

type SortKey = 'newest' | 'slowest' | 'largest' | 'ratio';
type DrawerTab = 'overview' | 'chain' | 'perf';

interface FieldFilters {
  path?: string;
  mode?: string;
  return_encoding?: string;
  key_fp?: string;
  ua?: string;
  transport?: string;
}

const QUICK_PILLS: Array<{
  id: QuickPillId;
  label: string;
  match: (s: LiveTraceSample) => boolean;
}> = [
  { id: 'failed', label: '非 200 失败', match: (s) => s.status >= 400 },
  { id: 'retry409', label: '409 自愈', match: (s) => s.retry_409 },
  { id: 'slow', label: '慢请求 (>3s)', match: (s) => s.timings.total_ms >= 3000 },
  { id: 'delta', label: 'Delta 命中', match: (s) => s.mode.includes('delta') },
  { id: 'cdc', label: 'FastCDC', match: (s) => s.mode.includes('cdc') },
  { id: 'blob', label: '抠图命中', match: (s) => s.blob_saved_bytes > 0 },
  {
    id: 'transcode',
    label: '回程转码',
    match: (s) => s.return_encoding.includes('->'),
  },
  {
    id: 'retrans',
    label: '有丢包重传',
    match: (s) => s.conn_card.retrans_segs > 0,
  },
];

const ALL_COLUMNS = [
  { id: 'time', label: '时间' },
  { id: 'status', label: '状态' },
  { id: 'path', label: '路径与模式' },
  { id: 'client', label: '客户端 / Key' },
  { id: 'up', label: '去程流量' },
  { id: 'down', label: '回程流量' },
  { id: 'perf', label: '性能' },
  { id: 'transport', label: '传输链路' },
] as const;

type ColumnId = (typeof ALL_COLUMNS)[number]['id'];

export function LiveInspectorPage() {
  const { data: nodesData } = useQuery({
    queryKey: ['nodes'],
    queryFn: api.nodes,
    refetchInterval: 15_000,
  });
  const nodes = nodesData?.nodes ?? [];

  const [selectedNodeId, setSelectedNodeId] = useState<string>('');
  const [viewMode, setViewMode] = useState<'live' | 'anomalies'>('live');
  const [backfillLimit, setBackfillLimit] = useState<number>(50);
  const [sortBy, setSortBy] = useState<SortKey>('newest');
  const [paused, setPaused] = useState(false);
  const [fullscreen, setFullscreen] = useState(false);
  const [showColPicker, setShowColPicker] = useState(false);
  const [visibleCols, setVisibleCols] = useState<Record<ColumnId, boolean>>({
    time: true,
    status: true,
    path: true,
    client: true,
    up: true,
    down: true,
    perf: true,
    transport: true,
  });

  const [searchQuery, setSearchQuery] = useState('');
  const [activePills, setActivePills] = useState<Set<QuickPillId>>(new Set());
  const [fieldFilters, setFieldFilters] = useState<FieldFilters>({});
  const [wsConnected, setWsConnected] = useState(false);
  const [samples, setSamples] = useState<LiveTraceSample[]>([]);
  const [drawerSample, setDrawerSample] = useState<LiveTraceSample | null>(null);
  const [drawerTab, setDrawerTab] = useState<DrawerTab>('overview');
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  const pausedRef = useRef(paused);
  pausedRef.current = paused;
  const maxStoredRef = useRef(Math.max(backfillLimit, 200));
  maxStoredRef.current = Math.max(backfillLimit, 200);

  const effectiveNodeId = selectedNodeId || nodes[0]?.id || '';

  const { data: anomaliesData } = useQuery({
    queryKey: ['anomalies', effectiveNodeId],
    queryFn: () => api.anomalies(effectiveNodeId || undefined),
    enabled: viewMode === 'anomalies',
    refetchInterval: 10_000,
  });

  // Zero-leak on-demand subscription: connect ONLY while Live Inspector is open;
  // changing `backfillLimit` reconnects and pulls 50 / 200 / 500 / 2000 samples from Edge ring buffer.
  useEffect(() => {
    if (viewMode !== 'live' || !effectiveNodeId) {
      setWsConnected(false);
      return;
    }
    const ws = new WebSocket(liveWsUrl(effectiveNodeId, backfillLimit));
    ws.onopen = () => setWsConnected(true);
    ws.onclose = () => setWsConnected(false);
    ws.onerror = () => setWsConnected(false);
    ws.onmessage = (ev) => {
      if (pausedRef.current) return;
      try {
        const sample = JSON.parse(ev.data) as LiveTraceSample;
        setSamples((prev) => {
          const cap = maxStoredRef.current;
          const next = [sample, ...prev.filter((x) => x.req_id !== sample.req_id)];
          return next.slice(0, cap);
        });
      } catch {
        // ignore malformed frame
      }
    };
    return () => {
      ws.close();
      setWsConnected(false);
    };
  }, [effectiveNodeId, viewMode, backfillLimit]);

  // Close slide-over drawer with Escape key
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        if (drawerSample) {
          setDrawerSample(null);
        } else if (fullscreen) {
          setFullscreen(false);
        }
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [drawerSample, fullscreen]);

  const togglePill = (id: QuickPillId) => {
    setActivePills((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const applyFieldFilter = (key: keyof FieldFilters, value: string) => {
    setFieldFilters((prev) => ({ ...prev, [key]: value }));
    setDrawerSample(null);
  };

  const clearFieldFilter = (key: keyof FieldFilters) => {
    setFieldFilters((prev) => {
      const next = { ...prev };
      delete next[key];
      return next;
    });
  };

  const resetAllFilters = () => {
    setSearchQuery('');
    setActivePills(new Set());
    setFieldFilters({});
  };

  const pillCounts = useMemo(() => {
    const counts: Record<QuickPillId, number> = {
      failed: 0,
      retry409: 0,
      slow: 0,
      delta: 0,
      cdc: 0,
      blob: 0,
      transcode: 0,
      retrans: 0,
    };
    for (const s of samples) {
      for (const p of QUICK_PILLS) {
        if (p.match(s)) counts[p.id] += 1;
      }
    }
    return counts;
  }, [samples]);

  const filtered = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    const list = samples.filter((s) => {
      for (const pid of activePills) {
        const pill = QUICK_PILLS.find((p) => p.id === pid);
        if (pill && !pill.match(s)) return false;
      }
      if (fieldFilters.path && s.path !== fieldFilters.path) return false;
      if (fieldFilters.mode && s.mode !== fieldFilters.mode) return false;
      if (
        fieldFilters.return_encoding &&
        s.return_encoding !== fieldFilters.return_encoding
      ) {
        return false;
      }
      if (fieldFilters.key_fp && s.key_fp !== fieldFilters.key_fp) return false;
      if (fieldFilters.ua && s.ua !== fieldFilters.ua) return false;
      if (
        fieldFilters.transport &&
        (s.conn_card.transport || 'tcp') !== fieldFilters.transport
      ) {
        return false;
      }
      if (
        q &&
        !s.path.toLowerCase().includes(q) &&
        !s.mode.toLowerCase().includes(q) &&
        !s.return_encoding.toLowerCase().includes(q) &&
        !s.key_fp.toLowerCase().includes(q) &&
        !s.ua.toLowerCase().includes(q) &&
        !s.req_id.toLowerCase().includes(q)
      ) {
        return false;
      }
      return true;
    });

    const sorted = [...list];
    sorted.sort((a, b) => {
      switch (sortBy) {
        case 'slowest':
          return b.timings.total_ms - a.timings.total_ms;
        case 'largest':
          return b.raw_up_bytes - a.raw_up_bytes;
        case 'ratio': {
          const ra = a.wire_up_bytes > 0 ? a.raw_up_bytes / a.wire_up_bytes : 0;
          const rb = b.wire_up_bytes > 0 ? b.raw_up_bytes / b.wire_up_bytes : 0;
          return rb - ra;
        }
        default:
          return b.ts_ms - a.ts_ms;
      }
    });
    return sorted;
  }, [samples, activePills, fieldFilters, searchQuery, sortBy]);

  const copyValue = (key: string, text: string) => {
    navigator.clipboard.writeText(text);
    setCopiedKey(key);
    setTimeout(() => setCopiedKey(null), 1500);
  };

  const exportFile = (format: 'json' | 'csv') => {
    if (filtered.length === 0) return;
    let content = '';
    let mime = 'application/json;charset=utf-8';
    if (format === 'json') {
      content = JSON.stringify(filtered, null, 2);
    } else {
      mime = 'text/csv;charset=utf-8';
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
      const esc = (v: string | number | boolean) =>
        `"${String(v).replace(/"/g, '""')}"`;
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
          .map(esc)
          .join(','),
      );
      content = [header, ...rows].join('\n');
    }
    const blob = new Blob([content], { type: mime });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = `velogate-traces-${Date.now()}.${format}`;
    a.click();
    URL.revokeObjectURL(url);
  };

  const activeFieldEntries = Object.entries(fieldFilters).filter(
    ([, v]) => Boolean(v),
  ) as Array<[keyof FieldFilters, string]>;
  const hasAnyFilter =
    searchQuery.trim().length > 0 ||
    activePills.size > 0 ||
    activeFieldEntries.length > 0;

  return (
    <div
      className={
        fullscreen
          ? 'fixed inset-0 z-40 flex flex-col gap-3 overflow-y-auto bg-background p-4'
          : 'mx-auto flex max-w-7xl flex-col gap-4 px-5 py-5'
      }
    >
      {/* Row 1: Primary Control Bar */}
      <div className="flex flex-wrap items-center justify-between gap-2.5">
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
              setDrawerSample(null);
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
            <>
              <select
                aria-label="按需拉取历史条数"
                className="h-8 rounded-lg border border-border bg-surface px-2.5 text-xs text-foreground"
                title="从 Edge 本地 5,000 条环形缓冲按需回放，离页自动停推零偷流"
                value={backfillLimit}
                onChange={(e) => {
                  setSamples([]);
                  setBackfillLimit(Number(e.target.value));
                }}
              >
                <option value={50}>缓冲回放 50 条</option>
                <option value={200}>缓冲回放 200 条</option>
                <option value={500}>缓冲回放 500 条</option>
                <option value={2000}>缓冲回放 2000 条</option>
              </select>

              <Chip color={wsConnected ? 'success' : 'default'} size="sm" variant="soft">
                <Radio className="size-3" />
                {wsConnected ? '按需拉流中 · 零偷流' : '未订阅'}
              </Chip>
            </>
          ) : null}
        </div>

        {viewMode === 'live' ? (
          <div className="flex flex-wrap items-center gap-1.5">
            <TextField
              aria-label="搜索请求"
              className="w-56"
              value={searchQuery}
              onChange={setSearchQuery}
            >
              <Input placeholder="搜索路径 / 模式 / Key / UA / ID" />
            </TextField>

            <select
              aria-label="排序方式"
              className="h-8 rounded-lg border border-border bg-surface px-2.5 text-xs text-foreground"
              value={sortBy}
              onChange={(e) => setSortBy(e.target.value as SortKey)}
            >
              <option value="newest">最新优先</option>
              <option value="slowest">耗时最慢</option>
              <option value="largest">原包最大</option>
              <option value="ratio">压缩比最高</option>
            </select>

            <Button
              size="sm"
              variant="secondary"
              onPress={() => setShowColPicker((v) => !v)}
            >
              <Columns3 className="size-3.5" />
              列
            </Button>

            <Button
              isDisabled={filtered.length === 0}
              size="sm"
              variant="secondary"
              onPress={() => exportFile('csv')}
            >
              <Download className="size-3.5" />
              CSV
            </Button>

            <Button
              isDisabled={filtered.length === 0}
              size="sm"
              variant="secondary"
              onPress={() => exportFile('json')}
            >
              JSON
            </Button>

            <Button
              size="sm"
              variant={paused ? 'primary' : 'secondary'}
              onPress={() => setPaused((v) => !v)}
            >
              {paused ? <Play className="size-3.5" /> : <Pause className="size-3.5" />}
              {paused ? '继续' : '暂停'}
            </Button>

            <Button
              isIconOnly
              aria-label={fullscreen ? '退出全屏' : '全屏表格'}
              size="sm"
              variant="secondary"
              onPress={() => setFullscreen((v) => !v)}
            >
              {fullscreen ? (
                <Minimize2 className="size-3.5" />
              ) : (
                <Maximize2 className="size-3.5" />
              )}
            </Button>

            <Button
              isIconOnly
              aria-label="清空列表"
              size="sm"
              variant="tertiary"
              onPress={() => {
                setSamples([]);
                setDrawerSample(null);
              }}
            >
              <Trash2 className="size-3.5" />
            </Button>
          </div>
        ) : null}
      </div>

      {/* Row 2: CCHP-Style Quick Filter Pills & Column Picker */}
      {viewMode === 'live' ? (
        <div className="space-y-2">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="inline-flex items-center gap-1 pr-1 text-xs text-muted">
              <SlidersHorizontal className="size-3.5" />
              快捷筛选:
            </span>
            {QUICK_PILLS.map((pill) => {
              const active = activePills.has(pill.id);
              const count = pillCounts[pill.id];
              return (
                <button
                  key={pill.id}
                  className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 text-xs transition-colors ${
                    active
                      ? 'border-accent bg-accent/15 font-medium text-accent'
                      : 'border-border/80 bg-surface text-muted hover:bg-surface-secondary hover:text-foreground'
                  }`}
                  type="button"
                  onClick={() => togglePill(pill.id)}
                >
                  <span>{pill.label}</span>
                  <span
                    className={`rounded-full px-1.5 py-0.2 font-mono text-[10px] tabular-nums ${
                      active
                        ? 'bg-accent/20 text-accent'
                        : 'bg-surface-secondary text-muted'
                    }`}
                  >
                    {count}
                  </span>
                </button>
              );
            })}
            {hasAnyFilter ? (
              <Button size="sm" variant="ghost" onPress={resetAllFilters}>
                <RotateCcw className="size-3" />
                重置筛选
              </Button>
            ) : null}
          </div>

          {activeFieldEntries.length > 0 ? (
            <div className="flex flex-wrap items-center gap-1.5 text-xs">
              <span className="inline-flex items-center gap-1 text-muted">
                <Filter className="size-3" />
                字段精筛:
              </span>
              {activeFieldEntries.map(([k, v]) => (
                <span
                  key={k}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-accent/12 px-2 py-0.5 font-mono text-[11px] text-accent"
                >
                  {FIELD_FILTER_LABELS[k]}: {v}
                  <button
                    aria-label={`移除 ${k} 筛选`}
                    className="hover:text-foreground"
                    type="button"
                    onClick={() => clearFieldFilter(k)}
                  >
                    <X className="size-3" />
                  </button>
                </span>
              ))}
            </div>
          ) : null}

          {showColPicker ? (
            <div className="flex flex-wrap items-center gap-2 rounded-xl border border-border bg-surface-secondary/40 px-3 py-2 text-xs">
              <span className="text-muted">显示列:</span>
              {ALL_COLUMNS.map((col) => (
                <label
                  key={col.id}
                  className="inline-flex cursor-pointer items-center gap-1.5 text-foreground"
                >
                  <input
                    checked={visibleCols[col.id]}
                    className="accent-accent"
                    type="checkbox"
                    onChange={(e) =>
                      setVisibleCols((prev) => ({
                        ...prev,
                        [col.id]: e.target.checked,
                      }))
                    }
                  />
                  {col.label}
                </label>
              ))}
            </div>
          ) : null}
        </div>
      ) : null}

      {/* Main Content: Anomalies OR High-Density Request Table */}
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
                <EmptyState.Description>
                  当前链路运行平稳，零异常上报。
                </EmptyState.Description>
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
        <Card className="rounded-2xl">
          <Card.Header className="flex-row flex-wrap items-center justify-between gap-2">
            <Card.Title className="text-base">
              实时请求记录（展示 {filtered.length} / 已接收 {samples.length} 条）
            </Card.Title>
            <span className="text-xs text-muted">
              点击任意行打开「概览 / 压缩与传输链 / 性能瀑布」三标签详情抽屉
            </span>
          </Card.Header>
          <Card.Content>
            {filtered.length === 0 ? (
              <EmptyState className="py-16">
                <EmptyState.Title>
                  {samples.length > 0 ? '没有符合筛选条件的请求' : '等待实时请求…'}
                </EmptyState.Title>
                <EmptyState.Description>
                  {samples.length > 0
                    ? '尝试调整顶部快捷筛选胶囊或清除搜索关键词。'
                    : `发往该 Edge 节点的新请求会即时呈现（当前按需回放本地环形缓冲最近 ${backfillLimit} 条）。`}
                </EmptyState.Description>
              </EmptyState>
            ) : (
              <div className="max-h-[640px] overflow-auto">
                <table className="w-full text-left text-xs">
                  <thead className="sticky top-0 z-10 bg-surface">
                    <tr className="border-b border-border text-[11px] text-muted">
                      {visibleCols.time ? <th className="py-2.5 pr-3 font-medium">时间</th> : null}
                      {visibleCols.status ? <th className="py-2.5 pr-3 font-medium">状态</th> : null}
                      {visibleCols.path ? <th className="py-2.5 pr-3 font-medium">路径与编码</th> : null}
                      {visibleCols.client ? <th className="py-2.5 pr-3 font-medium">客户端 / Key</th> : null}
                      {visibleCols.up ? (
                        <th className="py-2.5 pr-3 text-right font-medium">去程 (原 → 线)</th>
                      ) : null}
                      {visibleCols.down ? (
                        <th className="py-2.5 pr-3 text-right font-medium">回程 (明文 → 客端)</th>
                      ) : null}
                      {visibleCols.perf ? (
                        <th className="py-2.5 pr-3 text-right font-medium">性能 (总 / TTFB)</th>
                      ) : null}
                      {visibleCols.transport ? (
                        <th className="py-2.5 pr-3 text-right font-medium">传输 / RTT</th>
                      ) : null}
                      <th className="py-2.5 text-right font-medium">详情</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-border/60 tabular-nums">
                    {filtered.map((item) => {
                      const isQuic = item.conn_card.transport === 'quic';
                      const clientOut = item.client_out_bytes || item.wire_down_bytes;
                      const isActive = drawerSample?.req_id === item.req_id;
                      return (
                        <tr
                          key={item.req_id}
                          className={`cursor-pointer transition-colors ${
                            isActive
                              ? 'bg-accent/12'
                              : 'hover:bg-surface-secondary/50'
                          }`}
                          onClick={() => {
                            setDrawerSample(item);
                            setDrawerTab('overview');
                          }}
                        >
                          {visibleCols.time ? (
                            <td className="whitespace-nowrap py-2.5 pr-3 font-mono text-muted">
                              {formatTimeShort(item.ts_ms, true)}
                            </td>
                          ) : null}
                          {visibleCols.status ? (
                            <td className="whitespace-nowrap py-2.5 pr-3">
                              <div className="flex items-center gap-1">
                                <Chip
                                  color={
                                    item.status >= 500
                                      ? 'danger'
                                      : item.status >= 400
                                        ? 'warning'
                                        : 'success'
                                  }
                                  size="sm"
                                  variant="soft"
                                >
                                  {item.status}
                                </Chip>
                                {item.retry_409 ? (
                                  <Chip color="warning" size="sm" variant="soft">
                                    409
                                  </Chip>
                                ) : null}
                              </div>
                            </td>
                          ) : null}
                          {visibleCols.path ? (
                            <td className="max-w-[260px] py-2.5 pr-3">
                              <div className="truncate font-mono font-medium text-foreground">
                                {item.method} {item.path}
                              </div>
                              <div className="mt-0.5 flex flex-wrap items-center gap-1 text-[11px]">
                                <span
                                  className={`rounded px-1.5 py-0.2 font-mono ${
                                    item.mode.includes('delta')
                                      ? 'bg-success/15 text-success'
                                      : item.mode.includes('cdc')
                                        ? 'bg-accent/15 text-accent'
                                        : 'bg-surface-secondary text-muted'
                                  }`}
                                >
                                  {item.mode}
                                </span>
                                <span className="rounded bg-surface-secondary px-1.5 py-0.2 font-mono text-muted">
                                  {item.return_encoding}
                                </span>
                                {item.blob_saved_bytes > 0 ? (
                                  <span className="rounded bg-warning/15 px-1.5 py-0.2 font-mono text-warning">
                                    抠图 {formatBytes(item.blob_saved_bytes)}
                                  </span>
                                ) : null}
                              </div>
                            </td>
                          ) : null}
                          {visibleCols.client ? (
                            <td className="max-w-[160px] py-2.5 pr-3">
                              <div className="truncate text-foreground">{item.ua}</div>
                              <div className="truncate font-mono text-[11px] text-muted">
                                {item.key_fp}
                              </div>
                            </td>
                          ) : null}
                          {visibleCols.up ? (
                            <td className="whitespace-nowrap py-2.5 pr-3 text-right">
                              <div>
                                <span className="text-muted">
                                  {formatBytes(item.raw_up_bytes)}
                                </span>{' '}
                                →{' '}
                                <span className="font-semibold text-success">
                                  {formatBytes(item.wire_up_bytes)}
                                </span>
                              </div>
                              <div className="text-[11px] font-medium text-foreground">
                                {formatRatio(item.raw_up_bytes, item.wire_up_bytes)}
                              </div>
                            </td>
                          ) : null}
                          {visibleCols.down ? (
                            <td className="whitespace-nowrap py-2.5 pr-3 text-right">
                              <div>
                                <span className="text-muted">
                                  {formatBytes(item.raw_down_bytes)}
                                </span>{' '}
                                →{' '}
                                <span className="font-medium text-foreground">
                                  {formatBytes(clientOut)}
                                </span>
                              </div>
                              <div className="text-[11px] text-muted">
                                回源 IN {formatBytes(item.wire_down_bytes)}
                              </div>
                            </td>
                          ) : null}
                          {visibleCols.perf ? (
                            <td className="whitespace-nowrap py-2.5 pr-3 text-right">
                              <div
                                className={`font-medium ${
                                  item.timings.total_ms >= 3000
                                    ? 'text-warning'
                                    : 'text-foreground'
                                }`}
                              >
                                {formatDuration(item.timings.total_ms)}
                              </div>
                              <div className="text-[11px] text-muted">
                                TTFB {formatDuration(item.timings.origin_ttfb_ms)}
                              </div>
                            </td>
                          ) : null}
                          {visibleCols.transport ? (
                            <td className="whitespace-nowrap py-2.5 pr-3 text-right">
                              <div className="inline-flex items-center gap-1">
                                <span
                                  className={`rounded px-1.5 py-0.2 font-mono text-[10px] font-medium ${
                                    isQuic
                                      ? 'bg-accent/15 text-accent'
                                      : 'bg-surface-secondary text-muted'
                                  }`}
                                >
                                  {isQuic ? 'QUIC' : 'TCP'}
                                </span>
                                {item.conn_card.retrans_segs > 0 ? (
                                  <span className="inline-flex items-center gap-0.5 text-danger">
                                    <AlertTriangle className="size-3" />
                                    {item.conn_card.retrans_segs}
                                  </span>
                                ) : null}
                              </div>
                              <div className="text-[11px] text-muted">
                                {item.conn_card.rtt_us > 0
                                  ? `${(item.conn_card.rtt_us / 1000).toFixed(1)} ms`
                                  : '—'}
                              </div>
                            </td>
                          ) : null}
                          <td className="whitespace-nowrap py-2.5 text-right">
                            <span className="rounded-lg border border-border px-2 py-1 text-[11px] font-medium text-foreground hover:bg-surface-secondary">
                              详情
                            </span>
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            )}
          </Card.Content>
        </Card>
      )}

      {/* CCHP-Style 3-Tab Slide-Over Request Detail Drawer */}
      {drawerSample ? (
        <div className="fixed inset-0 z-50 flex justify-end bg-black/50 backdrop-blur-[1px]">
          <button
            aria-label="关闭抽屉"
            className="flex-1 cursor-default"
            type="button"
            onClick={() => setDrawerSample(null)}
          />
          <aside
            aria-label="请求详情抽屉"
            className="flex h-full w-full max-w-2xl flex-col border-l border-border bg-background shadow-2xl"
          >
            {/* Drawer Header */}
            <div className="flex items-start justify-between gap-3 border-b border-border px-5 py-4">
              <div className="min-w-0 space-y-1">
                <div className="flex flex-wrap items-center gap-2">
                  <Chip
                    color={
                      drawerSample.status >= 500
                        ? 'danger'
                        : drawerSample.status >= 400
                          ? 'warning'
                          : 'success'
                    }
                    size="sm"
                    variant="soft"
                  >
                    {drawerSample.status}
                  </Chip>
                  <span className="truncate font-mono text-sm font-semibold text-foreground">
                    {drawerSample.method} {drawerSample.path}
                  </span>
                  {drawerSample.retry_409 ? (
                    <Chip color="warning" size="sm" variant="soft">
                      409 自愈 ({drawerSample.retry_reason || 'recovered'})
                    </Chip>
                  ) : null}
                </div>
                <div className="flex flex-wrap items-center gap-2 font-mono text-[11px] text-muted">
                  <span>{new Date(drawerSample.ts_ms).toLocaleString('zh-CN', { hour12: false })}</span>
                  <span>·</span>
                  <span>req: {drawerSample.req_id}</span>
                  <button
                    className="inline-flex items-center gap-1 rounded px-1 py-0.5 text-muted hover:bg-surface-secondary hover:text-foreground"
                    type="button"
                    onClick={() => copyValue('req_id', drawerSample.req_id)}
                  >
                    {copiedKey === 'req_id' ? (
                      <Check className="size-3 text-success" />
                    ) : (
                      <Copy className="size-3" />
                    )}
                    复制
                  </button>
                </div>
              </div>
              <Button
                isIconOnly
                aria-label="关闭详情抽屉"
                size="sm"
                variant="ghost"
                onPress={() => setDrawerSample(null)}
              >
                <X className="size-4" />
              </Button>
            </div>

            {/* Top 3 Hero Summary Tiles + 3-Tab Switcher */}
            {(() => {
              const s = drawerSample;
              const rawTotal = s.raw_up_bytes + s.raw_down_bytes;
              const wireTotal = s.wire_up_bytes + s.wire_down_bytes;
              const savedTotal = Math.max(0, rawTotal - wireTotal);
              const clientOut = s.client_out_bytes || s.wire_down_bytes;
              const isQuic = s.conn_card.transport === 'quic';
              const t = s.timings;
              const overheadMs = Math.max(
                0,
                t.total_ms -
                  (t.read_body_ms +
                    t.blob_scan_ms +
                    t.compress_ms +
                    t.origin_ttfb_ms +
                    t.return_stream_ms),
              );
              const compressPipelineMs = t.read_body_ms + t.blob_scan_ms + t.compress_ms;
              const stages = [
                { label: '1. 读取请求体 (L0)', ms: t.read_body_ms, color: 'var(--chart-1)' },
                { label: '2. Blob 扫描抠图 (L1)', ms: t.blob_scan_ms, color: 'var(--chart-4)' },
                { label: '3. 去程差分压缩 (L2)', ms: t.compress_ms, color: 'var(--chart-2)' },
                { label: '4. 协议封包与调度', ms: overheadMs, color: 'var(--muted)' },
                { label: '5. 回源 TTFB (含验真)', ms: t.origin_ttfb_ms, color: 'var(--chart-3)' },
                { label: '6. 回程流式吐字', ms: t.return_stream_ms, color: 'var(--chart-5)' },
              ];

              return (
                <div className="flex flex-1 flex-col overflow-hidden">
                  <div className="space-y-3 border-b border-border bg-surface-secondary/20 px-5 py-3.5">
                    <div className="grid grid-cols-3 gap-2.5 tabular-nums">
                      <div className="rounded-xl border border-border/70 bg-surface px-3 py-2">
                        <div className="text-[11px] text-muted">本次总省流量</div>
                        <div className="mt-0.5 text-base font-semibold text-success">
                          {formatBytes(savedTotal)}
                        </div>
                        <div className="text-[11px] text-muted">
                          省 {formatSavedPct(rawTotal, wireTotal)}
                        </div>
                      </div>
                      <div className="rounded-xl border border-border/70 bg-surface px-3 py-2">
                        <div className="text-[11px] text-muted">去程压缩比</div>
                        <div className="mt-0.5 text-base font-semibold text-foreground">
                          {formatRatio(s.raw_up_bytes, s.wire_up_bytes)}
                        </div>
                        <div className="text-[11px] text-muted">
                          {formatBytes(s.raw_up_bytes)} → {formatBytes(s.wire_up_bytes)}
                        </div>
                      </div>
                      <div className="rounded-xl border border-border/70 bg-surface px-3 py-2">
                        <div className="text-[11px] text-muted">端到端总耗时</div>
                        <div className="mt-0.5 text-base font-semibold text-foreground">
                          {formatDuration(t.total_ms)}
                        </div>
                        <div className="text-[11px] text-muted">
                          TTFB {formatDuration(t.origin_ttfb_ms)}
                        </div>
                      </div>
                    </div>

                    <Segment
                      aria-label="请求详情标签"
                      selectedKey={drawerTab}
                      size="sm"
                      onSelectionChange={(k) => setDrawerTab(String(k) as DrawerTab)}
                    >
                      <Segment.Item id="overview">概览与 4 段计费</Segment.Item>
                      <Segment.Item id="chain">
                        <span className="inline-flex items-center gap-1">
                          <GitBranch className="size-3" />
                          压缩与传输链
                        </span>
                      </Segment.Item>
                      <Segment.Item id="perf">
                        <span className="inline-flex items-center gap-1">
                          <Timer className="size-3" />
                          性能瀑布
                        </span>
                      </Segment.Item>
                    </Segment>
                  </div>

                  {/* Drawer Scrollable Tab Body */}
                  <div className="flex-1 space-y-4 overflow-y-auto px-5 py-4">
                    {drawerTab === 'overview' ? (
                      <>
                        {/* Metadata with One-Click Filter & Copy (CCHP-style) */}
                        <div className="rounded-2xl border border-border/80 bg-surface p-3.5">
                          <div className="mb-2 text-xs font-semibold text-foreground">
                            请求元信息（点击漏斗图标即刻按该字段精筛）
                          </div>
                          <div className="divide-y divide-border/50 text-xs">
                            <FilterableMetaRow
                              copied={copiedKey === 'path'}
                              label="方法与路径"
                              value={`${s.method} ${s.path}`}
                              onCopy={() => copyValue('path', `${s.method} ${s.path}`)}
                              onFilter={() => applyFieldFilter('path', s.path)}
                            />
                            <FilterableMetaRow
                              copied={copiedKey === 'mode'}
                              label="去程编码模式"
                              value={s.mode}
                              onCopy={() => copyValue('mode', s.mode)}
                              onFilter={() => applyFieldFilter('mode', s.mode)}
                            />
                            <FilterableMetaRow
                              copied={copiedKey === 'ret'}
                              label="回程编码策略"
                              value={s.return_encoding}
                              onCopy={() => copyValue('ret', s.return_encoding)}
                              onFilter={() =>
                                applyFieldFilter('return_encoding', s.return_encoding)
                              }
                            />
                            <FilterableMetaRow
                              copied={copiedKey === 'key'}
                              label="脱敏 Key 指纹"
                              value={s.key_fp}
                              onCopy={() => copyValue('key', s.key_fp)}
                              onFilter={() => applyFieldFilter('key_fp', s.key_fp)}
                            />
                            <FilterableMetaRow
                              copied={copiedKey === 'ua'}
                              label="客户端 User-Agent"
                              value={s.ua}
                              onCopy={() => copyValue('ua', s.ua)}
                              onFilter={() => applyFieldFilter('ua', s.ua)}
                            />
                            <FilterableMetaRow
                              copied={copiedKey === 'trans'}
                              label="回源传输后端"
                              value={isQuic ? 'QUIC origin-link (quinn)' : 'TCP / HTTP (TCP_INFO)'}
                              onCopy={() => copyValue('trans', s.conn_card.transport || 'tcp')}
                              onFilter={() =>
                                applyFieldFilter('transport', s.conn_card.transport || 'tcp')
                              }
                            />
                          </div>
                        </div>

                        {/* 4-Leg Bidirectional Billing Breakdown */}
                        <div className="rounded-2xl border border-border/80 bg-surface p-3.5">
                          <div className="mb-2.5 text-xs font-semibold text-foreground">
                            4 段双向计费逐字节拆解
                          </div>
                          <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 tabular-nums">
                            <MetricTile
                              label="1. 客端 → Edge 入站 (明文)"
                              value={formatBytes(s.raw_up_bytes)}
                            />
                            <MetricTile
                              label="2. Edge → Origin 去程出站"
                              value={`${formatBytes(s.wire_up_bytes)} (${formatRatio(
                                s.raw_up_bytes,
                                s.wire_up_bytes,
                              )} · 抠图省 ${formatBytes(s.blob_saved_bytes)})`}
                            />
                            <MetricTile
                              label="3. Origin → Edge 回源入站"
                              value={`${formatBytes(s.wire_down_bytes)} / 明文 ${formatBytes(
                                s.raw_down_bytes,
                              )}`}
                            />
                            <MetricTile
                              label="4. Edge → 客端 回程出站 (OUT)"
                              value={
                                s.raw_down_bytes > 0
                                  ? `${formatBytes(clientOut)} (省 ${formatSavedPct(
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

                    {drawerTab === 'chain' ? (
                      <>
                        {/* Pipeline Decision Chain */}
                        <div className="rounded-2xl border border-border/80 bg-surface p-3.5 space-y-2.5">
                          <div className="text-xs font-semibold text-foreground">
                            VeloGate 四级瘦身与回程决策链
                          </div>
                          <div className="space-y-2 text-xs">
                            <ChainStep
                              badge={s.blob_saved_bytes > 0 ? '命中抠图' : '无大附件'}
                              color={s.blob_saved_bytes > 0 ? 'success' : 'default'}
                              detail={
                                s.blob_saved_bytes > 0
                                  ? `L1 内容寻址已切除重复附件，直接省去 ${formatBytes(
                                      s.blob_saved_bytes,
                                    )} 上传`
                                  : '未检出需切除的已入库 Base64 / Multipart 大附件'
                              }
                              title="L1 附件内容寻址抠图"
                            />
                            <ChainStep
                              badge={s.mode}
                              color={
                                s.mode.includes('delta') || s.mode.includes('cdc')
                                  ? 'accent'
                                  : 'default'
                              }
                              detail={describeUpMode(s)}
                              title="L2 去程差分 / 分块决策"
                            />
                            <ChainStep
                              badge={s.retry_409 ? '409 自愈重发' : '首发一次命中'}
                              color={s.retry_409 ? 'warning' : 'success'}
                              detail={
                                s.retry_409
                                  ? `Origin 返回 409 (${
                                      s.retry_reason || 'cache-miss'
                                    })，Edge 已静默自愈补传，客户端零报错`
                                  : 'Origin 全文 SHA-256 逐字节验真通过，零重试'
                              }
                              title="L3 验真与 409 自愈状态"
                            />
                            <ChainStep
                              badge={s.return_encoding}
                              color={
                                s.return_encoding.includes('->') ? 'accent' : 'success'
                              }
                              detail={describeReturnMode(s.return_encoding)}
                              title="回程单/双向自适应策略"
                            />
                          </div>
                        </div>

                        {/* Real QUIC / TCP_INFO Connection Card */}
                        <div className="rounded-2xl border border-border/80 bg-surface p-3.5 space-y-3">
                          <div className="flex items-center justify-between gap-2">
                            <div className="flex items-center gap-1.5 text-xs font-semibold text-foreground">
                              <Wifi className="size-4 text-accent" />
                              {isQuic
                                ? '回源 QUIC (quinn) 真实连接流量卡'
                                : '回源 TCP_INFO 真实连接流量卡'}
                            </div>
                            <div className="flex items-center gap-1.5">
                              <Chip color={isQuic ? 'accent' : 'default'} size="sm" variant="soft">
                                {isQuic ? 'QUIC' : 'TCP'}
                              </Chip>
                              <Chip
                                color={
                                  s.conn_card.scope === 'per_request' ? 'success' : 'warning'
                                }
                                size="sm"
                                variant="soft"
                              >
                                {s.conn_card.scope === 'per_request' ? '精确单请求' : '多路复用'}
                              </Chip>
                            </div>
                          </div>
                          <div className="grid grid-cols-2 gap-2.5 text-xs tabular-nums">
                            <MetricTile
                              label={isQuic ? '隧道复用 (免握手)' : '连接复用 (免握手)'}
                              value={
                                isQuic
                                  ? s.conn_card.connection_reused
                                    ? '是 (QUIC 长连接复用)'
                                    : '否 (新建 QUIC 隧道)'
                                  : s.conn_card.connection_reused
                                    ? '是 (Keep-Alive)'
                                    : '否 (新建连接)'
                              }
                            />
                            <MetricTile
                              label={isQuic ? 'QUIC 路径 RTT' : '内核 TCP RTT'}
                              value={
                                s.conn_card.rtt_us > 0
                                  ? `${(s.conn_card.rtt_us / 1000).toFixed(2)} ms`
                                  : '—'
                              }
                            />
                            <MetricTile
                              label={
                                isQuic
                                  ? 'L3 出站估算 (含 IP+UDP 头)'
                                  : 'L3 出站估算 (含 IP+TCP 头)'
                              }
                              value={formatBytes(s.conn_card.l3_out_est)}
                            />
                            <MetricTile
                              label="origin-link 上行 (应用层)"
                              value={formatBytes(s.conn_card.origin_link_up_bytes)}
                            />
                            <MetricTile
                              label={isQuic ? 'UDP 出 / 入站实测' : 'TCP 出 / 入站净荷'}
                              value={`${formatBytes(s.conn_card.tcp_out_bytes)} / ${formatBytes(
                                s.conn_card.tcp_in_bytes,
                              )}`}
                            />
                            <MetricTile
                              label={isQuic ? '出 / 入站 UDP 数据报' : '出 / 入站总段数'}
                              value={`${s.conn_card.segs_out} / ${s.conn_card.segs_in}`}
                            />
                            <MetricTile
                              label={isQuic ? 'TX STREAM / ACK 帧' : '数据段 / 纯 ACK 估算'}
                              value={`${s.conn_card.data_segs_out} / ${s.conn_card.pure_ack_est}`}
                            />
                            <MetricTile
                              danger={s.conn_card.retrans_segs > 0}
                              label={
                                isQuic
                                  ? 'QUIC 丢包重传 (双倍计费预警)'
                                  : 'TCP 重传段数 (双倍计费预警)'
                              }
                              value={`${s.conn_card.retrans_segs}`}
                            />
                          </div>
                        </div>
                      </>
                    ) : null}

                    {drawerTab === 'perf' ? (
                      <>
                        {/* Top 3 Performance Summary */}
                        <div className="grid grid-cols-3 gap-2.5 text-xs tabular-nums">
                          <MetricTile
                            label="Edge 压缩管线 (L0+L1+L2)"
                            value={formatDuration(compressPipelineMs)}
                          />
                          <MetricTile
                            label="回源 TTFB (含验真与首字)"
                            value={formatDuration(t.origin_ttfb_ms)}
                          />
                          <MetricTile
                            label="回程流式吐字"
                            value={formatDuration(t.return_stream_ms)}
                          />
                        </div>

                        {/* Unified Stacked Proportion Bar (CCHP-style) */}
                        <div className="space-y-3 rounded-2xl border border-border/80 bg-surface p-4 text-xs tabular-nums">
                          <div className="flex items-center justify-between">
                            <span className="font-semibold text-foreground">
                              耗时分解（总计 {formatDuration(t.total_ms)}）
                            </span>
                            <span className="text-muted">
                              Edge 自身开销占比{' '}
                              {t.total_ms > 0
                                ? `${((compressPipelineMs / t.total_ms) * 100).toFixed(2)}%`
                                : '0%'}
                            </span>
                          </div>
                          <div className="flex h-3 w-full overflow-hidden rounded-full bg-surface-secondary">
                            {stages.map((st) => {
                              const pct =
                                t.total_ms > 0 ? (st.ms / t.total_ms) * 100 : 0;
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
                              const pct =
                                t.total_ms > 0
                                  ? Math.min(100, (st.ms / t.total_ms) * 100)
                                  : 0;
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
              );
            })()}
          </aside>
        </div>
      ) : null}
    </div>
  );
}

const FIELD_FILTER_LABELS: Record<keyof FieldFilters, string> = {
  path: '路径',
  mode: '去程模式',
  return_encoding: '回程编码',
  key_fp: 'Key',
  ua: 'UA',
  transport: '传输',
};

function formatDuration(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return '0 ms';
  if (ms >= 1000) return `${(ms / 1000).toFixed(2)} s`;
  return `${ms < 10 ? ms.toFixed(2) : ms.toFixed(0)} ms`;
}

function describeUpMode(s: LiveTraceSample): string {
  if (s.mode.includes('delta')) {
    return `命中多基准 Zstd Prefix Delta，去程 ${formatBytes(
      s.raw_up_bytes,
    )} 压缩至 ${formatBytes(s.wire_up_bytes)}（${formatRatio(
      s.raw_up_bytes,
      s.wire_up_bytes,
    )}）`;
  }
  if (s.mode.includes('cdc')) {
    return `触发 FastCDC 内容寻址分块混合引擎（冷启动共享提示词 / 超 4M 窗口 / 中段编辑），压缩至 ${formatBytes(
      s.wire_up_bytes,
    )}`;
  }
  if (s.mode.includes('zstd')) {
    return `首轮或整包 Zstd 压缩并写入双端缓存基准，压缩至 ${formatBytes(
      s.wire_up_bytes,
    )}`;
  }
  if (s.mode === 'passthrough') {
    return '请求体小于压缩阈值或非写方法，走零开销直通路径';
  }
  return `编码模式：${s.mode}`;
}

function describeReturnMode(enc: string): string {
  if (enc.includes('zstd') && enc.includes('->gzip')) {
    return '双向计费模式：Origin 用静态字典 zstd(sse-v1) 省回程 IN，Edge 实时流式转码 gzip (Z_SYNC_FLUSH) 省回程 OUT';
  }
  if (enc.includes('zstd') && enc.includes('->raw')) {
    return '双向计费模式：Origin 用 zstd(sse-v1) 压缩回程省 IN，Edge 实时解压为明文兼容未加白名单客户端';
  }
  if (enc === 'gzip' || enc === 'br' || enc === 'zstd') {
    return `回程直通 ${enc} 流式压缩，客户端原生支持并已通过 Trailer/RespStats 精确核算压缩前明文字节`;
  }
  return `回程原样透传（${enc}）`;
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
  return (
    <div className="flex items-center justify-between gap-3 py-2">
      <span className="shrink-0 text-muted">{label}</span>
      <div className="flex min-w-0 items-center gap-1.5">
        <span className="truncate font-mono text-foreground" title={value}>
          {value}
        </span>
        <button
          aria-label={`按此${label}筛选`}
          className="shrink-0 rounded p-1 text-muted hover:bg-accent/15 hover:text-accent"
          title={`按此${label}筛选`}
          type="button"
          onClick={onFilter}
        >
          <Filter className="size-3" />
        </button>
        <button
          aria-label={`复制${label}`}
          className="shrink-0 rounded p-1 text-muted hover:bg-surface-secondary hover:text-foreground"
          title="复制"
          type="button"
          onClick={onCopy}
        >
          {copied ? (
            <Check className="size-3 text-success" />
          ) : (
            <Copy className="size-3" />
          )}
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
