# Build WinSwitch on Windows

Use Rustup, Task v3, Visual Studio Build Tools with **Desktop development
with C++** and a Windows SDK. Rust 1.98.1, rustfmt and Clippy are pinned.
The build targets x86_64-pc-windows-msvc and links the static MSVC runtime.
Python 3.11 or later is used only for maintainer and measurement scripts.

```powershell
rustup toolchain install
task setup -- --app-only --nodebug
task help -- list
task build:win-amd64
task test
task bundle
```

`task build`, `task build:win`, `task build:all` and their aliases currently
have one target. The build, dev and install tasks refresh workspace entries
in the lockfile offline. Check any diff. If a custom target directory is
configured, clear it for these tasks. The scripts use the repository's
`target/` and `dist/` folders.

`task dev -- list --json` installs a local development copy under
`$CARGO_HOME/bin` (defaults to `$HOME/.cargo/bin`) and runs the command.
`task install` installs the release build there. Neither installs a Windows
service. Preview removal with `task uninstall -- --dry-run` and then use
`task uninstall`. A mismatched or unrecorded file is left alone.

### Verify

```powershell
cargo fmt --all -- --check
cargo clippy --locked --profile nodebug --all-targets --all-features -- -D warnings
cargo test --locked --profile nodebug --all-features
python scripts/test_benchmark.py
cargo xtask check-clean
```

Run on a normal Windows host. A restricted sandbox can deny named-pipe
and ICMP loopback tests. The clean-check requires a committed checkout.
CI never creates a bridge. Run the separate hardware procedure before
claiming a throughput or latency result.

### Packaging and release

`task bundle` checks the PE architecture and version and generates SHA-256
manifests. Verify the distributed file with `Get-FileHash`. Run
`task release -- 0.1.1` for local checks on a clean checkout. Only a
deliberate `--publish` requests a version commit, annotated tag and atomic
push. A new matching tag triggers the release workflow. Manual workflow
dispatch validates and bundles without publication. Review licensing,
notices and hardware results before distribution.
