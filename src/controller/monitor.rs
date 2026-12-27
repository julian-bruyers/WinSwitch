use super::*;
use crate::devices::{self, notifications::Inbox};
use std::sync::{Arc, Mutex};

struct State {
    requests: host_recovery::Requests,
    journal: Mutex<Journal>,
    stop: Event,
}

impl State {
    // Publish a new journal only after the registry write succeeds.
    fn update(&self, edit: impl FnOnce(&mut Journal)) -> Result<()> {
        let mut current = self.journal.lock().unwrap();
        let mut next = current.clone();
        edit(&mut next);
        settings::save(SESSION, &next)?;
        *current = next;
        Ok(())
    }

    fn watch(
        &self,
        backend: &(impl Backend + Sync),
        inbox: &Inbox,
        configure: bool,
        warn: fn(&anyhow::Error),
    ) -> Result<()> {
        // A slow Windows DHCP provider must not delay USB reattachment or IPC.
        let changed = Event::new()?;
        thread::scope(|scope| {
            let (send, recv) = std::sync::mpsc::channel();
            let (send6, recv6) = std::sync::mpsc::channel();
            scope.spawn(|| ipv6::watch(backend, &self.stop, recv6));
            scope.spawn(|| host_recovery::watch(backend, &self.requests, &self.stop, recv));
            let safety = scope.spawn(|| {
                let result = guard::watch(
                    backend,
                    &self.stop,
                    &changed,
                    || self.journal.lock().unwrap().session.clone(),
                    warn,
                );
                if result.is_err() {
                    self.stop.set();
                }
                result
            });
            let result = self.reconcile(backend, inbox, configure, [send, send6], &changed);
            self.stop.set();
            safety
                .join()
                .map_err(|_| anyhow::anyhow!("Host protection interrupted"))??;
            result
        })
    }

    fn reconcile(
        &self,
        backend: &impl Backend,
        inbox: &Inbox,
        mut configure: bool,
        send: [std::sync::mpsc::Sender<Option<Journal>>; 2],
        changed: &Event,
    ) -> Result<()> {
        let mut warning = None;
        let stopped = || self.stop.signalled();
        // Subscriptions are live before this first reconciliation. Changes that
        // arrive during a check stay queued until the next wait.
        while !stopped() {
            let session = self.journal.lock().unwrap().session.clone();
            let result = bridge::reconnect(
                backend,
                &session,
                |step| self.update(|j| j.session = step.clone()),
                stopped,
                configure,
            );
            if stopped() {
                break;
            }
            configure = result.is_err();
            let message = result.err().map(|e| format!("Auto-reconnect: {e:#}"));
            if message != warning {
                if let Some(text) = &message {
                    let _ = settings::save(
                        "WorkerError",
                        &StringRecord {
                            message: text.clone(),
                        },
                    );
                } else {
                    let _ = settings::clear("WorkerError");
                }
                warning = message;
            }
            // Driver/configuration failures may be transient. An absent NIC
            // instead wakes us via Plug and Play, even after hours offline.
            let retry = if warning.is_some() && !devices::waiting_for_hardware(&session.profile) {
                Some(Duration::from_secs(10))
            } else {
                None
            };
            let current = self.journal.lock().unwrap().clone();
            changed.set();
            for worker in &send {
                worker.send(warning.is_none().then(|| current.clone()))?;
            }
            if !inbox.wait(
                &self.stop,
                retry,
                &session.profile,
                current.session.bridge.as_deref(),
            )? {
                break;
            }
        }
        Ok(())
    }
}

/// Keep control requests responsive while Windows enumerates or binds a NIC.
pub(super) struct Monitor {
    state: Arc<State>,
    worker: thread::JoinHandle<Result<()>>,
}

impl Monitor {
    pub(super) fn finished(&self) -> windows_sys::Win32::Foundation::HANDLE {
        self.state.stop.handle()
    }
    pub(super) fn renew(&self, id: &str) -> bool {
        let current = self.state.journal.lock().unwrap().clone();
        current.session.bridge.as_deref() == Some(id)
            && current.session.pending.is_none()
            && self.state.requests.enqueue(id)
    }
    pub(super) fn start(j: &Journal, resume: bool, inbox: Arc<Inbox>, stop: Event) -> Self {
        let state = Arc::new(State {
            requests: Default::default(),
            journal: Mutex::new(j.clone()),
            stop,
        });
        let watcher = state.clone();
        let worker = thread::spawn(move || {
            let result = watcher.watch(&Windows, &inbox, resume, record_error);
            watcher.stop.set();
            result
        });
        Self { state, worker }
    }

    pub(super) fn stop(self) -> Result<()> {
        self.state.stop.set();
        self.worker
            .join()
            .map_err(|_| anyhow::anyhow!("Reconnect worker interrupted"))??;
        if last_error().is_some_and(|message| message.starts_with("Auto-reconnect: ")) {
            let _ = settings::clear("WorkerError");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{Inventory, Port};
    use std::sync::mpsc::{self, RecvTimeoutError};

    struct Healthy(Inventory, mpsc::Sender<()>);

    impl Backend for Healthy {
        fn inventory(&self) -> Result<Inventory> {
            self.1.send(())?;
            Ok(self.0.clone())
        }
        fn snapshot(&self, _: &Profile) -> Result<String> {
            panic!("healthy bridge needs no snapshot")
        }
        fn check_returning(&self, _: &Session, _: &str) -> Result<()> {
            panic!("no missing ports")
        }
        fn change(&self, _: &[&str]) -> Result<()> {
            panic!("healthy bridge must stay unchanged")
        }
    }

    #[test]
    fn no_idle_inventory_checks_and_one_per_burst() -> Result<()> {
        let id = |n: u32| format!("{{00000000-0000-0000-0000-{n:012}}}");
        let profile = Profile {
            uplink: id(1),
            ports: [id(2)].into(),
        };
        let session = Session {
            baseline: None,
            members: profile.members(),
            profile,
            original: String::new(),
            bridge: Some(id(3)),
            pending: None,
        };
        let inventory = Inventory {
            bridges: [id(3)].into(),
            ports: (1..=2)
                .map(|i| {
                    (
                        id(i),
                        Port {
                            index: i,
                            bridged: true,
                            bridgeable: false,
                            compatibility: false,
                        },
                    )
                })
                .collect(),
        };
        let (tx, rx) = mpsc::channel();
        let state = Arc::new(State {
            requests: Default::default(),
            journal: Mutex::new(Journal {
                id: "test".into(),
                mode: Mode::Background,
                session,
            }),
            stop: Event::new()?,
        });
        let inbox = Arc::new(Inbox::new()?);
        let (watcher, events) = (state.clone(), inbox.clone());
        let worker =
            thread::spawn(move || watcher.watch(&Healthy(inventory, tx), &events, false, |_| {}));
        rx.recv_timeout(Duration::from_secs(3))?;
        assert_eq!(
            rx.recv_timeout(Duration::from_millis(2200)),
            Err(RecvTimeoutError::Timeout)
        );
        for _ in 0..50 {
            inbox.recheck();
        }
        rx.recv_timeout(Duration::from_secs(3))?;
        assert_eq!(
            rx.recv_timeout(Duration::from_millis(400)),
            Err(RecvTimeoutError::Timeout)
        );
        state.stop.set();
        worker.join().unwrap()
    }
}
