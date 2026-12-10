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

pub struct LogHub {
    channels: DashMap<String, broadcast::Sender<LogEvent>>,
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
        self.channels.insert(run_id.to_string(), tx.clone());
        tx
    }

    pub fn subscribe(&self, run_id: &str) -> Option<broadcast::Receiver<LogEvent>> {
        self.channels.get(run_id).map(|tx| tx.subscribe())
    }

    pub fn publish(&self, run_id: &str, event: LogEvent) {
        if let Some(tx) = self.channels.get(run_id) {
            let _ = tx.send(event);
        }
    }

    pub fn close_channel(&self, run_id: &str) {
        self.channels.remove(run_id);
    }
}
