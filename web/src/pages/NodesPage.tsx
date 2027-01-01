import { Button, Card, Chip, Input, Label, ProgressBar, TextField } from '@heroui/react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import {
  ArrowUpCircle,
  Check,
  CheckCircle2,
  Coins,
  Copy,
  ExternalLink,
  FolderKanban,
  LayoutGrid,
  PauseCircle,
  Pencil,
  PlayCircle,
  Plus,
  RefreshCw,
  RotateCcw,
  Server,
  ShieldAlert,
  Sparkles,
  Table2,
  Tag,
  Trash2,
  Wrench,
} from 'lucide-react';
import { useEffect, useId, useRef, useState } from 'react';
import { EmptyState, Segment } from '../components/ui';
import {
  api,
  type BillingMode,
  compareSemver,
  formatBytes,
  formatTimeShort,
  formatUptime,
  type NodeRecord,
  nodeLabel,
  type OnboardingBundle,
  type UpdateNodeMetaPayload,
  type UpgradePhase,
  type UpgradeStatusPayload,
} from '../lib/api';
import { useI18n } from '../lib/i18n';
import { StatusChip } from './OverviewPage';

interface ConfirmAction {
  title: string;
  description: string;
  confirmLabel: string;
  danger?: boolean;
  run: () => void;
}

interface EditNodeDraft {
  id: string;
  rawName: string;
  displayName: string;
  groupName: string;
  tagsText: string;
  note: string;
  unitPriceText: string;
}

function upgradePhaseMeta(
  phase: UpgradePhase,
  bi: (zh: string, en: string) => string,
): { label: string; pct: number; color: 'accent' | 'success' | 'warning' | 'danger' | 'default' } {
  switch (phase) {
    case 'downloading':
      return { label: bi('下载安装包', 'Downloading'), pct: 25, color: 'accent' };
    case 'verifying':
      return { label: bi('校验完整性', 'Verifying SHA-256'), pct: 50, color: 'accent' };
    case 'staging':
      return { label: bi('准备切换', 'Staging'), pct: 70, color: 'accent' };
    case 'switching':
      return { label: bi('平滑切换中', 'Switching'), pct: 88, color: 'warning' };
    case 'completed':
      return { label: bi('升级完成', 'Completed'), pct: 100, color: 'success' };
    case 'rolled_back':
      return { label: bi('已回滚上版', 'Rolled Back'), pct: 100, color: 'warning' };
    case 'failed':
      return { label: bi('升级失败', 'Failed'), pct: 100, color: 'danger' };
    default:
      return { label: bi('空闲', 'Idle'), pct: 0, color: 'default' };
  }
}

function isUpgradeActive(st?: UpgradeStatusPayload | null): boolean {
  if (!st) return false;
  return (
    st.phase === 'downloading' ||
    st.phase === 'verifying' ||
    st.phase === 'staging' ||
    st.phase === 'switching'
  );
}

