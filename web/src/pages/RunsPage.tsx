import { useEffect, useMemo, useRef, useState } from 'react';
import { App as AntdApp, Button, Card, Empty, Input, List, Space, Switch, Tag } from 'antd';
import {
  CopyOutlined,
  DownloadOutlined,
  ReloadOutlined,
  StopOutlined
} from '@ant-design/icons';
import { api, ApiError } from '../lib/api';
import { copyText, formatDuration, formatTime, renderAnsiLine, triggerLabel } from '../lib/ansi';
import { connectRunLogs } from '../lib/ws';
import type { TaskRunWithName } from '../lib/types';
import { statusTag } from '../components/LogDrawer';

interface LineEntry {
  stream: string;
  raw: string;
  html: string;
}

export default function RunsPage() {
  const { message } = AntdApp.useApp();
  const [runs, setRuns] = useState<TaskRunWithName[]>([]);
  const [loading, setLoading] = useState(true);
  const [search, setSearch] = useState('');
  const [selectedRun, setSelectedRun] = useState<TaskRunWithName | null>(null);

  const [lines, setLines] = useState<LineEntry[]>([]);
  const [liveStatus, setLiveStatus] = useState<string>('idle');
  const [autoScroll, setAutoScroll] = useState(true);
  const [downloading, setDownloading] = useState(false);
  const autoScrollRef = useRef(autoScroll);
  autoScrollRef.current = autoScroll;
  const scrollRef = useRef<HTMLDivElement>(null);

  const refresh = async () => {
    try {
      const list = await api.listRuns(undefined, 120);
      setRuns(list);
      setSelectedRun((prev) => {
        if (prev) {
          return list.find((r) => r.id === prev.id) || prev;
        }
        return list[0] || null;
      });
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    refresh();
    const timer = setInterval(() => {
      if (!document.hidden) refresh();
    }, 5000);
    const onVis = () => {
      if (!document.hidden) refresh();
    };
    document.addEventListener('visibilitychange', onVis);
    return () => {
      clearInterval(timer);
      document.removeEventListener('visibilitychange', onVis);
    };
  }, []);

  const selectedId = selectedRun?.id ?? null;

  useEffect(() => {
    if (!selectedId) {
      setLines([]);
      return;
    }
    setLines([]);
    setLiveStatus(selectedRun?.status ?? 'running');

    let pending: LineEntry[] = [];
    let rafId: number | null = null;

    const flush = () => {
      rafId = null;
      if (pending.length === 0) return;
      const batch = pending;
      pending = [];
      setLines((prev) => {
        const next = prev.length === 0 ? batch : prev.concat(batch);
        return next.length > 4000 ? next.slice(next.length - 4000) : next;
      });
      if (autoScrollRef.current) {
        queueMicrotask(() => {
          if (scrollRef.current) {
            scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
          }
        });
      }
    };

    const scheduleFlush = () => {
      if (rafId === null) {
        rafId = requestAnimationFrame(flush);
      }
    };

    const close = connectRunLogs(selectedId, {
      onEvent: (evt) => {
        if (evt.type === 'log') {
          pending.push({
            stream: evt.stream,
            raw: evt.line,
            html: renderAnsiLine(evt.line)
          });
          scheduleFlush();
        } else if (evt.type === 'status') {
          if (rafId !== null) {
            cancelAnimationFrame(rafId);
            rafId = null;
          }
          flush();
          setLiveStatus(evt.status);
          refresh();
        }
      }
    });

    return () => {
      if (rafId !== null) {
        cancelAnimationFrame(rafId);
      }
      pending = [];
      close();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selectedId]);

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return runs;
    return runs.filter(
      (r) =>
        r.task_name.toLowerCase().includes(q) ||
        r.script_path.toLowerCase().includes(q) ||
        r.status.toLowerCase().includes(q)
    );
  }, [runs, search]);

  return (
    <div style={{ display: 'flex', flexDirection: 'column', height: '100%' }}>
      <div className="ql-page-header">
        <Space>
          <h2 className="ql-page-title">日志管理</h2>
          {selectedRun && (
            <>
              <Tag className="ql-mono">{selectedRun.task_name}</Tag>
              {statusTag(liveStatus)}
            </>
          )}
        </Space>
        <Space>
          {selectedRun && (
            <>
              <Space size={4}>
                <span style={{ fontSize: 12, opacity: 0.7 }}>吸底</span>
                <Switch size="small" checked={autoScroll} onChange={setAutoScroll} />
              </Space>
              <Button
                size="small"
                icon={<CopyOutlined />}
                onClick={async () => {
                  const ok = await copyText(lines.map((l) => l.raw).join('\n'));
                  if (ok) message.success('已复制日志');
                  else message.error('复制失败');
                }}
              >
                复制
              </Button>
              <Button
                size="small"
                loading={downloading}
                icon={<DownloadOutlined />}
                onClick={async () => {
                  if (downloading) return;
                  setDownloading(true);
                  try {
                    await api.downloadRunLog(
                      selectedRun.id,
                      `${selectedRun.task_name}-${selectedRun.id.slice(0, 10)}.log`
                    );
                  } catch (err) {
                    message.error(err instanceof ApiError ? err.message : '下载完整日志失败');
                  } finally {
                    setDownloading(false);
                  }
                }}
              >
                下载
              </Button>
              {liveStatus === 'running' && (
                <Button
                  size="small"
                  danger
                  type="primary"
                  icon={<StopOutlined />}
                  onClick={async () => {
                    try {
                      await api.killRun(selectedRun.id);
                      message.info('已停止');
                    } catch (err) {
                      message.error(err instanceof ApiError ? err.message : '停止运行失败');
                    }
                  }}
                >
                  停止
                </Button>
              )}
            </>
          )}
          <Button icon={<ReloadOutlined />} onClick={refresh} />
        </Space>
      </div>

      {/* Original Qinglong 2-pane log viewer: Left list + Right inline log output */}
      <div className="ql-page-body" style={{ flex: 1, minHeight: 0, display: 'flex', gap: 16 }}>
        <Card
          size="small"
          style={{ width: 310, flexShrink: 0, display: 'flex', flexDirection: 'column' }}
          styles={{
            body: {
              padding: 10,
              flex: 1,
              overflow: 'auto',
              display: 'flex',
              flexDirection: 'column',
              gap: 8
            }
          }}
        >
          <Input.Search
            size="small"
            allowClear
            placeholder="搜索任务或状态"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
          />
          <div style={{ flex: 1, overflow: 'auto' }}>
            <List
              size="small"
              loading={loading}
              dataSource={filtered}
              locale={{ emptyText: '暂无执行日志' }}
              renderItem={(item) => {
                const active = item.id === selectedRun?.id;
                return (
                  <List.Item
                    onClick={() => setSelectedRun(item)}
                    style={{
                      padding: '8px 10px',
                      borderRadius: 6,
                      cursor: 'pointer',
                      background: active ? 'rgba(22,119,255,0.1)' : undefined,
                      borderBlockEnd: 'none',
                      marginBottom: 4,
                      display: 'block'
                    }}
                  >
                    <div
                      style={{
                        display: 'flex',
                        alignItems: 'center',
                        justifyContent: 'space-between',
                        gap: 6
                      }}
                    >
                      <span
                        style={{
                          fontWeight: active ? 600 : 500,
                          fontSize: 13,
                          overflow: 'hidden',
                          textOverflow: 'ellipsis',
                          whiteSpace: 'nowrap'
                        }}
                      >
                        {item.task_name}
                      </span>
                      {statusTag(item.status)}
                    </div>
                    <div
                      className="ql-mono"
                      style={{
                        fontSize: 11,
                        opacity: 0.6,
                        marginTop: 4,
                        display: 'flex',
                        justifyContent: 'space-between'
                      }}
                    >
                      <span>
                        {triggerLabel(item.trigger_type)} · {formatDuration(item.duration_ms)}
                      </span>
                      <span>{formatTime(item.started_at)}</span>
                    </div>
                  </List.Item>
                );
              }}
            />
          </div>
        </Card>

        <Card
          size="small"
          style={{ flex: 1, minWidth: 0, height: '100%' }}
          styles={{ body: { padding: 0, height: 'calc(100vh - 156px)', overflow: 'hidden' } }}
        >
          {selectedRun ? (
            <div
              ref={scrollRef}
              className="ql-mono"
              style={{
                height: '100%',
                overflow: 'auto',
                background: '#111318',
                color: '#e6edf3',
                padding: '14px 16px',
                fontSize: 12.5,
                lineHeight: 1.65
              }}
            >
              {lines.length === 0 ? (
                <div style={{ color: '#6b7280' }}>暂无日志输出...</div>
              ) : (
                lines.map((item, idx) => (
                  <div
                    key={idx}
                    style={{
                      display: 'flex',
                      gap: 12,
                      whiteSpace: 'pre-wrap',
                      wordBreak: 'break-all',
                      color:
                        item.stream === 'stderr'
                          ? '#fda4af'
                          : item.stream === 'system'
                            ? '#94a3b8'
                            : '#e6edf3'
                    }}
                  >
                    <span
                      style={{
                        width: 32,
                        textAlign: 'right',
                        color: '#475569',
                        userSelect: 'none',
                        flexShrink: 0
                      }}
                    >
                      {idx + 1}
                    </span>
                    <span style={{ flex: 1 }} dangerouslySetInnerHTML={{ __html: item.html }} />
                  </div>
                ))
              )}
            </div>
          ) : (
            <div style={{ height: '100%', display: 'flex', alignItems: 'center', justifyContent: 'center' }}>
              <Empty description="选择左侧记录查看日志" />
            </div>
          )}
        </Card>
      </div>
    </div>
  );
}
