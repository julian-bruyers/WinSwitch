use super::*;
use crate::access::event::Event;

fn verified<'a>(b: &impl Backend, s: &'a Session, stop: &Event) -> Result<&'a str> {
    s.profile.validate()?;
    let id = s.bridge.as_deref().context("No bridge")?;
    ensure!(
        guid(id)? == id && !s.profile.members().contains(id),
        "Invalid bridge identity"
    );
    ensure!(
        check_active(&b.inventory()?, s),
        "Bridge ownership or membership changed"
    );
    ensure!(!stop.signalled(), "Stopping");
    Ok(id)
}
pub(crate) fn renew(b: &impl Backend, s: &Session, stop: &Event, manual: bool) -> Result<()> {
    b.renew_lease(verified(b, s, stop)?, stop, manual)
}
pub(crate) fn prepare(b: &impl Backend, s: &Session, stop: &Event) -> Result<bool> {
    let id = verified(b, s, stop)?;
    ensure!(
        s.baseline
            .as_ref()
            .is_some_and(|base| base.interface_guid == s.profile.uplink
                && base.dhcp_enabled
                && base.had_valid_ipv4
                && base.had_default_route),
        "Uplink IPv4 baseline unavailable"
    );
    b.prepare_dhcp(id, stop)
}
pub(super) fn windows(id: &str, stop: &Event, action: &str) -> Result<bool> {
    ensure!(access::admin(), "Administrator rights required");
    let seconds = if action == "prepare" { 35 } else { 145 };
    let result = super::native::call(action, &[&guid(id)?], seconds, Some(stop))?;
    Ok(result == "changed")
}
