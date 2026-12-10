import { useEffect, useState } from 'react';
import {
  Alert,
  App as AntdApp,
  Button,
  Card,
  Checkbox,
  Col,
  Descriptions,
  Divider,
  Form,
  Input,
  InputNumber,
  List,
  Modal,
  Popconfirm,
  QRCode,
  Radio,
  Row,
  Select,
  Space,
  Switch,
  Table,
  Tabs,
  Tag
} from 'antd';
import {
  CopyOutlined,
  DeleteOutlined,
  DesktopOutlined,
  DownloadOutlined,
  EditOutlined,
  MinusCircleOutlined,
  MoonOutlined,
  PlusOutlined,
  SafetyOutlined,
  SendOutlined,
  SunOutlined
} from '@ant-design/icons';
import { api, ApiError } from '../lib/api';
import { copyText, formatBytes, formatTime } from '../lib/ansi';
import { useAppTheme, type ListDensity, type ThemeMode } from '../lib/theme';
import type {
  ApiApp,
  AuthResponse,
  LoginLog,
  NotificationChannelView,
  SmtpConfig,
  SystemInfoResponse,
  UserPublic,
  WebhookConfig
} from '../lib/types';

interface SettingsPageProps {
  user: UserPublic;
  onUserUpdated: (res: AuthResponse) => void;
}

const NOTIFY_PRESETS = [
  { id: 'smtp', label: '电子邮件 (SMTP)', kind: 'smtp' as const, name: 'SMTP 邮件通知', url: '', tpl: '' },
  {
    id: 'telegram',
    label: 'Telegram 机器人',
    kind: 'webhook' as const,
    name: 'Telegram',
    url: 'https://api.telegram.org/bot<BOT_TOKEN>/sendMessage',
    tpl: '{"chat_id":"<CHAT_ID>","text":"{{title}}\\n\\n{{content}}"}'
  },
  {
    id: 'bark',
    label: 'Bark',
    kind: 'webhook' as const,
    name: 'Bark',
    url: 'https://api.day.app/<BARK_KEY>',
    tpl: '{"title":"{{title}}","body":"{{content}}","group":"Seiryu"}'
  },
  {
    id: 'dingtalk',
    label: '钉钉机器人',
    kind: 'webhook' as const,
    name: '钉钉机器人',
    url: 'https://oapi.dingtalk.com/robot/send?access_token=<TOKEN>',
    tpl: '{"msgtype":"markdown","markdown":{"title":"{{title}}","text":"### {{title}}\\n\\n{{content}}"}}'
  },
  {
    id: 'wecom',
    label: '企业微信机器人',
    kind: 'webhook' as const,
    name: '企业微信',
    url: 'https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=<KEY>',
    tpl: '{"msgtype":"markdown","markdown":{"content":"### {{title}}\\n{{content}}"}}'
  },
  {
    id: 'feishu',
    label: '飞书机器人',
    kind: 'webhook' as const,
    name: '飞书机器人',
    url: 'https://open.feishu.cn/open-apis/bot/v2/hook/<HOOK_ID>',
    tpl: '{"msg_type":"text","content":{"text":"{{title}}\\n\\n{{content}}"}}'
  },
  {
    id: 'serverchan',
    label: 'Server酱',
    kind: 'webhook' as const,
    name: 'Server酱',
    url: 'https://sctapi.ftqq.com/<SendKey>.send',
    tpl: '{"title":"{{title}}","desp":"{{content}}"}'
  },
  {
    id: 'pushplus',
    label: 'PushPlus',
    kind: 'webhook' as const,
    name: 'PushPlus',
    url: 'https://www.pushplus.plus/send',
    tpl: '{"token":"<TOKEN>","title":"{{title}}","content":"{{content}}"}'
  },
  {
    id: 'webhook',
    label: '自定义 Webhook',
    kind: 'webhook' as const,
    name: '自定义 Webhook',
    url: 'https://example.com/webhook',
    tpl: ''
  }
];

const SCOPE_OPTIONS = [
  { value: 'tasks', label: '定时任务' },
  { value: 'subscriptions', label: '订阅管理' },
  { value: 'envs', label: '环境变量' },
  { value: 'config', label: '配置文件' },
  { value: 'scripts', label: '脚本管理' },
  { value: 'deps', label: '依赖管理' },
  { value: 'logs', label: '日志管理' },
  { value: 'system', label: '系统设置' }
];

const NGINX_SNIPPET = `# 在 Seiryu 容器/进程中配置 SEIRYU_TRUSTED_PROXIES=127.0.0.1/8,::1 以安全识别真实客户端 IP
location /api/v1/ws/ {
    proxy_pass http://127.0.0.1:5700;
    proxy_http_version 1.1;
    proxy_set_header Upgrade $http_upgrade;
    proxy_set_header Connection "upgrade";
    proxy_set_header Host $host;
    proxy_set_header X-Real-IP $remote_addr;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_read_timeout 3600s;
    proxy_buffering off;
}
location / {
    proxy_pass http://127.0.0.1:5700;
    proxy_set_header Host $host;
    proxy_set_header X-Real-IP $remote_addr;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
}`;

