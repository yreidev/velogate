export type BillingMode = 'out_only' | 'bidirectional';
export type NodeStatus = 'online' | 'bypass' | 'draining' | 'offline';
export type OverrideMode = 'auto' | 'off';
export type OriginTransportMode = 'http1' | 'origin_link_h2' | 'origin_link_quic';
export type AlertChannelKind = 'webhook' | 'telegram' | 'feishu' | 'dingtalk' | 'wecom' | 'bark';

export interface OriginEndpointConfig {
  id: string;
  url: string;
  shared_secret?: string;
  weight: number;
  transport: OriginTransportMode;
  quic_addr?: string | null;
}

export interface RuntimeNodeStats {
  rss_bytes: number;
  base_cache_bytes: number;
  base_cache_max_bytes: number;
  base_cache_entries: number;
  blob_index_entries: number;
  blob_index_max_entries: number;
  inflight_bytes: number;
  protocol_compatible: boolean;
  queue_bypasses: number;
  rtt_ms: number;
  version?: string;
  arch?: string;
  libc?: string;
  listen_port?: number;
  uptime_secs?: number;
  updater_ready?: boolean;
}

export type UpgradePhase =
  | 'idle'
  | 'downloading'
  | 'verifying'
  | 'staging'
  | 'switching'
  | 'completed'
  | 'rolled_back'
  | 'failed';

export interface UpgradeStatusPayload {
  job_id: string;
  target_version: string;
  phase: UpgradePhase;
  message: string;
  ts_ms: number;
}

export interface ReleaseInfo {
  latest_version: string;
  html_url: string;
  published_at?: string | null;
  source: string;
  repo: string;
  checked_at_ms: number;
}

export interface ReleasesLatestResponse {
  panel_version: string;
  panel_arch: string;
  panel_libc: string;
  panel_updater_ready: boolean;
  panel_upgrade_status?: UpgradeStatusPayload | null;
  release_source: string;
  release_repo: string;
  latest?: ReleaseInfo | null;
  check_error?: string | null;
}

export interface NodeRecord {
  id: string;
  name: string;
  display_name?: string;
  group_name?: string;
  tags?: string[];
  note?: string;
  unit_price_per_gib?: number | null;
  role: 'edge' | 'origin';
  billing_mode: BillingMode;
  status: NodeStatus;
  synced_version: number;
  last_heartbeat_ms: number;
  runtime_stats: RuntimeNodeStats;
  upgrade_status?: UpgradeStatusPayload | null;
}

export interface UpdateNodeMetaPayload {
  display_name: string;
  group_name: string;
  tags: string[];
  note: string;
  unit_price_per_gib: number | null;
}

export interface OverviewTotals {
  req_count: number;
  raw_up_bytes: number;
  blob_saved_bytes: number;
  wire_up_bytes: number;
  raw_down_bytes: number;
  wire_down_bytes: number;
  client_out_bytes: number;
  steady_raw_up_bytes: number;
  steady_wire_up_bytes: number;
  nic_tx_bytes: number;
  nic_rx_bytes: number;
  origin_l3_out_est_bytes: number;
  origin_retrans_segs: number;
  retry_409_count: number;
  delta_hits: number;
  blob_hits: number;
}

export interface OverviewPoint {
  bucket_ts: number;
  req_count: number;
  raw_up_bytes: number;
  wire_up_bytes: number;
  raw_down_bytes: number;
  wire_down_bytes: number;
  client_out_bytes: number;
  nic_tx_bytes: number;
  nic_rx_bytes: number;
  origin_l3_out_est_bytes: number;
  retry_409_count: number;
  origin_retrans_segs?: number;
}

export interface NodeEfficiencyRow {
  node_id: string;
  name: string;
  display_name?: string;
  group_name?: string;
  tags?: string[];
  unit_price_per_gib?: number | null;
  billing_mode: BillingMode;
  status: NodeStatus;
  req_count: number;
  raw_up_bytes: number;
  wire_up_bytes: number;
  blob_saved_bytes: number;
  raw_down_bytes: number;
  wire_down_bytes: number;
  client_out_bytes: number;
  steady_raw_up_bytes: number;
  steady_wire_up_bytes: number;
  origin_l3_out_est_bytes: number;
  nic_tx_bytes: number;
  retry_409_count: number;
  origin_retrans_segs: number;
}

