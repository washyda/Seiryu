import { useEffect, useMemo, useRef, useState } from 'react';
import {
  App as AntdApp,
  Button,
  Card,
  Empty,
  Input,
  Modal,
  Popconfirm,
  Segmented,
  Space,
  Tag,
  Tree
} from 'antd';
import type { DataNode } from 'antd/es/tree';
import {
  DeleteOutlined,
  DownloadOutlined,
  EditOutlined,
  PlayCircleOutlined,
  PlusOutlined,
  SaveOutlined,
  SyncOutlined
} from '@ant-design/icons';
import { api, ApiError } from '../lib/api';
import type { ScriptEntry, ScriptMetadata, Task } from '../lib/types';
import CodeEditor from '../components/CodeEditor';
import { statusTag } from '../components/LogDrawer';

interface ScriptsPageProps {
  initialPath?: string | null;
  onOpenLog: (runId: string, title: string) => void;
  onDirtyChange?: (dirty: boolean) => void;
}

const TEMPLATES: Record<'ts' | 'js' | 'sh', string> = {
  ts: `/*
cron: 15 8 * * *
new Env('TypeScript 定时任务')
*/
// @timeout: 120

console.log("Hello from Seiryu Bun TypeScript!");
console.log("Task:", process.env.SEIRYU_TASK_NAME);
`,
  js: `/*
cron: 30 8 * * *
new Env('JavaScript 定时任务')
*/
// @timeout: 120

console.log("Hello from Seiryu Bun JavaScript!");
console.log("Task:", process.env.SEIRYU_TASK_NAME);
`,
  sh: `#!/usr/bin/env bash
# @name: Shell 脚本示例
# @cron: 0 9 * * *
# @timeout: 60

echo "Hello from Seiryu Shell!"
date '+%Y-%m-%d %H:%M:%S'
`
};

function buildDirectoryTree(entries: ScriptEntry[]): DataNode[] {
  interface NodeMap {
    [seg: string]: {
      key: string;
      isLeaf: boolean;
      children: NodeMap;
    };
  }
  const root: NodeMap = {};

  for (const e of entries) {
    const parts = e.path.split('/').filter(Boolean);
    let cursor = root;
    let prefix = '';
    parts.forEach((seg, idx) => {
      prefix = prefix ? `${prefix}/${seg}` : seg;
      const isLeaf = idx === parts.length - 1;
      if (!cursor[seg]) {
        cursor[seg] = { key: prefix, isLeaf, children: {} };
      }
      cursor = cursor[seg].children;
    });
  }

  const toDataNodes = (map: NodeMap): DataNode[] =>
    Object.entries(map)
      .sort(([, a], [, b]) => {
        if (a.isLeaf !== b.isLeaf) return a.isLeaf ? 1 : -1;
        return a.key.localeCompare(b.key);
      })
      .map(([title, node]) => ({
        title,
        key: node.key,
        isLeaf: node.isLeaf,
        children: node.isLeaf ? undefined : toDataNodes(node.children)
      }));

  return toDataNodes(root);
}

