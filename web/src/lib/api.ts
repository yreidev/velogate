export type BillingMode = 'out_only' | 'bidirectional';
export type NodeStatus = 'online' | 'bypass' | 'draining' | 'offline';
export type OverrideMode = 'auto' | 'off';
export type OriginTransportMode = 'http1' | 'origin_link_h2' | 'origin_link_quic';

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
  role: 'edge' | 'origin';
  billing_mode: BillingMode;
  status: NodeStatus;
  synced_version: number;
  last_heartbeat_ms: number;
  runtime_stats: RuntimeNodeStats;
  upgrade_status?: UpgradeStatusPayload | null;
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
}

export interface NodeEfficiencyRow {
  node_id: string;
  name: string;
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
  totals: OverviewTotals;
  series: OverviewPoint[];
  leaderboard: NodeEfficiencyRow[];
  online_nodes: number;
  total_nodes: number;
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
    throw new Error(errText || `HTTP ${resp.status}`);
  }
  return resp.json() as Promise<T>;
}

export const api = {
  me: () => apiFetch<{ username: string }>('/api/auth/me'),
  login: async (username: string, password: string) => {
    const res = await apiFetch<{ username: string; token: string }>('/api/auth/login', {
      method: 'POST',
      body: JSON.stringify({ username, password }),
    });
    setSavedToken(res.token);
    return res;
  },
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
  overview: (range: string) =>
    apiFetch<OverviewResponse>(`/api/overview?range=${encodeURIComponent(range)}`),
  nodes: () => apiFetch<{ nodes: NodeRecord[] }>('/api/nodes'),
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
