import { api } from './api';
import type { LogEvent } from './types';

export function connectRunLogs(
  runId: string,
  callbacks: {
    onEvent: (evt: LogEvent) => void;
    onOpen?: () => void;
    onClose?: () => void;
    onError?: () => void;
  }
): () => void {
  let closed = false;
  let ws: WebSocket | null = null;

  (async () => {
    try {
      const { ticket } = await api.issueWsTicket();
      if (closed) return;
      const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
      const url = `${proto}//${window.location.host}/api/v1/ws/runs/${encodeURIComponent(runId)}?ticket=${encodeURIComponent(ticket)}`;

      ws = new WebSocket(url);
      ws.onopen = () => callbacks.onOpen?.();
      ws.onerror = () => callbacks.onError?.();
      ws.onclose = () => callbacks.onClose?.();
      ws.onmessage = (msg) => {
        try {
          const parsed = JSON.parse(msg.data) as LogEvent;
          callbacks.onEvent(parsed);
        } catch {
          callbacks.onEvent({
            type: 'log',
            stream: 'stdout',
            line: String(msg.data),
            ts: ''
          });
        }
      };
    } catch {
      if (!closed) {
        callbacks.onError?.();
        callbacks.onClose?.();
      }
    }
  })();

  return () => {
    closed = true;
    if (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING)) {
      ws.close();
    }
  };
}
