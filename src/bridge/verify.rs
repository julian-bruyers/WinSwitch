use super::*;
use anyhow::bail;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    #[serde(default)]
    pub baseline: Option<host::HostBaseline>,
    pub profile: Profile,
    pub original: String,
    pub bridge: Option<String>,
    pub members: BTreeSet<String>,
    pub pending: Option<String>,
}

fn owned(state: &Inventory, id: &str, members: &BTreeSet<String>) -> bool {
    state.bridges.len() == 1 && state.bridges.contains(id) && state.members() == *members
}

pub fn check_active(state: &Inventory, s: &Session) -> bool {
    s.bridge
        .as_ref()
        .is_some_and(|id| owned(state, id, &s.profile.members()))
        && s.pending.is_none()
        && s.members == s.profile.members()
        && s.members
            .iter()
            .all(|id| state.ports.get(id).is_some_and(|p| !p.compatibility))
}

/// A successful exit code alone is never evidence of a committed change.
fn observe(b: &impl Backend, ok: impl Fn(&Inventory) -> bool) -> Result<Inventory> {
    for i in 0..5 {
        if i > 0 {
            b.wait()
        }
        let s = b.inventory()?;
        if ok(&s) {
            return Ok(s);
        }
    }
    bail!(
        "Windows did not confirm the requested bridge state. Check 'WinSwitch doctor' before recovery."
    )
}

pub fn apply(
    b: &impl Backend,
    p: &Profile,
    persist: impl FnMut(&Session) -> Result<()>,
) -> Result<Session> {
    let s = create(b, p, persist)?;
    b.configure_host(&s)?;
    Ok(s)
}

/// Return only after persisting and verifying the complete membership.
/// The caller configures host DNS before announcing the session.
pub(crate) fn create(
    b: &impl Backend,
    p: &Profile,
    mut persist: impl FnMut(&Session) -> Result<()>,
) -> Result<Session> {
    let mut s = Session {
        profile: p.clone(),
        original: b.preflight(p)?,
        baseline: b.baseline(p)?,
        bridge: None,
        members: BTreeSet::new(),
        pending: Some("create".into()),
    };
    let mut ports = p.ports.iter();
    let first = ports.next().context("No target port")?;
    let mut expected = BTreeSet::from([p.uplink.clone(), first.clone()]);
    persist(&s)?;
    b.inventory()?.ready(p)?;
    let change = b.change(&["create", &p.uplink, first]);
    let created = observe(b, |state| {
        state.bridges.len() == 1 && state.members() == expected
    })
    .with_context(|| format!("Creation not verified ({change:?})"))?;
    let id = guid(created.bridges.first().unwrap())?;
    s.bridge = Some(id.clone());
    s.members = expected.clone();
    s.pending = None;
    persist(&s)?;
    change?;
    for port in ports {
        let now = b.inventory()?;
        ensure!(
            owned(&now, &id, &expected),
            "Bridge membership changed before adding a port"
        );
        ensure!(
            now.ports
                .get(port)
                .is_some_and(|p| p.bridgeable && !p.compatibility),
            "Port eligibility changed"
        );
        s.pending = Some(port.clone());
        persist(&s)?;
        let change = b.change(&["add", port, "to", &id]);
        expected.insert(port.clone());
        observe(b, |state| owned(state, &id, &expected))
            .with_context(|| format!("Adding {port} not verified ({change:?})"))?;
        s.members = expected.clone();
        s.pending = None;
        persist(&s)?;
        change?;
    }
    ensure!(
        check_active(&b.inventory()?, &s),
        "Windows did not confirm transparent membership"
    );
    Ok(s)
}

