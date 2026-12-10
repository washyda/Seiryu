import { useEffect, useMemo, useState } from 'react';
import {
  App as AntdApp,
  Button,
  Card,
  Dropdown,
  Form,
  Input,
  InputNumber,
  Modal,
  Popconfirm,
  Space,
  Switch,
  Table,
  Tabs,
  Tag,
  Tooltip
} from 'antd';
import {
  CheckCircleOutlined,
  DeleteOutlined,
  EditOutlined,
  FileTextOutlined,
  LockOutlined,
  MoreOutlined,
  PlayCircleOutlined,
  PlusOutlined,
  PushpinFilled,
  PushpinOutlined,
  ReloadOutlined,
  StopOutlined
} from '@ant-design/icons';
import { api, ApiError } from '../lib/api';
import { formatDuration, formatRelativeTime, formatTime } from '../lib/ansi';
import { useAppTheme } from '../lib/theme';
import type { TaskView } from '../lib/types';
import { statusTag } from '../components/LogDrawer';

interface TasksPageProps {
  onOpenLog: (runId: string, title: string) => void;
  onOpenScript: (path: string) => void;
}

const RUNTIME_COLOR: Record<string, string> = {
  bun: 'orange',
  shell: 'default'
};

export default function TasksPage({ onOpenLog, onOpenScript }: TasksPageProps) {
  const { message } = AntdApp.useApp();
  const { tableSize } = useAppTheme();
  const [tasks, setTasks] = useState<TaskView[]>([]);
  const [loading, setLoading] = useState(true);
  const [search, setSearch] = useState('');
  const [filterTab, setFilterTab] = useState('all');
  const [selectedRowKeys, setSelectedRowKeys] = useState<React.Key[]>([]);

  const [modalOpen, setModalOpen] = useState(false);
  const [editing, setEditing] = useState<TaskView | null>(null);
  const [form] = Form.useForm();

  const refresh = async () => {
    try {
      const rows = await api.listTasks();
      setTasks(rows);
      const ids = new Set(rows.map((row) => row.id));
      setSelectedRowKeys((keys) => keys.filter((key) => ids.has(String(key))));
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '加载任务失败');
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
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const filtered = useMemo(() => {
    return tasks.filter((t) => {
      if (filterTab === 'running' && !t.is_running) return false;
      if (filterTab === 'enabled' && t.enabled === 0) return false;
      if (filterTab === 'disabled' && t.enabled !== 0) return false;
      const q = search.trim().toLowerCase();
      if (!q) return true;
      return (
        t.name.toLowerCase().includes(q) ||
        t.script_path.toLowerCase().includes(q) ||
        t.labels.toLowerCase().includes(q) ||
        (t.cron_expr || '').toLowerCase().includes(q)
      );
    });
  }, [tasks, filterTab, search]);

  const handleBatch = async (
    action: 'run' | 'kill' | 'enable' | 'disable' | 'delete' | 'pin' | 'unpin'
  ) => {
    const ids = selectedRowKeys.map(String);
    if (ids.length === 0) return;
    try {
      const res = await api.batchTasks(ids, action);
      message.success(`批量操作完成（影响 ${res.affected} 项）`);
      setSelectedRowKeys([]);
      refresh();
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '批量操作失败');
    }
  };

  const openCreate = () => {
    setEditing(null);
    form.resetFields();
    form.setFieldsValue({ script_path: 'daily/demo.ts', cron_expr: '0 8 * * *' });
    setModalOpen(true);
  };

  const openEdit = (t: TaskView) => {
    setEditing(t);
    form.setFieldsValue({
      name: t.name,
      script_path: t.script_path,
      cron_expr: t.cron_expr || '',
      labels: t.labels,
      timeout_secs: t.timeout_secs,
      cron_locked: t.cron_locked !== 0
    });
    setModalOpen(true);
  };

  const handleSave = async () => {
    const vals = await form.validateFields();
    try {
      const parsedTimeout =
        vals.timeout_secs !== undefined && vals.timeout_secs !== null && vals.timeout_secs !== ''
          ? Number(vals.timeout_secs)
          : undefined;
      if (editing) {
        const nextLocked = Boolean(vals.cron_locked);
        const wasLocked = editing.cron_locked !== 0;
        await api.updateTask(editing.id, {
          name: vals.name.trim(),
          cron_expr: vals.cron_expr?.trim() || null,
          labels: vals.labels?.trim() || '',
          timeout_secs: parsedTimeout,
          ...(nextLocked !== wasLocked ? { cron_locked: nextLocked } : {})
        });
        message.success('任务已更新');
      } else {
        await api.createTask({
          name: vals.name.trim(),
          script_path: vals.script_path.trim(),
          cron_expr: vals.cron_expr?.trim() || null,
          labels: vals.labels?.trim() || '',
          timeout_secs: parsedTimeout
        });
        message.success('任务已创建');
      }
      setModalOpen(false);
      refresh();
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '保存失败');
    }
  };

  return (
    <div>
      <div className="ql-page-header">
        <h2 className="ql-page-title">定时任务</h2>
        <Space wrap>
          <Input.Search
            allowClear
            placeholder="请输入名称 / 脚本 / 标签 / 规则"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            style={{ width: 250 }}
          />
          <Button icon={<ReloadOutlined />} onClick={refresh} />
          <Button type="primary" icon={<PlusOutlined />} onClick={openCreate}>
            创建任务
          </Button>
        </Space>
      </div>

      <div className="ql-page-body">
        <Card styles={{ body: { padding: '0 16px 16px' } }}>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', flexWrap: 'wrap' }}>
            <Tabs
              activeKey={filterTab}
              onChange={setFilterTab}
              style={{ marginBottom: 8 }}
              items={[
                { key: 'all', label: `全部 (${tasks.length})` },
                { key: 'running', label: `运行中 (${tasks.filter((t) => t.is_running).length})` },
                { key: 'enabled', label: `已启用 (${tasks.filter((t) => t.enabled !== 0).length})` },
                { key: 'disabled', label: `已禁用 (${tasks.filter((t) => t.enabled === 0).length})` }
              ]}
            />

            {selectedRowKeys.length > 0 && (
              <Space size={8} wrap style={{ marginBottom: 8 }}>
                <span style={{ fontSize: 12, opacity: 0.7 }}>已选 {selectedRowKeys.length} 项：</span>
                <Button size="small" type="primary" onClick={() => handleBatch('run')}>
                  批量运行
                </Button>
                <Button size="small" onClick={() => handleBatch('kill')}>
                  批量停止
                </Button>
                <Button size="small" onClick={() => handleBatch('enable')}>
                  批量启用
                </Button>
                <Button size="small" onClick={() => handleBatch('disable')}>
                  批量禁用
                </Button>
                <Button size="small" onClick={() => handleBatch('pin')}>
                  批量置顶
                </Button>
                <Popconfirm
                  title={`确认删除选中的 ${selectedRowKeys.length} 个任务？`}
                  onConfirm={() => handleBatch('delete')}
                >
                  <Button size="small" danger>
                    批量删除
                  </Button>
                </Popconfirm>
              </Space>
            )}
          </div>

          <Table
            size={tableSize}
            rowKey="id"
            loading={loading}
            dataSource={filtered}
            rowSelection={{
              selectedRowKeys,
              onChange: setSelectedRowKeys
            }}
            pagination={{ pageSize: 20, showSizeChanger: true, showTotal: (t) => `共 ${t} 条` }}
            scroll={{ x: 1080 }}
            columns={[
              {
                title: '名称',
                dataIndex: 'name',
                width: 210,
                ellipsis: true,
                render: (name: string, t: TaskView) => (
                  <Space size={6}>
                    {t.pinned !== 0 && <PushpinFilled style={{ color: '#1677ff', fontSize: 12 }} />}
                    <span>{name}</span>
                  </Space>
                )
              },
              {
                title: '命令 / 脚本',
                dataIndex: 'script_path',
                ellipsis: true,
                render: (path: string, t: TaskView) => (
                  <Space size={6}>
                    <Tag color={RUNTIME_COLOR[t.runtime] || 'default'} style={{ margin: 0 }}>
                      {t.runtime}
                    </Tag>
                    <Button
                      type="link"
                      size="small"
                      style={{ padding: 0 }}
                      className="ql-mono"
                      onClick={() => onOpenScript(path)}
                    >
                      {path}
                    </Button>
                  </Space>
                )
              },
              {
                title: '标签',
                dataIndex: 'labels',
                width: 130,
                render: (labels: string) => {
                  const list = labels
                    .split(/[,，\s]+/)
                    .map((s) => s.trim())
                    .filter(Boolean);
                  if (list.length === 0) return '—';
                  return (
                    <Space size={4} wrap>
                      {list.map((l) => (
                        <Tag key={l} style={{ margin: 0 }}>
                          {l}
                        </Tag>
                      ))}
                    </Space>
                  );
                }
              },
              {
                title: '定时规则',
                dataIndex: 'cron_expr',
                width: 145,
                render: (v: string | null, t: TaskView) => (
                  <Space size={4}>
                    <span className="ql-mono">{v || '—'}</span>
                    {t.cron_locked !== 0 && (
                      <Tooltip title="已锁定调度配置，订阅同步或保存脚本时不会覆盖名称、Cron 与超时">
                        <LockOutlined style={{ fontSize: 12, opacity: 0.6 }} />
                      </Tooltip>
                    )}
                  </Space>
                )
              },
              {
                title: '最后运行时间',
                dataIndex: 'last_run_at',
                width: 135,
                render: (v: string | null) => <span className="ql-mono">{formatTime(v)}</span>
              },
              {
                title: '最后运行时长',
                dataIndex: 'last_duration_ms',
                width: 100,
                render: (v: number | null) => <span className="ql-mono">{formatDuration(v)}</span>
              },
              {
                title: '下次运行时间',
                dataIndex: 'next_run_at',
                width: 115,
                render: (v: string | null) =>
                  v ? (
                    <Tooltip title={formatTime(v)}>
                      <span className="ql-mono">{formatRelativeTime(v)}</span>
                    </Tooltip>
                  ) : (
                    '—'
                  )
              },
              {
                title: '状态',
                width: 85,
                render: (_: unknown, t: TaskView) =>
                  t.enabled === 0 ? (
                    <Tag color="default">已禁用</Tag>
                  ) : (
                    statusTag(t.is_running ? 'running' : t.last_status)
                  )
              },
              {
                title: '操作',
                width: 110,
                fixed: 'right',
                render: (_: unknown, t: TaskView) => (
                  <Space size={2}>
                    {t.is_running ? (
                      <Tooltip title="停止">
                        <Button
                          type="text"
                          size="small"
                          danger
                          icon={<StopOutlined />}
                          onClick={async () => {
                            try {
                              await api.killTask(t.id);
                              message.info('已停止');
                              refresh();
                            } catch (err) {
                              message.error(err instanceof ApiError ? err.message : '停止任务失败');
                            }
                          }}
                        />
                      </Tooltip>
                    ) : (
                      <Tooltip title="运行">
                        <Button
                          type="text"
                          size="small"
                          icon={<PlayCircleOutlined />}
                          onClick={async () => {
                            try {
                              const res = await api.runTask(t.id);
                              refresh();
                              onOpenLog(res.run_id, t.name);
                            } catch (err) {
                              message.error(err instanceof ApiError ? err.message : '启动任务失败');
                            }
                          }}
                        />
                      </Tooltip>
                    )}
                    <Tooltip title="日志">
                      <Button
                        type="text"
                        size="small"
                        disabled={!t.active_run_id && !t.last_run_id}
                        icon={<FileTextOutlined />}
                        onClick={() => onOpenLog((t.active_run_id || t.last_run_id)!, t.name)}
                      />
                    </Tooltip>
                    <Dropdown
                      trigger={['click']}
                      menu={{
                        items: [
                          {
                            key: 'edit',
                            icon: <EditOutlined />,
                            label: '编辑',
                            onClick: () => openEdit(t)
                          },
                          {
                            key: 'toggle',
                            icon: <CheckCircleOutlined />,
                            label: t.enabled !== 0 ? '禁用' : '启用',
                            onClick: async () => {
                              try {
                                await api.updateTask(t.id, { enabled: t.enabled === 0 });
                                refresh();
                              } catch (err) {
                                message.error(err instanceof ApiError ? err.message : '操作失败');
                              }
                            }
                          },
                          {
                            key: 'pin',
                            icon: <PushpinOutlined />,
                            label: t.pinned !== 0 ? '取消置顶' : '置顶',
                            onClick: async () => {
                              try {
                                await api.updateTask(t.id, { pinned: t.pinned === 0 });
                                refresh();
                              } catch (err) {
                                message.error(err instanceof ApiError ? err.message : '操作失败');
                              }
                            }
                          },
                          { type: 'divider' },
                          {
                            key: 'delete',
                            icon: <DeleteOutlined />,
                            label: '删除',
                            danger: true,
                            onClick: async () => {
                              try {
                                await api.deleteTask(t.id);
                                message.success('已删除任务');
                                refresh();
                              } catch (err) {
                                message.error(err instanceof ApiError ? err.message : '删除失败');
                              }
                            }
                          }
                        ]
                      }}
                    >
                      <Button type="text" size="small" icon={<MoreOutlined />} />
                    </Dropdown>
                  </Space>
                )
              }
            ]}
          />
        </Card>
      </div>

      <Modal
        title={editing ? '编辑任务' : '创建任务'}
        open={modalOpen}
        onCancel={() => setModalOpen(false)}
        onOk={handleSave}
        destroyOnClose
      >
        <Form form={form} layout="vertical">
          <Form.Item name="name" label="名称" rules={[{ required: true, message: '请输入任务名称' }]}>
            <Input placeholder="例如 每日签到" />
          </Form.Item>
          {!editing && (
            <Form.Item
              name="script_path"
              label="脚本路径（支持 .ts / .js / .sh）"
              rules={[{ required: true, message: '请输入脚本路径' }]}
            >
              <Input className="ql-mono" placeholder="daily/checkin.ts" />
            </Form.Item>
          )}
          <Form.Item name="cron_expr" label="定时规则（5 位分时或 6 位秒级）">
            <Input className="ql-mono" placeholder="0 8 * * *" />
          </Form.Item>
          <Form.Item name="labels" label="标签（逗号分隔，可选）">
            <Input placeholder="签到, 每日" />
          </Form.Item>
          <Form.Item name="timeout_secs" label="超时强杀（秒，0 表示不限，留空使用系统默认）">
            <InputNumber min={0} placeholder="留空使用系统默认超时" style={{ width: '100%' }} />
          </Form.Item>
          {editing && (
            <Form.Item
              name="cron_locked"
              label="锁定名称 / Cron / 超时"
              valuePropName="checked"
              extra="开启后订阅同步或编辑脚本不会覆盖这三项；关闭后下次同步将重新跟随脚本头配置。"
            >
              <Switch />
            </Form.Item>
          )}
        </Form>
      </Modal>
    </div>
  );
}
