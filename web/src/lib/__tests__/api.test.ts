import { describe, expect, it } from 'vitest';
import { compareSemver, formatBytes, formatRatio, formatSavedPct, formatUptime } from '../api';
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
