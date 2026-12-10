import { useState } from 'react';
import { App as AntdApp, Button, Card, Form, Input, Segmented, Typography } from 'antd';
import {
  DesktopOutlined,
  LockOutlined,
  MoonOutlined,
  SafetyOutlined,
  SunOutlined,
  UserOutlined
} from '@ant-design/icons';
import { api, ApiError } from '../lib/api';
import { useAppTheme, type ThemeMode } from '../lib/theme';
import type { AuthResponse } from '../lib/types';

interface LoginPageProps {
  initialized: boolean;
  onSuccess: (res: AuthResponse) => void;
}

export default function LoginPage({ initialized, onSuccess }: LoginPageProps) {
  const { message } = AntdApp.useApp();
  const { mode, setMode, isDark } = useAppTheme();
  const [loading, setLoading] = useState(false);
  const [needTotp, setNeedTotp] = useState(false);

  const handleFinish = async (values: {
    username: string;
    password: string;
    confirm?: string;
    totp_code?: string;
  }) => {
    if (!initialized && values.password !== values.confirm) {
      message.error('两次输入的密码不一致');
      return;
    }

    setLoading(true);
    try {
      const res = initialized
        ? await api.authLogin(values.username.trim(), values.password, values.totp_code?.trim())
        : await api.authSetup(values.username.trim(), values.password);
      onSuccess(res);
    } catch (err) {
      if (err instanceof ApiError && err.message.includes('TOTP_REQUIRED')) {
        setNeedTotp(true);
        message.info('请输入两步验证 6 位动态验证码');
      } else {
        message.error(err instanceof ApiError ? err.message : '请求失败');
      }
    } finally {
      setLoading(false);
    }
  };

  return (
    <div
      style={{
        minHeight: '100vh',
        display: 'flex',
        flexDirection: 'column',
        alignItems: 'center',
        justifyContent: 'center',
        background: isDark ? '#000000' : '#f0f2f5',
        padding: 16,
        position: 'relative'
      }}
    >
      <div style={{ position: 'fixed', top: 18, right: 20 }}>
        <Segmented
          size="small"
          value={mode}
          onChange={(v) => setMode(v as ThemeMode)}
          options={[
            { value: 'light', icon: <SunOutlined /> },
            { value: 'dark', icon: <MoonOutlined /> },
            { value: 'system', icon: <DesktopOutlined /> }
          ]}
        />
      </div>

      <Card style={{ width: 380, boxShadow: '0 4px 16px rgba(0,0,0,0.08)' }}>
        <div style={{ textAlign: 'center', marginBottom: 24 }}>
          <div
            style={{
              width: 48,
              height: 48,
              margin: '0 auto 12px',
              borderRadius: 12,
              background: 'linear-gradient(135deg, #1677ff, #00b96b)',
              color: '#fff',
              fontSize: 22,
              fontWeight: 700,
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'center'
            }}
          >
            青
          </div>
          <Typography.Title level={4} style={{ margin: 0 }}>
            {initialized ? 'Seiryu 定时任务面板' : '初始化管理员账号'}
          </Typography.Title>
          <Typography.Text type="secondary" style={{ fontSize: 12 }}>
            {initialized ? '请使用管理员账号登录' : '首次启动，请设置您的管理员用户名和密码'}
          </Typography.Text>
        </div>

        <Form layout="vertical" onFinish={handleFinish} size="large">
          <Form.Item
            name="username"
            rules={[{ required: true, min: 2, message: '请输入至少 2 位用户名' }]}
          >
            <Input prefix={<UserOutlined />} placeholder="用户名" autoComplete="username" />
          </Form.Item>

          <Form.Item
            name="password"
            rules={[{ required: true, min: 6, message: '请输入至少 6 位密码' }]}
          >
            <Input.Password
              prefix={<LockOutlined />}
              placeholder="密码"
              autoComplete={initialized ? 'current-password' : 'new-password'}
            />
          </Form.Item>

          {!initialized && (
            <Form.Item
              name="confirm"
              rules={[{ required: true, message: '请再次输入密码' }]}
            >
              <Input.Password
                prefix={<LockOutlined />}
                placeholder="确认密码"
                autoComplete="new-password"
              />
            </Form.Item>
          )}

          {needTotp && initialized && (
            <Form.Item
              name="totp_code"
              rules={[{ required: true, len: 6, message: '请输入 6 位动态验证码' }]}
            >
              <Input
                prefix={<SafetyOutlined />}
                placeholder="6 位两步验证码"
                maxLength={6}
                className="ql-mono"
              />
            </Form.Item>
          )}

          <Form.Item style={{ marginBottom: 0 }}>
            <Button type="primary" htmlType="submit" loading={loading} block>
              {initialized ? '登 录' : '创建并进入'}
            </Button>
          </Form.Item>
        </Form>
      </Card>
    </div>
  );
}
