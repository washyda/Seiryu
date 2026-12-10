import { useEffect, useState } from 'react';
import {
  App as AntdApp,
  Button,
  Card,
  Form,
  Input,
  Modal,
  Popconfirm,
  Select,
  Space,
  Switch,
  Table,
  Tag,
  Tooltip
} from 'antd';
import {
  DeleteOutlined,
  EditOutlined,
  FileTextOutlined,
  PlayCircleOutlined,
  PlusOutlined,
  ReloadOutlined
} from '@ant-design/icons';
import { api, ApiError } from '../lib/api';
import { formatTime } from '../lib/ansi';
import { useAppTheme } from '../lib/theme';
import type { Subscription } from '../lib/types';
import { statusTag } from '../components/LogDrawer';

export default function SubscriptionsPage() {
  const { message } = AntdApp.useApp();
  const { tableSize } = useAppTheme();
  const [subs, setSubs] = useState<Subscription[]>([]);
  const [loading, setLoading] = useState(true);
  const [search, setSearch] = useState('');
  const [syncingId, setSyncingId] = useState<string | null>(null);
  const [modalOpen, setModalOpen] = useState(false);
  const [editing, setEditing] = useState<Subscription | null>(null);
  const [logSub, setLogSub] = useState<Subscription | null>(null);
  const [form] = Form.useForm();
  const subType = Form.useWatch('sub_type', form);

  const refresh = async () => {
    try {
      setSubs(await api.listSubscriptions());
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '加载订阅失败');
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    refresh();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const openCreate = () => {
    setEditing(null);
    form.resetFields();
    form.setFieldsValue({ sub_type: 'repo', cron_expr: '0 6 * * *', enabled: true });
    setModalOpen(true);
  };

  const openEdit = (s: Subscription) => {
    setEditing(s);
    form.setFieldsValue({
      name: s.name,
      sub_type: s.sub_type,
      url: s.url,
      branch: s.branch,
      whitelist: s.whitelist,
      blacklist: s.blacklist,
      proxy_url: s.proxy_url,
      cron_expr: s.cron_expr || '',
      enabled: s.enabled !== 0
    });
    setModalOpen(true);
  };

  const handleToggleEnabled = async (s: Subscription, enabled: boolean) => {
    try {
      await api.updateSubscription(s.id, { enabled });
      message.success(enabled ? '已启用定时拉取' : '已暂停定时拉取');
      refresh();
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '操作失败');
    }
  };

  const handleSave = async () => {
    const v = await form.validateFields();
    const payload = {
      name: v.name.trim(),
      url: v.url.trim(),
      sub_type: v.sub_type,
      branch: v.branch?.trim() || '',
      whitelist: v.whitelist?.trim() || '',
      blacklist: v.blacklist?.trim() || '',
      proxy_url: v.proxy_url?.trim() || '',
      cron_expr: v.cron_expr?.trim() || null,
      enabled: Boolean(v.enabled)
    };
    try {
      if (editing) {
        await api.updateSubscription(editing.id, payload);
        message.success('已更新');
      } else {
        await api.createSubscription(payload);
        message.success('已创建订阅');
      }
      setModalOpen(false);
      refresh();
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '保存失败');
    }
  };

  const handleSync = async (s: Subscription) => {
    setSyncingId(s.id);
    try {
      const res = await api.syncSubscription(s.id);
      message.success(`同步完成，共同步 ${res.synced_scripts.length} 个脚本`);
      refresh();
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '同步失败');
      refresh();
    } finally {
      setSyncingId(null);
    }
  };

  const handleDelete = async (id: string) => {
    try {
      await api.deleteSubscription(id);
      message.success('已删除');
      refresh();
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '删除订阅失败');
    }
  };

  const filtered = subs.filter(
    (s) =>
      !search.trim() ||
      s.name.toLowerCase().includes(search.toLowerCase()) ||
      s.url.toLowerCase().includes(search.toLowerCase())
  );

  return (
    <div>
      <div className="ql-page-header">
        <h2 className="ql-page-title">订阅管理</h2>
        <Space>
          <Input.Search
            allowClear
            placeholder="请输入名称或链接"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            style={{ width: 240 }}
          />
          <Button icon={<ReloadOutlined />} onClick={refresh} />
          <Button type="primary" icon={<PlusOutlined />} onClick={openCreate}>
            创建订阅
          </Button>
        </Space>
      </div>

      <div className="ql-page-body">
        <Card styles={{ body: { padding: 16 } }}>
          <Table
            size={tableSize}
            rowKey="id"
            loading={loading}
            dataSource={filtered}
            pagination={{ pageSize: 20, showTotal: (t) => `共 ${t} 条` }}
            columns={[
              { title: '名称', dataIndex: 'name', width: 180 },
              {
                title: '类型',
                dataIndex: 'sub_type',
                width: 100,
                render: (v: string) => (
                  <Tag color={v === 'repo' ? 'blue' : 'cyan'}>
                    {v === 'repo' ? '公开仓库' : '单文件'}
                  </Tag>
                )
              },
              {
                title: '链接',
                dataIndex: 'url',
                ellipsis: true,
                render: (v: string) => <span className="ql-mono">{v}</span>
              },
              {
                title: '定时规则',
                dataIndex: 'cron_expr',
                width: 130,
                render: (v: string | null) => <span className="ql-mono">{v || '—'}</span>
              },
              {
                title: '定时开关',
                width: 82,
                render: (_: unknown, s: Subscription) => (
                  <Switch
                    size="small"
                    checked={s.enabled !== 0}
                    onChange={(checked) => handleToggleEnabled(s, checked)}
                  />
                )
              },
              {
                title: '状态',
                width: 90,
                render: (_: unknown, s: Subscription) =>
                  statusTag(syncingId === s.id ? 'syncing' : s.status)
              },
              {
                title: '上次同步',
                dataIndex: 'last_sync_at',
                width: 140,
                render: (v: string | null) => <span className="ql-mono">{formatTime(v)}</span>
              },
              {
                title: '操作',
                width: 140,
                render: (_: unknown, s: Subscription) => (
                  <Space size={2}>
                    <Tooltip title="运行拉取">
                      <Button
                        type="text"
                        size="small"
                        loading={syncingId === s.id}
                        icon={<PlayCircleOutlined />}
                        onClick={() => handleSync(s)}
                      />
                    </Tooltip>
                    <Tooltip title="日志">
                      <Button
                        type="text"
                        size="small"
                        disabled={!s.last_log}
                        icon={<FileTextOutlined />}
                        onClick={() => setLogSub(s)}
                      />
                    </Tooltip>
                    <Tooltip title="编辑">
                      <Button
                        type="text"
                        size="small"
                        icon={<EditOutlined />}
                        onClick={() => openEdit(s)}
                      />
                    </Tooltip>
                    <Popconfirm title="确认删除此订阅？" onConfirm={() => handleDelete(s.id)}>
                      <Button type="text" size="small" danger icon={<DeleteOutlined />} />
                    </Popconfirm>
                  </Space>
                )
              }
            ]}
          />
        </Card>
      </div>

      <Modal
        title={editing ? '编辑订阅' : '创建订阅'}
        open={modalOpen}
        onCancel={() => setModalOpen(false)}
        onOk={handleSave}
        width={560}
        destroyOnClose
      >
        <Form form={form} layout="vertical">
          <Form.Item name="name" label="名称" rules={[{ required: true, message: '请输入名称' }]}>
            <Input placeholder="请输入订阅名称" />
          </Form.Item>
          <Form.Item name="sub_type" label="类型" rules={[{ required: true }]}>
            <Select
              options={[
                { value: 'repo', label: '公开 Git 仓库' },
                { value: 'file', label: '单文件链接' }
              ]}
            />
          </Form.Item>
          <Form.Item name="url" label="链接" rules={[{ required: true, message: '请输入链接' }]}>
            <Input className="ql-mono" placeholder="https://github.com/..." />
          </Form.Item>
          {subType === 'repo' && (
            <Space style={{ width: '100%' }} size={12}>
              <Form.Item name="branch" label="分支" style={{ flex: 1 }}>
                <Input placeholder="main" className="ql-mono" />
              </Form.Item>
              <Form.Item name="whitelist" label="白名单" style={{ flex: 1 }}>
                <Input placeholder="正则" className="ql-mono" />
              </Form.Item>
              <Form.Item name="blacklist" label="黑名单" style={{ flex: 1 }}>
                <Input placeholder="正则" className="ql-mono" />
              </Form.Item>
            </Space>
          )}
          <Form.Item name="proxy_url" label="代理前缀（可选）">
            <Input className="ql-mono" placeholder="https://ghfast.top/" />
          </Form.Item>
          <Form.Item name="cron_expr" label="定时规则（可选）">
            <Input className="ql-mono" placeholder="0 6 * * *" />
          </Form.Item>
          <Form.Item name="enabled" label="启用定时自动拉取" valuePropName="checked">
            <Switch />
          </Form.Item>
        </Form>
      </Modal>

      <Modal
        title={logSub ? `${logSub.name} · 同步日志` : '同步日志'}
        open={Boolean(logSub)}
        onCancel={() => setLogSub(null)}
        footer={null}
        width={620}
      >
        <pre
          className="ql-mono"
          style={{
            background: '#111318',
            color: '#e6edf3',
            padding: 14,
            borderRadius: 6,
            maxHeight: 360,
            overflow: 'auto',
            margin: 0
          }}
        >
          {logSub?.last_log}
        </pre>
      </Modal>
    </div>
  );
}
