import { Button } from '@heroui/react';
import { Menu, PanelLeft, X } from 'lucide-react';
import {
  type AnchorHTMLAttributes,
  type HTMLAttributes,
  type ReactNode,
  createContext,
  useContext,
  useEffect,
  useState,
} from 'react';
import { twMerge } from 'tailwind-merge';
import { useI18n } from '../../lib/i18n';

interface LayoutContextValue {
  desktopOpen: boolean;
  mobileOpen: boolean;
  toggleDesktop: () => void;
  setMobileOpen: (open: boolean) => void;
  navigate?: (href: string) => void;
}

const LayoutContext = createContext<LayoutContextValue>({
  desktopOpen: true,
  mobileOpen: false,
  toggleDesktop: () => {},
  setMobileOpen: () => {},
});

interface AppLayoutProps {
  navbar?: ReactNode;
  sidebar?: ReactNode;
  navigate?: (href: string) => void;
  sidebarCollapsible?: 'offcanvas' | 'none';
  children: ReactNode;
}

function AppLayoutRoot({ navbar, sidebar, navigate, children }: AppLayoutProps) {
  const [desktopOpen, setDesktopOpen] = useState(true);
  const [mobileOpen, setMobileOpen] = useState(false);

  useEffect(() => {
    if (!mobileOpen) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setMobileOpen(false);
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [mobileOpen]);

  return (
    <LayoutContext.Provider
      value={{
        desktopOpen,
        mobileOpen,
        toggleDesktop: () => setDesktopOpen((v) => !v),
        setMobileOpen,
        navigate,
      }}
    >
      <div className="flex min-h-screen w-full bg-background text-foreground">
        {sidebar}
        <div className="flex min-w-0 flex-1 flex-col">
          {navbar}
          <main className="flex-1 overflow-x-clip">{children}</main>
        </div>
      </div>
    </LayoutContext.Provider>
  );
}

function AppLayoutMenuToggle() {
  const { mobileOpen, setMobileOpen } = useContext(LayoutContext);
  const { bi } = useI18n();
  return (
    <Button
      isIconOnly
      aria-label={
        mobileOpen
          ? bi('关闭导航菜单', 'Close navigation menu')
          : bi('打开导航菜单', 'Open navigation menu')
      }
      className="lg:hidden"
      size="sm"
      variant="ghost"
      onPress={() => setMobileOpen(!mobileOpen)}
    >
      {mobileOpen ? <X className="size-4" /> : <Menu className="size-4" />}
    </Button>
  );
}

export const AppLayout = Object.assign(AppLayoutRoot, {
  MenuToggle: AppLayoutMenuToggle,
});

interface NavbarProps extends HTMLAttributes<HTMLElement> {
  maxWidth?: 'full' | 'xl';
  children: ReactNode;
}

function NavbarRoot({ maxWidth = 'full', className, children, ...rest }: NavbarProps) {
  return (
    <header
      className={twMerge(
        'sticky top-0 z-30 border-b border-border/80 bg-surface/85 backdrop-blur-md',
        className,
      )}
      {...rest}
    >
      <div
        className={twMerge(
          'mx-auto flex h-14 items-center px-4',
          maxWidth === 'xl' ? 'max-w-7xl' : 'w-full',
        )}
      >
        {children}
      </div>
    </header>
  );
}

function NavbarHeader({ className, children, ...rest }: HTMLAttributes<HTMLDivElement>) {
  return (
    <div className={twMerge('flex w-full items-center gap-2', className)} {...rest}>
      {children}
    </div>
  );
}

function NavbarSpacer() {
  return <div className="flex-1" />;
}

export const Navbar = Object.assign(NavbarRoot, {
  Header: NavbarHeader,
  Spacer: NavbarSpacer,
});

function SidebarRoot({
  className,
  children,
}: {
  className?: string;
  children: ReactNode;
}) {
  const { desktopOpen } = useContext(LayoutContext);
  return (
    <aside
      className={twMerge(
        'sticky top-0 hidden h-screen shrink-0 flex-col border-r border-border/80 bg-surface transition-[width,opacity] duration-200 lg:flex',
        desktopOpen ? 'w-60 opacity-100' : 'w-0 overflow-hidden border-r-0 opacity-0',
        className,
      )}
    >
      <div className="flex h-full w-60 flex-col">{children}</div>
    </aside>
  );
}

function SidebarMobile({ children }: { children: ReactNode }) {
  const { mobileOpen, setMobileOpen } = useContext(LayoutContext);
  if (!mobileOpen) return null;

  return (
    <dialog
      aria-modal="true"
      className="fixed inset-0 z-50 m-0 flex h-full max-h-none w-full max-w-none border-0 bg-transparent p-0 lg:hidden"
      open
    >
      <button
        aria-label="Close navigation drawer"
        className="fixed inset-0 cursor-default bg-black/50 backdrop-blur-[1px]"
        type="button"
        onClick={() => setMobileOpen(false)}
      />
      <aside className="relative z-10 flex h-full w-64 max-w-[82vw] flex-col border-r border-border bg-surface shadow-2xl">
        {children}
      </aside>
    </dialog>
  );
}

function SidebarTrigger() {
  const { desktopOpen, toggleDesktop } = useContext(LayoutContext);
  const { bi } = useI18n();
  return (
    <Button
      isIconOnly
      aria-label={
        desktopOpen ? bi('收起侧边栏', 'Collapse sidebar') : bi('展开侧边栏', 'Expand sidebar')
      }
      className="hidden lg:inline-flex"
      size="sm"
      variant="ghost"
      onPress={toggleDesktop}
    >
      <PanelLeft className="size-4" />
    </Button>
  );
}

function SidebarHeader({
  className,
  children,
}: {
  className?: string;
  children: ReactNode;
}) {
  return (
    <div className={twMerge('border-b border-border/60 px-3 py-3', className)}>{children}</div>
  );
}

function SidebarContent({
  className,
  children,
}: {
  className?: string;
  children: ReactNode;
}) {
  return <div className={twMerge('flex-1 overflow-y-auto px-2.5 py-3', className)}>{children}</div>;
}

function SidebarGroup({
  className,
  children,
}: {
  className?: string;
  children: ReactNode;
}) {
  return <div className={twMerge('space-y-1', className)}>{children}</div>;
}

function SidebarMenu({ className, children, ...rest }: HTMLAttributes<HTMLElement>) {
  return (
    <nav className={twMerge('flex flex-col gap-1', className)} {...rest}>
      {children}
    </nav>
  );
}

interface SidebarMenuItemProps extends Omit<AnchorHTMLAttributes<HTMLAnchorElement>, 'onClick'> {
  href: string;
  isCurrent?: boolean;
  textValue?: string;
  onPress?: () => void;
  children: ReactNode;
}

function SidebarMenuItem({
  href,
  isCurrent = false,
  textValue: _textValue,
  onPress,
  className,
  children,
  ...rest
}: SidebarMenuItemProps) {
  const { navigate, setMobileOpen } = useContext(LayoutContext);
  return (
    <a
      aria-current={isCurrent ? 'page' : undefined}
      className={twMerge(
        'group flex items-center gap-2.5 rounded-xl px-2.5 py-2 text-sm font-medium transition-colors',
        isCurrent
          ? 'bg-accent/12 text-accent'
          : 'text-muted hover:bg-surface-secondary/70 hover:text-foreground',
        className,
      )}
      href={href}
      onClick={(e) => {
        e.preventDefault();
        if (onPress) {
          onPress();
        } else {
          navigate?.(href);
        }
        setMobileOpen(false);
      }}
      {...rest}
    >
      {children}
    </a>
  );
}

function SidebarMenuIcon({ children }: { children: ReactNode }) {
  return <span className="flex shrink-0 items-center justify-center">{children}</span>;
}

function SidebarMenuLabel({ children }: { children: ReactNode }) {
  return <span className="min-w-0 flex-1 truncate">{children}</span>;
}

function SidebarMenuChip({ children }: { children: ReactNode }) {
  return <span className="shrink-0">{children}</span>;
}

function SidebarFooter({
  className,
  children,
}: {
  className?: string;
  children: ReactNode;
}) {
  return (
    <div className={twMerge('border-t border-border/60 px-3 py-2.5', className)}>{children}</div>
  );
}

export const Sidebar = Object.assign(SidebarRoot, {
  Mobile: SidebarMobile,
  Trigger: SidebarTrigger,
  Header: SidebarHeader,
  Content: SidebarContent,
  Group: SidebarGroup,
  Menu: SidebarMenu,
  MenuItem: SidebarMenuItem,
  MenuIcon: SidebarMenuIcon,
  MenuLabel: SidebarMenuLabel,
  MenuChip: SidebarMenuChip,
  Footer: SidebarFooter,
});
