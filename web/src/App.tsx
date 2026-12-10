import { lazy, Suspense, useCallback, useEffect, useState } from 'react';
import { App as AntdApp, Badge, Button, Layout, Menu, Popconfirm, Space, Spin, Tooltip } from 'antd';
import {
  CodeOutlined,
  ContainerOutlined,
  DashboardOutlined,
  DeploymentUnitOutlined,
  FieldTimeOutlined,
  FileSearchOutlined,
  FileTextOutlined,
  LogoutOutlined,
  MenuFoldOutlined,
  MenuUnfoldOutlined,
  ScheduleOutlined,
  SettingOutlined
} from '@ant-design/icons';
import { api, getStoredToken, setStoredToken, setUnauthorizedHandler } from './lib/api';
import { useAppTheme, type ListDensity, type ThemeMode } from './lib/theme';
import type { AuthResponse, UserPublic } from './lib/types';
import LogDrawer from './components/LogDrawer';
import LoginPage from './pages/LoginPage';

const DashboardPage = lazy(() => import('./pages/DashboardPage'));
const TasksPage = lazy(() => import('./pages/TasksPage'));
const SubscriptionsPage = lazy(() => import('./pages/SubscriptionsPage'));
const EnvsPage = lazy(() => import('./pages/EnvsPage'));
const ConfigFilePage = lazy(() => import('./pages/ConfigFilePage'));
const ScriptsPage = lazy(() => import('./pages/ScriptsPage'));
const DepsPage = lazy(() => import('./pages/DepsPage'));
const RunsPage = lazy(() => import('./pages/RunsPage'));
const SettingsPage = lazy(() => import('./pages/SettingsPage'));

const { Sider, Content } = Layout;

