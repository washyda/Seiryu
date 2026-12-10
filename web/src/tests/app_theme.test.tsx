import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { beforeAll, describe, expect, it } from 'vitest';
import { statusTag } from '../components/LogDrawer';
import { ThemeProvider } from '../lib/theme';
import LoginPage from '../pages/LoginPage';

beforeAll(() => {
  (globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  if (typeof window.matchMedia !== 'function') {
    Object.defineProperty(window, 'matchMedia', {
      writable: true,
      value: (query: string) => ({
        matches: false,
        media: query,
        onchange: null,
        addListener: () => {},
        removeListener: () => {},
        addEventListener: () => {},
        removeEventListener: () => {},
        dispatchEvent: () => false
      })
    });
  }
});

describe('Ant Design 5 Qinglong statusTag, ThemeProvider & LoginPage', () => {
  it('renders Chinese status tags inside ThemeProvider', async () => {
    const container = document.createElement('div');
    document.body.appendChild(container);
    const root = createRoot(container);

    await act(async () => {
      root.render(
        <ThemeProvider>
          <div>
            {statusTag('running')}
            {statusTag('success')}
            {statusTag('timeout')}
          </div>
        </ThemeProvider>
      );
    });

    expect(container.textContent).toContain('运行中');
    expect(container.textContent).toContain('成功');
    expect(container.textContent).toContain('超时');

    await act(async () => {
      root.unmount();
    });
    container.remove();
  });

  it('does not prefill admin username on login page', async () => {
    const container = document.createElement('div');
    document.body.appendChild(container);
    const root = createRoot(container);

    await act(async () => {
      root.render(
        <ThemeProvider>
          <LoginPage initialized={true} onSuccess={() => {}} />
        </ThemeProvider>
      );
    });

    const usernameInput = container.querySelector(
      'input[autocomplete="username"]'
    ) as HTMLInputElement | null;
    expect(usernameInput).not.toBeNull();
    expect(usernameInput?.value).toBe('');

    await act(async () => {
      root.unmount();
    });
    container.remove();
  });
});
