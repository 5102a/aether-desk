//! Host-side idempotent operation ledger keyed by `(peer_id, operation_id)`.
//!
//! An operation is claimed exactly once: the first submission executes the action, while
//! duplicate submissions (e.g. client retry after a lost receipt) attach to the existing entry
//! and replay the same terminal result without re-running side effects. Entries are bounded and
//! evict only terminal operations.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use aether_protocol::tunnel::{OperationRecord, OperationStatus};
use tokio::sync::watch;

const DEFAULT_MAX_ENTRIES: usize = 1024;

type LedgerKey = (String, String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimOutcome {
    /// This caller owns the single execution of the operation.
    Execute,
    /// The operation already exists (running or terminal); its current record is replayed.
    Existing { record: OperationRecord },
    /// All ledger slots are occupied by running operations.
    Full,
}

struct LedgerEntry {
    tx: watch::Sender<OperationRecord>,
    submit_attempts: u64,
}

struct LedgerInner {
    entries: HashMap<LedgerKey, LedgerEntry>,
    order: VecDeque<LedgerKey>,
    max_entries: usize,
}

impl LedgerInner {
    fn evict_completed(&mut self) {
        let mut index = 0;
        while self.entries.len() >= self.max_entries && index < self.order.len() {
            let key = self.order[index].clone();
            let removable = match self.entries.get(&key) {
                None => true,
                Some(entry) => entry.tx.borrow().status != OperationStatus::Running,
            };
            if removable {
                self.entries.remove(&key);
                self.order.remove(index);
            } else {
                index += 1;
            }
        }
    }
}

#[derive(Clone)]
pub struct OperationLedger {
    inner: Arc<Mutex<LedgerInner>>,
}

impl Default for OperationLedger {
    fn default() -> Self {
        Self::new()
    }
}

impl OperationLedger {
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_MAX_ENTRIES)
    }

    pub fn with_capacity(max_entries: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(LedgerInner {
                entries: HashMap::new(),
                order: VecDeque::new(),
                max_entries: max_entries.max(1),
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, LedgerInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn key(peer_id: &str, operation_id: &str) -> LedgerKey {
        (peer_id.to_ascii_lowercase(), operation_id.to_string())
    }

    /// Claim an operation. First submission inserts a `Running` record (`execution_count = 1`);
    /// duplicate submissions increment `submit_attempts` and return the existing record without
    /// authorizing another execution.
    pub fn claim(&self, peer_id: &str, operation_id: &str) -> ClaimOutcome {
        let key = Self::key(peer_id, operation_id);
        let mut inner = self.lock();
        if let Some(entry) = inner.entries.get_mut(&key) {
            entry.submit_attempts = entry.submit_attempts.saturating_add(1);
            return ClaimOutcome::Existing {
                record: entry.tx.borrow().clone(),
            };
        }
        if inner.entries.len() >= inner.max_entries {
            inner.evict_completed();
        }
        if inner.entries.len() >= inner.max_entries {
            return ClaimOutcome::Full;
        }
        let record = OperationRecord {
            operation_id: operation_id.to_string(),
            status: OperationStatus::Running,
            exit_code: None,
            stdout: Vec::new(),
            stderr: Vec::new(),
            error: None,
            execution_count: 1,
        };
        let (tx, _rx) = watch::channel(record);
        inner.entries.insert(
            key.clone(),
            LedgerEntry {
                tx,
                submit_attempts: 1,
            },
        );
        inner.order.push_back(key);
        ClaimOutcome::Execute
    }

    /// Publish the terminal record for an existing operation. Returns `false` if the entry was
    /// never claimed or was evicted.
    pub fn complete(&self, peer_id: &str, operation_id: &str, record: OperationRecord) -> bool {
        let key = Self::key(peer_id, operation_id);
        let inner = self.lock();
        match inner.entries.get(&key) {
            Some(entry) => {
                entry.tx.send_replace(record);
                true
            }
            None => false,
        }
    }

    /// Non-blocking snapshot of an operation record.
    pub fn query(&self, peer_id: &str, operation_id: &str) -> Option<OperationRecord> {
        let key = Self::key(peer_id, operation_id);
        let inner = self.lock();
        inner
            .entries
            .get(&key)
            .map(|entry| entry.tx.borrow().clone())
    }

    /// Number of submit attempts received for this operation (including duplicate replays).
    pub fn submit_attempts(&self, peer_id: &str, operation_id: &str) -> u64 {
        let key = Self::key(peer_id, operation_id);
        let inner = self.lock();
        inner
            .entries
            .get(&key)
            .map(|entry| entry.submit_attempts)
            .unwrap_or(0)
    }

    /// Wait until the operation reaches a terminal state or `timeout` elapses. Returns the latest
    /// record snapshot (which may still be `Running` on timeout), or `None` if unknown.
    pub async fn wait_terminal(
        &self,
        peer_id: &str,
        operation_id: &str,
        timeout: Duration,
    ) -> Option<OperationRecord> {
        let key = Self::key(peer_id, operation_id);
        let mut rx = {
            let inner = self.lock();
            inner.entries.get(&key)?.tx.subscribe()
        };
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let record = rx.borrow_and_update().clone();
            if record.status != OperationStatus::Running {
                return Some(record);
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Some(record);
            }
            match tokio::time::timeout(remaining, rx.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) | Err(_) => return Some(rx.borrow().clone()),
            }
        }
    }

    pub fn len(&self) -> usize {
        self.lock().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, status: OperationStatus) -> OperationRecord {
        OperationRecord {
            operation_id: id.to_string(),
            status,
            exit_code: Some(0),
            stdout: Vec::new(),
            stderr: Vec::new(),
            error: None,
            execution_count: 1,
        }
    }

    #[test]
    fn claim_executes_once_and_replays_existing_record() {
        let ledger = OperationLedger::new();
        assert_eq!(ledger.claim("peer-a", "op-1"), ClaimOutcome::Execute);
        let first = ledger.query("peer-a", "op-1").expect("record");
        assert_eq!(first.status, OperationStatus::Running);
        assert_eq!(first.execution_count, 1);
        assert_eq!(ledger.submit_attempts("peer-a", "op-1"), 1);

        assert_eq!(
            ledger.claim("PEER-A", "op-1"),
            ClaimOutcome::Existing {
                record: first.clone()
            }
        );
        assert_eq!(ledger.submit_attempts("peer-a", "op-1"), 2);

        let done = record("op-1", OperationStatus::Succeeded);
        assert!(ledger.complete("peer-a", "op-1", done.clone()));
        assert_eq!(
            ledger.claim("peer-a", "op-1"),
            ClaimOutcome::Existing {
                record: done.clone()
            }
        );
        assert_eq!(ledger.query("peer-a", "op-1"), Some(done));
        assert_eq!(ledger.submit_attempts("peer-a", "op-1"), 3);
    }

    #[test]
    fn ledger_is_scoped_by_peer_and_handles_capacity_eviction() {
        let ledger = OperationLedger::with_capacity(2);
        assert_eq!(ledger.claim("peer-a", "same"), ClaimOutcome::Execute);
        // Different peer with the same operation id gets an independent entry.
        assert_eq!(ledger.claim("peer-b", "same"), ClaimOutcome::Execute);
        assert_eq!(ledger.len(), 2);

        // Both running: capacity full and nothing can be evicted.
        assert_eq!(ledger.claim("peer-c", "third"), ClaimOutcome::Full);
        assert_eq!(ledger.len(), 2);

        // Complete one entry so the next claim can evict it.
        assert!(ledger.complete("peer-a", "same", record("same", OperationStatus::Succeeded)));
        assert_eq!(ledger.claim("peer-c", "third"), ClaimOutcome::Execute);
        assert_eq!(ledger.len(), 2);
        assert_eq!(ledger.query("peer-a", "same"), None);
        assert!(ledger.query("peer-b", "same").is_some());
        assert!(ledger.query("peer-c", "third").is_some());
    }

    #[tokio::test]
    async fn wait_terminal_wakes_when_completion_is_published() {
        let ledger = OperationLedger::new();
        assert_eq!(ledger.claim("peer-a", "op-wait"), ClaimOutcome::Execute);
        let waiter = {
            let ledger = ledger.clone();
            tokio::spawn(async move {
                ledger
                    .wait_terminal("peer-a", "op-wait", Duration::from_secs(2))
                    .await
            })
        };
        tokio::task::yield_now().await;
        let done = record("op-wait", OperationStatus::Succeeded);
        assert!(ledger.complete("peer-a", "op-wait", done.clone()));
        let got = waiter.await.unwrap().expect("terminal record");
        assert_eq!(got, done);
    }

    #[tokio::test]
    async fn wait_terminal_timeout_returns_running_snapshot_and_unknown_returns_none() {
        let ledger = OperationLedger::new();
        assert_eq!(ledger.claim("peer-a", "op-slow"), ClaimOutcome::Execute);
        let snapshot = ledger
            .wait_terminal("peer-a", "op-slow", Duration::from_millis(10))
            .await
            .expect("snapshot");
        assert_eq!(snapshot.status, OperationStatus::Running);
        assert!(ledger
            .wait_terminal("peer-a", "missing", Duration::from_millis(10))
            .await
            .is_none());
    }
}