export interface OverviewResponse {
  range: string;
  active_group?: string | null;
  active_node_id?: string | null;
  groups?: string[];
  totals: OverviewTotals;
  prev_totals?: OverviewTotals;
  series: OverviewPoint[];
  leaderboard: NodeEfficiencyRow[];
  online_nodes: number;
  total_nodes: number;
  recent_alerts_24h?: number;
}

export interface AlertChannelPublic {
  id: string;
  name: string;
  kind: AlertChannelKind;
  enabled: boolean;
  target_preview: string;
  has_secret: boolean;
  chat_id: string;
  created_at_ms: number;
  updated_at_ms: number;
}

export interface AlertChannelInput {
  name: string;
  kind: AlertChannelKind;
  enabled: boolean;
  target_url?: string;
  secret?: string;
  clear_secret?: boolean;
  chat_id?: string;
}

export interface AlertRuleConfig {
  enabled: boolean;
  cooldown_secs: number;
  node_offline_enabled: boolean;
  node_offline_grace_secs: number;
  node_recovery_enabled: boolean;
  high_409_enabled: boolean;
  high_409_threshold: number;
  high_retrans_enabled: boolean;
  high_retrans_threshold: number;
  high_rss_enabled: boolean;
  high_rss_mb: number;
  upgrade_failure_enabled: boolean;
  upgrade_success_enabled: boolean;
}

export interface AlertEventRecord {
  id: string;
  rule_key: string;
  severity: string;
  state: string;
  node_id: string;
  node_name: string;
  group_name: string;
  title: string;
  message: string;
  delivered_channels: number;
  failed_channels: number;
  last_error: string;
  ts_ms: number;
}

export interface TcpConnCard {
  transport: string;
  scope: string;
  connection_reused: boolean;
  tcp_out_bytes: number;
  tcp_in_bytes: number;
  segs_out: number;
  segs_in: number;
  data_segs_out: number;
  pure_ack_est: number;
  retrans_segs: number;
  l3_out_est: number;
  origin_link_up_bytes: number;
  rtt_us: number;
}

export interface SixStageTimings {
  read_body_ms: number;
  blob_scan_ms: number;
  compress_ms: number;
  origin_ttfb_ms: number;
  return_stream_ms: number;
  total_ms: number;
}

export interface LiveTraceSample {
  req_id: string;
  node_id: string;
  ts_ms: number;
  method: string;
  path: string;
  status: number;
  mode: string;
  return_encoding: string;
  raw_up_bytes: number;
  blob_saved_bytes: number;
  wire_up_bytes: number;
  raw_down_bytes: number;
  wire_down_bytes: number;
  client_out_bytes: number;
  retry_409: boolean;
  retry_reason?: string | null;
  key_fp: string;
  ua: string;
  conn_card: TcpConnCard;
  timings: SixStageTimings;
}

export interface AnomalyEvent {
  req_id: string;
  node_id: string;
  ts_ms: number;
  event_type: string;
  path: string;
  key_fp: string;
  detail: Record<string, unknown>;
}

export interface KeyOverrideRule {
  key_hash: string;
  label: string;
  force_return_encoding: OverrideMode;
  force_delta: OverrideMode;
  note: string;
}

export interface RuntimePolicySnapshot {
  version: number;
  summary: string;
  min_compress_bytes: number;
  max_window_log: number;
  compress_concurrency: number;
  compress_queue_timeout_ms: number;
  gzip_level: number;
  gzip_ua_whitelist: string[];
  key_overrides: KeyOverrideRule[];
  bypass_all: boolean;
  draining: boolean;
  fastcdc_enabled: boolean;
  br_ua_whitelist: string[];
  zstd_ua_whitelist: string[];
  sse_batch_max_delay_ms: number;
  sse_batch_max_bytes: number;
  sse_keepalive_min_interval_secs: number;
  resp_dict_enabled: boolean;
  origins: OriginEndpointConfig[];
}

