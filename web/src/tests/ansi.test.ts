import { describe, expect, it } from 'vitest';
import { formatBytes, formatDuration, maskSecretValue, renderAnsiLine } from '../lib/ansi';

describe('ANSI & formatting helpers', () => {
  it('escapes HTML tags to prevent XSS in terminal output', () => {
    const out = renderAnsiLine('<script>alert(1)</script>');
    expect(out).toBe('&lt;script&gt;alert(1)&lt;/script&gt;');
  });

  it('renders ANSI SGR green and reset sequences into styled spans', () => {
    const out = renderAnsiLine('\x1b[32mSUCCESS\x1b[0m plain');
    expect(out).toContain('color:#34d399');
    expect(out).toContain('SUCCESS</span> plain');
  });

  it('masks secret environment values safely', () => {
    expect(maskSecretValue('abc')).toBe('••••••');
    expect(maskSecretValue('pt_key=1234567890abcdef')).toMatch(/^pt_•+ef$/);
  });

  it('formats bytes and durations cleanly', () => {
    expect(formatBytes(0)).toBe('0 B');
    expect(formatBytes(1024 * 1024 * 14.5)).toBe('15 MB');
    expect(formatDuration(450)).toBe('450ms');
    expect(formatDuration(2350)).toBe('2.35s');
  });
});
