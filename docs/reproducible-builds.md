# Reproducible builds

The Windows program `sam-desktop-companion.exe` is reproducible: a build of the same commit with the same inputs gives the same file, byte for byte. Thus you can make sure that a published program comes from the code of this repository.

The continuous integration builds the program with `scripts/build-release.ps1`. The workflow [Reproducibility](../.github/workflows/reproducibility.yml) builds it twice in different environments and stops when the two files are different.

## Inputs

| Input | Source |
| - | - |
| The code | The commit |
| The SAM address of the program | The environment variable `SAM_DEFAULT_BASE_URL` (see [README.md](../README.md#sam-address-and-settings)) |
| Rust | `rust-toolchain.toml` |
| The MSVC toolset: `link.exe`, and `cl.exe` for the C code of `ring` | `msvc_toolset` (the folder), `msvc_linker_file_version` and `msvc_c_compiler_file_version` in `windows-toolchain.json` |
| The Windows SDK: the libraries, `rc.exe` for the icon resource and `fxc.exe` for the shaders of GPUI | `windows_sdk` (the folder) and `windows_sdk_file_version` (the file version of its tools) in `windows-toolchain.json` |

These do not change the program file: the folder of the repository, the user name, `CARGO_HOME`, `RUSTUP_HOME`, the time, `core.autocrlf` of Git, the PowerShell version (Windows PowerShell 5.1 or PowerShell 7), and the Visual Studio version (only the versions of the toolset and of the SDK are important).

## Prepare Windows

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

## Build

```powershell
git clone https://github.com/simonknittel/sam-desktop-companion.git
cd sam-desktop-companion
git checkout <tag or commit>
$env:SAM_DEFAULT_BASE_URL = "https://sam.example.com"
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\build-release.ps1
```

The script stops with a message when a condition is not correct:

- `SAM_DEFAULT_BASE_URL` is not set.
- The working tree has changes or files that are not in Git.
- A Cargo configuration file is outside of the repository, for example `%USERPROFILE%\.cargo\config.toml`. Move it to a different folder, or set `CARGO_HOME` to an empty folder.
- A version of `windows-toolchain.json` or `rust-toolchain.toml` is not installed.

The script ignores the environment variables that change the build, for example `RUSTFLAGS` and `CARGO_PROFILE_RELEASE_*`. Thus only the release profile in `Cargo.toml` sets the options of the compiler.

The script writes these files into `target\x86_64-pc-windows-msvc\release`:

| File | Content |
| - | - |
| `sam-desktop-companion.exe` | The program |
| `sam-desktop-companion.exe.sha256` | The SHA-256 of the program, in the format of `sha256sum` |
| `sam-desktop-companion-build.json` | The build manifest: the SHA-256, the commit, the versions of the tools, and the SHA-256 of the value of `SAM_DEFAULT_BASE_URL` |

Only the program is reproducible. The other files in `target` (for example the PDB file) contain the paths of your computer.

## Compare your build with a published program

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

## Limits

- Only the Windows program for x64 is reproducible. The Linux program and the AppImage come in a later step.
- A different MSVC toolset, Windows SDK or Rust version gives a different program file. The Visual Studio Installer installs only the newest build of a component. When Microsoft updates the toolset 14.44, use the bootstrapper of the Visual Studio version in the build manifest (`visual_studio`) from the release history of Visual Studio.

## Change the pinned versions

The runners of GitHub Actions get new tool versions. Then the build script stops with the found version. Write the new versions into `windows-toolchain.json` and into the steps of [Prepare Windows](#prepare-windows), and start the workflow [Reproducibility](../.github/workflows/reproducibility.yml).
