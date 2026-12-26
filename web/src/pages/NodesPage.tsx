import { Button, Card, Chip, Input, Label, ProgressBar, TextField } from '@heroui/react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import {
  Check,
  Copy,
  LayoutGrid,
  PauseCircle,
  PlayCircle,
  Plus,
  RefreshCw,
  Server,
  ShieldAlert,
  Table2,
} from 'lucide-react';
import { useState } from 'react';
import { EmptyState, Segment } from '../components/ui';
import {
  type BillingMode,
  type OnboardingBundle,
  api,
  formatBytes,
  formatTimeShort,
} from '../lib/api';
import { useI18n } from '../lib/i18n';
import { StatusChip } from './OverviewPage';

export function NodesPage() {
  const qc = useQueryClient();
  const { bi } = useI18n();
  const [showWizard, setShowWizard] = useState(false);
  const [nodeName, setNodeName] = useState('edge-hk-01');
  const [billingMode, setBillingMode] = useState<BillingMode>('out_only');
  const [wanIface, setWanIface] = useState('eth0');
  const [port, setPort] = useState('18080');
  const [bundle, setBundle] = useState<OnboardingBundle | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [viewLayout, setViewLayout] = useState<'cards' | 'table'>('cards');
  const [statusFilter, setStatusFilter] = useState<'all' | 'online' | 'degraded' | 'offline'>(
    'all',
  );

  const { data, isFetching, refetch } = useQuery({
    queryKey: ['nodes'],
    queryFn: api.nodes,
    refetchInterval: 10_000,
  });

  const createTokenMut = useMutation({
    mutationFn: () =>
      api.createBootstrapToken({
        name: nodeName.trim() || 'edge-node',
        billing_mode: billingMode,
        wan_iface: wanIface.trim() || 'eth0',
        port: Number(port) || 18080,
      }),
    onSuccess: (res) => setBundle(res),
  });

  const actionMut = useMutation({
    mutationFn: ({
      id,
      action,
    }: {
      id: string;
      action: 'bypass' | 'drain' | 'resume';
    }) => api.nodeAction(id, action),
    onSuccess: () => qc.invalidateQueries({ queryKey: ['nodes'] }),
  });

  const copyText = (key: string, text: string) => {
    navigator.clipboard.writeText(text);
    setCopiedKey(key);
    setTimeout(() => setCopiedKey(null), 1500);
  };

  const nodes = data?.nodes ?? [];
  const onlineCount = nodes.filter((n) => n.status === 'online').length;
  const totalRss = nodes.reduce((a, n) => a + n.runtime_stats.rss_bytes, 0);
  const totalBaseCache = nodes.reduce((a, n) => a + n.runtime_stats.base_cache_bytes, 0);
  const totalBypasses = nodes.reduce((a, n) => a + n.runtime_stats.queue_bypasses, 0);
  const rttSamples = nodes.map((n) => n.runtime_stats.rtt_ms).filter((v) => v > 0);
  const avgRtt =
    rttSamples.length > 0 ? rttSamples.reduce((a, b) => a + b, 0) / rttSamples.length : 0;

  const visibleNodes = nodes.filter((n) => {
    if (statusFilter === 'online') return n.status === 'online';
    if (statusFilter === 'degraded') return n.status === 'bypass' || n.status === 'draining';
    if (statusFilter === 'offline') return n.status === 'offline';
    return true;
  });

  return (
    <div className="mx-auto flex max-w-7xl flex-col gap-5 px-5 py-5">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <p className="text-sm text-muted">
          {bi(
            '管理单向 OUT 与双向 IN+OUT 前置节点，监控 RSS / LZ4 缓存水位并执行一键旁路或排水。',
            'Manage unidirectional (OUT) and bidirectional (IN+OUT) Edge nodes, monitor RSS/LZ4 cache watermarks, and trigger instant bypass or drain.',
          )}
        </p>
        <div className="flex flex-wrap items-center gap-2">
          <select
            aria-label={bi('按状态筛选节点', 'Filter nodes by status')}
            className="h-8 rounded-lg border border-border bg-surface px-2.5 text-xs text-foreground"
            value={statusFilter}
            onChange={(e) =>
              setStatusFilter(e.target.value as 'all' | 'online' | 'degraded' | 'offline')
            }
          >
            <option value="all">
              {bi('全部状态', 'All Statuses')} ({nodes.length})
            </option>
            <option value="online">
              {bi('仅在线', 'Online')} ({onlineCount})
            </option>
            <option value="degraded">{bi('旁路 / 排水', 'Bypass / Draining')}</option>
            <option value="offline">{bi('仅离线', 'Offline')}</option>
          </select>

          <Segment
            aria-label={bi('视图切换', 'Switch layout')}
            selectedKey={viewLayout}
            size="sm"
            onSelectionChange={(k) => setViewLayout(String(k) as 'cards' | 'table')}
          >
            <Segment.Item id="cards">
              <span className="inline-flex items-center gap-1">
                <LayoutGrid className="size-3.5" />
                {bi('卡片', 'Cards')}
              </span>
            </Segment.Item>
            <Segment.Item id="table">
              <span className="inline-flex items-center gap-1">
                <Table2 className="size-3.5" />
                {bi('表格', 'Table')}
              </span>
            </Segment.Item>
          </Segment>

          <Button isDisabled={isFetching} size="sm" variant="secondary" onPress={() => refetch()}>
            <RefreshCw className={`size-3.5 ${isFetching ? 'animate-spin' : ''}`} />
            {bi('刷新', 'Refresh')}
          </Button>
          <Button
            size="sm"
            variant="primary"
            onPress={() => {
              setShowWizard((v) => !v);
              setBundle(null);
            }}
          >
            <Plus className="size-4" />
            {bi('一键接入前置节点', 'Onboard Edge Node')}
          </Button>
        </div>
      </div>

      {/* Fleet Summary Strip (CCHP-style) */}
      {nodes.length > 0 ? (
        <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-5 tabular-nums">
          <div className="rounded-2xl border border-border/80 bg-surface px-4 py-3">
            <div className="text-[11px] text-muted">{bi('节点在线率', 'Online Nodes')}</div>
            <div className="mt-1 text-lg font-semibold text-foreground">
              {onlineCount} / {nodes.length}
            </div>
          </div>
          <div className="rounded-2xl border border-border/80 bg-surface px-4 py-3">
            <div className="text-[11px] text-muted">{bi('平均回源 RTT', 'Avg Origin RTT')}</div>
            <div className="mt-1 text-lg font-semibold text-foreground">
              {avgRtt > 0 ? `${avgRtt.toFixed(1)} ms` : '—'}
            </div>
          </div>
          <div className="rounded-2xl border border-border/80 bg-surface px-4 py-3">
            <div className="text-[11px] text-muted">{bi('集群总 RSS 内存', 'Fleet Total RSS')}</div>
            <div className="mt-1 text-lg font-semibold text-foreground">
              {formatBytes(totalRss)}
            </div>
          </div>
          <div className="rounded-2xl border border-border/80 bg-surface px-4 py-3">
            <div className="text-[11px] text-muted">
              {bi('LZ4 BaseCache 占用', 'LZ4 BaseCache Used')}
            </div>
            <div className="mt-1 text-lg font-semibold text-foreground">
              {formatBytes(totalBaseCache)}
            </div>
          </div>
          <div className="rounded-2xl border border-border/80 bg-surface px-4 py-3">
            <div className="text-[11px] text-muted">{bi('队列超时降级', 'Queue Bypasses')}</div>
            <div className="mt-1 text-lg font-semibold text-foreground">{totalBypasses}</div>
          </div>
        </div>
      ) : null}

      {/* Onboarding Wizard */}
      {showWizard ? (
        <Card className="rounded-2xl border border-accent/30">
          <Card.Header>
            <Card.Title className="text-base">
              新增前置节点接入向导（一次性 Bootstrap Token）
            </Card.Title>
            <Card.Description>
              Token 1
              小时内有效且仅可兑换一次；节点注册成功后自动换发独立持久凭据并缓存本地策略快照。
            </Card.Description>
          </Card.Header>
          <Card.Content className="space-y-4">
            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-4">
              <TextField name="node-name" value={nodeName} onChange={setNodeName}>
                <Label>节点名称</Label>
                <Input fullWidth placeholder="edge-hk-01" />
              </TextField>
              <div className="flex flex-col gap-1.5">
                <Label>线路计费模式</Label>
                <Segment
                  aria-label="计费模式"
                  selectedKey={billingMode}
                  size="sm"
                  onSelectionChange={(k) => setBillingMode(String(k) as BillingMode)}
                >
                  <Segment.Item id="out_only">单向 OUT</Segment.Item>
                  <Segment.Item id="bidirectional">双向 IN+OUT</Segment.Item>
                </Segment>
              </div>
              <TextField name="wan-iface" value={wanIface} onChange={setWanIface}>
                <Label>外网网卡名</Label>
                <Input fullWidth placeholder="eth0" />
              </TextField>
              <TextField name="edge-port" value={port} onChange={setPort}>
                <Label>本机监听端口</Label>
                <Input fullWidth placeholder="18080" />
              </TextField>
            </div>

            <div className="flex items-center gap-2">
              <Button
                isDisabled={createTokenMut.isPending}
                size="sm"
                variant="primary"
                onPress={() => createTokenMut.mutate()}
              >
                {createTokenMut.isPending ? '生成中…' : '生成 Token 与完整部署配置'}
              </Button>
              <Button size="sm" variant="tertiary" onPress={() => setShowWizard(false)}>
                收起
              </Button>
            </div>

            {bundle ? (
              <div className="grid grid-cols-1 gap-4 pt-2 lg:grid-cols-2">
                <CodeSnippetCard
                  code={bundle.edge_toml}
                  copied={copiedKey === 'toml'}
                  title="1. edge.toml（含一次性 Bootstrap Token）"
                  onCopy={() => copyText('toml', bundle.edge_toml)}
                />
                <CodeSnippetCard
                  code={bundle.nginx_snippet}
                  copied={copiedKey === 'nginx'}
                  title="2. 前置 Nginx 黄金片段（防缓冲 / 防 POST 重试）"
                  onCopy={() => copyText('nginx', bundle.nginx_snippet)}
                />
                <CodeSnippetCard
                  code={bundle.systemd_unit}
                  copied={copiedKey === 'systemd'}
                  title="3. systemd 硬隔离单元（MemoryMax=512M）"
                  onCopy={() => copyText('systemd', bundle.systemd_unit)}
                />
                <CodeSnippetCard
                  code={bundle.start_cmd}
                  copied={copiedKey === 'cmd'}
                  title="4. 快速前台启动命令"
                  onCopy={() => copyText('cmd', bundle.start_cmd)}
                />
              </div>
            ) : null}
          </Card.Content>
        </Card>
      ) : null}

      {/* Nodes Cards or Table View */}
      {visibleNodes.length === 0 ? (
        <Card className="rounded-2xl">
          <Card.Content>
            <EmptyState className="py-14">
              <EmptyState.Title>
                {nodes.length > 0 ? '没有匹配该状态的节点' : '尚未接入任何节点'}
              </EmptyState.Title>
              <EmptyState.Description>
                {nodes.length > 0
                  ? '切换顶部状态筛选查看全部节点。'
                  : '点击右上角「一键接入前置节点」生成配置，在贵线前置机上运行 velogate edge 即可自动注册上线。'}
              </EmptyState.Description>
            </EmptyState>
          </Card.Content>
        </Card>
      ) : viewLayout === 'table' ? (
        <Card className="rounded-2xl">
          <Card.Content className="overflow-x-auto">
            <table className="w-full text-left text-xs">
              <thead>
                <tr className="border-b border-border text-[11px] text-muted">
                  <th className="py-2.5 pr-3 font-medium">节点名称 / ID</th>
                  <th className="py-2.5 pr-3 font-medium">计费模式</th>
                  <th className="py-2.5 pr-3 font-medium">状态</th>
                  <th className="py-2.5 pr-3 text-right font-medium">RTT</th>
                  <th className="py-2.5 pr-3 text-right font-medium">RSS 内存</th>
                  <th className="py-2.5 pr-3 font-medium">BaseCache 水位</th>
                  <th className="py-2.5 pr-3 text-right font-medium">Blob 索引</th>
                  <th className="py-2.5 pr-3 text-right font-medium">策略 / 心跳</th>
                  <th className="py-2.5 text-right font-medium">操作</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-border/60 tabular-nums">
                {visibleNodes.map((node) => {
                  const s = node.runtime_stats;
                  const basePct =
                    s.base_cache_max_bytes > 0
                      ? Math.min(
                          100,
                          Math.round((s.base_cache_bytes / s.base_cache_max_bytes) * 100),
                        )
                      : 0;
                  return (
                    <tr key={node.id} className="hover:bg-surface-secondary/40">
                      <td className="py-3 pr-3">
                        <div className="font-semibold text-foreground">{node.name}</div>
                        <div className="font-mono text-[11px] text-muted">{node.id}</div>
                      </td>
                      <td className="py-3 pr-3">
                        <Chip
                          color={node.billing_mode === 'bidirectional' ? 'accent' : 'default'}
                          size="sm"
                          variant="soft"
                        >
                          {node.billing_mode === 'bidirectional' ? '双向 IN+OUT' : '单向 OUT'}
                        </Chip>
                      </td>
                      <td className="py-3 pr-3">
                        <StatusChip status={node.status} />
                      </td>
                      <td className="py-3 pr-3 text-right font-medium text-foreground">
                        {s.rtt_ms > 0 ? `${s.rtt_ms.toFixed(1)} ms` : '—'}
                      </td>
                      <td className="py-3 pr-3 text-right">{formatBytes(s.rss_bytes)}</td>
                      <td className="min-w-40 py-3 pr-3">
                        <div className="mb-1 flex justify-between text-[11px]">
                          <span className="text-muted">{formatBytes(s.base_cache_bytes)}</span>
                          <span className="font-medium text-foreground">{basePct}%</span>
                        </div>
                        <ProgressBar
                          aria-label="BaseCache 水位"
                          color={basePct > 85 ? 'warning' : 'accent'}
                          size="sm"
                          value={basePct}
                        >
                          <ProgressBar.Track>
                            <ProgressBar.Fill />
                          </ProgressBar.Track>
                        </ProgressBar>
                      </td>
                      <td className="py-3 pr-3 text-right text-muted">
                        {s.blob_index_entries.toLocaleString()}
                      </td>
                      <td className="py-3 pr-3 text-right text-muted">
                        <div>v{node.synced_version}</div>
                        <div className="font-mono text-[11px]">
                          {node.last_heartbeat_ms > 0
                            ? formatTimeShort(node.last_heartbeat_ms, true)
                            : '—'}
                        </div>
                      </td>
                      <td className="whitespace-nowrap py-3 text-right">
                        <div className="inline-flex items-center gap-1">
                          {node.status !== 'online' ? (
                            <Button
                              isDisabled={node.status === 'offline' || actionMut.isPending}
                              size="sm"
                              variant="primary"
                              onPress={() => actionMut.mutate({ id: node.id, action: 'resume' })}
                            >
                              恢复
                            </Button>
                          ) : (
                            <Button
                              isDisabled={actionMut.isPending}
                              size="sm"
                              variant="secondary"
                              onPress={() => actionMut.mutate({ id: node.id, action: 'bypass' })}
                            >
                              旁路
                            </Button>
                          )}
                          <Button
                            isDisabled={node.status === 'offline' || actionMut.isPending}
                            size="sm"
                            variant="tertiary"
                            onPress={() => actionMut.mutate({ id: node.id, action: 'drain' })}
                          >
                            排水
                          </Button>
                        </div>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </Card.Content>
        </Card>
      ) : (
        <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
          {visibleNodes.map((node) => {
            const s = node.runtime_stats;
            const basePct =
              s.base_cache_max_bytes > 0
                ? Math.min(100, Math.round((s.base_cache_bytes / s.base_cache_max_bytes) * 100))
                : 0;
            const blobPct =
              s.blob_index_max_entries > 0
                ? Math.min(100, Math.round((s.blob_index_entries / s.blob_index_max_entries) * 100))
                : 0;

            return (
              <Card key={node.id} className="rounded-2xl">
                <Card.Header className="flex-row items-start justify-between gap-3">
                  <div className="space-y-1">
                    <div className="flex items-center gap-2">
                      <Server className="size-4 text-accent" />
                      <Card.Title className="text-base">{node.name}</Card.Title>
                      <StatusChip status={node.status} />
                      <Chip
                        color={node.billing_mode === 'bidirectional' ? 'accent' : 'default'}
                        size="sm"
                        variant="soft"
                      >
                        {node.billing_mode === 'bidirectional' ? '双向 IN+OUT' : '单向 OUT'}
                      </Chip>
                    </div>
                    <Card.Description className="font-mono text-xs">
                      {node.id} · 策略 v{node.synced_version} · 心跳{' '}
                      {node.last_heartbeat_ms > 0
                        ? formatTimeShort(node.last_heartbeat_ms, true)
                        : '—'}
                    </Card.Description>
                  </div>
                  <div className="text-right tabular-nums">
                    <div className="text-xs text-muted">内核 RTT</div>
                    <div className="text-sm font-semibold text-foreground">
                      {s.rtt_ms > 0
                        ? `${s.rtt_ms < 1 ? s.rtt_ms.toFixed(2) : s.rtt_ms.toFixed(1)} ms`
                        : '—'}
                    </div>
                  </div>
                </Card.Header>

                <Card.Content className="space-y-4">
                  <div className="grid grid-cols-3 gap-3 rounded-xl bg-surface-secondary/50 p-3 text-xs tabular-nums">
                    <div>
                      <div className="text-muted">进程 RSS</div>
                      <div className="mt-0.5 text-sm font-semibold text-foreground">
                        {formatBytes(s.rss_bytes)}
                      </div>
                    </div>
                    <div>
                      <div className="text-muted">在途 Body</div>
                      <div className="mt-0.5 text-sm font-semibold text-foreground">
                        {formatBytes(s.inflight_bytes)}
                      </div>
                    </div>
                    <div>
                      <div className="text-muted">队列降级</div>
                      <div className="mt-0.5 text-sm font-semibold text-foreground">
                        {s.queue_bypasses}
                      </div>
                    </div>
                  </div>

                  <div className="space-y-3 text-xs">
                    <div className="space-y-1">
                      <div className="flex justify-between tabular-nums">
                        <span className="text-muted">
                          BaseCache（LZ4 压缩态 · {s.base_cache_entries} 条）
                        </span>
                        <span className="font-medium text-foreground">
                          {formatBytes(s.base_cache_bytes)} / {formatBytes(s.base_cache_max_bytes)}{' '}
                          ({basePct}%)
                        </span>
                      </div>
                      <ProgressBar
                        aria-label="BaseCache 水位"
                        color={basePct > 85 ? 'warning' : 'accent'}
                        size="sm"
                        value={basePct}
                      >
                        <ProgressBar.Track>
                          <ProgressBar.Fill />
                        </ProgressBar.Track>
                      </ProgressBar>
                    </div>

                    <div className="space-y-1">
                      <div className="flex justify-between tabular-nums">
                        <span className="text-muted">EdgeBlobIndex（零原文索引）</span>
                        <span className="font-medium text-foreground">
                          {s.blob_index_entries.toLocaleString()} /{' '}
                          {s.blob_index_max_entries.toLocaleString()} ({blobPct}%)
                        </span>
                      </div>
                      <ProgressBar
                        aria-label="BlobIndex 水位"
                        color="success"
                        size="sm"
                        value={blobPct}
                      >
                        <ProgressBar.Track>
                          <ProgressBar.Fill />
                        </ProgressBar.Track>
                      </ProgressBar>
                    </div>
                  </div>

                  <div className="flex flex-wrap items-center gap-2 pt-1">
                    {node.status !== 'online' ? (
                      <Button
                        isDisabled={node.status === 'offline' || actionMut.isPending}
                        size="sm"
                        variant="primary"
                        onPress={() => actionMut.mutate({ id: node.id, action: 'resume' })}
                      >
                        <PlayCircle className="size-3.5" />
                        恢复省流模式
                      </Button>
                    ) : (
                      <Button
                        isDisabled={actionMut.isPending}
                        size="sm"
                        variant="secondary"
                        onPress={() => actionMut.mutate({ id: node.id, action: 'bypass' })}
                      >
                        <ShieldAlert className="size-3.5" />
                        全量旁路保底
                      </Button>
                    )}
                    <Button
                      isDisabled={node.status === 'offline' || actionMut.isPending}
                      size="sm"
                      variant="tertiary"
                      onPress={() => actionMut.mutate({ id: node.id, action: 'drain' })}
                    >
                      <PauseCircle className="size-3.5" />
                      标记排水
                    </Button>
                  </div>
                </Card.Content>
              </Card>
            );
          })}
        </div>
      )}
    </div>
  );
}

function CodeSnippetCard({
  title,
  code,
  copied,
  onCopy,
}: {
  title: string;
  code: string;
  copied: boolean;
  onCopy: () => void;
}) {
  return (
    <div className="flex flex-col overflow-hidden rounded-xl border border-border bg-surface-secondary/40">
      <div className="flex items-center justify-between border-b border-border px-3 py-2">
        <span className="text-xs font-medium text-foreground">{title}</span>
        <Button size="sm" variant="ghost" onPress={onCopy}>
          {copied ? <Check className="size-3.5 text-success" /> : <Copy className="size-3.5" />}
          {copied ? '已复制' : '复制'}
        </Button>
      </div>
      <pre className="max-h-56 overflow-auto p-3 font-mono text-xs leading-relaxed text-foreground/90">
        {code}
      </pre>
    </div>
  );
}
