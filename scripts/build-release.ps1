#Requires -Version 5.1
<#
.SYNOPSIS
Builds the Windows program reproducibly. See docs/reproducible-builds.md.

.DESCRIPTION
Uses only the versions of windows-toolchain.json and rust-toolchain.toml, and
stops when one of them is not installed. Writes into
target\x86_64-pc-windows-msvc\<Cargo profile>:
- sam-desktop-companion.exe
- sam-desktop-companion.exe.sha256: the SHA-256 of the program file
- sam-desktop-companion-windows-build.json: the build manifest

.PARAMETER CargoProfile
The Cargo profile: release (the default, for the continuous integration) or
dist (the published programs).

Environment:
- SAM_DEFAULT_BASE_URL (necessary): the default SAM address of the program.
  The manifest contains only its SHA-256.
- CARGO_HOME (optional): the Cargo folder. The default is %USERPROFILE%\.cargo.
#>

[CmdletBinding()]
param(
    [ValidateSet('release', 'dist')]
    [string] $CargoProfile = 'release'
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$target = 'x86_64-pc-windows-msvc'
$package = 'sam-desktop-companion'
$documentation = 'See docs/reproducible-builds.md.'

# The environment variables that change the program file or the tools. The
# script sets the necessary ones itself.
$buildVariablePattern = '^(RUSTFLAGS|RUSTDOCFLAGS|RUSTC(_WRAPPER|_WORKSPACE_WRAPPER)?|RUSTUP_TOOLCHAIN|CARGO_(ENCODED_RUSTFLAGS|INCREMENTAL|BUILD_.+|PROFILE_.+|TARGET_.+)|(TARGET_|HOST_)?(CC|CFLAGS|AR|ARFLAGS)(_.+)?|CRATE_CC_NO_DEFAULTS|RC(_.+)?|GPUI_FXC_PATH)$'

function Invoke-NativeCommand {
    param(
        [Parameter(Mandatory)] [string] $FilePath,
        [string[]] $ArgumentList = @()
    )
    & $FilePath @ArgumentList
    if ($LASTEXITCODE -ne 0) {
        throw "'$FilePath $ArgumentList' failed with the exit code $LASTEXITCODE."
    }
}

function Get-FileVersion {
    param([Parameter(Mandatory)] [string] $Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw "The file $Path is missing. $documentation"
    }
    $versionInfo = (Get-Item -LiteralPath $Path).VersionInfo
    '{0}.{1}.{2}.{3}' -f $versionInfo.FileMajorPart, $versionInfo.FileMinorPart, $versionInfo.FileBuildPart, $versionInfo.FilePrivatePart
}

function Assert-FileVersion {
    param(
        [Parameter(Mandatory)] [string] $Path,
        [Parameter(Mandatory)] [string] $Expected
    )
    $actual = Get-FileVersion $Path
    if ($actual -ne $Expected) {
        throw "$Path has the version $actual, but windows-toolchain.json requires $Expected. $documentation"
    }
}

function Get-Sha256 {
    param([Parameter(Mandatory)] [string] $Text)
    $algorithm = [System.Security.Cryptography.SHA256]::Create()
    try {
        $bytes = $algorithm.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($Text))
    }
    finally {
        $algorithm.Dispose()
    }
    -join ($bytes | ForEach-Object { $_.ToString('x2') })
}

function Write-TextFile {
    param(
        [Parameter(Mandatory)] [string] $Path,
        [Parameter(Mandatory)] [string] $Text
    )
    [System.IO.File]::WriteAllText($Path, $Text, (New-Object System.Text.UTF8Encoding $false))
}

$repositoryRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).ProviderPath
$pin = Get-Content -Raw -LiteralPath (Join-Path $repositoryRoot 'windows-toolchain.json') | ConvertFrom-Json
$rustToolchain = Get-Content -Raw -LiteralPath (Join-Path $repositoryRoot 'rust-toolchain.toml')
if ($rustToolchain -notmatch '(?m)^channel\s*=\s*"([^"]+)"') {
    throw 'rust-toolchain.toml has no channel.'
}
$rustVersion = $Matches[1]