/// Only a verified, exclusively owned bridge may be removed.
pub fn restore(b: &impl Backend, s: &Session) -> Result<()> {
    s.profile.validate()?;
    ensure!(
        s.members.is_subset(&s.profile.members()),
        "Invalid saved membership"
    );
    let state = b.inventory()?;
    if !state.bridges.is_empty() || !state.members().is_empty() {
        let id = s.bridge.as_deref().context(
            "No confirmed bridge GUID. Inspect the network manually; nothing was deleted.",
        )?;
        ensure!(guid(id)? == id, "Invalid saved GUID");
        let mut allowed = s.members.clone();
        if let Some(port) = &s.pending {
            ensure!(s.profile.ports.contains(port), "Unknown pending operation");
            allowed.insert(port.clone());
        }
        ensure!(
            owned(&state, id, &s.members) || owned(&state, id, &allowed),
            "Different bridge or unexpected members. Automatic removal refused."
        );
        let result = b.change(&["destroy", id]);
        observe(b, |i| i.bridges.is_empty() && i.members().is_empty())
            .with_context(|| format!("Removal not verified ({result:?})"))?;
    }
    // Windows restores the physical bindings. Do not write old DHCP leases.
    observe(b, |i| {
        s.profile
            .members()
            .iter()
            .all(|id| i.ports.get(id).is_some_and(|p| !p.bridged))
    })?;
    b.verify_original(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    fn id(n: u32) -> String {
        format!("{{00000000-0000-0000-0000-{n:012}}}")
    }
    struct Fake(RefCell<Inventory>, bool);
    impl Backend for Fake {
        fn renew_lease(&self, id: &str, _: &access::event::Event, _: bool) -> Result<()> {
            assert!(self.0.borrow().bridges.contains(id));
            Ok(())
        }
        fn inventory(&self) -> Result<Inventory> {
            Ok(self.0.borrow().clone())
        }
        fn snapshot(&self, _: &Profile) -> Result<String> {
            Ok("test".into())
        }
        fn check_returning(&self, _: &Session, _: &str) -> Result<()> {
            Ok(())
        }
        fn wait(&self) {}
        fn change(&self, args: &[&str]) -> Result<()> {
            let mut s = self.0.borrow_mut();
            match args {
                ["create", a, b] => {
                    s.bridges.insert(id(9));
                    for key in [a, b] {
                        s.ports.get_mut(*key).unwrap().bridged = true;
                    }
                }
                ["add", c, "to", _] => {
                    ensure!(!self.1, "injected failure");
                    assert!(!s.ports[*c].bridged, "already connected");
                    s.ports.get_mut(*c).unwrap().bridged = true;
                }
                ["destroy", _] => {
                    s.bridges.clear();
                    for row in s.ports.values_mut() {
                        row.bridged = false;
                    }
                }
                _ => bail!("unexpected operation"),
            }
            Ok(())
        }
    }
    fn fixture() -> (Fake, Profile) {
        let s = Inventory {
            ports: (1..=4)
                .map(|i| {
                    (
                        id(i),
                        Port {
                            index: i,
                            bridged: false,
                            bridgeable: true,
                            compatibility: false,
                        },
                    )
                })
                .collect(),
            ..Inventory::default()
        };
        (
            Fake(RefCell::new(s), false),
            Profile {
                uplink: id(1),
                ports: BTreeSet::from([id(2), id(3)]),
            },
        )
    }
    #[test]
    fn renew_refuses_foreign_changed_or_stopping_bridge() {
        let (b, p) = fixture();
        let session = apply(&b, &p, |_| Ok(())).unwrap();
        let stop = access::event::Event::new().unwrap();
        dhcp::renew(&b, &session, &stop, false).unwrap();
        stop.set();
        assert!(dhcp::renew(&b, &session, &stop, true).is_err());
        stop.reset();
        b.0.borrow_mut().bridges.insert(id(8));
        assert!(dhcp::renew(&b, &session, &stop, false).is_err());
        b.0.borrow_mut().bridges.remove(&id(9));
        assert!(dhcp::renew(&b, &session, &stop, true).is_err());
        let saved = toml::to_string(&session).unwrap();
        assert!(!saved.contains("baseline"));
        assert!(
            toml::from_str::<Session>(&saved)
                .unwrap()
                .baseline
                .is_none()
        );
    }

    #[test]
    fn reconnects_all_returning_ports_including_uplink() {
        let (b, p) = fixture();
        let s = apply(&b, &p, |_| Ok(())).unwrap();
        for i in [1, 3] {
            let mut state = b.0.borrow_mut();
            let port = state.ports.get_mut(&id(i)).unwrap();
            port.index = i + 100;
            port.bridged = false;
        }
        reconnect(&b, &s, |_| panic!("already journaled"), || false, false).unwrap();
        reconnect(&b, &s, |_| panic!("already journaled"), || false, false).unwrap();
        assert!(check_active(&b.inventory().unwrap(), &s));
        restore(&b, &s).unwrap();
    }

    #[test]
    fn missing_usb_does_not_block_another_port_or_reuse_an_index() {
        let (b, p) = fixture();
        let s = apply(&b, &p, |_| Ok(())).unwrap();
        let mut usb = b.0.borrow_mut().ports.remove(&id(2)).unwrap();
        b.0.borrow_mut().ports.get_mut(&id(4)).unwrap().index = usb.index;
        b.0.borrow_mut().ports.get_mut(&id(3)).unwrap().bridged = false;
        assert!(reconnect(&b, &s, |_| Ok(()), || false, false).is_err());
        assert_eq!(
            b.inventory().unwrap().members(),
            BTreeSet::from([id(1), id(3)])
        );
        usb.index = 88;
        usb.bridged = false;
        b.0.borrow_mut().ports.insert(id(2), usb);
        reconnect(&b, &s, |_| Ok(()), || false, false).unwrap();
        assert!(check_active(&b.inventory().unwrap(), &s));
    }

    #[test]
    fn no_reconnect_into_a_foreign_or_modified_bridge() {
        let (b, p) = fixture();
        let s = apply(&b, &p, |_| Ok(())).unwrap();
        b.0.borrow_mut().ports.get_mut(&id(2)).unwrap().bridged = false;
        b.0.borrow_mut().ports.get_mut(&id(4)).unwrap().bridged = true;
        assert!(reconnect(&b, &s, |_| Ok(()), || false, false).is_err());
        assert!(!b.inventory().unwrap().ports[&id(2)].bridged);
        b.0.borrow_mut().ports.get_mut(&id(4)).unwrap().bridged = false;
        b.0.borrow_mut().bridges = BTreeSet::from([id(8)]);
        assert!(reconnect(&b, &s, |_| Ok(()), || false, false).is_err());
        assert!(!b.inventory().unwrap().ports[&id(2)].bridged);
    }

    #[test]
    fn retry_after_driver_error_and_respect_stop() {
        let (mut b, p) = fixture();
        let s = apply(&b, &p, |_| Ok(())).unwrap();
        b.0.borrow_mut().ports.get_mut(&id(1)).unwrap().bridged = false;
        b.1 = true;
        assert!(reconnect(&b, &s, |_| Ok(()), || false, false).is_err());
        b.1 = false;
        reconnect(&b, &s, |_| Ok(()), || true, false).unwrap();
        assert!(!b.inventory().unwrap().ports[&id(1)].bridged);
        reconnect(&b, &s, |_| Ok(()), || false, false).unwrap();
        assert!(check_active(&b.inventory().unwrap(), &s));
    }

    #[test]
    fn lost_bridge_requires_verified_baseline_and_journal() {
        let (b, p) = fixture();
        let mut s = apply(&b, &p, |_| Ok(())).unwrap();
        b.change(&["destroy", &id(9)]).unwrap();
        s.original = "changed".into();
        assert!(reconnect(&b, &s, |_| Ok(()), || false, false).is_err());
        assert!(b.inventory().unwrap().bridges.is_empty());
        s.original = "test".into();
        assert!(reconnect(&b, &s, |_| bail!("disk full"), || false, false).is_err());
        assert!(b.inventory().unwrap().bridges.is_empty());
        let mut saved = None;
        reconnect(
            &b,
            &s,
            |j| {
                saved = Some(j.clone());
                Ok(())
            },
            || false,
            false,
        )
        .unwrap();
        assert!(check_active(&b.inventory().unwrap(), &saved.unwrap()));
    }

    #[test]
    fn five_clients_and_one_usb_port() {
        let (b, mut p) = fixture();
        for i in 4..=7 {
            b.0.borrow_mut().ports.insert(
                id(i),
                Port {
                    index: i,
                    bridged: false,
                    bridgeable: true,
                    compatibility: false,
                },
            );
            p.ports.insert(id(i));
        }
        let mut steps = Vec::new();
        let s = apply(&b, &p, |j| {
            steps.push(j.pending.clone());
            Ok(())
        })
        .unwrap();
        assert_eq!(s.members.len(), 7);
        assert_eq!(steps.len(), 12);
        assert_eq!(steps[0].as_deref(), Some("create"));
        assert_eq!(steps.last(), Some(&None));
        b.0.borrow_mut().ports.get_mut(&id(2)).unwrap().index = 92;
        assert!(check_active(&b.inventory().unwrap(), &s));
        restore(&b, &s).unwrap();
    }

    #[test]
    fn refuse_foreign_bridge_and_incompatible_ports() {
        let (b, p) = fixture();
        b.0.borrow_mut().bridges.insert(id(8));
        assert!(apply(&b, &p, |_| panic!("Must not write")).is_err());
        b.0.borrow_mut().bridges.clear();
        b.0.borrow_mut()
            .ports
            .get_mut(&id(3))
            .unwrap()
            .compatibility = true;
        assert!(apply(&b, &p, |_| panic!("Must not write")).is_err());
        b.0.borrow_mut().ports.clear();
        assert!(apply(&b, &p, |_| panic!("Must not write")).is_err());
    }

    #[test]
    fn interrupted_after_add_uses_pending_record() {
        let (b, p) = fixture();
        let mut saved = None;
        let result = apply(&b, &p, |s| {
            ensure!(s.members.len() < 3, "write interrupted");
            saved = Some(s.clone());
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(b.inventory().unwrap().members().len(), 3);
        restore(&b, &saved.unwrap()).unwrap();
        assert!(b.inventory().unwrap().members().is_empty());
    }

    #[test]
    fn unexpected_bridge_id_or_disconnected_usb_prevents_removal() {
        let (b, p) = fixture();
        let s = apply(&b, &p, |_| Ok(())).unwrap();
        let removed = b.0.borrow_mut().ports.remove(&id(2)).unwrap();
        assert!(restore(&b, &s).is_err());
        b.0.borrow_mut().ports.insert(id(2), removed);
        b.0.borrow_mut().bridges = BTreeSet::from([id(7)]);
        assert!(restore(&b, &s).is_err());
        assert!(!b.inventory().unwrap().bridges.is_empty());
    }

    #[test]
    fn multi_port_round_trip() {
        let (b, p) = fixture();
        let s = apply(&b, &p, |_| Ok(())).unwrap();
        assert!(check_active(&b.inventory().unwrap(), &s));
        let copy: Session = toml::from_str(&toml::to_string(&s).unwrap()).unwrap();
        restore(&b, &copy).unwrap();
        restore(&b, &copy).unwrap();
    }
    #[test]
    fn journal_before_writes() {
        let (b, p) = fixture();
        assert!(apply(&b, &p, |_| bail!("disk full")).is_err());
        assert!(b.inventory().unwrap().bridges.is_empty());
    }
    #[test]
    fn conflict_never_destroys() {
        let (b, p) = fixture();
        let s = apply(&b, &p, |_| Ok(())).unwrap();
        b.0.borrow_mut().ports.get_mut(&id(4)).unwrap().bridged = true;
        assert!(restore(&b, &s).is_err());
        assert!(b.inventory().unwrap().bridges.contains(&id(9)));
    }
    #[test]
    fn failed_add_rolls_back() {
        let (mut b, p) = fixture();
        b.1 = true;
        let mut saved = None;
        assert!(
            apply(&b, &p, |s| {
                saved = Some(s.clone());
                Ok(())
            })
            .is_err()
        );
        restore(&b, &saved.unwrap()).unwrap();
        assert!(b.inventory().unwrap().bridges.is_empty());
    }
    #[test]
    fn uncertain_create_keeps_bridge() {
        let (b, p) = fixture();
        let mut saved = None;
        assert!(
            apply(&b, &p, |s| {
                ensure!(s.bridge.is_none(), "interrupted");
                saved = Some(s.clone());
                Ok(())
            })
            .is_err()
        );
        assert!(restore(&b, &saved.unwrap()).is_err());
        assert!(b.inventory().unwrap().bridges.contains(&id(9)));
    }
}
