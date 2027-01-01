import { describe, expect, it } from 'vitest';
import {
  buildOverviewReportCsv,
  compareSemver,
  formatBytes,
  formatDeltaPct,
  formatRatio,
  formatSavedPct,
  formatUptime,
  nodeLabel,
  type OverviewResponse,
} from '../api';
import { resolveInitialLocale } from '../i18n';

describe('formatBytes', () => {
  it('handles zero, negative, and non-finite inputs safely', () => {
    expect(formatBytes(0)).toBe('0 B');
    expect(formatBytes(-42)).toBe('0 B');
    expect(formatBytes(Number.NaN)).toBe('0 B');
  });

  it('formats binary units accurately', () => {
    expect(formatBytes(512)).toBe('512 B');
    expect(formatBytes(1024)).toBe('1.00 KiB');
    expect(formatBytes(15 * 1024)).toBe('15.0 KiB');
    expect(formatBytes(13.1 * 1024 * 1024)).toBe('13.1 MiB');
    expect(formatBytes(8.38 * 1024 * 1024 * 1024)).toBe('8.38 GiB');
  });
});

describe('formatRatio and formatSavedPct', () => {
  it('computes compression ratios and savings percentages', () => {
    expect(formatRatio(0, 100)).toBe('—');
    expect(formatRatio(100, 0)).toBe('—');
    expect(formatRatio(23400, 1000)).toBe('23.4×');
    expect(formatRatio(13_100_000, 5_320)).toBe('2462×');
    expect(formatSavedPct(1000, 46)).toBe('95.4%');
    expect(formatSavedPct(1_000_000, 1_000)).toBe('99.90%');
    expect(formatSavedPct(100, 200)).toBe('0.0%');
  });
});

describe('resolveInitialLocale', () => {
  it('respects explicit saved preference and falls back to browser language', () => {
    expect(resolveInitialLocale('en', 'zh-CN')).toBe('en');
    expect(resolveInitialLocale('zh', 'en-US')).toBe('zh');
    expect(resolveInitialLocale(null, 'en-US')).toBe('en');
    expect(resolveInitialLocale(null, 'zh-CN')).toBe('zh');
    expect(resolveInitialLocale(null, undefined)).toBe('zh');
  });
});

describe('compareSemver', () => {
  it('compares v-prefixed and plain semantic versions accurately', () => {
    expect(compareSemver('0.2.4', 'v0.3.0')).toBeLessThan(0);
    expect(compareSemver('v0.3.0', '0.2.4')).toBeGreaterThan(0);
    expect(compareSemver('v0.3.0', '0.3.0')).toBe(0);
    expect(compareSemver('0.3.0-rc.1', '0.3.0')).toBeLessThan(0);
    expect(compareSemver('0.3.0', '0.3.0-beta.1')).toBeGreaterThan(0);
    expect(compareSemver('0.3.0-alpha.1', '0.3.0-beta.1')).toBeLessThan(0);
  });
});

describe('formatUptime', () => {
  it('formats short and multi-day uptimes in zh and en', () => {
    expect(formatUptime(0, 'zh')).toBe('—');
    expect(formatUptime(45, 'zh')).toBe('1分钟');
    expect(formatUptime(45, 'en')).toBe('1m');
    expect(formatUptime(3 * 3600 + 12 * 60, 'zh')).toBe('3小时12分');
    expect(formatUptime(3 * 3600 + 12 * 60, 'en')).toBe('3h 12m');
    expect(formatUptime(2 * 86400 + 5 * 3600, 'zh')).toBe('2天5小时');
    expect(formatUptime(2 * 86400 + 5 * 3600, 'en')).toBe('2d 5h');
  });
});

describe('formatDeltaPct, nodeLabel and buildOverviewReportCsv', () => {
  it('computes period-over-period percentage deltas safely', () => {
    expect(formatDeltaPct(100, 0)).toBeNull();
    expect(formatDeltaPct(125, 100)).toBe('+25.0%');
    expect(formatDeltaPct(80, 100)).toBe('-20.0%');
    expect(formatDeltaPct(350, 100)).toBe('+250%');
  });

  it('prefers trimmed display_name over raw node name', () => {
    expect(nodeLabel({ name: 'edge-01', display_name: '美西主力' })).toBe('美西主力');
    expect(nodeLabel({ name: 'edge-01', display_name: '   ' })).toBe('edge-01');
  });

  it('builds billing CSV with per-node price override and formula injection protection', () => {
    const gib = 1024 * 1024 * 1024;
    const ov: OverviewResponse = {
      range: '24h',
      totals: {
        req_count: 10,
        raw_up_bytes: 2 * gib,
        blob_saved_bytes: 0,
        wire_up_bytes: gib,
        raw_down_bytes: 0,
        wire_down_bytes: 0,
        client_out_bytes: 0,
        steady_raw_up_bytes: 0,
        steady_wire_up_bytes: 0,
        nic_tx_bytes: 0,
        nic_rx_bytes: 0,
        origin_l3_out_est_bytes: 0,
        origin_retrans_segs: 0,
        retry_409_count: 0,
        delta_hits: 0,
        blob_hits: 0,
      },
      series: [],
      leaderboard: [
        {
          node_id: 'n1',
          name: 'edge-lax',
          display_name: '=CMD|calc',
          group_name: '+US-West',
          billing_mode: 'bidirectional',
          status: 'online',
          req_count: 10,
          raw_up_bytes: 2 * gib,
          wire_up_bytes: gib,
          blob_saved_bytes: 0,
          raw_down_bytes: 0,
          wire_down_bytes: 0,
          client_out_bytes: 0,
          steady_raw_up_bytes: 0,
          steady_wire_up_bytes: 0,
          origin_l3_out_est_bytes: 0,
          nic_tx_bytes: 0,
          retry_409_count: 0,
          origin_retrans_segs: 0,
          unit_price_per_gib: 1.5,
        },
      ],
      online_nodes: 1,
      total_nodes: 1,
    };
    const csv = buildOverviewReportCsv(ov, 0.8);
    expect(csv).toContain('"\'=CMD|calc"');
    expect(csv).toContain('"\'+US-West"');
    expect(csv).toContain('"1.5000"');
  });
});
