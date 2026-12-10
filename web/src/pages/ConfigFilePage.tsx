import { useEffect, useState } from 'react';
import { App as AntdApp, Button, Card, Space, Tag } from 'antd';
import { ReloadOutlined, SaveOutlined } from '@ant-design/icons';
import { api, ApiError } from '../lib/api';
import CodeEditor from '../components/CodeEditor';

export default function ConfigFilePage() {
  const { message } = AntdApp.useApp();
  const [content, setContent] = useState('');
  const [parsedExports, setParsedExports] = useState(0);
  const [dirty, setDirty] = useState(false);
  const [saving, setSaving] = useState(false);

  const loadConfig = async () => {
    try {
      const res = await api.getConfigFile();
      setContent(res.content);
      setParsedExports(res.parsed_exports);
      setDirty(false);
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '读取失败');
    }
  };

  useEffect(() => {
    loadConfig();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const handleSave = async () => {
    if (saving) return;
    setSaving(true);
    try {
      const res = await api.saveConfigFile(content);
      setParsedExports(res.parsed_exports);
      setDirty(false);
      message.success('保存成功');
    } catch (err) {
      message.error(err instanceof ApiError ? err.message : '保存失败');
    } finally {
      setSaving(false);
    }
  };

  return (
    <div style={{ display: 'flex', flexDirection: 'column', height: '100%' }}>
      <div className="ql-page-header">
        <Space>
          <h2 className="ql-page-title">配置文件</h2>
          <Tag className="ql-mono">config.sh{dirty ? ' *' : ''}</Tag>
          <Tag color="blue">{parsedExports} 项生效 export</Tag>
        </Space>
        <Space>
          <Button icon={<ReloadOutlined />} onClick={loadConfig}>
            重载
          </Button>
          <Button type="primary" loading={saving} icon={<SaveOutlined />} onClick={handleSave}>
            保存
          </Button>
        </Space>
      </div>

      <div className="ql-page-body" style={{ flex: 1, minHeight: 0 }}>
        <Card style={{ height: '100%' }} styles={{ body: { height: '100%', padding: 12 } }}>
          <CodeEditor
            value={content}
            filename="config.sh"
            onChange={(v) => {
              setContent(v);
              setDirty(true);
            }}
            onSave={handleSave}
            height="calc(100vh - 180px)"
          />
        </Card>
      </div>
    </div>
  );
}
