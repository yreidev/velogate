import { Button, Chip, Input, TextField } from '@heroui/react';
import {
  Columns3,
  Download,
  Filter,
  Maximize2,
  Minimize2,
  Pause,
  Play,
  Radio,
  RotateCcw,
  SlidersHorizontal,
  Trash2,
  WifiOff,
  X,
} from 'lucide-react';
import { Segment } from '../../components/ui';
import type { NodeRecord, NodeStatus } from '../../lib/api';
import { useI18n } from '../../lib/i18n';
import {
  ALL_COLUMNS,
  type ColumnId,
  FIELD_FILTER_LABELS,
  FIELD_FILTER_LABELS_EN,
  type FieldFilters,
  QUICK_PILLS,
  type QuickPillId,
  type SortKey,
} from './types';

interface FilterToolbarProps {
  nodes: NodeRecord[];
  effectiveNodeId: string;
  selectedNodeStatus?: NodeStatus;
  viewMode: 'live' | 'anomalies';
  backfillLimit: number;
  wsConnected: boolean;
  searchQuery: string;
  sortBy: SortKey;
  paused: boolean;
  fullscreen: boolean;
  showColPicker: boolean;
  visibleCols: Record<ColumnId, boolean>;
  activePills: Set<QuickPillId>;
  pillCounts: Record<QuickPillId, number>;
  activeFieldEntries: Array<[keyof FieldFilters, string]>;
  hasAnyFilter: boolean;
  filteredCount: number;
  onViewModeChange: (mode: 'live' | 'anomalies') => void;
  onSelectNode: (nodeId: string) => void;
  onBackfillChange: (limit: number) => void;
  onSearchChange: (value: string) => void;
  onSortChange: (sort: SortKey) => void;
  onToggleColPicker: () => void;
  onToggleColumn: (col: ColumnId, checked: boolean) => void;
  onExport: (format: 'csv' | 'json') => void;
  onTogglePaused: () => void;
  onToggleFullscreen: () => void;
  onClearSamples: () => void;
  onTogglePill: (id: QuickPillId) => void;
  onClearFieldFilter: (key: keyof FieldFilters) => void;
  onResetAllFilters: () => void;
}