export default function App() {
  const { modal } = AntdApp.useApp();
  const { isDark, setMode, setDensity } = useAppTheme();
  const [loading, setLoading] = useState(true);
  const [initialized, setInitialized] = useState(true);
  const [user, setUser] = useState<UserPublic | null>(null);
  const [collapsed, setCollapsed] = useState(false);

  const [activeKey, setActiveKey] = useState('dashboard');
  const [scriptsDirty, setScriptsDirty] = useState(false);
  const [selectedScript, setSelectedScript] = useState<string | null>(null);
  const [activeRun, setActiveRun] = useState<{ id: string; title: string } | null>(null);
  const [runningCount, setRunningCount] = useState(0);

  const applyServerAppearance = useCallback(
    (s: Record<string, string>) => {
      if (s.theme === 'light' || s.theme === 'dark' || s.theme === 'system') {
        setMode(s.theme as ThemeMode);
      }
      if (s.list_density === 'comfortable' || s.list_density === 'compact') {
        setDensity(s.list_density as ListDensity);
      }
    },
    [setMode, setDensity]
  );

  const navigateTo = useCallback(
    (nextKey: string, after?: () => void) => {
      if (nextKey === activeKey) {
        after?.();
        return;
      }
      if (scriptsDirty) {
        modal.confirm({
          title: '当前脚本有未保存的修改',
          content: '切换页面将丢失未保存的内容，确认离开吗？',
          okText: '放弃修改',
          cancelText: '取消',
          onOk: () => {
            setScriptsDirty(false);
            setActiveKey(nextKey);
            after?.();
          }
        });
        return;
      }
      setActiveKey(nextKey);
      after?.();
    },
    [activeKey, scriptsDirty, modal]
  );

  const logout = useCallback(() => {
    setStoredToken(null);
    setUser(null);
  }, []);

  useEffect(() => {
    setUnauthorizedHandler(logout);
    (async () => {
      try {
        const st = await api.authStatus();
        setInitialized(st.initialized);
        if (st.initialized && getStoredToken()) {
          try {
            setUser(await api.authMe());
            api.getSettings().then(applyServerAppearance).catch(() => {});
          } catch {
            setStoredToken(null);
            setUser(null);
          }
        }
      } finally {
        setLoading(false);
      }
    })();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [logout]);

  const pollTelemetry = useCallback(async () => {
    if (!user) return;
    try {
      const tasks = await api.listTasks();
      setRunningCount(tasks.filter((t) => t.is_running).length);
    } catch {
      // ignore transient error
    }
  }, [user]);

  useEffect(() => {
    if (!user) return;
    pollTelemetry();
    const timer = setInterval(() => {
      if (!document.hidden) {
        pollTelemetry();
      }
    }, 12000);
    const onVis = () => {
      if (!document.hidden) pollTelemetry();
    };
    document.addEventListener('visibilitychange', onVis);
    return () => {
      clearInterval(timer);
      document.removeEventListener('visibilitychange', onVis);
    };
  }, [user, pollTelemetry]);

  const handleAuthSuccess = (res: AuthResponse) => {
    setStoredToken(res.token);
    setInitialized(true);
    setUser(res.user);
    api.getSettings().then(applyServerAppearance).catch(() => {});
  };

  if (loading) {
    return (
      <div
        style={{
          height: '100vh',
          display: 'flex',
          alignItems: 'center',
          justifyContent: 'center'
        }}
      >
        <Spin size="large" />
      </div>
    );
  }

  if (!user) {
    return <LoginPage initialized={initialized} onSuccess={handleAuthSuccess} />;
  }

  const openLog = (runId: string, title: string) => setActiveRun({ id: runId, title });
  const openScript = (path: string) => {
    navigateTo('scripts', () => setSelectedScript(path));
  };

  const menuItems = [
    { key: 'dashboard', icon: <DashboardOutlined />, label: '概览' },
    {
      key: 'tasks',
      icon: <FieldTimeOutlined />,
      label: (
        <Space size={8}>
          <span>定时任务</span>
          {runningCount > 0 && <Badge count={runningCount} size="small" />}
        </Space>
      )
    },
    { key: 'subscriptions', icon: <ScheduleOutlined />, label: '订阅管理' },
    { key: 'envs', icon: <ContainerOutlined />, label: '环境变量' },
    { key: 'config', icon: <FileTextOutlined />, label: '配置文件' },
    { key: 'scripts', icon: <CodeOutlined />, label: '脚本管理' },
    { key: 'deps', icon: <DeploymentUnitOutlined />, label: '依赖管理' },
    { key: 'runs', icon: <FileSearchOutlined />, label: '日志管理' },
    { key: 'settings', icon: <SettingOutlined />, label: '系统设置' }
  ];

  return (
    <Layout style={{ height: '100vh', overflow: 'hidden' }}>
      <Sider
        theme={isDark ? 'dark' : 'light'}
        collapsible
        collapsed={collapsed}
        trigger={null}
        width={208}
        style={{
          borderRight: '1px solid var(--ql-border)',
          background: 'var(--ql-surface)'
        }}
      >
        <div style={{ height: '100%', display: 'flex', flexDirection: 'column' }}>
          {/* Clean monochrome brand header (no loud blue block) */}
          <div
            style={{
              height: 54,
              display: 'flex',
              alignItems: 'center',
              justifyContent: collapsed ? 'center' : 'flex-start',
              padding: collapsed ? '0 8px' : '0 20px',
              gap: 10,
              flexShrink: 0,
              borderBottom: '1px solid var(--ql-border)'
            }}
          >
            <div
              style={{
                width: 26,
                height: 26,
                borderRadius: 6,
                border: '1px solid var(--ql-border)',
                fontWeight: 700,
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'center',
                fontSize: 13,
                flexShrink: 0
              }}
            >
              青
            </div>
            {!collapsed && (
              <span style={{ fontWeight: 600, fontSize: 16, letterSpacing: 0.3 }}>Seiryu</span>
            )}
          </div>

          {/* Primary Menu */}
          <div style={{ flex: 1, overflow: 'auto', paddingTop: 4 }}>
            <Menu
              theme={isDark ? 'dark' : 'light'}
              mode="inline"
              selectedKeys={[activeKey]}
              items={menuItems}
              onClick={({ key }) => navigateTo(key)}
              style={{ borderInlineEnd: 'none', background: 'transparent' }}
            />
          </div>

          {/* Unified clean bottom footer docked flush to the bottom (no blue trigger bar) */}
          <div
            style={{
              height: 48,
              flexShrink: 0,
              borderTop: '1px solid var(--ql-border)',
              padding: collapsed ? '0 8px' : '0 12px',
              display: 'flex',
              alignItems: 'center',
              justifyContent: collapsed ? 'center' : 'space-between',
              gap: 4
            }}
          >
            {!collapsed && (
              <Popconfirm title="确认退出登录？" placement="topLeft" onConfirm={logout}>
                <Button type="text" size="small" icon={<LogoutOutlined />}>
                  退出登录
                </Button>
              </Popconfirm>
            )}
            <Tooltip title={collapsed ? '展开侧边栏' : '收起侧边栏'} placement="right">
              <Button
                type="text"
                size="small"
                icon={collapsed ? <MenuUnfoldOutlined /> : <MenuFoldOutlined />}
                onClick={() => setCollapsed((c) => !c)}
              />
            </Tooltip>
          </div>
        </div>
      </Sider>

      <Content style={{ overflow: 'auto', height: '100%' }}>
        <Suspense
          fallback={
            <div
              style={{
                height: '100%',
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'center'
              }}
            >
              <Spin />
            </div>
          }
        >
          {activeKey === 'dashboard' && (
            <DashboardPage
              onOpenLog={openLog}
              onOpenScript={openScript}
              onNavigate={navigateTo}
            />
          )}
          {activeKey === 'tasks' && (
            <TasksPage onOpenLog={openLog} onOpenScript={openScript} />
          )}
          {activeKey === 'subscriptions' && <SubscriptionsPage />}
          {activeKey === 'envs' && <EnvsPage />}
          {activeKey === 'config' && <ConfigFilePage />}
          {activeKey === 'scripts' && (
            <ScriptsPage
              initialPath={selectedScript}
              onOpenLog={openLog}
              onDirtyChange={setScriptsDirty}
            />
          )}
          {activeKey === 'deps' && <DepsPage />}
          {activeKey === 'runs' && <RunsPage />}
          {activeKey === 'settings' && (
            <SettingsPage user={user} onUserUpdated={handleAuthSuccess} />
          )}
        </Suspense>
      </Content>

      <LogDrawer
        runId={activeRun?.id ?? null}
        title={activeRun?.title}
        onClose={() => setActiveRun(null)}
        onStatusChange={pollTelemetry}
      />
    </Layout>
  );
}
