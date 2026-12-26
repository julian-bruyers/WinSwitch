use super::*;
use serde_json::Value;

/// A returning adapter must still have its original, supported configuration.
/// Windows may have transferred the uplink's manual DNS list to the bridge.
pub(super) fn check_row(original: &str, current: &str, id: &str) -> Result<()> {
    let rows: Vec<Value> = serde_json::from_str(original)?;
    let mut matching = rows.into_iter().filter(|row| row["guid"] == id);
    let mut expected = matching.next().context("Adapter absent from baseline")?;
    let now: Vec<Value> = serde_json::from_str(current)?;
    ensure!(
        matching.next().is_none() && now.len() == 1,
        "Ambiguous adapter snapshot"
    );
    if now[0]["dns"].as_array().is_some_and(Vec::is_empty) {
        expected["dns"] = Value::Array(Vec::new());
    }
    ensure!(
        expected == now[0],
        "Settings changed on {id}. Check the saved profile."
    );
    Ok(())
}

fn check_owner(state: &Inventory, id: &str, selected: &BTreeSet<String>) -> Result<()> {
    let current = state.members();
    ensure!(
        state.bridges.len() == 1
            && state.bridges.contains(id)
            && !current.is_empty()
            && current.is_subset(selected)
            && current.iter().all(|key| !state.ports[key].compatibility),
        "Unexpected bridge, member or compatibility mode. Reconnect blocked."
    );
    Ok(())
}

/// Keep the entire approved profile in the journal during a disconnect.
/// Rejoining a member is idempotent and never requires removing a live port.
pub(crate) fn reconnect(
    b: &impl Backend,
    s: &Session,
    mut persist: impl FnMut(&Session) -> Result<()>,
    cancelled: impl Fn() -> bool,
    configure: bool,
) -> Result<()> {
    s.profile.validate()?;
    let selected = s.profile.members();
    let initial = b.inventory()?;
    if check_active(&initial, s) {
        if configure && !cancelled() {
            b.configure_host(s)?;
        }
        return Ok(());
    }
    if initial.bridges.is_empty() && initial.members().is_empty() {
        // A driver reset can also remove the bridge itself. Only recreate it
        // after independently checking the original physical configuration.
        initial.ready(&s.profile)?;
        ensure!(!cancelled(), "Stopping");
        b.verify_original(s)?;
        apply(b, &s.profile, |step| {
            ensure!(step.original == s.original, "Adapter baseline changed");
            if step.pending.is_some() {
                ensure!(!cancelled(), "Stopping");
            }
            let mut next = step.clone();
            if s.baseline.is_some() {
                next.baseline = s.baseline.clone();
            }
            persist(&next)
        })?;
        return Ok(());
    }
    let bridge = s.bridge.as_deref().context("Bridge identity unconfirmed")?;
    ensure!(guid(bridge)? == bridge, "Invalid bridge ID");
    check_owner(&initial, bridge, &selected)?;
    let mut issue = None;
    let mut attempted = false;
    for id in std::iter::once(&s.profile.uplink).chain(&s.profile.ports) {
        if cancelled() {
            return Ok(());
        }
        if !initial
            .ports
            .get(id)
            .is_some_and(|p| !p.bridged && p.bridgeable && !p.compatibility)
        {
            continue;
        }
        // A disabled, missing or reconfigured adapter must not block other ports.
        if let Err(e) = b.check_returning(s, id) {
            issue = Some(e);
            continue;
        }
        let now = b.inventory()?;
        check_owner(&now, bridge, &selected)?;
        if !now
            .ports
            .get(id)
            .is_some_and(|p| !p.bridged && p.bridgeable && !p.compatibility)
        {
            continue;
        }
        if cancelled() {
            return Ok(());
        }
        // A previously interrupted recreation may still have a partial journal.
        // Record intent before a newly authorized addition in that case.
        if !s.members.contains(id) {
            let mut step = s.clone();
            step.members = now.members();
            step.pending = Some(id.clone());
            persist(&step)?;
        }
        attempted = true;
        if let Err(e) = b.change(&["add", id, "to", bridge]) {
            issue = Some(e);
        }
    }
    let result = if attempted { b.inventory()? } else { initial };
    check_owner(&result, bridge, &selected)?;
    if result.members() != selected {
        if let Some(e) = issue {
            return Err(e);
        }
        anyhow::bail!(
            "Waiting for {} selected adapter(s) to rejoin",
            selected.difference(&result.members()).count()
        );
    }
    let mut complete = s.clone();
    complete.members = selected;
    complete.pending = None;
    if s.pending.is_some() || s.members != complete.members {
        persist(&complete)?;
    }
    if !cancelled() {
        b.configure_host(&complete)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reconnect_rejects_reconfigured_adapters() {
        let old = r#"[{"guid":"a","dns":["192.0.2.1"],"bindings":["ip"]},{"guid":"b","dns":[]}]"#;
        let current = r#"[{"guid":"a","dns":[],"bindings":["ip"]}]"#;
        assert!(check_row(old, current, "a").is_ok());
        assert!(check_row(old, current, "b").is_err());
        assert!(check_row(old, &current.replace("ip", "other"), "a").is_err());
        assert!(check_row(old, &current.replace("[]", r#"["192.0.2.2"]"#), "a").is_err());
    }
}
