//! IPv6 has its own deadlines. A pending CIM DHCP request never holds it up.
use super::*;
use bridge::host::Host;
use std::sync::mpsc::{Receiver, RecvTimeoutError};

const REPORT: &str = "RouterDiscoveryV1";
#[derive(Serialize, Deserialize)]
struct Report {
    session: String,
    bridge: String,
    attempts: u8,
    error: Option<String>,
}
pub(super) fn status(j: &Journal, h: &mut Host) {
    if let Ok(Some(report)) = settings::load::<Report>(REPORT)
        && report.session == j.id
        && j.session.bridge.as_ref() == Some(&report.bridge)
    {
        h.ipv6.discovery_attempts = report.attempts;
        if !h.ipv6.default_route {
            h.ipv6.last_error = report.error;
        }
    }
}
pub(super) fn clear() {
    let _ = settings::clear(REPORT);
}

#[derive(Default)]
struct Discovery {
    bridge: String,
    expected: bool,
    attempts: u8,
    next: Option<Instant>,
    last_request: Option<Instant>,
}

impl Discovery {
    fn due(&mut self, h: &Host, now: Instant) -> bool {
        if h.ipv6.default_route {
            self.expected = true;
            self.next = None;
            self.attempts = 0;
            self.last_request = None;
            return false;
        }
        if !self.expected || !h.link || !h.uplink_connected || h.ipv6.link_local.is_none() {
            self.next = None;
            return false;
        }
        if self.attempts >= 3 {
            return false;
        }
        // A DHCP route is evidence that forwarding has started. Count the
        // minimum interval from the preceding solicitation, not from DHCP.
        let mut at = *self.next.get_or_insert(now + Duration::from_secs(2));
        if let Some(sent) = self.last_request {
            let earliest = sent + Duration::from_secs(4);
            at = if self.attempts == 2 && h.ipv4.default_route && h.ipv4.dhcp_lease {
                earliest
            } else {
                at.max(earliest)
            };
            self.next = Some(at);
        }
        if now < at {
            return false;
        }
        self.next = None;
        self.attempts += 1;
        true
    }

    fn step(&mut self, b: &impl Backend, j: &Journal, stop: &Event) -> Option<Duration> {
        let s = &j.session;
        let id = s.bridge.as_deref()?;
        if self.bridge != id {
            *self = Self {
                bridge: id.to_owned(),
                expected: s.baseline.as_ref().is_some_and(|x| x.had_ipv6)
                    || hardware::known(s).is_some_and(|known| known.ipv6),
                ..Default::default()
            };
        }
        let h = b.host(s).ok()??;
        if self.due(&h, Instant::now()) && !stop.signalled() {
            // Failures are nonfatal. Windows remains responsible for SLAAC.
            let result = b.solicit_router(s, stop);
            let sent = Instant::now();
            self.last_request = Some(sent);
            let _ = settings::save(
                REPORT,
                &Report {
                    session: j.id.clone(),
                    bridge: id.to_owned(),
                    attempts: self.attempts,
                    error: result.err().map(|e| e.to_string()),
                },
            );
            if self.attempts < 3 {
                let delay = if self.attempts == 2 && !(h.ipv4.default_route && h.ipv4.dhcp_lease) {
                    18
                } else {
                    4
                };
                self.next = Some(sent + Duration::from_secs(delay));
            }
        }
        self.next
            .map(|t| t.saturating_duration_since(Instant::now()))
    }
}

pub(super) fn watch(b: &impl Backend, stop: &Event, recv: Receiver<Option<Journal>>) {
    let mut discovery = Discovery::default();
    let mut retry = None;
    let mut current = None;
    while !stop.signalled() {
        let event = match retry {
            Some(wait) => recv.recv_timeout(wait),
            None => recv.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match event {
            Ok(j) => current = j,
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        for last in recv.try_iter() {
            current = last
        }
        if stop.signalled() {
            break;
        }
        retry = current.as_ref().and_then(|j| discovery.step(b, j, stop));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dhcp_wakes_the_final_request_without_resetting_the_interval() {
        let sent = Instant::now();
        let mut h = Host {
            link: true,
            uplink_connected: true,
            ..Default::default()
        };
        h.ipv6.link_local = Some("fe80::1".parse().unwrap());
        h.ipv4.default_route = true;
        let waiting = || Discovery {
            expected: true,
            attempts: 2,
            last_request: Some(sent),
            next: Some(sent + Duration::from_secs(18)),
            ..Default::default()
        };
        assert!(!waiting().due(&h, sent + Duration::from_secs(12)));
        h.ipv4.dhcp_lease = true;
        assert!(waiting().due(&h, sent + Duration::from_secs(12)));
        let mut early = waiting();
        assert!(!early.due(&h, sent + Duration::from_secs(1)));
        assert_eq!(early.next, Some(sent + Duration::from_secs(4)));
        assert!(early.due(&h, sent + Duration::from_secs(4)));
        assert!(!early.due(&h, sent + Duration::from_secs(80)));
    }
    #[test]
    fn only_expected_networks_and_at_most_three_requests() {
        let mut d = Discovery::default();
        let mut h = Host {
            link: true,
            uplink_connected: true,
            ..Default::default()
        };
        h.ipv6.link_local = Some("fe80::1".parse().unwrap());
        let now = Instant::now();
        assert!(!d.due(&h, now));
        assert!(d.next.is_none());
        d.expected = true;
        for i in 0..3 {
            let time = now + Duration::from_secs(i * 10);
            assert!(!d.due(&h, time));
            assert!(d.due(&h, time + Duration::from_secs(2)));
        }
        assert!(!d.due(&h, now + Duration::from_secs(300)));
        assert!(d.next.is_none());
        h.ipv6.default_route = true;
        assert!(!d.due(&h, now));
        assert_eq!(d.attempts, 0);
    }
    #[test]
    fn route_or_link_change_cancels_deadline() {
        let mut d = Discovery {
            expected: true,
            ..Default::default()
        };
        let mut h = Host {
            link: true,
            uplink_connected: true,
            ..Default::default()
        };
        let now = Instant::now();
        assert!(!d.due(&h, now));
        assert!(d.next.is_none());
        h.ipv6.link_local = Some("fe80::1".parse().unwrap());
        assert!(!d.due(&h, now));
        assert!(d.next.is_some());
        h.ipv6.default_route = true;
        assert!(!d.due(&h, now + Duration::from_secs(3)));
        assert!(d.next.is_none());
        h.ipv6.default_route = false;
        h.uplink_connected = false;
        assert!(!d.due(&h, now));
        assert!(d.next.is_none());
    }
}
