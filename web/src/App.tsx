import { Button, Chip } from '@heroui/react';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import {
  Activity,
  BarChart3,
  LogOut,
  Moon,
  Server,
  ShieldCheck,
  Sun,
  Zap,
} from 'lucide-react';
import { useCallback, useEffect, useState } from 'react';
import { LoginView } from './components/LoginView';
import { api } from './lib/api';
import { LiveInspectorPage } from './pages/LiveInspectorPage';
import { NodesPage } from './pages/NodesPage';
import { OverviewPage } from './pages/OverviewPage';
import { PoliciesPage } from './pages/PoliciesPage';
import { AppLayout, Navbar, Sidebar } from './ui-pro';

type PageId = '/' | '/nodes' | '/live' | '/policies';

const NAV_ITEMS: Array<{
  href: PageId;
  label: string;
  subtitle: string;
  icon: typeof BarChart3;
}> = [
  {
    href: '/',
    label: '省流账单总览',
    subtitle: 'Overview & Real Billing',
    icon: BarChart3,
  },
  {
    href: '/nodes',
    label: '节点管理',
    subtitle: 'Nodes & Onboarding',
    icon: Server,
  },
  {
    href: '/live',
    label: '实时诊断',
    subtitle: 'Live TCP_INFO Inspector',
    icon: Activity,
  },
  {
    href: '/policies',
    label: '策略与熔断',
    subtitle: 'Policies & Kill-Switch',
    icon: ShieldCheck,
  },
];

export default function App() {
  const qc = useQueryClient();
  const [route, setRoute] = useState<PageId>('/');
  const [dark, setDark] = useState(true);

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

  const navigate = useCallback((href: string) => {
    const valid: PageId[] = ['/', '/nodes', '/live', '/policies'];
    if (valid.includes(href as PageId)) {
      setRoute(href as PageId);
    }
  }, []);

  if (authLoading) {
    return (
      <div className="flex min-h-screen items-center justify-center bg-background text-sm text-muted">
        正在连接 VeloGate Panel…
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

  const activeNav = NAV_ITEMS.find((i) => i.href === route) ?? NAV_ITEMS[0];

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
              AI 省流传输控制台
            </span>
          </div>
        </div>
      </Sidebar.Header>

      <Sidebar.Content>
        <Sidebar.Group>
          <Sidebar.Menu aria-label="VeloGate 主导航">
            {NAV_ITEMS.map((item) => {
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
                        按需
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
            aria-label="退出登录"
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

  const navbar = (
    <Navbar maxWidth="full">
      <Navbar.Header>
        <AppLayout.MenuToggle />
        <Sidebar.Trigger />
        <div className="flex items-baseline gap-2.5">
          <h1 className="truncate text-lg font-semibold text-foreground">
            {activeNav.label}
          </h1>
          <span className="hidden text-xs text-muted sm:inline">
            {activeNav.subtitle}
          </span>
        </div>
        <Navbar.Spacer />
        <div className="flex items-center gap-2">
          <Button
            isIconOnly
            aria-label="切换明暗主题"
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
