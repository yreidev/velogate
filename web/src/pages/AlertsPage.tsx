import { Button, Card, Chip } from '@heroui/react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import {
  Bell,
  BellRing,
  CheckCircle2,
  Pencil,
  Plus,
  RefreshCw,
  Send,
  ShieldAlert,
  Trash2,
} from 'lucide-react';
import { useEffect, useId, useRef, useState } from 'react';
import { EmptyState } from '../components/ui';
import {
  type AlertChannelInput,
  type AlertChannelKind,
  type AlertChannelPublic,
  type AlertRuleConfig,
  api,
  formatTimeShort,
} from '../lib/api';
import { useI18n } from '../lib/i18n';

const CHANNEL_KINDS: Array<{ id: AlertChannelKind; labelZh: string; labelEn: string }> = [
  { id: 'telegram', labelZh: 'Telegram 机器人', labelEn: 'Telegram Bot' },
  { id: 'feishu', labelZh: '飞书 / Lark 群机器人', labelEn: 'Feishu / Lark' },
  { id: 'dingtalk', labelZh: '钉钉群机器人', labelEn: 'DingTalk' },
  { id: 'wecom', labelZh: '企业微信机器人', labelEn: 'WeCom' },
  { id: 'bark', labelZh: 'Bark (iOS 推送)', labelEn: 'Bark (iOS)' },
  { id: 'webhook', labelZh: '通用 JSON Webhook', labelEn: 'Generic Webhook' },
];

function kindLabel(kind: AlertChannelKind, lang: 'zh' | 'en'): string {
  const item = CHANNEL_KINDS.find((k) => k.id === kind);
  if (!item) return kind;
  return lang === 'en' ? item.labelEn : item.labelZh;
}

function ruleLabel(ruleKey: string, bi: (zh: string, en: string) => string): string {
  switch (ruleKey) {
    case 'node_offline':
      return bi('节点离线 / 恢复', 'Node Offline / Recovery');
    case 'high_409':
      return bi('缓存补传激增', 'High Cache Retries');
    case 'high_retrans':
      return bi('回源丢包重传', 'High Retransmits');
    case 'high_rss':
      return bi('内存占用预警', 'High Memory RSS');
    case 'upgrade_result':
      return bi('远程升级状态', 'OTA Upgrade Status');
    default:
      return ruleKey;
  }
}

interface ChannelDraft {
  id?: string;
  name: string;
  kind: AlertChannelKind;
  enabled: boolean;
  target_url: string;
  secret: string;
  clear_secret: boolean;
  chat_id: string;
  has_existing_secret?: boolean;
  existing_preview?: string;
}

interface ConfirmDialogAction {
  title: string;
  description: string;
  confirmLabel: string;
  run: () => void;
}

