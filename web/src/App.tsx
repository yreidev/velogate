import { Button, Chip } from '@heroui/react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import {
  Activity,
  BarChart3,
  Bell,
  Languages,
  LogOut,
  Monitor,
  Moon,
  Server,
  ShieldCheck,
  Sun,
  Zap,
} from 'lucide-react';
import { useCallback, useState } from 'react';
import { LoginView } from './components/LoginView';
import { AdminAvatar, ProfileDialog } from './components/ProfileDialog';
import { AppLayout, Navbar, Sidebar } from './components/ui';
import { type AdminProfile, api, compareSemver, formatBytes, formatRatio } from './lib/api';
import { useI18n } from './lib/i18n';
import { useTheme } from './lib/theme';
import { AlertsPage } from './pages/AlertsPage';
import { LiveInspectorPage } from './pages/LiveInspectorPage';
import { NodesPage } from './pages/NodesPage';
import { OverviewPage } from './pages/OverviewPage';
import { PoliciesPage } from './pages/PoliciesPage';

type PageId = '/' | '/nodes' | '/live' | '/policies' | '/alerts';

export default function App() {
  const qc = useQueryClient();
  const { lang, toggleLang, bi } = useI18n();
  const { mode: themeMode, resolved: resolvedTheme, cycleMode: cycleTheme } = useTheme();
  const [route, setRoute] = useState<PageId>('/');
  const [profileOpen, setProfileOpen] = useState(false);

  const navItems: Array<{
    href: PageId;
    label: string;
    subtitle: string;
    icon: typeof BarChart3;
  }> = [
    {
      href: '/',
      label: bi('流量与节省总览', 'Traffic & Savings'),
      subtitle: bi('流量压缩对比、节省占比与成本估算', 'Compression Savings, Ratio & Billing'),
      icon: BarChart3,
    },
    {
      href: '/nodes',
      label: bi('节点与升级', 'Nodes & Updates'),
      subtitle: bi(
        '节点健康状态、版本检查与一键远程升级',
        'Fleet Health, Versions & Zero-SSH Updates',
      ),
      icon: Server,
    },
    {
      href: '/live',
      label: bi('实时请求日志', 'Live Requests'),
      subtitle: bi('按需查看实时请求明细与耗时分布', 'On-Demand Request Stream & Latency'),
      icon: Activity,
    },
    {
      href: '/policies',
      label: bi('加速策略与规则', 'Policies & Rules'),
      subtitle: bi(
        '压缩预设、热更新参数与 API Key 独立规则',
        'Presets, Hot-Reload & API Key Rules',
      ),
      icon: ShieldCheck,
    },
    {
      href: '/alerts',
      label: bi('告警与通知', 'Alerts & Hooks'),
      subtitle: bi(
        '多渠道告警推送、阈值冷却与事件记录',
        'Webhook / IM Alerts, Thresholds & History',
      ),
      icon: Bell,
    },
  ];

  const {
    data: me,
    isLoading: authLoading,
    isError: authError,
    refetch: refetchMe,
  } = useQuery({
    queryKey: ['auth-me'],
    queryFn: api.me,
    retry: false,
  });

  // Shared 24h overview cache for the global Topbar live health strip (zero extra requests on OverviewPage)
  const { data: healthOverview } = useQuery({
    queryKey: ['overview', '24h'],
    queryFn: () => api.overview('24h'),
    enabled: Boolean(me),
    refetchInterval: 15_000,
  });

  // Cached release check (10 min server cache) to badge "Nodes & Updates" when an upgrade is available
  const { data: releaseInfo } = useQuery({
    queryKey: ['releases-latest'],
    queryFn: () => api.releasesLatest(false),
    enabled: Boolean(me),
    staleTime: 5 * 60_000,
  });
  const { data: fleetNodes } = useQuery({
    queryKey: ['nodes'],
    queryFn: api.nodes,
    enabled: Boolean(me),
    refetchInterval: 15_000,
  });
  const latestVer = releaseInfo?.latest?.latest_version ?? '';
  const hasUpdateAvailable = Boolean(
    latestVer &&
      ((releaseInfo?.panel_version && compareSemver(releaseInfo.panel_version, latestVer) < 0) ||
        (fleetNodes?.nodes ?? []).some(
          (n) =>
            n.status !== 'offline' &&
            n.runtime_stats.version &&
            compareSemver(n.runtime_stats.version, latestVer) < 0,
        )),
  );

  const navigate = useCallback((href: string) => {
    const valid: PageId[] = ['/', '/nodes', '/live', '/policies', '/alerts'];
    if (valid.includes(href as PageId)) {
      setRoute(href as PageId);
    }
  }, []);

  if (authLoading) {
    return (
      <div className="flex min-h-screen items-center justify-center bg-background text-sm text-muted">
        {bi('正在连接 VeloGate Panel…', 'Connecting to VeloGate Panel…')}
      </div>
    );
  }

  if (authError || !me) {
    return (
      <LoginView
        onSuccess={() => {
          qc.clear();
          refetchMe();
        }}
      />
    );
  }

  const recentAlerts24h = healthOverview?.recent_alerts_24h ?? 0;

  const activeNav = navItems.find((i) => i.href === route) ?? navItems[0];

  const sidebarContent = (idPrefix = '') => (
    <>
      <Sidebar.Header>
        <div className="flex items-center gap-2.5 px-1.5 py-1">
          <div className="flex size-8 shrink-0 items-center justify-center rounded-xl bg-accent/15 text-accent ring-1 ring-accent/25">
            <Zap className="size-4" />
          </div>
          <div className="flex min-w-0 flex-col" data-sidebar="label">
            <span className="truncate text-sm font-semibold leading-tight text-foreground">
              VeloGate
            </span>
            <span className="truncate text-[11px] leading-tight text-muted">
              {bi('AI 流量加速控制台', 'AI Traffic Control Plane')}
            </span>
          </div>
        </div>
      </Sidebar.Header>

      <Sidebar.Content>
        <Sidebar.Group>
          <Sidebar.Menu aria-label={bi('VeloGate 主导航', 'VeloGate Navigation')}>
            {navItems.map((item) => {
              const Icon = item.icon;
              return (
                <Sidebar.MenuItem
                  key={item.href}
                  href={item.href}
                  id={`${idPrefix}${item.href}`}
                  isCurrent={route === item.href}
                  textValue={item.label}
                  onPress={() => setRoute(item.href)}
                >
                  <Sidebar.MenuIcon>
                    <Icon className="size-4" />
                  </Sidebar.MenuIcon>
                  <Sidebar.MenuLabel>{item.label}</Sidebar.MenuLabel>
                  {item.href === '/live' ? (
                    <Sidebar.MenuChip>
                      <Chip color="success" size="sm" variant="soft">
                        {bi('实时', 'Live')}
                      </Chip>
                    </Sidebar.MenuChip>
                  ) : item.href === '/nodes' && hasUpdateAvailable ? (
                    <Sidebar.MenuChip>
                      <Chip color="warning" size="sm" variant="soft">
                        {bi('有新版', 'Update')}
                      </Chip>
                    </Sidebar.MenuChip>
                  ) : item.href === '/alerts' && recentAlerts24h > 0 ? (
                    <Sidebar.MenuChip>
                      <Chip color="danger" size="sm" variant="soft">
                        {recentAlerts24h > 99 ? '99+' : recentAlerts24h}
                      </Chip>
                    </Sidebar.MenuChip>
                  ) : null}
                </Sidebar.MenuItem>
              );
            })}
          </Sidebar.Menu>
        </Sidebar.Group>
      </Sidebar.Content>

      <Sidebar.Footer>
        <div className="flex items-center gap-1.5 rounded-xl bg-surface-secondary/50 p-1.5 transition-colors hover:bg-surface-secondary/80">
          <button
            aria-label={bi('编辑个人资料与头像', 'Edit profile and avatar')}
            className="flex min-w-0 flex-1 items-center gap-2.5 rounded-lg p-0.5 text-left outline-none focus-visible:ring-2 focus-visible:ring-accent"
            title={bi(
              '点击自定义头像、昵称与修改密码',
              'Customize avatar, display name & password',
            )}
            type="button"
            onClick={() => setProfileOpen(true)}
          >
            <AdminAvatar
              avatarUrl={me.avatar_url}
              displayName={me.display_name}
              size="sm"
              username={me.username}
            />
            <div className="flex min-w-0 flex-1 flex-col" data-sidebar="label">
              <span className="truncate text-xs font-semibold leading-tight text-foreground">
                {me.display_name.trim() || bi('控制台管理员', 'Console Admin')}
              </span>
              <span className="truncate text-[11px] leading-tight text-muted">
                {releaseInfo?.panel_version
                  ? `v${releaseInfo.panel_version} · ${bi('个人设置', 'Profile')}`
                  : bi('点击自定义头像', 'Customize profile')}
              </span>
            </div>
          </button>
          <Button
            isIconOnly
            aria-label={bi('退出登录', 'Sign out')}
            className="shrink-0 text-muted hover:text-danger"
            size="sm"
            variant="ghost"
            onPress={async () => {
              await api.logout();
              qc.clear();
              refetchMe();
            }}
          >
            <LogOut className="size-3.5" />
          </Button>
        </div>
      </Sidebar.Footer>
    </>
  );

  const ht = healthOverview?.totals;
  const hTotalRaw = (ht?.raw_up_bytes ?? 0) + (ht?.raw_down_bytes ?? 0);
  const hTotalWire = (ht?.wire_up_bytes ?? 0) + (ht?.wire_down_bytes ?? 0);
  const hSaved = Math.max(0, hTotalRaw - hTotalWire);
  const hHasSteady = (ht?.steady_raw_up_bytes ?? 0) > 0 && (ht?.steady_wire_up_bytes ?? 0) > 0;
  const hRetrans = ht?.origin_retrans_segs ?? 0;
  const h409 = ht?.retry_409_count ?? 0;
  const hOnline = healthOverview?.online_nodes ?? 0;
  const hTotalNodes = healthOverview?.total_nodes ?? 0;

  const navbar = (
    <Navbar maxWidth="full">
      <Navbar.Header>
        <AppLayout.MenuToggle />
        <Sidebar.Trigger />
        <div className="flex items-baseline gap-2.5">
          <h1 className="truncate text-lg font-semibold text-foreground">{activeNav.label}</h1>
          <span className="hidden text-xs text-muted lg:inline">{activeNav.subtitle}</span>
        </div>
        <Navbar.Spacer />
        <div className="flex items-center gap-2">
          <div className="hidden min-w-[290px] justify-end md:flex">
            {healthOverview ? (
              <button
                className="inline-flex items-center gap-2.5 rounded-full border border-border/70 bg-surface-secondary/60 px-3 py-1 text-xs tabular-nums transition-colors hover:bg-surface-secondary"
                title={bi('点击查看实时请求日志', 'Open Live Requests')}
                type="button"
                onClick={() => setRoute(route === '/live' ? '/' : '/live')}
              >
                <span className="inline-flex items-center gap-1.5 font-medium text-foreground">
                  <span
                    className={`size-2 rounded-full ${
                      hOnline > 0 && hOnline === hTotalNodes
                        ? 'bg-success'
                        : hOnline > 0
                          ? 'bg-warning'
                          : 'bg-danger'
                    }`}
                  />
                  {bi('在线', 'Online')} {hOnline}/{hTotalNodes}
                </span>
                <span className="text-border">|</span>
                <span className="text-muted">
                  {bi('已省', 'Saved')}{' '}
                  <span className="font-semibold text-success">{formatBytes(hSaved)}</span>
                </span>
                <span className="text-border">|</span>
                <span className="text-muted">
                  {hHasSteady ? bi('稳态 ', 'Steady ') : bi('上行 ', 'Upload ')}
                  <span className="font-semibold text-foreground">
                    {hHasSteady
                      ? formatRatio(ht?.steady_raw_up_bytes ?? 0, ht?.steady_wire_up_bytes ?? 0)
                      : formatRatio(ht?.raw_up_bytes ?? 0, ht?.wire_up_bytes ?? 0)}
                  </span>
                </span>
                <span className="hidden text-border xl:inline">|</span>
                <span
                  className={`hidden xl:inline ${
                    h409 > 0 || hRetrans > 5 ? 'font-medium text-warning' : 'text-muted'
                  }`}
                >
                  {bi('补传', 'Retries')} {h409} · {bi('重传', 'Retrans')} {hRetrans}
                </span>
              </button>
            ) : (
              <div
                aria-hidden="true"
                className="h-7 w-[290px] rounded-full bg-surface-secondary/50"
              />
            )}
          </div>
          {recentAlerts24h > 0 ? (
            <Button
              aria-label={bi(
                `近 24 小时有 ${recentAlerts24h} 条告警`,
                `${recentAlerts24h} alerts in 24h`,
              )}
              size="sm"
              variant="secondary"
              onPress={() => setRoute('/alerts')}
            >
              <Bell className="size-3.5 text-danger" />
              <span className="font-mono text-xs text-danger">{recentAlerts24h}</span>
            </Button>
          ) : null}
          <Button
            aria-label={bi('切换语言 (中文 / English)', 'Switch language (EN / 中文)')}
            size="sm"
            variant="tertiary"
            onPress={toggleLang}
          >
            <Languages className="size-3.5" />
            <span className="font-mono text-xs">{lang === 'zh' ? 'EN' : '中文'}</span>
          </Button>
          <Button
            isIconOnly
            aria-label={
              themeMode === 'system'
                ? bi(
                    `切换明暗主题（当前：跟随浏览器 · ${resolvedTheme === 'dark' ? '暗色' : '亮色'}）`,
                    `Switch theme (System · ${resolvedTheme})`,
                  )
                : themeMode === 'dark'
                  ? bi('切换明暗主题（当前：暗色）', 'Switch theme (Dark)')
                  : bi('切换明暗主题（当前：亮色）', 'Switch theme (Light)')
            }
            size="sm"
            variant="tertiary"
            onPress={cycleTheme}
          >
            {themeMode === 'system' ? (
              <Monitor className="size-4" />
            ) : themeMode === 'dark' ? (
              <Moon className="size-4" />
            ) : (
              <Sun className="size-4" />
            )}
          </Button>
        </div>
      </Navbar.Header>
    </Navbar>
  );

  return (
    <AppLayout
      navbar={navbar}
      navigate={navigate}
      sidebar={
        <>
          <Sidebar>{sidebarContent()}</Sidebar>
          <Sidebar.Mobile>{sidebarContent('mobile-')}</Sidebar.Mobile>
        </>
      }
      sidebarCollapsible="offcanvas"
    >
      <div className="min-h-full pb-10">
        {route === '/' && <OverviewPage />}
        {route === '/nodes' && <NodesPage />}
        {route === '/live' && <LiveInspectorPage />}
        {route === '/policies' && <PoliciesPage />}
        {route === '/alerts' && <AlertsPage />}
      </div>
      <ProfileDialog
        open={profileOpen}
        profile={me}
        onClose={() => setProfileOpen(false)}
        onUpdated={(next: AdminProfile) => {
          qc.setQueryData(['auth-me'], next);
        }}
      />
    </AppLayout>
  );
}
