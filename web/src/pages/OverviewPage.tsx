import { Button, Card, Chip } from '@heroui/react';
import { useQuery } from '@tanstack/react-query';
import { Activity, ArrowDownUp, Gauge, Network, RefreshCw, Server } from 'lucide-react';
import { useState } from 'react';
import { AreaChart, BarChart, EmptyState, KPI, Segment, TrendChip } from '../components/ui';
import { api, formatBytes, formatRatio, formatSavedPct, formatTimeShort } from '../lib/api';
import { useI18n } from '../lib/i18n';

export function OverviewPage() {
  const { bi } = useI18n();
  const [range, setRange] = useState<'1h' | '24h' | '7d' | '30d'>('24h');
  const [showHostNic, setShowHostNic] = useState(false);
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
      label: bi('去程 Delta / FastCDC 省流', 'Outbound Delta / FastCDC Saved'),
      bytes: deltaSaved,
      color: 'var(--chart-1)',
    },
    {
      id: 'blob',
      label: bi('L1 附件抠图省流', 'L1 Blob Dedup Saved'),
      bytes: blobSaved,
      color: 'var(--chart-4)',
    },
    {
      id: 'down',
      label: bi('回程字典压缩省流', 'Return Dict Saved'),
      bytes: downSaved,
      color: 'var(--chart-2)',
    },
    {
      id: 'wire',
      label: bi('实际线上传输', 'Actual Wire Traffic'),
      bytes: totalWire,
      color: 'var(--chart-3)',
    },
  ].filter((s) => s.bytes > 0);
  const breakdownSum = breakdownSegments.reduce((acc, s) => acc + s.bytes, 0);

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
              '结合应用层 4 段双向计费、回源 TCP_INFO / quinn 实测与外网网卡 /proc/net/dev，区分 VeloGate 流量与同机其它服务。',
              'Combines 4-leg application accounting, origin TCP_INFO / quinn stats, and host /proc/net/dev NIC counters to isolate VeloGate from co-hosted traffic.',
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
            {bi('去程', 'Up')} {formatBytes(totals?.raw_up_bytes ?? 0)} · {bi('回程', 'Down')}{' '}
            {formatBytes(totals?.raw_down_bytes ?? 0)}
          </KPI.Footer>
        </KPI>

        <KPI className="rounded-2xl">
          <KPI.Header>
            <KPI.Title className="flex items-center gap-1.5">
              <Gauge className="size-3.5 text-muted" />
              {bi('实际回源线上传输', 'Actual Origin Wire Traffic')}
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
            {bi('Delta 命中', 'Delta hits')} {totals?.delta_hits ?? 0} · {bi('抠图省', 'Blobs')}{' '}
            {formatBytes(totals?.blob_saved_bytes ?? 0)}
            {(totals?.client_out_bytes ?? 0) > 0
              ? ` · ${bi('回程客端', 'Client OUT')} ${formatBytes(totals?.client_out_bytes ?? 0)}`
              : ''}
          </KPI.Footer>
        </KPI>

        <KPI className="rounded-2xl">
          <KPI.Header>
            <KPI.Title className="flex items-center gap-1.5">
              <Activity className="size-3.5 text-muted" />
              {bi('去程压缩比（综合 / 稳态）', 'Outbound Ratio (Overall / Steady)')}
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
            {bi('已省', 'Saved')} {formatBytes(savedBytes)} · {bi('回源 L3 出站', 'Origin L3 OUT')}{' '}
            {formatBytes(totals?.origin_l3_out_est_bytes ?? 0)}
          </KPI.Footer>
        </KPI>

        <KPI className="rounded-2xl">
          <KPI.Header>
            <KPI.Title className="flex items-center gap-1.5">
              <Network className="size-3.5 text-muted" />
              {bi('VeloGate 出站 vs 整机网卡', 'VeloGate OUT vs Host NIC')}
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
            {bi('整机 TX', 'Host TX')} {formatBytes(nicTxTotal)}
            {nicTxTotal > 0 ? ` (VG ${vgNicSharePct.toFixed(1)}%)` : ''} · 409{' '}
            {totals?.retry_409_count ?? 0} · {bi('重传', 'Retrans')}{' '}
            {totals?.origin_retrans_segs ?? 0}
          </KPI.Footer>
        </KPI>
      </div>

      {/* Savings Contribution Breakdown Bar (CCHP-style proportional strip) */}
      {breakdownSum > 0 ? (
        <Card className="rounded-2xl">
          <Card.Content className="space-y-2.5 py-3.5">
            <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
              <span className="font-medium text-foreground">
                {bi('省流贡献构成（总原始流量', 'Savings Breakdown (Raw')}{' '}
                {formatBytes(breakdownSum)} · {bi('累计节省', 'Saved')}{' '}
                <span className="text-success">{formatBytes(savedBytes)}</span>
                {bi('）', ')')}
              </span>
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
                  '原始去程 vs 应用层压缩后 vs VeloGate L3 出站（KiB）',
                  'Raw Outbound vs Compressed Wire vs VeloGate L3 OUT (KiB)',
                )}
              </Card.Title>
              <Card.Description>
                {bi(
                  '60s 预聚合 Zstd 上报，零监控偷流；默认剔除同机其它服务噪声，可一键叠加整机网卡 TX。',
                  '60s pre-aggregated Zstd rollups with zero telemetry overhead; isolates VeloGate from co-hosted traffic with optional host NIC TX overlay.',
                )}
              </Card.Description>
            </div>
            <div className="flex flex-wrap items-center gap-3 text-xs text-muted">
              <LegendDot color="var(--chart-1)" label={bi('原始去程', 'Raw Up')} />
              <LegendDot color="var(--chart-2)" label={bi('压缩后应用层', 'Compressed Wire')} />
              <LegendDot color="var(--chart-3)" label={bi('VeloGate L3 出站', 'VeloGate L3 OUT')} />
              {showHostNic ? (
                <LegendDot color="var(--chart-4)" label={bi('整机网卡 TX', 'Host NIC TX')} />
              ) : null}
              <Button
                size="sm"
                variant={showHostNic ? 'primary' : 'secondary'}
                onPress={() => setShowHostNic((v) => !v)}
              >
                {showHostNic
                  ? bi('隐藏整机 TX', 'Hide Host TX')
                  : bi('叠加整机 TX', 'Overlay Host TX')}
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
                  name={bi('原始去程 (KiB)', 'Raw Up (KiB)')}
                  stroke="var(--chart-1)"
                  strokeWidth={2}
                  type="monotone"
                />
                <AreaChart.Area
                  dataKey="wireUpKiB"
                  fill="var(--chart-2)"
                  fillOpacity={0.22}
                  name={bi('压缩后应用层 (KiB)', 'Compressed Wire (KiB)')}
                  stroke="var(--chart-2)"
                  strokeWidth={2}
                  type="monotone"
                />
                <AreaChart.Area
                  dataKey="l3EstKiB"
                  fill="var(--chart-3)"
                  fillOpacity={0.12}
                  name={bi('VeloGate L3 出站 (KiB)', 'VeloGate L3 OUT (KiB)')}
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
                    name={bi('整机网卡 TX (KiB)', 'Host NIC TX (KiB)')}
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
              {bi('节点去程流量对比（MiB）', 'Node Outbound Comparison (MiB)')}
            </Card.Title>
            <Card.Description>
              {bi('原始去程 vs 线上传输', 'Raw Outbound vs Wire')}
            </Card.Description>
          </Card.Header>
          <Card.Content>
            {lbChartData.length === 0 ? (
              <EmptyState className="py-12">
                <EmptyState.Title>{bi('暂无节点排行', 'No nodes reported yet')}</EmptyState.Title>
                <EmptyState.Description>
                  {bi(
                    '前往「节点管理」生成一次性 Bootstrap Token 接入节点。',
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
            {bi('单 / 双向计费节点省流效率榜', 'Node Efficiency Leaderboard (OUT / IN+OUT)')}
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
                    <th className="py-2.5 pr-4 font-medium">{bi('计费模式', 'Billing')}</th>
                    <th className="py-2.5 pr-4 font-medium">{bi('状态', 'Status')}</th>
                    <th className="py-2.5 pr-4 text-right font-medium">{bi('请求数', 'Reqs')}</th>
                    <th className="py-2.5 pr-4 text-right font-medium">
                      {bi('去程原始 → 线上', 'Outbound Raw → Wire')}
                    </th>
                    <th className="py-2.5 pr-4 text-right font-medium">
                      {bi('去程压缩比 (综合/稳态)', 'Ratio (All / Steady)')}
                    </th>
                    <th className="py-2.5 pr-4 text-right font-medium">
                      {bi('回程 (明文 → 客端 OUT)', 'Return (Raw → Client OUT)')}
                    </th>
                    <th className="py-2.5 pr-4 text-right font-medium">
                      {bi('VG L3 / 整机 TX', 'VG L3 / Host TX')}
                    </th>
                    <th className="py-2.5 text-right font-medium">
                      {bi('409 / 重传', '409 / Retrans')}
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
                            ? bi('双向 IN+OUT', 'Bidirectional')
                            : bi('单向 OUT', 'Out-Only')}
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

function MiniSparkline({
  values,
  color,
}: {
  values: number[];
  color: string;
}) {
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
    bypass: { label: bi('全量旁路', 'Bypass'), color: 'warning' },
    draining: { label: bi('排水中', 'Draining'), color: 'warning' },
    offline: { label: bi('离线', 'Offline'), color: 'danger' },
  };
  const cfg = map[status] ?? { label: status, color: 'default' };
  return (
    <Chip color={cfg.color} size="sm" variant="soft">
      {cfg.label}
    </Chip>
  );
}
