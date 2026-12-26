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
pub(crate) fn renew(b: &impl Backend, s: &Session, stop: &Event) -> Result<()> {
    b.renew_lease(verified(b, s, stop)?, stop)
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
pub(super) fn windows(id: &str, stop: &Event, prepare: bool) -> Result<bool> {
    ensure!(access::admin(), "Administrator rights required");
    let script = include_str!("../../resources/windows/renew.ps1")
        .replace("__GUID__", &guid(id)?)
        .replace("__PREPARE__", if prepare { "$true" } else { "$false" });
    let output = access::capture_until(
        r"WindowsPowerShell\v1.0\powershell.exe",
        &[
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &script,
        ],
        if prepare { 35 } else { 145 },
        Some(stop),
    )?;
    ensure!(
        output.status.success(),
        "DHCP: {}",
        String::from_utf8_lossy(&output.stderr)
            .lines()
            .next()
            .unwrap_or("Renewal failed")
    );
    Ok(String::from_utf8_lossy(&output.stdout).trim() == "changed")
}