export interface PolicyVersionRecord {
  version: number;
  summary: string;
  snapshot: RuntimePolicySnapshot;
  created_by: string;
  created_at_ms: number;
}

export interface OnboardingBundle {
  bootstrap_token: string;
  edge_toml: string;
  systemd_unit: string;
  nginx_snippet: string;
  start_cmd: string;
}

const TOKEN_KEY = 'vg_panel_token';

export function getSavedToken(): string | null {
  return localStorage.getItem(TOKEN_KEY);
}

export function setSavedToken(token: string | null) {
  if (token) {
    localStorage.setItem(TOKEN_KEY, token);
  } else {
    localStorage.removeItem(TOKEN_KEY);
  }
}

async function apiFetch<T>(path: string, init?: RequestInit): Promise<T> {
  const token = getSavedToken();
  const headers = new Headers(init?.headers ?? {});
  if (!headers.has('Content-Type') && init?.body) {
    headers.set('Content-Type', 'application/json');
  }
  if (token) {
    headers.set('Authorization', `Bearer ${token}`);
  }
  const resp = await fetch(path, {
    ...init,
    headers,
    credentials: 'include',
  });
  if (resp.status === 401) {
    setSavedToken(null);
    throw new Error('UNAUTHORIZED');
  }
  if (!resp.ok) {
    const errText = await resp.text();
    try {
      const parsed = JSON.parse(errText) as { error?: string };
      if (parsed.error) throw new Error(parsed.error);
    } catch (e) {
      if (e instanceof Error && e.message !== errText && !e.message.startsWith('Unexpected')) {
        throw e;
      }
    }
    throw new Error(errText || `HTTP ${resp.status}`);
  }
  return resp.json() as Promise<T>;
}

export interface AdminProfile {
  username: string;
  display_name: string;
  avatar_url: string;
}