export function AlertsPage() {
  const qc = useQueryClient();
  const { lang, bi } = useI18n();
  const idPrefix = useId();
  const [toast, setToast] = useState<{ text: string; tone: 'success' | 'danger' } | null>(null);
  const [testingId, setTestingId] = useState<string | null>(null);

  // Channel modal state (native <dialog>, Modern Web Guidance compliant)
  const [channelDraft, setChannelDraft] = useState<ChannelDraft | null>(null);
  const [channelFormErr, setChannelFormErr] = useState<string | null>(null);
  const channelDialogRef = useRef<HTMLDialogElement | null>(null);
  const nameInputRef = useRef<HTMLInputElement | null>(null);

  // Confirm modal state (delete channel / clear events)
  const [confirmAction, setConfirmAction] = useState<ConfirmDialogAction | null>(null);
  const confirmDialogRef = useRef<HTMLDialogElement | null>(null);
  const confirmCancelRef = useRef<HTMLButtonElement | null>(null);

  const flash = (text: string, tone: 'success' | 'danger' = 'success') => {
    setToast({ text, tone });
    setTimeout(() => setToast((cur) => (cur?.text === text ? null : cur)), 5000);
  };

  useEffect(() => {
    const dlg = channelDialogRef.current;
    if (!dlg) return;
    if (channelDraft && !dlg.open) {
      dlg.showModal();
      nameInputRef.current?.focus();
    } else if (!channelDraft && dlg.open) {
      dlg.close();
    }
  }, [channelDraft]);

  useEffect(() => {
    const dlg = confirmDialogRef.current;
    if (!dlg) return;
    if (confirmAction && !dlg.open) {
      dlg.showModal();
      confirmCancelRef.current?.focus();
    } else if (!confirmAction && dlg.open) {
      dlg.close();
    }
  }, [confirmAction]);

  const { data: channelsData, isFetching: fetchingChannels } = useQuery({
    queryKey: ['alert-channels'],
    queryFn: api.alertChannels,
  });
  const { data: rulesData } = useQuery({
    queryKey: ['alert-rules'],
    queryFn: api.alertRules,
  });
  const {
    data: eventsData,
    isFetching: fetchingEvents,
    refetch: refetchEvents,
  } = useQuery({
    queryKey: ['alert-events'],
    queryFn: () => api.alertEvents(100),
    refetchInterval: 15_000,
  });

  const [rulesDraft, setRulesDraft] = useState<AlertRuleConfig | null>(null);
  useEffect(() => {
    if (rulesData?.rules) {
      setRulesDraft(rulesData.rules);
    }
  }, [rulesData]);

  const saveChannelMut = useMutation({
    mutationFn: async (draft: ChannelDraft) => {
      const payload: AlertChannelInput = {
        name: draft.name.trim(),
        kind: draft.kind,
        enabled: draft.enabled,
        target_url: draft.target_url.trim() || undefined,
        secret: draft.secret.trim() || undefined,
        clear_secret: draft.clear_secret,
        chat_id: draft.chat_id.trim(),
      };
      if (draft.id) {
        return api.updateAlertChannel(draft.id, payload);
      }
      return api.createAlertChannel(payload);
    },
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ['alert-channels'] });
      setChannelDraft(null);
      setChannelFormErr(null);
      flash(bi('通知渠道已保存', 'Alert channel saved'));
    },
    onError: (err) => {
      setChannelFormErr(err instanceof Error ? err.message : bi('保存失败', 'Save failed'));
    },
  });

  const toggleChannelMut = useMutation({
    mutationFn: (ch: AlertChannelPublic) =>
      api.updateAlertChannel(ch.id, {
        name: ch.name,
        kind: ch.kind,
        enabled: !ch.enabled,
        chat_id: ch.chat_id,
      }),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ['alert-channels'] });
    },
    onError: (err) => {
      flash(err instanceof Error ? err.message : bi('切换状态失败', 'Toggle failed'), 'danger');
    },
  });

  const deleteChannelMut = useMutation({
    mutationFn: (id: string) => api.deleteAlertChannel(id),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ['alert-channels'] });
      flash(bi('通知渠道已删除', 'Alert channel deleted'));
    },
    onError: (err) => {
      flash(err instanceof Error ? err.message : bi('删除失败', 'Delete failed'), 'danger');
    },
  });

  const testChannelMut = useMutation({
    mutationFn: async (id: string) => {
      setTestingId(id);
      try {
        return await api.testAlertChannel(id);
      } finally {
        setTestingId(null);
      }
    },
    onSuccess: () => {
      flash(bi('测试通知已发送成功，请检查对应接收端', 'Test alert delivered successfully'));
    },
    onError: (err) => {
      flash(
        err instanceof Error ? err.message : bi('测试推送失败', 'Test delivery failed'),
        'danger',
      );
    },
  });

  const saveRulesMut = useMutation({
    mutationFn: (r: AlertRuleConfig) => api.saveAlertRules(r),
    onSuccess: (res) => {
      qc.setQueryData(['alert-rules'], res);
      flash(bi('告警规则与阈值已保存并立即生效', 'Alert rules saved and active immediately'));
    },
    onError: (err) => {
      flash(
        err instanceof Error ? err.message : bi('保存规则失败', 'Failed saving rules'),
        'danger',
      );
    },
  });

  const clearEventsMut = useMutation({
    mutationFn: api.clearAlertEvents,
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ['alert-events'] });
      qc.invalidateQueries({ queryKey: ['overview'] });
      flash(bi('已清空历史告警记录', 'Alert history cleared'));
    },
  });

  const channels = channelsData?.channels ?? [];
  const events = eventsData?.events ?? [];

  const openCreateChannel = () => {
    setChannelFormErr(null);
    setChannelDraft({
      name: '',
      kind: 'telegram',
      enabled: true,
      target_url: '',
      secret: '',
      clear_secret: false,
      chat_id: '',
    });
  };

  const openEditChannel = (ch: AlertChannelPublic) => {
    setChannelFormErr(null);
    setChannelDraft({
      id: ch.id,
      name: ch.name,
      kind: ch.kind,
      enabled: ch.enabled,
      target_url: '',
      secret: '',
      clear_secret: false,
      chat_id: ch.chat_id,
      has_existing_secret: ch.has_secret,
      existing_preview: ch.target_preview,
    });
  };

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

      {/* Section 1: Alert Channels */}
      <Card className="rounded-2xl">
        <Card.Header className="flex-row flex-wrap items-center justify-between gap-3">
          <div>
            <Card.Title className="flex items-center gap-2 text-base">
              <BellRing className="size-4 text-accent" />
              {bi('通知渠道管理', 'Notification Channels')}
            </Card.Title>
            <Card.Description>
              {bi(
                '支持 Telegram、飞书、钉钉、企业微信、Bark 与通用 Webhook。通知仅含节点状态与数值指标，绝不泄露 Prompt 或 API Key。',
                'Supports Telegram, Feishu/Lark, DingTalk, WeCom, Bark, and generic JSON webhooks. Only sanitized operational metrics are sent—never prompts or API keys.',
              )}
            </Card.Description>
          </div>
          <Button size="sm" variant="primary" onPress={openCreateChannel}>
            <Plus className="size-4" />
            {bi('新增通知渠道', 'Add Channel')}
          </Button>
        </Card.Header>
        <Card.Content>
          {channels.length === 0 ? (
            <EmptyState className="py-10">
              <EmptyState.Title>
                {bi('尚未配置任何通知渠道', 'No notification channels configured')}
              </EmptyState.Title>
              <EmptyState.Description>
                {bi(
                  '点击右上角「新增通知渠道」绑定 Telegram / 飞书 / 钉钉 / 企业微信或 Webhook，即可实时接收节点离线、异常重传与升级结果提醒。',
                  'Add a Telegram, Feishu, DingTalk, WeCom, Bark, or Webhook channel to receive real-time node offline, retransmit, and OTA upgrade alerts.',
                )}
              </EmptyState.Description>
            </EmptyState>
          ) : (
            <div className="divide-y divide-border/60">
              {channels.map((ch) => (
                <div
                  key={ch.id}
                  className="flex flex-wrap items-center justify-between gap-3 py-3 text-sm"
                >
                  <div className="min-w-0 space-y-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-semibold text-foreground">{ch.name}</span>
                      <Chip color="accent" size="sm" variant="soft">
                        {kindLabel(ch.kind, lang)}
                      </Chip>
                      <Chip color={ch.enabled ? 'success' : 'default'} size="sm" variant="soft">
                        {ch.enabled ? bi('已启用', 'Enabled') : bi('已暂停', 'Paused')}
                      </Chip>
                      {ch.has_secret ? (
                        <Chip color="default" size="sm" variant="soft">
                          {bi('已配置密钥/Token', 'Secret Set')}
                        </Chip>
                      ) : null}
                    </div>
                    <div className="truncate font-mono text-xs text-muted">
                      {ch.kind === 'telegram'
                        ? `chat_id: ${ch.chat_id}${ch.target_preview ? ` · ${ch.target_preview}` : ''}`
                        : ch.target_preview}
                    </div>
                  </div>
                  <div className="flex flex-wrap items-center gap-1.5">
                    <Button
                      isDisabled={testingId === ch.id}
                      size="sm"
                      variant="secondary"
                      onPress={() => testChannelMut.mutate(ch.id)}
                    >
                      <Send className="size-3.5" />
                      {testingId === ch.id
                        ? bi('发送中…', 'Sending…')
                        : bi('测试推送', 'Send Test')}
                    </Button>
                    <Button
                      isDisabled={toggleChannelMut.isPending}
                      size="sm"
                      variant="tertiary"
                      onPress={() => toggleChannelMut.mutate(ch)}
                    >
                      {ch.enabled ? bi('暂停', 'Pause') : bi('启用', 'Enable')}
                    </Button>
                    <Button
                      aria-label={bi(`编辑渠道 ${ch.name}`, `Edit ${ch.name}`)}
                      size="sm"
                      variant="tertiary"
                      onPress={() => openEditChannel(ch)}
                    >
                      <Pencil className="size-3.5" />
                      {bi('编辑', 'Edit')}
                    </Button>
                    <Button
                      aria-label={bi(`删除渠道 ${ch.name}`, `Delete ${ch.name}`)}
                      size="sm"
                      variant="tertiary"
                      onPress={() =>
                        setConfirmAction({
                          title: bi(`删除通知渠道「${ch.name}」`, `Delete channel "${ch.name}"`),
                          description: bi(
                            '删除后该渠道将立即停止接收 VeloGate 告警推送。',
                            'This channel will immediately stop receiving VeloGate alerts.',
                          ),
                          confirmLabel: bi('确认删除', 'Delete'),
                          run: () => deleteChannelMut.mutate(ch.id),
                        })
                      }
                    >
                      <Trash2 className="size-3.5 text-danger" />
                    </Button>
                  </div>
                </div>
              ))}
            </div>
          )}
        </Card.Content>
      </Card>

      {/* Section 2: Alert Rules & Thresholds */}
      {rulesDraft ? (
        <Card className="rounded-2xl">
          <Card.Header>
            <Card.Title className="flex items-center gap-2 text-base" id={`${idPrefix}-rules-h`}>
              <ShieldAlert className="size-4 text-accent" />
              {bi('告警规则与冷却阈值', 'Alert Rules & Cooldown Thresholds')}
            </Card.Title>
            <Card.Description>
              {bi(
                '按规则和节点维度自动去重冷却，防止网络抖动导致消息刷屏；节点离线默认等待宽限期以避免 A/B 切换误报。',
                'Deduplicated per rule and node with configurable cooldowns and offline grace delay so A/B switches never false-alarm.',
              )}
            </Card.Description>
          </Card.Header>
          <Card.Content>
            <form
              aria-labelledby={`${idPrefix}-rules-h`}
              className="space-y-4"
              onSubmit={(e) => {
                e.preventDefault();
                saveRulesMut.mutate(rulesDraft);
              }}
            >
              <fieldset className="grid grid-cols-1 gap-4 rounded-xl border border-border/80 bg-surface-secondary/30 p-4 sm:grid-cols-2">
                <legend className="px-1 text-xs font-semibold text-foreground">
                  {bi('全局设置', 'Global Settings')}
                </legend>
                <div className="flex items-center gap-2.5">
                  <input
                    checked={rulesDraft.enabled}
                    className="size-4 accent-accent"
                    id={`${idPrefix}-enabled`}
                    name="enabled"
                    type="checkbox"
                    onChange={(e) => setRulesDraft({ ...rulesDraft, enabled: e.target.checked })}
                  />
                  <label
                    className="cursor-pointer text-sm font-medium text-foreground"
                    htmlFor={`${idPrefix}-enabled`}
                  >
                    {bi('启用告警引擎总开关', 'Enable Alert Engine')}
                  </label>
                </div>
                <div className="flex flex-col gap-1">
                  <label className="text-xs text-muted" htmlFor={`${idPrefix}-cooldown`}>
                    {bi('同类告警冷却间隔（秒，30~86400）', 'Per-Node Alert Cooldown (seconds)')}
                  </label>
                  <input
                    className="h-9 rounded-xl border border-border bg-surface px-3 text-sm text-foreground"
                    id={`${idPrefix}-cooldown`}
                    max={86400}
                    min={30}
                    name="cooldown_secs"
                    type="number"
                    value={rulesDraft.cooldown_secs}
                    onChange={(e) =>
                      setRulesDraft({
                        ...rulesDraft,
                        cooldown_secs: Number(e.target.value) || 300,
                      })
                    }
                  />
                </div>
              </fieldset>

              <fieldset className="grid grid-cols-1 gap-4 rounded-xl border border-border/80 bg-surface-secondary/30 p-4 md:grid-cols-2">
                <legend className="px-1 text-xs font-semibold text-foreground">
                  {bi('节点存活与升级事件', 'Node Liveness & OTA Upgrades')}
                </legend>

                <div className="space-y-2.5">
                  <div className="flex items-center gap-2.5">
                    <input
                      checked={rulesDraft.node_offline_enabled}
                      className="size-4 accent-accent"
                      id={`${idPrefix}-offline`}
                      name="node_offline_enabled"
                      type="checkbox"
                      onChange={(e) =>
                        setRulesDraft({ ...rulesDraft, node_offline_enabled: e.target.checked })
                      }
                    />
                    <label
                      className="cursor-pointer text-sm font-medium text-foreground"
                      htmlFor={`${idPrefix}-offline`}
                    >
                      {bi('节点离线告警', 'Alert when Edge node goes offline')}
                    </label>
                  </div>
                  <div className="flex flex-col gap-1 pl-6">
                    <label className="text-xs text-muted" htmlFor={`${idPrefix}-grace`}>
                      {bi('离线宽限延迟（秒，防短暂重连误报）', 'Offline grace delay (seconds)')}
                    </label>
                    <input
                      className="h-9 w-40 rounded-xl border border-border bg-surface px-3 text-sm text-foreground"
                      id={`${idPrefix}-grace`}
                      max={600}
                      min={5}
                      name="node_offline_grace_secs"
                      type="number"
                      value={rulesDraft.node_offline_grace_secs}
                      onChange={(e) =>
                        setRulesDraft({
                          ...rulesDraft,
                          node_offline_grace_secs: Number(e.target.value) || 30,
                        })
                      }
                    />
                  </div>
                  <div className="flex items-center gap-2.5 pl-6">
                    <input
                      checked={rulesDraft.node_recovery_enabled}
                      className="size-4 accent-accent"
                      id={`${idPrefix}-recovery`}
                      name="node_recovery_enabled"
                      type="checkbox"
                      onChange={(e) =>
                        setRulesDraft({ ...rulesDraft, node_recovery_enabled: e.target.checked })
                      }
                    />
                    <label
                      className="cursor-pointer text-xs text-foreground"
                      htmlFor={`${idPrefix}-recovery`}
                    >
                      {bi('节点恢复上线时发送恢复通知', 'Send recovery alert when back online')}
                    </label>
                  </div>
                </div>

                <div className="space-y-2.5">
                  <div className="flex items-center gap-2.5">
                    <input
                      checked={rulesDraft.upgrade_failure_enabled}
                      className="size-4 accent-accent"
                      id={`${idPrefix}-upg-fail`}
                      name="upgrade_failure_enabled"
                      type="checkbox"
                      onChange={(e) =>
                        setRulesDraft({
                          ...rulesDraft,
                          upgrade_failure_enabled: e.target.checked,
                        })
                      }
                    />
                    <label
                      className="cursor-pointer text-sm font-medium text-foreground"
                      htmlFor={`${idPrefix}-upg-fail`}
                    >
                      {bi(
                        '远程升级失败或自动回滚时告警',
                        'Alert on OTA upgrade failure or rollback',
                      )}
                    </label>
                  </div>
                  <div className="flex items-center gap-2.5">
                    <input
                      checked={rulesDraft.upgrade_success_enabled}
                      className="size-4 accent-accent"
                      id={`${idPrefix}-upg-ok`}
                      name="upgrade_success_enabled"
                      type="checkbox"
                      onChange={(e) =>
                        setRulesDraft({
                          ...rulesDraft,
                          upgrade_success_enabled: e.target.checked,
                        })
                      }
                    />
                    <label
                      className="cursor-pointer text-sm text-foreground"
                      htmlFor={`${idPrefix}-upg-ok`}
                    >
                      {bi('远程升级成功时也发送通知', 'Also notify when OTA upgrade succeeds')}
                    </label>
                  </div>
                </div>
              </fieldset>

              <fieldset className="grid grid-cols-1 gap-4 rounded-xl border border-border/80 bg-surface-secondary/30 p-4 md:grid-cols-3">
                <legend className="px-1 text-xs font-semibold text-foreground">
                  {bi('链路质量与资源预警', 'Link Quality & Resource Thresholds')}
                </legend>

                <div className="space-y-2">
                  <div className="flex items-center gap-2">
                    <input
                      checked={rulesDraft.high_409_enabled}
                      className="size-4 accent-accent"
                      id={`${idPrefix}-409-on`}
                      name="high_409_enabled"
                      type="checkbox"
                      onChange={(e) =>
                        setRulesDraft({ ...rulesDraft, high_409_enabled: e.target.checked })
                      }
                    />
                    <label
                      className="cursor-pointer text-sm font-medium text-foreground"
                      htmlFor={`${idPrefix}-409-on`}
                    >
                      {bi('缓存补传激增', 'High Cache Retries')}
                    </label>
                  </div>
                  <div className="flex flex-col gap-1">
                    <label className="text-xs text-muted" htmlFor={`${idPrefix}-409-val`}>
                      {bi('触发阈值（次 / 聚合周期）', 'Threshold (retries / rollup)')}
                    </label>
                    <input
                      className="h-9 rounded-xl border border-border bg-surface px-3 text-sm text-foreground"
                      id={`${idPrefix}-409-val`}
                      min={1}
                      name="high_409_threshold"
                      type="number"
                      value={rulesDraft.high_409_threshold}
                      onChange={(e) =>
                        setRulesDraft({
                          ...rulesDraft,
                          high_409_threshold: Number(e.target.value) || 10,
                        })
                      }
                    />
                  </div>
                </div>

                <div className="space-y-2">
                  <div className="flex items-center gap-2">
                    <input
                      checked={rulesDraft.high_retrans_enabled}
                      className="size-4 accent-accent"
                      id={`${idPrefix}-retrans-on`}
                      name="high_retrans_enabled"
                      type="checkbox"
                      onChange={(e) =>
                        setRulesDraft({ ...rulesDraft, high_retrans_enabled: e.target.checked })
                      }
                    />
                    <label
                      className="cursor-pointer text-sm font-medium text-foreground"
                      htmlFor={`${idPrefix}-retrans-on`}
                    >
                      {bi('回源丢包重传', 'Origin Retransmits')}
                    </label>
                  </div>
                  <div className="flex flex-col gap-1">
                    <label className="text-xs text-muted" htmlFor={`${idPrefix}-retrans-val`}>
                      {bi('触发阈值（段 / 聚合周期）', 'Threshold (segs / rollup)')}
                    </label>
                    <input
                      className="h-9 rounded-xl border border-border bg-surface px-3 text-sm text-foreground"
                      id={`${idPrefix}-retrans-val`}
                      min={1}
                      name="high_retrans_threshold"
                      type="number"
                      value={rulesDraft.high_retrans_threshold}
                      onChange={(e) =>
                        setRulesDraft({
                          ...rulesDraft,
                          high_retrans_threshold: Number(e.target.value) || 25,
                        })
                      }
                    />
                  </div>
                </div>

                <div className="space-y-2">
                  <div className="flex items-center gap-2">
                    <input
                      checked={rulesDraft.high_rss_enabled}
                      className="size-4 accent-accent"
                      id={`${idPrefix}-rss-on`}
                      name="high_rss_enabled"
                      type="checkbox"
                      onChange={(e) =>
                        setRulesDraft({ ...rulesDraft, high_rss_enabled: e.target.checked })
                      }
                    />
                    <label
                      className="cursor-pointer text-sm font-medium text-foreground"
                      htmlFor={`${idPrefix}-rss-on`}
                    >
                      {bi('节点内存预警', 'High Memory RSS')}
                    </label>
                  </div>
                  <div className="flex flex-col gap-1">
                    <label className="text-xs text-muted" htmlFor={`${idPrefix}-rss-val`}>
                      {bi('常驻内存阈值（MiB）', 'Memory threshold (MiB)')}
                    </label>
                    <input
                      className="h-9 rounded-xl border border-border bg-surface px-3 text-sm text-foreground"
                      id={`${idPrefix}-rss-val`}
                      min={64}
                      name="high_rss_mb"
                      type="number"
                      value={rulesDraft.high_rss_mb}
                      onChange={(e) =>
                        setRulesDraft({
                          ...rulesDraft,
                          high_rss_mb: Number(e.target.value) || 420,
                        })
                      }
                    />
                  </div>
                </div>
              </fieldset>

              <div className="flex items-center gap-2">
                <button
                  className="inline-flex h-9 items-center justify-center gap-1.5 rounded-xl bg-accent px-4 text-xs font-medium text-white transition-colors hover:bg-accent/90 disabled:opacity-50"
                  disabled={saveRulesMut.isPending}
                  type="submit"
                >
                  <CheckCircle2 className="size-3.5" />
                  {saveRulesMut.isPending
                    ? bi('保存中…', 'Saving…')
                    : bi('保存告警规则', 'Save Alert Rules')}
                </button>
              </div>
            </form>
          </Card.Content>
        </Card>
      ) : null}

      {/* Section 3: Alert Event History */}
      <Card className="rounded-2xl">
        <Card.Header className="flex-row flex-wrap items-center justify-between gap-3">
          <div>
            <Card.Title className="flex items-center gap-2 text-base">
              <Bell className="size-4 text-muted" />
              {bi('告警触发历史', 'Alert Event History')}
            </Card.Title>
            <Card.Description>
              {bi(
                '保留最近 30 天内的告警与恢复记录，并记录各通知渠道的实际送达状态。',
                'Retains 30 days of alert and recovery records along with per-channel delivery status.',
              )}
            </Card.Description>
          </div>
          <div className="flex items-center gap-2">
            <Button
              isDisabled={fetchingEvents}
              size="sm"
              variant="secondary"
              onPress={() => refetchEvents()}
            >
              <RefreshCw
                className={`size-3.5 ${fetchingEvents || fetchingChannels ? 'animate-spin' : ''}`}
              />
              {bi('刷新', 'Refresh')}
            </Button>
            {events.length > 0 ? (
              <Button
                size="sm"
                variant="tertiary"
                onPress={() =>
                  setConfirmAction({
                    title: bi('清空全部告警历史记录', 'Clear all alert history'),
                    description: bi(
                      '此操作将删除已保存的历史告警时间线（不影响通知渠道与规则配置）。',
                      'Removes saved alert timeline entries without affecting channels or rules.',
                    ),
                    confirmLabel: bi('确认清空', 'Clear All'),
                    run: () => clearEventsMut.mutate(),
                  })
                }
              >
                <Trash2 className="size-3.5" />
                {bi('清空记录', 'Clear')}
              </Button>
            ) : null}
          </div>
        </Card.Header>
        <Card.Content>
          {events.length === 0 ? (
            <EmptyState className="py-10">
              <EmptyState.Title>{bi('暂无告警事件', 'No alert events yet')}</EmptyState.Title>
              <EmptyState.Description>
                {bi(
                  '当前所有节点运行平稳，未触发过告警规则。',
                  'All nodes are healthy with no triggered alert events.',
                )}
              </EmptyState.Description>
            </EmptyState>
          ) : (
            <div className="divide-y divide-border/60 text-xs">
              {events.map((ev) => (
                <div key={ev.id} className="space-y-1 py-3">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex flex-wrap items-center gap-2">
                      <Chip
                        color={
                          ev.state === 'resolved'
                            ? 'success'
                            : ev.severity === 'critical'
                              ? 'danger'
                              : 'warning'
                        }
                        size="sm"
                        variant="soft"
                      >
                        {ev.state === 'resolved'
                          ? bi('已恢复', 'Resolved')
                          : ev.severity === 'critical'
                            ? bi('严重告警', 'Critical')
                            : bi('预警', 'Warning')}
                      </Chip>
                      <span className="font-semibold text-foreground">{ev.title}</span>
                      <Chip color="default" size="sm" variant="soft">
                        {ruleLabel(ev.rule_key, bi)}
                      </Chip>
                      {ev.group_name ? (
                        <Chip color="accent" size="sm" variant="soft">
                          {ev.group_name}
                        </Chip>
                      ) : null}
                    </div>
                    <span className="font-mono text-[11px] text-muted">
                      {new Date(ev.ts_ms).toLocaleDateString(lang === 'en' ? 'en-US' : 'zh-CN')}{' '}
                      {formatTimeShort(ev.ts_ms, true)}
                    </span>
                  </div>
                  <p className="text-muted">{ev.message}</p>
                  <div className="flex flex-wrap items-center gap-3 text-[11px] text-muted">
                    <span>
                      {bi(
                        `渠道送达：${ev.delivered_channels} 成功 / ${ev.failed_channels} 失败`,
                        `Delivered: ${ev.delivered_channels} ok / ${ev.failed_channels} failed`,
                      )}
                    </span>
                    {ev.last_error ? (
                      <span className="text-danger">
                        {bi('最近错误：', 'Last error: ')}
                        {ev.last_error}
                      </span>
                    ) : null}
                  </div>
                </div>
              ))}
            </div>
          )}
        </Card.Content>
      </Card>

      {/* Add / Edit Channel Modal (<dialog>, Modern Web Guidance compliant) */}
      <dialog
        ref={channelDialogRef}
        aria-labelledby={`${idPrefix}-ch-title`}
        className="m-auto w-full max-w-lg rounded-2xl border border-border bg-surface p-0 text-foreground shadow-2xl"
        onClose={() => {
          const dlg = channelDialogRef.current;
          if (dlg) dlg.returnValue = '';
          setChannelDraft(null);
          setChannelFormErr(null);
        }}
      >
        {channelDraft ? (
          <form
            aria-labelledby={`${idPrefix}-ch-title`}
            className="space-y-4 p-5"
            onSubmit={(e) => {
              e.preventDefault();
              setChannelFormErr(null);
              saveChannelMut.mutate(channelDraft);
            }}
          >
            <div className="space-y-1">
              <h1 className="text-base font-semibold text-foreground" id={`${idPrefix}-ch-title`}>
                {channelDraft.id
                  ? bi('编辑通知渠道', 'Edit Notification Channel')
                  : bi('新增通知渠道', 'Add Notification Channel')}
              </h1>
              <p className="text-xs text-muted">
                {bi(
                  '为防止 SSRF，系统自动拦截本机回环与云元数据地址；保存后可点击「测试推送」即时验证连通性。',
                  'Loopback and cloud metadata targets are blocked for SSRF safety; test delivery right after saving.',
                )}
              </p>
            </div>

            {channelFormErr ? (
              <div
                className="rounded-xl border border-danger/30 bg-danger/10 px-3 py-2 text-xs text-danger"
                role="alert"
              >
                {channelFormErr}
              </div>
            ) : null}

            <div className="space-y-3 text-xs">
              <div className="flex flex-col gap-1">
                <label className="font-medium text-foreground" htmlFor={`${idPrefix}-ch-name`}>
                  {bi('渠道名称', 'Channel Name')} <span aria-hidden="true">*</span>
                </label>
                <input
                  ref={nameInputRef}
                  className="h-9 rounded-xl border border-border bg-background px-3 text-sm text-foreground"
                  id={`${idPrefix}-ch-name`}
                  maxLength={64}
                  name="name"
                  placeholder={bi('如：运维 Telegram 群 / 飞书值班群', 'e.g. Ops Telegram')}
                  required
                  value={channelDraft.name}
                  onChange={(e) => setChannelDraft({ ...channelDraft, name: e.target.value })}
                />
              </div>

              <div className="flex flex-col gap-1">
                <label className="font-medium text-foreground" htmlFor={`${idPrefix}-ch-kind`}>
                  {bi('推送渠道类型', 'Channel Type')}
                </label>
                <select
                  className="h-9 rounded-xl border border-border bg-background px-3 text-sm text-foreground"
                  id={`${idPrefix}-ch-kind`}
                  name="kind"
                  value={channelDraft.kind}
                  onChange={(e) =>
                    setChannelDraft({ ...channelDraft, kind: e.target.value as AlertChannelKind })
                  }
                >
                  {CHANNEL_KINDS.map((k) => (
                    <option key={k.id} value={k.id}>
                      {lang === 'en' ? k.labelEn : k.labelZh}
                    </option>
                  ))}
                </select>
              </div>

              {channelDraft.kind === 'telegram' ? (
                <>
                  <div className="flex flex-col gap-1">
                    <label
                      className="font-medium text-foreground"
                      htmlFor={`${idPrefix}-ch-secret`}
                    >
                      {bi('Telegram Bot Token', 'Telegram Bot Token')}{' '}
                      {!channelDraft.id ? <span aria-hidden="true">*</span> : null}
                    </label>
                    <input
                      autoCapitalize="none"
                      autoComplete="off"
                      autoCorrect="off"
                      className="h-9 rounded-xl border border-border bg-background px-3 font-mono text-sm text-foreground"
                      id={`${idPrefix}-ch-secret`}
                      name="secret"
                      placeholder={
                        channelDraft.has_existing_secret
                          ? bi(
                              '留空则保持当前已存 Token 不变',
                              'Leave blank to keep existing token',
                            )
                          : '123456789:AAH...'
                      }
                      required={!channelDraft.id}
                      spellCheck={false}
                      type="password"
                      value={channelDraft.secret}
                      onChange={(e) => setChannelDraft({ ...channelDraft, secret: e.target.value })}
                    />
                  </div>
                  <div className="flex flex-col gap-1">
                    <label className="font-medium text-foreground" htmlFor={`${idPrefix}-ch-chat`}>
                      {bi('接收 Chat ID（个人或群组 ID）', 'Chat ID')}{' '}
                      <span aria-hidden="true">*</span>
                    </label>
                    <input
                      autoCapitalize="none"
                      autoCorrect="off"
                      className="h-9 rounded-xl border border-border bg-background px-3 font-mono text-sm text-foreground"
                      id={`${idPrefix}-ch-chat`}
                      name="chat_id"
                      placeholder="-1001234567890"
                      required
                      spellCheck={false}
                      value={channelDraft.chat_id}
                      onChange={(e) =>
                        setChannelDraft({ ...channelDraft, chat_id: e.target.value })
                      }
                    />
                  </div>
                  <div className="flex flex-col gap-1">
                    <label className="font-medium text-foreground" htmlFor={`${idPrefix}-ch-url`}>
                      {bi(
                        '自定义 API 反代地址（可选，默认 api.telegram.org）',
                        'Custom API Base URL (Optional)',
                      )}
                    </label>
                    <input
                      autoCapitalize="none"
                      autoCorrect="off"
                      className="h-9 rounded-xl border border-border bg-background px-3 font-mono text-sm text-foreground"
                      id={`${idPrefix}-ch-url`}
                      name="target_url"
                      placeholder={channelDraft.existing_preview || 'https://api.telegram.org'}
                      spellCheck={false}
                      type="url"
                      value={channelDraft.target_url}
                      onChange={(e) =>
                        setChannelDraft({ ...channelDraft, target_url: e.target.value })
                      }
                    />
                  </div>
                </>
              ) : (
                <>
                  <div className="flex flex-col gap-1">
                    <label className="font-medium text-foreground" htmlFor={`${idPrefix}-ch-url`}>
                      {bi('Webhook / 推送 URL', 'Webhook / Push URL')}{' '}
                      {!channelDraft.id ? <span aria-hidden="true">*</span> : null}
                    </label>
                    <input
                      autoCapitalize="none"
                      autoCorrect="off"
                      className="h-9 rounded-xl border border-border bg-background px-3 font-mono text-sm text-foreground"
                      id={`${idPrefix}-ch-url`}
                      name="target_url"
                      placeholder={
                        channelDraft.existing_preview ||
                        (channelDraft.kind === 'feishu'
                          ? 'https://open.feishu.cn/open-apis/bot/v2/hook/...'
                          : channelDraft.kind === 'dingtalk'
                            ? 'https://oapi.dingtalk.com/robot/send?access_token=...'
                            : channelDraft.kind === 'wecom'
                              ? 'https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=...'
                              : channelDraft.kind === 'bark'
                                ? 'https://api.day.app/<your-device-key>/'
                                : 'https://hooks.example.com/velogate')
                      }
                      required={!channelDraft.id}
                      spellCheck={false}
                      type="url"
                      value={channelDraft.target_url}
                      onChange={(e) =>
                        setChannelDraft({ ...channelDraft, target_url: e.target.value })
                      }
                    />
                    {channelDraft.id && channelDraft.existing_preview ? (
                      <span className="text-[11px] text-muted">
                        {bi('留空则保留原地址：', 'Leave blank to keep: ')}
                        {channelDraft.existing_preview}
                      </span>
                    ) : null}
                  </div>
                  {channelDraft.kind !== 'wecom' ? (
                    <div className="flex flex-col gap-1">
                      <label
                        className="font-medium text-foreground"
                        htmlFor={`${idPrefix}-ch-secret`}
                      >
                        {channelDraft.kind === 'feishu' || channelDraft.kind === 'dingtalk'
                          ? bi('加签密钥 Secret（可选）', 'Signing Secret (Optional)')
                          : bi('Bearer 鉴权密钥（可选）', 'Bearer Secret (Optional)')}
                      </label>
                      <input
                        autoCapitalize="none"
                        autoComplete="off"
                        autoCorrect="off"
                        className="h-9 rounded-xl border border-border bg-background px-3 font-mono text-sm text-foreground"
                        id={`${idPrefix}-ch-secret`}
                        name="secret"
                        placeholder={
                          channelDraft.has_existing_secret
                            ? bi('已配置密钥，留空保持不变', 'Secret stored; leave blank to keep')
                            : bi('可选', 'Optional')
                        }
                        spellCheck={false}
                        type="password"
                        value={channelDraft.secret}
                        onChange={(e) =>
                          setChannelDraft({
                            ...channelDraft,
                            secret: e.target.value,
                            clear_secret: false,
                          })
                        }
                      />
                    </div>
                  ) : null}
                </>
              )}

              <div className="flex items-center gap-2 pt-1">
                <input
                  checked={channelDraft.enabled}
                  className="size-4 accent-accent"
                  id={`${idPrefix}-ch-enabled`}
                  name="enabled"
                  type="checkbox"
                  onChange={(e) => setChannelDraft({ ...channelDraft, enabled: e.target.checked })}
                />
                <label
                  className="cursor-pointer text-foreground"
                  htmlFor={`${idPrefix}-ch-enabled`}
                >
                  {bi('保存后立即启用推送', 'Enable channel immediately')}
                </label>
              </div>
            </div>

            <div className="flex items-center justify-end gap-2 pt-2">
              <button
                className="inline-flex h-8 items-center justify-center rounded-xl border border-border bg-surface-secondary px-3.5 text-xs font-medium text-foreground transition-colors hover:bg-surface-secondary/80"
                type="button"
                onClick={() => setChannelDraft(null)}
              >
                {bi('取消', 'Cancel')}
              </button>
              <button
                className="inline-flex h-8 items-center justify-center rounded-xl bg-accent px-4 text-xs font-medium text-white transition-colors hover:bg-accent/90 disabled:opacity-50"
                disabled={saveChannelMut.isPending}
                type="submit"
              >
                {saveChannelMut.isPending
                  ? bi('保存中…', 'Saving…')
                  : bi('保存渠道', 'Save Channel')}
              </button>
            </div>
          </form>
        ) : null}
      </dialog>

      {/* Destructive Confirm Modal (<dialog>, Modern Web Guidance compliant) */}
      <dialog
        ref={confirmDialogRef}
        aria-labelledby={`${idPrefix}-cf-title`}
        className="m-auto w-full max-w-md rounded-2xl border border-border bg-surface p-0 text-foreground shadow-2xl"
        onClose={() => {
          const dlg = confirmDialogRef.current;
          const choice = dlg?.returnValue ?? '';
          if (dlg) dlg.returnValue = '';
          const act = confirmAction;
          setConfirmAction(null);
          if (choice === 'confirm' && act) {
            act.run();
          }
        }}
      >
        {confirmAction ? (
          <form className="space-y-4 p-5" method="dialog">
            <div className="space-y-1.5">
              <h1 className="text-base font-semibold text-foreground" id={`${idPrefix}-cf-title`}>
                {confirmAction.title}
              </h1>
              <p className="text-xs leading-relaxed text-muted">{confirmAction.description}</p>
            </div>
            <div className="flex items-center justify-end gap-2 pt-1">
              <button
                ref={confirmCancelRef}
                className="inline-flex h-8 items-center justify-center rounded-xl border border-border bg-surface-secondary px-3.5 text-xs font-medium text-foreground transition-colors hover:bg-surface-secondary/80"
                type="submit"
                value="cancel"
              >
                {bi('取消', 'Cancel')}
              </button>
              <button
                className="inline-flex h-8 items-center justify-center rounded-xl bg-danger px-3.5 text-xs font-medium text-white transition-colors hover:bg-danger/90"
                type="submit"
                value="confirm"
              >
                {confirmAction.confirmLabel}
              </button>
            </div>
          </form>
        ) : null}
      </dialog>
    </div>
  );
}
