import type {
  ApiApp,
  AuthResponse,
  ConfigFileResponse,
  CreatedAppResponse,
  EnvListResponse,
  EnvMergeRule,
  EnvVar,
  GcStatus,
  LoginLog,
  NotificationChannelView,
  SaveScriptResponse,
  ScriptContentResponse,
  ScriptEntry,
  Subscription,
  SystemInfoResponse,
  TaskRunWithName,
  TaskView,
  UserPublic
} from './types';

const TOKEN_STORAGE_KEY = 'seiryu_jwt';

let onUnauthorizedHandler: (() => void) | null = null;

export function setUnauthorizedHandler(fn: () => void) {
  onUnauthorizedHandler = fn;
}

export function getStoredToken(): string | null {
  try {
    return localStorage.getItem(TOKEN_STORAGE_KEY);
  } catch {
    return null;
  }
}

export function setStoredToken(token: string | null) {
  try {
    if (token) {
      localStorage.setItem(TOKEN_STORAGE_KEY, token);
    } else {
      localStorage.removeItem(TOKEN_STORAGE_KEY);
    }
  } catch {
    // ignore storage errors in restricted environments
  }
}

export class ApiError extends Error {
  status: number;
  code: string;
  constructor(status: number, code: string, message: string) {
    super(message);
    this.status = status;
    this.code = code;
  }
}

async function request<T>(path: string, init: RequestInit = {}, auth = true): Promise<T> {
  const headers = new Headers(init.headers);
  if (!headers.has('Content-Type') && init.body && typeof init.body === 'string') {
    headers.set('Content-Type', 'application/json');
  }
  if (auth) {
    const token = getStoredToken();
    if (token) {
      headers.set('Authorization', `Bearer ${token}`);
    }
  }

  const res = await fetch(`/api/v1${path}`, { ...init, headers });

  if (res.status === 401 && auth) {
    setStoredToken(null);
    onUnauthorizedHandler?.();
  }

  if (!res.ok) {
    let code = 'HTTP_ERROR';
    let msg = `Request failed (${res.status})`;
    try {
      const data = await res.json();
      if (data?.code) code = data.code;
      if (data?.message) msg = data.message;
    } catch {
      // non-json error
    }
    throw new ApiError(res.status, code, msg);
  }

  const ct = res.headers.get('content-type') || '';
  if (ct.includes('application/json')) {
    return (await res.json()) as T;
  }
  return (await res.text()) as unknown as T;
}

