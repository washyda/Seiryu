import { useEffect, useRef } from 'react';
import { Annotation, Compartment, EditorState, Transaction } from '@codemirror/state';
import {
  EditorView,
  highlightActiveLine,
  highlightActiveLineGutter,
  keymap,
  lineNumbers
} from '@codemirror/view';
import { defaultKeymap, history, historyKeymap, indentWithTab } from '@codemirror/commands';
import {
  bracketMatching,
  HighlightStyle,
  StreamLanguage,
  syntaxHighlighting
} from '@codemirror/language';
import { tags } from '@lezer/highlight';
import { javascript } from '@codemirror/lang-javascript';
import { shell } from '@codemirror/legacy-modes/mode/shell';
import { useAppTheme } from '../lib/theme';

const externalContent = Annotation.define<boolean>();

interface CodeEditorProps {
  value: string;
  filename: string;
  onChange: (val: string) => void;
  onSave?: () => void;
  height?: string;
}

function buildTheme(isDark: boolean) {
  const base = EditorView.theme(
    {
      '&': {
        backgroundColor: isDark ? '#141414' : '#ffffff',
        color: isDark ? '#e6e6e6' : '#1f1f1f',
        height: '100%',
        fontSize: '13px',
        fontFamily: '"JetBrains Mono", "Fira Code", ui-monospace, SFMono-Regular, Menlo, monospace'
      },
      '.cm-content': { caretColor: '#1677ff', padding: '10px 0' },
      '.cm-gutters': {
        backgroundColor: isDark ? '#1c1c1c' : '#fafafa',
        color: isDark ? '#6b7280' : '#8c8c8c',
        borderRight: `1px solid ${isDark ? '#303030' : '#f0f0f0'}`
      },
      '.cm-activeLine': {
        backgroundColor: isDark ? 'rgba(255,255,255,0.04)' : 'rgba(22,119,255,0.04)'
      },
      '.cm-activeLineGutter': {
        backgroundColor: isDark ? 'rgba(255,255,255,0.06)' : 'rgba(22,119,255,0.08)',
        color: '#1677ff'
      },
      '.cm-scroller': { overflow: 'auto' }
    },
    { dark: isDark }
  );

  const highlight = HighlightStyle.define(
    isDark
      ? [
          { tag: tags.keyword, color: '#c678dd' },
          { tag: [tags.function(tags.variableName), tags.labelName], color: '#61afef' },
          { tag: [tags.typeName, tags.className, tags.number], color: '#d19a66' },
          { tag: [tags.operator, tags.url], color: '#56b6c2' },
          { tag: [tags.meta, tags.comment], color: '#7f848e', fontStyle: 'italic' },
          { tag: tags.string, color: '#98c379' },
          { tag: tags.invalid, color: '#e06c75' }
        ]
      : [
          { tag: tags.keyword, color: '#722ed1' },
          { tag: [tags.function(tags.variableName), tags.labelName], color: '#1677ff' },
          { tag: [tags.typeName, tags.className, tags.number], color: '#d46b08' },
          { tag: [tags.operator, tags.url], color: '#08979c' },
          { tag: [tags.meta, tags.comment], color: '#8c8c8c', fontStyle: 'italic' },
          { tag: tags.string, color: '#389e0d' },
          { tag: tags.invalid, color: '#cf1322' }
        ]
  );

  return [base, syntaxHighlighting(highlight)];
}

function languageFor(filename: string) {
  const ext = filename.split('.').pop()?.toLowerCase() || '';
  if (ext === 'ts' || ext === 'tsx' || ext === 'mts') {
    return javascript({ typescript: true, jsx: ext === 'tsx' });
  }
  if (ext === 'js' || ext === 'jsx' || ext === 'mjs' || ext === 'cjs' || ext === 'json') {
    return javascript({ jsx: ext === 'jsx' });
  }
  return StreamLanguage.define(shell);
}

export default function CodeEditor({
  value,
  filename,
  onChange,
  onSave,
  height = '100%'
}: CodeEditorProps) {
  const { isDark } = useAppTheme();
  const hostRef = useRef<HTMLDivElement>(null);
  const viewRef = useRef<EditorView | null>(null);
  const themeComp = useRef(new Compartment());
  const onChangeRef = useRef(onChange);
  const onSaveRef = useRef(onSave);

  onChangeRef.current = onChange;
  onSaveRef.current = onSave;

  useEffect(() => {
    if (!hostRef.current) return;
    const state = EditorState.create({
      doc: value,
      extensions: [
        lineNumbers(),
        highlightActiveLine(),
        highlightActiveLineGutter(),
        bracketMatching(),
        history(),
        themeComp.current.of(buildTheme(isDark)),
        languageFor(filename),
        keymap.of([
          {
            key: 'Mod-s',
            preventDefault: true,
            run: () => {
              onSaveRef.current?.();
              return true;
            }
          },
          indentWithTab,
          ...defaultKeymap,
          ...historyKeymap
        ]),
        EditorView.updateListener.of((u) => {
          if (u.docChanged && !u.transactions.some((tr) => tr.annotation(externalContent))) {
            onChangeRef.current(u.state.doc.toString());
          }
        })
      ]
    });

    const view = new EditorView({ state, parent: hostRef.current });
    viewRef.current = view;
    return () => {
      view.destroy();
      viewRef.current = null;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [filename]);

  useEffect(() => {
    const view = viewRef.current;
    if (!view) return;
    const cur = view.state.doc.toString();
    if (value !== cur) {
      view.dispatch({
        changes: { from: 0, to: cur.length, insert: value },
        annotations: [externalContent.of(true), Transaction.addToHistory.of(false)]
      });
    }
  }, [value]);

  useEffect(() => {
    const view = viewRef.current;
    if (!view) return;
    view.dispatch({ effects: themeComp.current.reconfigure(buildTheme(isDark)) });
  }, [isDark]);

  return (
    <div
      ref={hostRef}
      style={{
        height,
        width: '100%',
        overflow: 'hidden',
        border: '1px solid var(--ql-border)',
        borderRadius: 6
      }}
    />
  );
}
