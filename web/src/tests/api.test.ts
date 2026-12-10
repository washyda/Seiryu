import { describe, expect, it, vi, beforeEach } from 'vitest';
import { api, getStoredToken, setStoredToken, setUnauthorizedHandler } from '../lib/api';

describe('API client authentication & 401 handling', () => {
  beforeEach(() => {
    setStoredToken(null);
    vi.restoreAllMocks();
  });

  it('attaches Bearer token from storage and clears token on 401', async () => {
    setStoredToken('my-test-jwt');
    const onUnauth = vi.fn();
    setUnauthorizedHandler(onUnauth);

    const fetchMock = vi.spyOn(globalThis, 'fetch').mockResolvedValue(
      new Response(JSON.stringify({ code: 'UNAUTHORIZED', message: 'Expired' }), {
        status: 401,
        headers: { 'content-type': 'application/json' }
      })
    );

    await expect(api.listTasks()).rejects.toThrow('Expired');

    const [, init] = fetchMock.mock.calls[0];
    const headers = init?.headers as Headers;
    expect(headers.get('Authorization')).toBe('Bearer my-test-jwt');
    expect(getStoredToken()).toBeNull();
    expect(onUnauth).toHaveBeenCalledTimes(1);
  });
});
