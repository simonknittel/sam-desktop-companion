# SAM Desktop Companion

The desktop companion of SAM: a program for Windows and Linux that connects the Star Citizen game client with SAM. It is a runtime of the [Remote Control Program](https://github.com/simonknittel/sam/blob/main/docs/remote-control-program/README.md#desktop-companion). The architecture, the decisions and the protocol are in the SAM repository.

The rules for the work in this repository are in [AGENTS.md](./AGENTS.md).

## Structure

| Location | Content |
| - | - |
| `crates/core` | The library: everything that needs no window. Its tests run on Linux and on Windows. |
| `crates/app` | The program: the windows with GPUI and GPUI Kit, the tray icon and the start with the operating system. |
| `scripts/` | The Windows build from WSL2 and the check of the dependency age. |

## Set up WSL2

1. Install the system packages of GPUI:

   ```bash
   sudo apt-get update && sudo apt-get install -y pkg-config clang cmake libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-xcb-dev libxcb1-dev libfontconfig-dev libfreetype-dev libvulkan-dev libdbus-1-dev libssl-dev libzstd-dev
   ```

2. Install `rustup`. `rust-toolchain.toml` selects the version of Rust, and `cargo` installs it at the first command.

## Set up Windows

WSL2 cannot build the Windows program, because GPUI compiles its shaders with `fxc.exe` of the Windows SDK. Install on Windows:

1. The C++ build tools of Visual Studio (the workload "Desktop development with C++"). It contains the Windows SDK with `fxc.exe`.
2. `rustup` for the target `x86_64-pc-windows-msvc`.

The local stack of SAM runs in WSL2. The Windows program reaches it on `localhost` only with the mirrored network mode of WSL2 (`networkingMode=mirrored` in `.wslconfig`).

## SAM address and settings

| Environment variable | Read at | Content |
| - | - | - |
| `SAM_DEFAULT_BASE_URL` | The build | The SAM address of the program. The build sets it. The value is not in the repository. |
| `SAM_BASE_URL` | The start | Replaces the SAM address, for example `http://localhost:3000` for the local stack. |

Without both variables, the program does not start. The address is an origin with `https` (for example `https://sam.example.com`), or with `http` for a loopback host.

## Command line of the program

| Argument | Content |
| - | - |
| `--autostart` | The start with the operating system: the program opens no window and stays in the tray. A Linux desktop without a tray (a host of the StatusNotifierItem protocol) shows the window after 5 seconds. |
| `--sam-base-url <address>` | Replaces `SAM_BASE_URL`. The entry in the autostart has it for an address that is not the address of the build, because the run key of Windows cannot set an environment variable. |

## Run in the background

- Closing the window keeps the program in the tray. The menu of the tray icon opens the window, starts or stops the runtime, and quits the program. A click on the icon opens the window.
- Without a tray (on Linux: no session bus, or no host of the StatusNotifierItem protocol, for example GNOME without an extension), closing the window quits the program.
- The option "Mit dem System starten" writes a value in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` on Windows, and the file `sam-desktop-companion.desktop` in `~/.config/autostart` on Linux. A SAM address that is not the address of the build has its own entry. The program writes the entry again at each start while the option is on, because a portable program can move.

## Fonts

The program contains Roboto Mono (`crates/app/assets/fonts/`) from [googlefonts/RobotoMono](https://github.com/googlefonts/RobotoMono). Its license is the SIL Open Font License 1.1 (`crates/app/assets/fonts/OFL.txt`).

Each SAM address has its own settings folder and its own entry in the credential store of the operating system, thus the local stack and production never share data. The settings folder is `sam-desktop-companion/<scheme>_<host>_<port>` in `%LOCALAPPDATA%` on Windows and in `~/.config` on Linux. It contains the settings, the files of the local access layer, the lock of the single copy and the diagnostics log of the last 7 days.

## Commands

Run the commands in the root of the repository.

- `cargo run --package sam-desktop-companion`: starts the Linux program. In WSL2, the window opens through WSLg.
- `scripts/run-on-windows.sh [--release]`: copies the working tree to a folder on the Windows drive, builds the Windows program there and starts it. Set `SAM_BASE_URL` to connect to a different SAM, for example `SAM_BASE_URL=http://localhost:3000` for the local stack.
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`: the checks before a commit.
- `python3 -I scripts/check-dependency-age.py Cargo.lock [--base <old Cargo.lock>]`: lists the dependency versions that are younger than 7 days.

## Continuous integration

- The Linux job runs on each pull request: the format, Clippy, the tests and the age of the new dependency versions.
- The Windows job runs on `main` and on a manual start. It keeps the Windows program as the artifact `sam-desktop-companion-windows` for 7 days.
- Renovate runs in this repository like in SAM. It needs the secret `RENOVATE_TOKEN`.
