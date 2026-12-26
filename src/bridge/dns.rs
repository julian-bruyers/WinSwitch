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

fn script(id: &str, servers: &[IpAddr], physical: bool) -> Result<String> {
    ensure!(!servers.is_empty(), "No DNS settings to transfer");
    let values = servers
        .iter()
        .map(|ip| format!("'{ip}'"))
        .collect::<Vec<_>>()
        .join(",");
    Ok(include_str!("../../resources/windows/dns.ps1")
        .replace("__GUID__", &guid(id)?)
        .replace("__PHYSICAL__", if physical { "$true" } else { "$false" })
        .replace("__SERVERS__", &values))
}

fn apply(id: &str, servers: &[IpAddr], physical: bool) -> Result<()> {
    let action = script(id, servers, physical)?;
    let result = access::capture(
        r"WindowsPowerShell\v1.0\powershell.exe",
        &[
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &action,
        ],
        30,
    )?;
    ensure!(
        result.status.success() && String::from_utf8_lossy(&result.stdout).trim() == "verified",
        "DNS transfer failed on {id}. Check the adapter identity and current DNS settings."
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
    if missing(&saved[uplink], &now[uplink])? {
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
    fn dns_script_uses_typed_values() {
        let id = "{00000000-0000-0000-0000-000000000001}";
        let s = script(id, &["192.0.2.1".parse().unwrap()], false).unwrap();
        assert!(s.contains("'192.0.2.1'") && s.contains(id) && !s.contains("__"));
        assert!(script("unknown", &["192.0.2.1".parse().unwrap()], false).is_err());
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
