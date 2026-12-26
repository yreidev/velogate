import { useQuery } from '@tanstack/react-query';
import { useEffect, useMemo, useRef, useState } from 'react';
import { api, liveWsUrl, type LiveTraceSample } from '../lib/api';
import { FilterToolbar } from './live-inspector/FilterToolbar';
import { TraceDrawer } from './live-inspector/TraceDrawer';
import { AnomaliesTable, LiveTraceTable } from './live-inspector/TraceTable';
import {
  QUICK_PILLS,
  exportTracesFile,
  type ColumnId,
  type DrawerTab,
  type FieldFilters,
  type QuickPillId,
  type SortKey,
} from './live-inspector/types';

export function LiveInspectorPage() {
  const { data: nodesData } = useQuery({
    queryKey: ['nodes'],
    queryFn: api.nodes,
    refetchInterval: 15_000,
  });
  const nodes = nodesData?.nodes ?? [];

  const [selectedNodeId, setSelectedNodeId] = useState<string>('');
  const [viewMode, setViewMode] = useState<'live' | 'anomalies'>('live');
  const [backfillLimit, setBackfillLimit] = useState<number>(50);
  const [sortBy, setSortBy] = useState<SortKey>('newest');
  const [paused, setPaused] = useState(false);
  const [fullscreen, setFullscreen] = useState(false);
  const [showColPicker, setShowColPicker] = useState(false);
  const [visibleCols, setVisibleCols] = useState<Record<ColumnId, boolean>>({
    time: true,
    status: true,
    path: true,
    client: true,
    up: true,
    down: true,
    perf: true,
    transport: true,
  });

  const [searchQuery, setSearchQuery] = useState('');
  const [activePills, setActivePills] = useState<Set<QuickPillId>>(new Set());
  const [fieldFilters, setFieldFilters] = useState<FieldFilters>({});
  const [wsConnected, setWsConnected] = useState(false);
  const [samples, setSamples] = useState<LiveTraceSample[]>([]);
  const [drawerSample, setDrawerSample] = useState<LiveTraceSample | null>(null);
  const [drawerTab, setDrawerTab] = useState<DrawerTab>('overview');
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  const pausedRef = useRef(paused);
  pausedRef.current = paused;
  const maxStoredRef = useRef(Math.max(backfillLimit, 200));
  maxStoredRef.current = Math.max(backfillLimit, 200);

  const effectiveNodeId = selectedNodeId || nodes[0]?.id || '';

  const { data: anomaliesData } = useQuery({
    queryKey: ['anomalies', effectiveNodeId],
    queryFn: () => api.anomalies(effectiveNodeId || undefined),
    enabled: viewMode === 'anomalies',
    refetchInterval: 10_000,
  });

  // Zero-leak on-demand subscription: connect ONLY while Live Inspector is open;
  // changing `backfillLimit` reconnects and pulls 50 / 200 / 500 / 2000 samples from Edge ring buffer.
  useEffect(() => {
    if (viewMode !== 'live' || !effectiveNodeId) {
      setWsConnected(false);
      return;
    }
    const ws = new WebSocket(liveWsUrl(effectiveNodeId, backfillLimit));
    ws.onopen = () => setWsConnected(true);
    ws.onclose = () => setWsConnected(false);
    ws.onerror = () => setWsConnected(false);
    ws.onmessage = (ev) => {
      if (pausedRef.current) return;
      try {
        const sample = JSON.parse(ev.data) as LiveTraceSample;
        setSamples((prev) => {
          const cap = maxStoredRef.current;
          const next = [sample, ...prev.filter((x) => x.req_id !== sample.req_id)];
          return next.slice(0, cap);
        });
      } catch {
        // ignore malformed frame
      }
    };
    return () => {
      ws.close();
      setWsConnected(false);
    };
  }, [effectiveNodeId, viewMode, backfillLimit]);

  // Close slide-over drawer or exit fullscreen on Escape
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        if (drawerSample) {
          setDrawerSample(null);
        } else if (fullscreen) {
          setFullscreen(false);
        }
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [drawerSample, fullscreen]);

  const togglePill = (id: QuickPillId) => {
    setActivePills((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const applyFieldFilter = (key: keyof FieldFilters, value: string) => {
    setFieldFilters((prev) => ({ ...prev, [key]: value }));
    setDrawerSample(null);
  };

  const clearFieldFilter = (key: keyof FieldFilters) => {
    setFieldFilters((prev) => {
      const next = { ...prev };
      delete next[key];
      return next;
    });
  };

  const resetAllFilters = () => {
    setSearchQuery('');
    setActivePills(new Set());
    setFieldFilters({});
  };

  const pillCounts = useMemo(() => {
    const counts: Record<QuickPillId, number> = {
      failed: 0,
      retry409: 0,
      slow: 0,
      delta: 0,
      cdc: 0,
      blob: 0,
      transcode: 0,
      retrans: 0,
    };
    for (const s of samples) {
      for (const p of QUICK_PILLS) {
        if (p.match(s)) counts[p.id] += 1;
      }
    }
    return counts;
  }, [samples]);

  const filtered = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    const list = samples.filter((s) => {
      for (const pid of activePills) {
        const pill = QUICK_PILLS.find((p) => p.id === pid);
        if (pill && !pill.match(s)) return false;
      }
      if (fieldFilters.path && s.path !== fieldFilters.path) return false;
      if (fieldFilters.mode && s.mode !== fieldFilters.mode) return false;
      if (
        fieldFilters.return_encoding &&
        s.return_encoding !== fieldFilters.return_encoding
      ) {
        return false;
      }
      if (fieldFilters.key_fp && s.key_fp !== fieldFilters.key_fp) return false;
      if (fieldFilters.ua && s.ua !== fieldFilters.ua) return false;
      if (
        fieldFilters.transport &&
        (s.conn_card.transport || 'tcp') !== fieldFilters.transport
      ) {
        return false;
      }
      if (
        q &&
        !s.path.toLowerCase().includes(q) &&
        !s.mode.toLowerCase().includes(q) &&
        !s.return_encoding.toLowerCase().includes(q) &&
        !s.key_fp.toLowerCase().includes(q) &&
        !s.ua.toLowerCase().includes(q) &&
        !s.req_id.toLowerCase().includes(q)
      ) {
        return false;
      }
      return true;
    });

    const sorted = [...list];
    sorted.sort((a, b) => {
      switch (sortBy) {
        case 'slowest':
          return b.timings.total_ms - a.timings.total_ms;
        case 'largest':
          return b.raw_up_bytes - a.raw_up_bytes;
        case 'ratio': {
          const ra = a.wire_up_bytes > 0 ? a.raw_up_bytes / a.wire_up_bytes : 0;
          const rb = b.wire_up_bytes > 0 ? b.raw_up_bytes / b.wire_up_bytes : 0;
          return rb - ra;
        }
        default:
          return b.ts_ms - a.ts_ms;
      }
    });
    return sorted;
  }, [samples, activePills, fieldFilters, searchQuery, sortBy]);

  const copyValue = (key: string, text: string) => {
    navigator.clipboard.writeText(text);
    setCopiedKey(key);
    setTimeout(() => setCopiedKey(null), 1500);
  };

  const activeFieldEntries = Object.entries(fieldFilters).filter(
    ([, v]) => Boolean(v),
  ) as Array<[keyof FieldFilters, string]>;
  const hasAnyFilter =
    searchQuery.trim().length > 0 ||
    activePills.size > 0 ||
    activeFieldEntries.length > 0;

  return (
    <div
      className={
        fullscreen
          ? 'fixed inset-0 z-40 flex flex-col gap-3 overflow-y-auto bg-background p-4'
          : 'mx-auto flex max-w-7xl flex-col gap-4 px-5 py-5'
      }
    >
      <FilterToolbar
        activeFieldEntries={activeFieldEntries}
        activePills={activePills}
        backfillLimit={backfillLimit}
        effectiveNodeId={effectiveNodeId}
        filteredCount={filtered.length}
        fullscreen={fullscreen}
        hasAnyFilter={hasAnyFilter}
        nodes={nodes}
        paused={paused}
        pillCounts={pillCounts}
        searchQuery={searchQuery}
        showColPicker={showColPicker}
        sortBy={sortBy}
        viewMode={viewMode}
        visibleCols={visibleCols}
        wsConnected={wsConnected}
        onBackfillChange={(limit) => {
          setSamples([]);
          setBackfillLimit(limit);
        }}
        onClearFieldFilter={clearFieldFilter}
        onClearSamples={() => {
          setSamples([]);
          setDrawerSample(null);
        }}
        onExport={(fmt) => exportTracesFile(filtered, fmt)}
        onResetAllFilters={resetAllFilters}
        onSearchChange={setSearchQuery}
        onSelectNode={(nodeId) => {
          setSelectedNodeId(nodeId);
          setSamples([]);
          setDrawerSample(null);
        }}
        onSortChange={setSortBy}
        onToggleColPicker={() => setShowColPicker((v) => !v)}
        onToggleColumn={(col, checked) =>
          setVisibleCols((prev) => ({ ...prev, [col]: checked }))
        }
        onToggleFullscreen={() => setFullscreen((v) => !v)}
        onTogglePaused={() => setPaused((v) => !v)}
        onTogglePill={togglePill}
        onViewModeChange={setViewMode}
      />

      {viewMode === 'anomalies' ? (
        <AnomaliesTable events={anomaliesData?.events ?? []} />
      ) : (
        <LiveTraceTable
          backfillLimit={backfillLimit}
          filtered={filtered}
          samplesTotal={samples.length}
          selectedReqId={drawerSample?.req_id ?? null}
          visibleCols={visibleCols}
          onSelectSample={(item) => {
            setDrawerSample(item);
            setDrawerTab('overview');
          }}
        />
      )}

      {drawerSample ? (
        <TraceDrawer
          copiedKey={copiedKey}
          sample={drawerSample}
          tab={drawerTab}
          onClose={() => setDrawerSample(null)}
          onCopy={copyValue}
          onFilterField={applyFieldFilter}
          onTabChange={setDrawerTab}
        />
      ) : null}
    </div>
  );
}