export function FilterToolbar({
  nodes,
  effectiveNodeId,
  selectedNodeStatus,
  viewMode,
  backfillLimit,
  wsConnected,
  searchQuery,
  sortBy,
  paused,
  fullscreen,
  showColPicker,
  visibleCols,
  activePills,
  pillCounts,
  activeFieldEntries,
  hasAnyFilter,
  filteredCount,
  onViewModeChange,
  onSelectNode,
  onBackfillChange,
  onSearchChange,
  onSortChange,
  onToggleColPicker,
  onToggleColumn,
  onExport,
  onTogglePaused,
  onToggleFullscreen,
  onClearSamples,
  onTogglePill,
  onClearFieldFilter,
  onResetAllFilters,
}: FilterToolbarProps) {
  const { lang, bi } = useI18n();
  const fieldLabels = lang === 'en' ? FIELD_FILTER_LABELS_EN : FIELD_FILTER_LABELS;
  return (
    <>
      {/* Row 1: Primary Control Bar */}
      <div className="flex flex-wrap items-center justify-between gap-2.5">
        <div className="flex flex-wrap items-center gap-2">
          <Segment
            aria-label={bi('诊断模式', 'Inspector mode')}
            selectedKey={viewMode}
            size="sm"
            onSelectionChange={(k) => onViewModeChange(String(k) as 'live' | 'anomalies')}
          >
            <Segment.Item id="live">{bi('实时请求流', 'Live Stream')}</Segment.Item>
            <Segment.Item id="anomalies">{bi('异常事件', 'Anomalies')}</Segment.Item>
          </Segment>

          <select
            aria-label={bi('选择目标边缘节点', 'Select target edge node')}
            className="h-8 rounded-lg border border-border bg-surface px-2.5 text-base text-foreground sm:text-xs"
            value={effectiveNodeId}
            onChange={(e) => onSelectNode(e.target.value)}
          >
            {nodes.length === 0 ? (
              <option value="">{bi('暂无可用节点', 'No available nodes')}</option>
            ) : (
              nodes.map((n) => (
                <option key={n.id} value={n.id}>
                  {n.name} ({n.status})
                </option>
              ))
            )}
          </select>

          {viewMode === 'live' ? (
            <>
              <select
                aria-label={bi('按需拉取历史条数', 'On-demand replay count')}
                className="h-8 rounded-lg border border-border bg-surface px-2.5 text-base text-foreground sm:text-xs"
                title={bi(
                  '从边缘节点本地 5,000 条环形缓冲按需回放，离开页面自动停止推送不消耗额外流量',
                  'Replays on demand from the edge node local 5,000-entry ring buffer; stops streaming immediately when closed',
                )}
                value={backfillLimit}
                onChange={(e) => onBackfillChange(Number(e.target.value))}
              >
                <option value={50}>{bi('回放最近 50 条', 'Replay 50')}</option>
                <option value={200}>{bi('回放最近 200 条', 'Replay 200')}</option>
                <option value={500}>{bi('回放最近 500 条', 'Replay 500')}</option>
                <option value={2000}>{bi('回放最近 2000 条', 'Replay 2000')}</option>
              </select>

              {selectedNodeStatus === 'offline' ? (
                <Chip color="warning" size="sm" variant="soft">
                  <WifiOff className="size-3" />
                  {bi('节点已离线 · 暂停推流', 'Node Offline · Paused')}
                </Chip>
              ) : (
                <Chip color={wsConnected ? 'success' : 'default'} size="sm" variant="soft">
                  <Radio className="size-3" />
                  {wsConnected
                    ? bi('实时接收中 · 离页自动停推', 'Live · Auto-Stop')
                    : bi('未连接', 'Disconnected')}
                </Chip>
              )}
            </>
          ) : null}
        </div>

        {viewMode === 'live' ? (
          <div className="flex flex-wrap items-center gap-1.5">
            <TextField
              aria-label={bi('搜索请求', 'Search requests')}
              className="w-56"
              value={searchQuery}
              onChange={onSearchChange}
            >
              <Input
                placeholder={bi(
                  '搜索路径 / 模式 / Key / UA / ID',
                  'Search path / mode / key / UA / ID',
                )}
              />
            </TextField>

            <select
              aria-label={bi('排序方式', 'Sort order')}
              className="h-8 rounded-lg border border-border bg-surface px-2.5 text-base text-foreground sm:text-xs"
              value={sortBy}
              onChange={(e) => onSortChange(e.target.value as SortKey)}
            >
              <option value="newest">{bi('最新优先', 'Newest')}</option>
              <option value="slowest">{bi('耗时最慢', 'Slowest')}</option>
              <option value="largest">{bi('请求体积最大', 'Largest Request')}</option>
              <option value="ratio">{bi('压缩比最高', 'Highest Ratio')}</option>
            </select>

            <Button size="sm" variant="secondary" onPress={onToggleColPicker}>
              <Columns3 className="size-3.5" />
              {bi('列', 'Cols')}
            </Button>

            <Button
              isDisabled={filteredCount === 0}
              size="sm"
              variant="secondary"
              onPress={() => onExport('csv')}
            >
              <Download className="size-3.5" />
              CSV
            </Button>

            <Button
              isDisabled={filteredCount === 0}
              size="sm"
              variant="secondary"
              onPress={() => onExport('json')}
            >
              JSON
            </Button>

            <Button size="sm" variant={paused ? 'primary' : 'secondary'} onPress={onTogglePaused}>
              {paused ? <Play className="size-3.5" /> : <Pause className="size-3.5" />}
              {paused ? bi('继续', 'Resume') : bi('暂停', 'Pause')}
            </Button>

            <Button
              isIconOnly
              aria-label={
                fullscreen ? bi('退出全屏', 'Exit fullscreen') : bi('全屏表格', 'Fullscreen table')
              }
              size="sm"
              variant="secondary"
              onPress={onToggleFullscreen}
            >
              {fullscreen ? <Minimize2 className="size-3.5" /> : <Maximize2 className="size-3.5" />}
            </Button>

            <Button
              isIconOnly
              aria-label={bi('清空列表', 'Clear list')}
              size="sm"
              variant="tertiary"
              onPress={onClearSamples}
            >
              <Trash2 className="size-3.5" />
            </Button>
          </div>
        ) : null}
      </div>

      {/* Row 2: CCHP-Style Quick Filter Pills & Column Picker */}
      {viewMode === 'live' ? (
        <div className="space-y-2">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="inline-flex items-center gap-1 pr-1 text-xs text-muted">
              <SlidersHorizontal className="size-3.5" />
              {bi('快捷筛选:', 'Quick Filters:')}
            </span>
            {QUICK_PILLS.map((pill) => {
              const active = activePills.has(pill.id);
              const count = pillCounts[pill.id];
              return (
                <button
                  key={pill.id}
                  className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 text-xs transition-colors ${
                    active
                      ? 'border-accent bg-accent/15 font-medium text-accent'
                      : 'border-border/80 bg-surface text-muted hover:bg-surface-secondary hover:text-foreground'
                  }`}
                  type="button"
                  onClick={() => onTogglePill(pill.id)}
                >
                  <span>{lang === 'en' ? pill.labelEn : pill.label}</span>
                  <span
                    className={`rounded-full px-1.5 py-0.2 font-mono text-[10px] tabular-nums ${
                      active ? 'bg-accent/20 text-accent' : 'bg-surface-secondary text-muted'
                    }`}
                  >
                    {count}
                  </span>
                </button>
              );
            })}
            {hasAnyFilter ? (
              <Button size="sm" variant="ghost" onPress={onResetAllFilters}>
                <RotateCcw className="size-3" />
                {bi('重置筛选', 'Reset Filters')}
              </Button>
            ) : null}
          </div>

          {activeFieldEntries.length > 0 ? (
            <div className="flex flex-wrap items-center gap-1.5 text-xs">
              <span className="inline-flex items-center gap-1 text-muted">
                <Filter className="size-3" />
                {bi('字段精筛:', 'Field Filters:')}
              </span>
              {activeFieldEntries.map(([k, v]) => (
                <span
                  key={k}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-accent/12 px-2 py-0.5 font-mono text-[11px] text-accent"
                >
                  {fieldLabels[k]}: {v}
                  <button
                    aria-label={bi(`移除 ${k} 筛选`, `Remove ${k} filter`)}
                    className="hover:text-foreground"
                    type="button"
                    onClick={() => onClearFieldFilter(k)}
                  >
                    <X className="size-3" />
                  </button>
                </span>
              ))}
            </div>
          ) : null}

          {showColPicker ? (
            <div className="flex flex-wrap items-center gap-2 rounded-xl border border-border bg-surface-secondary/40 px-3 py-2 text-xs">
              <span className="text-muted">{bi('显示列:', 'Columns:')}</span>
              {ALL_COLUMNS.map((col) => (
                <label
                  key={col.id}
                  className="inline-flex cursor-pointer items-center gap-1.5 text-foreground"
                >
                  <input
                    checked={visibleCols[col.id]}
                    className="accent-accent"
                    type="checkbox"
                    onChange={(e) => onToggleColumn(col.id, e.target.checked)}
                  />
                  {lang === 'en' ? col.labelEn : col.label}
                </label>
              ))}
            </div>
          ) : null}
        </div>
      ) : null}
    </>
  );
}
