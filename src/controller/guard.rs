//! Independent of DHCP, which can remain blocked in the Windows provider.
//! Only signal the controller. All deletion goes through verified rollback.
use super::*;
use access::event::wait;
use bridge::{
    events::Connectivity,
    host::{Host, HostIpv4State},
};

const GATEWAY_GRACE: Duration = Duration::from_secs(30);
const ADDRESS_GRACE: Duration = Duration::from_secs(90);

#[derive(Default)]
struct Guard {
    bridge: String,
    gateway: Option<Instant>,
    address: Option<Instant>,
    expect_v4: bool,
    expect_v6: bool,
}

impl Guard {
    fn observe(&mut self, h: &Host, loss: Option<bool>, now: Instant) -> Option<&'static str> {
        if !h.uplink_connected {
            self.gateway = None;
            self.address = None;
            return None;
        }
        let v4 = h.link && h.ipv4.state == HostIpv4State::Ready && h.ipv4.default_route;
        let v6 = h.link && h.ipv6.available && h.ipv6.default_route;
        self.expect_v4 |= v4;
        self.expect_v6 |= v6;

        // A DNS timeout, a local-only LAN, a stale route or a disconnected
        // Wi-Fi interface must never be enough to tear down a working switch.
        if loss == Some(false) {
            self.gateway = None;
        } else if loss == Some(true) {
            self.gateway.get_or_insert(now + GATEWAY_GRACE);
        }
        if self.gateway.is_some_and(|at| now >= at) {
            if h.internet == Some(false) {
                return Some("Windows lost gateway reachability on the bridge for 30 seconds");
            }
            self.gateway = None;
        }

        // Preserve IPv4 for an originally routed IPv4 host even if IPv6 works.
        // On IPv6-only networks a working IPv6 route is sufficient.
        if (self.expect_v4 && !v4) || (!self.expect_v4 && self.expect_v6 && !v6) {
            if now >= *self.address.get_or_insert(now + ADDRESS_GRACE) {
                return Some("Host address or default route missing for 90 seconds");
            }
        } else {
            self.address = None;
        }
        None
    }

    fn delay(&self) -> Option<Duration> {
        self.gateway
            .into_iter()
            .chain(self.address)
            .min()
            .map(|at| at.saturating_duration_since(Instant::now()))
    }
}

