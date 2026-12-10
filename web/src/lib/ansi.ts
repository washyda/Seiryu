const ANSI_COLORS: Record<number, string> = {
  30: '#71717a',
  31: '#f87171',
  32: '#34d399',
  33: '#fbbf24',
  34: '#60a5fa',
  35: '#c084fc',
  36: '#22d3ee',
  37: '#e4e4e7',
  90: '#52525b',
  91: '#fca5a5',
  92: '#6ee7b7',
  93: '#fde68a',
  94: '#93c5fd',
  95: '#d8b4fe',
  96: '#67e8f9',
  97: '#ffffff'
};

export function escapeHtml(input: string): string {
  return input
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;');
}

/**
 * Safely converts a terminal line containing ANSI SGR color codes into escaped HTML spans.
 */
export function renderAnsiLine(raw: string): string {
  // eslint-disable-next-line no-control-regex
  const pattern = /\x1b\[([0-9;]*)m/g;
  let result = '';
  let lastIndex = 0;
  let currentColor: string | null = null;
  let isBold = false;
  let openSpan = false;

  const pushText = (text: string) => {
    if (!text) return;
    const escaped = escapeHtml(text);
    if (currentColor || isBold) {
      if (!openSpan) {
        const styles: string[] = [];
        if (currentColor) styles.push(`color:${currentColor}`);
        if (isBold) styles.push('font-weight:600');
        result += `<span style="${styles.join(';')}">`;
        openSpan = true;
      }
      result += escaped;
    } else {
      if (openSpan) {
        result += '</span>';
        openSpan = false;
      }
      result += escaped;
    }
  };

  let match: RegExpExecArray | null;
  while ((match = pattern.exec(raw)) !== null) {
    pushText(raw.slice(lastIndex, match.index));
    lastIndex = pattern.lastIndex;

    if (openSpan) {
      result += '</span>';
      openSpan = false;
    }

    const codes = (match[1] || '0')
      .split(';')
      .map((n) => parseInt(n, 10))
      .filter((n) => !Number.isNaN(n));

    for (const code of codes) {
      if (code === 0) {
        currentColor = null;
        isBold = false;
      } else if (code === 1) {
        isBold = true;
      } else if (code === 22) {
        isBold = false;
      } else if (code === 39) {
        currentColor = null;
      } else if (ANSI_COLORS[code]) {
        currentColor = ANSI_COLORS[code];
      }
    }
  }

  pushText(raw.slice(lastIndex));
  if (openSpan) {
    result += '</span>';
  }
  return result;
}

export function maskSecretValue(value: string): string {
  if (!value) return '';
  if (value.length <= 6) return '••••••';
  return `${value.slice(0, 3)}${'•'.repeat(Math.min(12, value.length - 5))}${value.slice(-2)}`;
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  const i = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1);
  const val = bytes / Math.pow(1024, i);
  return `${val >= 10 || i === 0 ? val.toFixed(0) : val.toFixed(1)} ${units[i]}`;
}

export function formatDuration(ms: number | null | undefined): string {
  if (ms == null) return '—';
  if (ms < 1000) return `${ms}ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(2)}s`;
  const mins = Math.floor(ms / 60_000);
  const secs = ((ms % 60_000) / 1000).toFixed(1);
  return `${mins}m ${secs}s`;
}

export function formatTime(iso: string | null | undefined): string {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString('zh-CN', {
    month: '2-digit',
    day: '2-digit',
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
    hour12: false
  });
}

export function formatRelativeTime(iso: string | null | undefined): string {
  if (!iso) return '—';
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const diffSec = Math.round((d.getTime() - Date.now()) / 1000);
  const abs = Math.abs(diffSec);
  const suffix = diffSec >= 0 ? '后' : '前';
  if (abs < 5) return diffSec >= 0 ? '即将执行' : '刚刚';
  if (abs < 60) return `${abs} 秒${suffix}`;
  const mins = Math.floor(abs / 60);
  if (mins < 60) return `${mins} 分钟${suffix}`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours} 小时${suffix}`;
  const days = Math.floor(hours / 24);
  return `${days} 天${suffix}`;
}

export function triggerLabel(trigger: string): string {
  return trigger === 'cron' ? '定时触发' : '手动执行';
}

/**
 * Copies text to clipboard with graceful fallback for non-HTTPS LAN origins
 * where `navigator.clipboard` is unavailable.
 */
export async function copyText(text: string): Promise<boolean> {
  try {
    if (navigator.clipboard && window.isSecureContext) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch {
    // Fall through to execCommand fallback
  }
  try {
    const ta = document.createElement('textarea');
    ta.value = text;
    ta.setAttribute('readonly', '');
    ta.style.position = 'fixed';
    ta.style.opacity = '0';
    ta.style.pointerEvents = 'none';
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand('copy');
    document.body.removeChild(ta);
    return ok;
  } catch {
    return false;
  }
}
