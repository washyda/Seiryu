import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { EditorView } from '@codemirror/view';
import { expect, it, vi } from 'vitest';
import { api } from '../lib/api';
import { ThemeProvider } from '../lib/theme';
import ScriptsPage from '../pages/ScriptsPage';
import type { SaveScriptResponse } from '../lib/types';

it('keeps later edits dirty after an earlier save succeeds', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  const path = 'example.sh';
  const metadata = { name: null, cron: null, timeout_secs: null };
  const file = { path, content: 'original', runtime: 'shell', task: null, metadata };
  vi.spyOn(api, 'listScripts').mockResolvedValue([]);
  vi.spyOn(api, 'getScriptContent').mockResolvedValue(file);
  let finish!: (value: SaveScriptResponse) => void;
  const save = vi.spyOn(api, 'saveScript').mockImplementation(
    () => new Promise((resolve) => { finish = resolve; })
  );
  const container = document.createElement('div');
  const root = createRoot(container);
  const dirty = vi.fn();
  try {
    await act(async () => {
      root.render(<ThemeProvider><ScriptsPage initialPath={path} onOpenLog={vi.fn()} onDirtyChange={dirty} /></ThemeProvider>);
    });
    const view = EditorView.findFromDOM(container.querySelector('.cm-editor')!)!;
    const append = (text: string) => act(() => {
      view.dispatch({ changes: { from: view.state.doc.length, insert: text } });
    });
    await append(' first');
    const button = Array.from(container.querySelectorAll('button')).find(
      (item) => item.textContent?.replace(/\s/g, '') === '保存'
    )!;
    await act(async () => button.click());
    expect(save.mock.calls[0][1]).toBe('original first');
    await append(' second');
    await act(async () => finish({ path, metadata, task: null, precache_triggered: false }));
    expect(view.state.doc.toString()).toBe('original first second');
    expect(dirty).toHaveBeenLastCalledWith(true);
  } finally {
    await act(() => root.unmount());
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('preserves edits made while the next script is loading', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  const entries = ['a.sh', 'b.sh'].map(path => ({
    path, name: path, runtime: 'shell', modified_at: null, size_bytes: 4,
    task_id: null, cron_expr: null, enabled: null, precache_status: null
  }));
  vi.spyOn(api, 'listScripts').mockResolvedValue(entries);
  let finish!: () => void;
  const read = vi.spyOn(api, 'getScriptContent').mockImplementation(async path => {
    if (path === 'b.sh') await new Promise<void>(resolve => { finish = resolve; });
    return { path, content: path, runtime: 'shell', task: null, metadata: { name: null, cron: null, timeout_secs: null } };
  });
  const dirty = vi.fn();
  const container = document.createElement('div');
  const root = createRoot(container);
  try {
    await act(async () => root.render(
      <ThemeProvider><ScriptsPage onOpenLog={vi.fn()} onDirtyChange={dirty} /></ThemeProvider>
    ));
    const target = Array.from(container.querySelectorAll<HTMLElement>('.ant-tree-title'))
      .find(el => el.textContent === 'b.sh')!;
    await act(async () => target.click());
    expect(read).toHaveBeenLastCalledWith('b.sh');
    const editor = () => EditorView.findFromDOM(container.querySelector('.cm-editor')!)!;
    await act(async () => editor().dispatch({ changes: { from: 4, insert: ' updated' } }));
    await act(async () => finish());
    expect(editor().state.doc.toString()).toBe('a.sh updated');
    expect(dirty).toHaveBeenLastCalledWith(true);
  } finally {
    await act(() => root.unmount());
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it('keeps the next document when a previous deletion completes', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  const entries = ['a.sh', 'b.sh'].map(path => ({
    path, name: path, runtime: 'shell', modified_at: null, size_bytes: 4,
    task_id: null, cron_expr: null, enabled: null, precache_status: null
  }));
  vi.spyOn(api, 'listScripts').mockResolvedValue(entries);
  let finish!: () => void;
  const del = vi.spyOn(api, 'deleteScript').mockImplementation(async path => {
    await new Promise<void>(resolve => { finish = resolve; });
    return { deleted: path };
  });
  vi.spyOn(api, 'getScriptContent').mockImplementation(async path => ({
    path, content: path, runtime: 'shell', task: null, metadata: { name: null, cron: null, timeout_secs: null }
  }));
  const dirty = vi.fn();
  const container = document.createElement('div');
  document.body.append(container);
  const root = createRoot(container);
  try {
    await act(async () => root.render(
      <ThemeProvider><ScriptsPage onOpenLog={vi.fn()} onDirtyChange={dirty} /></ThemeProvider>
    ));
    const remove = Array.from(container.querySelectorAll('button')).find(
      b => b.textContent?.replace(/\s/g, '') === '删除'
    )!;
    await act(async () => remove.click());
    const confirm = document.querySelector<HTMLElement>('.ant-popconfirm-buttons .ant-btn-primary')!;
    await act(async () => confirm.click());
    expect(del).toHaveBeenCalledWith('a.sh');
    const target = Array.from(container.querySelectorAll<HTMLElement>('.ant-tree-title'))
      .find(el => el.textContent === 'b.sh')!;
    await act(async () => target.click());
    const editor = () => EditorView.findFromDOM(container.querySelector('.cm-editor')!)!;
    await act(async () => editor().dispatch({ changes: { from: 4, insert: ' updated' } }));
    await act(async () => finish());
    expect(editor().state.doc.toString()).toBe('b.sh updated');
    expect(dirty).toHaveBeenLastCalledWith(true);
  } finally {
    await act(() => root.unmount());
    container.remove();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});
