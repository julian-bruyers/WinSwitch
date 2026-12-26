//! Advisory cache only. Never reuse an IP, DNS setting or membership decision.
use super::*;
use crate::{access::wide, devices::guid};
use std::{
    collections::BTreeMap,
    ptr::{null, null_mut},
};
use windows_sys::Win32::System::Registry::*;

const CACHE: &str = "VerifiedChecksumsV1";
const CLASS: &str =
    r"SYSTEM\CurrentControlSet\Control\Class\{4d36e972-e325-11ce-bfc1-08002be10318}";
const SYSTEM: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

#[derive(Serialize, Deserialize, PartialEq, Eq, Debug, Clone)]
struct Hardware {
    uplink: String,
    drivers: BTreeMap<String, String>,
    bridge_driver: String,
    build: String,
    revision: u32,
}
#[derive(Serialize, Deserialize)]
struct Hint {
    hardware: Hardware,
    ipv6: bool,
}

fn string(path: &str, name: &str) -> Option<String> {
    let mut buffer = [0u16; 256];
    let mut len = size_of_val(&buffer) as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            wide(path).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if rc != 0 || len < 4 {
        return None;
    }
    String::from_utf16(&buffer[..len as usize / 2 - 1]).ok()
}
fn revision() -> Option<u32> {
    let mut value = 0u32;
    let mut size = 4;
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            wide(SYSTEM).as_ptr(),
            wide("UBR").as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut value).cast(),
            &mut size,
        )
    };
    (rc == 0).then_some(value)
}

struct Key(HKEY);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}
fn identify(s: &Session) -> Option<(Hardware, bool)> {
    let id = s.bridge.as_deref()?;
    let selected = s.profile.members();
    let mut drivers = BTreeMap::new();
    let mut bridge_driver = None;
    let mut software = false;
    let mut key = null_mut();
    if unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            wide(CLASS).as_ptr(),
            0,
            KEY_ENUMERATE_SUB_KEYS,
            &mut key,
        )
    } != 0
    {
        return None;
    }
    let key = Key(key);
    for i in 0..4096 {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        let rc = unsafe {
            RegEnumKeyExW(
                key.0,
                i,
                buf.as_mut_ptr(),
                &mut len,
                null(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        if rc == 259 {
            break;
        }
        if rc != 0 {
            return None;
        }
        let sub = String::from_utf16(&buf[..len as usize]).ok()?;
        if !sub.bytes().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let path = format!(r"{CLASS}\{sub}");
        let Some(device) = string(&path, "NetCfgInstanceId").and_then(|v| guid(&v).ok()) else {
            continue;
        };
        if id == device {
            if bridge_driver.is_some() {
                return None;
            }
            bridge_driver = Some(string(&path, "DriverVersion")?);
            software = ["*IPChecksumOffloadIPv4", "*UDPChecksumOffloadIPv4"]
                .iter()
                .all(|n| string(&path, n).as_deref() == Some("0"));
        } else if selected.contains(&device)
            && drivers
                .insert(device, string(&path, "DriverVersion")?)
                .is_some()
        {
            return None;
        }
    }
    if drivers.len() != selected.len() {
        return None;
    }
    Some((
        Hardware {
            uplink: s.profile.uplink.clone(),
            drivers,
            bridge_driver: bridge_driver?,
            build: string(SYSTEM, "CurrentBuildNumber")?,
            revision: revision()?,
        },
        software,
    ))
}

pub(super) struct Verified {
    pub ipv6: bool,
    pub software_checksums: bool,
}

// Use the saved hint only for matching hardware. Read the actual settings
// from the current bridge, which may already have been prepared.
pub(super) fn known(s: &Session) -> Option<Verified> {
    let hint = settings::load::<Hint>(CACHE).ok()??;
    let (hardware, software_checksums) = identify(s)?;
    (hint.hardware == hardware).then_some(Verified {
        ipv6: hint.ipv6,
        software_checksums,
    })
}
pub(super) fn learn(s: &Session, h: &bridge::host::Host) {
    if h.ipv4.state != bridge::host::HostIpv4State::Ready
        || !h.ipv4.dhcp_enabled
        || !h.ipv4.dhcp_lease
        || !h.ipv4.default_route
        || !h.uplink_connected
    {
        return;
    }
    let Some((hardware, true)) = identify(s) else {
        return;
    };
    let ipv6 = h.ipv6.available && h.ipv6.default_route;
    if let Ok(Some(old)) = settings::load::<Hint>(CACHE)
        && old.hardware == hardware
        && (old.ipv6 || !ipv6)
    {
        return;
    }
    let _ = settings::save(CACHE, &Hint { hardware, ipv6 });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_driver_and_os_match() {
        let key = Hardware {
            uplink: "a".into(),
            drivers: [("a".into(), "1".into()), ("b".into(), "2".into())].into(),
            bridge_driver: "10".into(),
            build: "26100".into(),
            revision: 123,
        };
        let saved = toml::to_string(&Hint {
            hardware: key.clone(),
            ipv6: true,
        })
        .unwrap();
        assert_eq!(toml::from_str::<Hint>(&saved).unwrap().hardware, key);
        let mut changed = key.clone();
        changed.drivers.insert("b".into(), "3".into());
        assert_ne!(changed, key);
        assert_ne!(
            Hardware {
                uplink: "b".into(),
                ..key.clone()
            },
            key
        );
        assert_ne!(
            Hardware {
                revision: 124,
                ..key.clone()
            },
            key
        );
    }
}