# The default SAM address

$defaultBaseUrl = $env:SAM_DEFAULT_BASE_URL
if ([string]::IsNullOrEmpty($defaultBaseUrl)) {
    throw "Set the environment variable SAM_DEFAULT_BASE_URL. $documentation"
}
if ($defaultBaseUrl -match '\s') {
    throw 'SAM_DEFAULT_BASE_URL contains a space or a line end.'
}

# The source

Push-Location -LiteralPath $repositoryRoot
try {
    $changes = Invoke-NativeCommand git @('status', '--porcelain', '--untracked-files=all')
    if ($changes) {
        throw "The working tree has changes or files that are not in Git:`n$($changes -join "`n")"
    }
    $commit = Invoke-NativeCommand git @('rev-parse', 'HEAD')

    # Cargo reads the configuration files of all parent folders and of
    # CARGO_HOME. The configuration of the repository is a part of the source.
    if ($env:CARGO_HOME) {
        if (-not [System.IO.Path]::IsPathRooted($env:CARGO_HOME)) {
            throw "CARGO_HOME must be an absolute path."
        }
        $cargoHome = [System.IO.Path]::GetFullPath($env:CARGO_HOME)
    }
    else {
        $cargoHome = Join-Path $env:USERPROFILE '.cargo'
    }
    $configurationFolders = @($cargoHome)
    $folder = Split-Path -Parent $repositoryRoot
    while ($folder) {
        $configurationFolders += Join-Path $folder '.cargo'
        $folder = Split-Path -Parent $folder
    }
    foreach ($configurationFolder in $configurationFolders) {
        foreach ($name in 'config.toml', 'config') {
            $configurationFile = Join-Path $configurationFolder $name
            if (Test-Path -LiteralPath $configurationFile -PathType Leaf) {
                throw "The Cargo configuration file $configurationFile can change the program file. Move it to a different folder."
            }
        }
    }

    foreach ($variable in Get-ChildItem Env: | Where-Object { $_.Name -match $buildVariablePattern }) {
        Write-Warning "The build ignores the environment variable $($variable.Name)."
        Remove-Item -LiteralPath "Env:$($variable.Name)"
    }

    # The MSVC toolset

    $visualStudioInstaller = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not (Test-Path -LiteralPath $visualStudioInstaller -PathType Leaf)) {
        throw "Visual Studio is not installed. $documentation"
    }
    $instances = Invoke-NativeCommand $visualStudioInstaller @('-all', '-products', '*', '-format', 'json') | Out-String | ConvertFrom-Json
    $toolsetBinaries = "VC\Tools\MSVC\$($pin.msvc_toolset)\bin\Hostx64\x64"
    $instance = @($instances | Where-Object { Test-Path -LiteralPath (Join-Path $_.installationPath "$toolsetBinaries\link.exe") }) | Select-Object -First 1
    if (-not $instance) {
        throw "No Visual Studio installation has the MSVC toolset $($pin.msvc_toolset). $documentation"
    }
    $linker = Join-Path $instance.installationPath "$toolsetBinaries\link.exe"
    $cCompiler = Join-Path $instance.installationPath "$toolsetBinaries\cl.exe"
    Assert-FileVersion $linker $pin.msvc_linker_file_version
    Assert-FileVersion $cCompiler $pin.msvc_c_compiler_file_version

    # The Windows SDK

    $kitsRoot = Get-ItemPropertyValue -LiteralPath 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots' -Name KitsRoot10 -ErrorAction SilentlyContinue
    if (-not $kitsRoot) {
        throw "The Windows SDK is not installed. $documentation"
    }
    $sdkBinaries = Join-Path $kitsRoot "bin\$($pin.windows_sdk)\x64"
    $resourceCompiler = Join-Path $sdkBinaries 'rc.exe'
    $shaderCompiler = Join-Path $sdkBinaries 'fxc.exe'
    # rcdll.dll and d3dcompiler_47.dll do the work of rc.exe and fxc.exe
    foreach ($file in 'rc.exe', 'rcdll.dll', 'fxc.exe', 'd3dcompiler_47.dll') {
        Assert-FileVersion (Join-Path $sdkBinaries $file) $pin.windows_sdk_file_version
    }

    # The environment of the developer shell: INCLUDE, LIB and PATH of the
    # pinned versions

    Import-Module (Join-Path $instance.installationPath 'Common7\Tools\Microsoft.VisualStudio.DevShell.dll')
    Enter-VsDevShell -VsInstallPath $instance.installationPath -SkipAutomaticLocation -DevCmdArguments "-arch=x64 -host_arch=x64 -winsdk=$($pin.windows_sdk) -vcvars_ver=$($pin.msvc_toolset) -no_logo"
    if ($env:VCToolsVersion -ne $pin.msvc_toolset -or $env:WindowsSDKVersion -ne "$($pin.windows_sdk)\") {
        throw "The developer shell of Visual Studio did not select the MSVC toolset $($pin.msvc_toolset) and the Windows SDK $($pin.windows_sdk)."
    }

    # Each tool that writes into the program file comes from the pinned
    # versions, not from the first match in PATH or in the registry
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = $linker
    $env:CC_x86_64_pc_windows_msvc = $cCompiler
    $env:RC = $resourceCompiler
    $env:GPUI_FXC_PATH = $shaderCompiler

    # Rust

    $rustcVersion = Invoke-NativeCommand rustc @('--version')
    if (-not $rustcVersion.StartsWith("rustc $rustVersion ")) {
        throw "rustc is '$rustcVersion', but rust-toolchain.toml requires $rustVersion. Use rustup. $documentation"
    }
    $cargoVersion = Invoke-NativeCommand cargo @('--version')

    # The paths of the repository and of CARGO_HOME (for example in the
    # locations of a panic) are different on each computer. /Brepro replaces
    # the timestamp and the identifier of the PDB with a hash of the content.
    # The arguments are separated by 0x1F, thus a path can contain a space.
    $rustFlags = @(
        "--remap-path-prefix=$repositoryRoot=/build",
        "--remap-path-prefix=$cargoHome=/cargo",
        '-Clink-arg=/Brepro'
    )
    $env:CARGO_ENCODED_RUSTFLAGS = $rustFlags -join [char]0x1F

    $targetFolder = Join-Path $repositoryRoot 'target'
    Invoke-NativeCommand cargo @('build', '--profile', $CargoProfile, '--locked', '--package', $package, '--target', $target, '--target-dir', $targetFolder)

    # The results

    $releaseFolder = Join-Path $targetFolder "$target\$CargoProfile"
    $programName = "$package.exe"
    $program = Join-Path $releaseFolder $programName
    $programHash = (Get-FileHash -LiteralPath $program -Algorithm SHA256).Hash.ToLowerInvariant()

    $hashFile = Join-Path $releaseFolder "$programName.sha256"
    Write-TextFile $hashFile "$programHash  $programName`n"

    $manifest = [ordered]@{
        program = $programName
        sha256 = $programHash
        commit = $commit
        target = $target
        profile = $CargoProfile
        rustc = $rustcVersion
        cargo = $cargoVersion
        visual_studio = $instance.installationVersion
        msvc_toolset = $pin.msvc_toolset
        linker = Get-FileVersion $linker
        c_compiler = Get-FileVersion $cCompiler
        windows_sdk = $pin.windows_sdk
        resource_compiler = Get-FileVersion $resourceCompiler
        shader_compiler = Get-FileVersion $shaderCompiler
        sam_default_base_url_sha256 = Get-Sha256 $defaultBaseUrl
    }
    $manifestFile = Join-Path $releaseFolder "$package-windows-build.json"
    Write-TextFile $manifestFile (($manifest | ConvertTo-Json) + "`n")

    Write-Host "Program:  $program"
    Write-Host "SHA-256:  $programHash"
    Write-Host "Manifest: $manifestFile"
}
finally {
    Pop-Location
}
