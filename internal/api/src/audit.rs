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
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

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

/// Shared, durable, ordered audit sink backed by Postgres (#1396).
///
/// `record` is non-blocking: it hands the event to a bounded channel drained by
/// a dedicated writer thread, so auditing never stalls the request path. A full
/// channel drops the event and increments a counter (audit must not fail a
/// request); the counter is exposed for metrics. Rows are inserted in arrival
/// order, and a periodic prune enforces the retention window.
pub struct PostgresAuditSink {
    tx: tokio::sync::mpsc::Sender<AuditEvent>,
    dropped: Arc<AtomicU64>,
}

impl PostgresAuditSink {
    /// Build a shared sink over `pool`. `retention_days` bounds how long rows
    /// are kept; the writer prunes once at startup and every six hours.
    pub fn new(pool: sqlx::PgPool, capacity: usize, retention_days: u32) -> Self {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<AuditEvent>(capacity.max(1));
        let dropped = Arc::new(AtomicU64::new(0));
        let spawned = std::thread::Builder::new()
            .name("audit-pg-writer".into())
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    tracing::error!("audit writer runtime failed to start");
                    return;
                };
                runtime.block_on(async move {
                    let retention_days = retention_days.max(1) as i32;
                    prune_older_than(&pool, retention_days).await;
                    let mut prune =
                        tokio::time::interval(std::time::Duration::from_secs(6 * 60 * 60));
                    prune.tick().await;
                    loop {
                        tokio::select! {
                            maybe = rx.recv() => match maybe {
                                Some(event) => {
                                    if let Err(err) = insert_event(&pool, &event).await {
                                        tracing::warn!(error = %err, "audit insert failed");
                                    }
                                }
                                None => break,
                            },
                            _ = prune.tick() => prune_older_than(&pool, retention_days).await,
                        }
                    }
                });
            });
        if let Err(err) = spawned {
            tracing::error!(error = %err, "audit writer thread failed to start");
        }
        Self { tx, dropped }
    }

    /// Events dropped because the writer could not keep up.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    fn without_writer(capacity: usize) -> Self {
        let (tx, rx) = tokio::sync::mpsc::channel::<AuditEvent>(capacity.max(1));
        drop(rx);
        Self {
            tx,
            dropped: Arc::new(AtomicU64::new(0)),
        }
    }
}

impl AuditSink for PostgresAuditSink {
    fn record(&self, event: AuditEvent) {
        if self.tx.try_send(event).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            AUDIT_DROPPED_TOTAL.fetch_add(1, Ordering::Relaxed);
        }
    }
}

async fn insert_event(pool: &sqlx::PgPool, event: &AuditEvent) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO gateway_audit_events (kind, subject, detail) VALUES ($1, $2, $3)")
        .bind(event.kind)
        .bind(&event.subject)
        .bind(&event.detail)
        .execute(pool)
        .await
        .map(|_| ())
}

async fn prune_older_than(pool: &sqlx::PgPool, retention_days: i32) {
    let result = sqlx::query(
        "DELETE FROM gateway_audit_events \
         WHERE recorded_at < now() - make_interval(days => $1)",
    )
    .bind(retention_days)
    .execute(pool)
    .await;
    if let Err(err) = result {
        tracing::warn!(error = %err, "audit retention prune failed");
    }
}

/// True when `AUDIT_BACKEND` selects the shared Postgres sink.
pub fn shared_backend_requested() -> bool {
    matches!(
        std::env::var("AUDIT_BACKEND")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "postgres" | "shared" | "db"
    )
}

static GLOBAL_AUDIT_SINK: OnceLock<Arc<dyn AuditSink>> = OnceLock::new();

/// Process-wide count of events dropped because a sink could not keep up.
///
/// The per-sink counter is not reachable through `Arc<dyn AuditSink>`, so the
/// drop path also increments this global. It is exported as
/// `conxian_audit_events_dropped_total`; without an export, silent audit loss
/// is indistinguishable from a quiet system.
static AUDIT_DROPPED_TOTAL: AtomicU64 = AtomicU64::new(0);

/// Events dropped process-wide because a sink could not keep up.
pub fn dropped_total() -> u64 {
    AUDIT_DROPPED_TOTAL.load(Ordering::Relaxed)
}

/// Install the process-wide shared audit sink (called once at startup).
pub fn set_global_audit_sink(sink: Arc<dyn AuditSink>) {
    let _ = GLOBAL_AUDIT_SINK.set(sink);
}

/// The process-wide shared audit sink, when one was installed.
pub fn global_audit_sink() -> Option<Arc<dyn AuditSink>> {
    GLOBAL_AUDIT_SINK.get().cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn postgres_sink_counts_drops_when_writer_is_gone() {
        let sink = PostgresAuditSink::without_writer(4);
        sink.record(AuditEvent::new("auth_denied", "t1", "a"));
        sink.record(AuditEvent::new("rate_limited", "t2", "b"));
        assert_eq!(sink.dropped(), 2);
    }

    #[tokio::test]
    async fn postgres_sink_persists_in_order_when_database_available() {
        let Ok(url) = std::env::var("AUDIT_TEST_DATABASE_URL") else {
            return;
        };
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&url)
            .await
            .expect("connect");
        crate::mor_webhook_store::run_migrations(&pool)
            .await
            .expect("migrate");
        sqlx::query("DELETE FROM gateway_audit_events")
            .execute(&pool)
            .await
            .ok();
        let sink = PostgresAuditSink::new(pool.clone(), 16, 30);
        sink.record(AuditEvent::new("auth_denied", "t1", "a"));
        sink.record(AuditEvent::new("rate_limited", "t2", "b"));
        sink.record(AuditEvent::new("key_rotated", "t3", "c"));
        let mut kinds: Vec<String> = Vec::new();
        for _ in 0..60 {
            kinds = sqlx::query_scalar::<_, String>(
                "SELECT kind FROM gateway_audit_events ORDER BY id",
            )
            .fetch_all(&pool)
            .await
            .expect("select");
            if kinds.len() == 3 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(kinds, vec!["auth_denied", "rate_limited", "key_rotated"]);
    }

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