export const api = {
  me: () => apiFetch<AdminProfile>('/api/auth/me'),
  login: async (password: string) => {
    const res = await apiFetch<AdminProfile & { token: string }>('/api/auth/login', {
      method: 'POST',
      body: JSON.stringify({ password }),
    });
    setSavedToken(res.token);
    return res;
  },
  updateProfile: (payload: { display_name?: string; avatar_url?: string }) =>
    apiFetch<AdminProfile>('/api/auth/profile', {
      method: 'PATCH',
      body: JSON.stringify(payload),
    }),
  uploadAvatar: async (file: File) => {
    const token = getSavedToken();
    const headers: Record<string, string> = {
      'Content-Type': file.type || 'application/octet-stream',
    };
    if (token) headers.Authorization = `Bearer ${token}`;
    const resp = await fetch('/api/auth/avatar', {
      method: 'POST',
      headers,
      body: file,
      credentials: 'include',
    });
    if (resp.status === 401) {
      setSavedToken(null);
      throw new Error('UNAUTHORIZED');
    }
    if (!resp.ok) {
      const errText = await resp.text();
      try {
        const parsed = JSON.parse(errText) as { error?: string };
        if (parsed.error) throw new Error(parsed.error);
      } catch (e) {
        if (e instanceof Error && e.message !== errText && !e.message.startsWith('Unexpected')) {
          throw e;
        }
      }
      throw new Error(errText || `HTTP ${resp.status}`);
    }
    return resp.json() as Promise<AdminProfile>;
  },
  deleteAvatar: () =>
    apiFetch<AdminProfile>('/api/auth/avatar', {
      method: 'DELETE',
    }),
  logout: async () => {
    await apiFetch('/api/auth/logout', { method: 'POST' });
    setSavedToken(null);
  },
  changePassword: async (old_password: string, new_password: string) => {
    const res = await apiFetch<{ ok: boolean; token: string }>('/api/auth/change-password', {
      method: 'POST',
      body: JSON.stringify({ old_password, new_password }),
    });
    if (res.token) {
      setSavedToken(res.token);
    }
    return res;
  },
  overview: (range: string, filter?: { group?: string; nodeId?: string }) => {
    const params = new URLSearchParams({ range });
    if (filter?.group) params.set('group', filter.group);
    if (filter?.nodeId) params.set('node_id', filter.nodeId);
    return apiFetch<OverviewResponse>(`/api/overview?${params.toString()}`);
  },
  nodes: () => apiFetch<{ nodes: NodeRecord[] }>('/api/nodes'),
  updateNodeMeta: (id: string, payload: UpdateNodeMetaPayload) =>
    apiFetch<{ node: NodeRecord }>(`/api/nodes/${encodeURIComponent(id)}`, {
      method: 'PATCH',
      body: JSON.stringify(payload),
    }),
  deleteNode: (id: string) =>
    apiFetch<{ ok: boolean }>(`/api/nodes/${encodeURIComponent(id)}`, {
      method: 'DELETE',
    }),
  createBootstrapToken: (payload: {
    name: string;
    billing_mode: BillingMode;
    wan_iface: string;
    port: number;
  }) =>
    apiFetch<OnboardingBundle>('/api/nodes/bootstrap-token', {
      method: 'POST',
      body: JSON.stringify(payload),
    }),
  nodeAction: (id: string, action: 'bypass' | 'drain' | 'resume') =>
    apiFetch<{ ok: boolean }>(`/api/nodes/${encodeURIComponent(id)}/action`, {
      method: 'POST',
      body: JSON.stringify({ action }),
    }),
  releasesLatest: (force = false) =>
    apiFetch<ReleasesLatestResponse>(`/api/releases/latest${force ? '?force=1' : ''}`),
  upgradeNode: (id: string, target_version: string) =>
    apiFetch<{ ok: boolean; job_id: string; status: UpgradeStatusPayload }>(
      `/api/nodes/${encodeURIComponent(id)}/upgrade`,
      {
        method: 'POST',
        body: JSON.stringify({ target_version }),
      },
    ),
  rollbackNode: (id: string) =>
    apiFetch<{ ok: boolean; job_id: string; status: UpgradeStatusPayload }>(
      `/api/nodes/${encodeURIComponent(id)}/rollback`,
      { method: 'POST' },
    ),
  upgradeSystem: (target_version: string) =>
    apiFetch<{ ok: boolean; job_id: string; target_version: string }>('/api/system/upgrade', {
      method: 'POST',
      body: JSON.stringify({ target_version }),
    }),
  rollbackSystem: () =>
    apiFetch<{ ok: boolean; job_id: string }>('/api/system/rollback', { method: 'POST' }),
  alertChannels: () => apiFetch<{ channels: AlertChannelPublic[] }>('/api/alerts/channels'),
  createAlertChannel: (payload: AlertChannelInput) =>
    apiFetch<{ channel: AlertChannelPublic }>('/api/alerts/channels', {
      method: 'POST',
      body: JSON.stringify(payload),
    }),
  updateAlertChannel: (id: string, payload: AlertChannelInput) =>
    apiFetch<{ channel: AlertChannelPublic }>(`/api/alerts/channels/${encodeURIComponent(id)}`, {
      method: 'PUT',
      body: JSON.stringify(payload),
    }),
  deleteAlertChannel: (id: string) =>
    apiFetch<{ ok: boolean }>(`/api/alerts/channels/${encodeURIComponent(id)}`, {
      method: 'DELETE',
    }),
  testAlertChannel: (id: string) =>
    apiFetch<{ ok: boolean }>(`/api/alerts/channels/${encodeURIComponent(id)}/test`, {
      method: 'POST',
    }),
  alertRules: () => apiFetch<{ rules: AlertRuleConfig }>('/api/alerts/rules'),
  saveAlertRules: (rules: AlertRuleConfig) =>
    apiFetch<{ rules: AlertRuleConfig }>('/api/alerts/rules', {
      method: 'PUT',
      body: JSON.stringify(rules),
    }),
  alertEvents: (limit = 100) =>
    apiFetch<{ events: AlertEventRecord[] }>(`/api/alerts/events?limit=${limit}`),
  clearAlertEvents: () =>
    apiFetch<{ ok: boolean; deleted: number }>('/api/alerts/events', {
      method: 'DELETE',
    }),
  anomalies: (nodeId?: string) =>
    apiFetch<{ events: AnomalyEvent[] }>(
      `/api/anomalies${nodeId ? `?node_id=${encodeURIComponent(nodeId)}` : ''}`,
    ),
  policies: () =>
    apiFetch<{
      current: RuntimePolicySnapshot;
      history: PolicyVersionRecord[];
    }>('/api/policies'),
  savePolicy: (summary: string, snapshot: RuntimePolicySnapshot) =>
    apiFetch<{ snapshot: RuntimePolicySnapshot; pushed_nodes: number }>('/api/policies', {
      method: 'PUT',
      body: JSON.stringify({ summary, snapshot }),
    }),
  upsertKeyOverride: (payload: {
    key_input: string;
    label: string;
    force_return_encoding: OverrideMode;
    force_delta: OverrideMode;
    note: string;
  }) =>
    apiFetch<{ snapshot: RuntimePolicySnapshot; pushed_nodes: number }>(
      '/api/policies/key-override',
      {
        method: 'POST',
        body: JSON.stringify(payload),
      },
    ),
  deleteKeyOverride: (keyHash: string) =>
    apiFetch<{ snapshot: RuntimePolicySnapshot; pushed_nodes: number }>(
      `/api/policies/key-override/${encodeURIComponent(keyHash)}`,
      { method: 'DELETE' },
    ),
  rollbackPolicy: (version: number) =>
    apiFetch<{ snapshot: RuntimePolicySnapshot; pushed_nodes: number }>(
      `/api/policies/rollback/${version}`,
      { method: 'POST' },
    ),
};