export function NodesPage() {
  const qc = useQueryClient();
  const { lang, bi } = useI18n();
  const idPrefix = useId();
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
  const [groupFilter, setGroupFilter] = useState<string>('all');
  const [toast, setToast] = useState<{ text: string; tone: 'success' | 'danger' } | null>(null);
  const [pendingConfirm, setPendingConfirm] = useState<ConfirmAction | null>(null);
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const cancelBtnRef = useRef<HTMLButtonElement | null>(null);

  const [editDraft, setEditDraft] = useState<EditNodeDraft | null>(null);
  const editDialogRef = useRef<HTMLDialogElement | null>(null);
  const editNameInputRef = useRef<HTMLInputElement | null>(null);

  const flash = (text: string, tone: 'success' | 'danger' = 'success') => {
    setToast({ text, tone });
    setTimeout(() => setToast((cur) => (cur?.text === text ? null : cur)), 4500);
  };

  useEffect(() => {
    const dlg = dialogRef.current;
    if (!dlg) return;
    if (pendingConfirm && !dlg.open) {
      dlg.showModal();
      cancelBtnRef.current?.focus();
    } else if (!pendingConfirm && dlg.open) {
      dlg.close();
    }
  }, [pendingConfirm]);

  useEffect(() => {
    const dlg = editDialogRef.current;
    if (!dlg) return;
    if (editDraft && !dlg.open) {
      dlg.showModal();
      editNameInputRef.current?.focus();
    } else if (!editDraft && dlg.open) {
      dlg.close();
    }
  }, [editDraft]);

  const { data, isFetching, refetch } = useQuery({
    queryKey: ['nodes'],
    queryFn: api.nodes,
    refetchInterval: (query) => {
      const list = query.state.data?.nodes ?? [];
      return list.some((n) => isUpgradeActive(n.upgrade_status)) ? 2_500 : 10_000;
    },
  });

  const {
    data: relData,
    isFetching: checkingRelease,
    refetch: refetchRelease,
  } = useQuery({
    queryKey: ['releases-latest'],
    queryFn: () => api.releasesLatest(false),
    refetchInterval: (query) =>
      isUpgradeActive(query.state.data?.panel_upgrade_status) ? 2_500 : 60_000,
  });

  const forceCheckMut = useMutation({
    mutationFn: () => api.releasesLatest(true),
    onSuccess: (res) => {
      qc.setQueryData(['releases-latest'], res);
      if (res.latest?.latest_version) {
        flash(
          bi(
            `已检测最新正式版：${res.latest.latest_version}`,
            `Latest release found: ${res.latest.latest_version}`,
          ),
        );
      } else if (res.check_error) {
        flash(
          bi(`检查更新失败：${res.check_error}`, `Update check failed: ${res.check_error}`),
          'danger',
        );
      }
    },
    onError: (err) => {
      flash(
        err instanceof Error ? err.message : bi('检查更新失败', 'Update check failed'),
        'danger',
      );
    },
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
    mutationFn: ({ id, action }: { id: string; action: 'bypass' | 'drain' | 'resume' }) =>
      api.nodeAction(id, action),
    onSuccess: () => qc.invalidateQueries({ queryKey: ['nodes'] }),
  });

  const updateMetaMut = useMutation({
    mutationFn: ({ id, payload }: { id: string; payload: UpdateNodeMetaPayload }) =>
      api.updateNodeMeta(id, payload),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ['nodes'] });
      qc.invalidateQueries({ queryKey: ['overview'] });
      setEditDraft(null);
      flash(bi('节点分组与备注信息已保存', 'Node metadata saved'));
    },
    onError: (err) => {
      flash(err instanceof Error ? err.message : bi('保存失败', 'Save failed'), 'danger');
    },
  });

  const deleteNodeMut = useMutation({
    mutationFn: (id: string) => api.deleteNode(id),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ['nodes'] });
      qc.invalidateQueries({ queryKey: ['overview'] });
      flash(bi('已删除离线节点记录', 'Offline node removed'));
    },
    onError: (err) => {
      flash(err instanceof Error ? err.message : bi('删除失败', 'Delete failed'), 'danger');
    },
  });

  const upgradeNodeMut = useMutation({
    mutationFn: ({ id, version }: { id: string; version: string }) => api.upgradeNode(id, version),
    onSuccess: (res) => {
      qc.invalidateQueries({ queryKey: ['nodes'] });
      flash(
        bi(
          `已向节点下发远程升级指令（目标 ${res.status.target_version}），将自动校验并零中断切槽`,
          `Remote upgrade dispatched (${res.status.target_version}); verifying and switching cleanly`,
        ),
      );
    },
    onError: (err) => {
      flash(
        err instanceof Error ? err.message : bi('下发升级失败', 'Upgrade dispatch failed'),
        'danger',
      );
    },
  });

  const rollbackNodeMut = useMutation({
    mutationFn: (id: string) => api.rollbackNode(id),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ['nodes'] });
      flash(bi('已下发远程回滚指令，正在切回上一版本备份', 'Rollback dispatched to node'));
    },
    onError: (err) => {
      flash(err instanceof Error ? err.message : bi('下发回滚失败', 'Rollback failed'), 'danger');
    },
  });

  const upgradeSystemMut = useMutation({
    mutationFn: (version: string) => api.upgradeSystem(version),
    onSuccess: (res) => {
      qc.invalidateQueries({ queryKey: ['releases-latest'] });
      flash(
        bi(
          `源站与控制台已开始升级至 ${res.target_version}，重启期间页面将在几秒内自动恢复`,
          `Origin & Console upgrade to ${res.target_version} started; console will reconnect shortly`,
        ),
      );
    },
    onError: (err) => {
      flash(
        err instanceof Error ? err.message : bi('源站升级失败', 'Origin upgrade failed'),
        'danger',
      );
    },
  });

  const rollbackSystemMut = useMutation({
    mutationFn: () => api.rollbackSystem(),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ['releases-latest'] });
      flash(bi('源站与控制台正在回滚至上一版本备份', 'Rolling back Origin & Console'));
    },
    onError: (err) => {
      flash(
        err instanceof Error ? err.message : bi('源站回滚失败', 'Origin rollback failed'),
        'danger',
      );
    },
  });

  const copyText = (key: string, text: string) => {
    navigator.clipboard.writeText(text);
    setCopiedKey(key);
    setTimeout(() => setCopiedKey(null), 1500);
  };

  const nodes = data?.nodes ?? [];
  const allGroups = Array.from(
    new Set(nodes.map((n) => (n.group_name ?? '').trim()).filter((g) => g.length > 0)),
  ).sort();
  const hasUngrouped = nodes.some((n) => !(n.group_name ?? '').trim());

  const groupScopedNodes = nodes.filter((n) => {
    if (groupFilter === 'all') return true;
    if (groupFilter === '__ungrouped__') return !(n.group_name ?? '').trim();
    return (n.group_name ?? '').trim() === groupFilter;
  });

  const onlineCount = groupScopedNodes.filter((n) => n.status === 'online').length;
  const totalRss = groupScopedNodes.reduce((a, n) => a + n.runtime_stats.rss_bytes, 0);
  const totalBaseCache = groupScopedNodes.reduce((a, n) => a + n.runtime_stats.base_cache_bytes, 0);
  const totalBypasses = groupScopedNodes.reduce((a, n) => a + n.runtime_stats.queue_bypasses, 0);
  const rttSamples = groupScopedNodes.map((n) => n.runtime_stats.rtt_ms).filter((v) => v > 0);
  const avgRtt =
    rttSamples.length > 0 ? rttSamples.reduce((a, b) => a + b, 0) / rttSamples.length : 0;

  const latestVersion = relData?.latest?.latest_version ?? '';
  const panelVersion = relData?.panel_version ?? '';
  const panelHasUpdate = Boolean(
    latestVersion && panelVersion && compareSemver(panelVersion, latestVersion) < 0,
  );
  const outdatedReadyEdges = groupScopedNodes.filter(
    (n) =>
      n.status !== 'offline' &&
      n.runtime_stats.updater_ready &&
      Boolean(latestVersion) &&
      (!n.runtime_stats.version || compareSemver(n.runtime_stats.version, latestVersion) < 0),
  );

  const visibleNodes = groupScopedNodes.filter((n) => {
    if (statusFilter === 'online') return n.status === 'online';
    if (statusFilter === 'degraded') return n.status === 'bypass' || n.status === 'draining';
    if (statusFilter === 'offline') return n.status === 'offline';
    return true;
  });

  const openEditNode = (n: NodeRecord) => {
    setEditDraft({
      id: n.id,
      rawName: n.name,
      displayName: n.display_name ?? '',
      groupName: n.group_name ?? '',
      tagsText: (n.tags ?? []).join(', '),
      note: n.note ?? '',
      unitPriceText:
        typeof n.unit_price_per_gib === 'number' && Number.isFinite(n.unit_price_per_gib)
          ? String(n.unit_price_per_gib)
          : '',
    });
  };

  const triggerGroupBatchAction = (action: 'bypass' | 'resume') => {
    const targets = groupScopedNodes.filter((n) =>
      action === 'bypass'
        ? n.status === 'online'
        : n.status === 'bypass' || n.status === 'draining',
    );
    if (targets.length === 0) return;
    const scopeName =
      groupFilter === 'all'
        ? bi('全部节点', 'All nodes')
        : groupFilter === '__ungrouped__'
          ? bi('未分组节点', 'Ungrouped nodes')
          : bi(`分组「${groupFilter}」`, `Group "${groupFilter}"`);
    setPendingConfirm({
      title:
        action === 'bypass'
          ? bi(
              `批量直通透传：${scopeName}（${targets.length} 台）`,
              `Batch Bypass: ${targets.length} node(s)`,
            )
          : bi(
              `批量恢复加速：${scopeName}（${targets.length} 台）`,
              `Batch Resume: ${targets.length} node(s)`,
            ),
      description: bi(
        `将对 ${targets.map((n) => nodeLabel(n)).join('、')} 下发${action === 'bypass' ? '直通透传' : '恢复加速'}指令。`,
        `Applies ${action} to ${targets.map((n) => nodeLabel(n)).join(', ')}.`,
      ),
      confirmLabel:
        action === 'bypass'
          ? bi('确认直通透传', 'Confirm Bypass')
          : bi('确认恢复加速', 'Confirm Resume'),
      danger: action === 'bypass',
      run: () => {
        for (const n of targets) {
          actionMut.mutate({ id: n.id, action });
        }
        flash(
          bi(
            `已向 ${targets.length} 台节点下发${action === 'bypass' ? '直通透传' : '恢复加速'}指令`,
            `Dispatched ${action} to ${targets.length} node(s)`,
          ),
        );
      },
    });
  };

  const triggerUpgradeAllEdges = () => {
    if (!latestVersion || outdatedReadyEdges.length === 0) return;
    setPendingConfirm({
      title: bi(
        `批量无中断升级 ${outdatedReadyEdges.length} 台前置节点`,
        `Zero-Downtime Upgrade ${outdatedReadyEdges.length} Edge Node(s)`,
      ),
      description: bi(
        `将通过安全加密通道指示 ${outdatedReadyEdges.map((n) => n.name).join('、')} 下载 ${latestVersion}、核验 SHA-256 并自动执行 A/B 切槽（异常自动回滚）。建议确认源站已先升级至 ${latestVersion}。`,
        `Dispatches ${latestVersion} to ${outdatedReadyEdges.map((n) => n.name).join(', ')} with mandatory SHA-256 verification, zero-downtime A/B slot switch, and automatic rollback on failure.`,
      ),
      confirmLabel: bi(`确认升级至 ${latestVersion}`, `Upgrade to ${latestVersion}`),
      run: () => {
        for (const n of outdatedReadyEdges) {
          upgradeNodeMut.mutate({ id: n.id, version: latestVersion });
        }
      },
    });
  };

  const renderUpgradeBadge = (node: NodeRecord) => {
    const ver = node.runtime_stats.version;
    if (!ver) {
      return (
        <Chip color="default" size="sm" variant="soft">
          {bi('旧版 (<0.3.0)', 'Legacy (<0.3.0)')}
        </Chip>
      );
    }
    const outdated = Boolean(latestVersion && compareSemver(ver, latestVersion) < 0);
    return (
      <Chip color={outdated ? 'warning' : 'success'} size="sm" variant="soft">
        v{ver}
        {outdated ? ` → ${latestVersion}` : ''}
      </Chip>
    );
  };

  const otaEnableCmd = (role: 'edge' | 'origin') =>
    `curl -fsSL https://github.com/${relData?.release_repo || 'yreidev/velogate'}/releases/latest/download/install.sh | sudo -E bash -s -- --role ${role} --version latest`;

  return (
    <div className="mx-auto flex max-w-7xl flex-col gap-5 px-5 py-5">
      {toast ? (
        <div
          className={`rounded-xl border px-4 py-2.5 text-sm ${
            toast.tone === 'danger'
              ? 'border-danger/30 bg-danger/10 text-danger'
              : 'border-success/30 bg-success/10 text-success'
          }`}
          role="status"
        >
          {toast.text}
        </div>
      ) : null}

      {/* Top Version & Zero-SSH Fleet Upgrade Control Bar */}
      <Card className="rounded-2xl border border-accent/25">
        <Card.Content className="space-y-3 py-4">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="space-y-1">
              <div className="flex flex-wrap items-center gap-2">
                <Sparkles className="size-4 text-accent" />
                <span className="text-sm font-semibold text-foreground">
                  {bi('版本管理与零 SSH 远程升级中心', 'Version Control & Zero-SSH Fleet Updates')}
                </span>
                {panelVersion ? (
                  <Chip color={panelHasUpdate ? 'warning' : 'success'} size="sm" variant="soft">
                    {bi('源站与控制台', 'Origin & Console')} v{panelVersion}
                  </Chip>
                ) : null}
                {relData?.panel_arch ? (
                  <span className="font-mono text-xs text-muted">
                    {relData.panel_arch} · {relData.panel_libc}
                  </span>
                ) : null}
                {latestVersion ? (
                  <a
                    className="inline-flex items-center gap-1 rounded-full bg-surface-secondary px-2.5 py-0.5 text-xs font-medium text-foreground transition-colors hover:text-accent"
                    href={relData?.latest?.html_url}
                    rel="noreferrer"
                    target="_blank"
                  >
                    {bi('最新正式版', 'Latest')} {latestVersion}
                    <ExternalLink className="size-3" />
                  </a>
                ) : null}
              </div>
              <p className="text-xs text-muted">
                {bi(
                  '升级由本机最小特权服务执行：固定官方源下载 → 强制 SHA-256 核验 → 预检兼容性 → 前置 A/B 零中断切槽（异常自动回滚上一版）。推荐先升源站，再升前置。',
                  'Handled by a local minimal-privilege updater: pinned release source → mandatory SHA-256 check → runtime preflight → zero-downtime Edge A/B switch with auto-rollback. Upgrade Origin first, then Edge nodes.',
                )}
              </p>
            </div>

            <div className="flex flex-wrap items-center gap-2">
              <Button
                isDisabled={forceCheckMut.isPending || checkingRelease}
                size="sm"
                variant="secondary"
                onPress={() => forceCheckMut.mutate()}
              >
                <RefreshCw
                  className={`size-3.5 ${forceCheckMut.isPending || checkingRelease ? 'animate-spin' : ''}`}
                />
                {bi('检查更新', 'Check Updates')}
              </Button>

              {relData?.panel_updater_ready && latestVersion ? (
                <>
                  <Button
                    isDisabled={
                      upgradeSystemMut.isPending || isUpgradeActive(relData.panel_upgrade_status)
                    }
                    size="sm"
                    variant={panelHasUpdate ? 'primary' : 'secondary'}
                    onPress={() =>
                      setPendingConfirm({
                        title: bi(
                          `升级源站与控制台至 ${latestVersion}`,
                          `Upgrade Origin & Console to ${latestVersion}`,
                        ),
                        description: bi(
                          `源站主机将下载 ${latestVersion} 并验证 SHA-256 后平滑重启（约中断 1 秒，前置 QUIC 隧道会自动无感重连）。如启动失败将自动回滚至上一版本。`,
                          `Downloads ${latestVersion}, verifies SHA-256, and gracefully restarts Origin & Console (Edge QUIC tunnels auto-reconnect with zero client errors). Automatically rolls back if health check fails.`,
                        ),
                        confirmLabel: bi(`升级源站至 ${latestVersion}`, `Upgrade Origin`),
                        run: () => upgradeSystemMut.mutate(latestVersion),
                      })
                    }
                  >
                    <ArrowUpCircle className="size-3.5" />
                    {panelHasUpdate
                      ? bi(`升级源站至 ${latestVersion}`, `Upgrade Origin → ${latestVersion}`)
                      : bi('重装 / 校验源站', 'Re-Verify Origin')}
                  </Button>
                  <Button
                    isDisabled={rollbackSystemMut.isPending}
                    size="sm"
                    variant="tertiary"
                    onPress={() =>
                      setPendingConfirm({
                        title: bi('回滚源站与控制台至上一版本', 'Rollback Origin & Console'),
                        description: bi(
                          '将把源站主机 /usr/local/bin/velogate 恢复为升级前的 .prev 备份并平滑重启。',
                          'Restores the previous .prev binary backup on the Origin/Console host and restarts gracefully.',
                        ),
                        confirmLabel: bi('确认回滚源站', 'Rollback Origin'),
                        danger: true,
                        run: () => rollbackSystemMut.mutate(),
                      })
                    }
                  >
                    <RotateCcw className="size-3.5" />
                    {bi('回滚源站', 'Rollback Origin')}
                  </Button>
                </>
              ) : relData && !relData.panel_updater_ready ? (
                <Button
                  size="sm"
                  variant="tertiary"
                  onPress={() => copyText('origin-ota-init', otaEnableCmd('origin'))}
                >
                  {copiedKey === 'origin-ota-init' ? (
                    <Check className="size-3.5 text-success" />
                  ) : (
                    <Wrench className="size-3.5" />
                  )}
                  {copiedKey === 'origin-ota-init'
                    ? bi('已复制源站启用命令', 'Copied Origin OTA Setup')
                    : bi('复制源站 OTA 启用命令', 'Copy Origin OTA Setup')}
                </Button>
              ) : null}

              {outdatedReadyEdges.length > 0 ? (
                <Button
                  isDisabled={upgradeNodeMut.isPending}
                  size="sm"
                  variant="primary"
                  onPress={triggerUpgradeAllEdges}
                >
                  <ArrowUpCircle className="size-3.5" />
                  {bi(
                    `一键升级 ${outdatedReadyEdges.length} 台过旧前置`,
                    `Upgrade ${outdatedReadyEdges.length} Outdated Edge`,
                  )}
                </Button>
              ) : null}
            </div>
          </div>

          {relData?.panel_upgrade_status && relData.panel_upgrade_status.phase !== 'idle' ? (
            <UpgradeStatusStrip
              label={bi('源站与控制台升级进度', 'Origin & Console Upgrade')}
              status={relData.panel_upgrade_status}
            />
          ) : null}
        </Card.Content>
      </Card>

      {/* Toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <p className="text-sm text-muted">
          {bi(
            '管理前置加速节点的在线状态、内存与缓存占用，并支持免 SSH 一键无中断升级、直通透传或维护停流。',
            'Monitor Edge node health, memory, and cache utilization; trigger zero-SSH A/B upgrades, bypass, or maintenance drain.',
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
            <option value="degraded">{bi('透传 / 维护中', 'Bypass / Draining')}</option>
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

          <Button
            isDisabled={isFetching}
            size="sm"
            variant="secondary"
            onPress={() => {
              refetch();
              refetchRelease();
            }}
          >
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
            {bi('接入新节点', 'Add Edge Node')}
          </Button>
        </div>
      </div>

      {/* Group Filter Pills & Batch Group Controls */}
      {nodes.length > 0 ? (
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="inline-flex items-center gap-1 pr-1 text-xs text-muted">
              <FolderKanban className="size-3.5" />
              {bi('节点分组:', 'Groups:')}
            </span>
            <button
              className={`rounded-full border px-2.5 py-1 text-xs transition-colors ${
                groupFilter === 'all'
                  ? 'border-accent bg-accent/15 font-medium text-accent'
                  : 'border-border/80 bg-surface text-muted hover:bg-surface-secondary hover:text-foreground'
              }`}
              type="button"
              onClick={() => setGroupFilter('all')}
            >
              {bi('全部', 'All')} ({nodes.length})
            </button>
            {allGroups.map((g) => {
              const cnt = nodes.filter((n) => (n.group_name ?? '').trim() === g).length;
              const active = groupFilter === g;
              return (
                <button
                  key={g}
                  className={`rounded-full border px-2.5 py-1 text-xs transition-colors ${
                    active
                      ? 'border-accent bg-accent/15 font-medium text-accent'
                      : 'border-border/80 bg-surface text-muted hover:bg-surface-secondary hover:text-foreground'
                  }`}
                  type="button"
                  onClick={() => setGroupFilter(g)}
                >
                  {g} ({cnt})
                </button>
              );
            })}
            {allGroups.length > 0 && hasUngrouped ? (
              <button
                className={`rounded-full border px-2.5 py-1 text-xs transition-colors ${
                  groupFilter === '__ungrouped__'
                    ? 'border-accent bg-accent/15 font-medium text-accent'
                    : 'border-border/80 bg-surface text-muted hover:bg-surface-secondary hover:text-foreground'
                }`}
                type="button"
                onClick={() => setGroupFilter('__ungrouped__')}
              >
                {bi('未分组', 'Ungrouped')} (
                {nodes.filter((n) => !(n.group_name ?? '').trim()).length})
              </button>
            ) : null}
          </div>

          {groupScopedNodes.length > 1 ? (
            <div className="flex flex-wrap items-center gap-1.5">
              {groupScopedNodes.some((n) => n.status === 'online') ? (
                <Button
                  isDisabled={actionMut.isPending}
                  size="sm"
                  variant="tertiary"
                  onPress={() => triggerGroupBatchAction('bypass')}
                >
                  <ShieldAlert className="size-3.5" />
                  {bi('本组批量透传', 'Batch Bypass')}
                </Button>
              ) : null}
              {groupScopedNodes.some((n) => n.status === 'bypass' || n.status === 'draining') ? (
                <Button
                  isDisabled={actionMut.isPending}
                  size="sm"
                  variant="secondary"
                  onPress={() => triggerGroupBatchAction('resume')}
                >
                  <PlayCircle className="size-3.5" />
                  {bi('本组批量恢复', 'Batch Resume')}
                </Button>
              ) : null}
            </div>
          ) : null}
        </div>
      ) : null}

      {/* Fleet Summary Strip */}
      {nodes.length > 0 ? (
        <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-5 tabular-nums">
          <div className="rounded-2xl border border-border/80 bg-surface px-4 py-3">
            <div className="text-[11px] text-muted">{bi('在线节点数', 'Online Nodes')}</div>
            <div className="mt-1 text-lg font-semibold text-foreground">
              {onlineCount} / {groupScopedNodes.length}
            </div>
          </div>
          <div className="rounded-2xl border border-border/80 bg-surface px-4 py-3">
            <div className="text-[11px] text-muted">{bi('平均源站延迟', 'Avg Origin Latency')}</div>
            <div className="mt-1 text-lg font-semibold text-foreground">
              {avgRtt > 0 ? `${avgRtt.toFixed(1)} ms` : '—'}
            </div>
          </div>
          <div className="rounded-2xl border border-border/80 bg-surface px-4 py-3">
            <div className="text-[11px] text-muted">{bi('集群内存占用', 'Fleet Memory Used')}</div>
            <div className="mt-1 text-lg font-semibold text-foreground">
              {formatBytes(totalRss)}
            </div>
          </div>
          <div className="rounded-2xl border border-border/80 bg-surface px-4 py-3">
            <div className="text-[11px] text-muted">
              {bi('上下文缓存已用', 'Context Cache Used')}
            </div>
            <div className="mt-1 text-lg font-semibold text-foreground">
              {formatBytes(totalBaseCache)}
            </div>
          </div>
          <div className="rounded-2xl border border-border/80 bg-surface px-4 py-3">
            <div className="text-[11px] text-muted">
              {bi('排队超时直通', 'Queue Timeout Bypasses')}
            </div>
            <div className="mt-1 text-lg font-semibold text-foreground">{totalBypasses}</div>
          </div>
        </div>
      ) : null}

      {/* Onboarding Wizard */}
      {showWizard ? (
        <Card className="rounded-2xl border border-accent/30">
          <Card.Header>
            <Card.Title className="text-base">
              {bi('接入新前置节点（一次性引导令牌）', 'Add Edge Node (One-Time Enrollment Token)')}
            </Card.Title>
            <Card.Description>
              {bi(
                '令牌 1 小时内有效且仅可使用一次；节点上线后自动换发独立长期凭据并开启免 SSH 远程策略同步与升级。',
                'Single-use token valid for 1 hour; once connected, the node receives a dedicated credential for policy sync and zero-SSH updates.',
              )}
            </Card.Description>
          </Card.Header>
          <Card.Content className="space-y-4">
            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-4">
              <TextField name="node-name" value={nodeName} onChange={setNodeName}>
                <Label>{bi('节点名称', 'Node Name')}</Label>
                <Input fullWidth placeholder="edge-hk-01" />
              </TextField>
              <div className="flex flex-col gap-1.5">
                <Label>{bi('线路计费方式', 'Billing Mode')}</Label>
                <Segment
                  aria-label={bi('计费方式', 'Billing Mode')}
                  selectedKey={billingMode}
                  size="sm"
                  onSelectionChange={(k) => setBillingMode(String(k) as BillingMode)}
                >
                  <Segment.Item id="out_only">{bi('仅出站计费', 'Out-Only')}</Segment.Item>
                  <Segment.Item id="bidirectional">{bi('双向计费', 'Bidirectional')}</Segment.Item>
                </Segment>
              </div>
              <TextField name="wan-iface" value={wanIface} onChange={setWanIface}>
                <Label>{bi('外网网卡名', 'WAN Interface')}</Label>
                <Input fullWidth placeholder="eth0" />
              </TextField>
              <TextField name="edge-port" value={port} onChange={setPort}>
                <Label>{bi('本机监听端口', 'Listen Port')}</Label>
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
                {createTokenMut.isPending
                  ? bi('生成中…', 'Generating…')
                  : bi('生成配置与部署命令', 'Generate Deployment Config')}
              </Button>
              <Button size="sm" variant="tertiary" onPress={() => setShowWizard(false)}>
                {bi('收起', 'Close')}
              </Button>
            </div>

            {bundle ? (
              <div className="grid grid-cols-1 gap-4 pt-2 lg:grid-cols-2">
                <CodeSnippetCard
                  code={bundle.edge_toml}
                  copied={copiedKey === 'toml'}
                  title={bi('1. 节点配置文件 (edge.toml)', '1. Node Config (edge.toml)')}
                  onCopy={() => copyText('toml', bundle.edge_toml)}
                />
                <CodeSnippetCard
                  code={bundle.nginx_snippet}
                  copied={copiedKey === 'nginx'}
                  title={bi(
                    '2. Nginx 反向代理配置片段（关闭缓冲 / 禁止 POST 重试）',
                    '2. Nginx Proxy Snippet (no buffering / no POST retry)',
                  )}
                  onCopy={() => copyText('nginx', bundle.nginx_snippet)}
                />
                <CodeSnippetCard
                  code={bundle.systemd_unit}
                  copied={copiedKey === 'systemd'}
                  title={bi('3. systemd 后台服务单元', '3. systemd Service Unit')}
                  onCopy={() => copyText('systemd', bundle.systemd_unit)}
                />
                <CodeSnippetCard
                  code={bundle.start_cmd}
                  copied={copiedKey === 'cmd'}
                  title={bi('4. 快速调试启动命令', '4. Quick Launch Command')}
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
                {nodes.length > 0
                  ? bi('没有匹配该状态的节点', 'No nodes match this status')
                  : bi('尚未接入任何前置节点', 'No edge nodes onboarded yet')}
              </EmptyState.Title>
              <EmptyState.Description>
                {nodes.length > 0
                  ? bi(
                      '切换上方状态筛选查看全部节点。',
                      'Change the status filter above to view all nodes.',
                    )
                  : bi(
                      '点击右上角「接入新节点」生成配置并启动服务即可自动上线。',
                      'Click "Add Edge Node" above to generate a config and bring your first node online.',
                    )}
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
                  <th className="py-2.5 pr-3 font-medium">
                    {bi('节点名称 / 端口', 'Node / Port')}
                  </th>
                  <th className="py-2.5 pr-3 font-medium">{bi('版本', 'Version')}</th>
                  <th className="py-2.5 pr-3 font-medium">{bi('计费方式', 'Billing')}</th>
                  <th className="py-2.5 pr-3 font-medium">{bi('状态', 'Status')}</th>
                  <th className="py-2.5 pr-3 text-right font-medium">
                    {bi('源站延迟', 'Latency')}
                  </th>
                  <th className="py-2.5 pr-3 text-right font-medium">{bi('内存占用', 'Memory')}</th>
                  <th className="py-2.5 pr-3 font-medium">{bi('上下文缓存', 'Context Cache')}</th>
                  <th className="py-2.5 pr-3 text-right font-medium">
                    {bi('策略 / 心跳', 'Policy / Heartbeat')}
                  </th>
                  <th className="py-2.5 text-right font-medium">{bi('运维操作', 'Actions')}</th>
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
                  const canUpgrade =
                    node.status !== 'offline' &&
                    Boolean(s.updater_ready) &&
                    Boolean(latestVersion) &&
                    !isUpgradeActive(node.upgrade_status);
                  const outdated = Boolean(
                    latestVersion && (!s.version || compareSemver(s.version, latestVersion) < 0),
                  );
                  return (
                    <tr key={node.id} className="hover:bg-surface-secondary/40">
                      <td className="py-3 pr-3">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="font-semibold text-foreground">{nodeLabel(node)}</span>
                          {node.group_name ? (
                            <Chip color="accent" size="sm" variant="soft">
                              {node.group_name}
                            </Chip>
                          ) : null}
                        </div>
                        <div className="font-mono text-[11px] text-muted">
                          {node.display_name && node.display_name !== node.name
                            ? `${node.name} · `
                            : ''}
                          {s.arch || 'linux'}
                          {s.listen_port ? ` · :${s.listen_port}` : ''}
                        </div>
                      </td>
                      <td className="py-3 pr-3">{renderUpgradeBadge(node)}</td>
                      <td className="py-3 pr-3">
                        <Chip
                          color={node.billing_mode === 'bidirectional' ? 'accent' : 'default'}
                          size="sm"
                          variant="soft"
                        >
                          {node.billing_mode === 'bidirectional'
                            ? bi('双向计费', 'Bidirectional')
                            : bi('仅出站', 'Out-Only')}
                        </Chip>
                      </td>
                      <td className="py-3 pr-3">
                        <StatusChip status={node.status} />
                      </td>
                      <td className="py-3 pr-3 text-right font-medium text-foreground">
                        {s.rtt_ms > 0 ? `${s.rtt_ms.toFixed(1)} ms` : '—'}
                      </td>
                      <td className="py-3 pr-3 text-right">{formatBytes(s.rss_bytes)}</td>
                      <td className="min-w-36 py-3 pr-3">
                        <div className="mb-1 flex justify-between text-[11px]">
                          <span className="text-muted">{formatBytes(s.base_cache_bytes)}</span>
                          <span className="font-medium text-foreground">{basePct}%</span>
                        </div>
                        <ProgressBar
                          aria-label={bi('上下文缓存使用率', 'Context cache usage')}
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
                        <div>v{node.synced_version}</div>
                        <div className="font-mono text-[11px]">
                          {node.last_heartbeat_ms > 0
                            ? formatTimeShort(node.last_heartbeat_ms, true)
                            : '—'}
                        </div>
                      </td>
                      <td className="whitespace-nowrap py-3 text-right">
                        <div className="inline-flex items-center gap-1">
                          {canUpgrade ? (
                            <Button
                              size="sm"
                              variant={outdated ? 'primary' : 'secondary'}
                              onPress={() =>
                                setPendingConfirm({
                                  title: bi(
                                    `升级节点 ${node.name} 至 ${latestVersion}`,
                                    `Upgrade ${node.name} to ${latestVersion}`,
                                  ),
                                  description: bi(
                                    '节点将自动下载安装包、校验 SHA-256 并通过 A/B 双槽零中断切换；若失败则自动回滚。',
                                    'Downloads release, verifies SHA-256, and performs zero-downtime A/B slot switch with auto-rollback.',
                                  ),
                                  confirmLabel: bi(`升级至 ${latestVersion}`, `Upgrade`),
                                  run: () =>
                                    upgradeNodeMut.mutate({ id: node.id, version: latestVersion }),
                                })
                              }
                            >
                              <ArrowUpCircle className="size-3.5" />
                              {bi('升级', 'Upgrade')}
                            </Button>
                          ) : null}
                          {node.status !== 'online' ? (
                            <Button
                              isDisabled={node.status === 'offline' || actionMut.isPending}
                              size="sm"
                              variant="primary"
                              onPress={() => actionMut.mutate({ id: node.id, action: 'resume' })}
                            >
                              {bi('恢复', 'Resume')}
                            </Button>
                          ) : (
                            <Button
                              isDisabled={actionMut.isPending}
                              size="sm"
                              variant="secondary"
                              onPress={() => actionMut.mutate({ id: node.id, action: 'bypass' })}
                            >
                              {bi('透传', 'Bypass')}
                            </Button>
                          )}
                          <Button
                            isDisabled={node.status === 'offline' || actionMut.isPending}
                            size="sm"
                            variant="tertiary"
                            onPress={() => actionMut.mutate({ id: node.id, action: 'drain' })}
                          >
                            {bi('停流', 'Drain')}
                          </Button>
                          <Button
                            aria-label={bi(
                              `编辑 ${nodeLabel(node)} 分组与备注`,
                              `Edit ${nodeLabel(node)}`,
                            )}
                            size="sm"
                            variant="tertiary"
                            onPress={() => openEditNode(node)}
                          >
                            <Pencil className="size-3.5" />
                          </Button>
                          {node.status === 'offline' ? (
                            <Button
                              aria-label={bi(
                                `删除离线节点 ${nodeLabel(node)}`,
                                `Delete ${nodeLabel(node)}`,
                              )}
                              size="sm"
                              variant="tertiary"
                              onPress={() =>
                                setPendingConfirm({
                                  title: bi(
                                    `删除离线节点 ${nodeLabel(node)}`,
                                    `Delete Offline Node ${nodeLabel(node)}`,
                                  ),
                                  description: bi(
                                    '将永久移除该离线节点及其历史统计记录（不影响其他在线节点）。',
                                    'Permanently deletes this offline node and its historical telemetry.',
                                  ),
                                  confirmLabel: bi('确认删除', 'Delete Node'),
                                  danger: true,
                                  run: () => deleteNodeMut.mutate(node.id),
                                })
                              }
                            >
                              <Trash2 className="size-3.5 text-danger" />
                            </Button>
                          ) : null}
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
            const outdated = Boolean(
              latestVersion && (!s.version || compareSemver(s.version, latestVersion) < 0),
            );
            const busyUpgrade = isUpgradeActive(node.upgrade_status);

            return (
              <Card key={node.id} className="rounded-2xl">
                <Card.Header className="flex-row items-start justify-between gap-3">
                  <div className="space-y-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <Server className="size-4 text-accent" />
                      <Card.Title className="text-base">{nodeLabel(node)}</Card.Title>
                      {node.group_name ? (
                        <Chip color="accent" size="sm" variant="soft">
                          <FolderKanban className="size-3" />
                          {node.group_name}
                        </Chip>
                      ) : null}
                      <StatusChip status={node.status} />
                      {renderUpgradeBadge(node)}
                      <Chip
                        color={node.billing_mode === 'bidirectional' ? 'accent' : 'default'}
                        size="sm"
                        variant="soft"
                      >
                        {node.billing_mode === 'bidirectional'
                          ? bi('双向计费', 'Bidirectional')
                          : bi('仅出站计费', 'Out-Only')}
                      </Chip>
                    </div>
                    <Card.Description className="font-mono text-xs">
                      {node.display_name && node.display_name !== node.name
                        ? `${node.name} · `
                        : ''}
                      {s.arch ? `${s.arch}/${s.libc || 'gnu'}` : 'linux'}
                      {s.listen_port ? ` · :${s.listen_port}` : ''}
                      {s.uptime_secs
                        ? ` · ${bi('运行', 'Up')} ${formatUptime(s.uptime_secs, lang)}`
                        : ''}{' '}
                      · {bi('策略', 'Policy')} v{node.synced_version} · {bi('心跳', 'Heartbeat')}{' '}
                      {node.last_heartbeat_ms > 0
                        ? formatTimeShort(node.last_heartbeat_ms, true)
                        : '—'}
                    </Card.Description>
                    {(node.tags && node.tags.length > 0) ||
                    node.note ||
                    typeof node.unit_price_per_gib === 'number' ? (
                      <div className="flex flex-wrap items-center gap-1.5 pt-0.5 text-[11px]">
                        {(node.tags ?? []).map((t) => (
                          <span
                            key={t}
                            className="inline-flex items-center gap-1 rounded-md bg-surface-secondary px-1.5 py-0.5 text-muted"
                          >
                            <Tag className="size-2.5" />
                            {t}
                          </span>
                        ))}
                        {typeof node.unit_price_per_gib === 'number' &&
                        node.unit_price_per_gib > 0 ? (
                          <span className="inline-flex items-center gap-1 rounded-md bg-success/12 px-1.5 py-0.5 font-mono text-success">
                            <Coins className="size-2.5" />
                            {lang === 'en' ? '$' : '¥'}
                            {node.unit_price_per_gib}/GiB
                          </span>
                        ) : null}
                        {node.note ? <span className="text-muted">· {node.note}</span> : null}
                      </div>
                    ) : null}
                  </div>
                  <div className="text-right tabular-nums">
                    <div className="text-xs text-muted">{bi('源站延迟', 'Origin RTT')}</div>
                    <div className="text-sm font-semibold text-foreground">
                      {s.rtt_ms > 0
                        ? `${s.rtt_ms < 1 ? s.rtt_ms.toFixed(2) : s.rtt_ms.toFixed(1)} ms`
                        : '—'}
                    </div>
                  </div>
                </Card.Header>

                <Card.Content className="space-y-4">
                  {node.upgrade_status && node.upgrade_status.phase !== 'idle' ? (
                    <UpgradeStatusStrip
                      label={bi('远程升级状态', 'Remote Upgrade')}
                      status={node.upgrade_status}
                    />
                  ) : null}

                  <div className="grid grid-cols-3 gap-3 rounded-xl bg-surface-secondary/50 p-3 text-xs tabular-nums">
                    <div>
                      <div className="text-muted">{bi('内存占用', 'Memory Used')}</div>
                      <div className="mt-0.5 text-sm font-semibold text-foreground">
                        {formatBytes(s.rss_bytes)}
                      </div>
                    </div>
                    <div>
                      <div className="text-muted">{bi('在途请求缓冲', 'In-Flight Buffer')}</div>
                      <div className="mt-0.5 text-sm font-semibold text-foreground">
                        {formatBytes(s.inflight_bytes)}
                      </div>
                    </div>
                    <div>
                      <div className="text-muted">{bi('排队超时直通', 'Queue Bypasses')}</div>
                      <div className="mt-0.5 text-sm font-semibold text-foreground">
                        {s.queue_bypasses}
                      </div>
                    </div>
                  </div>

                  <div className="space-y-3 text-xs">
                    <div className="space-y-1">
                      <div className="flex justify-between tabular-nums">
                        <span className="text-muted">
                          {bi(
                            `上下文缓存（压缩存储 · ${s.base_cache_entries} 条对话）`,
                            `Context Cache (Compressed · ${s.base_cache_entries} entries)`,
                          )}
                        </span>
                        <span className="font-medium text-foreground">
                          {formatBytes(s.base_cache_bytes)} / {formatBytes(s.base_cache_max_bytes)}{' '}
                          ({basePct}%)
                        </span>
                      </div>
                      <ProgressBar
                        aria-label={bi('上下文缓存使用率', 'Context cache usage')}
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
                        <span className="text-muted">
                          {bi('重复附件索引（仅存哈希）', 'Attachment Index (Hash-Only)')}
                        </span>
                        <span className="font-medium text-foreground">
                          {s.blob_index_entries.toLocaleString()} /{' '}
                          {s.blob_index_max_entries.toLocaleString()} ({blobPct}%)
                        </span>
                      </div>
                      <ProgressBar
                        aria-label={bi('重复附件索引使用率', 'Attachment index usage')}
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

                  <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
                    <div className="flex flex-wrap items-center gap-2">
                      {s.updater_ready ? (
                        <>
                          {latestVersion ? (
                            <Button
                              isDisabled={
                                node.status === 'offline' || busyUpgrade || upgradeNodeMut.isPending
                              }
                              size="sm"
                              variant={outdated ? 'primary' : 'secondary'}
                              onPress={() =>
                                setPendingConfirm({
                                  title: bi(
                                    `升级 ${node.name} 至 ${latestVersion}`,
                                    `Upgrade ${node.name} to ${latestVersion}`,
                                  ),
                                  description: bi(
                                    `节点将自动从官方源下载 ${latestVersion}、核验 SHA-256，并在空闲槽位启动验收后无中断切槽（异常自动回滚）。`,
                                    `Downloads ${latestVersion} from the pinned release source, verifies SHA-256, boots standby slot, and switches with zero downtime (auto-rollback on failure).`,
                                  ),
                                  confirmLabel: bi(`确认升级至 ${latestVersion}`, `Upgrade`),
                                  run: () =>
                                    upgradeNodeMut.mutate({ id: node.id, version: latestVersion }),
                                })
                              }
                            >
                              <ArrowUpCircle className="size-3.5" />
                              {outdated
                                ? bi(`升级至 ${latestVersion}`, `Upgrade → ${latestVersion}`)
                                : bi('重新校验升级', 'Re-Verify Upgrade')}
                            </Button>
                          ) : null}
                          <Button
                            isDisabled={
                              node.status === 'offline' || busyUpgrade || rollbackNodeMut.isPending
                            }
                            size="sm"
                            variant="tertiary"
                            onPress={() =>
                              setPendingConfirm({
                                title: bi(`回滚 ${node.name} 至上一版本`, `Rollback ${node.name}`),
                                description: bi(
                                  '将把该节点恢复为升级前备份的 .prev 版本并通过 A/B 双槽零中断切回。',
                                  'Restores the previous .prev binary backup and switches back cleanly via A/B slots.',
                                ),
                                confirmLabel: bi('确认回滚', 'Rollback'),
                                danger: true,
                                run: () => rollbackNodeMut.mutate(node.id),
                              })
                            }
                          >
                            <RotateCcw className="size-3.5" />
                            {bi('回滚上版', 'Rollback')}
                          </Button>
                        </>
                      ) : (
                        <Button
                          size="sm"
                          variant="tertiary"
                          onPress={() => copyText(`ota-${node.id}`, otaEnableCmd('edge'))}
                        >
                          {copiedKey === `ota-${node.id}` ? (
                            <Check className="size-3.5 text-success" />
                          ) : (
                            <Wrench className="size-3.5" />
                          )}
                          {copiedKey === `ota-${node.id}`
                            ? bi('已复制一次性启用命令', 'Copied OTA Setup Cmd')
                            : bi('启用免 SSH 升级', 'Enable Zero-SSH OTA')}
                        </Button>
                      )}
                    </div>

                    <div className="flex flex-wrap items-center gap-2">
                      {node.status !== 'online' ? (
                        <Button
                          isDisabled={node.status === 'offline' || actionMut.isPending}
                          size="sm"
                          variant="primary"
                          onPress={() => actionMut.mutate({ id: node.id, action: 'resume' })}
                        >
                          <PlayCircle className="size-3.5" />
                          {bi('恢复加速', 'Resume')}
                        </Button>
                      ) : (
                        <Button
                          isDisabled={actionMut.isPending}
                          size="sm"
                          variant="secondary"
                          onPress={() => actionMut.mutate({ id: node.id, action: 'bypass' })}
                        >
                          <ShieldAlert className="size-3.5" />
                          {bi('直通透传', 'Bypass')}
                        </Button>
                      )}
                      <Button
                        isDisabled={node.status === 'offline' || actionMut.isPending}
                        size="sm"
                        variant="tertiary"
                        onPress={() => actionMut.mutate({ id: node.id, action: 'drain' })}
                      >
                        <PauseCircle className="size-3.5" />
                        {bi('维护停流', 'Drain')}
                      </Button>
                      <Button size="sm" variant="tertiary" onPress={() => openEditNode(node)}>
                        <Pencil className="size-3.5" />
                        {bi('分组/备注', 'Edit Info')}
                      </Button>
                      {node.status === 'offline' ? (
                        <Button
                          size="sm"
                          variant="tertiary"
                          onPress={() =>
                            setPendingConfirm({
                              title: bi(
                                `删除离线节点 ${nodeLabel(node)}`,
                                `Delete Offline Node ${nodeLabel(node)}`,
                              ),
                              description: bi(
                                '将永久移除该离线节点及其历史统计记录（不影响其他在线节点）。',
                                'Permanently deletes this offline node and its historical telemetry.',
                              ),
                              confirmLabel: bi('确认删除', 'Delete Node'),
                              danger: true,
                              run: () => deleteNodeMut.mutate(node.id),
                            })
                          }
                        >
                          <Trash2 className="size-3.5 text-danger" />
                          {bi('删除', 'Delete')}
                        </Button>
                      ) : null}
                    </div>
                  </div>
                </Card.Content>
              </Card>
            );
          })}
        </div>
      )}

      {/* Edit Node Metadata Modal (<dialog>, Modern Web Guidance compliant) */}
      <dialog
        ref={editDialogRef}
        aria-labelledby={`${idPrefix}-edit-node-title`}
        className="m-auto w-full max-w-md rounded-2xl border border-border bg-surface p-0 text-foreground shadow-2xl"
        onClose={() => {
          const dlg = editDialogRef.current;
          if (dlg) dlg.returnValue = '';
          setEditDraft(null);
        }}
      >
        {editDraft ? (
          <form
            aria-labelledby={`${idPrefix}-edit-node-title`}
            className="space-y-4 p-5"
            onSubmit={(e) => {
              e.preventDefault();
              const parsedPrice = Number.parseFloat(editDraft.unitPriceText.trim());
              const unit_price_per_gib =
                editDraft.unitPriceText.trim().length > 0 &&
                Number.isFinite(parsedPrice) &&
                parsedPrice >= 0
                  ? parsedPrice
                  : null;
              const tags = editDraft.tagsText
                .split(/[,，]/)
                .map((s) => s.trim())
                .filter(Boolean);
              updateMetaMut.mutate({
                id: editDraft.id,
                payload: {
                  display_name: editDraft.displayName.trim(),
                  group_name: editDraft.groupName.trim(),
                  tags,
                  note: editDraft.note.trim(),
                  unit_price_per_gib,
                },
              });
            }}
          >
            <div className="space-y-1">
              <h1
                className="text-base font-semibold text-foreground"
                id={`${idPrefix}-edit-node-title`}
              >
                {bi('编辑节点分组与备注', 'Edit Node Metadata')}
              </h1>
              <p className="font-mono text-xs text-muted">{editDraft.rawName}</p>
            </div>

            <div className="space-y-3 text-xs">
              <div className="flex flex-col gap-1">
                <label className="font-medium text-foreground" htmlFor={`${idPrefix}-dn`}>
                  {bi('显示别名（留空则显示原始节点名）', 'Display Alias (Optional)')}
                </label>
                <input
                  ref={editNameInputRef}
                  className="h-9 rounded-xl border border-border bg-background px-3 text-sm text-foreground"
                  id={`${idPrefix}-dn`}
                  maxLength={64}
                  name="display_name"
                  placeholder={editDraft.rawName}
                  value={editDraft.displayName}
                  onChange={(e) => setEditDraft({ ...editDraft, displayName: e.target.value })}
                />
              </div>

              <div className="flex flex-col gap-1">
                <label className="font-medium text-foreground" htmlFor={`${idPrefix}-grp`}>
                  {bi('所属分组（如：美西 GIA / 香港 CN2 / 日本）', 'Group Name')}
                </label>
                <input
                  className="h-9 rounded-xl border border-border bg-background px-3 text-sm text-foreground"
                  id={`${idPrefix}-grp`}
                  list={`${idPrefix}-groups-list`}
                  maxLength={48}
                  name="group_name"
                  placeholder={bi('输入新分组或选择已有分组', 'Enter or pick a group')}
                  value={editDraft.groupName}
                  onChange={(e) => setEditDraft({ ...editDraft, groupName: e.target.value })}
                />
                <datalist id={`${idPrefix}-groups-list`}>
                  {allGroups.map((g) => (
                    <option key={g} value={g} />
                  ))}
                </datalist>
              </div>

              <div className="flex flex-col gap-1">
                <label className="font-medium text-foreground" htmlFor={`${idPrefix}-tags`}>
                  {bi('标签（逗号分隔，最多 12 个）', 'Tags (comma-separated)')}
                </label>
                <input
                  className="h-9 rounded-xl border border-border bg-background px-3 text-sm text-foreground"
                  id={`${idPrefix}-tags`}
                  name="tags"
                  placeholder={bi('如：dmit, cn2-gia, 主力', 'e.g. dmit, cn2-gia, prod')}
                  value={editDraft.tagsText}
                  onChange={(e) => setEditDraft({ ...editDraft, tagsText: e.target.value })}
                />
              </div>

              <div className="flex flex-col gap-1">
                <label className="font-medium text-foreground" htmlFor={`${idPrefix}-price`}>
                  {bi(
                    '节点独立流量单价（元/GiB，可选；总览页将据此精确核算）',
                    'Custom Traffic Unit Price ($/GiB, Optional)',
                  )}
                </label>
                <input
                  className="h-9 rounded-xl border border-border bg-background px-3 text-sm text-foreground"
                  id={`${idPrefix}-price`}
                  min="0"
                  name="unit_price_per_gib"
                  placeholder={bi('如 0.80', 'e.g. 0.09')}
                  step="0.01"
                  type="number"
                  value={editDraft.unitPriceText}
                  onChange={(e) => setEditDraft({ ...editDraft, unitPriceText: e.target.value })}
                />
              </div>

              <div className="flex flex-col gap-1">
                <label className="font-medium text-foreground" htmlFor={`${idPrefix}-note`}>
                  {bi('运维备注', 'Operator Note')}
                </label>
                <input
                  className="h-9 rounded-xl border border-border bg-background px-3 text-sm text-foreground"
                  id={`${idPrefix}-note`}
                  maxLength={256}
                  name="note"
                  placeholder={bi('如：2T/月 双向计费，2027-06 到期', 'e.g. 2TB/mo bidirectional')}
                  value={editDraft.note}
                  onChange={(e) => setEditDraft({ ...editDraft, note: e.target.value })}
                />
              </div>
            </div>

            <div className="flex items-center justify-end gap-2 pt-2">
              <button
                className="inline-flex h-8 items-center justify-center rounded-xl border border-border bg-surface-secondary px-3.5 text-xs font-medium text-foreground transition-colors hover:bg-surface-secondary/80"
                type="button"
                onClick={() => setEditDraft(null)}
              >
                {bi('取消', 'Cancel')}
              </button>
              <button
                className="inline-flex h-8 items-center justify-center rounded-xl bg-accent px-4 text-xs font-medium text-white transition-colors hover:bg-accent/90 disabled:opacity-50"
                disabled={updateMetaMut.isPending}
                type="submit"
              >
                {updateMetaMut.isPending ? bi('保存中…', 'Saving…') : bi('保存更改', 'Save')}
              </button>
            </div>
          </form>
        ) : null}
      </dialog>

      {/* Native <dialog> Confirmation Modal (Modern Web Guidance compliant: no role="dialog", autofocus safe cancel) */}
      <dialog
        ref={dialogRef}
        aria-labelledby="vg-upgrade-confirm-title"
        className="m-auto w-full max-w-md rounded-2xl border border-border bg-surface p-0 text-foreground shadow-2xl"
        onClose={() => {
          const dlg = dialogRef.current;
          const choice = dlg?.returnValue ?? '';
          if (dlg) dlg.returnValue = '';
          const act = pendingConfirm;
          setPendingConfirm(null);
          if (choice === 'confirm' && act) {
            act.run();
          }
        }}
      >
        {pendingConfirm ? (
          <form className="space-y-4 p-5" method="dialog">
            <div className="space-y-1.5">
              <h1 className="text-base font-semibold text-foreground" id="vg-upgrade-confirm-title">
                {pendingConfirm.title}
              </h1>
              <p className="text-xs leading-relaxed text-muted">{pendingConfirm.description}</p>
            </div>
            <div className="flex items-center justify-end gap-2 pt-1">
              <button
                ref={cancelBtnRef}
                className="inline-flex h-8 items-center justify-center rounded-xl border border-border bg-surface-secondary px-3.5 text-xs font-medium text-foreground transition-colors hover:bg-surface-secondary/80"
                type="submit"
                value="cancel"
              >
                {bi('取消', 'Cancel')}
              </button>
              <button
                className={`inline-flex h-8 items-center justify-center rounded-xl px-3.5 text-xs font-medium text-white transition-colors ${
                  pendingConfirm.danger
                    ? 'bg-danger hover:bg-danger/90'
                    : 'bg-accent hover:bg-accent/90'
                }`}
                type="submit"
                value="confirm"
              >
                {pendingConfirm.confirmLabel}
              </button>
            </div>
          </form>
        ) : null}
      </dialog>
    </div>
  );
}

