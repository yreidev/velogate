import { Button, Card, Chip, Input } from '@heroui/react';
import { useQuery } from '@tanstack/react-query';
import {
  Activity,
  ArrowDownUp,
  Coins,
  Download,
  Gauge,
  Network,
  RefreshCw,
  Server,
} from 'lucide-react';
import { useState } from 'react';
import { AreaChart, BarChart, EmptyState, KPI, Segment, TrendChip } from '../components/ui';
import {
  api,
  buildOverviewReportCsv,
  formatBytes,
  formatDeltaPct,
  formatRatio,
  formatSavedPct,
  formatTimeShort,
  nodeLabel,
} from '../lib/api';
import { useI18n } from '../lib/i18n';

const PRICE_STORAGE_KEY = 'vg_unit_price_per_gib';

type ChartMode = 'upload' | 'download' | 'health';

export function OverviewPage() {
  const { lang, bi } = useI18n();
  const [range, setRange] = useState<'1h' | '24h' | '7d' | '30d'>('24h');
  const [selectedGroup, setSelectedGroup] = useState<string>('');
  const [selectedNodeId, setSelectedNodeId] = useState<string>('');
  const [chartMode, setChartMode] = useState<ChartMode>('upload');
  const [showHostNic, setShowHostNic] = useState(false);
  const [showPriceCalc, setShowPriceCalc] = useState(false);
  const [unitPrice, setUnitPrice] = useState<string>(() => {
    try {
      return localStorage.getItem(PRICE_STORAGE_KEY) ?? '';
    } catch {
      return '';
    }
  });
  const handlePriceChange = (val: string) => {
    setUnitPrice(val);
    try {
      if (val.trim()) localStorage.setItem(PRICE_STORAGE_KEY, val.trim());
      else localStorage.removeItem(PRICE_STORAGE_KEY);
    } catch {
      // ignore storage errors
    }
  };

  const { data: allNodesData } = useQuery({
    queryKey: ['nodes'],
    queryFn: api.nodes,
    refetchInterval: 15_000,
  });
  const allNodes = allNodesData?.nodes ?? [];

  const { data, isLoading, isFetching, refetch } = useQuery({
    queryKey: ['overview', range, selectedGroup, selectedNodeId],
    queryFn: () =>
      api.overview(range, {
        group: selectedGroup || undefined,
        nodeId: selectedNodeId || undefined,
      }),
    refetchInterval: 15_000,
  });

  const groups = data?.groups ?? [];
  const hasUngrouped = allNodes.some((n) => !(n.group_name ?? '').trim());
  const selectableNodes = allNodes.filter((n) => {
    if (!selectedGroup) return true;
    if (selectedGroup === '__ungrouped__') return !(n.group_name ?? '').trim();
    return (n.group_name ?? '').trim() === selectedGroup;
  });

  const totals = data?.totals;
  const prev = data?.prev_totals;
  const totalRaw = (totals?.raw_up_bytes ?? 0) + (totals?.raw_down_bytes ?? 0);
  const totalWire = (totals?.wire_up_bytes ?? 0) + (totals?.wire_down_bytes ?? 0);
  const savedBytes = Math.max(0, totalRaw - totalWire);

  const prevTotalRaw = (prev?.raw_up_bytes ?? 0) + (prev?.raw_down_bytes ?? 0);
  const prevTotalWire = (prev?.wire_up_bytes ?? 0) + (prev?.wire_down_bytes ?? 0);
  const prevSavedBytes = Math.max(0, prevTotalRaw - prevTotalWire);

  const rawDelta = formatDeltaPct(totalRaw, prevTotalRaw);
  const savedDelta = formatDeltaPct(savedBytes, prevSavedBytes);
  const reqDelta = formatDeltaPct(totals?.req_count ?? 0, prev?.req_count ?? 0);

  const vgL3OutTotal = (totals?.origin_l3_out_est_bytes ?? 0) + (totals?.client_out_bytes ?? 0);
  const nicTxTotal = totals?.nic_tx_bytes ?? 0;
  const vgNicSharePct = nicTxTotal > 0 ? Math.min(100, (vgL3OutTotal / nicTxTotal) * 100) : 0;
  const hasSteadyStats =
    (totals?.steady_raw_up_bytes ?? 0) > 0 && (totals?.steady_wire_up_bytes ?? 0) > 0;

  const chartData = (data?.series ?? []).map((p) => ({
    time: formatTimeShort(p.bucket_ts, false),
    rawUpKiB: Number((p.raw_up_bytes / 1024).toFixed(2)),
    wireUpKiB: Number((p.wire_up_bytes / 1024).toFixed(2)),
    l3EstKiB: Number(((p.origin_l3_out_est_bytes + (p.client_out_bytes ?? 0)) / 1024).toFixed(2)),
    nicTxKiB: Number((p.nic_tx_bytes / 1024).toFixed(2)),
    rawDownKiB: Number((p.raw_down_bytes / 1024).toFixed(2)),
    clientOutKiB: Number(((p.client_out_bytes || p.wire_down_bytes) / 1024).toFixed(2)),
    wireDownKiB: Number((p.wire_down_bytes / 1024).toFixed(2)),
    retry409: p.retry_409_count,
    retrans: p.origin_retrans_segs ?? 0,
  }));

  // Sparkline series for the 4 KPI cards (last 24 points)
  const sparkSlice = (data?.series ?? []).slice(-24);
  const sparkRaw = sparkSlice.map((p) => p.raw_up_bytes + p.raw_down_bytes);
  const sparkWire = sparkSlice.map((p) => p.wire_up_bytes + p.wire_down_bytes);
  const sparkRatio = sparkSlice.map((p) =>
    p.wire_up_bytes > 0 ? p.raw_up_bytes / p.wire_up_bytes : 1,
  );
  const sparkVgOut = sparkSlice.map((p) => p.origin_l3_out_est_bytes + (p.client_out_bytes ?? 0));

  // Proportional savings breakdown segments
  const blobSaved = totals?.blob_saved_bytes ?? 0;
  const upTotalSaved = Math.max(0, (totals?.raw_up_bytes ?? 0) - (totals?.wire_up_bytes ?? 0));
  const deltaSaved = Math.max(0, upTotalSaved - blobSaved);
  const downSaved = Math.max(0, (totals?.raw_down_bytes ?? 0) - (totals?.wire_down_bytes ?? 0));
  const breakdownSegments = [
    {
      id: 'delta',
      label: bi('多轮对话增量压缩', 'Context Delta / Chunk Dedup'),
      bytes: deltaSaved,
      color: 'var(--chart-1)',
    },
    {
      id: 'blob',
      label: bi('重复附件去重', 'Attachment Dedup'),
      bytes: blobSaved,
      color: 'var(--chart-4)',
    },
    {
      id: 'down',
      label: bi('下行响应流压缩', 'Response Stream Compression'),
      bytes: downSaved,
      color: 'var(--chart-2)',
    },
    {
      id: 'wire',
      label: bi('实际网络传输', 'Actual Network Traffic'),
      bytes: totalWire,
      color: 'var(--chart-3)',
    },
  ].filter((s) => s.bytes > 0);
  const breakdownSum = breakdownSegments.reduce((acc, s) => acc + s.bytes, 0);

  // Support per-node unit_price_per_gib with global default fallback
  const parsedPrice = Number.parseFloat(unitPrice);
  const defaultUnitPrice = Number.isFinite(parsedPrice) && parsedPrice > 0 ? parsedPrice : null;
  const hasPerNodePricing = (data?.leaderboard ?? []).some(
    (r) => typeof r.unit_price_per_gib === 'number' && r.unit_price_per_gib > 0,
  );
  const estimatedMoneySaved = (() => {
    if (!hasPerNodePricing && defaultUnitPrice === null) return null;
    let sum = 0;
    let pricedAny = false;
    for (const r of data?.leaderboard ?? []) {
      const p =
        typeof r.unit_price_per_gib === 'number' && r.unit_price_per_gib > 0
          ? r.unit_price_per_gib
          : defaultUnitPrice;
      if (p !== null) {
        const nodeSaved = Math.max(
          0,
          r.raw_up_bytes + r.raw_down_bytes - (r.wire_up_bytes + r.wire_down_bytes),
        );
        sum += (nodeSaved / (1024 * 1024 * 1024)) * p;
        pricedAny = true;
      }
    }
    if (!pricedAny && defaultUnitPrice !== null) {
      return (savedBytes / (1024 * 1024 * 1024)) * defaultUnitPrice;
    }
    return pricedAny ? sum : null;
  })();

  const currencySym = lang === 'en' ? '$' : '¥';

  const lbChartData = (data?.leaderboard ?? []).slice(0, 8).map((n) => ({
    name: nodeLabel(n),
    rawMiB: Number((n.raw_up_bytes / (1024 * 1024)).toFixed(3)),
    wireMiB: Number((n.wire_up_bytes / (1024 * 1024)).toFixed(3)),
  }));

  const handleExportCsv = () => {
    if (!data) return;
    const csv = buildOverviewReportCsv(data, defaultUnitPrice);
    const blob = new Blob([csv], { type: 'text/csv;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    const scope = selectedNodeId || selectedGroup || 'all';
    a.download = `velogate-billing-${range}-${scope}-${Date.now()}.csv`;
    a.click();
    URL.revokeObjectURL(url);
  };

  return (
    <div className="mx-auto flex max-w-7xl flex-col gap-5 px-5 py-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <p className="text-sm text-muted">
            {bi(
              '对比压缩前后原始流量、实际网络传输与外网网卡出口，支持按分组/节点下钻核算真实带宽与费用节省。',
              'Compare raw traffic, compressed transfer, and measured network egress—drill down by group or node to verify bandwidth and cost savings.',
            )}
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {groups.length > 0 ? (
            <select
              aria-label={bi('按分组筛选', 'Filter by group')}
              className="h-8 rounded-lg border border-border bg-surface px-2.5 text-xs text-foreground"
              value={selectedGroup}
              onChange={(e) => {
                setSelectedGroup(e.target.value);
                setSelectedNodeId('');
              }}
            >
              <option value="">{bi('全部分组', 'All Groups')}</option>
              {groups.map((g) => (
                <option key={g} value={g}>
                  {g}
                </option>
              ))}
              {hasUngrouped ? (
                <option value="__ungrouped__">{bi('未分组', 'Ungrouped')}</option>
              ) : null}
            </select>
          ) : null}

          {selectableNodes.length > 1 ? (
            <select
              aria-label={bi('按节点下钻', 'Filter by node')}
              className="h-8 rounded-lg border border-border bg-surface px-2.5 text-xs text-foreground"
              value={selectedNodeId}
              onChange={(e) => setSelectedNodeId(e.target.value)}
            >
              <option value="">
                {bi('全部节点', 'All Nodes')} ({selectableNodes.length})
              </option>
              {selectableNodes.map((n) => (
                <option key={n.id} value={n.id}>
                  {nodeLabel(n)}
                </option>
              ))}
            </select>
          ) : null}

          <Segment
            aria-label={bi('时间范围', 'Time range')}
            selectedKey={range}
            size="sm"
            onSelectionChange={(k) => setRange(String(k) as '1h' | '24h' | '7d' | '30d')}
          >
            <Segment.Item id="1h">{bi('近 1 小时', '1H')}</Segment.Item>
            <Segment.Item id="24h">{bi('近 24 小时', '24H')}</Segment.Item>
            <Segment.Item id="7d">{bi('近 7 天', '7D')}</Segment.Item>
            <Segment.Item id="30d">{bi('近 30 天', '30D')}</Segment.Item>
          </Segment>

          <Button
            isDisabled={!data || (data.leaderboard?.length ?? 0) === 0}
            size="sm"
            variant="secondary"
            onPress={handleExportCsv}
          >
            <Download className="size-3.5" />
            {bi('导出账单', 'Export CSV')}
          </Button>

          <Button isDisabled={isFetching} size="sm" variant="secondary" onPress={() => refetch()}>
            <RefreshCw className={`size-3.5 ${isFetching ? 'animate-spin' : ''}`} />
            {bi('刷新', 'Refresh')}
          </Button>
        </div>
      </div>

      {/* 4 KPI Cards */}
      <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 xl:grid-cols-4">
        <KPI className="rounded-2xl">
          <KPI.Header>
            <KPI.Title className="flex items-center gap-1.5">
              <ArrowDownUp className="size-3.5 text-muted" />
              {bi('原始业务总流量', 'Total Raw Traffic')}
            </KPI.Title>
          </KPI.Header>
          <KPI.Content className="flex-col items-stretch gap-2">
            <div className="flex items-center justify-between gap-2">
              <div className="text-2xl font-semibold tracking-tight text-foreground tabular-nums">
                {formatBytes(totalRaw)}
              </div>
              <Chip color="default" size="sm" variant="soft">
                {(totals?.req_count ?? 0).toLocaleString()} {bi('请求', 'reqs')}
              </Chip>
            </div>
            <MiniSparkline color="var(--chart-1)" values={sparkRaw} />
          </KPI.Content>
          <KPI.Footer className="text-xs text-muted tabular-nums">
            {bi('上行', 'Up')} {formatBytes(totals?.raw_up_bytes ?? 0)} · {bi('下行', 'Down')}{' '}
            {formatBytes(totals?.raw_down_bytes ?? 0)}
            {rawDelta ? ` · ${bi('环比', 'vs prev')} ${rawDelta}` : ''}
          </KPI.Footer>
        </KPI>

        <KPI className="rounded-2xl">
          <KPI.Header>
            <KPI.Title className="flex items-center gap-1.5">
              <Gauge className="size-3.5 text-muted" />
              {bi('压缩后实际传输', 'Actual Compressed Transfer')}
            </KPI.Title>
          </KPI.Header>
          <KPI.Content className="flex-col items-stretch gap-2">
            <div className="flex items-center justify-between gap-2">
              <div className="text-2xl font-semibold tracking-tight text-foreground tabular-nums">
                {formatBytes(totalWire)}
              </div>
              <TrendChip trend="up">
                {bi('省', 'Saved')} {formatSavedPct(totalRaw, totalWire)}
              </TrendChip>
            </div>
            <MiniSparkline color="var(--chart-2)" values={sparkWire} />
          </KPI.Content>
          <KPI.Footer className="text-xs text-muted tabular-nums">
            {bi('增量命中', 'Delta hits')} {totals?.delta_hits ?? 0} · {bi('附件去重', 'Assets')}{' '}
            {formatBytes(totals?.blob_saved_bytes ?? 0)}
            {reqDelta ? ` · ${bi('请求环比', 'Reqs')} ${reqDelta}` : ''}
          </KPI.Footer>
        </KPI>

        <KPI className="rounded-2xl">
          <KPI.Header>
            <KPI.Title className="flex items-center gap-1.5">
              <Activity className="size-3.5 text-muted" />
              {bi('上行压缩比（综合 / 稳态）', 'Upload Ratio (Overall / Steady)')}
            </KPI.Title>
          </KPI.Header>
          <KPI.Content className="flex-col items-stretch gap-2">
            <div className="flex items-center justify-between gap-2">
              <div className="text-2xl font-semibold tracking-tight text-foreground tabular-nums">
                {formatRatio(totals?.raw_up_bytes ?? 0, totals?.wire_up_bytes ?? 0)}
              </div>
              <Chip color="success" size="sm" variant="soft">
                {hasSteadyStats
                  ? `${bi('稳态', 'Steady')} ${formatRatio(
                      totals?.steady_raw_up_bytes ?? 0,
                      totals?.steady_wire_up_bytes ?? 0,
                    )}`
                  : `${bi('已省', 'Saved')} ${formatBytes(savedBytes)}`}
              </Chip>
            </div>
            <MiniSparkline color="var(--chart-4)" values={sparkRatio} />
          </KPI.Content>
          <KPI.Footer className="text-xs text-muted tabular-nums">
            {bi('累计节省', 'Saved')} {formatBytes(savedBytes)}
            {savedDelta ? ` (${bi('环比', 'vs prev')} ${savedDelta})` : ''} ·{' '}
            {bi('回源出站', 'Origin OUT')} {formatBytes(totals?.origin_l3_out_est_bytes ?? 0)}
          </KPI.Footer>
        </KPI>

        <KPI className="rounded-2xl">
          <KPI.Header>
            <KPI.Title className="flex items-center gap-1.5">
              <Network className="size-3.5 text-muted" />
              {bi('VeloGate 出口 vs 整机网卡', 'VeloGate Egress vs Host NIC')}
            </KPI.Title>
          </KPI.Header>
          <KPI.Content className="flex-col items-stretch gap-2">
            <div className="flex items-center justify-between gap-2">
              <div className="text-2xl font-semibold tracking-tight text-foreground tabular-nums">
                {formatBytes(vgL3OutTotal)}
              </div>
              <Chip
                color={(totals?.origin_retrans_segs ?? 0) > 5 ? 'warning' : 'success'}
                size="sm"
                variant="soft"
              >
                {bi('在线', 'Online')} {data?.online_nodes ?? 0}/{data?.total_nodes ?? 0}
              </Chip>
            </div>
            <MiniSparkline color="var(--chart-3)" values={sparkVgOut} />
          </KPI.Content>
          <KPI.Footer className="text-xs text-muted tabular-nums">
            {bi('整机出站', 'Host TX')} {formatBytes(nicTxTotal)}
            {nicTxTotal > 0 ? ` (${bi('占比', 'Share')} ${vgNicSharePct.toFixed(1)}%)` : ''} ·{' '}
            {bi('缓存补传', 'Retries')} {totals?.retry_409_count ?? 0} · {bi('重传', 'Retrans')}{' '}
            {totals?.origin_retrans_segs ?? 0}
          </KPI.Footer>
        </KPI>
      </div>

      {/* Savings Contribution Breakdown Bar + Blended Cost Estimator */}
      {breakdownSum > 0 ? (
        <Card className="rounded-2xl">
          <Card.Content className="space-y-2.5 py-3.5">
            <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
              <div className="flex flex-wrap items-center gap-2">
                <span className="font-medium text-foreground">
                  {bi('流量节省构成（总原始流量', 'Savings Breakdown (Raw')}{' '}
                  {formatBytes(breakdownSum)} · {bi('累计节省', 'Saved')}{' '}
                  <span className="text-success">{formatBytes(savedBytes)}</span>
                  {bi('）', ')')}
                </span>
                {estimatedMoneySaved !== null ? (
                  <Chip color="success" size="sm" variant="soft">
                    <Coins className="size-3" />
                    {bi(
                      `预估省 ${currencySym}${estimatedMoneySaved.toFixed(2)}`,
                      `Est. saved ${currencySym}${estimatedMoneySaved.toFixed(2)}`,
                    )}
                    {hasPerNodePricing ? bi('（含节点独立单价）', ' (per-node)') : ''}
                  </Chip>
                ) : null}
                <Button size="sm" variant="ghost" onPress={() => setShowPriceCalc((v) => !v)}>
                  <Coins className="size-3" />
                  {showPriceCalc
                    ? bi('收起单价', 'Hide Price')
                    : bi('默认流量单价', 'Default Unit Price')}
                </Button>
              </div>
              <div className="flex flex-wrap items-center gap-3 text-muted tabular-nums">
                {breakdownSegments.map((seg) => {
                  const pct = (seg.bytes / breakdownSum) * 100;
                  return (
                    <span key={seg.id} className="inline-flex items-center gap-1.5">
                      <span
                        className="size-2 rounded-full"
                        style={{ backgroundColor: seg.color }}
                      />
                      <span>{seg.label}</span>
                      <span className="font-medium text-foreground">
                        {formatBytes(seg.bytes)} ({pct >= 10 ? pct.toFixed(0) : pct.toFixed(1)}%)
                      </span>
                    </span>
                  );
                })}
              </div>
            </div>
            {showPriceCalc ? (
              <div className="flex flex-wrap items-center gap-2 rounded-xl bg-surface-secondary/40 px-3 py-2 text-xs">
                <span className="text-muted">
                  {bi(
                    '默认流量单价（元/GiB；未在节点单独设价时使用）：',
                    'Default price per GiB (used when node has no custom price):',
                  )}
                </span>
                <Input
                  aria-label={bi('默认每 GiB 流量单价', 'Default unit price per GiB')}
                  className="h-7 w-28"
                  min="0"
                  placeholder={bi('如 0.80', 'e.g. 0.09')}
                  step="0.01"
                  type="number"
                  value={unitPrice}
                  onChange={(e) => handlePriceChange(e.target.value)}
                />
                {estimatedMoneySaved !== null ? (
                  <span className="font-medium text-success">
                    {bi(
                      `当前范围节省 ${(savedBytes / (1024 * 1024 * 1024)).toFixed(2)} GiB，约节省 ${currencySym}${estimatedMoneySaved.toFixed(2)}`,
                      `Saved ${(savedBytes / (1024 * 1024 * 1024)).toFixed(2)} GiB ≈ ${currencySym}${estimatedMoneySaved.toFixed(2)}`,
                    )}
                  </span>
                ) : null}
              </div>
            ) : null}
            <div className="flex h-2.5 w-full overflow-hidden rounded-full bg-surface-secondary">
              {breakdownSegments.map((seg) => {
                const pct = (seg.bytes / breakdownSum) * 100;
                return (
                  <div
                    key={seg.id}
                    className="h-full transition-all first:rounded-l-full last:rounded-r-full"
                    style={{
                      width: `${Math.max(pct, 1.2)}%`,
                      backgroundColor: seg.color,
                    }}
                    title={`${seg.label}: ${formatBytes(seg.bytes)} (${pct.toFixed(1)}%)`}
                  />
                );
              })}
            </div>
          </Card.Content>
        </Card>
      ) : null}

      {/* Main Multi-View Trend Chart + Per-Node Bar Chart */}
      <div className="grid grid-cols-1 gap-4 lg:grid-cols-3">
        <Card className="rounded-2xl lg:col-span-2">
          <Card.Header className="flex-row flex-wrap items-start justify-between gap-3">
            <div className="space-y-1">
              <Card.Title className="text-base">
                {chartMode === 'upload'
                  ? bi(
                      '上行流量趋势：压缩前 vs 压缩后 vs 实测出口（KiB）',
                      'Upload Trend: Raw vs Compressed vs Measured Egress (KiB)',
                    )
                  : chartMode === 'download'
                    ? bi(
                        '下行响应趋势：原始下行 vs 压缩后返客端 vs 源站入站（KiB）',
                        'Download Trend: Raw vs Client Egress vs Origin Inbound (KiB)',
                      )
                    : bi(
                        '链路健康趋势：缓存补传次数 vs 回源丢包重传',
                        'Link Health Trend: Cache Retries vs Origin Retransmits',
                      )}
              </Card.Title>
              <Card.Description>
                {bi(
                  '按时间窗自动统一采样（1h 按分钟 / 24h 按 5 分钟 / 7d·30d 按小时），支持多维度切换。',
                  'Uniformly resampled per range (1h: 1m, 24h: 5m, 7d/30d: 1h) with multi-metric switching.',
                )}
              </Card.Description>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <Segment
                aria-label={bi('图表指标视图', 'Chart metric view')}
                selectedKey={chartMode}
                size="sm"
                onSelectionChange={(k) => setChartMode(String(k) as ChartMode)}
              >
                <Segment.Item id="upload">{bi('上行对比', 'Upload')}</Segment.Item>
                <Segment.Item id="download">{bi('下行响应', 'Download')}</Segment.Item>
                <Segment.Item id="health">{bi('补传/重传', 'Health')}</Segment.Item>
              </Segment>
              {chartMode === 'upload' ? (
                <Button
                  size="sm"
                  variant={showHostNic ? 'primary' : 'secondary'}
                  onPress={() => setShowHostNic((v) => !v)}
                >
                  {showHostNic ? bi('隐藏整机网卡', 'Hide NIC') : bi('对照整机网卡', 'Host NIC')}
                </Button>
              ) : null}
            </div>
          </Card.Header>
          <Card.Content className="space-y-3">
            <div className="flex flex-wrap items-center gap-3 text-xs text-muted">
              {chartMode === 'upload' ? (
                <>
                  <LegendDot color="var(--chart-1)" label={bi('压缩前上行', 'Raw Upload')} />
                  <LegendDot color="var(--chart-2)" label={bi('压缩后传输', 'Compressed')} />
                  <LegendDot color="var(--chart-3)" label={bi('实测网络出口', 'Measured Egress')} />
                  {showHostNic ? (
                    <LegendDot color="var(--chart-4)" label={bi('整机网卡出口', 'Host NIC TX')} />
                  ) : null}
                </>
              ) : chartMode === 'download' ? (
                <>
                  <LegendDot color="var(--chart-1)" label={bi('原始下行响应', 'Raw Download')} />
                  <LegendDot color="var(--chart-2)" label={bi('返客户端出站', 'Client Out')} />
                  <LegendDot color="var(--chart-4)" label={bi('源站回传入站', 'Origin In')} />
                </>
              ) : (
                <>
                  <LegendDot color="var(--chart-4)" label={bi('缓存补传 (409)', 'Cache Retries')} />
                  <LegendDot color="var(--chart-5)" label={bi('丢包重传段数', 'Retransmits')} />
                </>
              )}
            </div>

            {isLoading ? (
              <div className="flex h-64 items-center justify-center text-sm text-muted">
                {bi('正在加载预聚合账单数据…', 'Loading pre-aggregated billing telemetry…')}
              </div>
            ) : chartData.length === 0 ? (
              <EmptyState className="py-12">
                <EmptyState.Title>
                  {bi('暂无聚合流量记录', 'No aggregated traffic yet')}
                </EmptyState.Title>
                <EmptyState.Description>
                  {bi(
                    '接入前置 Edge 节点并产生 AI API 流量后，60 秒预聚合曲线将自动呈现。',
                    'Onboard an Edge node and route AI API traffic to populate 60-second rollup charts.',
                  )}
                </EmptyState.Description>
              </EmptyState>
            ) : chartMode === 'upload' ? (
              <AreaChart data={chartData} height={260}>
                <AreaChart.Grid vertical={false} />
                <AreaChart.XAxis dataKey="time" minTickGap={24} tickMargin={8} />
                <AreaChart.YAxis width={54} />
                <AreaChart.Area
                  dataKey="rawUpKiB"
                  fill="var(--chart-1)"
                  fillOpacity={0.14}
                  name={bi('压缩前上行 (KiB)', 'Raw Upload (KiB)')}
                  stroke="var(--chart-1)"
                  strokeWidth={2}
                  type="monotone"
                />
                <AreaChart.Area
                  dataKey="wireUpKiB"
                  fill="var(--chart-2)"
                  fillOpacity={0.22}
                  name={bi('压缩后传输 (KiB)', 'Compressed (KiB)')}
                  stroke="var(--chart-2)"
                  strokeWidth={2}
                  type="monotone"
                />
                <AreaChart.Area
                  dataKey="l3EstKiB"
                  fill="var(--chart-3)"
                  fillOpacity={0.12}
                  name={bi('实测网络出口 (KiB)', 'Measured Egress (KiB)')}
                  stroke="var(--chart-3)"
                  strokeDasharray="4 4"
                  strokeWidth={1.8}
                  type="monotone"
                />
                {showHostNic ? (
                  <AreaChart.Area
                    dataKey="nicTxKiB"
                    fill="var(--chart-4)"
                    fillOpacity={0.08}
                    name={bi('整机网卡出口 (KiB)', 'Host NIC TX (KiB)')}
                    stroke="var(--chart-4)"
                    strokeDasharray="2 3"
                    strokeWidth={1.5}
                    type="monotone"
                  />
                ) : null}
                <AreaChart.Tooltip content={<AreaChart.TooltipContent />} />
              </AreaChart>
            ) : chartMode === 'download' ? (
              <AreaChart data={chartData} height={260}>
                <AreaChart.Grid vertical={false} />
                <AreaChart.XAxis dataKey="time" minTickGap={24} tickMargin={8} />
                <AreaChart.YAxis width={54} />
                <AreaChart.Area
                  dataKey="rawDownKiB"
                  fill="var(--chart-1)"
                  fillOpacity={0.14}
                  name={bi('原始下行响应 (KiB)', 'Raw Download (KiB)')}
                  stroke="var(--chart-1)"
                  strokeWidth={2}
                  type="monotone"
                />
                <AreaChart.Area
                  dataKey="clientOutKiB"
                  fill="var(--chart-2)"
                  fillOpacity={0.2}
                  name={bi('返客户端出站 (KiB)', 'Client Out (KiB)')}
                  stroke="var(--chart-2)"
                  strokeWidth={2}
                  type="monotone"
                />
                <AreaChart.Area
                  dataKey="wireDownKiB"
                  fill="var(--chart-4)"
                  fillOpacity={0.12}
                  name={bi('源站回传入站 (KiB)', 'Origin In (KiB)')}
                  stroke="var(--chart-4)"
                  strokeDasharray="4 4"
                  strokeWidth={1.6}
                  type="monotone"
                />
                <AreaChart.Tooltip content={<AreaChart.TooltipContent />} />
              </AreaChart>
            ) : (
              <BarChart data={chartData} height={260}>
                <BarChart.Grid vertical={false} />
                <BarChart.XAxis dataKey="time" minTickGap={24} tickMargin={8} />
                <BarChart.YAxis width={44} />
                <BarChart.Bar
                  dataKey="retry409"
                  fill="var(--chart-4)"
                  name={bi('缓存补传 (次)', 'Cache Retries')}
                  radius={[4, 4, 0, 0]}
                />
                <BarChart.Bar
                  dataKey="retrans"
                  fill="var(--chart-5)"
                  name={bi('丢包重传 (段)', 'Retransmits')}
                  radius={[4, 4, 0, 0]}
                />
                <BarChart.Tooltip content={<BarChart.TooltipContent />} />
              </BarChart>
            )}
          </Card.Content>
        </Card>

        <Card className="rounded-2xl">
          <Card.Header>
            <Card.Title className="text-base">
              {bi('各节点上行流量对比（MiB）', 'Per-Node Upload Comparison (MiB)')}
            </Card.Title>
            <Card.Description>{bi('压缩前 vs 压缩后', 'Raw vs Compressed')}</Card.Description>
          </Card.Header>
          <Card.Content>
            {lbChartData.length === 0 ? (
              <EmptyState className="py-12">
                <EmptyState.Title>{bi('暂无节点排行', 'No nodes reported yet')}</EmptyState.Title>
                <EmptyState.Description>
                  {bi(
                    '前往「节点与升级」生成一次性接入令牌并启动节点。',
                    'Go to Nodes & Updates to generate an enrollment token and onboard an Edge node.',
                  )}
                </EmptyState.Description>
              </EmptyState>
            ) : (
              <BarChart data={lbChartData} height={260}>
                <BarChart.Grid vertical={false} />
                <BarChart.XAxis dataKey="name" tickMargin={8} />
                <BarChart.YAxis width={44} />
                <BarChart.Bar
                  dataKey="rawMiB"
                  fill="var(--chart-1)"
                  name={bi('原始 (MiB)', 'Raw (MiB)')}
                  radius={[6, 6, 0, 0]}
                />
                <BarChart.Bar
                  dataKey="wireMiB"
                  fill="var(--chart-2)"
                  name={bi('压缩后 (MiB)', 'Compressed (MiB)')}
                  radius={[6, 6, 0, 0]}
                />
                <BarChart.Tooltip content={<BarChart.TooltipContent />} />
              </BarChart>
            )}
          </Card.Content>
        </Card>
      </div>

      {/* Node Efficiency Leaderboard Table */}
      <Card className="rounded-2xl">
        <Card.Header>
          <Card.Title className="flex items-center gap-2 text-base">
            <Server className="size-4 text-muted" />
            {bi('各节点压缩效率排行', 'Node Compression Efficiency')}
          </Card.Title>
        </Card.Header>
        <Card.Content>
          {(data?.leaderboard ?? []).length === 0 ? (
            <div className="py-6 text-center text-sm text-muted">
              {bi(
                '当前筛选范围内暂无节点上报数据。',
                'No node telemetry reported in the selected scope.',
              )}
            </div>
          ) : (
            <div className="overflow-x-auto">
              <table className="w-full text-left text-sm">
                <thead>
                  <tr className="border-b border-border text-xs text-muted">
                    <th className="py-2.5 pr-4 font-medium">{bi('节点 / 分组', 'Node / Group')}</th>
                    <th className="py-2.5 pr-4 font-medium">{bi('计费方式', 'Billing')}</th>
                    <th className="py-2.5 pr-4 font-medium">{bi('状态', 'Status')}</th>
                    <th className="py-2.5 pr-4 text-right font-medium">{bi('请求数', 'Reqs')}</th>
                    <th className="py-2.5 pr-4 text-right font-medium">
                      {bi('上行（原始 → 压缩后）', 'Upload (Raw → Wire)')}
                    </th>
                    <th className="py-2.5 pr-4 text-right font-medium">
                      {bi('压缩比 (综合/稳态)', 'Ratio (All / Steady)')}
                    </th>
                    <th className="py-2.5 pr-4 text-right font-medium">
                      {bi('下行（原始 → 返客端）', 'Download (Raw → Client)')}
                    </th>
                    <th className="py-2.5 pr-4 text-right font-medium">
                      {bi('实测出口 / 整机网卡', 'Egress / Host TX')}
                    </th>
                    <th className="py-2.5 text-right font-medium">
                      {bi('补传 / 重传', 'Retries / Retrans')}
                    </th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-border/60 tabular-nums">
                  {(data?.leaderboard ?? []).map((row) => {
                    const rowPrice =
                      typeof row.unit_price_per_gib === 'number' && row.unit_price_per_gib > 0
                        ? row.unit_price_per_gib
                        : defaultUnitPrice;
                    const rowSaved = Math.max(
                      0,
                      row.raw_up_bytes +
                        row.raw_down_bytes -
                        (row.wire_up_bytes + row.wire_down_bytes),
                    );
                    const rowSavedMoney =
                      rowPrice !== null ? (rowSaved / (1024 * 1024 * 1024)) * rowPrice : null;
                    return (
                      <tr key={row.node_id} className="hover:bg-surface-secondary/40">
                        <td className="py-3 pr-4">
                          <div className="flex flex-wrap items-center gap-1.5">
                            <span className="font-medium text-foreground">{nodeLabel(row)}</span>
                            {row.group_name ? (
                              <Chip color="accent" size="sm" variant="soft">
                                {row.group_name}
                              </Chip>
                            ) : null}
                          </div>
                          {row.display_name && row.display_name !== row.name ? (
                            <div className="font-mono text-[11px] text-muted">{row.name}</div>
                          ) : null}
                        </td>
                        <td className="py-3 pr-4">
                          <Chip
                            color={row.billing_mode === 'bidirectional' ? 'accent' : 'default'}
                            size="sm"
                            variant="soft"
                          >
                            {row.billing_mode === 'bidirectional'
                              ? bi('双向计费', 'Bidirectional')
                              : bi('仅出站计费', 'Out-Only')}
                          </Chip>
                        </td>
                        <td className="py-3 pr-4">
                          <StatusChip status={row.status} />
                        </td>
                        <td className="py-3 pr-4 text-right">{row.req_count.toLocaleString()}</td>
                        <td className="py-3 pr-4 text-right text-muted">
                          {formatBytes(row.raw_up_bytes)} →{' '}
                          <span className="font-medium text-foreground">
                            {formatBytes(row.wire_up_bytes)}
                          </span>
                          {rowSavedMoney !== null && rowSavedMoney > 0 ? (
                            <div className="text-[11px] text-success">
                              {bi('省 ', 'Saved ')}
                              {currencySym}
                              {rowSavedMoney.toFixed(2)}
                            </div>
                          ) : null}
                        </td>
                        <td className="py-3 pr-4 text-right font-semibold text-success">
                          {formatRatio(row.raw_up_bytes, row.wire_up_bytes)}
                          {row.steady_raw_up_bytes > 0 && row.steady_wire_up_bytes > 0 ? (
                            <span className="ml-1 text-xs font-normal text-muted">
                              / {formatRatio(row.steady_raw_up_bytes, row.steady_wire_up_bytes)}
                            </span>
                          ) : null}
                        </td>
                        <td className="py-3 pr-4 text-right text-muted">
                          {formatBytes(row.raw_down_bytes)} →{' '}
                          <span className="font-medium text-foreground">
                            {formatBytes(row.client_out_bytes || row.wire_down_bytes)}
                          </span>
                        </td>
                        <td className="py-3 pr-4 text-right">
                          <span className="font-medium text-foreground">
                            {formatBytes(row.origin_l3_out_est_bytes + row.client_out_bytes)}
                          </span>
                          <span className="text-xs text-muted">
                            {' '}
                            / {formatBytes(row.nic_tx_bytes)}
                          </span>
                        </td>
                        <td className="py-3 text-right text-muted">
                          {row.retry_409_count} / {row.origin_retrans_segs}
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
    </div>
  );
}

function MiniSparkline({ values, color }: { values: number[]; color: string }) {
  if (values.length < 2) {
    return <div className="h-7 w-full rounded-md bg-surface-secondary/40" />;
  }
  const max = Math.max(...values, 1);
  const min = Math.min(...values, 0);
  const span = Math.max(max - min, 0.0001);
  const w = 180;
  const h = 28;
  const pts = values.map((v, i) => {
    const x = (i / (values.length - 1)) * w;
    const y = h - 3 - ((v - min) / span) * (h - 6);
    return `${x.toFixed(1)},${y.toFixed(1)}`;
  });
  const line = pts.join(' ');
  const area = `0,${h} ${line} ${w},${h}`;
  return (
    <svg
      aria-hidden="true"
      className="h-7 w-full overflow-visible"
      preserveAspectRatio="none"
      viewBox={`0 0 ${w} ${h}`}
    >
      <polygon fill={color} fillOpacity={0.14} points={area} />
      <polyline
        fill="none"
        points={line}
        stroke={color}
        strokeLinecap="round"
        strokeLinejoin="round"
        strokeWidth={1.8}
      />
    </svg>
  );
}

function LegendDot({ color, label }: { color: string; label: string }) {
  return (
    <span className="inline-flex items-center gap-1.5">
      <span className="size-2.5 rounded-full" style={{ backgroundColor: color }} />
      {label}
    </span>
  );
}

export function StatusChip({ status }: { status: string }) {
  const { bi } = useI18n();
  const map: Record<
    string,
    { label: string; color: 'success' | 'warning' | 'danger' | 'default' }
  > = {
    online: { label: bi('在线', 'Online'), color: 'success' },
    bypass: { label: bi('直通透传', 'Bypass'), color: 'warning' },
    draining: { label: bi('维护停流', 'Draining'), color: 'warning' },
    offline: { label: bi('离线', 'Offline'), color: 'danger' },
  };
  const cfg = map[status] ?? { label: status, color: 'default' };
  return (
    <Chip color={cfg.color} size="sm" variant="soft">
      {cfg.label}
    </Chip>
  );
}
