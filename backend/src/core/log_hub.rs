use std::sync::Mutex;

use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

const CHANNEL_CAPACITY: usize = 512;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LogEvent {
    Log {
        #[serde(skip_serializing_if = "Option::is_none")]
        seq: Option<u64>,
        stream: String,
        line: String,
        ts: String,
    },
    Status {
        status: String,
        exit_code: Option<i64>,
        duration_ms: Option<i64>,
        finished_at: Option<String>,
    },
}

struct ChannelEntry {
    tx: broadcast::Sender<LogEvent>,
    /// Synchronizes `(flushed_bytes, flushed_seq)` with broadcast send/subscribe so WebSocket
    /// clients can seek directly to the flushed tail offset without scanning from byte 0.
    progress: Mutex<(u64, u64)>,
}

pub struct LogHub {
    channels: DashMap<String, ChannelEntry>,
}

impl Default for LogHub {
    fn default() -> Self {
        Self::new()
    }
}

impl LogHub {
    pub fn new() -> Self {
        Self {
            channels: DashMap::new(),
        }
    }

    pub fn open_channel(&self, run_id: &str) -> broadcast::Sender<LogEvent> {
        let (tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        self.channels.insert(
            run_id.to_string(),
            ChannelEntry {
                tx: tx.clone(),
                progress: Mutex::new((0, 0)),
            },
        );
        tx
    }

    pub fn subscribe(&self, run_id: &str) -> Option<broadcast::Receiver<LogEvent>> {
        self.channels.get(run_id).map(|entry| entry.tx.subscribe())
    }

    pub fn subscribe_with_snapshot(
        &self,
        run_id: &str,
    ) -> Option<(broadcast::Receiver<LogEvent>, u64, u64)> {
        self.channels.get(run_id).map(|entry| {
            let guard = entry.progress.lock().unwrap_or_else(|e| e.into_inner());
            let (flushed_bytes, flushed_seq) = *guard;
            let rx = entry.tx.subscribe();
            (rx, flushed_bytes, flushed_seq)
        })
    }

    pub fn commit_and_publish(
        &self,
        run_id: &str,
        flushed_bytes: u64,
        flushed_seq: u64,
        events: &mut Vec<LogEvent>,
    ) {
        if let Some(entry) = self.channels.get(run_id) {
            let mut guard = entry.progress.lock().unwrap_or_else(|e| e.into_inner());
            *guard = (flushed_bytes, flushed_seq);
            for evt in events.drain(..) {
                let _ = entry.tx.send(evt);
            }
        } else {
            events.clear();
        }
    }

    pub fn publish(&self, run_id: &str, event: LogEvent) {
        if let Some(entry) = self.channels.get(run_id) {
            let _guard = entry.progress.lock().unwrap_or_else(|e| e.into_inner());
            let _ = entry.tx.send(event);
        }
    }

    pub fn close_channel(&self, run_id: &str) {
        self.channels.remove(run_id);
    }
}