function UpgradeStatusStrip({ label, status }: { label: string; status: UpgradeStatusPayload }) {
  const { bi } = useI18n();
  const meta = upgradePhaseMeta(status.phase, bi);
  return (
    <div
      className="space-y-1.5 rounded-xl border border-border/80 bg-surface-secondary/40 px-3 py-2.5 text-xs"
      role="status"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex items-center gap-2">
          {status.phase === 'completed' ? <CheckCircle2 className="size-3.5 text-success" /> : null}
          <span className="font-medium text-foreground">
            {label} ({status.target_version})
          </span>
          <Chip color={meta.color} size="sm" variant="soft">
            {meta.label}
          </Chip>
        </div>
        <span className="font-mono text-[11px] text-muted">
          {formatTimeShort(status.ts_ms, true)}
        </span>
      </div>
      {status.message ? <div className="text-[11px] text-muted">{status.message}</div> : null}
      <ProgressBar
        aria-label={label}
        color={meta.color === 'default' ? 'accent' : meta.color}
        size="sm"
        value={meta.pct}
      >
        <ProgressBar.Track>
          <ProgressBar.Fill />
        </ProgressBar.Track>
      </ProgressBar>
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
  const { bi } = useI18n();
  return (
    <div className="flex flex-col overflow-hidden rounded-xl border border-border bg-surface-secondary/40">
      <div className="flex items-center justify-between border-b border-border px-3 py-2">
        <span className="text-xs font-medium text-foreground">{title}</span>
        <Button size="sm" variant="ghost" onPress={onCopy}>
          {copied ? <Check className="size-3.5 text-success" /> : <Copy className="size-3.5" />}
          {copied ? bi('已复制', 'Copied') : bi('复制', 'Copy')}
        </Button>
      </div>
      <pre className="max-h-56 overflow-auto p-3 font-mono text-xs leading-relaxed text-foreground/90">
        {code}
      </pre>
    </div>
  );
}
