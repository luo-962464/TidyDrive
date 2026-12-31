//! Bounded worker lane manager with automatic panic isolation and active-lane accounting.
//!
//! Prevents unbounded thread fan-out and guarantees mutating disk tasks serialize cleanly
//! on the single-writer mutation lane while read-only scans and HTTP calls stay isolated.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskLane {
    Scan,
    Mutate,
    Net,
}

struct LaneGate {
    active: Mutex<usize>,
    cv: Condvar,
    cap: usize,
}

impl LaneGate {
    fn new(cap: usize) -> Self {
        Self { active: Mutex::new(0), cv: Condvar::new(), cap }
    }

    fn acquire(&self) {
        if let Ok(mut g) = self.active.lock() {
            while *g >= self.cap {
                match self.cv.wait(g) {
                    Ok(next) => g = next,
                    Err(_) => return,
                }
            }
            *g += 1;
        }
    }

    fn release(&self) {
        if let Ok(mut g) = self.active.lock() {
            *g = g.saturating_sub(1);
            self.cv.notify_one();
        }
    }
}

pub struct TaskManager {
    scan_gate: Arc<LaneGate>,
    mutate_gate: Arc<LaneGate>,
    net_gate: Arc<LaneGate>,
    in_flight: Arc<AtomicUsize>,
}

impl Default for TaskManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskManager {
    pub fn new() -> Self {
        Self {
            scan_gate: Arc::new(LaneGate::new(8)),
            mutate_gate: Arc::new(LaneGate::new(1)),
            net_gate: Arc::new(LaneGate::new(3)),
            in_flight: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn lane_for(task: &'static str) -> TaskLane {
        match task {
            "cleanup" | "empty_rb" | "archive" | "vault" | "migrate" | "restore" | "repair" | "unmount" | "relink" | "dup_hl" | "weekly_task" => TaskLane::Mutate,
            "ai" | "net" | "rulepack" | "update" => TaskLane::Net,
            _ => TaskLane::Scan,
        }
    }

    #[allow(dead_code)]
    pub fn active_count(&self) -> usize {
        self.in_flight.load(Ordering::Relaxed)
    }

    pub fn spawn_panic_safe<F, P>(&self, task: &'static str, work: F, on_panic: P)
    where
        F: FnOnce() + Send + 'static,
        P: FnOnce(&'static str, String) + Send + 'static,
    {
        let gate = match Self::lane_for(task) {
            TaskLane::Scan => self.scan_gate.clone(),
            TaskLane::Mutate => self.mutate_gate.clone(),
            TaskLane::Net => self.net_gate.clone(),
        };
        let inflight = self.in_flight.clone();
        inflight.fetch_add(1, Ordering::Relaxed);
        thread::spawn(move || {
            gate.acquire();
            struct Guard(Arc<LaneGate>, Arc<AtomicUsize>);
            impl Drop for Guard {
                fn drop(&mut self) {
                    self.0.release();
                    self.1.fetch_sub(1, Ordering::Relaxed);
                }
            }
            let _g = Guard(gate, inflight);
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
            if let Err(payload) = res {
                let msg = payload
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_string())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "unknown worker panic".into());
                on_panic(task, msg);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn mutate_lane_serializes_and_catches_panics() {
        let mgr = TaskManager::new();
        assert_eq!(TaskManager::lane_for("vault"), TaskLane::Mutate);
        assert_eq!(TaskManager::lane_for("archive"), TaskLane::Mutate);
        assert_eq!(TaskManager::lane_for("breakdown"), TaskLane::Scan);
        let (tx, rx) = mpsc::channel();
        mgr.spawn_panic_safe(
            "vault",
            || panic!("simulated panic"),
            move |t, m| {
                let _ = tx.send((t, m));
            },
        );
        let (task, msg) = rx.recv().expect("panic handler fired");
        assert_eq!(task, "vault");
        assert!(msg.contains("simulated panic"));
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!(mgr.active_count(), 0);
    }
}
