use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub(crate) mod notifications;
mod windows;
pub use windows::{enumerate, suggest_uplink};

pub(crate) fn waiting_for_hardware(profile: &Profile) -> bool {
    enumerate().is_ok_and(|rows| {
        profile
            .members()
            .iter()
            .any(|id| !rows.iter().any(|row| row.enabled && &row.guid == id))
    })
}

#[derive(Clone, Debug, Serialize, Default)]
pub struct Adapter {
    pub guid: String,
    pub index: u32,
    pub name: String,
    pub description: String,
    pub bus: String,
    pub connected: bool,
    pub enabled: bool,
    pub rx_speed: u64,
    pub tx_speed: u64,
    pub received: u64,
    pub sent: u64,
}

impl Adapter {
    pub fn link(&self) -> String {
        if !self.enabled {
            return "Disabled".into();
        }
        if !self.connected {
            return "No link".into();
        }
        match self.rx_speed.min(self.tx_speed) {
            0 => "Up".into(),
            v if v >= 1_000_000_000 => format!("{:.1} Gbps", v as f64 / 1e9),
            v => format!("{} Mbps", v / 1_000_000),
        }
    }
}

pub fn guid(value: &str) -> Result<String> {
    let s = value.trim();
    let s = s
        .strip_prefix('{')
        .and_then(|v| v.strip_suffix('}'))
        .unwrap_or(s);
    ensure!(
        s.len() == 36
            && s.bytes()
                .enumerate()
                .all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) {
                    c == b'-'
                } else {
                    c.is_ascii_hexdigit()
                }),
        "Invalid adapter or bridge GUID: {value}"
    );
    Ok(format!("{{{}}}", s.to_ascii_lowercase()))
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub uplink: String,
    pub ports: BTreeSet<String>,
}
impl Profile {
    pub fn members(&self) -> BTreeSet<String> {
        self.ports.iter().chain([&self.uplink]).cloned().collect()
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.uplink.is_empty(),
            "Press U to choose the adapter connected to the router"
        );
        ensure!(!self.ports.is_empty(), "Choose at least one target port");
        ensure!(
            !self.ports.contains(&self.uplink),
            "Uplink cannot also be a target port"
        );
        for id in self.members() {
            ensure!(guid(&id)? == id, "Expected a canonical adapter GUID")
        }
        Ok(())
    }
    pub fn select_uplink(&mut self, id: String) {
        self.ports.remove(&id);
        self.uplink = id;
    }
    pub fn toggle(&mut self, id: String) {
        if self.uplink != id && !self.ports.remove(&id) {
            self.ports.insert(id);
        }
    }
}

pub fn rate(now: u64, before: u64, seconds: f64) -> Option<f64> {
    let delta = now.checked_sub(before)?;
    (seconds > 0.).then_some(delta as f64 * 8. / seconds / 1e6)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roles_exclude_each_other() {
        let mut p = Profile::default();
        p.toggle("a".into());
        p.select_uplink("a".into());
        p.toggle("a".into());
        assert!(p.ports.is_empty());
        assert!(p.validate().is_err());
    }
    #[test]
    fn identity_is_strict() {
        assert_eq!(
            guid("ABCDEF12-3456-7890-ABCD-EF1234567890").unwrap(),
            "{abcdef12-3456-7890-abcd-ef1234567890}"
        );
        assert!(guid("foo").is_err());
        assert!(guid("ABCDEF12-3456-7890-ABCD-EF1234567890 --help").is_err());
    }
    #[test]
    fn resets_dont_spike() {
        assert_eq!(rate(0, 100, 1.), None);
        assert_eq!(rate(1_000_000, 0, 2.), Some(4.));
    }
}
