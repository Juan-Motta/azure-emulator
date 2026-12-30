# Native packages · v1.0 phase 1

Extract the archive for your OS and CPU. It contains one folder with the executable and the MIT license. The portal is embedded. No checkout, Rust, Python, Node.js, Docker or Azure account is needed to run local Storage.

In the extracted folder, run `./azemu start --portal` on macOS or Linux, or `.\azemu.exe start --portal` in Windows PowerShell. Open the printed portal URL (default: http://127.0.0.1:8080). Stop with Ctrl+C. Data is written to `.azemu` in the working directory. Use `--data-dir` outside the extracted folder to keep it across upgrades.

The [Bicep compiler](deployment.md) is optional for Bicep input. This phase does not install certificates, sign or notarize binaries, or publish GitHub Releases.

## Build and verify

Use the [native build prerequisites](compatibility.md#native-platform-checks-phase-7) and Python 3.11+ with the standard library. From `backend/`, **on Windows only**, set these variables in a fresh PowerShell session so the executable does not require a separate Visual C++ runtime installation:

```powershell
$env:CARGO_BUILD_TARGET = "x86_64-pc-windows-msvc"
$env:RUSTFLAGS = "-C target-feature=+crt-static"
$env:AZEMU_BIN = "$PWD\target\x86_64-pc-windows-msvc\release\azemu.exe"
```

Then run on each platform:

```sh
cargo build --release --locked --bin azemu
python -B tests/package_native.py
```

Use `python3` or `py -3` if necessary. By default the packager reads `target/release/azemu` (Windows: `azemu.exe`) and writes to `target/dist/`. Set `AZEMU_BIN` to a trusted native release build if using a custom Cargo target directory. Use `--output-dir PATH` to change the destination. The packager executes the binary and checks its version against Cargo.toml. It does not compile or cross-compile.

## Phase 1 results

All five jobs passed in [run 52653567032](https://github.com/Juan-Motta/azure-emulator/actions/runs/52653567032) at `c5393dd`. Sizes are for the executable and the native archive inside the CI artifact, not the outer Actions download.

| Platform | Archive | Inspection tools | Binary MiB | Archive MiB |
|---|---|---|---:|---:|
| macOS Apple Silicon | `azemu-0.9.0-macos-arm64.tar.gz` | lipo, otool | 12.66 | 5.06 |
| macOS Intel | `azemu-0.9.0-macos-x64.tar.gz` | lipo, otool | 14.02 | 5.37 |
| Ubuntu 24.04 x86-64 | `azemu-0.9.0-linux-x64.tar.gz` | readelf, ldd | 15.42 | 5.62 |
| Ubuntu 24.04 ARM64 | `azemu-0.9.0-linux-arm64.tar.gz` | readelf, ldd | 13.92 | 5.45 |
| Windows x64 | `azemu-0.9.0-windows-x64.zip` | llvm-readobj | 12.14 | 4.93 |

- Both macOS builds linked only libSystem and libiconv.
- Both Ubuntu builds used the architecture-specific loader, glibc, libgcc_s and libm. These are not static musl builds.
- The initial Windows build imported `VCRUNTIME140.dll`. The final build linked the Visual C++ runtime statically and passed the DLL guard. It still uses Windows system libraries.

The [workflow](../../.github/workflows/platforms.yml) runs `tests/package_native_test.py` and the packaging command on each native runner. Successful jobs retain the archives as CI artifacts for seven days. A successful build on one host does not establish support for older macOS releases, other Linux libc versions or every Windows installation.

## What the check proves

The command extracts its own archive to a temporary path containing spaces. It runs the extracted binary from outside the checkout, verifies the version, runs the signed Blob, Queue and Table REST checks and compares the served portal assets with the frontend sources. Only the test harness reads the sources. The archive is copied to the destination after the checks pass.

Standard output is a JSON report with the archive path, executable and compressed sizes in bytes, and direct library names. The checks reject non-system macOS library paths and missing Linux libraries. On Windows the DLL import list and execution cover the build host, not a clean Windows installation.

Local macOS ARM64 result: `azemu-0.9.0-macos-arm64.tar.gz`, **13,348,896 bytes** extracted executable and **5,330,612 bytes** compressed. The only direct dependencies reported were `/usr/lib/libSystem.B.dylib` and `/usr/lib/libiconv.2.dylib`. These are measurements, not size limits. The package uses the current application version, not a 1.0.0 release label.