pub(super) fn watch(
    b: &impl Backend,
    stop: &Event,
    changed: &Event,
    session: impl Fn() -> Session,
    warn: impl Fn(&anyhow::Error),
) -> Result<()> {
    let ready = Event::new()?;
    let mut events = match Connectivity::subscribe(&ready) {
        Ok(stream) => Some(stream),
        Err(e) => {
            warn(&e.context("NCSI events unavailable. Only host address protection is active"));
            None
        }
    };
    let mut guard = Guard::default();
    let mut delay = Some(Duration::ZERO);
    let mut loss = None;
    loop {
        let mut handles = vec![stop.handle(), changed.handle()];
        if events.is_some() {
            handles.push(ready.handle());
        }
        let signal = wait(&handles, delay)?;
        if signal == Some(0) {
            return Ok(());
        }
        changed.reset();
        let s = session();
        let id = s.bridge.as_deref().unwrap_or_default();
        if guard.bridge != id {
            loss = None;
            guard = Guard {
                bridge: id.to_owned(),
                expect_v4: s.baseline.as_ref().is_some_and(|x| {
                    x.interface_guid == s.profile.uplink && x.had_valid_ipv4 && x.had_default_route
                }),
                expect_v6: s
                    .baseline
                    .as_ref()
                    .is_some_and(|x| x.interface_guid == s.profile.uplink && x.had_ipv6),
                ..Default::default()
            };
        }
        if let Some(stream) = &events
            && ready.signalled()
        {
            ready.reset();
            match stream.drain(id) {
                Ok(value) => loss = value.or(loss),
                Err(e) => {
                    events = None;
                    warn(&e.context("NCSI event stream interrupted"));
                }
            }
        }
        delay = None;
        if id.is_empty() || s.pending.is_some() {
            continue;
        }
        let h = match b.host(&s) {
            Ok(Some(h)) => h,
            Ok(None) => continue,
            Err(_) => {
                // A failed observation is not evidence that the network failed.
                delay = Some(Duration::from_secs(10));
                continue;
            }
        };
        if let Some(reason) = guard.observe(&h, loss.take(), Instant::now()) {
            if !stop.signalled()
                && b.inventory().is_ok_and(|i| bridge::check_active(&i, &s))
                && session().bridge == s.bridge
                && let Ok(Some(fresh)) = b.host(&s)
                && guard.observe(&fresh, None, Instant::now()).is_some()
                && !stop.signalled()
            {
                bail!("Host protection stopped switching. {reason}.");
            }
            delay = Some(Duration::from_secs(10));
        } else {
            delay = guard.delay();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn connected() -> Host {
        let mut h = Host {
            link: true,
            uplink_connected: true,
            internet: Some(true),
            ..Default::default()
        };
        h.ipv4.state = HostIpv4State::Ready;
        h.ipv4.route_expected = true;
        h.ipv4.default_route = true;
        h
    }

    #[test]
    fn tx_hang_with_intact_lease_and_route_trips_after_grace() {
        let mut g = Guard::default();
        let mut h = connected();
        let t = Instant::now();
        assert_eq!(g.observe(&h, None, t), None);
        assert!(g.delay().is_none());
        h.internet = Some(false);
        assert!(h.degraded());
        assert_eq!(g.observe(&h, None, t), None);
        assert!(g.delay().is_none());
        assert_eq!(g.observe(&h, Some(true), t), None);
        assert_eq!(g.observe(&h, Some(true), t + Duration::from_secs(29)), None);
        assert!(g.observe(&h, None, t + GATEWAY_GRACE).is_some());
    }

    #[test]
    fn recovered_unknown_or_unplugged_do_not_trigger() {
        for (internet, link, event) in [
            (Some(true), true, None),
            (None, true, None),
            (Some(false), false, None),
            (Some(false), true, Some(false)),
        ] {
            let mut g = Guard::default();
            let t = Instant::now();
            let mut h = connected();
            h.internet = Some(false);
            g.observe(&h, Some(true), t);
            h.internet = internet;
            h.uplink_connected = link;
            assert_eq!(g.observe(&h, event, t + GATEWAY_GRACE), None);
            assert!(g.delay().is_none());
        }
    }

    #[test]
    fn a_dead_virtual_link_cannot_hide_a_connected_physical_uplink() {
        let mut g = Guard::default();
        let mut h = connected();
        let t = Instant::now();
        g.observe(&h, None, t);
        h.link = false;
        assert_eq!(g.observe(&h, None, t), None);
        assert!(g.observe(&h, None, t + ADDRESS_GRACE).is_some());
        h.uplink_connected = false;
        assert_eq!(g.observe(&h, None, t + ADDRESS_GRACE), None);
        assert!(g.delay().is_none());
    }

    #[test]
    fn failed_dhcp_is_bounded_even_with_ipv6_and_event_bursts() {
        let mut g = Guard::default();
        let t = Instant::now();
        let mut h = connected();
        g.observe(&h, None, t);
        h.ipv4.state = HostIpv4State::LinkLocalOnly;
        h.ipv4.default_route = false;
        h.ipv6.available = true;
        h.ipv6.default_route = true;
        for i in 0..90 {
            assert_eq!(g.observe(&h, None, t + Duration::from_secs(i)), None);
        }
        assert!(g.observe(&h, None, t + ADDRESS_GRACE).is_some());
        assert_eq!(g.observe(&connected(), None, t + ADDRESS_GRACE), None);
        assert!(g.delay().is_none());
        let mut ipv6_only = Guard::default();
        ipv6_only.observe(&h, None, t);
        assert!(ipv6_only.delay().is_none());
    }
}
