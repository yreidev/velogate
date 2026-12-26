import { Button, Chip } from '@heroui/react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import {
  Activity,
  BarChart3,
  Languages,
  LogOut,
  Moon,
  Server,
  ShieldCheck,
  Sun,
  Zap,
} from 'lucide-react';
import { useCallback, useEffect, useState } from 'react';
import { LoginView } from './components/LoginView';
import { AppLayout, Navbar, Sidebar } from './components/ui';
import { api, formatBytes, formatRatio } from './lib/api';
import { useI18n } from './lib/i18n';
import { LiveInspectorPage } from './pages/LiveInspectorPage';
import { NodesPage } from './pages/NodesPage';
import { OverviewPage } from './pages/OverviewPage';
import { PoliciesPage } from './pages/PoliciesPage';

type PageId = '/' | '/nodes' | '/live' | '/policies';

export default function App() {
  const qc = useQueryClient();
  const { lang, toggleLang, bi } = useI18n();
  const [route, setRoute] = useState<PageId>('/');
  const [dark, setDark] = useState(true);

  const navItems: Array<{
    href: PageId;
    label: string;
    subtitle: string;
    icon: typeof BarChart3;
  }> = [
    {
      href: '/',
      label: bi('省流账单总览', 'Billing Overview'),
      subtitle: bi('Overview & Real Billing', '4-Leg Traffic & Real NIC Telemetry'),
      icon: BarChart3,
    },
    {
      href: '/nodes',
      label: bi('节点管理', 'Nodes'),
      subtitle: bi('Nodes & Onboarding', 'Fleet Watermarks & Onboarding'),
      icon: Server,
    },
    {
      href: '/live',
      label: bi('实时诊断', 'Live Inspector'),
      subtitle: bi('Live TCP_INFO Inspector', 'On-Demand Request & QUIC/TCP Waterfall'),
      icon: Activity,
    },
    {
      href: '/policies',
      label: bi('策略与熔断', 'Policies & Kill-Switch'),
      subtitle: bi('Policies & Kill-Switch', 'Hot-Reload Config & Key Overrides'),
      icon: ShieldCheck,
    },
  ];

  useEffect(() => {
    const html = document.documentElement;
    if (dark) {
      html.classList.add('dark');
      html.setAttribute('data-theme', 'dark');
    } else {
      html.classList.remove('dark');
      html.setAttribute('data-theme', 'light');
    }
  }, [dark]);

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

  const navigate = useCallback((href: string) => {
    const valid: PageId[] = ['/', '/nodes', '/live', '/policies'];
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
              {bi('AI 省流传输控制台', 'AI Bandwidth Control Plane')}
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
                        {bi('按需', 'Live')}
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
        <div className="flex items-center justify-between gap-2 px-2 py-1 text-xs text-muted">
          <span className="truncate font-mono" data-sidebar="label">
            {me.username}
          </span>
          <Button
            isIconOnly
            aria-label={bi('退出登录', 'Sign out')}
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
          {healthOverview ? (
            <button
              className="hidden items-center gap-2.5 rounded-full border border-border/80 bg-surface-secondary/60 px-3 py-1 text-xs tabular-nums transition-colors hover:bg-surface-secondary md:flex"
              title={bi('点击前往实时诊断', 'Open Live Inspector')}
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
                {hHasSteady ? bi('稳态 ', 'Steady ') : bi('去程 ', 'Up ')}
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
                409 {h409} · {bi('重传', 'Retrans')} {hRetrans}
              </span>
            </button>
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
            aria-label={bi('切换明暗主题', 'Toggle dark/light theme')}
            size="sm"
            variant="tertiary"
            onPress={() => setDark((d) => !d)}
          >
            {dark ? <Sun className="size-4" /> : <Moon className="size-4" />}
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
      </div>
    </AppLayout>
  );
}
