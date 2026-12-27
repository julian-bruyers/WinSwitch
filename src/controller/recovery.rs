use super::*;
use bridge::host::{Host, HostBaseline, HostIpv4State};

// Separate from the ownership journal. This can only authorize verification
// and one scoped DHCP retry per invocation, never deletion of a bridge.
pub(super) const PENDING_UPLINK: &str = "PendingUplinkV1";

/// Called only while holding the exclusive controller endpoint.
pub(super) fn restore_saved() -> Result<()> {
    if let Some(j) = journal()? {
        bridge::restore(&Windows, &j.session)?;
        settings::clear(SESSION)?;
    }
    Ok(())
}

// Never race a controller that is still starting, reconnecting or tearing down.
// Older controllers also understand Stop. The session id is checked by both
// sides, including after acquiring the exclusive endpoint.
fn take_control(id: &str) -> Result<Endpoint> {
    let start = Instant::now();
    let mut stopping = false;
    loop {
        if let Ok(lock) = Endpoint::bind() {
            ensure!(
                journal()?.is_none_or(|j| j.id == id),
                "Session changed. Retry restore."
            );
            return Ok(lock);
        }
        if !stopping && let Some(j) = journal()? {
            ensure!(j.id == id, "Session changed. Retry restore.");
            if confirmed(&j) {
                stopping = access::ipc::request(Request::Stop(id.to_owned()))
                    .is_ok_and(|reply| reply == "Stopping");
            }
        }
        ensure!(
            start.elapsed() < Duration::from_secs(120),
            "Controller is busy. No forced termination. Check WinSwitch status and retry restore."
        );
        thread::sleep(Duration::from_millis(300));
    }
}

fn online(h: &Host, base: Option<&HostBaseline>) -> bool {
    let v4 = h.ipv4.state == HostIpv4State::Ready && h.ipv4.default_route;
    let v6 = h.ipv6.available && h.ipv6.default_route;
    h.link
        && h.internet == Some(true)
        && (v4 || v6)
        && base.is_none_or(|b| {
            (b.mac.is_empty() || b.mac == h.mac)
                && (!b.had_default_route || v4)
                && (!b.had_ipv6 || v6)
        })
}

fn may_renew(h: &Host, base: &HostBaseline, uplink: &str) -> bool {
    base.interface_guid == uplink
        && !base.mac.is_empty()
        && base.mac == h.mac
        && base.dhcp_enabled
        && base.had_valid_ipv4
        && base.had_default_route
        && h.can_renew()
        && matches!(
            h.ipv4.state,
            HostIpv4State::WaitingForDhcp
                | HostIpv4State::LinkLocalOnly
                | HostIpv4State::MissingDefaultRoute
        )
}

pub(crate) fn renewal_target(id: &str) -> Result<bool> {
    ensure!(
        access::admin() && journal()?.is_none(),
        "Controller session changed"
    );
    let s = settings::load::<Session>(PENDING_UPLINK)?.context("No pending uplink")?;
    s.profile.validate()?;
    ensure!(s.profile.uplink == id, "Uplink changed");
    let b = s.baseline.as_ref().context("No original DHCP baseline")?;
    Windows.inventory()?.ready(&s.profile)?;
    ensure!(
        Windows.snapshot(&s.profile)? == s.original,
        "Adapter settings changed"
    );
    ensure!(journal()?.is_none(), "Session changed");
    Ok(may_renew(&bridge::host::physical(id)?, b, id))
}

pub(super) fn verify_uplink(s: &Session, stop: &Event) -> Result<()> {
    s.profile.validate()?;
    ensure!(
        s.baseline
            .as_ref()
            .is_none_or(|b| b.interface_guid == s.profile.uplink),
        "Uplink identity mismatch"
    );
    settings::save(PENDING_UPLINK, s)?;
    let id = &s.profile.uplink;
    let base = s.baseline.as_ref();
    let start = Instant::now();
    let mut attempted = false;
    let mut renewal = None;
    loop {
        ensure!(!stop.signalled(), "Uplink verification interrupted");
        let current = bridge::host::physical(id);
        if let Ok(h) = &current {
            if online(h, base) {
                return settings::clear(PENDING_UPLINK);
            }
            if !attempted
                && start.elapsed() >= Duration::from_secs(12)
                && start.elapsed() < Duration::from_secs(45)
                && let Some(b) = base
                && may_renew(h, b, id)
            {
                attempted = true;
                // Recheck inside a bounded helper. Never release the lease.
                let remaining = 45u64.saturating_sub(start.elapsed().as_secs());
                renewal =
                    bridge::native::call("restore-lease", &[id], remaining.min(25), Some(stop))
                        .err();
                continue;
            }
        }
        if start.elapsed() >= Duration::from_secs(45) {
            let h = current.context("Ethernet settings restored but the uplink is unavailable")?;
            bail!(
                "Ethernet settings restored. Internet not confirmed on {id} (link {}, IPv4 {:?}, IPv6 route {}, Windows Internet {:?}). {}",
                h.link,
                h.ipv4.state,
                h.ipv6.default_route,
                h.internet,
                renewal.map_or_else(String::new, |e| format!("DHCP: {e:#}"))
            );
        }
        access::event::wait(&[stop.handle()], Some(Duration::from_millis(500)))?;
    }
}

