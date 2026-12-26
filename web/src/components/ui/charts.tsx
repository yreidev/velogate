import type { ReactNode } from 'react';
import {
  Area,
  AreaChart as RechartsAreaChart,
  Bar,
  BarChart as RechartsBarChart,
  CartesianGrid,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from 'recharts';
import { twMerge } from 'tailwind-merge';

interface TooltipEntry {
  name?: string | number;
  value?: string | number;
  color?: string;
  dataKey?: string | number;
}

interface ChartTooltipContentProps {
  active?: boolean;
  label?: string | number;
  payload?: TooltipEntry[];
}

export function ChartTooltipContent({
  active,
  label,
  payload,
}: ChartTooltipContentProps) {
  if (!active || !payload || payload.length === 0) return null;

  return (
    <div className="min-w-[160px] rounded-xl border border-border bg-surface/95 px-3 py-2 text-xs shadow-lg backdrop-blur-md">
      {label !== undefined && label !== '' ? (
        <div className="mb-1.5 border-b border-border/60 pb-1 font-medium text-foreground">
          {String(label)}
        </div>
      ) : null}
      <div className="space-y-1 tabular-nums">
        {payload.map((entry, idx) => (
          <div
            key={`${String(entry.dataKey ?? idx)}-${idx}`}
            className="flex items-center justify-between gap-4"
          >
            <span className="inline-flex items-center gap-1.5 text-muted">
              <span
                className="size-2 shrink-0 rounded-full"
                style={{ backgroundColor: entry.color ?? 'var(--chart-1)' }}
              />
              <span className="truncate">{String(entry.name ?? '')}</span>
            </span>
            <span className="font-mono font-medium text-foreground">
              {typeof entry.value === 'number'
                ? entry.value.toLocaleString(undefined, {
                    maximumFractionDigits: 2,
                  })
                : String(entry.value ?? '')}
            </span>
          </div>
        ))}
      </div>
    </div>
  );
}

const CHART_WRAPPER_CLASS =
  'w-full [&_.recharts-cartesian-axis-tick_text]:fill-muted [&_.recharts-cartesian-axis-tick_text]:text-[11px] [&_.recharts-cartesian-grid_line]:stroke-border/60 [&_.recharts-tooltip-cursor]:stroke-border';

function AreaChartRoot<T extends object>({
  data,
  height = 260,
  className,
  children,
}: {
  data: T[];
  height?: number;
  className?: string;
  children: ReactNode;
}) {
  return (
    <div className={twMerge(CHART_WRAPPER_CLASS, className)} style={{ height }}>
      <ResponsiveContainer height="100%" width="100%">
        <RechartsAreaChart
          data={data}
          margin={{ top: 8, right: 8, left: 0, bottom: 0 }}
        >
          {children}
        </RechartsAreaChart>
      </ResponsiveContainer>
    </div>
  );
}

export const AreaChart = Object.assign(AreaChartRoot, {
  Grid: CartesianGrid,
  XAxis,
  YAxis,
  Area,
  Tooltip,
  TooltipContent: ChartTooltipContent,
});

function BarChartRoot<T extends object>({
  data,
  height = 260,
  className,
  children,
}: {
  data: T[];
  height?: number;
  className?: string;
  children: ReactNode;
}) {
  return (
    <div className={twMerge(CHART_WRAPPER_CLASS, className)} style={{ height }}>
      <ResponsiveContainer height="100%" width="100%">
        <RechartsBarChart
          data={data}
          margin={{ top: 8, right: 8, left: 0, bottom: 0 }}
        >
          {children}
        </RechartsBarChart>
      </ResponsiveContainer>
    </div>
  );
}

export const BarChart = Object.assign(BarChartRoot, {
  Grid: CartesianGrid,
  XAxis,
  YAxis,
  Bar,
  Tooltip,
  TooltipContent: ChartTooltipContent,
});