export default function SettingsPage({ user, onUserUpdated }: SettingsPageProps) {
  const { message } = AntdApp.useApp();
  const { mode, setMode, density, tableSize, setDensity } = useAppTheme();

  const [sysInfo, setSysInfo] = useState<SystemInfoResponse | null>(null);
  const [channels, setChannels] = useState<NotificationChannelView[]>([]);
  const [apps, setApps] = useState<ApiApp[]>([]);
  const [loginLogs, setLoginLogs] = useState<LoginLog[]>([]);
  const [twofaEnabled, setTwofaEnabled] = useState(false);
  const [twofaSetup, setTwofaSetup] = useState<{ secret: string; otpauth_uri: string } | null>(null);
  const [twofaSetupPw, setTwofaSetupPw] = useState('');
  const [twofaCode, setTwofaCode] = useState('');
  const [twofaDisablePw, setTwofaDisablePw] = useState('');

  // App modal
  const [appModalOpen, setAppModalOpen] = useState(false);
  const [editingAppId, setEditingAppId] = useState<string | null>(null);
  const [revealedToken, setRevealedToken] = useState<{ name: string; token: string } | null>(null);
  const [appForm] = Form.useForm();

  // Notify form
  const [editingChId, setEditingChId] = useState<string | null>(null);
  const [testingId, setTestingId] = useState<string | null>(null);
  const [notifyForm] = Form.useForm();
  const notifyKind = Form.useWatch('kind', notifyForm) || 'smtp';

  // Other forms
  const [userForm] = Form.useForm();
  const [pwForm] = Form.useForm();
  const [otherForm] = Form.useForm();

  const [showNginx, setShowNginx] = useState(false);

  const refreshAll = async () => {
    try {
      const [info, chs, st, appList, logs, tfa] = await Promise.all([
        api.systemInfo(),
        api.listChannels(),
        api.getSettings(),
        api.listApps(),
        api.listLoginLogs(),
        api.twofaStatus()
      ]);
      setSysInfo(info);
      setChannels(chs);
      setApps(appList);
      setLoginLogs(logs);
      setTwofaEnabled(tfa.enabled);
      if (st.list_density === 'comfortable' || st.list_density === 'compact') {
        setDensity(st.list_density as ListDensity);
      }
      userForm.setFieldsValue({ new_username: user.username });
      otherForm.setFieldsValue({
        log_retention_days: Number(st.log_retention_days ?? 30),
        default_timeout_secs: Number(st.default_timeout_secs ?? 300),
        default_env_delimiter: st.default_env_delimiter || '&',
        npm_registry: st.npm_registry || ''
      });
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '加载系统设置失败');
    }
  };

  useEffect(() => {
    resetNotifyForm();
    refreshAll();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const resetNotifyForm = () => {
    setEditingChId(null);
    notifyForm.setFieldsValue({
      preset: 'smtp',
      kind: 'smtp',
      name: 'SMTP 邮件通知',
      enabled: true,
      on_failure: true,
      on_success: false,
      host: 'smtp.qq.com',
      port: 465,
      tls_mode: 'ssl',
      username: '',
      password: '',
      from: '',
      to: '',
      url: '',
      method: 'POST',
      header_rows: [],
      body_template: ''
    });
  };

  const applyPreset = (presetId: string) => {
    const p = NOTIFY_PRESETS.find((x) => x.id === presetId);
    if (!p) return;
    notifyForm.setFieldsValue({
      preset: p.id,
      kind: p.kind,
      name: editingChId ? notifyForm.getFieldValue('name') : p.name,
      url: p.url,
      method: 'POST',
      body_template: p.tpl
    });
  };

  const editChannel = (ch: NotificationChannelView) => {
    setEditingChId(ch.id);
    if (ch.kind === 'smtp') {
      const cfg = ch.config as SmtpConfig;
      notifyForm.setFieldsValue({
        preset: 'smtp',
        kind: 'smtp',
        name: ch.name,
        enabled: ch.enabled,
        on_failure: ch.on_failure,
        on_success: ch.on_success,
        host: cfg.host,
        port: cfg.port,
        tls_mode: cfg.tls_mode,
        username: cfg.username,
        password: cfg.password,
        from: cfg.from,
        to: (cfg.to || []).join(', ')
      });
    } else {
      const cfg = ch.config as WebhookConfig;
      const headerRows = Object.entries(cfg.headers || {}).map(([key, value]) => ({ key, value }));
      notifyForm.setFieldsValue({
        preset: 'webhook',
        kind: 'webhook',
        name: ch.name,
        enabled: ch.enabled,
        on_failure: ch.on_failure,
        on_success: ch.on_success,
        url: cfg.url,
        method: cfg.method || 'POST',
        header_rows: headerRows,
        body_template: cfg.body_template || ''
      });
    }
  };

  const saveChannel = async () => {
    const v = await notifyForm.validateFields();
    const config: Record<string, unknown> =
      v.kind === 'smtp'
        ? {
            host: v.host.trim(),
            port: Number(v.port),
            tls_mode: v.tls_mode,
            username: v.username?.trim() || '',
            password: v.password || '',
            from: v.from.trim(),
            to: String(v.to || '')
              .split(/[,;\n]/)
              .map((s) => s.trim())
              .filter(Boolean)
          }
        : {
            url: v.url.trim(),
            method: v.method || 'POST',
            headers: Object.fromEntries(
              ((v.header_rows as Array<{ key?: string; value?: string }>) || [])
                .map((row) => [row?.key?.trim() || '', row?.value ?? ''])
                .filter(([k]) => Boolean(k))
            ),
            body_template: v.body_template?.trim() || null
          };

    try {
      if (editingChId) {
        await api.updateChannel(editingChId, {
          name: v.name.trim(),
          enabled: Boolean(v.enabled),
          on_failure: Boolean(v.on_failure),
          on_success: Boolean(v.on_success),
          config
        });
      } else {
        await api.createChannel({
          name: v.name.trim(),
          kind: v.kind,
          enabled: Boolean(v.enabled),
          on_failure: Boolean(v.on_failure),
          on_success: Boolean(v.on_success),
          config
        });
      }
      message.success('通知设置已保存');
      setChannels(await api.listChannels());
      resetNotifyForm();
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '保存失败');
    }
  };

  const handleThemeChange = async (next: ThemeMode) => {
    setMode(next);
    try {
      await api.updateSettings({ theme: next });
    } catch {
      // ignore
    }
  };

  const handleDensityChange = async (next: ListDensity) => {
    setDensity(next);
    try {
      await api.updateSettings({ list_density: next });
    } catch {
      // ignore
    }
  };

  const openEditAppModal = (app: ApiApp) => {
    setEditingAppId(app.id);
    const parsedScopes =
      !app.scopes || app.scopes.trim().toLowerCase() === 'all'
        ? SCOPE_OPTIONS.map((o) => o.value)
        : app.scopes
            .split(',')
            .map((s) => s.trim())
            .filter(Boolean);
    appForm.setFieldsValue({
      name: app.name,
      scopes: parsedScopes
    });
    setAppModalOpen(true);
  };

  const handleExportBackup = async () => {
    try {
      const data = await api.exportBackup();
      const blob = new Blob([JSON.stringify(data, null, 2)], { type: 'application/json' });
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = url;
      a.download = `seiryu-backup-${new Date().toISOString().slice(0, 10)}.json`;
      a.click();
      URL.revokeObjectURL(url);
      message.success('已导出备份文件');
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '导出失败');
    }
  };

  return (
    <div>
      <div className="ql-page-header">
        <h2 className="ql-page-title">系统设置</h2>
      </div>

      <div className="ql-page-body">
        <Card styles={{ body: { padding: '0 24px 24px' } }}>
          <Tabs
            defaultActiveKey="security"
            items={[
              {
                key: 'security',
                label: '安全设置',
                children: (
                  <Row gutter={[32, 24]}>
                    <Col xs={24} lg={12}>
                      <Form
                        form={userForm}
                        layout="vertical"
                        onFinish={async (v) => {
                          try {
                            const res = await api.changeUsername(v.new_username.trim(), v.password);
                            onUserUpdated(res);
                            userForm.setFieldValue('password', '');
                            message.success('用户名已修改');
                          } catch (err) {
                            message.error(err instanceof ApiError ? err.message : '修改失败');
                          }
                        }}
                      >
                        <div style={{ fontWeight: 600, marginBottom: 12 }}>修改用户名</div>
                        <Row gutter={12}>
                          <Col span={12}>
                            <Form.Item name="new_username" label="用户名" rules={[{ required: true, min: 2 }]}>
                              <Input />
                            </Form.Item>
                          </Col>
                          <Col span={12}>
                            <Form.Item name="password" label="当前密码" rules={[{ required: true }]}>
                              <Input.Password />
                            </Form.Item>
                          </Col>
                        </Row>
                        <Button type="primary" htmlType="submit">
                          保存
                        </Button>
                      </Form>

                      <Divider />

                      <Form
                        form={pwForm}
                        layout="vertical"
                        onFinish={async (v) => {
                          if (v.new_password !== v.confirm) {
                            message.error('两次输入的新密码不一致');
                            return;
                          }
                          try {
                            await api.changePassword(v.current_password, v.new_password);
                            pwForm.resetFields();
                            message.success('密码已修改');
                          } catch (err) {
                            message.error(err instanceof ApiError ? err.message : '修改失败');
                          }
                        }}
                      >
                        <div style={{ fontWeight: 600, marginBottom: 12 }}>修改密码</div>
                        <Form.Item name="current_password" label="当前密码" rules={[{ required: true }]}>
                          <Input.Password />
                        </Form.Item>
                        <Row gutter={12}>
                          <Col span={12}>
                            <Form.Item name="new_password" label="新密码" rules={[{ required: true, min: 6 }]}>
                              <Input.Password />
                            </Form.Item>
                          </Col>
                          <Col span={12}>
                            <Form.Item name="confirm" label="确认新密码" rules={[{ required: true }]}>
                              <Input.Password />
                            </Form.Item>
                          </Col>
                        </Row>
                        <Button type="primary" htmlType="submit">
                          保存
                        </Button>
                      </Form>
                    </Col>

                    <Col xs={24} lg={12}>
                      <Card
                        size="small"
                        title={
                          <Space>
                            <SafetyOutlined />
                            <span>两步验证 (2FA)</span>
                            <Tag color={twofaEnabled ? 'success' : 'default'}>
                              {twofaEnabled ? '已开启' : '未开启'}
                            </Tag>
                          </Space>
                        }
                      >
                        {twofaEnabled ? (
                          <Space direction="vertical" style={{ width: '100%' }}>
                            <Input.Password
                              placeholder="输入当前密码以关闭两步验证"
                              value={twofaDisablePw}
                              onChange={(e) => setTwofaDisablePw(e.target.value)}
                            />
                            <Button
                              danger
                              onClick={async () => {
                                try {
                                  await api.twofaDisable(twofaDisablePw);
                                    setTwofaEnabled(false);
                                    setTwofaDisablePw('');
                                    message.success('已关闭两步验证，其他旧会话已失效');
                                } catch (err) {
                                  message.error(err instanceof ApiError ? err.message : '操作失败');
                                }
                              }}
                            >
                              关闭两步验证
                            </Button>
                          </Space>
                        ) : twofaSetup ? (
                          <Space direction="vertical" style={{ width: '100%' }} size={12}>
                            <div style={{ display: 'flex', justifyContent: 'center', padding: '4px 0' }}>
                              <QRCode value={twofaSetup.otpauth_uri} size={160} />
                            </div>
                            <div>
                              <div style={{ fontSize: 12, marginBottom: 4, opacity: 0.7 }}>
                                使用验证器扫码或手动输入密钥（Google / Microsoft Authenticator）
                              </div>
                              <Space.Compact style={{ width: '100%' }}>
                                <Input readOnly value={twofaSetup.secret} className="ql-mono" />
                                <Button
                                  icon={<CopyOutlined />}
                                  onClick={async () => {
                                    const ok = await copyText(twofaSetup.secret);
                                    if (ok) message.success('已复制密钥');
                                    else message.error('复制失败');
                                  }}
                                >
                                  复制
                                </Button>
                              </Space.Compact>
                            </div>
                            <Space.Compact style={{ width: '100%' }}>
                              <Input
                                maxLength={6}
                                className="ql-mono"
                                placeholder="输入 6 位动态验证码"
                                value={twofaCode}
                                onChange={(e) => setTwofaCode(e.target.value)}
                              />
                              <Button
                                type="primary"
                                onClick={async () => {
                                  if (!twofaSetupPw) {
                                    setTwofaSetup(null);
                                    setTwofaCode('');
                                    message.warning('请重新输入当前登录密码');
                                    return;
                                  }
                                  try {
                                    await api.twofaEnable(twofaCode.trim(), twofaSetupPw);
                                    setTwofaEnabled(true);
                                    setTwofaSetup(null);
                                    setTwofaSetupPw('');
                                    setTwofaCode('');
                                    message.success('已开启两步验证，其他旧会话已失效');
                                  } catch (err) {
                                    message.error(err instanceof ApiError ? err.message : '验证失败');
                                  }
                                }}
                              >
                                确认激活
                              </Button>
                            </Space.Compact>
                            <Button
                              size="small"
                              onClick={() => {
                                setTwofaSetup(null);
                                setTwofaSetupPw('');
                                setTwofaCode('');
                              }}
                            >
                              取消
                            </Button>
                          </Space>
                        ) : (
                          <Space direction="vertical" style={{ width: '100%' }}>
                            <Input.Password
                              placeholder="输入当前密码以开启两步验证"
                              value={twofaSetupPw}
                              onChange={(e) => setTwofaSetupPw(e.target.value)}
                            />
                            <Button
                              onClick={async () => {
                                if (!twofaSetupPw) {
                                  message.warning('请先输入当前密码');
                                  return;
                                }
                                try {
                                  setTwofaSetup(await api.twofaSetup(twofaSetupPw));
                                } catch (err) {
                                  message.error(err instanceof ApiError ? err.message : '生成密钥失败');
                                }
                              }}
                            >
                              开启两步验证
                            </Button>
                          </Space>
                        )}
                      </Card>
                    </Col>
                  </Row>
                )
              },
              {
                key: 'apps',
                label: '应用设置',
                children: (
                  <Space direction="vertical" style={{ width: '100%' }} size={12}>
                    <div style={{ display: 'flex', justifyContent: 'flex-end' }}>
                      <Button
                        type="primary"
                        icon={<PlusOutlined />}
                        onClick={() => {
                          setEditingAppId(null);
                          appForm.resetFields();
                          appForm.setFieldsValue({
                            scopes: SCOPE_OPTIONS.map((o) => o.value)
                          });
                          setAppModalOpen(true);
                        }}
                      >
                        创建应用
                      </Button>
                    </div>

                    {revealedToken && (
                      <Alert
                        type="success"
                        showIcon
                        closable
                        onClose={() => setRevealedToken(null)}
                        message={`应用「${revealedToken.name}」的 API 密钥（仅显示一次）`}
                        description={
                          <Space>
                            <code className="ql-mono">{revealedToken.token}</code>
                            <Button
                              size="small"
                              icon={<CopyOutlined />}
                              onClick={async () => {
                                const ok = await copyText(revealedToken.token);
                                if (ok) message.success('已复制');
                                else message.error('复制失败');
                              }}
                            >
                              复制
                            </Button>
                          </Space>
                        }
                      />
                    )}

                    <Table
                      size={tableSize}
                      rowKey="id"
                      pagination={false}
                      dataSource={apps}
                      columns={[
                        { title: '名称', dataIndex: 'name', width: 160 },
                        {
                          title: 'Client ID / Secret',
                          dataIndex: 'token_prefix',
                          render: (v: string) => <span className="ql-mono">{v}</span>
                        },
                        { title: '权限', dataIndex: 'scopes', render: (v: string) => <Tag>{v}</Tag> },
                        {
                          title: '最近调用',
                          dataIndex: 'last_used_at',
                          width: 150,
                          render: (v: string | null) => <span className="ql-mono">{formatTime(v)}</span>
                        },
                        {
                          title: '状态',
                          width: 80,
                          render: (_: unknown, app: ApiApp) => (
                            <Switch
                              size="small"
                              checked={app.enabled !== 0}
                              onChange={async (checked) => {
                                try {
                                  await api.updateApp(app.id, { enabled: checked });
                                  setApps(await api.listApps());
                                } catch (err) {
                                  message.error(err instanceof ApiError ? err.message : '更新应用状态失败');
                                }
                              }}
                            />
                          )
                        },
                        {
                          title: '操作',
                          width: 180,
                          render: (_: unknown, app: ApiApp) => (
                            <Space size={4}>
                              <Button
                                type="link"
                                size="small"
                                onClick={() => openEditAppModal(app)}
                              >
                                编辑
                              </Button>
                              <Popconfirm
                                title="确认重置密钥？旧密钥将立即失效。"
                                onConfirm={async () => {
                                  try {
                                    const res = await api.resetAppSecret(app.id);
                                    setRevealedToken({ name: res.app.name, token: res.api_token });
                                    setApps(await api.listApps());
                                  } catch (err) {
                                    message.error(err instanceof ApiError ? err.message : '重置密钥失败');
                                  }
                                }}
                              >
                                <Button type="link" size="small">
                                  重置
                                </Button>
                              </Popconfirm>
                              <Popconfirm
                                title="确认删除此应用？"
                                onConfirm={async () => {
                                  try {
                                    await api.deleteApp(app.id);
                                    setApps(await api.listApps());
                                  } catch (err) {
                                    message.error(err instanceof ApiError ? err.message : '删除应用失败');
                                  }
                                }}
                              >
                                <Button type="link" size="small" danger>
                                  删除
                                </Button>
                              </Popconfirm>
                            </Space>
                          )
                        }
                      ]}
                    />
                  </Space>
                )
              },
              {
                key: 'notify',
                label: '通知设置',
                children: (
                  <Row gutter={[24, 24]}>
                    <Col xs={24} lg={14}>
                      <Form form={notifyForm} layout="vertical">
                        <Row gutter={12}>
                          {!editingChId && (
                            <Col span={12}>
                              <Form.Item name="preset" label="通知方式">
                                <Select
                                  onChange={applyPreset}
                                  options={NOTIFY_PRESETS.map((p) => ({
                                    value: p.id,
                                    label: p.label
                                  }))}
                                />
                              </Form.Item>
                            </Col>
                          )}
                          <Col span={editingChId ? 24 : 12}>
                            <Form.Item name="name" label="渠道名称" rules={[{ required: true }]}>
                              <Input />
                            </Form.Item>
                          </Col>
                        </Row>
                        <Form.Item name="kind" hidden>
                          <Input />
                        </Form.Item>

                        <Space size={24} style={{ marginBottom: 16 }}>
                          <Form.Item name="enabled" valuePropName="checked" noStyle>
                            <Checkbox>启用</Checkbox>
                          </Form.Item>
                          <Form.Item name="on_failure" valuePropName="checked" noStyle>
                            <Checkbox>失败 / 超时通知</Checkbox>
                          </Form.Item>
                          <Form.Item name="on_success" valuePropName="checked" noStyle>
                            <Checkbox>成功通知</Checkbox>
                          </Form.Item>
                        </Space>

                        {notifyKind === 'smtp' ? (
                          <>
                            <Row gutter={12}>
                              <Col span={16}>
                                <Form.Item name="host" label="SMTP 服务器" rules={[{ required: true }]}>
                                  <Input className="ql-mono" placeholder="smtp.qq.com" />
                                </Form.Item>
                              </Col>
                              <Col span={8}>
                                <Form.Item name="port" label="端口" rules={[{ required: true }]}>
                                  <InputNumber style={{ width: '100%' }} />
                                </Form.Item>
                              </Col>
                            </Row>
                            <Row gutter={12}>
                              <Col span={8}>
                                <Form.Item name="tls_mode" label="加密方式">
                                  <Select
                                    options={[
                                      { value: 'ssl', label: 'SSL (465)' },
                                      { value: 'starttls', label: 'STARTTLS (587)' },
                                      { value: 'none', label: '无加密' }
                                    ]}
                                  />
                                </Form.Item>
                              </Col>
                              <Col span={8}>
                                <Form.Item name="username" label="账号">
                                  <Input className="ql-mono" />
                                </Form.Item>
                              </Col>
                              <Col span={8}>
                                <Form.Item name="password" label="密码 / 授权码">
                                  <Input.Password placeholder="留空不变" />
                                </Form.Item>
                              </Col>
                            </Row>
                            <Row gutter={12}>
                              <Col span={12}>
                                <Form.Item name="from" label="发件人" rules={[{ required: true }]}>
                                  <Input className="ql-mono" placeholder="Seiryu <bot@qq.com>" />
                                </Form.Item>
                              </Col>
                              <Col span={12}>
                                <Form.Item name="to" label="收件人（逗号分隔）" rules={[{ required: true }]}>
                                  <Input className="ql-mono" placeholder="you@qq.com" />
                                </Form.Item>
                              </Col>
                            </Row>
                          </>
                        ) : (
                          <>
                            <Row gutter={12}>
                              <Col span={18}>
                                <Form.Item name="url" label="Webhook URL" rules={[{ required: true }]}>
                                  <Input className="ql-mono" />
                                </Form.Item>
                              </Col>
                              <Col span={6}>
                                <Form.Item name="method" label="方法">
                                  <Select
                                    options={[
                                      { value: 'POST', label: 'POST' },
                                      { value: 'PUT', label: 'PUT' }
                                    ]}
                                  />
                                </Form.Item>
                              </Col>
                            </Row>
                            <Form.Item label="自定义请求头 (Headers)">
                              <Form.List name="header_rows">
                                {(fields, { add, remove }) => (
                                  <Space direction="vertical" style={{ width: '100%' }} size={8}>
                                    {fields.map(({ key, name, ...restField }) => (
                                      <Space key={key} style={{ display: 'flex' }} align="baseline">
                                        <Form.Item
                                          {...restField}
                                          name={[name, 'key']}
                                          style={{ marginBottom: 0, flex: 1 }}
                                        >
                                          <Input className="ql-mono" placeholder="Header 名称，如 Authorization" />
                                        </Form.Item>
                                        <Form.Item
                                          {...restField}
                                          name={[name, 'value']}
                                          style={{ marginBottom: 0, flex: 1 }}
                                        >
                                          <Input className="ql-mono" placeholder="Header 值" />
                                        </Form.Item>
                                        <MinusCircleOutlined onClick={() => remove(name)} />
                                      </Space>
                                    ))}
                                    <Button
                                      type="dashed"
                                      size="small"
                                      onClick={() => add({ key: '', value: '' })}
                                      icon={<PlusOutlined />}
                                    >
                                      添加请求头
                                    </Button>
                                  </Space>
                                )}
                              </Form.List>
                            </Form.Item>
                            <Form.Item name="body_template" label="Body 模板（支持 {{title}} / {{content}}）">
                              <Input.TextArea rows={3} className="ql-mono" />
                            </Form.Item>
                          </>
                        )}

                        <Space>
                          <Button type="primary" onClick={saveChannel}>
                            {editingChId ? '更新渠道' : '保存'}
                          </Button>
                          {editingChId && <Button onClick={resetNotifyForm}>取消编辑</Button>}
                        </Space>
                      </Form>
                    </Col>

                    <Col xs={24} lg={10}>
                      <Card size="small" title={`已配置渠道 (${channels.length})`}>
                        <List
                          size="small"
                          dataSource={channels}
                          locale={{ emptyText: '暂未配置通知渠道' }}
                          renderItem={(ch) => (
                            <List.Item
                              actions={[
                                <Button
                                  key="test"
                                  type="link"
                                  size="small"
                                  loading={testingId === ch.id}
                                  icon={<SendOutlined />}
                                  onClick={async () => {
                                    setTestingId(ch.id);
                                    try {
                                      await api.testChannel(ch.id);
                                      message.success('测试通知发送成功');
                                    } catch (err) {
                                      message.error(err instanceof ApiError ? err.message : '发送失败');
                                    } finally {
                                      setTestingId(null);
                                    }
                                  }}
                                >
                                  测试
                                </Button>,
                                <Button
                                  key="edit"
                                  type="text"
                                  size="small"
                                  icon={<EditOutlined />}
                                  onClick={() => editChannel(ch)}
                                />,
                                <Popconfirm
                                  key="del"
                                  title="删除此渠道？"
                                  onConfirm={async () => {
                                    try {
                                      await api.deleteChannel(ch.id);
                                      if (editingChId === ch.id) resetNotifyForm();
                                      setChannels(await api.listChannels());
                                    } catch (err) {
                                      message.error(err instanceof ApiError ? err.message : '删除通知渠道失败');
                                    }
                                  }}
                                >
                                  <Button type="text" size="small" danger icon={<DeleteOutlined />} />
                                </Popconfirm>
                              ]}
                            >
                              <List.Item.Meta
                                title={
                                  <Space size={6}>
                                    <span>{ch.name}</span>
                                    <Tag color={ch.enabled ? 'success' : 'default'}>
                                      {ch.kind === 'smtp' ? 'SMTP' : 'Webhook'}
                                    </Tag>
                                  </Space>
                                }
                                description={
                                  [
                                    ch.on_failure ? '失败通知' : '',
                                    ch.on_success ? '成功通知' : ''
                                  ]
                                    .filter(Boolean)
                                    .join(' · ') || '仅脚本调用'
                                }
                              />
                            </List.Item>
                          )}
                        />
                      </Card>
                    </Col>
                  </Row>
                )
              },
              {
                key: 'login-logs',
                label: '登录日志',
                children: (
                  <Space direction="vertical" style={{ width: '100%' }} size={12}>
                    <div style={{ display: 'flex', justifyContent: 'flex-end' }}>
                      <Popconfirm
                        title="确认清空全部登录日志？"
                        onConfirm={async () => {
                          try {
                            await api.clearLoginLogs();
                            setLoginLogs([]);
                            message.success('已清空');
                          } catch (err) {
                            message.error(err instanceof ApiError ? err.message : '清空登录日志失败');
                          }
                        }}
                      >
                        <Button>清空日志</Button>
                      </Popconfirm>
                    </div>
                    <Table
                      size={tableSize}
                      rowKey="id"
                      dataSource={loginLogs}
                      pagination={{ pageSize: 20, showTotal: (t) => `共 ${t} 条` }}
                      columns={[
                        {
                          title: '登录时间',
                          dataIndex: 'created_at',
                          width: 155,
                          render: (v: string) => <span className="ql-mono">{formatTime(v)}</span>
                        },
                        { title: '用户名', dataIndex: 'username', width: 120 },
                        {
                          title: '登录地址',
                          dataIndex: 'ip',
                          width: 140,
                          render: (v: string) => <span className="ql-mono">{v}</span>
                        },
                        {
                          title: '状态',
                          dataIndex: 'status',
                          width: 90,
                          render: (s: string) =>
                            s === 'success' ? (
                              <Tag color="success">成功</Tag>
                            ) : s === 'rate_limited' ? (
                              <Tag color="warning">限流</Tag>
                            ) : (
                              <Tag color="error">失败</Tag>
                            )
                        },
                        {
                          title: '登录设备',
                          dataIndex: 'user_agent',
                          ellipsis: true,
                          render: (v: string) => <span className="ql-mono">{v || '—'}</span>
                        }
                      ]}
                    />
                  </Space>
                )
              },
              {
                key: 'other',
                label: '其他设置',
                children: (
                  <div style={{ maxWidth: 580 }}>
                    <Form
                      form={otherForm}
                      layout="vertical"
                      onFinish={async (v) => {
                        try {
                          await api.updateSettings({
                            log_retention_days: Number(v.log_retention_days),
                            default_timeout_secs: Number(v.default_timeout_secs),
                            default_env_delimiter: v.default_env_delimiter,
                            npm_registry: v.npm_registry || '',
                            theme: mode,
                            list_density: density
                          });
                          message.success('设置已保存');
                        } catch (err) {
                          message.error(err instanceof ApiError ? err.message : '保存失败');
                        }
                      }}
                    >
                      <Form.Item label="主题">
                        <Radio.Group
                          value={mode}
                          onChange={(e) => handleThemeChange(e.target.value as ThemeMode)}
                          optionType="button"
                          buttonStyle="solid"
                        >
                          <Radio.Button value="light">
                            <SunOutlined /> 浅色
                          </Radio.Button>
                          <Radio.Button value="dark">
                            <MoonOutlined /> 暗黑
                          </Radio.Button>
                          <Radio.Button value="system">
                            <DesktopOutlined /> 跟随系统
                          </Radio.Button>
                        </Radio.Group>
                      </Form.Item>

                      <Form.Item label="列表密度">
                        <Radio.Group
                          value={density}
                          onChange={(e) => handleDensityChange(e.target.value as ListDensity)}
                          optionType="button"
                          buttonStyle="solid"
                        >
                          <Radio.Button value="comfortable">舒适</Radio.Button>
                          <Radio.Button value="compact">紧凑</Radio.Button>
                        </Radio.Group>
                      </Form.Item>

                      <Row gutter={16}>
                        <Col span={12}>
                          <Form.Item name="log_retention_days" label="日志删除频率（天，0 不删）">
                            <InputNumber min={0} style={{ width: '100%' }} />
                          </Form.Item>
                        </Col>
                        <Col span={12}>
                          <Form.Item name="default_timeout_secs" label="默认任务超时（秒）">
                            <InputNumber min={0} style={{ width: '100%' }} />
                          </Form.Item>
                        </Col>
                      </Row>

                      <Form.Item name="default_env_delimiter" label="环境变量默认合并符">
                        <Select
                          options={[
                            { value: '&', label: '& (青龙默认)' },
                            { value: '\\n', label: '\\n (换行)' }
                          ]}
                        />
                      </Form.Item>

                      <Form.Item
                        name="npm_registry"
                        label={
                          <Space>
                            <span>NodeJs / Bun 镜像源 (NPM_CONFIG_REGISTRY)</span>
                            <Button
                              type="link"
                              size="small"
                              style={{ padding: 0 }}
                              onClick={() =>
                                otherForm.setFieldValue(
                                  'npm_registry',
                                  'https://registry.npmmirror.com'
                                )
                              }
                            >
                              淘宝源
                            </Button>
                            <Button
                              type="link"
                              size="small"
                              style={{ padding: 0 }}
                              onClick={() => otherForm.setFieldValue('npm_registry', '')}
                            >
                              官方源
                            </Button>
                          </Space>
                        }
                      >
                        <Input className="ql-mono" placeholder="留空使用 npm 官方源" />
                      </Form.Item>

                      <Space>
                        <Button type="primary" htmlType="submit">
                          保存
                        </Button>
                        <Popconfirm
                          title="确认导出完整备份？"
                          description="备份文件包含明文环境变量与通知渠道凭据，请妥善保管。"
                          okText="确认导出"
                          cancelText="取消"
                          onConfirm={handleExportBackup}
                        >
                          <Button icon={<DownloadOutlined />}>备份数据 (JSON)</Button>
                        </Popconfirm>
                      </Space>
                    </Form>
                  </div>
                )
              },
              {
                key: 'about',
                label: '关于',
                children: (
                  <Space direction="vertical" style={{ width: '100%', maxWidth: 680 }} size={16}>
                    <Descriptions bordered size="small" column={2}>
                      <Descriptions.Item label="名称">Seiryu</Descriptions.Item>
                      <Descriptions.Item label="版本">
                        v{sysInfo?.version ?? '0.1.0'}
                      </Descriptions.Item>
                      <Descriptions.Item label="内核">Rust + SQLite WAL</Descriptions.Item>
                      <Descriptions.Item label="常驻内存">
                        {sysInfo ? formatBytes(sysInfo.rss_bytes) : '—'}
                      </Descriptions.Item>
                      <Descriptions.Item label="Web 服务">单二进制内置（无 Nginx）</Descriptions.Item>
                      <Descriptions.Item label="脚本运行时">Bun (JS & TS 原生直跑)</Descriptions.Item>
                    </Descriptions>

                    <Space>
                      <Button onClick={() => setShowNginx((v) => !v)}>
                        {showNginx ? '隐藏外部 Nginx 反代配置' : '查看外部 Nginx 反代配置'}
                      </Button>
                      {showNginx && (
                        <Button
                          type="primary"
                          icon={<CopyOutlined />}
                          onClick={async () => {
                            const ok = await copyText(NGINX_SNIPPET);
                            if (ok) message.success('已复制 Nginx 配置');
                            else message.error('复制失败');
                          }}
                        >
                          复制配置
                        </Button>
                      )}
                    </Space>

                    {showNginx && (
                      <pre
                        className="ql-mono"
                        style={{
                          background: '#111318',
                          color: '#e6edf3',
                          padding: 14,
                          borderRadius: 6,
                          overflow: 'auto',
                          margin: 0
                        }}
                      >
                        {NGINX_SNIPPET}
                      </pre>
                    )}
                  </Space>
                )
              }
            ]}
          />
        </Card>
      </div>

      <Modal
        title={editingAppId ? '编辑应用' : '创建应用'}
        open={appModalOpen}
        onCancel={() => {
          setAppModalOpen(false);
          setEditingAppId(null);
        }}
        onOk={async () => {
          const v = await appForm.validateFields();
          try {
            const scopes =
              !v.scopes || v.scopes.length === SCOPE_OPTIONS.length ? 'all' : v.scopes.join(',');
            if (editingAppId) {
              await api.updateApp(editingAppId, { name: v.name.trim(), scopes });
              message.success('应用已更新');
            } else {
              const res = await api.createApp(v.name.trim(), scopes);
              setRevealedToken({ name: res.app.name, token: res.api_token });
              message.success('应用已创建');
            }
            setAppModalOpen(false);
            setEditingAppId(null);
            setApps(await api.listApps());
          } catch (err) {
            message.error(
              err instanceof ApiError
                ? err.message
                : editingAppId
                  ? '更新应用失败'
                  : '创建应用失败'
            );
          }
        }}
        destroyOnClose
      >
        <Form form={appForm} layout="vertical">
          <Form.Item name="name" label="名称" rules={[{ required: true, message: '请输入应用名称' }]}>
            <Input placeholder="例如 HomeAssistant" />
          </Form.Item>
          <Form.Item name="scopes" label="权限" rules={[{ required: true, message: '请至少选择一项权限' }]}>
            <Checkbox.Group options={SCOPE_OPTIONS} />
          </Form.Item>
        </Form>
      </Modal>
    </div>
  );
}
