import { Card, Chip } from '@heroui/react';
import { Inbox, Minus, TrendingDown, TrendingUp } from 'lucide-react';
import {
  createContext,
  useContext,
  type HTMLAttributes,
  type ReactNode,
} from 'react';
import { twMerge } from 'tailwind-merge';

/* -------------------------------------------------------------------------- */
/*                                    KPI                                     */
/* -------------------------------------------------------------------------- */

function KpiRoot({
  className,
  children,
}: {
  className?: string;
  children: ReactNode;
}) {
  return (
    <Card className={twMerge('flex flex-col justify-between gap-2', className)}>
      {children}
    </Card>
  );
}

function KpiHeader({
  className,
  children,
}: {
  className?: string;
  children: ReactNode;
}) {
  return (
    <Card.Header className={twMerge('pb-0', className)}>{children}</Card.Header>
  );
}

function KpiTitle({
  className,
  children,
}: {
  className?: string;
  children: ReactNode;
}) {
  return (
    <Card.Title className={twMerge('text-xs font-medium text-muted', className)}>
      {children}
    </Card.Title>
  );
}

function KpiContent({
  className,
  children,
}: {
  className?: string;
  children: ReactNode;
}) {
  return (
    <Card.Content className={twMerge('flex py-1', className)}>
      {children}
    </Card.Content>
  );
}

function KpiFooter({
  className,
  children,
}: {
  className?: string;
  children: ReactNode;
}) {
  return (
    <Card.Footer className={twMerge('pt-0', className)}>{children}</Card.Footer>
  );
}

export const KPI = Object.assign(KpiRoot, {
  Header: KpiHeader,
  Title: KpiTitle,
  Content: KpiContent,
  Footer: KpiFooter,
});

/* -------------------------------------------------------------------------- */
/*                                 TrendChip                                  */
/* -------------------------------------------------------------------------- */

export function TrendChip({
  trend = 'neutral',
  className,
  children,
}: {
  trend?: 'up' | 'down' | 'neutral';
  className?: string;
  children: ReactNode;
}) {
  const color =
    trend === 'up' ? 'success' : trend === 'down' ? 'danger' : 'default';
  const Icon =
    trend === 'up' ? TrendingUp : trend === 'down' ? TrendingDown : Minus;

  return (
    <Chip className={className} color={color} size="sm" variant="soft">
      <span className="inline-flex items-center gap-1">
        <Icon className="size-3" />
        {children}
      </span>
    </Chip>
  );
}

/* -------------------------------------------------------------------------- */
/*                                  Segment                                   */
/* -------------------------------------------------------------------------- */

interface SegmentContextValue {
  selectedKey: string;
  size: 'sm' | 'md';
  onSelect: (key: string) => void;
}

const SegmentContext = createContext<SegmentContextValue>({
  selectedKey: '',
  size: 'sm',
  onSelect: () => {},
});

interface SegmentProps extends HTMLAttributes<HTMLDivElement> {
  selectedKey: string;
  size?: 'sm' | 'md';
  onSelectionChange?: (key: string) => void;
  children: ReactNode;
}

function SegmentRoot({
  selectedKey,
  size = 'sm',
  onSelectionChange,
  className,
  children,
  ...rest
}: SegmentProps) {
  return (
    <SegmentContext.Provider
      value={{
        selectedKey,
        size,
        onSelect: (k) => onSelectionChange?.(k),
      }}
    >
      <div
        className={twMerge(
          'inline-flex items-center rounded-xl border border-border/70 bg-surface-secondary/70 p-0.5',
          className,
        )}
        role="tablist"
        {...rest}
      >
        {children}
      </div>
    </SegmentContext.Provider>
  );
}

function SegmentItem({
  id,
  className,
  children,
}: {
  id: string;
  className?: string;
  children: ReactNode;
}) {
  const { selectedKey, size, onSelect } = useContext(SegmentContext);
  const selected = selectedKey === id;

  return (
    <button
      aria-selected={selected}
      className={twMerge(
        'rounded-lg font-medium whitespace-nowrap transition-all focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-accent/50',
        size === 'sm' ? 'px-2.5 py-1 text-xs' : 'px-3 py-1.5 text-sm',
        selected
          ? 'bg-surface text-foreground shadow-xs'
          : 'text-muted hover:text-foreground',
        className,
      )}
      role="tab"
      type="button"
      onClick={() => onSelect(id)}
    >
      {children}
    </button>
  );
}

export const Segment = Object.assign(SegmentRoot, {
  Item: SegmentItem,
});

/* -------------------------------------------------------------------------- */
/*                                 EmptyState                                 */
/* -------------------------------------------------------------------------- */

function EmptyStateRoot({
  className,
  children,
}: {
  className?: string;
  children: ReactNode;
}) {
  return (
    <div
      className={twMerge(
        'flex flex-col items-center justify-center px-4 text-center',
        className,
      )}
    >
      <div className="mb-3 flex size-10 items-center justify-center rounded-2xl border border-border/80 bg-surface-secondary/60 text-muted">
        <Inbox className="size-5" />
      </div>
      {children}
    </div>
  );
}

function EmptyStateTitle({
  className,
  children,
}: {
  className?: string;
  children: ReactNode;
}) {
  return (
    <div className={twMerge('text-sm font-semibold text-foreground', className)}>
      {children}
    </div>
  );
}

function EmptyStateDescription({
  className,
  children,
}: {
  className?: string;
  children: ReactNode;
}) {
  return (
    <p className={twMerge('mt-1 max-w-md text-xs text-muted', className)}>
      {children}
    </p>
  );
}

export const EmptyState = Object.assign(EmptyStateRoot, {
  Title: EmptyStateTitle,
  Description: EmptyStateDescription,
});

/* -------------------------------------------------------------------------- */
/*                                  Timeline                                  */
/* -------------------------------------------------------------------------- */

function TimelineRoot({
  density = 'default',
  className,
  children,
}: {
  density?: 'compact' | 'default';
  className?: string;
  children: ReactNode;
}) {
  return (
    <ol
      className={twMerge(
        'relative flex flex-col',
        density === 'compact' ? 'gap-1' : 'gap-2.5',
        className,
      )}
    >
      {children}
    </ol>
  );
}

function TimelineItem({
  status = 'default',
  className,
  children,
}: {
  status?: 'current' | 'default' | 'success' | 'warning';
  className?: string;
  children: ReactNode;
}) {
  const dotColor =
    status === 'current'
      ? 'bg-accent ring-4 ring-accent/20'
      : status === 'success'
        ? 'bg-success'
        : status === 'warning'
          ? 'bg-warning'
          : 'bg-muted/50';

  return (
    <li className={twMerge('group relative flex gap-3 pl-5', className)}>
      <span
        aria-hidden="true"
        className="absolute top-3 bottom-0 left-[5px] w-px bg-border/80 group-last:hidden"
      />
      <span
        aria-hidden="true"
        className={twMerge(
          'absolute top-1.5 left-0.5 size-2 rounded-full',
          dotColor,
        )}
      />
      <div className="min-w-0 flex-1">{children}</div>
    </li>
  );
}

function TimelineContent({
  className,
  children,
}: {
  className?: string;
  children: ReactNode;
}) {
  return <div className={twMerge('min-w-0', className)}>{children}</div>;
}

export const Timeline = Object.assign(TimelineRoot, {
  Item: TimelineItem,
  Content: TimelineContent,
});
