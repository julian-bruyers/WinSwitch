use super::*;
use anyhow::bail;

fn flag(value: &str) -> Result<bool> {
    match value.to_ascii_lowercase().as_str() {
        "yes" | "true" | "ja" | "wahr" | "1" | "enabled" | "aktiviert" => Ok(true),
        "no" | "false" | "nein" | "falsch" | "0" | "disabled" | "deaktiviert" => Ok(false),
        _ => bail!("Unrecognized bridge flag: {value}"),
    }
}

fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(|l| l.trim_matches([' ', '\r', '\t', '\u{feff}']))
        .filter(|l| !l.is_empty() && !l.chars().all(|c| c == '-' || c == ' '))
}
pub fn parse(adapters: &str, bridges: &str) -> Result<Inventory> {
    let mut state = Inventory::default();
    let mut header = false;
    for line in lines(bridges) {
        let key = line.split_whitespace().next().unwrap();
        if key.eq_ignore_ascii_case("guid") {
            header = true;
            continue;
        }
        ensure!(
            header && state.bridges.insert(guid(key)?),
            "Ambiguous bridge list"
        );
    }
    ensure!(header, "Missing netsh bridge list header");
    header = false;
    for line in lines(adapters) {
        let mut parts = line.split_whitespace();
        let key = parts.next().unwrap();
        if parts
            .clone()
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("guid"))
            && key.parse::<u32>().is_err()
        {
            header = true;
            continue;
        }
        ensure!(header, "Missing bridge adapter header");
        let index = key.parse::<u32>()?;
        ensure!(
            index != 0 && !state.ports.values().any(|p| p.index == index),
            "Duplicate or invalid Windows interface index"
        );
        let id = guid(parts.next().unwrap_or_default())?;
        let fields: Vec<_> = parts.collect();
        ensure!(fields.len() >= 4, "Incomplete bridge flags");
        let flags = &fields[fields.len() - 3..];
        let row = Port {
            index,
            bridged: flag(flags[0])?,
            bridgeable: flag(flags[1])?,
            compatibility: flag(flags[2])?,
        };
        ensure!(
            state.ports.insert(id, row).is_none(),
            "Duplicate bridge port"
        );
    }
    ensure!(header, "Missing netsh bridge show adapter header");
    Ok(state)
}
#[cfg(test)]
mod tests {
    use super::*;
    const LIST: &str = "GUID Bridge Name\r\n----\r\n";
    #[test]
    fn fixtures() {
        for data in [
            include_str!("../../tests/fixtures/netsh/en/ports.txt"),
            include_str!("../../tests/fixtures/netsh/de/ports.txt"),
        ] {
            let i = parse(data, LIST).unwrap();
            assert_eq!(i.ports.len(), 2);
            assert!(i.ports.values().all(|v| v.bridgeable && !v.bridged));
        }
    }
    #[test]
    fn active_bridge() {
        let i=parse("IfIndex GUID Adapter Name IsBridged Bridgeable Compatibility\n12 {AAAABBBB-1111-2222-3333-444455556666} Local Area Connection Yes No disabled",
        "GUID Bridge Name\n{00000000-1111-2222-3333-444455556666} Network Bridge").unwrap();
        assert_eq!(i.members().len(), 1);
        assert_eq!(i.bridges.len(), 1);
        assert!(
            i.members()
                .contains("{aaaabbbb-1111-2222-3333-444455556666}")
        );
    }
    #[test]
    fn reject_repeated_rows() {
        let data = include_str!("../../tests/fixtures/netsh/en/ports.txt");
        assert!(parse(&data.repeat(2), LIST).is_err());
        assert!(parse(&data.replace("14 ", "12 "), LIST).is_err());
    }
    #[test]
    fn unknown_fails_closed() {
        assert!(parse("IfIndex GUID Name\n1 bad ? ? ?", LIST).is_err());
        assert!(parse("", "").is_err());
        assert!(parse("IfIndex GUID Name", LIST).unwrap().ports.is_empty());
    }
}
