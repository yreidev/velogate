import { Card, Chip } from '@heroui/react';
import { AlertTriangle } from 'lucide-react';
import { EmptyState } from '../../components/ui';
import {
  formatBytes,
  formatRatio,
  formatTimeShort,
  type AnomalyEvent,
  type LiveTraceSample,
} from '../../lib/api';
import { formatDuration, type ColumnId } from './types';

export function AnomaliesTable({ events }: { events: AnomalyEvent[] }) {
  return (
    <Card className="rounded-2xl">
      <Card.Header>
        <Card.Title className="text-base">
          持久化异常事件（409 回退 / 队列超时 / 高重传）
        </Card.Title>
        <Card.Description>
          仅主动记录脱敏异常元数据，绝不保存 Prompt 原文或明文 API Key。
        </Card.Description>
      </Card.Header>
      <Card.Content>
        {events.length === 0 ? (
          <EmptyState className="py-10">
            <EmptyState.Title>暂无异常事件</EmptyState.Title>
            <EmptyState.Description>
              当前链路运行平稳，零异常上报。
            </EmptyState.Description>
          </EmptyState>
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full text-left text-xs">
              <thead>
                <tr className="border-b border-border text-muted">
                  <th className="py-2 pr-3">时间</th>
                  <th className="py-2 pr-3">类型</th>
                  <th className="py-2 pr-3">路径</th>
                  <th className="py-2 pr-3">Key 指纹</th>
                  <th className="py-2">详情</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-border/60 font-mono">
                {events.map((ev) => (
                  <tr key={ev.req_id}>
                    <td className="py-2.5 pr-3 text-muted">
                      {formatTimeShort(ev.ts_ms, true)}
                    </td>
                    <td className="py-2.5 pr-3">
                      <Chip color="warning" size="sm" variant="soft">
                        {ev.event_type}
                      </Chip>
                    </td>
                    <td className="py-2.5 pr-3">{ev.path}</td>
                    <td className="py-2.5 pr-3 text-muted">{ev.key_fp}</td>
                    <td className="py-2.5 text-muted">
                      {JSON.stringify(ev.detail)}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </Card.Content>
    </Card>
  );
}

interface LiveTraceTableProps {
  samplesTotal: number;
  filtered: LiveTraceSample[];
  backfillLimit: number;
  visibleCols: Record<ColumnId, boolean>;
  selectedReqId: string | null;
  onSelectSample: (sample: LiveTraceSample) => void;
}

export function LiveTraceTable({
  samplesTotal,
  filtered,
  backfillLimit,
  visibleCols,
  selectedReqId,
  onSelectSample,
}: LiveTraceTableProps) {
  return (
    <Card className="rounded-2xl">
      <Card.Header className="flex-row flex-wrap items-center justify-between gap-2">
        <Card.Title className="text-base">
          实时请求记录（展示 {filtered.length} / 已接收 {samplesTotal} 条）
        </Card.Title>
        <span className="text-xs text-muted">
          点击任意行打开「概览 / 压缩与传输链 / 性能瀑布」三标签详情抽屉
        </span>
      </Card.Header>
      <Card.Content>
        {filtered.length === 0 ? (
          <EmptyState className="py-16">
            <EmptyState.Title>
              {samplesTotal > 0 ? '没有符合筛选条件的请求' : '等待实时请求…'}
            </EmptyState.Title>
            <EmptyState.Description>
              {samplesTotal > 0
                ? '尝试调整顶部快捷筛选胶囊或清除搜索关键词。'
                : `发往该 Edge 节点的新请求会即时呈现（当前按需回放本地环形缓冲最近 ${backfillLimit} 条）。`}
            </EmptyState.Description>
          </EmptyState>
        ) : (
          <div className="max-h-[640px] overflow-auto">
            <table className="w-full text-left text-xs">
              <thead className="sticky top-0 z-10 bg-surface">
                <tr className="border-b border-border text-[11px] text-muted">
                  {visibleCols.time ? <th className="py-2.5 pr-3 font-medium">时间</th> : null}
                  {visibleCols.status ? <th className="py-2.5 pr-3 font-medium">状态</th> : null}
                  {visibleCols.path ? <th className="py-2.5 pr-3 font-medium">路径与编码</th> : null}
                  {visibleCols.client ? <th className="py-2.5 pr-3 font-medium">客户端 / Key</th> : null}
                  {visibleCols.up ? (
                    <th className="py-2.5 pr-3 text-right font-medium">去程 (原 → 线)</th>
                  ) : null}
                  {visibleCols.down ? (
                    <th className="py-2.5 pr-3 text-right font-medium">回程 (明文 → 客端)</th>
                  ) : null}
                  {visibleCols.perf ? (
                    <th className="py-2.5 pr-3 text-right font-medium">性能 (总 / TTFB)</th>
                  ) : null}
                  {visibleCols.transport ? (
                    <th className="py-2.5 pr-3 text-right font-medium">传输 / RTT</th>
                  ) : null}
                  <th className="py-2.5 text-right font-medium">详情</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-border/60 tabular-nums">
                {filtered.map((item) => {
                  const isQuic = item.conn_card.transport === 'quic';
                  const clientOut = item.client_out_bytes || item.wire_down_bytes;
                  const isActive = selectedReqId === item.req_id;
                  return (
                    <tr
                      key={item.req_id}
                      className={`cursor-pointer transition-colors ${
                        isActive
                          ? 'bg-accent/12'
                          : 'hover:bg-surface-secondary/50'
                      }`}
                      onClick={() => onSelectSample(item)}
                    >
                      {visibleCols.time ? (
                        <td className="whitespace-nowrap py-2.5 pr-3 font-mono text-muted">
                          {formatTimeShort(item.ts_ms, true)}
                        </td>
                      ) : null}
                      {visibleCols.status ? (
                        <td className="whitespace-nowrap py-2.5 pr-3">
                          <div className="flex items-center gap-1">
                            <Chip
                              color={
                                item.status >= 500
                                  ? 'danger'
                                  : item.status >= 400
                                    ? 'warning'
                                    : 'success'
                              }
                              size="sm"
                              variant="soft"
                            >
                              {item.status}
                            </Chip>
                            {item.retry_409 ? (
                              <Chip color="warning" size="sm" variant="soft">
                                409
                              </Chip>
                            ) : null}
                          </div>
                        </td>
                      ) : null}
                      {visibleCols.path ? (
                        <td className="max-w-[260px] py-2.5 pr-3">
                          <div className="truncate font-mono font-medium text-foreground">
                            {item.method} {item.path}
                          </div>
                          <div className="mt-0.5 flex flex-wrap items-center gap-1 text-[11px]">
                            <span
                              className={`rounded px-1.5 py-0.2 font-mono ${
                                item.mode.includes('delta')
                                  ? 'bg-success/15 text-success'
                                  : item.mode.includes('cdc')
                                    ? 'bg-accent/15 text-accent'
                                    : 'bg-surface-secondary text-muted'
                              }`}
                            >
                              {item.mode}
                            </span>
                            <span className="rounded bg-surface-secondary px-1.5 py-0.2 font-mono text-muted">
                              {item.return_encoding}
                            </span>
                            {item.blob_saved_bytes > 0 ? (
                              <span className="rounded bg-warning/15 px-1.5 py-0.2 font-mono text-warning">
                                抠图 {formatBytes(item.blob_saved_bytes)}
                              </span>
                            ) : null}
                          </div>
                        </td>
                      ) : null}
                      {visibleCols.client ? (
                        <td className="max-w-[160px] py-2.5 pr-3">
                          <div className="truncate text-foreground">{item.ua}</div>
                          <div className="truncate font-mono text-[11px] text-muted">
                            {item.key_fp}
                          </div>
                        </td>
                      ) : null}
                      {visibleCols.up ? (
                        <td className="whitespace-nowrap py-2.5 pr-3 text-right">
                          <div>
                            <span className="text-muted">
                              {formatBytes(item.raw_up_bytes)}
                            </span>{' '}
                            →{' '}
                            <span className="font-semibold text-success">
                              {formatBytes(item.wire_up_bytes)}
                            </span>
                          </div>
                          <div className="text-[11px] font-medium text-foreground">
                            {formatRatio(item.raw_up_bytes, item.wire_up_bytes)}
                          </div>
                        </td>
                      ) : null}
                      {visibleCols.down ? (
                        <td className="whitespace-nowrap py-2.5 pr-3 text-right">
                          <div>
                            <span className="text-muted">
                              {formatBytes(item.raw_down_bytes)}
                            </span>{' '}
                            →{' '}
                            <span className="font-medium text-foreground">
                              {formatBytes(clientOut)}
                            </span>
                          </div>
                          <div className="text-[11px] text-muted">
                            回源 IN {formatBytes(item.wire_down_bytes)}
                          </div>
                        </td>
                      ) : null}
                      {visibleCols.perf ? (
                        <td className="whitespace-nowrap py-2.5 pr-3 text-right">
                          <div
                            className={`font-medium ${
                              item.timings.total_ms >= 3000
                                ? 'text-warning'
                                : 'text-foreground'
                            }`}
                          >
                            {formatDuration(item.timings.total_ms)}
                          </div>
                          <div className="text-[11px] text-muted">
                            TTFB {formatDuration(item.timings.origin_ttfb_ms)}
                          </div>
                        </td>
                      ) : null}
                      {visibleCols.transport ? (
                        <td className="whitespace-nowrap py-2.5 pr-3 text-right">
                          <div className="inline-flex items-center gap-1">
                            <span
                              className={`rounded px-1.5 py-0.2 font-mono text-[10px] font-medium ${
                                isQuic
                                  ? 'bg-accent/15 text-accent'
                                  : 'bg-surface-secondary text-muted'
                              }`}
                            >
                              {isQuic ? 'QUIC' : 'TCP'}
                            </span>
                            {item.conn_card.retrans_segs > 0 ? (
                              <span className="inline-flex items-center gap-0.5 text-danger">
                                <AlertTriangle className="size-3" />
                                {item.conn_card.retrans_segs}
                              </span>
                            ) : null}
                          </div>
                          <div className="text-[11px] text-muted">
                            {item.conn_card.rtt_us > 0
                              ? `${(item.conn_card.rtt_us / 1000).toFixed(1)} ms`
                              : '—'}
                          </div>
                        </td>
                      ) : null}
                      <td className="whitespace-nowrap py-2.5 text-right">
                        <span className="rounded-lg border border-border px-2 py-1 text-[11px] font-medium text-foreground hover:bg-surface-secondary">
                          详情
                        </span>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </Card.Content>
    </Card>
  );
}
