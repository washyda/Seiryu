import { useEffect, useState } from 'react';
import { App as AntdApp, Button, Card, Space, Statistic, Table, Tabs, Tag } from 'antd';
import { ClearOutlined, ReloadOutlined, SyncOutlined } from '@ant-design/icons';
import { api, ApiError } from '../lib/api';
import { formatBytes } from '../lib/ansi';
import { useAppTheme } from '../lib/theme';
import type { SystemInfoResponse, TaskView } from '../lib/types';
import { statusTag } from '../components/LogDrawer';

export default function DepsPage() {
  const { message } = AntdApp.useApp();
  const { tableSize } = useAppTheme();
  const [tab, setTab] = useState('js');
  const [tasks, setTasks] = useState<TaskView[]>([]);
  const [sysInfo, setSysInfo] = useState<SystemInfoResponse | null>(null);
  const [loading, setLoading] = useState(true);

  const refresh = async () => {
    try {
      const [t, info] = await Promise.all([api.listTasks(), api.systemInfo()]);
      setTasks(t);
      setSysInfo(info);
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '加载失败');
    } finally {
      setLoading(false);
    }
  };

  const isBusy =
    Boolean(sysInfo?.gc.running) || tasks.some((t) => t.precache_status === 'running');

  useEffect(() => {
    refresh();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const intervalMs = isBusy ? 2500 : 30000;
    const timer = setInterval(() => {
      if (!document.hidden) {
        refresh();
      }
    }, intervalMs);
    return () => clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isBusy]);

  const bunTasks = tasks.filter((t) => t.runtime === 'bun');

  const handlePrecache = async (path: string) => {
    try {
      await api.precacheScript(path);
      message.info('已触发 Bun 依赖预热');
      setTimeout(refresh, 400);
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '预热失败');
    }
  };

  const handleGc = async () => {
    try {
      await api.triggerGc();
      message.info('已开始清理 Bun 缓存并重新预热启用脚本');
      refresh();
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '启动清理失败');
    }
  };

  return (
    <div>
      <div className="ql-page-header">
        <h2 className="ql-page-title">依赖管理</h2>
        <Space>
          <Button icon={<ReloadOutlined />} onClick={refresh} />
          <Button
            type="primary"
            icon={<ClearOutlined />}
            loading={sysInfo?.gc.running}
            onClick={handleGc}
          >
            {sysInfo?.gc.running
              ? `清理中 (${sysInfo.gc.precached_scripts}/${sysInfo.gc.total_scripts})`
              : '清理并重建缓存'}
          </Button>
        </Space>
      </div>

      <div className="ql-page-body">
        <Card styles={{ body: { padding: '0 16px 16px' } }}>
          <Tabs
            activeKey={tab}
            onChange={setTab}
            items={[
              {
                key: 'js',
                label: `NodeJs / Bun 预热 (${bunTasks.length})`,
                children: (
                  <Table
                    size={tableSize}
                    rowKey="id"
                    loading={loading}
                    dataSource={bunTasks}
                    pagination={{ pageSize: 20, showTotal: (t) => `共 ${t} 条` }}
                    columns={[
                      { title: '任务名称', dataIndex: 'name', width: 200 },
                      {
                        title: '脚本路径',
                        dataIndex: 'script_path',
                        render: (v: string) => <span className="ql-mono">{v}</span>
                      },
                      {
                        title: '运行时',
                        dataIndex: 'runtime',
                        width: 90,
                        render: (v: string) => <Tag color="orange">{v}</Tag>
                      },
                      {
                        title: '预热状态',
                        dataIndex: 'precache_status',
                        width: 110,
                        render: (v: string) => statusTag(v)
                      },
                      {
                        title: '备注 / 错误',
                        dataIndex: 'precache_error',
                        ellipsis: true,
                        render: (v: string | null) => v || '—'
                      },
                      {
                        title: '操作',
                        width: 110,
                        render: (_: unknown, t: TaskView) => (
                          <Button
                            type="link"
                            size="small"
                            icon={<SyncOutlined />}
                            onClick={() => handlePrecache(t.script_path)}
                          >
                            重新预热
                          </Button>
                        )
                      }
                    ]}
                  />
                )
              },
              {
                key: 'cache',
                label: 'Bun 缓存与运行时',
                children: sysInfo ? (
                  <Space direction="vertical" style={{ width: '100%' }} size={16}>
                    <Card size="small">
                      <Statistic title="Bun 依赖缓存体积" value={formatBytes(sysInfo.bun_cache_bytes)} />
                      <div className="ql-mono" style={{ fontSize: 12, opacity: 0.6, marginTop: 4 }}>
                        {sysInfo.bun_cache_dir}
                      </div>
                    </Card>
                    <Table
                      size={tableSize}
                      rowKey="name"
                      pagination={false}
                      dataSource={sysInfo.runtimes}
                      columns={[
                        {
                          title: '运行时',
                          dataIndex: 'name',
                          width: 120,
                          render: (v: string) => <span className="ql-mono">{v}</span>
                        },
                        {
                          title: '状态',
                          dataIndex: 'available',
                          width: 100,
                          render: (ok: boolean) => (
                            <Tag color={ok ? 'success' : 'default'}>{ok ? '可用' : '未安装'}</Tag>
                          )
                        },
                        {
                          title: '版本',
                          dataIndex: 'version',
                          render: (v: string | null) => <span className="ql-mono">{v || '—'}</span>
                        }
                      ]}
                    />
                  </Space>
                ) : null
              }
            ]}
          />
        </Card>
      </div>
    </div>
  );
}
