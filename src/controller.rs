use crate::{
    access::{
        self,
        event::Event,
        ipc::{Endpoint, Request},
    },
    bridge::{self, Backend, Session, Windows},
    devices::{Profile, notifications::Subscription},
    settings::{self, LAST, SERVICE, SESSION},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Threading::*;
mod guard;
mod hardware;
mod host_recovery;
mod ipv6;
mod monitor;
pub use host_recovery::status as host_status;
pub mod recovery;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Mode {
    #[default]
    Temporary,
    Background,
    Autostart,
}
impl Mode {
    pub const ALL: [Self; 3] = [Self::Temporary, Self::Background, Self::Autostart];

    pub fn label(self) -> &'static str {
        match self {
            Self::Temporary => "Temporary",
            Self::Background => "This Session (Background)",
            Self::Autostart => "Autostart",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Temporary => "Stops when this terminal closes.",
            Self::Background => "Runs until Windows shuts down or restarts.",
            Self::Autostart => "Installs a service that starts at boot.",
        }
    }
    pub fn next(self) -> Self {
        match self {
            Self::Temporary => Self::Background,
            Self::Background => Self::Autostart,
            Self::Autostart => Self::Temporary,
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Journal {
    pub id: String,
    pub mode: Mode,
    pub session: Session,
}

pub fn journal() -> Result<Option<Journal>> {
    settings::load(SESSION)
}
pub fn renew(j: &Journal) -> Result<()> {
    ensure!(access::admin(), "Run WinSwitch renew as administrator");
    let id = j.session.bridge.clone().context("Waiting for bridge")?;
    ensure!(
        bridge::check_active(&Windows.inventory()?, &j.session),
        "Bridge membership changed"
    );
    ensure!(
        bridge::host::read(&j.session)?.can_renew(),
        "Check the link, address conflicts and DHCP settings"
    );
    let reply = access::ipc::request(Request::Renew(j.id.clone(), id))?;
    ensure!(reply == "Queued", "{reply}");
    Ok(())
}
pub fn recover() -> Result<()> {
    ensure!(access::admin(), "Run as administrator");
    let _exclusive = Endpoint::bind().context("Controller already running")?;
    recovery::restore_saved()
}

pub fn stop(id: &str) -> Result<()> {
    ensure!(access::admin(), "Run as administrator");
    // Also learn from a verified working session of a previous controller.
    if let Ok(Some(j)) = journal()
        && j.id == id
        && confirmed(&j)
        && let Ok(h) = bridge::host::read(&j.session)
        && h.ipv4.dhcp_lease
        && Windows
            .inventory()
            .is_ok_and(|i| bridge::check_active(&i, &j.session))
    {
        hardware::learn(&j.session, &h);
    }
    ensure!(
        access::ipc::request(Request::Stop(id.to_owned()))? == "Stopping",
        "Session changed"
    );
    let start = Instant::now();
    while journal()?.is_some_and(|j| j.id == id) {
        ensure!(
            start.elapsed() < Duration::from_secs(90),
            "Cleanup incomplete. See WinSwitch doctor."
        );
        thread::sleep(Duration::from_millis(250));
    }
    Ok(())
}

pub fn start(p: &Profile, mode: Mode) -> Result<()> {
    p.validate()?;
    ensure!(access::admin(), "Run as administrator");
    ensure!(
        journal()?.is_none(),
        "Previous session found. Stop or recover it first."
    );
    settings::save(LAST, p)?;
    if mode == Mode::Autostart {
        Windows.inventory()?.ready(p)?;
        Windows.snapshot(p)?;
        return crate::setup::install(p);
    }
    ensure!(
        settings::load::<Profile>(SERVICE)?.is_none(),
        "Run WinSwitch uninstall before selecting a non-autostart mode"
    );
    if mode == Mode::Background {
        // The demand-start service validates and snapshots under the exclusive
        // controller lock before creating the bridge. Do not duplicate it here.
        return crate::setup::install_session(p);
    }
    let mut worker = Command::new(std::env::current_exe()?)
        .args([
            "--worker",
            &std::process::id().to_string(),
            "temporary",
            &p.uplink,
        ])
        .args(&p.ports)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(120) {
        if let Some(status) = worker.try_wait()? {
            let msg = settings::load::<StringRecord>("WorkerError")?
                .map(|e| e.message)
                .unwrap_or_default();
            bail!("Controller exited ({status}). {msg}")
        }
        if let Some(j) = journal()?
            && j.session.profile == *p
            && j.id.starts_with(&format!("{}-", worker.id()))
            && j.session.pending.is_none()
            && j.session.members == p.members()
            && confirmed(&j)
        {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(200))
    }
    bail!("Controller still starting. Refresh status before retrying.")
}

pub fn confirmed(j: &Journal) -> bool {
    super::access::ipc::request(Request::Status)
        .is_ok_and(|s| s == format!("{:?} {}", j.mode, j.id))
}

#[derive(Serialize, Deserialize)]
struct StringRecord {
    message: String,
}
pub fn record_error(e: &anyhow::Error) {
    if access::admin() {
        let _ = settings::save(
            "WorkerError",
            &StringRecord {
                message: format!("{e:#}"),
            },
        );
    }
}
pub fn last_error() -> Option<String> {
    settings::load::<StringRecord>("WorkerError")
        .ok()
        .flatten()
        .map(|r| r.message)
}

fn owner_handle(pid: u32) -> Result<OwnedHandle> {
    let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    ensure!(!h.is_null(), "Parent TUI already exited");
    Ok(unsafe { OwnedHandle::from_raw_handle(h) })
}

pub(crate) fn run(p: Profile, mode: Mode, pid: u32, stop: &Event) -> Result<()> {
    ensure!(access::admin(), "Run as administrator");
    let mut endpoint = Endpoint::bind().context("Another controller is running")?;
    let _ = settings::clear("WorkerError");
    let owner = if mode == Mode::Temporary {
        Some(owner_handle(pid)?)
    } else {
        None
    };
    p.validate()?;
    // Fail before modifying the network if Windows cannot deliver notifications.
    let changes = Subscription::register()?;
    let monitor_stop = Event::new()?;
    let mut saved = journal()?;
    if mode == Mode::Autostart {
        if let Some(j) = &saved {
            ensure!(
                j.mode == Mode::Autostart && j.session.profile == p,
                "Conflicting journal. Recovery required."
            );
            if j.session.bridge.is_none()
                || j.session.pending.is_some()
                || j.session.members != p.members()
            {
                recovery::restore_saved()?;
                saved = None;
            }
        }
    } else {
        ensure!(saved.is_none(), "Unfinished session. Recover it first.")
    }
    let resume = saved.is_some();
    settings::clear(recovery::PENDING_UPLINK)?;
    let j = if let Some(j) = saved {
        j
    } else {
        let id = format!(
            "{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        );
        let res = bridge::create(&Windows, &p, |s| {
            settings::save(
                SESSION,
                &Journal {
                    id: id.clone(),
                    mode,
                    session: s.clone(),
                },
            )
        })
        .and_then(|s| {
            // Let Windows acquire addresses while manual DNS is transferred.
            // Do not race a DNS write with a virtual adapter restart.
            host_recovery::prepare_early(&Windows, &s, stop);
            Windows.configure_host(&s)?;
            Ok(s)
        });
        match res {
            Ok(session) => Journal { id, mode, session },
            Err(e) => {
                if let Err(rollback) = recovery::restore_saved() {
                    bail!("{e:#}. Recovery required: {rollback:#}")
                }
                return Err(e);
            }
        }
    };
    let monitor = monitor::Monitor::start(&j, resume, changes.inbox.clone(), monitor_stop);
    let mut requested = false;
    let mut failed = None;
    while !requested && !stop.signalled() {
        let mut wake = vec![stop.handle(), monitor.finished()];
        if let Some(h) = &owner {
            wake.push(h.as_raw_handle());
        }
        match endpoint.serve(&wake, |r| match r {
            Request::Status => format!("{:?} {}", mode, j.id),
            Request::Renew(session, bridge) if session == j.id => {
                if monitor.renew(&bridge) {
                    changes.inbox.recheck();
                    "Queued".into()
                } else {
                    "Already renewing or bridge changed".into()
                }
            }
            Request::Stop(id) if j.id == id => {
                requested = true;
                "Stopping".into()
            }
            _ => "Session changed. Refresh first.".into(),
        }) {
            Ok(true) => {}
            Ok(false) => break,
            Err(error) => {
                failed = Some(error);
                break;
            }
        }
    }
    // Stop reconnecting before cleanup can remove a bridge.
    let stopped = monitor.stop();
    host_recovery::clear();
    drop(changes);
    if let Err(e) = &stopped {
        record_error(e);
    }
    recovery::restore_saved().with_context(|| match &stopped {
        Err(e) => {
            format!("{e:#} Cleanup incomplete. Check WinSwitch status and retry WinSwitch restore")
        }
        Ok(_) => "Cleanup incomplete. Run WinSwitch restore".into(),
    })?;
    if let Err(e) = stopped {
        if !stop.signalled() {
            recovery::verify_uplink(&j.session, stop).with_context(|| {
                format!("{e:#} Uplink verification failed. Run WinSwitch restore")
            })?;
        }
        return Err(e);
    }
    if let Some(e) = failed {
        return Err(e);
    }
    Ok(())
}
