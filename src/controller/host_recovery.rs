//! Controller-only DHCP scheduling. Interface events re-evaluate the current
//! deadline, never extend the retry budget of an unsuccessful request.
use super::*;
use bridge::host::{Host, HostIpv4State as State, Recovery};
use std::sync::{
    Mutex,
    mpsc::{Receiver, RecvTimeoutError},
};

const REPORT: &str = "HostV1";
const DELAYS: [u64; 3] = [10, 15, 30];

fn missing_lease(h: &Host) -> bool {
    h.can_renew() && matches!(h.ipv4.state, State::LinkLocalOnly | State::WaitingForDhcp)
}

fn eligible(base: Option<&bridge::host::HostBaseline>) -> bool {
    base.is_some_and(|b| b.dhcp_enabled && b.had_valid_ipv4 && b.had_default_route)
}

/// Only for a newly created and verified bridge. A driver that isn't
/// ready yet is handled by the normal event-driven recovery path.
pub(super) fn prepare_early(b: &impl Backend, s: &Session, stop: &Event) {
    if !stop.signalled()
        && eligible(s.baseline.as_ref())
        && hardware::known(s).is_some_and(|known| !known.software_checksums)
        && let Ok(Some(h)) = b.host(s)
        && missing_lease(&h)
    {
        let _ = bridge::dhcp::prepare(b, s, stop);
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
struct Report {
    session: String,
    bridge: String,
    recovery: Recovery,
    expected: bool,
    route_expected: bool,
}
pub fn status(j: &Journal) -> Host {
    let mut h = bridge::host::read(&j.session).unwrap_or_else(|e| Host {
        recovery: Recovery {
            last_error: Some(e.to_string()),
            ..Default::default()
        },
        ..Default::default()
    });
    if h.ipv4.state != State::Unavailable
        && let Ok(Some(report)) = settings::load::<Report>(REPORT)
        && report.session == j.id
        && Some(&report.bridge) == j.session.bridge.as_ref()
    {
        h.recovery = report.recovery;
        h.expect(report.expected, report.route_expected);
    }
    ipv6::status(j, &mut h);
    h
}
#[derive(Default)]
pub(super) struct Requests(Mutex<Option<String>>);
impl Requests {
    pub fn enqueue(&self, id: &str) -> bool {
        let mut slot = self.0.lock().unwrap();
        if slot.is_some() {
            return false;
        }
        *slot = Some(id.to_owned());
        true
    }
}

pub(super) fn watch(
    b: &impl Backend,
    requests: &Requests,
    stop: &Event,
    recv: Receiver<Option<Journal>>,
) {
    let mut recovery = HostRecovery::default();
    let mut current = None;
    let mut retry = None;
    while !stop.signalled() {
        let event = match retry {
            Some(wait) => recv.recv_timeout(wait),
            None => recv.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match event {
            Ok(next) => current = next,
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        // A renewal may outlast several already debounced changes.
        for latest in recv.try_iter() {
            current = latest;
        }
        if stop.signalled() {
            break;
        }
        retry = match &current {
            Some(j) => recovery.step(b, j, requests, stop),
            _ => {
                requests.0.lock().unwrap().take();
                None
            }
        };
    }
}

#[derive(Default)]
pub(super) struct HostRecovery {
    bridge: String,
    expected: bool,
    route_expected: bool,
    retry: Option<Instant>,
    startup_fix: bool,
    fast_start: bool,
    learned: Option<bool>,
    recovery: Recovery,
    previous: Option<Report>,
}
impl HostRecovery {
    // Rebinding the virtual NIC can briefly interrupt forwarding. Allow this
    // only once during acquisition on a newly observed bridge, never during
    // ordinary lease renewal, manual renewal or subsequent route changes.
    fn take_startup_fix(&mut self, host: &Host, manual: bool) -> bool {
        std::mem::take(&mut self.startup_fix) && !manual && missing_lease(host)
    }
    // An early snapshot can race address validation or provider startup.
    // If nothing was changed, keep the normal guarded check instead of
    // immediately blocking the worker in a long DHCP renewal.
    fn after_prepare(&mut self, changed: bool, now: Instant) -> Option<Duration> {
        let early = std::mem::take(&mut self.fast_start);
        if !changed && !early {
            return None;
        }
        self.startup_fix = !changed;
        self.recovery.attempts = 0;
        self.recovery.in_progress = false;
        let delay = Duration::from_secs(DELAYS[0]);
        self.retry = Some(now + delay);
        Some(delay)
    }
    fn plan(&mut self, h: &mut Host, now: Instant, manual: bool) -> bool {
        if h.ipv4.state == State::Ready {
            self.startup_fix = false;
            self.expected = true;
            self.route_expected |= h.ipv4.default_route;
        }
        h.expect(self.expected, self.route_expected);
        if h.ipv4.state == State::Ready || !h.uplink_connected {
            self.retry = None;
            self.recovery = Recovery::default();
        }
        if manual {
            self.retry = None;
            self.recovery = Recovery::default();
            if !h.can_renew() {
                self.recovery.last_error = Some(format!("Cannot renew DHCP ({:?})", h.ipv4.state));
                return false;
            }
        } else {
            // Duplicate address detection can temporarily hide the address.
            // Keep the original grace deadline across that transition, but
            // never send or schedule a renewal until Windows finishes DAD.
            if self.expected
                && h.link
                && h.uplink_connected
                && h.ipv4.dhcp_enabled
                && !h.ipv4.conflict
                && h.ipv4.state == State::Initializing
            {
                return false;
            }
            if !self.expected || !h.can_renew() || h.ipv4.state == State::Ready {
                self.retry = None;
                return false;
            }
            let Some(delay) = DELAYS.get(self.recovery.attempts as usize) else {
                return false;
            };
            let fast = self.startup_fix
                && self.fast_start
                && matches!(h.ipv4.state, State::LinkLocalOnly | State::WaitingForDhcp);
            let deadline = self
                .retry
                .get_or_insert(now + Duration::from_secs(if fast { 0 } else { *delay }));
            if now < *deadline {
                return false;
            }
        }
        self.retry = None;
        self.recovery.attempts += 1;
        self.recovery.in_progress = true;
        true
    }
    fn publish(&mut self, j: &Journal) {
        let report = Report {
            session: j.id.clone(),
            bridge: self.bridge.clone(),
            recovery: self.recovery.clone(),
            expected: self.expected,
            route_expected: self.route_expected,
        };
        if self.previous.as_ref() != Some(&report) && settings::save(REPORT, &report).is_ok() {
            self.previous = Some(report);
        }
    }
    pub fn step(
        &mut self,
        b: &impl Backend,
        j: &Journal,
        requests: &Requests,
        stop: &Event,
    ) -> Option<Duration> {
        let s = &j.session;
        let id = s.bridge.as_deref()?;
        if self.bridge != id {
            let base = s.baseline.as_ref();
            let known = hardware::known(s);
            *self = Self {
                bridge: id.to_owned(),
                fast_start: known.is_some(),
                expected: base.is_some_and(|x| x.had_valid_ipv4 || x.had_default_route),
                route_expected: base.is_some_and(|x| x.had_default_route),
                startup_fix: !known.is_some_and(|k| k.software_checksums) && eligible(base),
                ..Default::default()
            };
        }
        let mut host = match b.host(s) {
            Ok(Some(h)) => h,
            Ok(None) => return None,
            Err(e) => {
                requests.0.lock().unwrap().take();
                self.recovery.last_error = Some(e.to_string());
                self.publish(j);
                return self
                    .retry
                    .filter(|at| *at > Instant::now())
                    .map(|at| at.saturating_duration_since(Instant::now()));
            }
        };
        let dual = host.ipv6.available && host.ipv6.default_route;
        if host.ipv4.dhcp_lease
            && host.ipv4.state == State::Ready
            && host.ipv4.default_route
            && self.learned != Some(dual)
        {
            hardware::learn(s, &host);
            self.learned = Some(dual);
        }
        let (run, manual) = {
            let mut slot = requests.0.lock().unwrap();
            let manual = slot.take().as_deref() == Some(id);
            let run = self.plan(&mut host, Instant::now(), manual);
            if run {
                *slot = Some(id.to_owned());
            }
            (run, manual)
        };
        if run {
            if self.take_startup_fix(&host, manual) {
                let result = bridge::dhcp::prepare(b, s, stop);
                self.recovery.last_error = result
                    .as_ref()
                    .err()
                    .map(|e| format!("Bridge checksum settings: {e}"));
                if let Some(wait) = self.after_prepare(result.unwrap_or(false), Instant::now()) {
                    requests.0.lock().unwrap().take();
                    self.publish(j);
                    return Some(wait);
                }
            }
            self.publish(j);
            let result = bridge::dhcp::renew(b, s, stop, manual);
            requests.0.lock().unwrap().take();
            self.recovery.in_progress = false;
            if stop.signalled() {
                return None;
            }
            let observed = b.host(s);
            self.recovery.last_error = match (&result, &observed) {
                (Err(e), _) | (_, Err(e)) => Some(e.to_string()),
                (_, Ok(Some(h))) => Some(format!("After DHCP renewal: {:?}", h.ipv4.state)),
                _ => Some("Cannot verify DHCP result".into()),
            };
            if let Ok(Some(mut updated)) = observed {
                self.plan(&mut updated, Instant::now(), false);
            }
        }
        self.publish(j);
        if !run && host.ipv4.state == State::Initializing {
            // Wait for the address event even if the deadline has elapsed.
            return None;
        }
        self.retry
            .map(|at| at.saturating_duration_since(Instant::now()))
    }
}
pub(super) fn clear() {
    ipv6::clear();
    let _ = settings::clear(REPORT);
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(state: State) -> Host {
        let mut h = Host {
            link: true,
            uplink_connected: true,
            ..Default::default()
        };
        h.ipv6.available = true;
        h.ipv4.dhcp_enabled = true;
        h.ipv4.state = state;
        h
    }
    #[test]
    fn stopping_cancels_pending_recovery() -> Result<()> {
        let stop = Event::new()?;
        stop.set();
        let start = Instant::now();
        let result = access::capture_until("ping.exe", &["-n", "20", "127.0.0.1"], 30, Some(&stop));
        assert_eq!(result.unwrap_err().to_string(), "Stopping");
        assert!(start.elapsed() < Duration::from_secs(5));
        Ok(())
    }

    #[test]
    fn address_validation_does_not_restart_the_grace_period() {
        let mut r = HostRecovery {
            expected: true,
            ..Default::default()
        };
        let now = Instant::now();
        let mut h = sample(State::WaitingForDhcp);
        assert!(!r.plan(&mut h, now, false));
        h.ipv4.state = State::Initializing;
        assert!(!r.plan(&mut h, now + Duration::from_secs(8), false));
        assert!(!r.plan(&mut h, now + Duration::from_secs(11), false));
        assert_eq!(r.recovery.attempts, 0);
        h.ipv4.state = State::LinkLocalOnly;
        assert!(r.plan(&mut h, now + Duration::from_secs(11), false));
        assert_eq!(r.recovery.attempts, 1);
        h.ipv4.state = State::Ready;
        assert!(!r.plan(&mut h, now + Duration::from_secs(12), false));
        assert!(r.retry.is_none());
    }

    #[test]
    fn early_preparation_requires_a_missing_lease_on_a_live_link() {
        for state in [
            State::Initializing,
            State::Unavailable,
            State::Ready,
            State::AddressConflict,
            State::MissingDefaultRoute,
            State::DhcpDisabled,
            State::WaitingForLink,
        ] {
            assert!(!missing_lease(&sample(state)));
        }
        let mut h = sample(State::WaitingForDhcp);
        assert!(missing_lease(&h));
        h.link = false;
        assert!(!missing_lease(&h));
        h.link = true;
        h.uplink_connected = false;
        assert!(!missing_lease(&h));
        h.uplink_connected = true;
        h.ipv4.dhcp_enabled = false;
        assert!(!missing_lease(&h));
        assert!(!eligible(None));
    }

    #[test]
    fn startup_fix_only_for_first_missing_lease() {
        let fresh = || HostRecovery {
            startup_fix: true,
            ..Default::default()
        };
        for state in [State::LinkLocalOnly, State::WaitingForDhcp] {
            let mut r = fresh();
            let h = sample(state);
            assert!(r.take_startup_fix(&h, false));
            assert!(!r.take_startup_fix(&h, false));
            assert!(!fresh().take_startup_fix(&h, true));
        }
        let mut r = fresh();
        assert!(!r.plan(&mut sample(State::Ready), Instant::now(), false));
        assert!(!r.take_startup_fix(&sample(State::WaitingForDhcp), false));
        assert!(!fresh().take_startup_fix(&sample(State::MissingDefaultRoute), false));
    }
    #[test]
    fn learned_settings_skip_only_initial_grace() {
        let mut h = sample(State::LinkLocalOnly);
        let now = Instant::now();
        let mut r = HostRecovery {
            fast_start: true,
            expected: true,
            startup_fix: true,
            ..Default::default()
        };
        assert!(r.plan(&mut h, now, false));
        assert!(r.take_startup_fix(&h, false));
        r.recovery.in_progress = false;
        assert!(!r.plan(&mut h, now, false));
        assert_eq!(r.retry, Some(now + Duration::from_secs(15)));
    }

    #[test]
    fn early_noop_preserves_one_normal_check_before_renewal() {
        let mut r = HostRecovery {
            fast_start: true,
            expected: true,
            startup_fix: true,
            ..Default::default()
        };
        let mut h = sample(State::WaitingForDhcp);
        let now = Instant::now();
        assert!(r.plan(&mut h, now, false));
        assert!(r.take_startup_fix(&h, false));
        let wait = r.after_prepare(false, now).unwrap();
        assert_eq!(wait, Duration::from_secs(10));
        assert_eq!(r.recovery, Recovery::default());
        h.ipv4.state = State::LinkLocalOnly;
        assert!(!r.plan(&mut h, now, false));
        assert!(r.plan(&mut h, now + wait, false));
        assert!(r.take_startup_fix(&h, false));
        assert_eq!(r.after_prepare(false, now + wait), None);
        assert!(!r.take_startup_fix(&h, false));
    }

    #[test]
    fn successful_early_fix_cannot_rebind_again() {
        let mut r = HostRecovery {
            fast_start: true,
            expected: true,
            startup_fix: true,
            ..Default::default()
        };
        let mut h = sample(State::WaitingForDhcp);
        let now = Instant::now();
        assert!(r.plan(&mut h, now, false));
        assert!(r.take_startup_fix(&h, false));
        let wait = r.after_prepare(true, now).unwrap();
        assert!(r.plan(&mut h, now + wait, false));
        assert!(!r.take_startup_fix(&h, false));
    }

    #[test]
    fn retries_are_bounded_despite_own_events() {
        for state in [
            State::LinkLocalOnly,
            State::MissingDefaultRoute,
            State::WaitingForDhcp,
        ] {
            let mut r = HostRecovery {
                expected: true,
                ..Default::default()
            };
            let mut h = sample(state);
            let mut now = Instant::now();
            for delay in [10, 15, 30] {
                assert!(!r.plan(&mut h, now, false));
                assert!(h.degraded());
                now += Duration::from_secs(delay);
                assert!(r.plan(&mut h, now, false));
                r.recovery.in_progress = false;
            }
            for _ in 0..50 {
                now += Duration::from_secs(99);
                assert!(!r.plan(&mut h, now, false));
            }
            assert!(r.retry.is_none());
            assert_eq!(r.recovery.attempts, 3);
            assert!(r.plan(&mut h, now, true));
        }
    }
    #[test]
    fn ipv6_only_is_quiet_and_delayed_lease_resets_budget() {
        let mut r = HostRecovery::default();
        let mut h = sample(State::WaitingForDhcp);
        let now = Instant::now();
        assert!(!r.plan(&mut h, now, false));
        assert!(!h.degraded() && r.retry.is_none());
        h.ipv4.state = State::Ready;
        h.ipv4.default_route = true;
        assert!(!r.plan(&mut h, now, false));
        assert!(r.retry.is_none());
        h.ipv4.default_route = false;
        assert!(!r.plan(&mut h, now, false));
        assert_eq!(h.ipv4.state, State::MissingDefaultRoute);
        assert!(r.plan(&mut h, now + Duration::from_secs(11), false));
        h.ipv4.state = State::Ready;
        h.ipv4.default_route = true;
        assert!(!r.plan(&mut h, now + Duration::from_secs(12), false));
        assert_eq!(r.recovery.attempts, 0);
        assert!(r.retry.is_none());
        h.ipv4.state = State::WaitingForDhcp;
        assert!(!r.plan(&mut h, now + Duration::from_secs(13), false));
        assert!(r.retry.is_some());
    }
    #[test]
    fn manual_requests_are_exclusive_and_refuse_conflicts() {
        let q = Requests::default();
        assert!(q.enqueue("one"));
        assert!(!q.enqueue("two"));
        let mut r = HostRecovery::default();
        let mut h = sample(State::AddressConflict);
        h.ipv4.conflict = true;
        assert!(!r.plan(&mut h, Instant::now(), true));
        h.ipv4.conflict = false;
        h.ipv4.dhcp_enabled = false;
        assert!(!r.plan(&mut h, Instant::now(), true));
    }
}
