# Reproducible builds

The Windows program `sam-desktop-companion.exe` and the Linux program `sam-desktop-companion-x86_64.AppImage` are reproducible: a build of the same commit with the same inputs gives the same file, byte for byte. Thus you can make sure that a published program comes from the code of this repository.

The workflow [Reproducibility](../.github/workflows/reproducibility.yml) builds each program twice in different environments and stops when the two files are different.

The published programs use the Cargo profile `dist` of `Cargo.toml`: the profile `release` without the symbols in the program file. The continuous integration uses `release`. To compare your build with a published program, build with the profile of its build manifest (`profile`).

## Windows

The continuous integration builds the Windows program with `scripts/build-release.ps1`.

### Inputs

| Input | Source |
| - | - |
| The code | The commit |
| The SAM address of the program | The environment variable `SAM_DEFAULT_BASE_URL` (see [Configuration](./configuration.md#sam-address-and-settings)) |
| The Cargo profile | The parameter `-CargoProfile`: `release` (the default) or `dist` |
| Rust | `rust-toolchain.toml` |
| The MSVC toolset: `link.exe`, and `cl.exe` for the C code of `ring` | `msvc_toolset` (the folder), `msvc_linker_file_version` and `msvc_c_compiler_file_version` in `windows-toolchain.json` |
| The Windows SDK: the libraries, `rc.exe` for the icon resource and `fxc.exe` for the shaders of GPUI | `windows_sdk` (the folder) and `windows_sdk_file_version` (the file version of its tools) in `windows-toolchain.json` |

These do not change the program file: the folder of the repository, the user name, `CARGO_HOME`, `RUSTUP_HOME`, the time, `core.autocrlf` of Git, the PowerShell version (Windows PowerShell 5.1 or PowerShell 7), and the Visual Studio version (only the versions of the toolset and of the SDK are important).

### Prepare Windows

You need Windows on a computer with an x64 processor.

1. Install Git and [rustup](https://rustup.rs). The build installs the Rust version of `rust-toolchain.toml`.
2. Install the MSVC toolset 14.44 with the Visual Studio Build Tools 2026 (`vs_BuildTools.exe` from [visualstudio.microsoft.com](https://visualstudio.microsoft.com/downloads/)):

   ```powershell
   .\vs_BuildTools.exe --passive --wait --add Microsoft.VisualStudio.Component.VC.14.44.17.14.x86.x64
   ```

3. Install the Windows SDK 10.0.26100.9457 with its installer from the [Windows SDK downloads](https://learn.microsoft.com/windows/apps/windows-sdk/downloads) ("Windows SDK for Windows 11 (10.0.26100.9457)"). The build needs only the feature for desktop C++ apps on x64:

   ```powershell
   .\winsdksetup.exe /features OptionId.DesktopCPPx64 /quiet /norestart
   ```

   All builds of the SDK 10.0.26100 use the same folder (`10.0.26100.0`). Thus a different build of this SDK, for example from the Visual Studio Installer, replaces the files of the pinned build.

The build script finds the tools itself. You do not need a developer prompt of Visual Studio.

### Build

```powershell
git clone https://github.com/simonknittel/sam-desktop-companion.git
cd sam-desktop-companion
git checkout <tag or commit>
$env:SAM_DEFAULT_BASE_URL = "https://sam.example.com"
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\build-release.ps1 -CargoProfile dist
```

The script stops with a message when a condition is not correct:

- `SAM_DEFAULT_BASE_URL` is not set.
- The working tree has changes or files that are not in Git.
- A Cargo configuration file is outside of the repository, for example `%USERPROFILE%\.cargo\config.toml`. Move it to a different folder, or set `CARGO_HOME` to an empty folder.
- A version of `windows-toolchain.json` or `rust-toolchain.toml` is not installed.

The script ignores the environment variables that change the build, for example `RUSTFLAGS` and `CARGO_PROFILE_*`.

The script writes these files into `target\x86_64-pc-windows-msvc\<profile>`, for example `target\x86_64-pc-windows-msvc\dist`:

| File | Content |
| - | - |
| `sam-desktop-companion.exe` | The program |
| `sam-desktop-companion.exe.sha256` | The SHA-256 of the program, in the format of `sha256sum` |
| `sam-desktop-companion-windows-build.json` | The build manifest: the SHA-256, the commit, the profile, the versions of the tools, and the SHA-256 of the value of `SAM_DEFAULT_BASE_URL` |

Only the program is reproducible. The other files in `target` (for example the PDB file of the profile `release`) contain the paths of your computer.

### Compare your build with a published program

1. Compare `sha256` of your build manifest with `sha256` of the published build manifest. Or calculate the SHA-256 of the published program:

   ```powershell
   (Get-FileHash -Algorithm SHA256 sam-desktop-companion.exe).Hash.ToLower()
   ```

2. When the values are different, compare the other fields of the two build manifests. A different value in a field shows the cause.

`sam_default_base_url_sha256` is the SHA-256 of the UTF-8 bytes of the value, without a line end. Thus you can do a check of a SAM address without a build:

```powershell
$bytes = [System.Text.Encoding]::UTF8.GetBytes("https://sam.example.com")
-join ([System.Security.Cryptography.SHA256]::Create().ComputeHash($bytes) | ForEach-Object { $_.ToString("x2") })
```

### Limits

- Only the Windows program for x64 processors is reproducible.
- A different MSVC toolset, Windows SDK or Rust version gives a different program file. The Visual Studio Installer installs only the newest build of a component. When Microsoft updates the toolset 14.44, use the bootstrapper of the Visual Studio version in the build manifest (`visual_studio`) from the release history of Visual Studio.

### Change the pinned versions

The runners of GitHub Actions get new tool versions. Then the build script stops with the found version. Write the new versions into `windows-toolchain.json` and into the steps of [Prepare Windows](#prepare-windows), and start the workflow [Reproducibility](../.github/workflows/reproducibility.yml).

## Linux

`scripts/build-release-linux.sh` builds the Linux program and its AppImage in a container. The container image has fixed versions of all tools, thus the build does not use the tools of your computer.

The AppImage contains only the program, the desktop file and the icon. The program uses the system libraries of the computer that starts it (see the [README](../README.md#linux)).

### Inputs

| Input | Source |
| - | - |
| The code | The commit. The script copies only the files of the commit into the container (`git archive`). |
| The SAM address of the program | The environment variable `SAM_DEFAULT_BASE_URL` (see [Configuration](./configuration.md#sam-address-and-settings)) |
| The Cargo profile | The argument `--profile` (the default is `release`) |
| Rust | `rust-toolchain.toml`. The image of Rust must contain this version. |
| Debian 12 "bookworm" with gcc and binutils | `image` in `linux-toolchain.json`: the image of Rust with its digest |
| The system packages of GPUI | `debian_snapshot` in `linux-toolchain.json`: the date of [snapshot.debian.org](https://snapshot.debian.org) |
| appimagetool and the AppImage runtime | `appimagetool_version`, `appimagetool_sha256`, `appimage_runtime_version` and `appimage_runtime_sha256` in `linux-toolchain.json` |
| The desktop file and the icon of the AppImage | `crates/app/assets/linux/sam-desktop-companion.desktop` and `crates/app/assets/windows/notification-icon.png` |

These do not change the files: the folder of the repository, the user name, the Linux distribution of your computer, the Cargo folder and the Cargo configuration of your computer, the environment variables of the build (the container does not get them), the cache of the build, the number of parallel jobs, and the time.

### Prepare Linux

You need Linux on a computer with an x64 processor, with Git, Docker and Python 3. You can also use WSL2 with Docker.

The first build downloads the image of Rust, the Debian packages, appimagetool, the AppImage runtime and the dependencies of Cargo. Only the download of the dependencies uses the network in the container. The build has no network.

### Build

```bash
git clone https://github.com/simonknittel/sam-desktop-companion.git
cd sam-desktop-companion
git checkout <tag or commit>
SAM_DEFAULT_BASE_URL=https://sam.example.com scripts/build-release-linux.sh --profile dist
```

For a comparison with a published AppImage, use the profile of its build manifest (`profile`) with `--profile <name>`. The published AppImages use `dist`. `--jobs <number>` sets the number of parallel jobs of Cargo. It does not change the files.

The script stops with a message when a condition is not correct:

- `SAM_DEFAULT_BASE_URL` is not set.
- The working tree has changes or files that are not in Git.
- The container has a Cargo configuration file outside of the repository, for example `target/linux-build/cargo-home/config.toml`. Remove the file.
- The image does not contain the Rust version of `rust-toolchain.toml`, or a tool of the image does not have the SHA-256 of `linux-toolchain.json`.

The script writes these files into `target/linux-release`:

| File | Content |
| - | - |
| `sam-desktop-companion-x86_64.AppImage` | The AppImage |
| `sam-desktop-companion-linux-build.json` | The build manifest: the SHA-256 of the AppImage and of the program file in it, the commit, the profile, the versions of the tools, the image, the date of the Debian packages, the oldest version of glibc that starts the program, and the SHA-256 of the value of `SAM_DEFAULT_BASE_URL` |
| `sam-desktop-companion` | The program file in the AppImage (`usr/bin/sam-desktop-companion`) |

The script keeps the files of the commit, the Cargo folder and the target folder of the container in `target/linux-build`. The next build uses them as a cache. The image of the build has the name `sam-desktop-companion-linux-build`, with a hash of `linux-toolchain.json` and of `scripts/linux-release/Dockerfile` as its tag.

### Compare your build with a published AppImage

1. Compare `sha256` of your build manifest with `sha256` of the published build manifest. Or calculate the SHA-256 of the published AppImage:

   ```bash
   sha256sum sam-desktop-companion-x86_64.AppImage
   ```

2. When the values are different, compare the other fields of the two build manifests. A different value in a field shows the cause. When `program_file_sha256` is the same, only the packaging of the AppImage is different.

`sam_default_base_url_sha256` is the SHA-256 of the UTF-8 bytes of the value, without a line end. Thus you can do a check of a SAM address without a build:

```bash
printf '%s' "https://sam.example.com" | sha256sum
```

### Limits

- Only the AppImage for x64 processors is reproducible.
- The program needs glibc 2.35 or newer (`minimum_glibc` in the build manifest) and the system packages of the [README](../README.md#linux).
- The build needs the image of Docker Hub with the digest of `linux-toolchain.json`, the date of snapshot.debian.org and the releases of appimagetool and of the AppImage runtime on GitHub. When one of them is not available, the build stops.
- The container image itself is not reproducible: its files have the time of its build. Only the versions of its tools are fixed.
- A dependency that makes random values at compile time changes the program file at each build. `.cargo/config.toml` gives const-random a fixed seed (`CONST_RANDOM_SEED`). When two builds are different, compare the two program files, for example with `diffoscope`.
- The script is tested only with Docker that runs as root (the default installation). Rootless Docker and Podman are not tested.

### Change the pinned versions

- **Rust:** change `rust-toolchain.toml`. Change `image` in `linux-toolchain.json` to the image of the same Rust version on the oldest Debian version of the image tags of Rust, with its digest. `docker buildx imagetools inspect rust:<version>-slim-bookworm` shows the digest (`Digest:`).
- **Debian packages:** change `debian_snapshot` to a newer time of snapshot.debian.org, in the format `YYYYMMDDTHHMMSSZ`. Use a time after the creation of the image.
- **appimagetool and the AppImage runtime:** download `appimagetool-x86_64.AppImage` of the new release of [AppImage/appimagetool](https://github.com/AppImage/appimagetool/releases) and `runtime-x86_64` of the new release of [AppImage/type2-runtime](https://github.com/AppImage/type2-runtime/releases). Do a check of the signature of the runtime with `runtime-x86_64.sig` and `signing-pubkey.asc` of the release (`gpg --verify`). Write the versions and the SHA-256 values (`sha256sum`) into `linux-toolchain.json`.

Then build twice in different folders, compare the files, and start the workflow [Reproducibility](../.github/workflows/reproducibility.yml).
