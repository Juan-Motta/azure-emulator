# Native packages and releases · v1.0

## Get the package

The portable executable includes the portal. No Python, Rust, Node.js, Docker or Azure account is required to run it.

- **Before a public release:** open [Native platform checks](https://github.com/Juan-Motta/azure-emulator/actions/workflows/platforms.yml), select a successful trusted `main` run and download **release-bundle** from Artifacts. Extract the outer ZIP first. You should see `SHA256SUMS` and five archives. CI artifacts expire after seven days. If unavailable, [build from source](../README.md#first-run).
- **For a published version:** download `SHA256SUMS` and the matching archive from the [same release](https://github.com/Juan-Motta/azure-emulator/releases).

| Computer | Archive ends in |
|---|---|
| Mac with Apple Silicon / Intel | `macos-arm64.tar.gz` / `macos-x64.tar.gz` |
| Linux ARM64 / x86-64 | `linux-arm64.tar.gz` / `linux-x64.tar.gz` |
| Windows x64 | `windows-x64.zip` |

**Linux:** the x64 and ARM64 binaries are dynamically linked against glibc, libgcc_s and libm. We build and test on Ubuntu 24.04. Other glibc versions are not guaranteed to work. For Alpine (musl) or a missing loader or library, use [Docker Compose](#docker-and-compose) instead. The container supplies its own runtime.

[Verify the SHA-256 checksum](#verify-a-download), then extract the **native archive** and open the folder containing `azemu` or `azemu.exe` and `LICENSE`. Alternatively, [install for your user](#install-azemu) directly from the bundle. The installer verifies the selected archive itself.

## First run

No configuration file is required. Run from the extracted directory. On PowerShell replace `./azemu` with `.\azemu.exe`; after installation use the executable path printed by the installer.

| Goal | Command | What to expect |
|---|---|---|
| Try without saving | `./azemu start --portal --ephemeral` | Free ports and temporary storage. Ctrl+C discards changes. |
| Keep a workspace | `./azemu start --portal --data-dir "$HOME/azemu-data"` | Reuse this folder across restarts and upgrades. |
| Use a different portal port | `./azemu start --portal --portal-port 8090 --data-dir "$HOME/azemu-data"` | Storage ports stay unchanged. |

Open the **fourth URL** as printed, using `127.0.0.1` rather than `localhost`. Persistent defaults are Blob **10000**, Queue **10001**, Table **10002** and portal **8080**. Without `--data-dir`, persistent data goes in `.azemu` under the current working directory. Without `--portal`, only Blob starts by default.

**Check persistence:** create a container in a persistent workspace, stop with Ctrl+C and repeat the same command. The container should still be listed. Use **Connections** in the portal for the current development connection string.

**Address already in use?** Stop the previous instance or set the conflicting listener's port to `0` with `--port` (Blob), `--queue-port`, `--table-port` or `--portal-port`. Use the newly printed URLs. Do not combine `--ephemeral` with `--data-dir`.

The [Bicep compiler](deployment.md) is optional for Bicep input. Packages do not install certificates. Binaries are not signed or notarized.

## Install azemu

Use [install.py](../install.py) with Python **3.11+** (standard library only). No administrator privileges or PATH edits are needed. See [platform requirements](#get-the-package) for the native runtime. Use the portable archive above if you prefer not to install Python.

**Use trusted packages only.** After checking SHA-256, the installer runs the staged executable with `--version` before installing or replacing it. If it cannot start, exits unsuccessfully, takes longer than 10 seconds or reports a different version, the installer leaves the existing executable in place. This checks compatibility, not publisher identity.

From the directory containing `install.py`, point the installer to the [extracted bundle](#get-the-package). Replace the example path with the directory containing `SHA256SUMS`, not the ZIP file or the extracted executable.

| Platform | Install offline | Verify |
|---|---|---|
| macOS / Linux | `python3 install.py --from-dir /path/to/release-bundle` | `"$HOME/.local/bin/azemu" --version` |
| Windows PowerShell | `py -3 install.py --from-dir C:\path\to\release-bundle` | `& "$HOME\.local\bin\azemu.exe" --version` |

**Once a release is published**, download the [standalone installer](https://github.com/Juan-Motta/azure-emulator/blob/main/backend/install.py), review it and run `python3 install.py` or `py -3 install.py` from its directory. The default is the latest stable release. Use `--version 1.0.0-rc.1` for a specific published version instead. The installer selects the platform from the checksum manifest and downloads only the matching archive at that version. It verifies SHA-256 before unpacking the executable.

- **Start:** copy the printed command into your terminal (PowerShell on Windows). It uses the full path and temporary storage. The installer never starts the server or edits PATH. For persistent data see [First run](#first-run).
- **Customize:** use `--bin-dir PATH` for a writable directory. Use a local filesystem supporting hard links for the first installation.
- **Update:** stop azemu and repeat the install command with `--force`. This replaces only the executable after verification. Without it, existing installations are preserved.
- **Uninstall:** remove only `azemu` or `azemu.exe` from the bin directory. The installer never manages your project data or shell profile.

## Docker and Compose

Run Blob, Queue, Table and the embedded portal with Docker Engine (Linux containers), BuildKit and Compose v2 or later. There is no published image to pull. Build from the same **Linux archive** used by the native installer, even on a Mac or Windows host.

1. From a trusted build **including `start --docker`**, download the [release bundle](#get-the-package) and [verify the archive](#verify-a-download). Older packages without this flag will not work. Use `linux-x64` for AMD64 or `linux-arm64` for ARM64. On Linux you can also [build the package locally](#build-and-verify).
2. From `backend/`, put the matching `azemu-<version>-linux-<arch>.tar.gz` in `target/dist/` without unpacking it. Keep only one version for that architecture. The first build needs access to the public Distroless base image.
3. Run the following commands and open **http://127.0.0.1:8080**. Use the exact address, not `localhost`, because the portal validates Host and Origin.

```sh
docker compose up -d --build
docker compose logs azemu
```

Use the normal host Storage connection strings (Blob 10000, Queue 10001, Table 10002). Run `docker compose down` to stop. The named volume keeps SQLite data across container recreation. To update, replace the archive and repeat the build command. Do not share a data volume between running instances.

### Plain Docker

From the same directory, with Compose stopped:

```sh
docker build -f Dockerfile -t azemu:local target/dist
docker run --rm --name azemu --read-only --cap-drop ALL --security-opt no-new-privileges \
  -p 127.0.0.1:8080:8080 -p 127.0.0.1:10000-10002:10000-10002 \
  -v azemu-data:/data azemu:local
```

This example uses a separate volume. The [Dockerfile](../Dockerfile) copies only the executable and license into a [Distroless C/C++ runtime](https://github.com/GoogleContainerTools/distroless). It runs as UID 65532 with no compiler, shell or package manager. Use `docker run --rm azemu:local --version` to inspect the binary and `docker image ls azemu:local` for image size.

**Local development only.** The image passes `start --docker` so Storage and the portal listen on all IPv4 interfaces inside the container. Native launches still default to loopback. Keep [published ports on 127.0.0.1](https://docs.docker.com/engine/network/port-publishing/) with identical host and container ports. Do not use host networking, expose these ports to a LAN or attach untrusted containers to the same network. Other services retain their loopback bindings.

The Linux CI jobs run `python -B tests/docker_test.py` after packaging. The check builds the image, checks the portal configuration and signed Storage requests, recreates the container and reads back a blob. It requires the four default ports and uses a disposable Compose project and volume.

## Verify a download

Use the archive and `SHA256SUMS` from the **same** release or CI bundle. Before extracting, compare the complete hash with the line for the exact filename. Replace the example version with the downloaded version:

- Linux: `sha256sum azemu-1.0.0-linux-x64.tar.gz`
- macOS: `shasum -a 256 azemu-1.0.0-macos-arm64.tar.gz`
- PowerShell: `Get-FileHash .\azemu-1.0.0-windows-x64.zip -Algorithm SHA256`

Ignore letter case, not missing digits. Do not run the binary if the hash differs. Checksums detect corruption; they do not authenticate the publisher.

## Release automation

1. Set `[package].version` in `backend/Cargo.toml`, update `backend/Cargo.lock` with Cargo and commit both. Use SemVer without build metadata. The workflow never bumps versions.
2. Inspect the **Native platform checks** run on `main` or use **Run workflow**. Both are dry runs. The `release-bundle` artifact contains the five tested archives and a sorted `SHA256SUMS` for seven days. Extract the artifact and run `sha256sum --check --strict SHA256SUMS` on Linux.
3. To publish, push a **new** tag matching the reviewed commit's version exactly, prefixed with `v`. For example, `v1.0.0-rc.1` creates a prerelease excluded from Latest; `v1.0.0` creates a stable release. Restrict creation and modification of `v*` tags to trusted maintainers.

A mismatched tag stops before compilation. The tag run rebuilds and tests all five targets, rejects missing, empty, duplicate or unexpected archives, then verifies the checksums. Only the publish job can write repository contents. It checks the hashes again and checks the tag against the tested commit before creating the release with generated notes. Manual runs, tag updates and deletions do not publish. If publication fails, inspect existing drafts and assets before retrying; the workflow does not replace releases.

From `backend/`, run `python -B tests/release_test.py` offline. To rehearse with real artifacts, extract each native CI artifact into a separate subdirectory of `artifacts/` and run `python -B tests/release.py --artifacts artifacts --output-dir bundle`. The destination must not exist. Add `--tag vX.Y.Z` to check a proposed tag without creating it.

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

## Phase 6 results

[Integrated validation of 1.0.0](v1.0.md) passed on all five native targets, including Docker on both Linux architectures. The full SDK and resource suites ran on macOS ARM64. Publication was skipped.

## Phase 5 results

The [first-run checks](https://github.com/Juan-Motta/azure-emulator/actions/runs/52675471894) at `84f6ccc` passed on macOS and Linux (ARM64 and x64) and Windows x64. The installer tests covered missing bundle guidance, shell quoting, the printed start command and unchanged success output on stdout. Each runner installed its native package and ran `--version`.

A separate macOS ARM64 check ran the suggested command, opened the portal configuration endpoint, read `documents/hello.txt` from the sample fixtures and confirmed that a persistent container survived a restart. The matrix also passed both Linux Docker checks and bundle checksum verification. Publication was skipped.

## Phase 4 results

The [Docker and native checks](https://github.com/Juan-Motta/azure-emulator/actions/runs/52673472603) at `cf6ca35` passed on both Linux architectures. Each job built from its native archive, checked the portal configuration, made signed Blob, Queue and Table requests, stopped the container with exit code 0 and read the original blob after recreating the container with the same volume.

| Linux target | Image size reported by Compose | First stop |
|---|---:|---:|
| AMD64 | 43.9 MB | 0.33 s |
| ARM64 | 52.9 MB | 0.25 s |

These are observed local image sizes, not compressed registry transfers. No images or releases were published.

The [first run](https://github.com/Juan-Motta/azure-emulator/actions/runs/52672305879) recovered the blob but took about 10 seconds to stop. A separate ARM64 check reproduced exit 137. Signal handling was enabled only for ephemeral servers; Docker's persistent PID 1 now handles SIGINT and SIGTERM too. The regression test checks the exit code before recreation because data recovery alone cannot prove a clean stop.

## Phase 3 results

The [native installer run](https://github.com/Juan-Motta/azure-emulator/actions/runs/52669937637) at `2881562` passed on macOS ARM64 and Intel, Ubuntu 24.04 ARM64 and x64, and Windows x64. On each runner, `tests/install_test.py` installed the freshly built archive into a temporary directory containing spaces and ran the installed executable with `--version`. It also verified that an existing file survived both an unrequested overwrite and a corrupt update.

The successful update used simulated HTTP responses with the native archive. The bundle passed SHA-256 verification. GitHub skipped publication, so downloading from a live release remains untested.

## Phase 2 results

The [main dry run](https://github.com/Juan-Motta/azure-emulator/actions/runs/52668128393) at `f0b68ae` passed the version checks, all five native jobs (macOS and Linux on ARM64 and x64, Windows x64) and bundle verification. The downloaded `release-bundle` contained the five `0.9.0` archives and `SHA256SUMS`. All five hashes also passed an independent `shasum -a 256 -c SHA256SUMS` check on macOS.

GitHub skipped `publish` as expected. This validates release preparation, not live publication. No tag or GitHub Release was created.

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