/// Emergency exit. No adapter is inferred from a name, index or last selection.
pub fn restore() -> Result<()> {
    ensure!(access::admin(), "Run WinSwitch restore as administrator");
    let Some(j) = journal()? else {
        let _lock = Endpoint::bind().context("Controller starting or busy. Retry restore.")?;
        ensure!(journal()?.is_none(), "Session changed. Retry restore.");
        if let Some(s) = settings::load::<Session>(PENDING_UPLINK)? {
            s.profile.validate()?;
            verify_uplink(&s, &Event::new()?)?;
            println!("Windows reports Internet on the original Ethernet uplink.");
        } else {
            bail!("No saved WinSwitch session. Nothing changed. Internet not verified.");
        }
        return Ok(());
    };
    j.session.profile.validate()?;
    println!("Stopping switching. Attached clients will lose forwarding.");
    if j.mode == Mode::Autostart {
        println!("Autostart remains installed for the next boot.");
    }
    let _lock = take_control(&j.id)?;
    // The controller may already have completed cleanup. In that case the
    // original record is only evidence for verification, never for deletion.
    let session = if let Some(saved) = journal()? {
        ensure!(saved.id == j.id, "Session changed. Retry restore.");
        restore_saved()?;
        saved.session
    } else {
        j.session
    };
    verify_uplink(&session, &Event::new()?)?;
    println!("Switch stopped. Windows reports Internet on the original Ethernet uplink.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (Host, HostBaseline) {
        let mut h = Host {
            mac: "02-00-00-00-00-01".into(),
            link: true,
            uplink_connected: true,
            ..Default::default()
        };
        h.ipv4.state = HostIpv4State::LinkLocalOnly;
        h.ipv4.dhcp_enabled = true;
        let base = HostBaseline {
            interface_guid: "uplink".into(),
            mac: h.mac.clone(),
            had_valid_ipv4: true,
            had_default_route: true,
            had_ipv6: true,
            dhcp_enabled: true,
            dns: vec![],
            ipv4_address: None,
            prefix_length: None,
            gateway: None,
        };
        (h, base)
    }

    #[test]
    fn restore_never_renews_a_different_static_conflicting_or_healthy_adapter() {
        let (mut h, mut b) = fixture();
        assert!(may_renew(&h, &b, "uplink"));
        assert!(!may_renew(&h, &b, "wifi"));
        b.dhcp_enabled = false;
        assert!(!may_renew(&h, &b, "uplink"));
        b.dhcp_enabled = true;
        h.ipv4.dhcp_enabled = false;
        assert!(!may_renew(&h, &b, "uplink"));
        h.ipv4.dhcp_enabled = true;
        h.ipv4.conflict = true;
        assert!(!may_renew(&h, &b, "uplink"));
        h.ipv4.conflict = false;
        h.ipv4.state = HostIpv4State::Ready;
        assert!(!may_renew(&h, &b, "uplink"));
        h.ipv4.state = HostIpv4State::WaitingForDhcp;
        h.mac.clear();
        assert!(!may_renew(&h, &b, "uplink"));
    }

    #[test]
    fn restore_requires_internet_and_the_original_route_families() {
        let (mut h, b) = fixture();
        h.ipv6.available = true;
        h.ipv6.default_route = true;
        h.internet = Some(true);
        assert!(!online(&h, Some(&b)));
        h.ipv4.state = HostIpv4State::Ready;
        h.ipv4.default_route = true;
        assert!(online(&h, Some(&b)));
        h.ipv6.default_route = false;
        assert!(!online(&h, Some(&b)));
        h.ipv6.default_route = true;
        for value in [None, Some(false)] {
            h.internet = value;
            assert!(!online(&h, Some(&b)));
        }
    }
}
