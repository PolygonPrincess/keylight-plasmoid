use crate::elgato;
use keylight_core::config::Settings;
use keylight_core::device::{LightPatch, LightState, ProbeErrorKind};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{oneshot, watch, Notify};
use tokio::time::Instant;

fn lock_unpoisoned<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone)]
pub struct DeviceEndpoint {
    pub ip: String,
    pub port: u16,
}

#[derive(Debug)]
struct PendingEntry {
    endpoint: DeviceEndpoint,
    patch: LightPatch,
    ready_at: Instant,
    waiters: Vec<oneshot::Sender<Result<LightState, (ProbeErrorKind, String)>>>,
}

/// Callback invoked when a coalesced device update completes.
pub type CompletionCallback = Arc<
    dyn Fn(String, Result<LightState, (ProbeErrorKind, String)>) + Send + Sync,
>;

#[derive(Debug, Default)]
struct ThrottleState {
    pending: HashMap<String, PendingEntry>,
    last_sent: HashMap<String, Instant>,
}

/// Coalesces rapid per-device slider updates (`50ms` batch interval, `100ms` min per-device spacing).
#[derive(Clone)]
pub struct ThrottleQueue {
    state: Arc<Mutex<ThrottleState>>,
    notify: Arc<Notify>,
    settings: Arc<Mutex<Settings>>,
}

impl ThrottleQueue {
    pub fn new(
        settings: Arc<Mutex<Settings>>,
        shutdown_rx: watch::Receiver<bool>,
        on_complete: CompletionCallback,
    ) -> Self {
        let queue = Self {
            state: Arc::new(Mutex::new(ThrottleState::default())),
            notify: Arc::new(Notify::new()),
            settings,
        };
        queue.spawn_worker(shutdown_rx, on_complete);
        queue
    }

    pub fn enqueue(
        &self,
        id: String,
        endpoint: DeviceEndpoint,
        patch: LightPatch,
        waiter: Option<oneshot::Sender<Result<LightState, (ProbeErrorKind, String)>>>,
    ) {
        if patch.is_empty() {
            return;
        }
        let (batch_ms, spacing_ms) = {
            let s = lock_unpoisoned(&self.settings);
            (s.batch_interval_ms, s.min_device_spacing_ms)
        };
        let now = Instant::now();
        let mut st = lock_unpoisoned(&self.state);
        let min_next = st
            .last_sent
            .get(&id)
            .map(|t| *t + Duration::from_millis(spacing_ms))
            .unwrap_or(now);
        let ready_at = (now + Duration::from_millis(batch_ms)).max(min_next);

        if let Some(entry) = st.pending.get_mut(&id) {
            entry.endpoint = endpoint;
            entry.patch.merge(patch);
            entry.ready_at = ready_at;
            if let Some(w) = waiter {
                entry.waiters.push(w);
            }
        } else {
            let mut waiters = Vec::new();
            if let Some(w) = waiter {
                waiters.push(w);
            }
            st.pending.insert(
                id,
                PendingEntry {
                    endpoint,
                    patch,
                    ready_at,
                    waiters,
                },
            );
        }
        drop(st);
        self.notify.notify_one();
    }

    fn spawn_worker(
        &self,
        mut shutdown_rx: watch::Receiver<bool>,
        on_complete: CompletionCallback,
    ) {
        let state = Arc::clone(&self.state);
        let notify = Arc::clone(&self.notify);
        let settings = Arc::clone(&self.settings);

        tokio::spawn(async move {
            loop {
                if *shutdown_rx.borrow() {
                    break;
                }

                let (ready_items, next_wakeup) = {
                    let now = Instant::now();
                    let mut st = lock_unpoisoned(&state);
                    let mut ready_ids = Vec::new();
                    let mut earliest: Option<Instant> = None;

                    for (id, entry) in &st.pending {
                        if entry.ready_at <= now {
                            ready_ids.push(id.clone());
                        } else {
                            earliest = Some(match earliest {
                                Some(cur) => cur.min(entry.ready_at),
                                None => entry.ready_at,
                            });
                        }
                    }

                    let mut extracted = Vec::with_capacity(ready_ids.len());
                    for id in ready_ids {
                        if let Some(entry) = st.pending.remove(&id) {
                            st.last_sent.insert(id.clone(), now);
                            extracted.push((id, entry));
                        }
                    }
                    (extracted, earliest)
                };

                if !ready_items.is_empty() {
                    let timeout_s = lock_unpoisoned(&settings).http_timeout_s;
                    for (id, entry) in ready_items {
                        let cb = Arc::clone(&on_complete);
                        tokio::spawn(async move {
                            let res = elgato::set_lights(
                                &entry.endpoint.ip,
                                entry.endpoint.port,
                                timeout_s,
                                entry.patch,
                            )
                            .await
                            .map_err(|e| (e.kind(), e.to_string()));

                            for w in entry.waiters {
                                let _ = w.send(res.clone());
                            }
                            cb(id, res);
                        });
                    }
                    continue;
                }

                match next_wakeup {
                    Some(deadline) => {
                        tokio::select! {
                            _ = shutdown_rx.changed() => {
                                if *shutdown_rx.borrow() {
                                    break;
                                }
                            }
                            _ = notify.notified() => {}
                            _ = tokio::time::sleep_until(deadline) => {}
                        }
                    }
                    None => {
                        tokio::select! {
                            _ = shutdown_rx.changed() => {
                                if *shutdown_rx.borrow() {
                                    break;
                                }
                            }
                            _ = notify.notified() => {}
                        }
                    }
                }
            }
        });
    }
}
