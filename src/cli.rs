use crate::{
    access,
    controller::{self, Mode},
    devices::{self, Profile},
    diagnostics, service, setup, tui,
};
use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};
use std::{
    io::{self, IsTerminal},
    process::ExitCode,
};

#[derive(Parser)]
#[command(
    name = "WinSwitch",
    bin_name = "WinSwitch",
    version,
    about,
    after_help = "Run WinSwitch without arguments for interactive setup. Diagnostics never change network settings."
)]
struct Args {
    #[command(subcommand)]
    cmd: Option<Action>,
    /// Print machine-readable results for a diagnostic command.
    #[arg(long, global = true)]
    json: bool,
    #[arg(long, hide = true)]
    service: bool,
    #[arg(long,hide=true,num_args=4..)]
    worker: Vec<String>,
    #[arg(long,hide=true,num_args=3..)]
    resume: Vec<String>,
    #[arg(long, hide = true, num_args=2..)]
    network_helper: Vec<String>,
}
#[derive(Subcommand)]
enum Action {
    /// List connected and disconnected physical Ethernet adapters.
    List,
    /// Read saved session and controller status.
    Status,
    /// Check privileges, adapter eligibility and Windows bridge support.
    Doctor {
        /// Inspect DHCP service, bridge bindings, addresses and errors without capturing packets.
        #[arg(long)]
        dhcp: bool,
    },
    /// Ask the verified controller to renew only the bridge IPv4 lease.
    Renew,
    /// Start a background session until reboot using explicit Ethernet GUIDs (administrator).
    Background {
        uplink: String,
        #[arg(required=true,num_args=1..)]
        ports: Vec<String>,
    },
    /// Stop the currently managed switch (administrator).
    Stop,
    /// End switching, recover the saved Ethernet settings and check host Internet (administrator).
    Restore,
    /// Retry verified cleanup after an interruption (administrator).
    Recover,
    /// Stop and remove the matching autostart service (administrator).
    Uninstall,
}

pub fn run() -> ExitCode {
    match execute(Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("WinSwitch: {e:#}");
            ExitCode::FAILURE
        }
    }
}
fn selection(args: &[String]) -> Result<(Profile, Mode)> {
    let mode = match args[0].as_str() {
        "temporary" => Mode::Temporary,
        "background" => Mode::Background,
        "autostart" => Mode::Autostart,
        _ => bail!("Unknown mode"),
    };
    let p = Profile {
        uplink: devices::guid(&args[1])?,
        ports: args[2..]
            .iter()
            .map(|s| devices::guid(s))
            .collect::<Result<_>>()?,
    };
    p.validate()?;
    Ok((p, mode))
}
fn execute(a: Args) -> Result<()> {
    let internal = usize::from(a.service)
        + usize::from(!a.worker.is_empty())
        + usize::from(!a.resume.is_empty())
        + usize::from(!a.network_helper.is_empty());
    ensure!(
        internal == 0 || (internal == 1 && a.cmd.is_none() && !a.json),
        "Conflicting command roles"
    );
    if !a.network_helper.is_empty() {
        return crate::bridge::native::execute(&a.network_helper);
    }
    if a.service {
        return service::dispatch(None);
    }
    if !a.worker.is_empty() {
        let pid = a.worker[0].parse()?;
        let (p, mode) = selection(&a.worker[1..])?;
        if mode == Mode::Background && pid == 0 {
            return service::dispatch(Some(p));
        }
        ensure!(
            mode == Mode::Temporary,
            "Background modes require the service manager"
        );
        let result = controller::run(p, mode, pid, &access::event::Event::new()?);
        if let Err(e) = &result {
            controller::record_error(e)
        }
        return result;
    }
    match a.cmd {
        Some(Action::List) => {
            let adapters = devices::enumerate()?;
            if a.json {
                println!("{}", serde_json::to_string(&adapters)?)
            } else {
                println!("  ID  Bus     Link         Interface / description");
                for d in adapters {
                    println!(
                        "{:>4}  {:<6}  {:<11}  {} / {}",
                        d.index,
                        d.bus,
                        d.link(),
                        d.name,
                        d.description
                    )
                }
            }
        }
        Some(Action::Status) => diagnostics::print_status(a.json)?,
        Some(Action::Doctor { dhcp }) => diagnostics::doctor(a.json, dhcp)?,
        Some(action) => {
            ensure!(!a.json, "Use --json only with diagnostic commands");
            match action {
                Action::Renew => {
                    controller::renew(&controller::journal()?.context("No session")?)?;
                    println!("DHCP renewal queued. Check WinSwitch status for the result.");
                }
                Action::Background { uplink, ports } => {
                    let profile = Profile {
                        uplink: devices::guid(&uplink)?,
                        ports: ports
                            .iter()
                            .map(|p| devices::guid(p))
                            .collect::<Result<_>>()?,
                    };
                    controller::start(&profile, Mode::Background)?;
                }
                Action::Stop => {
                    controller::stop(&controller::journal()?.context("No session")?.id)?
                }
                Action::Recover => controller::recover()?,
                Action::Restore => controller::recovery::restore()?,
                Action::Uninstall => setup::uninstall()?,
                _ => unreachable!(),
            }
        }
        None => {
            ensure!(!a.json, "Use --json with list, status or doctor");
            ensure!(
                io::stdin().is_terminal() && io::stdout().is_terminal(),
                "Interactive terminal required. Try WinSwitch --help."
            );
            let profile = if a.resume.is_empty() {
                None
            } else {
                Some(selection(&a.resume)?)
            };
            tui::run(profile).context("Terminal interface")?
        }
    }
    Ok(())
}

pub fn elevate(selection: Option<(&Profile, Mode)>) -> Result<()> {
    use std::{
        os::windows::ffi::OsStrExt,
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let mut args = String::new();
    if let Some((p, mode)) = selection {
        p.validate()?;
        args = format!(
            "--resume {} {} {}",
            format!("{mode:?}").to_lowercase(),
            p.uplink,
            p.ports.iter().cloned().collect::<Vec<_>>().join(" ")
        );
    }
    let exe: Vec<u16> = std::env::current_exe()?
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            access::wide("runas").as_ptr(),
            exe.as_ptr(),
            access::wide(&args).as_ptr(),
            null(),
            1,
        )
    };
    ensure!(
        result as isize > 32,
        "Administrator approval cancelled or unavailable"
    );
    Ok(())
}