export const api = {
  // Auth
  authStatus: () => request<{ initialized: boolean }>('/auth/status', {}, false),
  authSetup: (username: string, password: string) =>
    request<AuthResponse>(
      '/auth/setup',
      { method: 'POST', body: JSON.stringify({ username, password }) },
      false
    ),
  authLogin: (username: string, password: string, totp_code?: string) =>
    request<AuthResponse>(
      '/auth/login',
      { method: 'POST', body: JSON.stringify({ username, password, totp_code }) },
      false
    ),
  authMe: () => request<UserPublic>('/auth/me'),
  issueWsTicket: () =>
    request<{ ticket: string; expires_in: number }>('/auth/ws-ticket', { method: 'POST' }),
  changePassword: async (current_password: string, new_password: string) => {
    const res = await request<{ ok: boolean; token?: string }>('/auth/password', {
      method: 'PUT',
      body: JSON.stringify({ current_password, new_password })
    });
    if (res.token) {
      setStoredToken(res.token);
    }
    return res;
  },
  changeUsername: async (new_username: string, password: string) => {
    const res = await request<AuthResponse>('/auth/username', {
      method: 'PUT',
      body: JSON.stringify({ new_username, password })
    });
    setStoredToken(res.token);
    return res;
  },
  twofaStatus: () => request<{ enabled: boolean }>('/auth/2fa/status'),
  twofaSetup: (password: string) =>
    request<{ secret: string; otpauth_uri: string }>('/auth/2fa/setup', {
      method: 'POST',
      body: JSON.stringify({ password })
    }),
  twofaEnable: async (code: string, password: string) => {
    const res = await request<{ enabled: boolean; token?: string }>('/auth/2fa/enable', {
      method: 'POST',
      body: JSON.stringify({ code, password })
    });
    if (res.token) {
      setStoredToken(res.token);
    }
    return res;
  },
  twofaDisable: async (password: string) => {
    const res = await request<{ enabled: boolean; token?: string }>('/auth/2fa/disable', {
      method: 'POST',
      body: JSON.stringify({ password })
    });
    if (res.token) {
      setStoredToken(res.token);
    }
    return res;
  },

  // Scripts
  listScripts: () => request<ScriptEntry[]>('/scripts'),
  getScriptContent: (path: string) =>
    request<ScriptContentResponse>(`/scripts/content?path=${encodeURIComponent(path)}`),
  saveScript: (path: string, content: string, runtime?: string, create_task?: boolean, create_only?: boolean) =>
    request<SaveScriptResponse>('/scripts/content', {
      method: 'PUT',
      body: JSON.stringify({ path, content, runtime, create_task, create_only })
    }),
  deleteScript: (path: string) =>
    request<{ deleted: string }>(`/scripts?path=${encodeURIComponent(path)}`, {
      method: 'DELETE'
    }),
  precacheScript: (path: string) =>
    request<{ triggered: boolean }>('/scripts/precache', {
      method: 'POST',
      body: JSON.stringify({ path })
    }),
  renameScript: (from: string, to: string) =>
    request<{ from: string; to: string }>('/scripts/rename', {
      method: 'POST',
      body: JSON.stringify({ from, to })
    }),

  // Tasks
  listTasks: () => request<TaskView[]>('/tasks'),
  createTask: (payload: {
    name: string;
    script_path: string;
    cron_expr?: string | null;
    labels?: string;
    timeout_secs?: number;
    runtime?: string;
  }) => request<TaskView>('/tasks', { method: 'POST', body: JSON.stringify(payload) }),
  updateTask: (
    id: string,
    patch: {
      name?: string;
      cron_expr?: string | null;
      enabled?: boolean;
      pinned?: boolean;
      labels?: string;
      cron_locked?: boolean;
      timeout_secs?: number;
      runtime?: string;
    }
  ) =>
    request<TaskView>(`/tasks/${encodeURIComponent(id)}`, {
      method: 'PATCH',
      body: JSON.stringify(patch)
    }),
  deleteTask: (id: string) =>
    request<{ deleted: string }>(`/tasks/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  batchTasks: (
    ids: string[],
    action: 'run' | 'kill' | 'enable' | 'disable' | 'delete' | 'pin' | 'unpin'
  ) =>
    request<{ action: string; affected: number }>('/tasks/batch', {
      method: 'POST',
      body: JSON.stringify({ ids, action })
    }),
  runTask: (id: string) =>
    request<{ run_id: string; task_id: string }>(`/tasks/${encodeURIComponent(id)}/run`, {
      method: 'POST'
    }),
  killTask: (id: string) =>
    request<{ killed: boolean }>(`/tasks/${encodeURIComponent(id)}/kill`, {
      method: 'POST'
    }),

  // Runs
  listRuns: (taskId?: string, limit = 50) => {
    const params = new URLSearchParams({ limit: String(limit) });
    if (taskId) params.set('task_id', taskId);
    return request<TaskRunWithName[]>(`/runs?${params.toString()}`);
  },
  getRunLog: (runId: string) => request<string>(`/runs/${encodeURIComponent(runId)}/log`),
  downloadRunLog: async (runId: string, filename: string) => {
    const headers = new Headers();
    const token = getStoredToken();
    if (token) {
      headers.set('Authorization', `Bearer ${token}`);
    }
    const res = await fetch(`/api/v1/runs/${encodeURIComponent(runId)}/log`, { headers });
    if (res.status === 401) {
      setStoredToken(null);
      onUnauthorizedHandler?.();
    }
    if (!res.ok) {
      let code = 'HTTP_ERROR';
      let msg = `Request failed (${res.status})`;
      try {
        const data = await res.json();
        if (data?.code) code = data.code;
        if (data?.message) msg = data.message;
      } catch {
        // non-json error
      }
      throw new ApiError(res.status, code, msg);
    }
    const blob = await res.blob();
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = filename;
    document.body.appendChild(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  },
  killRun: (runId: string) =>
    request<{ killed: boolean }>(`/runs/${encodeURIComponent(runId)}/kill`, {
      method: 'POST'
    }),

  // Envs
  listEnvs: () => request<EnvListResponse>('/envs'),
  createEnv: (payload: {
    key: string;
    value: string;
    remark?: string;
    enabled?: boolean;
    sort_order?: number;
  }) => request<EnvVar>('/envs', { method: 'POST', body: JSON.stringify(payload) }),
  updateEnv: (
    id: string,
    payload: {
      key?: string;
      value?: string;
      remark?: string;
      enabled?: boolean;
      sort_order?: number;
    }
  ) =>
    request<EnvVar>(`/envs/${encodeURIComponent(id)}`, {
      method: 'PATCH',
      body: JSON.stringify(payload)
    }),
  deleteEnv: (id: string) =>
    request<{ deleted: string }>(`/envs/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  batchEnvs: (ids: string[], action: 'enable' | 'disable' | 'delete') =>
    request<{ action: string; affected: number }>('/envs/batch', {
      method: 'POST',
      body: JSON.stringify({ ids, action })
    }),
  setEnvDelimiter: (key: string, delimiter: string) =>
    request<EnvMergeRule>(`/envs/delimiter/${encodeURIComponent(key)}`, {
      method: 'PUT',
      body: JSON.stringify({ delimiter })
    }),

  // Notifications (SMTP + Webhook)
  listChannels: () => request<NotificationChannelView[]>('/notify/channels'),
  createChannel: (payload: {
    name: string;
    kind: 'smtp' | 'webhook';
    enabled: boolean;
    on_success: boolean;
    on_failure: boolean;
    config: Record<string, unknown>;
  }) =>
    request<NotificationChannelView>('/notify/channels', {
      method: 'POST',
      body: JSON.stringify(payload)
    }),
  updateChannel: (
    id: string,
    payload: {
      name?: string;
      enabled?: boolean;
      on_success?: boolean;
      on_failure?: boolean;
      config?: Record<string, unknown>;
    }
  ) =>
    request<NotificationChannelView>(`/notify/channels/${encodeURIComponent(id)}`, {
      method: 'PATCH',
      body: JSON.stringify(payload)
    }),
  deleteChannel: (id: string) =>
    request<{ deleted: string }>(`/notify/channels/${encodeURIComponent(id)}`, {
      method: 'DELETE'
    }),
  testChannel: (id: string) =>
    request<{ sent: boolean }>(`/notify/channels/${encodeURIComponent(id)}/test`, {
      method: 'POST',
      body: JSON.stringify({})
    }),

  // Subscriptions (Qinglong repo/file sync)
  listSubscriptions: () => request<Subscription[]>('/subscriptions'),
  createSubscription: (payload: {
    name: string;
    url: string;
    sub_type: 'file' | 'repo';
    branch?: string;
    whitelist?: string;
    blacklist?: string;
    proxy_url?: string;
    cron_expr?: string | null;
    enabled?: boolean;
  }) => request<Subscription>('/subscriptions', { method: 'POST', body: JSON.stringify(payload) }),
  updateSubscription: (
    id: string,
    payload: {
      name?: string;
      url?: string;
      sub_type?: 'file' | 'repo';
      branch?: string;
      whitelist?: string;
      blacklist?: string;
      proxy_url?: string;
      cron_expr?: string | null;
      enabled?: boolean;
    }
  ) =>
    request<Subscription>(`/subscriptions/${encodeURIComponent(id)}`, {
      method: 'PATCH',
      body: JSON.stringify(payload)
    }),
  deleteSubscription: (id: string) =>
    request<{ deleted: string }>(`/subscriptions/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  syncSubscription: (id: string) =>
    request<{ subscription: Subscription; synced_scripts: string[] }>(
      `/subscriptions/${encodeURIComponent(id)}/sync`,
      { method: 'POST' }
    ),

  // Config file (config.sh)
  getConfigFile: () => request<ConfigFileResponse>('/config-file'),
  saveConfigFile: (content: string) =>
    request<ConfigFileResponse>('/config-file', {
      method: 'PUT',
      body: JSON.stringify({ content })
    }),

  // OpenAPI Applications
  listApps: () => request<ApiApp[]>('/apps'),
  createApp: (name: string, scopes = 'all') =>
    request<CreatedAppResponse>('/apps', {
      method: 'POST',
      body: JSON.stringify({ name, scopes })
    }),
  updateApp: (id: string, payload: { name?: string; scopes?: string; enabled?: boolean }) =>
    request<ApiApp>(`/apps/${encodeURIComponent(id)}`, {
      method: 'PATCH',
      body: JSON.stringify(payload)
    }),
  resetAppSecret: (id: string) =>
    request<CreatedAppResponse>(`/apps/${encodeURIComponent(id)}/reset`, { method: 'POST' }),
  deleteApp: (id: string) =>
    request<{ deleted: string }>(`/apps/${encodeURIComponent(id)}`, { method: 'DELETE' }),

  // System & GC & Login Logs
  systemInfo: () => request<SystemInfoResponse>('/system/info'),
  triggerGc: () => request<GcStatus>('/system/gc', { method: 'POST' }),
  gcStatus: () => request<GcStatus>('/system/gc/status'),
  listLoginLogs: () => request<LoginLog[]>('/system/login-logs'),
  clearLoginLogs: () => request<{ cleared: boolean }>('/system/login-logs', { method: 'DELETE' }),
  exportBackup: () => request<Record<string, unknown>>('/system/backup'),
  getSettings: () => request<Record<string, string>>('/settings'),
  updateSettings: (patch: {
    default_env_delimiter?: string;
    log_retention_days?: number;
    default_timeout_secs?: number;
    npm_registry?: string;
    theme?: string;
    list_density?: string;
  }) => request<Record<string, string>>('/settings', { method: 'PUT', body: JSON.stringify(patch) })
};
