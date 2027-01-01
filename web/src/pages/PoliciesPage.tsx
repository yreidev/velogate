import { Button, Chip, Input, Label, Switch, TextArea, TextField } from '@heroui/react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import {
  Flame,
  History,
  KeyRound,
  Network,
  Plus,
  RotateCcw,
  Save,
  ShieldBan,
  Sparkles,
  Trash2,
} from 'lucide-react';
import { useEffect, useState } from 'react';
import { Segment, Timeline } from '../components/ui';
import {
  api,
  formatTimeShort,
  type OriginEndpointConfig,
  type OriginTransportMode,
  type OverrideMode,
  type RuntimePolicySnapshot,
} from '../lib/api';
import { useI18n } from '../lib/i18n';

export function PoliciesPage() {
  const qc = useQueryClient();
  const { bi } = useI18n();
  const { data } = useQuery({
    queryKey: ['policies'],
    queryFn: api.policies,
  });

  const [draft, setDraft] = useState<RuntimePolicySnapshot | null>(null);
  const [uaText, setUaText] = useState('');
  const [brUaText, setBrUaText] = useState('');
  const [zstdUaText, setZstdUaText] = useState('');
  const [summary, setSummary] = useState('');
  const [toast, setToast] = useState<string | null>(null);

  // Kill-switch form
  const [keyInput, setKeyInput] = useState('');
  const [keyLabel, setKeyLabel] = useState('');
  const [keyNote, setKeyNote] = useState('');
  const [forceRet, setForceRet] = useState<OverrideMode>('off');
  const [forceDelta, setForceDelta] = useState<OverrideMode>('auto');

  // New Origin Pool row form
  const [newOrigId, setNewOrigId] = useState('');
  const [newOrigUrl, setNewOrigUrl] = useState('');
  const [newOrigWeight, setNewOrigWeight] = useState('100');
  const [newOrigTransport, setNewOrigTransport] = useState<OriginTransportMode>('origin_link_h2');
  const [newOrigQuic, setNewOrigQuic] = useState('');

  // Admin password rotation form
  const [oldPwd, setOldPwd] = useState('');
  const [newPwd, setNewPwd] = useState('');
  const [confirmPwd, setConfirmPwd] = useState('');
  const [pwdErr, setPwdErr] = useState<string | null>(null);

  useEffect(() => {
    if (data?.current) {
      setDraft({
        ...data.current,
        fastcdc_enabled: data.current.fastcdc_enabled ?? true,
        br_ua_whitelist: data.current.br_ua_whitelist ?? [],
        zstd_ua_whitelist: data.current.zstd_ua_whitelist ?? [],
        sse_batch_max_delay_ms: data.current.sse_batch_max_delay_ms ?? 0,
        sse_batch_max_bytes: data.current.sse_batch_max_bytes ?? 1536,
        sse_keepalive_min_interval_secs: data.current.sse_keepalive_min_interval_secs ?? 15,
        resp_dict_enabled: data.current.resp_dict_enabled ?? true,
        origins: data.current.origins ?? [],
      });
      setUaText(data.current.gzip_ua_whitelist.join('\n'));
      setBrUaText((data.current.br_ua_whitelist ?? []).join('\n'));
      setZstdUaText((data.current.zstd_ua_whitelist ?? []).join('\n'));
    }
  }, [data?.current]);

  const flash = (msg: string) => {
    setToast(msg);
    setTimeout(() => setToast(null), 3500);
  };

  const splitLines = (s: string) =>
    s
      .split('\n')
      .map((l) => l.trim())
      .filter(Boolean);

  const saveMut = useMutation({
    mutationFn: () => {
      if (!draft) throw new Error('no policy');
      const next: RuntimePolicySnapshot = {
        ...draft,
        gzip_ua_whitelist: splitLines(uaText),
        br_ua_whitelist: splitLines(brUaText),
        zstd_ua_whitelist: splitLines(zstdUaText),
      };
      return api.savePolicy(
        summary.trim() || bi('热更新全局策略', 'Hot-reload global policy'),
        next,
      );
    },
    onSuccess: (res) => {
      qc.invalidateQueries({ queryKey: ['policies'] });
      setSummary('');
      flash(
        bi(
          `策略 v${res.snapshot.version} 已发布并热推至 ${res.pushed_nodes} 台在线节点`,
          `Policy v${res.snapshot.version} published and pushed to ${res.pushed_nodes} online node(s)`,
        ),
      );
    },
  });

  const addKeyMut = useMutation({
    mutationFn: () =>
      api.upsertKeyOverride({
        key_input: keyInput,
        label: keyLabel,
        force_return_encoding: forceRet,
        force_delta: forceDelta,
        note: keyNote,
      }),
    onSuccess: (res) => {
      qc.invalidateQueries({ queryKey: ['policies'] });
      setKeyInput('');
      setKeyLabel('');
      setKeyNote('');
      flash(
        bi(
          `API Key 熔断规则已秒级推送至 ${res.pushed_nodes} 台节点（v${res.snapshot.version}）`,
          `API key override pushed to ${res.pushed_nodes} node(s) (v${res.snapshot.version})`,
        ),
      );
    },
  });

  const delKeyMut = useMutation({
    mutationFn: (hash: string) => api.deleteKeyOverride(hash),
    onSuccess: (res) => {
      qc.invalidateQueries({ queryKey: ['policies'] });
      flash(
        bi(
          `已移除熔断规则并同步至 ${res.pushed_nodes} 台节点（v${res.snapshot.version}）`,
          `Removed override and synced to ${res.pushed_nodes} node(s) (v${res.snapshot.version})`,
        ),
      );
    },
  });

  const rollbackMut = useMutation({
    mutationFn: (ver: number) => api.rollbackPolicy(ver),
    onSuccess: (res) => {
      qc.invalidateQueries({ queryKey: ['policies'] });
      flash(
        bi(
          `已一键回滚并下发新版本 v${res.snapshot.version}（推送 ${res.pushed_nodes} 台节点）`,
          `Rolled back and deployed v${res.snapshot.version} to ${res.pushed_nodes} node(s)`,
        ),
      );
    },
  });

  const pwdMut = useMutation({
    mutationFn: () => {
      setPwdErr(null);
      if (newPwd.length < 10) {
        throw new Error(
          bi('新密码长度至少 10 位', 'New password must be at least 10 characters long'),
        );
      }
      if (newPwd !== confirmPwd) {
        throw new Error(bi('两次输入的新密码不一致', 'New passwords do not match'));
      }
      return api.changePassword(oldPwd, newPwd);
    },
    onSuccess: () => {
      setOldPwd('');
      setNewPwd('');
      setConfirmPwd('');
      setPwdErr(null);
      flash(
        bi(
          '管理员登录密码已更新，当前会话已自动刷新',
          'Admin password updated; active session refreshed',
        ),
      );
    },
    onError: (err) => {
      setPwdErr(
        err instanceof Error ? err.message : bi('修改密码失败', 'Failed to update password'),
      );
    },
  });

  const addOriginRow = () => {
    if (!draft || !newOrigId.trim() || !newOrigUrl.trim()) return;
    const entry: OriginEndpointConfig = {
      id: newOrigId.trim(),
      url: newOrigUrl.trim(),
      shared_secret: '',
      weight: Math.max(1, Number(newOrigWeight) || 100),
      transport: newOrigTransport,
      quic_addr: newOrigQuic.trim() || null,
    };
    setDraft({
      ...draft,
      origins: [...draft.origins.filter((o) => o.id !== entry.id), entry],
    });
    setNewOrigId('');
    setNewOrigUrl('');
    setNewOrigQuic('');
  };

  const removeOriginRow = (id: string) => {
    if (!draft) return;
    setDraft({
      ...draft,
      origins: draft.origins.filter((o) => o.id !== id),
    });
  };

  const MODERN_GZIP_WHITELIST = [
    '*openai*',
    '*anthropic*',
    '*claude*',
    '*codex*',
    '*gemini*',
    '*cursor*',
    '*opencode*',
    '*cline*',
    '*roo*',
    '*cherry*',
    '*continue*',
    '*litellm*',
    '*langchain*',
    '*aisdk*',
    '*vercel*',
    '*python-httpx*',
    '*aiohttp*',
    '*undici*',
    '*node-fetch*',
    '*axios*',
    '*bun/*',
    '*deno/*',
    '*go-http-client*',
    '*okhttp*',
    '*curl/*',
    '*electron*',
    '*chrome*',
    '*firefox*',
    '*safari*',
  ];

  const CONSERVATIVE_GZIP_WHITELIST = [
    '*openai*',
    '*anthropic*',
    '*claude*',
    '*codex*',
    '*python-httpx*',
    '*undici*',
    '*go-http-client*',
    '*okhttp*',
    '*curl/*',
  ];

  const applyPreset = (preset: 'max_savings' | 'low_latency' | 'compatible') => {
    if (!draft) return;
    if (preset === 'max_savings') {
      setDraft({
        ...draft,
        bypass_all: false,
        fastcdc_enabled: true,
        resp_dict_enabled: true,
        sse_batch_max_delay_ms: 12,
        sse_batch_max_bytes: 1536,
        sse_keepalive_min_interval_secs: 15,
        gzip_level: 1,
      });
      setUaText(MODERN_GZIP_WHITELIST.join('\n'));
      setSummary(
        bi(
          '套用预设：极致省流（12ms 流式合包 + 全量现代客户端白名单）',
          'Preset: Max Savings (12ms batch + modern AI clients)',
        ),
      );
    } else if (preset === 'low_latency') {
      setDraft({
        ...draft,
        bypass_all: false,
        fastcdc_enabled: true,
        resp_dict_enabled: true,
        sse_batch_max_delay_ms: 0,
        sse_keepalive_min_interval_secs: 15,
        gzip_level: 1,
      });
      setUaText(MODERN_GZIP_WHITELIST.join('\n'));
      setSummary(
        bi(
          '套用预设：极速低延迟（关闭流式合包缓冲）',
          'Preset: Ultra-Low Latency (0ms SSE batching)',
        ),
      );
    } else {
      setDraft({
        ...draft,
        bypass_all: false,
        fastcdc_enabled: true,
        resp_dict_enabled: true,
        sse_batch_max_delay_ms: 0,
        sse_keepalive_min_interval_secs: 15,
        gzip_level: 1,
      });
      setUaText(CONSERVATIVE_GZIP_WHITELIST.join('\n'));
      setBrUaText('');
      setZstdUaText('');
      setSummary(
        bi(
          '套用预设：保守兼容（仅核心 SDK 压缩响应）',
          'Preset: Safe Compatibility (core SDKs only)',
        ),
      );
    }
  };

  const current = data?.current;
  const history = data?.history ?? [];

  return (
    <div className="mx-auto flex max-w-7xl flex-col gap-5 px-5 py-5">
      {toast ? (
        <div className="rounded-xl border border-success/30 bg-success/10 px-4 py-2.5 text-sm text-success">
          {toast}
        </div>
      ) : null}

      {/* API Key Per-Tenant Rules */}
      <section className="space-y-4 rounded-2xl border-l-2 border-danger/60 bg-surface-secondary/35 p-5">
        <div>
          <h2 className="flex items-center gap-2 text-base font-semibold text-foreground">
            <Flame className="size-4 text-danger" />
            {bi('API Key 独立规则（最高优先级）', 'Per-API-Key Override Rules (Highest Priority)')}
          </h2>
          <p className="mt-1 text-xs leading-relaxed text-muted">
            {bi(
              '输入明文 Key（仅保存 SHA-256 哈希，不存明文）或 ',
              'Enter a raw key (stored strictly as SHA-256 hash) or ',
            )}
            <code>sha256:&lt;hex&gt;</code>
            {bi(
              '，可立即对指定租户强制返回明文响应或关闭上行增量压缩，快速兼容不支持流式解压的下游中转。',
              ' to force plaintext responses or disable upload delta for a specific tenant immediately.',
            )}
          </p>
        </div>
        <div className="space-y-4">
          <div className="grid grid-cols-1 gap-3 md:grid-cols-2 lg:grid-cols-5">
            <TextField
              className="lg:col-span-2"
              name="key-input"
              value={keyInput}
              onChange={setKeyInput}
            >
              <Label>API Key / sha256:...</Label>
              <Input fullWidth placeholder={bi('sk-... 或 sha256:...', 'sk-... or sha256:...')} />
            </TextField>
            <TextField name="key-label" value={keyLabel} onChange={setKeyLabel}>
              <Label>{bi('租户名称', 'Tenant Label')}</Label>
              <Input fullWidth placeholder={bi('例如：某下游客户端', 'e.g. downstream-relay')} />
            </TextField>
            <div className="flex flex-col gap-1.5">
              <Label>{bi('下行响应压缩', 'Response Compression')}</Label>
              <Segment
                aria-label={bi('下行响应压缩策略', 'Response compression override')}
                selectedKey={forceRet}
                size="sm"
                onSelectionChange={(k) => setForceRet(String(k) as OverrideMode)}
              >
                <Segment.Item id="off">{bi('强制明文', 'Force Plaintext')}</Segment.Item>
                <Segment.Item id="auto">{bi('跟随白名单', 'Whitelist')}</Segment.Item>
              </Segment>
            </div>
            <div className="flex flex-col gap-1.5">
              <Label>{bi('上行增量压缩', 'Upload Delta')}</Label>
              <Segment
                aria-label={bi('上行增量压缩策略', 'Upload Delta override')}
                selectedKey={forceDelta}
                size="sm"
                onSelectionChange={(k) => setForceDelta(String(k) as OverrideMode)}
              >
                <Segment.Item id="auto">{bi('正常开启', 'Auto')}</Segment.Item>
                <Segment.Item id="off">{bi('关闭增量', 'Disable')}</Segment.Item>
              </Segment>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-3">
            <TextField
              className="min-w-64 flex-1"
              name="key-note"
              value={keyNote}
              onChange={setKeyNote}
            >
              <Input
                fullWidth
                placeholder={bi(
                  '备注原因（可选，如：该客户端不支持流式 Gzip 解压）',
                  'Reason note (optional, e.g. client fails streaming gzip)',
                )}
              />
            </TextField>
            <Button
              isDisabled={!keyInput.trim() || addKeyMut.isPending}
              size="sm"
              variant="danger"
              onPress={() => addKeyMut.mutate()}
            >
              <ShieldBan className="size-4" />
              {addKeyMut.isPending
                ? bi('下发中…', 'Pushing…')
                : bi('保存并立即生效', 'Apply & Push Fleet')}
            </Button>
          </div>

          {(current?.key_overrides ?? []).length > 0 ? (
            <div className="overflow-x-auto pt-2">
              <table className="w-full text-left text-xs">
                <thead>
                  <tr className="border-b border-border text-muted">
                    <th className="py-2 pr-3">{bi('租户名称', 'Label')}</th>
                    <th className="py-2 pr-3">Key SHA-256</th>
                    <th className="py-2 pr-3">{bi('下行响应', 'Response')}</th>
                    <th className="py-2 pr-3">{bi('上行增量', 'Upload Delta')}</th>
                    <th className="py-2 pr-3">{bi('备注', 'Note')}</th>
                    <th className="py-2 text-right">{bi('操作', 'Action')}</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-border/60">
                  {(current?.key_overrides ?? []).map((rule) => (
                    <tr key={rule.key_hash}>
                      <td className="py-2.5 pr-3 font-medium text-foreground">{rule.label}</td>
                      <td className="py-2.5 pr-3 font-mono text-muted">
                        {rule.key_hash.slice(0, 16)}…
                      </td>
                      <td className="py-2.5 pr-3">
                        <Chip
                          color={rule.force_return_encoding === 'off' ? 'danger' : 'default'}
                          size="sm"
                          variant="soft"
                        >
                          {rule.force_return_encoding === 'off'
                            ? bi('强制明文', 'Force Plaintext')
                            : bi('自动', 'Auto')}
                        </Chip>
                      </td>
                      <td className="py-2.5 pr-3">
                        <Chip
                          color={rule.force_delta === 'off' ? 'warning' : 'default'}
                          size="sm"
                          variant="soft"
                        >
                          {rule.force_delta === 'off' ? bi('禁用', 'Disabled') : bi('自动', 'Auto')}
                        </Chip>
                      </td>
                      <td className="py-2.5 pr-3 text-muted">{rule.note || '—'}</td>
                      <td className="py-2.5 text-right">
                        <Button
                          isDisabled={delKeyMut.isPending}
                          size="sm"
                          variant="ghost"
                          onPress={() => delKeyMut.mutate(rule.key_hash)}
                        >
                          <Trash2 className="size-3.5 text-danger" />
                          {bi('解除', 'Remove')}
                        </Button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <div className="rounded-xl bg-surface/60 px-3 py-2.5 text-xs leading-relaxed text-muted">
              {bi(
                '当前无熔断 Key，所有租户均按下方全局白名单与计费矩阵运行。',
                'No active API key overrides. All tenants follow the global whitelist and billing matrix below.',
              )}
            </div>
          )}
        </div>
      </section>

      {/* Global Policy Editor + Version History */}
      <div className="grid grid-cols-1 gap-6 border-t border-border/60 pt-6 lg:grid-cols-3">
        <section className="space-y-5 lg:col-span-2">
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div>
              <h2 className="text-base font-semibold text-foreground">
                {bi('全局压缩与传输策略（当前', 'Global Compression & Transport Policy (current')} v
                {current?.version ?? 1}
                {bi('）', ')')}
              </h2>
              <p className="mt-0.5 text-xs leading-relaxed text-muted">
                {bi(
                  '保存后秒级推送到所有在线节点并立即生效（包含窗口大小与并发槽位），无需重启服务或重载 Nginx。',
                  'Pushes immediately to all online nodes including window size and concurrency—no restarts or Nginx reloads needed.',
                )}
              </p>
            </div>
            {draft ? (
              <Switch
                isSelected={draft.bypass_all}
                onChange={(v) => setDraft({ ...draft, bypass_all: v })}
              >
                <Switch.Control>
                  <Switch.Thumb />
                </Switch.Control>
                <span className="text-xs font-medium">{bi('全局直通透传', 'Global Bypass')}</span>
              </Switch>
            ) : null}
          </div>
          <div className="space-y-5 rounded-2xl bg-surface-secondary/35 p-5">
            {draft ? (
              <>
                {/* One-click Scenario Presets */}
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl bg-accent/8 px-3.5 py-2.5 text-xs">
                  <span className="font-medium text-foreground">
                    {bi(
                      '快捷场景预设（一键填充参数，再点下方保存即可生效）：',
                      'Quick Presets (fills parameters below—click Save to deploy):',
                    )}
                  </span>
                  <div className="flex flex-wrap items-center gap-1.5">
                    <Button size="sm" variant="primary" onPress={() => applyPreset('max_savings')}>
                      {bi('极致省流（推荐）', 'Max Savings (Recommended)')}
                    </Button>
                    <Button
                      size="sm"
                      variant="secondary"
                      onPress={() => applyPreset('low_latency')}
                    >
                      {bi('极速低延迟', 'Ultra-Low Latency')}
                    </Button>
                    <Button size="sm" variant="tertiary" onPress={() => applyPreset('compatible')}>
                      {bi('保守兼容', 'Safe Compatibility')}
                    </Button>
                  </div>
                </div>

                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4">
                  <TextField
                    name="min-compress"
                    value={String(draft.min_compress_bytes)}
                    onChange={(v) => setDraft({ ...draft, min_compress_bytes: Number(v) || 0 })}
                  >
                    <Label>{bi('最小压缩阈值 (字节)', 'Min Compress Size (B)')}</Label>
                    <Input fullWidth type="number" />
                  </TextField>
                  <TextField
                    name="max-wlog"
                    value={String(draft.max_window_log)}
                    onChange={(v) => setDraft({ ...draft, max_window_log: Number(v) || 22 })}
                  >
                    <Label>{bi('压缩上下文窗口 (2^N)', 'Context Window (2^N)')}</Label>
                    <Input fullWidth type="number" />
                  </TextField>
                  <TextField
                    name="concurrency"
                    value={String(draft.compress_concurrency)}
                    onChange={(v) => setDraft({ ...draft, compress_concurrency: Number(v) || 2 })}
                  >
                    <Label>{bi('并发压缩数', 'Compress Concurrency')}</Label>
                    <Input fullWidth type="number" />
                  </TextField>
                  <TextField
                    name="gzip-level"
                    value={String(draft.gzip_level)}
                    onChange={(v) => setDraft({ ...draft, gzip_level: Number(v) || 1 })}
                  >
                    <Label>{bi('响应流 Gzip 级别', 'Stream Gzip Level')}</Label>
                    <Input fullWidth type="number" />
                  </TextField>
                </div>

                {/* Advanced Bandwidth Optimization Section */}
                <div className="space-y-3 border-t border-border/60 pt-4">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-1.5 text-xs font-semibold text-foreground">
                      <Sparkles className="size-3.5 text-accent" />
                      {bi(
                        '深度省流引擎：超长上下文分块去重 · 流式响应合包 · 响应字典加速',
                        'Deep Optimization: Long-Context Chunk Dedup · Stream Batching · Response Dict',
                      )}
                    </div>
                    <div className="flex flex-wrap items-center gap-4">
                      <Switch
                        isSelected={draft.fastcdc_enabled}
                        onChange={(v) => setDraft({ ...draft, fastcdc_enabled: v })}
                      >
                        <Switch.Control>
                          <Switch.Thumb />
                        </Switch.Control>
                        <span className="text-xs">
                          {bi('超长上下文分块去重', 'Chunk Dedup (FastCDC)')}
                        </span>
                      </Switch>
                      <Switch
                        isSelected={draft.resp_dict_enabled}
                        onChange={(v) => setDraft({ ...draft, resp_dict_enabled: v })}
                      >
                        <Switch.Control>
                          <Switch.Thumb />
                        </Switch.Control>
                        <span className="text-xs">
                          {bi('响应流字典加速 (sse-v1)', 'Response Dict (sse-v1)')}
                        </span>
                      </Switch>
                    </div>
                  </div>

                  <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                    <TextField
                      name="sse-batch-ms"
                      value={String(draft.sse_batch_max_delay_ms)}
                      onChange={(v) =>
                        setDraft({ ...draft, sse_batch_max_delay_ms: Number(v) || 0 })
                      }
                    >
                      <Label>
                        {bi('流式合包最大延迟 (ms，0=关闭)', 'Stream Batch Delay (ms, 0=off)')}
                      </Label>
                      <Input fullWidth type="number" />
                    </TextField>
                    <TextField
                      name="sse-batch-bytes"
                      value={String(draft.sse_batch_max_bytes)}
                      onChange={(v) =>
                        setDraft({ ...draft, sse_batch_max_bytes: Number(v) || 1536 })
                      }
                    >
                      <Label>{bi('流式合包触发阈值 (字节)', 'Stream Batch Threshold (B)')}</Label>
                      <Input fullWidth type="number" />
                    </TextField>
                    <TextField
                      name="sse-keepalive-secs"
                      value={String(draft.sse_keepalive_min_interval_secs)}
                      onChange={(v) =>
                        setDraft({
                          ...draft,
                          sse_keepalive_min_interval_secs: Number(v) || 15,
                        })
                      }
                    >
                      <Label>{bi('空心跳包降频间隔 (秒)', 'Keepalive Throttle (s)')}</Label>
                      <Input fullWidth type="number" />
                    </TextField>
                  </div>
                </div>

                <TextField name="ua-whitelist" value={uaText} onChange={setUaText}>
                  <Label>
                    {bi(
                      '下行流式 Gzip 客户端白名单（按 User-Agent 匹配，每行一条通配符）',
                      'Streaming Gzip Client Whitelist (User-Agent globs, one per line)',
                    )}
                  </Label>
                  <TextArea fullWidth className="min-h-24 font-mono text-xs" />
                </TextField>

                <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
                  <TextField name="br-ua-whitelist" value={brUaText} onChange={setBrUaText}>
                    <Label>
                      {bi(
                        '流式 Brotli (br) 白名单（仅建议填已实测客户端）',
                        'Streaming Brotli (br) Whitelist (verified clients only)',
                      )}
                    </Label>
                    <TextArea
                      fullWidth
                      className="min-h-16 font-mono text-xs"
                      placeholder="*verified-br-sdk*"
                    />
                  </TextField>
                  <TextField name="zstd-ua-whitelist" value={zstdUaText} onChange={setZstdUaText}>
                    <Label>
                      {bi(
                        '流式 Zstd 白名单（仅建议填已实测客户端）',
                        'Streaming Zstd Whitelist (verified clients only)',
                      )}
                    </Label>
                    <TextArea
                      fullWidth
                      className="min-h-16 font-mono text-xs"
                      placeholder="*verified-zstd-client*"
                    />
                  </TextField>
                </div>

                {/* Multi-Origin Pool */}
                <div className="space-y-3 border-t border-border/60 pt-4">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-1.5 text-xs font-semibold text-foreground">
                      <Network className="size-3.5 text-accent" />
                      {bi(
                        '多源站负载均衡池（留空则沿用各节点本地配置文件）',
                        'Multi-Origin Load-Balancing Pool (empty keeps local node config)',
                      )}
                    </div>
                    <span className="text-[11px] text-muted">
                      {bi('一致性哈希 + 故障自动摘除', 'Consistent Hashing + Auto Failover')}
                    </span>
                  </div>

                  <div className="grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-5">
                    <TextField name="orig-id" value={newOrigId} onChange={setNewOrigId}>
                      <Input
                        fullWidth
                        placeholder={bi('源站 ID (origin-us-01)', 'Origin ID (origin-us-01)')}
                      />
                    </TextField>
                    <TextField
                      className="lg:col-span-2"
                      name="orig-url"
                      value={newOrigUrl}
                      onChange={setNewOrigUrl}
                    >
                      <Input fullWidth placeholder="https://origin1.example.com:9443" />
                    </TextField>
                    <select
                      aria-label={bi('传输后端', 'Transport backend')}
                      className="h-9 rounded-xl border border-border bg-surface px-2.5 text-base text-foreground sm:text-xs"
                      value={newOrigTransport}
                      onChange={(e) => setNewOrigTransport(e.target.value as OriginTransportMode)}
                    >
                      <option value="http1">HTTP/1.1 Keep-Alive</option>
                      <option value="origin_link_h2">origin-link (H2)</option>
                      <option value="origin_link_quic">origin-link (QUIC)</option>
                    </select>
                    <div className="flex gap-1.5">
                      <Input
                        className="w-16"
                        placeholder={bi('权重', 'Weight')}
                        type="number"
                        value={newOrigWeight}
                        onChange={(e) => setNewOrigWeight(e.target.value)}
                      />
                      <Button size="sm" variant="secondary" onPress={addOriginRow}>
                        <Plus className="size-3.5" />
                        {bi('添加', 'Add')}
                      </Button>
                    </div>
                  </div>
                  {newOrigTransport === 'origin_link_quic' ? (
                    <TextField name="orig-quic" value={newOrigQuic} onChange={setNewOrigQuic}>
                      <Input
                        fullWidth
                        placeholder={bi(
                          'QUIC UDP 地址（例如 origin1.example.com:9444）',
                          'QUIC UDP address (e.g. origin1.example.com:9444)',
                        )}
                      />
                    </TextField>
                  ) : null}

                  {draft.origins.length > 0 ? (
                    <div className="divide-y divide-border/60 rounded-lg border border-border/60 bg-surface/60 text-xs">
                      {draft.origins.map((o) => (
                        <div
                          key={o.id}
                          className="flex flex-wrap items-center justify-between gap-2 px-3 py-2"
                        >
                          <div className="flex flex-wrap items-center gap-2 font-mono">
                            <span className="font-semibold text-foreground">{o.id}</span>
                            <span className="text-muted">{o.url}</span>
                            <Chip color="accent" size="sm" variant="soft">
                              {o.transport}
                            </Chip>
                            {o.quic_addr ? (
                              <span className="text-[11px] text-muted">UDP {o.quic_addr}</span>
                            ) : null}
                            <span className="text-muted">
                              {bi('权重', 'weight')} {o.weight}
                            </span>
                          </div>
                          <Button size="sm" variant="ghost" onPress={() => removeOriginRow(o.id)}>
                            <Trash2 className="size-3.5 text-danger" />
                          </Button>
                        </div>
                      ))}
                    </div>
                  ) : null}
                </div>

                <div className="flex flex-wrap items-center gap-3">
                  <TextField
                    className="min-w-60 flex-1"
                    name="policy-summary"
                    value={summary}
                    onChange={setSummary}
                  >
                    <Input
                      fullWidth
                      placeholder={bi(
                        '本次变更摘要（可选，例如：开启 15ms SSE 微批与 FastCDC）',
                        'Change summary (optional, e.g. Enable 15ms SSE batching & FastCDC)',
                      )}
                    />
                  </TextField>
                  <Button
                    isDisabled={saveMut.isPending}
                    size="sm"
                    variant="primary"
                    onPress={() => saveMut.mutate()}
                  >
                    <Save className="size-4" />
                    {saveMut.isPending
                      ? bi('保存并推送…', 'Saving & Pushing…')
                      : bi('保存并热推全网', 'Save & Hot-Push Fleet')}
                  </Button>
                </div>
              </>
            ) : null}
          </div>
        </section>

        {/* Version History & Rollback */}
        <section className="space-y-4">
          <h2 className="flex items-center gap-2 text-base font-semibold text-foreground">
            <History className="size-4 text-muted" />
            {bi('配置版本历史与一键回滚', 'Version History & One-Click Rollback')}
          </h2>
          <div className="max-h-[680px] overflow-y-auto rounded-2xl bg-surface-secondary/35 p-4 pr-3">
            <Timeline density="compact">
              {history.map((rec, idx) => (
                <Timeline.Item key={rec.version} status={idx === 0 ? 'current' : 'default'}>
                  <Timeline.Content className="space-y-1 pb-3">
                    <div className="flex items-center justify-between gap-2">
                      <span className="font-mono text-xs font-semibold text-foreground">
                        v{rec.version}
                      </span>
                      <span className="text-[11px] text-muted">
                        {formatTimeShort(rec.created_at_ms, true)}
                      </span>
                    </div>
                    <p className="text-xs leading-relaxed text-foreground/90">{rec.summary}</p>
                    <div className="flex items-center justify-between pt-0.5 text-[11px] text-muted">
                      <span>
                        by {rec.created_by} ·{' '}
                        {bi(
                          `熔断 ${rec.snapshot.key_overrides.length} 条`,
                          `${rec.snapshot.key_overrides.length} override(s)`,
                        )}
                      </span>
                      {idx > 0 ? (
                        <Button
                          isDisabled={rollbackMut.isPending}
                          size="sm"
                          variant="ghost"
                          onPress={() => rollbackMut.mutate(rec.version)}
                        >
                          <RotateCcw className="size-3" />
                          {bi('回滚', 'Rollback')}
                        </Button>
                      ) : (
                        <span className="font-medium text-foreground">
                          {bi('当前生效', 'Active')}
                        </span>
                      )}
                    </div>
                  </Timeline.Content>
                </Timeline.Item>
              ))}
            </Timeline>
          </div>
        </section>
      </div>

      {/* Admin Password Rotation */}
      <section className="space-y-4 border-t border-border/60 pt-6">
        <div>
          <h2 className="flex items-center gap-2 text-base font-semibold text-foreground">
            <KeyRound className="size-4 text-accent" />
            {bi(
              '管理员密码安全（Argon2id + 防爆破限流）',
              'Admin Password Rotation (Argon2id + Rate-Limited)',
            )}
          </h2>
          <p className="mt-0.5 text-xs leading-relaxed text-muted">
            {bi(
              '支持在线轮换控制台密码（至少 10 位）；公网登录接口内置按 IP 防爆破限流与 HTTPS Secure Cookie。',
              'Rotate console credentials online (minimum 10 characters); public login enforces per-IP rate limiting and HTTPS Secure cookies.',
            )}
          </p>
        </div>
        <div className="space-y-3 rounded-2xl bg-surface-secondary/35 p-5">
          <div className="grid grid-cols-1 gap-3 md:grid-cols-3">
            <TextField name="old-pwd" value={oldPwd} onChange={setOldPwd}>
              <Label>{bi('当前密码', 'Current Password')}</Label>
              <Input
                fullWidth
                placeholder={bi('输入当前登录密码', 'Enter current password')}
                type="password"
              />
            </TextField>
            <TextField name="new-pwd" value={newPwd} onChange={setNewPwd}>
              <Label>{bi('新密码（至少 10 位）', 'New Password (min 10 chars)')}</Label>
              <Input
                fullWidth
                placeholder={bi('建议字母 + 数字 + 符号', 'Letters + digits + symbols')}
                type="password"
              />
            </TextField>
            <TextField name="confirm-pwd" value={confirmPwd} onChange={setConfirmPwd}>
              <Label>{bi('确认新密码', 'Confirm New Password')}</Label>
              <Input
                fullWidth
                placeholder={bi('再次输入新密码', 'Re-enter new password')}
                type="password"
              />
            </TextField>
          </div>
          {pwdErr ? (
            <div className="rounded-xl bg-danger/10 px-3 py-2 text-xs text-danger">{pwdErr}</div>
          ) : null}
          <div>
            <Button
              isDisabled={!oldPwd || !newPwd || pwdMut.isPending}
              size="sm"
              variant="secondary"
              onPress={() => pwdMut.mutate()}
            >
              <KeyRound className="size-3.5" />
              {pwdMut.isPending
                ? bi('正在更新…', 'Updating…')
                : bi('更新管理员密码', 'Update Admin Password')}
            </Button>
          </div>
        </div>
      </section>
    </div>
  );
}
