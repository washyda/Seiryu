import React, { createContext, useContext, useEffect, useMemo, useState } from 'react';
import { App as AntdApp, ConfigProvider, theme as antdTheme } from 'antd';
import zhCN from 'antd/locale/zh_CN';

export type ThemeMode = 'light' | 'dark' | 'system';
export type ListDensity = 'comfortable' | 'compact';

const STORAGE_KEY = 'seiryu_theme';
const DENSITY_STORAGE_KEY = 'seiryu_list_density';

interface ThemeContextValue {
  mode: ThemeMode;
  isDark: boolean;
  setMode: (mode: ThemeMode) => void;
  density: ListDensity;
  tableSize: 'small' | 'middle';
  setDensity: (density: ListDensity) => void;
}

const ThemeContext = createContext<ThemeContextValue>({
  mode: 'light',
  isDark: false,
  setMode: () => {},
  density: 'comfortable',
  tableSize: 'middle',
  setDensity: () => {}
});

function readInitialMode(): ThemeMode {
  try {
    const saved = localStorage.getItem(STORAGE_KEY);
    if (saved === 'light' || saved === 'dark' || saved === 'system') return saved;
  } catch {
    // ignore
  }
  return 'light';
}

function readInitialDensity(): ListDensity {
  try {
    const saved = localStorage.getItem(DENSITY_STORAGE_KEY);
    if (saved === 'comfortable' || saved === 'compact') return saved;
  } catch {
    // ignore
  }
  return 'comfortable';
}

export function ThemeProvider({ children }: { children: React.ReactNode }) {
  const [mode, setModeState] = useState<ThemeMode>(readInitialMode);
  const [density, setDensityState] = useState<ListDensity>(readInitialDensity);
  const [systemDark, setSystemDark] = useState<boolean>(() => {
    if (typeof window === 'undefined') return false;
    return window.matchMedia?.('(prefers-color-scheme: dark)').matches ?? false;
  });

  useEffect(() => {
    const mq = window.matchMedia?.('(prefers-color-scheme: dark)');
    if (!mq) return;
    const handler = (e: MediaQueryListEvent) => setSystemDark(e.matches);
    mq.addEventListener?.('change', handler);
    return () => mq.removeEventListener?.('change', handler);
  }, []);

  const isDark = mode === 'dark' || (mode === 'system' && systemDark);

  useEffect(() => {
    const root = document.documentElement;
    root.dataset.theme = isDark ? 'dark' : 'light';
    root.style.setProperty('--ql-bg', isDark ? '#000000' : '#f5f5f5');
    root.style.setProperty('--ql-surface', isDark ? '#141414' : '#ffffff');
    root.style.setProperty('--ql-border', isDark ? '#2a2a2a' : '#f0f0f0');
    document.body.style.background = isDark ? '#000000' : '#f5f5f5';
  }, [isDark]);

  useEffect(() => {
    document.documentElement.dataset.density = density;
  }, [density]);

  const setMode = (next: ThemeMode) => {
    setModeState(next);
    try {
      localStorage.setItem(STORAGE_KEY, next);
    } catch {
      // ignore
    }
  };

  const setDensity = (next: ListDensity) => {
    setDensityState(next);
    try {
      localStorage.setItem(DENSITY_STORAGE_KEY, next);
    } catch {
      // ignore
    }
  };

  const tableSize: 'small' | 'middle' = density === 'compact' ? 'small' : 'middle';
  const value = useMemo(
    () => ({ mode, isDark, setMode, density, tableSize, setDensity }),
    [mode, isDark, density, tableSize]
  );

  return (
    <ThemeContext.Provider value={value}>
      <ConfigProvider
        locale={zhCN}
        theme={{
          algorithm: isDark ? antdTheme.darkAlgorithm : antdTheme.defaultAlgorithm,
          token: {
            colorPrimary: '#1677ff',
            borderRadius: 6
          },
          components: {
            Layout: {
              siderBg: isDark ? '#141414' : '#ffffff',
              triggerBg: isDark ? '#141414' : '#ffffff',
              triggerColor: isDark ? 'rgba(255,255,255,0.65)' : 'rgba(0,0,0,0.65)'
            },
            Menu: {
              itemBg: isDark ? '#141414' : '#ffffff',
              darkItemBg: '#141414',
              darkSubMenuItemBg: '#141414',
              darkItemSelectedBg: 'rgba(255, 255, 255, 0.08)',
              darkItemSelectedColor: '#ffffff',
              itemSelectedBg: 'rgba(0, 0, 0, 0.06)',
              itemSelectedColor: '#1677ff'
            }
          }
        }}
      >
        <AntdApp>{children}</AntdApp>
      </ConfigProvider>
    </ThemeContext.Provider>
  );
}

export function useAppTheme() {
  return useContext(ThemeContext);
}
