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


### Verify
```powershell
cargo fmt --all -- --check
cargo clippy --locked --profile nodebug --all-targets --all-features -- -D warnings
cargo test --locked --profile nodebug --all-features
python scripts/test_benchmark.py
cargo xtask check-clean
```