export default function ScriptsPage({
  initialPath = null,
  onOpenLog,
  onDirtyChange
}: ScriptsPageProps) {
  const { message, modal } = AntdApp.useApp();
  const [scripts, setScripts] = useState<ScriptEntry[]>([]);
  const [search, setSearch] = useState('');
  const [currentPath, setCurrentPath] = useState('');
  const [content, setContent] = useState('');
  const [metadata, setMetadata] = useState<ScriptMetadata>({
    name: null,
    cron: null,
    timeout_secs: null
  });
  const [linkedTask, setLinkedTask] = useState<Task | null>(null);
  const [dirty, setDirty] = useState(false);
  const [saving, setSaving] = useState(false);
  const reqIdRef = useRef(0);
  const editVersion = useRef(0);

  const [newOpen, setNewOpen] = useState(false);
  const [newPath, setNewPath] = useState('daily/checkin.ts');
  const [newLang, setNewLang] = useState<'ts' | 'js' | 'sh'>('ts');

  const [renameOpen, setRenameOpen] = useState(false);
  const [renameTarget, setRenameTarget] = useState('');

  const refreshList = async () => {
    const list = await api.listScripts();
    setScripts(list);
    return list;
  };

  const openScript = async (path: string) => {
    const reqId = ++reqIdRef.current;
    const version = editVersion.current;
    try {
      const res = await api.getScriptContent(path);
      if (reqId !== reqIdRef.current) return;
      if (version !== editVersion.current) {
        message.info('已保留刚输入的修改，取消切换脚本');
        return;
      }
      reqIdRef.current += 1;
      setCurrentPath(res.path);
      setContent(res.content);
      setMetadata(res.metadata);
      setLinkedTask(res.task);
      setDirty(false);
    } catch (err) {
      if (reqId !== reqIdRef.current) return;
      message.error(err instanceof ApiError ? err.message : '读取脚本失败');
    }
  };

  useEffect(() => {
    onDirtyChange?.(dirty);
  }, [dirty, onDirtyChange]);

  useEffect(() => {
    return () => {
      onDirtyChange?.(false);
    };
  }, [onDirtyChange]);

  useEffect(() => {
    if (!dirty) return;
    const handleBeforeUnload = (e: BeforeUnloadEvent) => {
      e.preventDefault();
      e.returnValue = '';
    };
    window.addEventListener('beforeunload', handleBeforeUnload);
    return () => window.removeEventListener('beforeunload', handleBeforeUnload);
  }, [dirty]);

  useEffect(() => {
    refreshList().then((list) => {
      if (initialPath) {
        openScript(initialPath);
      } else if (list.length > 0) {
        openScript(list[0].path);
      }
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [initialPath]);

  const filtered = useMemo(
    () =>
      scripts.filter(
        (s) => !search.trim() || s.path.toLowerCase().includes(search.trim().toLowerCase())
      ),
    [scripts, search]
  );

  const treeData = useMemo(() => buildDirectoryTree(filtered), [filtered]);

  const handleSave = async (createTask?: boolean) => {
    if (!currentPath || saving) return null;
    const documentId = reqIdRef.current;
    const version = editVersion.current;
    setSaving(true);
    try {
      const res = await api.saveScript(currentPath, content, undefined, createTask);
      if (documentId !== reqIdRef.current) return null;
      setMetadata(res.metadata);
      setLinkedTask(res.task);
      if (version === editVersion.current) setDirty(false);
      if (res.precache_triggered) {
        message.success('已保存，正在后台预热 Bun 依赖');
      } else if (res.task) {
        message.success('已保存');
      } else {
        message.success('文件已保存（未关联定时任务）');
      }
      await refreshList();
      return documentId === reqIdRef.current && version === editVersion.current ? res.task : null;
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '保存失败');
      return null;
    } finally {
      setSaving(false);
    }
  };

  const handleRun = async () => {
    let task = linkedTask;
    if (dirty || !task) task = await handleSave(!task ? true : undefined);
    if (!task) return;
    try {
      const res = await api.runTask(task.id);
      onOpenLog(res.run_id, task.name);
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '运行失败');
    }
  };

  const confirmDiscard = (proceed: () => void) => {
    if (!dirty) {
      proceed();
      return;
    }
    modal.confirm({
      title: '当前脚本有未保存的修改',
      content: '继续操作将丢失未保存的内容，确认继续吗？',
      okText: '放弃修改',
      cancelText: '取消',
      onOk: proceed
    });
  };

  const handleCreate = async () => {
    const clean = newPath.trim().replace(/^\/+/, '');
    if (!clean) return;
    if (scripts.some((s) => s.path === clean)) {
      message.warning('该脚本路径已存在，请更换名称或直接在左侧打开编辑');
      return;
    }
    const ext = clean.split('.').pop()?.toLowerCase() as 'ts' | 'js' | 'sh' | undefined;
    const initial = TEMPLATES[ext && ext in TEMPLATES ? ext : newLang];
    if (saving) return;
    setSaving(true);
    try {
      const res = await api.saveScript(clean, initial, undefined, undefined, true);
      reqIdRef.current += 1;
      setCurrentPath(res.path);
      setContent(initial);
      setLinkedTask(res.task);
      setMetadata(res.metadata);
      setDirty(false);
      setNewOpen(false);
      message.success('脚本已创建');
      await refreshList();
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '创建失败');
    } finally {
      setSaving(false);
    }
  };

  const handleRename = async () => {
    const to = renameTarget.trim();
    if (!currentPath || !to || to === currentPath) return;
    try {
      await api.renameScript(currentPath, to);
      setRenameOpen(false);
      message.success('重命名成功');
      await refreshList();
      await openScript(to);
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '重命名失败');
    }
  };

  const handleDownload = () => {
    if (!currentPath) return;
    const blob = new Blob([content], { type: 'text/plain;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = currentPath.split('/').pop() || 'script.ts';
    a.click();
    URL.revokeObjectURL(url);
  };

  const handleDelete = async () => {
    if (!currentPath) return;
    const documentId = reqIdRef.current;
    const version = editVersion.current;
    try {
      await api.deleteScript(currentPath);
      if (documentId === reqIdRef.current && version === editVersion.current) {
        reqIdRef.current += 1;
        setCurrentPath('');
        setContent('');
        setLinkedTask(null);
        setDirty(false);
      }
      message.success('已删除');
      await refreshList();
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '删除失败');
    }
  };

  return (
    <div style={{ display: 'flex', flexDirection: 'column', height: '100%' }}>
      <div className="ql-page-header">
        <Space wrap>
          <h2 className="ql-page-title">脚本管理</h2>
          {currentPath && <Tag className="ql-mono">{currentPath}{dirty ? ' *' : ''}</Tag>}
          {linkedTask && statusTag(linkedTask.precache_status)}
          {metadata.cron && <Tag color="blue" className="ql-mono">{metadata.cron}</Tag>}
        </Space>
        <Space wrap>
          <Button
            icon={<PlusOutlined />}
            onClick={() => {
              confirmDiscard(() => {
                setNewLang('ts');
                setNewPath('daily/checkin.ts');
                setNewOpen(true);
              });
            }}
          >
            新建
          </Button>
          {currentPath && (
            <>
              <Button
                icon={<EditOutlined />}
                onClick={() => {
                  confirmDiscard(() => {
                    setRenameTarget(currentPath);
                    setRenameOpen(true);
                  });
                }}
              >
                重命名
              </Button>
              <Button icon={<DownloadOutlined />} onClick={handleDownload}>
                下载
              </Button>
              {linkedTask?.runtime === 'bun' && (
                <Button
                  icon={<SyncOutlined />}
                  onClick={async () => {
                    try {
                      await api.precacheScript(currentPath);
                      message.info('已触发 Bun 依赖预热');
                    } catch (err) {
                      message.error(err instanceof ApiError ? err.message : '触发预热失败');
                    }
                  }}
                >
                  预热
                </Button>
              )}
              <Button icon={<PlayCircleOutlined />} onClick={handleRun}>
                调试
              </Button>
              <Popconfirm title={`确认删除 ${currentPath}？`} onConfirm={handleDelete}>
                <Button danger icon={<DeleteOutlined />}>
                  删除
                </Button>
              </Popconfirm>
              <Button
                type="primary"
                icon={<SaveOutlined />}
                loading={saving}
                onClick={() => handleSave()}
              >
                保存
              </Button>
            </>
          )}
        </Space>
      </div>

      <div className="ql-page-body" style={{ flex: 1, minHeight: 0, display: 'flex', gap: 16 }}>
        {/* Left Directory Tree */}
        <Card
          size="small"
          style={{ width: 260, flexShrink: 0, display: 'flex', flexDirection: 'column' }}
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
            placeholder="搜索脚本文件"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
          />
          <div style={{ flex: 1, overflow: 'auto' }}>
            {treeData.length === 0 ? (
              <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description="暂无脚本" />
            ) : (
              <Tree.DirectoryTree
                defaultExpandAll
                selectedKeys={currentPath ? [currentPath] : []}
                treeData={treeData}
                onSelect={(keys, info) => {
                  const target = keys[0] ? String(keys[0]) : '';
                  if (info.node.isLeaf && target && target !== currentPath) {
                    confirmDiscard(() => {
                      void openScript(target);
                    });
                  }
                }}
              />
            )}
          </div>
        </Card>

        {/* Right CodeMirror 6 Editor */}
        <Card
          size="small"
          style={{ flex: 1, minWidth: 0, height: '100%' }}
          styles={{ body: { padding: 12, height: '100%' } }}
        >
          {currentPath ? (
            <CodeEditor
              value={content}
              filename={currentPath}
              onChange={(v) => {
                editVersion.current += 1;
                setContent(v);
                setDirty(true);
              }}
              onSave={() => handleSave()}
              height="calc(100vh - 180px)"
            />
          ) : (
            <div style={{ height: '100%', display: 'flex', alignItems: 'center', justifyContent: 'center' }}>
              <Empty description="选择左侧脚本或点击新建" />
            </div>
          )}
        </Card>
      </div>

      <Modal
        title="新建脚本"
        open={newOpen}
        onCancel={() => setNewOpen(false)}
        onOk={handleCreate}
        confirmLoading={saving}
        destroyOnClose
      >
        <Space direction="vertical" style={{ width: '100%' }} size={12}>
          <Segmented
            block
            value={newLang}
            onChange={(v) => {
              const lang = v as 'ts' | 'js' | 'sh';
              setNewLang(lang);
              setNewPath((prev) => `${prev.replace(/\.(ts|js|sh)$/, '') || 'demo'}.${lang}`);
            }}
            options={[
              { value: 'ts', label: 'TypeScript (.ts)' },
              { value: 'js', label: 'JavaScript (.js)' },
              { value: 'sh', label: 'Shell (.sh)' }
            ]}
          />
          <Input
            className="ql-mono"
            value={newPath}
            onChange={(e) => setNewPath(e.target.value)}
            placeholder="例如 daily/checkin.ts"
          />
        </Space>
      </Modal>

      <Modal
        title="重命名脚本"
        open={renameOpen}
        onCancel={() => setRenameOpen(false)}
        onOk={handleRename}
        destroyOnClose
      >
        <Input
          className="ql-mono"
          value={renameTarget}
          onChange={(e) => setRenameTarget(e.target.value)}
          placeholder="新路径，如 daily/new_name.ts"
        />
      </Modal>
    </div>
  );
}
