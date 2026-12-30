# Contributing

The rules for the work in this repository are in [AGENTS.md](./AGENTS.md).

## Set up WSL2

1. Install the system packages of GPUI:

   ```bash
   sudo apt-get update && sudo apt-get install -y build-essential pkg-config libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libx11-xcb-dev libxcb1-dev libfontconfig-dev libfreetype-dev libvulkan-dev libdbus-1-dev
   ```

2. Install `rustup`. `rust-toolchain.toml` selects the version of Rust, and `cargo` installs it at the first command.

## Set up Windows

WSL2 cannot build the Windows program, because GPUI compiles its shaders with `fxc.exe` of the Windows SDK. Install on Windows:

1. The C++ build tools of Visual Studio (the workload "Desktop development with C++"). It contains the Windows SDK with `fxc.exe`.
2. `rustup` for the target `x86_64-pc-windows-msvc`.

A release build needs the exact versions of `windows-toolchain.json`: see [Reproducible builds](./docs/reproducible-builds.md).

The local stack of SAM runs in WSL2. The Windows program reaches it on `localhost` only with the mirrored network mode of WSL2 (`networkingMode=mirrored` in `.wslconfig`).

## Commands

Run the commands in the root of the repository.

- `cargo run --package sam-desktop-companion`: starts the Linux program. In WSL2, the window opens through WSLg. With the mirrored network mode, the gRPC connector reaches the game on Windows at `127.0.0.1`. The times of the files on the Windows drive are correct in WSL2, thus the program finds the environment of the running game. WSLg has no desktop portal and no credential store: the folder dialog does not open, and the program keeps the sign-in only in memory. For a test, quit the program and set `installation_folder` in `settings.json` of the settings folder (for example `/mnt/f/…/StarCitizen`) instead of the dialog.
- `scripts/run-on-windows.sh [--release]`: copies the working tree to a folder on the Windows drive, builds the Windows program there and starts it. Set `SAM_BASE_URL`, `SAM_AUTH_URL` and `SAM_API_URL` to connect to a different SAM, for example to the local stack (see [Configuration](./docs/configuration.md#sam-address-and-settings)).
- `scripts/build-release.ps1` (on Windows): the reproducible release build of the Windows program. See [Reproducible builds](./docs/reproducible-builds.md).
- `scripts/build-release-linux.sh [--jobs <number>]`: the reproducible release build of the Linux program and of its AppImage, in a container. It needs Docker. See [Reproducible builds](./docs/reproducible-builds.md#linux).
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings` and `cargo test`: the checks before a commit. The Clippy run for the target `x86_64-pc-windows-gnu` is the only check of the Windows code in WSL2. It needs the system package `gcc-mingw-w64-x86-64` and `rustup target add x86_64-pc-windows-gnu`.
- `python3 -I scripts/check-dependency-age.py Cargo.lock [--base <old Cargo.lock>]`: lists the dependency versions that are younger than 7 days.
- `scripts/update-third-party-licenses.sh [--check]`: makes the notices of the third-party licenses again. Run it after each change of `Cargo.lock`. See [Third-party licenses](#third-party-licenses).
- `SAM_GAME_TELEMETRY_PASSPHRASE=<passphrase> cargo test --package companion-core reads_the_frames_of_the_running_game -- --ignored`: reads one frame of the gRPC connector from the running game on the port 2942, also from WSL2, and tells no value of the game. The passphrase is "Game Telemetry Passphrase" of the settings of the game.

## Share the build folder between worktrees

Parallel worktrees can share the compiled dependencies with one `CARGO_TARGET_DIR`. But Cargo gives `companion-core` the same file names in each worktree, thus the worktrees overwrite the builds of each other, and a check can pass with the code of a different worktree. Give each worktree its own number of codegen units in each `cargo` command, for example 251, 252 and 253:

```bash
CARGO_TARGET_DIR=<shared folder> cargo test --config profile.dev.package.companion-core.codegen-units=251
```

The number only makes the file names different. The dependencies stay shared.

## Third-party licenses

`scripts/update-third-party-licenses.sh` makes `THIRD-PARTY-LICENSES.html` with cargo-about (`about.toml` and `about.hbs`). For the content of the file, see [Assets](./docs/architecture.md#assets). The build uses the file of the repository and does not need cargo-about. Do not change the file by hand.

1. Install cargo-about with the version of `CARGO_ABOUT_VERSION` in `scripts/update-third-party-licenses.sh`. Without this version, the script stops and prints the install command.
2. After each change of `Cargo.lock`, `about.toml` or `about.hbs`, run `scripts/update-third-party-licenses.sh`, and commit `THIRD-PARTY-LICENSES.html`. `--check` does not change the file and stops when the file is not current. The Linux job of the continuous integration does this check.

The script stops in these cases:

- A dependency has a license that is not in `accepted` of `about.toml`. Make sure that the AGPL-3.0 of the program agrees with the license. Then add it to `accepted`, or select a different dependency.
- cargo-about writes a warning, for example when a license file of a clarification in `about.toml` changed. Read the new license text, and change the SHA-256 in `about.toml`.

The file contains only the dependencies of the program, not the build and test dependencies. cargo-about evaluates the Windows target and the Linux target together. Thus the file also names some dependencies that neither program contains (see `about.toml`).

## Continuous integration

- The workflow `Continuous integration` has a Linux job and a Windows job. Both run on each pull request, on `main` and on a manual start.
  - The Linux job checks the format, Clippy (also for the Windows target `x86_64-pc-windows-gnu`), the tests and the notices of the third-party licenses. On a pull request, it also checks the age of the new dependency versions.
  - The Windows job runs the tests and builds the Windows program with `scripts/build-release.ps1`. It keeps the program and its build manifest as the artifact `sam-desktop-companion-windows` for 7 days. The summary of the job shows the SHA-256. The build uses the secrets with the addresses of SAM (see [Settings of the repository](./docs/releasing.md#settings-of-the-repository)). A pull request from a fork gets no secrets: then the build uses addresses of `example.com`, and the job keeps no artifact.
- The workflow `Sync the shared definitions` runs every day and on a manual start. When the latest release of SAM has different shared definitions or shared test data, it pushes them to the branch `sync-shared-definitions`, and opens or updates a pull request. The checks of this pull request wait for an approval: select "Approve workflows to run" in the pull request, also after each update of the branch.
- The workflow `Reproducibility` runs only on a manual start. It builds the Windows program twice and the AppImage twice, and stops when the two program files or the two AppImages are different. The workflow `Release` uses the same builds: both call `build-twice.yml`.
- The workflow `Release` runs only on a manual start on `main`. It builds, compares and signs a release, and makes a draft release. See [Releasing](./docs/releasing.md).