export function liveWsUrl(nodeId: string, backfill = 50): string {
  const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
  const clamped = Math.max(1, Math.min(2000, Math.round(backfill)));
  // Authenticate via same-origin HttpOnly `vg_session` cookie (never leak session tokens in URLs/access logs).
  return `${proto}//${window.location.host}/api/live/ws?node_id=${encodeURIComponent(nodeId)}&backfill=${clamped}`;
}

export function nodeLabel(node: { name: string; display_name?: string }): string {
  const alias = node.display_name?.trim();
  return alias && alias.length > 0 ? alias : node.name;
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
  const exp = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1);
  const val = bytes / 1024 ** exp;
  return `${val >= 100 || exp === 0 ? val.toFixed(0) : val.toFixed(val >= 10 ? 1 : 2)} ${units[exp]}`;
}

export function formatRatio(raw: number, wire: number): string {
  if (raw <= 0 || wire <= 0) return '—';
  const r = raw / wire;
  return r >= 100 ? `${r.toFixed(0)}×` : `${r.toFixed(1)}×`;
}

export function formatSavedPct(raw: number, wire: number): string {
  if (raw <= 0) return '0%';
  const pct = Math.max(0, (1 - wire / raw) * 100);
  return `${pct >= 99 ? pct.toFixed(2) : pct.toFixed(1)}%`;
}

/** Period-over-period delta formatted as "+12.3%" or "-4.5%" (returns null if baseline is 0). */
export function formatDeltaPct(current: number, previous: number): string | null {
  if (!Number.isFinite(current) || !Number.isFinite(previous) || previous <= 0) return null;
  const pct = ((current - previous) / previous) * 100;
  if (!Number.isFinite(pct)) return null;
  const sign = pct > 0 ? '+' : '';
  return `${sign}${Math.abs(pct) >= 100 ? pct.toFixed(0) : pct.toFixed(1)}%`;
}

export function formatTimeShort(tsSecOrMs: number, isMs = false): string {
  const d = new Date(isMs ? tsSecOrMs : tsSecOrMs * 1000);
  return d.toLocaleTimeString('zh-CN', {
    hour: '2-digit',
    minute: '2-digit',
    second: isMs ? '2-digit' : undefined,
    hour12: false,
  });
}

