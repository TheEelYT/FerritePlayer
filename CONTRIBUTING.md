# Contributing to FerritePlayer

Work on `dev`. Run automated checks, update [TESTING.md](TESTING.md), and include limitations with the change so the owner can verify it. `main` is reserved for verified changes. `release/X.Y.Z` records released versions. Remote pushes, changes to `main`, and releases follow the owner's authorization.

## Toolchain

| Target | Build setup |
| --- | --- |
| Windows | Stable Rust's MSVC toolchain and Visual Studio with **Desktop development with C++** |
| Linux | Stable Rust and a C toolchain. On Ubuntu install `pkg-config libasound2-dev libssl-dev` for the default workspace. |
| macOS | Stable Rust and Xcode Command Line Tools. The CLI's Core Audio backend targets macOS 14.2 and later. |

All targets need CMake on PATH for the optional core `opus` feature and the `ferrite-songbird/driver` feature. With Visual Studio Community 2026, use its Developer PowerShell or add its bundled CMake for the current shell.

```powershell
$vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$cmake = & $vswhere -latest -products '*' -find '**\cmake.exe' | Select-Object -First 1
if ($cmake) { $env:Path = (Split-Path $cmake) + ';' + $env:Path }
cmake --version
```

`device` is a default CLI feature and can be disabled for headless use. `http` uses the platform TLS backend. `opus` builds the bundled libopus implementation for Ogg Opus input and raw Opus output. The `webm` feature adds WebM/Matroska Opus and enables `opus`. The independent `aac` feature adds MP4/M4A AAC-LC playback. See [dependency details](docs/dependencies.md) for the rationale and notices.

## Verify a change

```text
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked
cargo test --workspace --all-features --locked
cargo test -p ferrite-player --no-default-features --locked
cargo test -p ferrite-player --no-default-features --features opus --locked
cargo test -p ferrite-player --no-default-features --features webm --locked
cargo test -p ferrite-player --no-default-features --features aac --locked
cargo test -p ferrite-songbird --no-default-features --features driver --locked
cargo test -p ferrite-songbird --no-default-features --features passthrough --locked
cargo check --workspace --no-default-features --locked
cargo build --workspace --release --locked
cargo doc --workspace --all-features --no-deps --locked
cargo deny --all-features --locked check licenses
```

Tests use generated WAV, FLAC, and MP3 audio and a local HTTP server. Include focused coverage for regressions and use generated or redistributable audio. Keep dependency metadata, upstream notices, and the license allowlist current when changing the graph. See [TESTING.md](TESTING.md) for manual verification.
