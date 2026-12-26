use crate::{
    access,
    devices::{self, Profile, guid},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) mod dhcp;
mod dns;
pub mod host;
mod parse;
mod reconnect;
mod router;
mod verify;
pub(crate) use reconnect::reconnect;
pub use verify::{Session, apply, check_active, restore};

#[derive(Clone, Debug, Serialize, Default)]
pub struct Inventory {
    pub bridges: BTreeSet<String>,
    pub ports: BTreeMap<String, Port>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Port {
    pub index: u32,
    pub bridged: bool,
    pub bridgeable: bool,
    pub compatibility: bool,
}
impl Inventory {
    pub fn members(&self) -> BTreeSet<String> {
        self.ports
            .iter()
            .filter(|(_, r)| r.bridged)
            .map(|(k, _)| k.clone())
            .collect()
    }
    pub(crate) fn ready(&self, p: &Profile) -> Result<()> {
        p.validate()?;
        ensure!(
            self.bridges.is_empty() && self.members().is_empty(),
            "Existing Windows bridge detected. Leave it unchanged."
        );
        for id in p.members() {
            let row = self.ports.get(&id).with_context(|| {
                format!("Adapter {id} not reported by netsh. Check administrator rights and driver support.")
            })?;
            ensure!(
                row.bridgeable && !row.compatibility,
                "Adapter {id} unavailable for transparent Layer 2"
            );
        }
        Ok(())
    }
}

pub trait Backend {
    fn solicit_router(&self, _s: &Session, _stop: &access::event::Event) -> Result<()> {
        Ok(())
    }
    fn prepare_dhcp(&self, _id: &str, _stop: &access::event::Event) -> Result<bool> {
        Ok(false)
    }
    fn renew_lease(&self, _id: &str, _stop: &access::event::Event) -> Result<()> {
        anyhow::bail!("DHCP unavailable")
    }
    fn host(&self, _s: &Session) -> Result<Option<host::Host>> {
        Ok(None)
    }
    fn baseline(&self, _p: &Profile) -> Result<Option<host::HostBaseline>> {
        Ok(None)
    }
    fn inventory(&self) -> Result<Inventory>;
    fn snapshot(&self, profile: &Profile) -> Result<String>;
    fn check_returning(&self, session: &Session, id: &str) -> Result<()>;
    fn configure_host(&self, _session: &Session) -> Result<()> {
        Ok(())
    }
    fn verify_original(&self, session: &Session) -> Result<()> {
        ensure!(
            self.snapshot(&session.profile)? == session.original,
            "Original settings not restored"
        );
        Ok(())
    }
    fn change(&self, args: &[&str]) -> Result<()>;
    fn wait(&self) {
        std::thread::sleep(std::time::Duration::from_millis(400))
    }
}

pub struct Windows;
impl Windows {
    fn snapshot_rows(ids: &BTreeSet<String>) -> Result<String> {
        let adapters = devices::enumerate()?;
        for id in ids {
            ensure!(guid(id)? == *id, "Invalid physical adapter ID");
            ensure!(
                adapters
                    .iter()
                    .filter(|a| a.enabled && &a.guid == id)
                    .count()
                    == 1,
                "Selected Ethernet adapter is missing or disabled: {id}"
            );
        }
        // Only validated canonical GUIDs enter the fixed script.
        let values = ids
            .iter()
            .map(|s| format!("'{s}'"))
            .collect::<Vec<_>>()
            .join(",");
        let script =
            include_str!("../resources/windows/snapshot.ps1").replace("__GUIDS__", &values);
        let result = access::capture(
            r"WindowsPowerShell\v1.0\powershell.exe",
            &[
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                &script,
            ],
            30,
        )?;
        ensure!(
            result.status.success(),
            "Cannot safely preserve IP settings: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        );
        let json = String::from_utf8(result.stdout)?;
        Ok(json.trim().to_owned())
    }
}
impl Backend for Windows {
    fn solicit_router(&self, s: &Session, stop: &access::event::Event) -> Result<()> {
        router::solicit(s, stop)
    }
    fn prepare_dhcp(&self, id: &str, stop: &access::event::Event) -> Result<bool> {
        dhcp::windows(id, stop, true)
    }
    fn renew_lease(&self, id: &str, stop: &access::event::Event) -> Result<()> {
        dhcp::windows(id, stop, false).map(|_| ())
    }
    fn host(&self, s: &Session) -> Result<Option<host::Host>> {
        host::read(s).map(Some)
    }
    fn baseline(&self, p: &Profile) -> Result<Option<host::HostBaseline>> {
        host::baseline(&p.uplink).map(Some)
    }
    fn inventory(&self) -> Result<Inventory> {
        let (adapters, bridges) = std::thread::scope(|scope| -> Result<_> {
            let bridges = scope.spawn(|| access::netsh(&["list"]));
            let adapters = access::netsh(&["show", "adapter"])?;
            Ok((
                adapters,
                bridges
                    .join()
                    .map_err(|_| anyhow::anyhow!("Bridge query interrupted"))??,
            ))
        })?;
        parse::parse(&adapters, &bridges)
    }
    fn snapshot(&self, p: &Profile) -> Result<String> {
        p.validate()?;
        let json = Self::snapshot_rows(&p.members())?;
        dns::read(p, &json)?;
        Ok(json)
    }
    fn check_returning(&self, session: &Session, id: &str) -> Result<()> {
        let current = Self::snapshot_rows(&BTreeSet::from([id.to_owned()]))?;
        reconnect::check_row(&session.original, &current, id)
    }
    fn configure_host(&self, s: &Session) -> Result<()> {
        dns::configure(s)
    }
    fn verify_original(&self, s: &Session) -> Result<()> {
        dns::verify_original(s)
    }
    fn change(&self, args: &[&str]) -> Result<()> {
        ensure!(access::admin(), "Administrator rights required");
        access::netsh(args)?;
        Ok(())
    }
}
