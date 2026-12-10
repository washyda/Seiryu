export interface UserPublic {
  id: string;
  username: string;
}

export interface AuthResponse {
  token: string;
  user: UserPublic;
}

export interface Task {
  id: string;
  name: string;
  script_path: string;
  runtime: 'bun' | 'shell' | string;
  cron_expr: string | null;
  enabled: number;
  pinned: number;
  labels: string;
  subscription_id: string | null;
  cron_locked: number;
  timeout_secs: number;
  precache_status: 'idle' | 'running' | 'ready' | 'failed' | string;
  precache_error: string | null;
  last_run_id: string | null;
  last_status: string | null;
  last_duration_ms: number | null;
  last_run_at: string | null;
  next_run_at: string | null;
  created_at: string;
  updated_at: string;
}

export interface TaskView extends Task {
  is_running: boolean;
  active_run_id: string | null;
}

export interface ScriptEntry {
  path: string;
  name: string;
  size_bytes: number;
  modified_at: string | null;
  runtime: string;
  task_id: string | null;
  cron_expr: string | null;
  enabled: boolean | null;
  precache_status: string | null;
}

export interface ScriptMetadata {
  name: string | null;
  cron: string | null;
  timeout_secs: number | null;
}

export interface ScriptContentResponse {
  path: string;
  content: string;
  metadata: ScriptMetadata;
  runtime: string;
  task: Task | null;
}

export interface SaveScriptResponse {
  path: string;
  metadata: ScriptMetadata;
  task: Task | null;
  precache_triggered: boolean;
}

export interface TaskRunWithName {
  id: string;
  task_id: string;
  task_name: string;
  script_path: string;
  trigger_type: 'cron' | 'manual' | string;
  status: 'running' | 'success' | 'failed' | 'timeout' | 'killed' | string;
  pid: number | null;
  exit_code: number | null;
  started_at: string;
  finished_at: string | null;
  duration_ms: number | null;
  log_path: string;
}

export interface EnvVar {
  id: string;
  key: string;
  value: string;
  remark: string;
  enabled: number;
  sort_order: number;
  created_at: string;
  updated_at: string;
}

export interface EnvMergeRule {
  key: string;
  delimiter: string;
}

export interface EnvListResponse {
  items: EnvVar[];
  merge_rules: EnvMergeRule[];
  default_delimiter: string;
}

export interface SmtpConfig {
  host: string;
  port: number;
  tls_mode: 'ssl' | 'starttls' | 'none';
  username: string;
  password: string;
  from: string;
  to: string[];
}

export interface WebhookConfig {
  url: string;
  method: string;
  headers: Record<string, string>;
  body_template?: string | null;
}

export interface NotificationChannelView {
  id: string;
  name: string;
  kind: 'smtp' | 'webhook';
  enabled: boolean;
  on_success: boolean;
  on_failure: boolean;
  config: SmtpConfig | WebhookConfig | Record<string, unknown>;
  created_at: string;
  updated_at: string;
}

export interface RuntimeProbe {
  name: string;
  available: boolean;
  version: string | null;
}

export interface GcStatus {
  running: boolean;
  phase: string;
  total_scripts: number;
  precached_scripts: number;
  failed_scripts: number;
  last_run_at: string | null;
  last_error: string | null;
  freed_bytes: number;
}

export interface SystemInfoResponse {
  version: string;
  rss_bytes: number;
  bun_cache_bytes: number;
  bun_cache_dir: string;
  runtimes: RuntimeProbe[];
  gc: GcStatus;
}

export type LogEvent =
  | {
      type: 'log';
      seq?: number;
      stream: 'stdout' | 'stderr' | 'system' | string;
      line: string;
      ts: string;
    }
  | {
      type: 'status';
      status: string;
      exit_code: number | null;
      duration_ms: number | null;
      finished_at: string | null;
    };

export interface Subscription {
  id: string;
  name: string;
  url: string;
  sub_type: 'file' | 'repo' | string;
  branch: string;
  whitelist: string;
  blacklist: string;
  proxy_url: string;
  cron_expr: string | null;
  enabled: number;
  status: string;
  last_sync_at: string | null;
  last_log: string;
  created_at: string;
  updated_at: string;
}

export interface ConfigFileResponse {
  path: string;
  content: string;
  parsed_exports: number;
}

export interface LoginLog {
  id: string;
  username: string;
  ip: string;
  user_agent: string;
  status: 'success' | 'failed' | 'rate_limited' | string;
  created_at: string;
}

export interface ApiApp {
  id: string;
  name: string;
  client_id: string;
  token_prefix: string;
  scopes: string;
  enabled: number;
  last_used_at: string | null;
  created_at: string;
  updated_at: string;
}

export interface CreatedAppResponse {
  app: ApiApp;
  api_token: string;
}
