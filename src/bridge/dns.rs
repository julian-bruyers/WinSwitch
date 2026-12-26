//! Transfer only explicitly configured DNS servers, never a DHCP lease.
use super::*;
use std::net::IpAddr;

#[derive(Deserialize)]
struct Row {
    guid: String,
    dns: Vec<IpAddr>,
}

pub(super) fn read(profile: &Profile, snapshot: &str) -> Result<BTreeMap<String, Vec<IpAddr>>> {
    let rows: Vec<Row> = serde_json::from_str(snapshot)?;
    let mut result = BTreeMap::new();
    for row in rows {
        ensure!(row.dns.len() <= 16, "Unexpected DNS list size");
        ensure!(
            row.dns.is_empty() || row.guid == profile.uplink,
            "Select the adapter with manual DNS as uplink. Target ports require automatic DNS."
        );
        ensure!(
            result.insert(row.guid, row.dns).is_none(),
            "Duplicate adapter snapshot"
        )
    }
    ensure!(
        result.keys().cloned().collect::<BTreeSet<_>>() == profile.members(),
        "Snapshot identity mismatch"
    );
    Ok(result)
}

pub(super) fn manual(id: &str) -> Result<Vec<IpAddr>> {
    use windows_sys::Win32::{Foundation::ERROR_FILE_NOT_FOUND, System::Registry::*};
    let mut servers = Vec::new();
    for stack in ["Tcpip", "Tcpip6"] {
        let path = access::wide(&format!(
            r"SYSTEM\CurrentControlSet\Services\{stack}\Parameters\Interfaces\{}",
            guid(id)?
        ));
        let mut data = [0u16; 2048];
        let mut size = size_of_val(&data) as u32;
        let rc = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                path.as_ptr(),
                windows_sys::core::w!("NameServer"),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                data.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if rc == ERROR_FILE_NOT_FOUND {
            continue;
        }
        if rc != 0 {
            return Err(std::io::Error::from_raw_os_error(rc as i32).into());
        }
        let list = String::from_utf16(&data[..size as usize / 2])?;
        for entry in list
            .trim_end_matches('\0')
            .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
            .filter(|s| !s.is_empty())
        {
            let ip = entry.parse::<IpAddr>()?;
            ensure!(
                !matches!(ip,IpAddr::V6(v) if v.is_unicast_link_local()),
                "Scoped DNS requires manual setup"
            );
            servers.push(ip);
        }
    }
    Ok(servers)
}

fn family(servers: &[IpAddr], v6: bool) -> Vec<IpAddr> {
    servers
        .iter()
        .copied()
        .filter(|ip| ip.is_ipv6() == v6)
        .collect()
}

fn apply(id: &str, servers: &[IpAddr], physical: bool) -> Result<()> {
    use windows_sys::Win32::NetworkManagement::IpHelper::*;
    ensure!(
        access::admin() && !servers.is_empty(),
        "Expected administrator and manual DNS"
    );
    let nic = host::interface(id)?;
    ensure!(
        (nic.InterfaceAndOperStatusFlags._bitfield & 1 != 0) == physical,
        "DNS adapter identity changed"
    );
    let current = manual(id)?;
    // Validate both families before writing either. A partially completed
    // restore can be resumed without overwriting an outside change.
    for v6 in [false, true] {
        missing(&family(servers, v6), &family(&current, v6))?;
    }
    for v6 in [false, true] {
        let expected = family(servers, v6);
        if !missing(&expected, &family(&manual(id)?, v6))? {
            continue;
        }
        let mut values = access::wide(
            &expected
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(","),
        );
        let settings = DNS_INTERFACE_SETTINGS {
            Version: DNS_INTERFACE_SETTINGS_VERSION1,
            Flags: (DNS_SETTING_NAMESERVER | if v6 { DNS_SETTING_IPV6 } else { 0 }) as u64,
            NameServer: values.as_mut_ptr(),
            ..Default::default()
        };
        let rc = unsafe { SetInterfaceDnsSettings(nic.InterfaceGuid, &settings) };
        if rc != 0 {
            return Err(std::io::Error::from_raw_os_error(rc as i32)).context("Set interface DNS");
        }
    }
    let saved = manual(id)?;
    let (_, active) = host::adapter(unsafe { nic.InterfaceLuid.Value })?;
    ensure!(
        saved == servers && servers.iter().all(|ip| active.contains(ip)),
        "Windows did not confirm the requested DNS configuration for {id}"
    );
    Ok(())
}

pub(super) fn configure(s: &Session) -> Result<()> {
    let saved = read(&s.profile, &s.original)?;
    let servers = &saved[&s.profile.uplink];
    if !servers.is_empty() {
        let id = s.bridge.as_deref().context("No bridge GUID")?;
        ensure!(
            !saved.contains_key(id),
            "Bridge identity overlaps an Ethernet interface"
        );
        apply(id, servers, false)?;
    }
    Ok(())
}

pub(super) fn verify_original(s: &Session) -> Result<()> {
    let current = Windows.snapshot(&s.profile)?;
    if current == s.original {
        return Ok(());
    }
    let saved = read(&s.profile, &s.original)?;
    let now = read(&s.profile, &current)?;
    let uplink = &s.profile.uplink;
    if saved[uplink] != now[uplink] && !saved[uplink].is_empty() {
        apply(uplink, &saved[uplink], true)?;
    }
    ensure!(
        Windows.snapshot(&s.profile)? == s.original,
        "Adapter settings differ from the saved baseline. Check bindings, DHCP and DNS before recovery."
    );
    Ok(())
}

fn missing(expected: &[IpAddr], current: &[IpAddr]) -> Result<bool> {
    ensure!(
        current.is_empty() || current == expected,
        "DNS changed outside WinSwitch. Refusing to overwrite."
    );
    Ok(!expected.is_empty() && current.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restore_only_missing_dns() {
        let servers = ["192.0.2.1".parse().unwrap(), "192.0.2.2".parse().unwrap()];
        assert!(missing(&servers, &[]).unwrap());
        assert!(!missing(&servers, &servers).unwrap());
        assert!(!missing(&[], &[]).unwrap());
        assert!(missing(&servers, &servers[1..]).is_err());
    }
    #[test]
    fn never_merge_a_changed_family_during_partial_restore() {
        let expected = ["192.0.2.1", "2001:db8::1"].map(|s| s.parse().unwrap());
        let partial = &expected[..1];
        assert!(missing(&family(&expected, true), &family(partial, true)).unwrap());
        assert!(!missing(&family(&expected, false), &family(partial, false)).unwrap());
        assert!(missing(&family(&expected, true), &["2001:db8::2".parse().unwrap()]).is_err());
        assert!(missing(&[], partial).is_err());
    }

    #[test]
    fn preserve_order_and_do_not_mix_families() {
        let servers = ["192.0.2.2", "192.0.2.1", "2001:db8::1"].map(|s| s.parse().unwrap());
        assert_eq!(family(&servers, false), servers[..2]);
        assert_eq!(family(&servers, true), servers[2..]);
        assert!(manual("invalid").is_err());
    }
    #[test]
    fn do_not_merge_manual_dns() {
        let p = Profile {
            uplink: "a".into(),
            ports: BTreeSet::from(["b".into()]),
        };
        let both = r#"[{"guid":"a","dns":["192.0.2.1"]},{"guid":"b","dns":["192.0.2.2"]}]"#;
        assert!(read(&p, both).is_err());
        assert!(read(&p, &both.replace("\"192.0.2.2\"", "")).is_ok());
    }
}
