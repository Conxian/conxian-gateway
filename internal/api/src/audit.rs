//! Append-only audit sink for security-relevant gateway events.
//!
//! The gateway is a pass-through for compliance data and must not retain PII;
//! an audit event therefore carries only a kind, a redacted subject (tenant or
//! service id) and a short detail. Sinks are pluggable: an in-memory ring for
//! tests and a durable JSON-lines file for single-host deployments. A shared,
//! ordered sink (e.g. Postgres) can implement [`AuditSink`] without touching
//! call sites.

use std::collections::VecDeque;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

/// One audit record. `kind` is a stable, low-cardinality tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditEvent {
    pub kind: &'static str,
    pub subject: String,
    pub detail: String,
}

impl AuditEvent {
    pub fn new(kind: &'static str, subject: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            kind,
            subject: subject.into(),
            detail: detail.into(),
        }
    }
}

/// A sink that records audit events. Implementations must be safe to call from
/// many request tasks and must never block the request path on failure.
pub trait AuditSink: Send + Sync {
    fn record(&self, event: AuditEvent);
}

/// Bounded, append-only in-memory sink. When full, the oldest event is dropped
/// so the newest `capacity` events are always retained.
pub struct InMemoryAuditSink {
    inner: Mutex<VecDeque<AuditEvent>>,
    capacity: usize,
}

impl InMemoryAuditSink {
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: Mutex::new(VecDeque::with_capacity(capacity.max(1))),
            capacity: capacity.max(1),
        }
    }

    pub fn snapshot(&self) -> Vec<AuditEvent> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    pub fn len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl AuditSink for InMemoryAuditSink {
    fn record(&self, event: AuditEvent) {
        let mut q = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if q.len() >= self.capacity {
            q.pop_front();
        }
        q.push_back(event);
    }
}

/// Durable, append-only JSON-lines file sink. Ordering is preserved within a
/// process by a single writer lock; a write failure is swallowed so auditing
/// can never break the request path.
pub struct FileAuditSink {
    inner: Mutex<std::fs::File>,
}

impl FileAuditSink {
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        Ok(Self {
            inner: Mutex::new(file),
        })
    }
}

impl AuditSink for FileAuditSink {
    fn record(&self, event: AuditEvent) {
        let line = serde_json::json!({
            "kind": event.kind,
            "subject": event.subject,
            "detail": event.detail,
        });
        let mut file = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = writeln!(file, "{line}");
        let _ = file.flush();
    }
}

/// Durable, append-only JSON-lines file sink that rotates to `<path>.1` once
/// the current file would exceed `max_bytes`, so disk use stays bounded while
/// ordering within the current file is preserved.
pub struct RotatingFileAuditSink {
    path: std::path::PathBuf,
    max_bytes: u64,
    inner: Mutex<RotatingState>,
}

struct RotatingState {
    file: std::fs::File,
    bytes: u64,
}

impl RotatingFileAuditSink {
    pub fn open(path: impl AsRef<Path>, max_bytes: u64) -> std::io::Result<Self> {
        let path = path.as_ref().to_path_buf();
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        let bytes = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self {
            path,
            max_bytes: max_bytes.max(1),
            inner: Mutex::new(RotatingState { file, bytes }),
        })
    }
}

impl AuditSink for RotatingFileAuditSink {
    fn record(&self, event: AuditEvent) {
        let line = serde_json::json!({
            "kind": event.kind,
            "subject": event.subject,
            "detail": event.detail,
        })
        .to_string();
        let mut state = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let needed = line.len() as u64 + 1;
        if state.bytes > 0 && state.bytes + needed > self.max_bytes {
            let mut rotated = self.path.clone().into_os_string();
            rotated.push(".1");
            if std::fs::rename(&self.path, &rotated).is_ok() {
                if let Ok(file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&self.path)
                {
                    state.file = file;
                    state.bytes = 0;
                }
            }
        }
        if writeln!(state.file, "{line}").is_ok() {
            state.bytes += needed;
        }
        let _ = state.file.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_memory_sink_is_append_only_and_bounded() {
        let sink = InMemoryAuditSink::new(2);
        sink.record(AuditEvent::new("auth_denied", "t1", "missing key"));
        sink.record(AuditEvent::new("rate_limited", "t2", "over budget"));
        sink.record(AuditEvent::new("auth_denied", "t3", "bad jwt"));
        let events = sink.snapshot();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].subject, "t2");
        assert_eq!(events[1].subject, "t3");
    }

    #[test]
    fn file_sink_appends_json_lines() {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "conxian-audit-test-{}-{}.log",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        {
            let sink = FileAuditSink::open(&path).expect("open sink");
            sink.record(AuditEvent::new("auth_denied", "t1", "missing key"));
            sink.record(AuditEvent::new("rate_limited", "t2", "over budget"));
        }
        let body = std::fs::read_to_string(&path).expect("read log");
        let _ = std::fs::remove_file(&path);
        let lines: Vec<&str> = body.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("\"kind\":\"auth_denied\""));
        assert!(lines[1].contains("\"kind\":\"rate_limited\""));
    }

    #[test]
    fn rotating_sink_bounds_file_and_keeps_previous() {
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "conxian-audit-rot-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("audit.jsonl");
        let sink = RotatingFileAuditSink::open(&path, 140).expect("open");
        for i in 0..20 {
            sink.record(AuditEvent::new(
                "rate_limited",
                format!("t{i}"),
                "over budget",
            ));
        }
        let current = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let rotated = dir.join("audit.jsonl.1");
        assert!(rotated.exists(), "expected a rotated file");
        assert!(
            current <= 200,
            "current file should be bounded, got {current}"
        );
        let body = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(!body.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
