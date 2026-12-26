use crate::{
    access::{
        self,
        ipc::{self, Request},
    },
    bridge::{self, Backend, Windows, host::Host},
    controller,
    devices::{self, Profile},
    settings,
};
use anyhow::Result;
use serde_json::json;

pub fn status() -> Result<serde_json::Value> {
    let j = controller::journal()?;
    let admin = access::admin();
    let state = if admin {
        ipc::request(Request::Status).ok()
    } else {
        None
    };
    let installed = settings::load::<Profile>(settings::SERVICE)?.is_some();
    let phase = match &j {
        Some(j) if j.session.pending.is_some() => "pending",
        Some(j) if state.as_ref().is_some_and(|s| s.ends_with(&j.id)) => "managed",
        Some(_) if !admin => "unverified",
        Some(_) => "check-recovery",
        None if installed => "autostart-configured",
        None => "idle",
    };
    let host = j.as_ref().map(controller::host_status);
    let active = j.as_ref().and_then(|j| {
        Windows
            .inventory()
            .ok()
            .map(|i| bridge::check_active(&i, &j.session))
    });
    let health = match &host {
        None => "idle",
        Some(_) if phase == "pending" => "initializing",
        Some(h) if h.degraded() || active == Some(false) => "degraded",
        Some(_) if active != Some(true) => "unknown",
        _ => "active",
    };
    Ok(
        json!({"state":phase,"administrator":admin,"autostart":installed,"host":host,"health":health,"bridge_active":active,
        "mode":j.as_ref().map(|s|s.mode),"bridge":j.as_ref().and_then(|s|s.session.bridge.as_ref()),
        "profile":j.as_ref().map(|s|&s.session.profile),"last_controller_error":controller::last_error()}),
    )
}
pub fn print_status(machine: bool) -> Result<()> {
    let s = status()?;
    if machine {
        println!("{s}")
    } else {
        println!(
            "State: {}   Autostart: {}",
            s["state"].as_str().unwrap(),
            s["autostart"]
        );
        if let Some(id) = s["bridge"].as_str() {
            println!("Bridge: {id}")
        }
        print_host(&s);
        if let Some(err) = s["last_controller_error"].as_str() {
            println!("Last error: {err}")
        }
    }
    Ok(())
}

fn print_host(s: &serde_json::Value) {
    if let Ok(h) = serde_json::from_value::<Host>(s["host"].clone()) {
        println!(
            "Health: {}  Bridge active: {}",
            s["health"].as_str().unwrap_or("unknown"),
            s["bridge_active"]
        );
        println!(
            "IPv4: {:?}  {}  Gateway: {}  DHCP: {}  IPv6 available: {}",
            h.ipv4.state,
            h.cidr(),
            h.gateway(),
            h.ipv4.dhcp_enabled,
            h.ipv6.available
        );
        println!(
            "IPv6 default route: {}  Router discovery attempts: {}",
            h.ipv6.default_route, h.ipv6.discovery_attempts
        );
        if let Some(reason) = h.ipv6.last_error {
            println!("IPv6 discovery: {reason}");
        }
        println!(
            "DHCP attempts: {}  In progress: {}",
            h.recovery.attempts, h.recovery.in_progress
        );
        if let Some(error) = h.recovery.last_error {
            println!("Host: {error}")
        }
    }
}
pub fn dhcp(id: &str) -> Result<serde_json::Value> {
    let script =
        include_str!("../resources/windows/diagnose.ps1").replace("__GUID__", &devices::guid(id)?);
    let out = access::capture(
        r"WindowsPowerShell\v1.0\powershell.exe",
        &["-NoProfile", "-NonInteractive", "-Command", &script],
        20,
    )?;
    anyhow::ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(serde_json::from_slice(&out.stdout)?)
}
pub fn doctor(machine: bool, detail: bool) -> Result<()> {
    let adapters = devices::enumerate()?;
    let mut warnings = Vec::new();
    let status = status()?;
    let details = if detail && let Some(id) = status["bridge"].as_str() {
        Some(dhcp(id).unwrap_or_else(|e| json!({"error":e.to_string()})))
    } else {
        None
    };
    if detail && details.is_none() {
        warnings.push("No saved bridge to diagnose.".to_owned());
    }
    if status["health"] == "degraded" {
        warnings.push(
            "Check host addressing and bridge membership. Run WinSwitch doctor --dhcp for details."
                .into(),
        )
    }
    if !access::admin() {
        warnings.push(
            "Administrator rights are required for changes. Repeat doctor as administrator."
                .to_string(),
        )
    }
    let inventory = match Windows.inventory() {
        Ok(i) => Some(i),
        Err(e) => {
            warnings.push(format!("Cannot inspect netsh bridge: {e:#}"));
            None
        }
    };
    if let Some(i) = &inventory {
        if i.ports.is_empty() {
            warnings.push("Empty netsh adapter table. Eligibility unknown. Check permissions, Windows build and drivers.".into())
        }
        if !i.bridges.is_empty() && status["bridge_active"] != true {
            warnings
                .push("Windows already has a bridge. A second bridge will not be created.".into())
        }
    }
    let eligible: Vec<_> = adapters
        .iter()
        .filter(|a| {
            a.enabled
                && inventory
                    .as_ref()
                    .and_then(|i| i.ports.get(&a.guid))
                    .is_some_and(|p| p.bridgeable && !p.compatibility && !p.bridged)
        })
        .map(|a| a.index)
        .collect();
    let known = inventory.as_ref().is_some_and(|i| !i.ports.is_empty());
    if adapters.len() < 2
        || (known && eligible.len() < 2 && inventory.as_ref().is_some_and(|i| i.bridges.is_empty()))
    {
        warnings.push("At least two eligible physical Ethernet adapters are required.".into())
    }
    if adapters.len() >= 2 && adapters.iter().filter(|a| a.connected).count() < 2 {
        warnings.push("For a live test, connect the uplink to the router and a separate Ethernet port to a client.".into())
    }
    if machine {
        println!(
            "{}",
            json!({"status":status,"dhcp":details,"adapters":adapters,"bridge":inventory,"eligibility_known":known,"eligible_indices":eligible,"warnings":warnings})
        )
    } else {
        println!(
            "WinSwitch doctor   |   {} Ethernet adapters   |   {} bridge candidates",
            adapters.len(),
            if known {
                eligible.len().to_string()
            } else {
                "unknown".into()
            }
        );
        println!(
            "Controller: {}   Administrator: {}",
            status["state"].as_str().unwrap_or("unknown"),
            access::admin()
        );
        print_host(&status);
        if let Some(d) = details {
            println!(
                "Bridge MAC: {}  Uplink connected: {}",
                status["host"]["mac"], status["host"]["uplink_connected"]
            );
            println!("{}", serde_json::to_string_pretty(&d)?);
        }
        for a in &adapters {
            println!(
                "{:>4}  {:<7}  {:<10}  {}  {}",
                a.index,
                a.bus,
                a.link(),
                a.name,
                a.guid
            )
        }
        for w in warnings {
            println!("! {w}")
        }
    }
    Ok(())
}
