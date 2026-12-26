use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Parser, Subcommand};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const EXE: &str = "WinSwitch.exe";
const ARTIFACT: &str = "WinSwitch_windows_amd64.exe";

#[derive(Parser)]
struct Tool {
    #[command(subcommand)]
    action: Action,
}
#[derive(Subcommand)]
enum Action {
    Setup {
        #[arg(long)]
        app_only: bool,
        #[arg(long)]
        nodebug: bool,
    },
    Build(Target),
    Bundle(Target),
    CliHelp {
        args: Vec<String>,
    },
    Dev {
        args: Vec<String>,
    },
    Install,
    Uninstall {
        #[arg(long)]
        dry_run: bool,
    },
    CheckClean,
    CheckTag {
        tag: String,
    },
}
#[derive(Args)]
struct Target {
    #[arg(long, default_value = "windows-amd64")]
    select: String,
    #[arg(long)]
    all: bool,
    #[arg(long)]
    target: Option<String>,
}
fn checked(cmd: &mut Command) -> Result<()> {
    let status = cmd.status()?;
    ensure!(status.success(), "{cmd:?} returned {status}");
    Ok(())
}
fn cargo() -> Command {
    Command::new(env!("CARGO"))
}
fn build(target: &Target) -> Result<PathBuf> {
    ensure!(
        matches!(
            target.select.as_str(),
            "windows" | "windows-amd64" | "amd64"
        ),
        "Expected windows-amd64"
    );
    let triple = target.target.as_deref().unwrap_or("x86_64-pc-windows-msvc");
    ensure!(
        triple == "x86_64-pc-windows-msvc",
        "Unsupported build target: {triple}"
    );
    let mut cmd = cargo();
    cmd.args(["build", "--locked", "--bin", "WinSwitch", "--release"]);
    let mut folder = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target"));
    if target.target.is_some() || !cfg!(all(target_arch = "x86_64", target_env = "msvc")) {
        cmd.args(["--target", triple]);
        folder.push(triple);
    }
    checked(&mut cmd)?;
    fs::create_dir_all("dist")?;
    let output = Path::new("dist").join(ARTIFACT);
    fs::copy(folder.join("release").join(EXE), &output)?;
    fs::copy(&output, Path::new("dist").join(EXE))?;
    println!("{}", output.display());
    Ok(output)
}
fn digest(path: &Path) -> Result<String> {
    use std::fmt::Write;
    let mut result = String::with_capacity(64);
    for byte in Sha256::digest(fs::read(path)?) {
        write!(&mut result, "{byte:02x}")?;
    }
    Ok(result)
}
fn verify(path: &Path) -> Result<()> {
    let data = fs::read(path)?;
    ensure!(
        data.starts_with(b"MZ") && data.len() >= 64,
        "Invalid DOS header"
    );
    let pe = u32::from_le_bytes(data[60..64].try_into()?) as usize;
    ensure!(
        data.get(pe..pe + 6) == Some(b"PE\0\0\x64\x86"),
        "Expected an AMD64 PE file"
    );
    let version = Command::new(path).arg("--version").output()?;
    ensure!(
        version.status.success()
            && String::from_utf8(version.stdout)?.trim()
                == format!("WinSwitch {}", winswitch::VERSION),
        "Incorrect version"
    );
    let hash = digest(path)?;
    let dir = path.parent().unwrap();
    fs::write(
        dir.join("checksums.json"),
        serde_json::to_string_pretty(&serde_json::json!({(ARTIFACT):hash,(EXE):hash}))? + "\n",
    )?;
    fs::write(
        dir.join("SHA256SUMS"),
        format!("{hash}  {ARTIFACT}\n{hash}  {EXE}\n"),
    )?;
    println!("Verified {ARTIFACT}  {hash}");
    Ok(())
}

fn install(src: Option<&Path>, dry_run: bool) -> Result<()> {
    let dir = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()).join(".cargo")
        })
        .join("bin");
    let dest = dir.join(EXE);
    let record = dir.join(".WinSwitch-local.sha256");
    if dest.exists() {
        ensure!(
            fs::read_to_string(&record).ok().as_deref() == Some(&digest(&dest)?),
            "Unrecognized copy at {}",
            dest.display()
        )
    }
    if let Some(path) = src {
        fs::create_dir_all(&dir)?;
        fs::copy(path, &dest)?;
        fs::write(record, digest(&dest)?)?;
        println!("Installed {}", dest.display());
    } else if dest.exists() {
        println!("Remove {}", dest.display());
        if !dry_run {
            fs::remove_file(dest)?;
            fs::remove_file(record)?;
        }
    } else {
        println!("No local installation.")
    }
    Ok(())
}
fn main() -> Result<()> {
    std::env::set_current_dir(env!("CARGO_MANIFEST_DIR"))?;
    match Tool::parse().action {
        Action::Setup { .. } => {
            checked(Command::new("rustc").arg("--version"))?;
            checked(cargo().args([
                "check",
                "--profile",
                "nodebug",
                "--locked",
                "--bin",
                "WinSwitch",
            ]))?
        }
        Action::Build(t) => {
            build(&t)?;
        }
        Action::Bundle(t) => verify(&build(&t)?)?,
        Action::Install => install(
            Some(&build(&Target {
                select: "windows".into(),
                all: false,
                target: None,
            })?),
            false,
        )?,
        Action::Uninstall { dry_run } => install(None, dry_run)?,
        Action::CliHelp { args } => checked(
            cargo()
                .args([
                    "run",
                    "--locked",
                    "--profile",
                    "nodebug",
                    "--bin",
                    "WinSwitch",
                    "--",
                ])
                .args(args)
                .arg("--help"),
        )?,
        Action::Dev { args } => {
            checked(cargo().args([
                "build",
                "--locked",
                "--profile",
                "nodebug",
                "--bin",
                "WinSwitch",
            ]))?;
            let path = Path::new("target/nodebug").join(EXE);
            install(Some(&path), false)?;
            checked(Command::new(path).args(args))?
        }
        Action::CheckClean => {
            let out = Command::new("git")
                .args(["status", "--porcelain", "--untracked-files=all"])
                .output()
                .context("Run in a Git checkout")?;
            if !out.status.success() || !out.stdout.is_empty() {
                bail!(
                    "Checkout has changes:\n{}",
                    String::from_utf8_lossy(&out.stdout)
                )
            }
        }
        Action::CheckTag { tag } => ensure!(
            tag == format!("v{}", winswitch::VERSION),
            "Tag does not match Cargo.toml"
        ),
    }
    Ok(())
}
