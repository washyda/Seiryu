import { useEffect, useMemo, useState } from 'react';
import {
  App as AntdApp,
  Button,
  Card,
  Form,
  Input,
  InputNumber,
  Modal,
  Popconfirm,
  Select,
  Space,
  Switch,
  Table,
  Tabs,
  Tag,
  Tooltip
} from 'antd';
import {
  CopyOutlined,
  DeleteOutlined,
  EditOutlined,
  EyeInvisibleOutlined,
  EyeOutlined,
  PlusOutlined,
  ReloadOutlined
} from '@ant-design/icons';
import { api, ApiError } from '../lib/api';
import { copyText, formatTime, maskSecretValue } from '../lib/ansi';
import { useAppTheme } from '../lib/theme';
import type { EnvMergeRule, EnvVar } from '../lib/types';

export default function EnvsPage() {
  const { message } = AntdApp.useApp();
  const { tableSize } = useAppTheme();
  const [items, setItems] = useState<EnvVar[]>([]);
  const [rules, setRules] = useState<EnvMergeRule[]>([]);
  const [defaultDelimiter, setDefaultDelimiter] = useState('&');
  const [loading, setLoading] = useState(true);
  const [search, setSearch] = useState('');
  const [statusTab, setStatusTab] = useState('all');
  const [selectedRowKeys, setSelectedRowKeys] = useState<React.Key[]>([]);
  const [revealed, setRevealed] = useState<Record<string, boolean>>({});
  const [modalOpen, setModalOpen] = useState(false);
  const [editing, setEditing] = useState<EnvVar | null>(null);
  const [form] = Form.useForm();

  const refresh = async () => {
    try {
      const res = await api.listEnvs();
      setItems(res.items);
      const ids = new Set(res.items.map((row) => row.id));
      setSelectedRowKeys((keys) => keys.filter((key) => ids.has(String(key))));
      setRules(res.merge_rules);
      setDefaultDelimiter(res.default_delimiter);
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '加载失败');
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    refresh();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const multiKeys = useMemo(() => {
    const counts: Record<string, number> = {};
    for (const i of items) {
      if (i.enabled) counts[i.key] = (counts[i.key] || 0) + 1;
    }
    return Object.entries(counts).filter(([, c]) => c > 1);
  }, [items]);

  const filtered = useMemo(() => {
    const q = search.trim().toLowerCase();
    return items.filter((i) => {
      if (statusTab === 'enabled' && i.enabled === 0) return false;
      if (statusTab === 'disabled' && i.enabled !== 0) return false;
      if (!q) return true;
      return i.key.toLowerCase().includes(q) || i.remark.toLowerCase().includes(q);
    });
  }, [items, statusTab, search]);

  const delimiterFor = (key: string) =>
    rules.find((r) => r.key === key)?.delimiter ?? defaultDelimiter;

  const handleBatch = async (action: 'enable' | 'disable' | 'delete') => {
    const ids = selectedRowKeys.map(String);
    if (ids.length === 0) return;
    try {
      const res = await api.batchEnvs(ids, action);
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
    form.setFieldsValue({ sort_order: 0 });
    setModalOpen(true);
  };

  const openEdit = (item: EnvVar) => {
    setEditing(item);
    form.setFieldsValue({
      key: item.key,
      value: item.value,
      remark: item.remark,
      sort_order: item.sort_order
    });
    setModalOpen(true);
  };

  const handleSave = async () => {
    const v = await form.validateFields();
    try {
      if (editing) {
        await api.updateEnv(editing.id, {
          key: v.key.trim(),
          value: v.value,
          remark: v.remark?.trim() || '',
          sort_order: Number(v.sort_order ?? 0)
        });
      } else {
        await api.createEnv({
          key: v.key.trim(),
          value: v.value,
          remark: v.remark?.trim() || '',
          sort_order: Number(v.sort_order ?? 0)
        });
      }
      message.success('已保存');
      setModalOpen(false);
      refresh();
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '保存失败');
    }
  };

  return (
    <div>
      <div className="ql-page-header">
        <h2 className="ql-page-title">环境变量</h2>
        <Space>
          <Input.Search
            allowClear
            placeholder="请输入名称或备注"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            style={{ width: 240 }}
          />
          <Button icon={<ReloadOutlined />} onClick={refresh} />
          <Button type="primary" icon={<PlusOutlined />} onClick={openCreate}>
            创建变量
          </Button>
        </Space>
      </div>

      <div className="ql-page-body">
        {multiKeys.length > 0 && (
          <Card size="small" style={{ marginBottom: 12 }}>
            <Space wrap size={12}>
              <span style={{ fontSize: 12, fontWeight: 500 }}>同名多值合并：</span>
              {multiKeys.map(([k, count]) => (
                <Space key={k} size={6}>
                  <Tag color="blue" className="ql-mono" style={{ margin: 0 }}>
                    {k} ×{count}
                  </Tag>
                  <Select
                    size="small"
                    value={delimiterFor(k)}
                    style={{ width: 88 }}
                    onChange={async (val) => {
                      try {
                        await api.setEnvDelimiter(k, val);
                        message.success('已更新合并符');
                        refresh();
                      } catch (err) {
                        message.error(err instanceof ApiError ? err.message : '更新合并符失败');
                      }
                    }}
                    options={[
                      { value: '&', label: '& 拼接' },
                      { value: '\\n', label: '\\n 换行' },
                      { value: ',', label: ', 逗号' },
                      { value: '@', label: '@ 拼接' }
                    ]}
                  />
                </Space>
              ))}
            </Space>
          </Card>
        )}

        <Card styles={{ body: { padding: '0 16px 16px' } }}>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', flexWrap: 'wrap' }}>
            <Tabs
              activeKey={statusTab}
              onChange={setStatusTab}
              style={{ marginBottom: 8 }}
              items={[
                { key: 'all', label: `全部 (${items.length})` },
                { key: 'enabled', label: `已启用 (${items.filter((i) => i.enabled !== 0).length})` },
                { key: 'disabled', label: `已禁用 (${items.filter((i) => i.enabled === 0).length})` }
              ]}
            />

            {selectedRowKeys.length > 0 && (
              <Space size={8} style={{ marginBottom: 8 }}>
                <span style={{ fontSize: 12, opacity: 0.7 }}>已选 {selectedRowKeys.length} 项：</span>
                <Button size="small" onClick={() => handleBatch('enable')}>
                  批量启用
                </Button>
                <Button size="small" onClick={() => handleBatch('disable')}>
                  批量禁用
                </Button>
                <Popconfirm
                  title={`确认删除选中的 ${selectedRowKeys.length} 个变量？`}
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
            columns={[
              {
                title: '名称',
                dataIndex: 'key',
                width: 200,
                render: (v: string) => <span className="ql-mono">{v}</span>
              },
              {
                title: '值',
                dataIndex: 'value',
                ellipsis: true,
                render: (v: string, item: EnvVar) => (
                  <Space size={4}>
                    <span className="ql-mono">
                      {revealed[item.id] ? v : maskSecretValue(v)}
                    </span>
                    <Tooltip title={revealed[item.id] ? '隐藏' : '查看'}>
                      <Button
                        type="text"
                        size="small"
                        icon={revealed[item.id] ? <EyeInvisibleOutlined /> : <EyeOutlined />}
                        onClick={() =>
                          setRevealed((prev) => ({ ...prev, [item.id]: !prev[item.id] }))
                        }
                      />
                    </Tooltip>
                    <Tooltip title="复制">
                      <Button
                        type="text"
                        size="small"
                        icon={<CopyOutlined />}
                        onClick={async () => {
                          const ok = await copyText(v);
                          if (ok) message.success('已复制');
                          else message.error('复制失败');
                        }}
                      />
                    </Tooltip>
                  </Space>
                )
              },
              { title: '备注', dataIndex: 'remark', width: 160, ellipsis: true },
              {
                title: '更新时间',
                dataIndex: 'updated_at',
                width: 145,
                render: (v: string) => <span className="ql-mono">{formatTime(v)}</span>
              },
              {
                title: '状态',
                width: 80,
                render: (_: unknown, item: EnvVar) => (
                  <Switch
                    size="small"
                    checked={item.enabled !== 0}
                    onChange={async (checked) => {
                      try {
                        await api.updateEnv(item.id, { enabled: checked });
                        refresh();
                      } catch (err) {
                        message.error(err instanceof ApiError ? err.message : '更新状态失败');
                      }
                    }}
                  />
                )
              },
              {
                title: '操作',
                width: 96,
                render: (_: unknown, item: EnvVar) => (
                  <Space size={2}>
                    <Tooltip title="编辑">
                      <Button
                        type="text"
                        size="small"
                        icon={<EditOutlined />}
                        onClick={() => openEdit(item)}
                      />
                    </Tooltip>
                    <Popconfirm
                      title="确认删除此变量？"
                      onConfirm={async () => {
                        try {
                          await api.deleteEnv(item.id);
                          message.success('已删除');
                          refresh();
                        } catch (err) {
                          message.error(err instanceof ApiError ? err.message : '删除失败');
                        }
                      }}
                    >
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
        title={editing ? '编辑变量' : '创建变量'}
        open={modalOpen}
        onCancel={() => setModalOpen(false)}
        onOk={handleSave}
        destroyOnClose
      >
        <Form form={form} layout="vertical">
          <Form.Item name="key" label="名称" rules={[{ required: true, message: '请输入变量名' }]}>
            <Input className="ql-mono" placeholder="JD_COOKIE" />
          </Form.Item>
          <Form.Item name="value" label="值" rules={[{ required: true, message: '请输入变量值' }]}>
            <Input.TextArea rows={3} className="ql-mono" />
          </Form.Item>
          <Space style={{ width: '100%' }} size={12}>
            <Form.Item name="remark" label="备注" style={{ flex: 2 }}>
              <Input placeholder="可选备注" />
            </Form.Item>
            <Form.Item name="sort_order" label="排序" style={{ flex: 1 }}>
              <InputNumber style={{ width: '100%' }} />
            </Form.Item>
          </Space>
        </Form>
      </Modal>
    </div>
  );
}
