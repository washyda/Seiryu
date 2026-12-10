import { useEffect, useRef, useState } from 'react';
import { App as AntdApp, Button, Drawer, Space, Switch, Tag } from 'antd';
import {
  CopyOutlined,
  DownloadOutlined,
  StopOutlined
} from '@ant-design/icons';
import { api, ApiError } from '../lib/api';
import { copyText, formatDuration, renderAnsiLine } from '../lib/ansi';
import { connectRunLogs } from '../lib/ws';

interface LogDrawerProps {
  runId: string | null;
  title?: string;
  onClose: () => void;
  onStatusChange?: () => void;
}

interface LineEntry {
  stream: string;
  raw: string;
  html: string;
}

export function statusTag(status: string | null | undefined) {
  switch ((status || 'idle').toLowerCase()) {
    case 'running':
    case 'syncing':
      return <Tag color="processing">{status === 'syncing' ? '同步中' : '运行中'}</Tag>;
    case 'success':
    case 'ready':
      return <Tag color="success">{status === 'ready' ? '已就绪' : '成功'}</Tag>;
    case 'failed':
      return <Tag color="error">失败</Tag>;
    case 'timeout':
      return <Tag color="warning">超时</Tag>;
    case 'killed':
      return <Tag color="orange">已停止</Tag>;
    default:
      return <Tag color="default">空闲中</Tag>;
  }
}

export default function LogDrawer({
  runId,
  title = '运行日志',
  onClose,
  onStatusChange
}: LogDrawerProps) {
  const { message } = AntdApp.useApp();
  const [lines, setLines] = useState<LineEntry[]>([]);
  const [status, setStatus] = useState<string>('running');
  const [exitCode, setExitCode] = useState<number | null>(null);
  const [durationMs, setDurationMs] = useState<number | null>(null);
  const [autoScroll, setAutoScroll] = useState(true);
  const [killing, setKilling] = useState(false);
  const [downloading, setDownloading] = useState(false);

  const autoScrollRef = useRef(autoScroll);
  autoScrollRef.current = autoScroll;
  const scrollRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!runId) return;
    setLines([]);
    setStatus('running');
    setExitCode(null);
    setDurationMs(null);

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

    const close = connectRunLogs(runId, {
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
          setStatus(evt.status);
          setExitCode(evt.exit_code);
          setDurationMs(evt.duration_ms);
          onStatusChange?.();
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
  }, [runId, onStatusChange]);

  const handleKill = async () => {
    if (!runId || killing) return;
    setKilling(true);
    try {
      await api.killRun(runId);
      message.info('已发送停止信号');
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '停止运行失败');
    } finally {
      setKilling(false);
    }
  };

  const handleCopy = async () => {
    const ok = await copyText(lines.map((l) => l.raw).join('\n'));
    if (ok) message.success('已复制日志');
    else message.error('复制失败，请手动选中复制');
  };

  const handleDownload = async () => {
    if (!runId || downloading) return;
    setDownloading(true);
    try {
      await api.downloadRunLog(runId, `seiryu-${runId.slice(0, 13)}.log`);
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '下载完整日志失败');
    } finally {
      setDownloading(false);
    }
  };

  return (
    <Drawer
      open={Boolean(runId)}
      onClose={onClose}
      width={820}
      destroyOnClose
      styles={{ body: { padding: 0, display: 'flex', flexDirection: 'column' } }}
      title={
        <Space size={8}>
          {statusTag(status)}
          <span>{title}</span>
          {exitCode !== null && <Tag className="ql-mono">exit {exitCode}</Tag>}
          {durationMs !== null && <Tag className="ql-mono">{formatDuration(durationMs)}</Tag>}
        </Space>
      }
      extra={
        <Space size={8}>
          <Space size={4}>
            <span style={{ fontSize: 12, opacity: 0.7 }}>跟随滚动</span>
            <Switch size="small" checked={autoScroll} onChange={setAutoScroll} />
          </Space>
          <Button size="small" icon={<CopyOutlined />} onClick={handleCopy}>
            复制
          </Button>
          <Button size="small" loading={downloading} icon={<DownloadOutlined />} onClick={handleDownload}>
            下载
          </Button>
          {status === 'running' && (
            <Button
              size="small"
              danger
              type="primary"
              loading={killing}
              icon={<StopOutlined />}
              onClick={handleKill}
            >
              停止
            </Button>
          )}
        </Space>
      }
    >
      <div
        ref={scrollRef}
        className="ql-mono"
        style={{
          flex: 1,
          overflow: 'auto',
          background: '#111318',
          color: '#e6edf3',
          padding: '14px 16px',
          fontSize: 12.5,
          lineHeight: 1.65
        }}
      >
        {lines.length === 0 ? (
          <div style={{ color: '#6b7280' }}>等待输出...</div>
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
    </Drawer>
  );
}
