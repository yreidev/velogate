import { Button, Card, Chip, Input } from '@heroui/react';
import { useQuery } from '@tanstack/react-query';
import { Activity, ArrowDownUp, Coins, Gauge, Network, RefreshCw, Server } from 'lucide-react';
import { useState } from 'react';
import { AreaChart, BarChart, EmptyState, KPI, Segment, TrendChip } from '../components/ui';
import { api, formatBytes, formatRatio, formatSavedPct, formatTimeShort } from '../lib/api';
import { useI18n } from '../lib/i18n';

const PRICE_STORAGE_KEY = 'vg_unit_price_per_gib';

export function OverviewPage() {
  const { bi } = useI18n();
  const [range, setRange] = useState<'1h' | '24h' | '7d' | '30d'>('24h');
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
  const { data, isLoading, isFetching, refetch } = useQuery({
    queryKey: ['overview', range],
    queryFn: () => api.overview(range),
    refetchInterval: 15_000,
  });

  const totals = data?.totals;
  const totalRaw = (totals?.raw_up_bytes ?? 0) + (totals?.raw_down_bytes ?? 0);
  const totalWire = (totals?.wire_up_bytes ?? 0) + (totals?.wire_down_bytes ?? 0);
  const savedBytes = Math.max(0, totalRaw - totalWire);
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
  }));

  // Sparkline series for the 4 KPI cards (last 24 points)
  const sparkSlice = (data?.series ?? []).slice(-24);
  const sparkRaw = sparkSlice.map((p) => p.raw_up_bytes + p.raw_down_bytes);
  const sparkWire = sparkSlice.map((p) => p.wire_up_bytes + p.wire_down_bytes);
  const sparkRatio = sparkSlice.map((p) =>
    p.wire_up_bytes > 0 ? p.raw_up_bytes / p.wire_up_bytes : 1,
  );
  const sparkVgOut = sparkSlice.map((p) => p.origin_l3_out_est_bytes + (p.client_out_bytes ?? 0));

  // Proportional savings breakdown segments (CCHP-style contribution bar)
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
  const parsedPrice = Number.parseFloat(unitPrice);
  const estimatedMoneySaved =
    Number.isFinite(parsedPrice) && parsedPrice > 0
      ? (savedBytes / (1024 * 1024 * 1024)) * parsedPrice
      : null;

  const lbChartData = (data?.leaderboard ?? []).slice(0, 8).map((n) => ({
    name: n.name,
    rawMiB: Number((n.raw_up_bytes / (1024 * 1024)).toFixed(3)),
    wireMiB: Number((n.wire_up_bytes / (1024 * 1024)).toFixed(3)),
  }));

  return (
    <div className="mx-auto flex max-w-7xl flex-col gap-5 px-5 py-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <p className="text-sm text-muted">
            {bi(
              '对比压缩前后原始流量、实际网络传输与外网网卡出口，清晰核算 VeloGate 节省的真实带宽与费用。',
              'Compare raw payload traffic, compressed transfer, and measured network egress to track exact bandwidth and cost savings.',
            )}
          </p>
        </div>
        <div className="flex items-center gap-2">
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
            {bi('上行请求', 'Upload')} {formatBytes(totals?.raw_up_bytes ?? 0)} ·{' '}
            {bi('下行响应', 'Download')} {formatBytes(totals?.raw_down_bytes ?? 0)}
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
            {bi('增量命中', 'Delta hits')} {totals?.delta_hits ?? 0} ·{' '}
            {bi('附件去重', 'Attachments')} {formatBytes(totals?.blob_saved_bytes ?? 0)}
            {(totals?.client_out_bytes ?? 0) > 0
              ? ` · ${bi('返客户端', 'To Client')} ${formatBytes(totals?.client_out_bytes ?? 0)}`
              : ''}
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
            {bi('累计节省', 'Saved')} {formatBytes(savedBytes)} ·{' '}
            {bi('实测回源出站', 'Origin Egress')}{' '}
            {formatBytes(totals?.origin_l3_out_est_bytes ?? 0)}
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

      {/* Savings Contribution Breakdown Bar + Optional Cost Estimator */}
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
                      `预估省 ¥${estimatedMoneySaved.toFixed(2)}`,
                      `Est. saved $${estimatedMoneySaved.toFixed(2)}`,
                    )}
                  </Chip>
                ) : null}
                <Button size="sm" variant="ghost" onPress={() => setShowPriceCalc((v) => !v)}>
                  <Coins className="size-3" />
                  {showPriceCalc
                    ? bi('收起单价', 'Hide Price')
                    : bi('设置流量单价', 'Set Unit Price')}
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
                    '线路流量单价（元/GiB，仅保存在本地浏览器）：',
                    'Unit price per GiB (saved locally):',
                  )}
                </span>
                <Input
                  aria-label={bi('每 GiB 流量单价', 'Traffic unit price per GiB')}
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
                      `按当前时间窗节省 ${(savedBytes / (1024 * 1024 * 1024)).toFixed(2)} GiB 计算，约节省 ¥${estimatedMoneySaved.toFixed(2)}`,
                      `Saved ${(savedBytes / (1024 * 1024 * 1024)).toFixed(2)} GiB ≈ $${estimatedMoneySaved.toFixed(2)} in this window`,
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

      {/* Main Comparison Chart */}
      <div className="grid grid-cols-1 gap-4 lg:grid-cols-3">
        <Card className="rounded-2xl lg:col-span-2">
          <Card.Header className="flex-row flex-wrap items-start justify-between gap-3">
            <div>
              <Card.Title className="text-base">
                {bi(
                  '上行流量对比：压缩前 vs 压缩后 vs 实测出口（KiB）',
                  'Upload Trend: Raw vs Compressed vs Measured Egress (KiB)',
                )}
              </Card.Title>
              <Card.Description>
                {bi(
                  '按时间窗自动采样（1h 按分钟 / 24h 按 5 分钟 / 7d·30d 按小时），可叠加整机网卡出口对照。',
                  'Uniformly resampled per range (1h: 1m, 24h: 5m, 7d/30d: 1h) with optional host NIC egress overlay.',
                )}
              </Card.Description>
            </div>
            <div className="flex flex-wrap items-center gap-3 text-xs text-muted">
              <LegendDot color="var(--chart-1)" label={bi('压缩前上行', 'Raw Upload')} />
              <LegendDot color="var(--chart-2)" label={bi('压缩后传输', 'Compressed')} />
              <LegendDot color="var(--chart-3)" label={bi('实测网络出口', 'Measured Egress')} />
              {showHostNic ? (
                <LegendDot color="var(--chart-4)" label={bi('整机网卡出口', 'Host NIC TX')} />
              ) : null}
              <Button
                size="sm"
                variant={showHostNic ? 'primary' : 'secondary'}
                onPress={() => setShowHostNic((v) => !v)}
              >
                {showHostNic
                  ? bi('隐藏整机网卡', 'Hide Host NIC')
                  : bi('对照整机网卡', 'Overlay Host NIC')}
              </Button>
            </div>
          </Card.Header>
          <Card.Content>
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
            ) : (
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
                    'Go to Nodes to generate a one-time Bootstrap Token and onboard an Edge node.',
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
                  name={bi('线上 (MiB)', 'Wire (MiB)')}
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
                '当前时间窗内暂无节点上报数据。',
                'No node telemetry reported in the selected time range.',
              )}
            </div>
          ) : (
            <div className="overflow-x-auto">
              <table className="w-full text-left text-sm">
                <thead>
                  <tr className="border-b border-border text-xs text-muted">
                    <th className="py-2.5 pr-4 font-medium">{bi('节点名称', 'Node')}</th>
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
                  {(data?.leaderboard ?? []).map((row) => (
                    <tr key={row.node_id} className="hover:bg-surface-secondary/40">
                      <td className="py-3 pr-4 font-medium text-foreground">{row.name}</td>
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
                  ))}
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