/** Compare two semver strings (`"0.2.4"` vs `"v0.3.0"`). Returns -1, 0, or 1. */
export function compareSemver(a: string, b: string): number {
  const parse = (s: string) => {
    const clean = s.trim().replace(/^v/i, '');
    const dash = clean.indexOf('-');
    const core = dash >= 0 ? clean.slice(0, dash) : clean;
    const pre = dash >= 0 ? clean.slice(dash + 1) : '';
    const [maj = 0, min = 0, pat = 0] = core.split('.').map((n) => Number.parseInt(n, 10) || 0);
    return { maj, min, pat, pre };
  };
  const pa = parse(a);
  const pb = parse(b);
  if (pa.maj !== pb.maj) return pa.maj < pb.maj ? -1 : 1;
  if (pa.min !== pb.min) return pa.min < pb.min ? -1 : 1;
  if (pa.pat !== pb.pat) return pa.pat < pb.pat ? -1 : 1;
  const aPre = pa.pre.length > 0;
  const bPre = pb.pre.length > 0;
  if (aPre !== bPre) return aPre ? -1 : 1;
  if (pa.pre !== pb.pre) return pa.pre < pb.pre ? -1 : 1;
  return 0;
}

export function formatUptime(secs: number, lang: 'zh' | 'en' = 'zh'): string {
  if (!Number.isFinite(secs) || secs <= 0) return '—';
  const days = Math.floor(secs / 86400);
  const hours = Math.floor((secs % 86400) / 3600);
  const mins = Math.floor((secs % 3600) / 60);
  if (lang === 'en') {
    if (days > 0) return `${days}d ${hours}h`;
    if (hours > 0) return `${hours}h ${mins}m`;
    return `${Math.max(1, mins)}m`;
  }
  if (days > 0) return `${days}天${hours}小时`;
  if (hours > 0) return `${hours}小时${mins}分`;
  return `${Math.max(1, mins)}分钟`;
}

function escapeCsvSafe(v: string | number): string {
  let s = String(v);
  if (typeof v === 'string' && /^[=+\-@\t\r]/.test(s)) {
    s = `'${s}`;
  }
  return `"${s.replace(/"/g, '""')}"`;
}

export function buildOverviewReportCsv(
  ov: OverviewResponse,
  defaultUnitPrice: number | null,
): string {
  const header = [
    'node_id',
    'node_name',
    'group_name',
    'billing_mode',
    'status',
    'req_count',
    'raw_up_bytes',
    'wire_up_bytes',
    'blob_saved_bytes',
    'raw_down_bytes',
    'wire_down_bytes',
    'client_out_bytes',
    'saved_total_bytes',
    'origin_l3_out_est_bytes',
    'nic_tx_bytes',
    'retry_409_count',
    'origin_retrans_segs',
    'unit_price_per_gib',
    'est_cost_saved',
  ].join(',');

  const rows = ov.leaderboard.map((r) => {
    const saved = Math.max(
      0,
      r.raw_up_bytes + r.raw_down_bytes - (r.wire_up_bytes + r.wire_down_bytes),
    );
    const price = r.unit_price_per_gib ?? defaultUnitPrice;
    const estCost =
      price !== null && Number.isFinite(price) && price > 0
        ? ((saved / (1024 * 1024 * 1024)) * price).toFixed(4)
        : '';
    return [
      r.node_id,
      nodeLabel(r),
      r.group_name ?? '',
      r.billing_mode,
      r.status,
      r.req_count,
      r.raw_up_bytes,
      r.wire_up_bytes,
      r.blob_saved_bytes,
      r.raw_down_bytes,
      r.wire_down_bytes,
      r.client_out_bytes,
      saved,
      r.origin_l3_out_est_bytes,
      r.nic_tx_bytes,
      r.retry_409_count,
      r.origin_retrans_segs,
      price ?? '',
      estCost,
    ]
      .map(escapeCsvSafe)
      .join(',');
  });

  return [header, ...rows].join('\n');
}
