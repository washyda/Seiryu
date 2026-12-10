import { useEffect, useState } from 'react';
import { App as AntdApp, Button, Card, Col, Row, Space, Statistic, Table, Tag, Tooltip } from 'antd';
import {
  CheckCircleOutlined,
  ClockCircleOutlined,
  DatabaseOutlined,
  PlayCircleOutlined,
  ReloadOutlined,
  ThunderboltOutlined
} from '@ant-design/icons';
import { api, ApiError } from '../lib/api';
import {
  formatBytes,
  formatDuration,
  formatRelativeTime,
  formatTime,
  triggerLabel
} from '../lib/ansi';
import { useAppTheme } from '../lib/theme';
import type { SystemInfoResponse, TaskRunWithName, TaskView } from '../lib/types';
import { statusTag } from '../components/LogDrawer';

interface DashboardPageProps {
  onOpenLog: (runId: string, title: string) => void;
  onOpenScript: (path: string) => void;
  onNavigate: (tab: string) => void;
}

export default function DashboardPage({
  onOpenLog,
  onOpenScript,
  onNavigate
}: DashboardPageProps) {
  const { message } = AntdApp.useApp();
  const { tableSize } = useAppTheme();
  const [tasks, setTasks] = useState<TaskView[]>([]);
  const [runs, setRuns] = useState<TaskRunWithName[]>([]);
  const [sysInfo, setSysInfo] = useState<SystemInfoResponse | null>(null);
  const [loading, setLoading] = useState(true);

  const loadData = async () => {
    try {
      const [t, r, info] = await Promise.all([
        api.listTasks(),
        api.listRuns(undefined, 60),
        api.systemInfo()
      ]);
      setTasks(t);
      setRuns(r);
      setSysInfo(info);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    loadData();
    const timer = setInterval(() => {
      if (!document.hidden) loadData();
    }, 10000);
    const onVis = () => {
      if (!document.hidden) loadData();
    };
    document.addEventListener('visibilitychange', onVis);
    return () => {
      clearInterval(timer);
      document.removeEventListener('visibilitychange', onVis);
    };
  }, []);

  const enabledCount = tasks.filter((t) => t.enabled !== 0).length;
  const runningCount = tasks.filter((t) => t.is_running).length;
  const finished = runs.filter((r) => r.status !== 'running');
  const successCount = finished.filter((r) => r.status === 'success').length;
  const rate = finished.length ? Math.round((successCount / finished.length) * 100) : 100;
  const cacheTotal = sysInfo ? sysInfo.bun_cache_bytes : 0;

  const upcoming = [...tasks]
    .filter((t) => t.enabled !== 0 && t.next_run_at)
    .sort((a, b) => new Date(a.next_run_at!).getTime() - new Date(b.next_run_at!).getTime())
    .slice(0, 6);

  const handleRun = async (t: TaskView) => {
    try {
      const res = await api.runTask(t.id);
      onOpenLog(res.run_id, t.name);
      loadData();
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '启动任务失败');
    }
  };

  return (
    <div>
      <div className="ql-page-header">
        <h2 className="ql-page-title">概览</h2>
        <Button icon={<ReloadOutlined />} onClick={loadData}>
          刷新
        </Button>
      </div>

      <div className="ql-page-body">
        <Row gutter={[16, 16]}>
          <Col xs={24} sm={12} lg={6}>
            <Card hoverable onClick={() => onNavigate('tasks')}>
              <Statistic
                title="定时任务（启用 / 总数）"
                value={enabledCount}
                suffix={`/ ${tasks.length}`}
                prefix={<ClockCircleOutlined style={{ color: '#1677ff' }} />}
              />
              <div style={{ marginTop: 8, fontSize: 12, opacity: 0.65 }}>
                {runningCount > 0 ? `${runningCount} 个任务运行中` : '当前无运行中任务'}
              </div>
            </Card>
          </Col>

          <Col xs={24} sm={12} lg={6}>
            <Card hoverable onClick={() => onNavigate('runs')}>
              <Statistic
                title="近期执行成功率"
                value={finished.length ? rate : '—'}
                suffix={finished.length ? '%' : ''}
                prefix={<CheckCircleOutlined style={{ color: '#52c41a' }} />}
              />
              <div style={{ marginTop: 8, fontSize: 12, opacity: 0.65 }}>
                成功 {successCount} / 总计 {finished.length} 次
              </div>
            </Card>
          </Col>

          <Col xs={24} sm={12} lg={6}>
            <Card>
              <Statistic
                title="常驻内存 (RSS)"
                value={sysInfo ? formatBytes(sysInfo.rss_bytes) : '—'}
                prefix={<ThunderboltOutlined style={{ color: '#13c2c2' }} />}
              />
              <div style={{ marginTop: 8, fontSize: 12, opacity: 0.65 }}>
                Seiryu v{sysInfo?.version ?? '0.1.0'} · SQLite WAL
              </div>
            </Card>
          </Col>

          <Col xs={24} sm={12} lg={6}>
            <Card hoverable onClick={() => onNavigate('deps')}>
              <Statistic
                title="Bun 缓存占用"
                value={formatBytes(cacheTotal)}
                prefix={<DatabaseOutlined style={{ color: '#fa8c16' }} />}
              />
              <Space size={4} style={{ marginTop: 8 }} wrap>
                {sysInfo?.runtimes.map((r) => (
                  <Tag key={r.name} color={r.available ? 'green' : 'default'} style={{ margin: 0 }}>
                    {r.name}
                  </Tag>
                ))}
              </Space>
            </Card>
          </Col>
        </Row>

        <Row gutter={[16, 16]} style={{ marginTop: 16 }}>
          <Col xs={24} lg={12}>
            <Card
              title="即将运行"
              size="small"
              extra={
                <Button type="link" size="small" onClick={() => onNavigate('tasks')}>
                  全部任务
                </Button>
              }
            >
              <Table
                size={tableSize}
                loading={loading}
                rowKey="id"
                pagination={false}
                dataSource={upcoming}
                columns={[
                  {
                    title: '名称',
                    dataIndex: 'name',
                    ellipsis: true,
                    render: (name: string, t: TaskView) => (
                      <Button
                        type="link"
                        size="small"
                        style={{ padding: 0 }}
                        onClick={() => onOpenScript(t.script_path)}
                      >
                        {name}
                      </Button>
                    )
                  },
                  {
                    title: '定时规则',
                    dataIndex: 'cron_expr',
                    render: (v: string) => <span className="ql-mono">{v}</span>
                  },
                  {
                    title: '下次运行',
                    dataIndex: 'next_run_at',
                    render: (v: string) => (
                      <Tooltip title={formatTime(v)}>
                        <Tag color="blue">{formatRelativeTime(v)}</Tag>
                      </Tooltip>
                    )
                  },
                  {
                    title: '操作',
                    width: 64,
                    align: 'center',
                    render: (_: unknown, t: TaskView) => (
                      <Tooltip title="立即运行">
                        <Button
                          type="text"
                          size="small"
                          icon={<PlayCircleOutlined />}
                          onClick={() => handleRun(t)}
                        />
                      </Tooltip>
                    )
                  }
                ]}
              />
            </Card>
          </Col>

          <Col xs={24} lg={12}>
            <Card
              title="最近运行"
              size="small"
              extra={
                <Button type="link" size="small" onClick={() => onNavigate('runs')}>
                  全部日志
                </Button>
              }
            >
              <Table
                size={tableSize}
                loading={loading}
                rowKey="id"
                pagination={false}
                dataSource={runs.slice(0, 8)}
                onRow={(r) => ({
                  onClick: () => onOpenLog(r.id, r.task_name),
                  style: { cursor: 'pointer' }
                })}
                columns={[
                  { title: '任务', dataIndex: 'task_name', ellipsis: true },
                  {
                    title: '触发',
                    dataIndex: 'trigger_type',
                    width: 84,
                    render: (v: string) => triggerLabel(v)
                  },
                  {
                    title: '状态',
                    dataIndex: 'status',
                    width: 86,
                    render: (v: string) => statusTag(v)
                  },
                  {
                    title: '耗时',
                    dataIndex: 'duration_ms',
                    width: 80,
                    render: (v: number | null) => <span className="ql-mono">{formatDuration(v)}</span>
                  },
                  {
                    title: '时间',
                    dataIndex: 'started_at',
                    width: 120,
                    render: (v: string) => <span className="ql-mono">{formatTime(v)}</span>
                  }
                ]}
              />
            </Card>
          </Col>
        </Row>
      </div>
    </div>
  );
}
