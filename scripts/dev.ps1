#requires -Version 5.1
<#
.SYNOPSIS
    One-stop developer entry point for RadRust VPN on Windows.
.DESCRIPTION
    Adds the per-user Rust, MinGW and Git locations to this process, redirects
    native compiler scratch to a workspace-local directory, then runs a named
    engineering task. ASCII-only on purpose: Windows PowerShell 5.1 reads
    BOM-less scripts using the system ANSI code page.
.EXAMPLE
    .\scripts\dev.cmd doctor
    .\scripts\dev.cmd verify
    .\scripts\dev.cmd release
    .\scripts\dev.cmd linux check
#>
param(
    [Parameter(Position = 0)]
    [string]$Task = 'help',
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$Rest = @()
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Continue'

$Root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$script:CargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$script:Cargo = Join-Path $script:CargoHome 'bin\cargo.exe'
$script:MinGW = $null
$script:WintunSha256 = 'e5da8447dc2c320edc0fc52fa01885c103de8c118481f683643cacc3220dafce'

function Add-EnvPath {
    param([Parameter(Mandatory = $true)][string]$Directory)
    if (-not $Directory -or -not (Test-Path -LiteralPath $Directory)) { return }
    $entries = @($env:Path -split ';' | Where-Object { $_ })
    if ($entries -notcontains $Directory) { $env:Path = "$Directory;$env:Path" }
}

# --- Tool discovery ---------------------------------------------------------
Add-EnvPath (Join-Path $script:CargoHome 'bin')
$gcc = Get-Command gcc.exe -ErrorAction SilentlyContinue
if ($gcc) { Add-EnvPath (Split-Path -Parent $gcc.Source) }

$wingetPackages = Join-Path $env:LOCALAPPDATA 'Microsoft\WinGet\Packages'
$mingwCandidates = New-Object System.Collections.Generic.List[string]
if (Test-Path -LiteralPath $wingetPackages) {
    Get-ChildItem -LiteralPath $wingetPackages -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -like 'BrechtSanders.WinLibs*' } |
        ForEach-Object { $mingwCandidates.Add((Join-Path $_.FullName 'mingw64\bin')) }
}
$mingwCandidates.Add('C:\msys64\ucrt64\bin')
$mingwCandidates.Add('C:\msys64\mingw64\bin')
if ($env:MINGW_HOME) { $mingwCandidates.Add($env:MINGW_HOME) }
foreach ($candidate in $mingwCandidates) {
    if ($candidate -and (Test-Path -LiteralPath (Join-Path $candidate 'gcc.exe'))) {
        $script:MinGW = $candidate
        Add-EnvPath $candidate
        break
    }
}
foreach ($dir in @('C:\Program Files\Git\cmd', (Join-Path $env:LOCALAPPDATA 'Programs\Git\cmd'))) { Add-EnvPath $dir }

# --- Workspace-local scratch ------------------------------------------------
# ring/cc-rs need writable TMP/TEMP. Some Windows sandbox tokens deny the
# system temp directory to child processes, so keep scratch inside the repo.
$TempDir = Join-Path $Root '.dev-tmp'
New-Item -ItemType Directory -Force -Path $TempDir | Out-Null
$env:TEMP = $TempDir
$env:TMP = $TempDir
$env:CARGO_TERM_COLOR = 'always'
$env:RUST_BACKTRACE = '1'

function Write-Section { param([string]$Text) Write-Host ''; Write-Host "==> $Text" -ForegroundColor Cyan }

function Assert-Cargo {
    if (-not (Test-Path -LiteralPath $script:Cargo)) {
        throw "cargo.exe was not found at $script:Cargo. Install Rust with rustup, or set CARGO_HOME."
    }
}

function Invoke-Cargo {
    param([Parameter(Mandatory = $true)][string[]]$CargoArgs)
    Assert-Cargo
    Write-Host ("[cargo] " + ($CargoArgs -join ' ')) -ForegroundColor DarkGray
    & $script:Cargo @CargoArgs
    $code = $LASTEXITCODE
    if ($code -ne 0) { throw "cargo $($CargoArgs[0]) exited with code $code" }
}

function Get-ToolLine {
    param([Parameter(Mandatory = $true)][string]$Name, [string[]]$ToolArgs = @('--version'))
    $cmd = Get-Command $Name -ErrorAction SilentlyContinue
    if (-not $cmd) { return $null }
    $output = & $cmd.Source @ToolArgs 2>&1 | Select-Object -First 1
    if ($null -eq $output) { return '' }
    return ([string]$output).Trim()
}

function Get-CargoToolLine {
    param([Parameter(Mandatory = $true)][string]$Subcommand)
    if (-not (Test-Path -LiteralPath $script:Cargo)) { return $null }
    $raw = & $script:Cargo $Subcommand --version 2>&1
    $code = $LASTEXITCODE
    if ($code -ne 0 -or $null -eq $raw) { return $null }
    $text = (@($raw) | ForEach-Object { ([string]$_).Trim() } | Where-Object { $_ }) -join ' '
    $text = [regex]::Replace($text, '\x1b\[[0-9;]*[A-Za-z]', '').Trim()
    if ($text) { return $text }
    return $null
}

function Show-Check {
    param([Parameter(Mandatory = $true)][string]$Label, [AllowNull()][AllowEmptyString()][string]$Version, [bool]$Required = $true)
    if (-not [string]::IsNullOrWhiteSpace($Version)) {
        Write-Host ("  [ OK ] {0,-20} {1}" -f $Label, $Version) -ForegroundColor Green
        return $true
    }
    if ($Required) {
        Write-Host ("  [MISS] {0,-20} required" -f $Label) -ForegroundColor Red
    } else {
        Write-Host ("  [ -- ] {0,-20} optional, not installed" -f $Label) -ForegroundColor DarkYellow
    }
    return (-not $Required)
}

function Invoke-Doctor {
    Write-Section 'RadRust environment doctor'
    Write-Host "  root   : $Root"
    Write-Host "  cargo  : $script:Cargo"
    Write-Host "  mingw  : $script:MinGW"
    Write-Host "  scratch: $TempDir"
    Write-Host ''
    $ok = $true
    $tools = @(
        @{ Label = 'rustc';          Name = 'rustc.exe';          Args = @('--version'); Required = $true },
        @{ Label = 'cargo';          Name = 'cargo.exe';          Args = @('--version'); Required = $true },
        @{ Label = 'rustfmt';        Name = 'rustfmt.exe';        Args = @('--version'); Required = $true },
        @{ Label = 'clippy';         Name = 'cargo-clippy.exe';   Args = @('--version'); Required = $true },
        @{ Label = 'rust-analyzer';  Name = 'rust-analyzer.exe';  Args = @('--version'); Required = $true },
        @{ Label = 'cargo-nextest';  Name = 'cargo-nextest.exe';  Args = @('--version'); Required = $true },
        @{ Label = 'gcc';            Name = 'gcc.exe';            Args = @('--version'); Required = $true },
        @{ Label = 'dlltool';        Name = 'dlltool.exe';        Args = @('--version'); Required = $true },
        @{ Label = 'windres';        Name = 'windres.exe';        Args = @('--version'); Required = $true },
        @{ Label = 'gdb';            Name = 'gdb.exe';            Args = @('--version'); Required = $false },
        @{ Label = 'git';            Name = 'git.exe';            Args = @('--version'); Required = $true },
        @{ Label = 'rustup';         Name = 'rustup.exe';         Args = @('--version'); Required = $true },
        @{ Label = 'VS Code CLI';    Name = 'code.cmd';           Args = @('--version'); Required = $false }
    )
    foreach ($tool in $tools) {
        $line = Get-ToolLine -Name $tool.Name -ToolArgs $tool.Args
        if (-not (Show-Check -Label $tool.Label -Version $line -Required $tool.Required)) { $ok = $false }
    }
    if (-not (Show-Check -Label 'cargo-audit' -Version (Get-CargoToolLine -Subcommand 'audit') -Required $true)) { $ok = $false }
    # Coverage is executed by the WSL toolchain; the Windows copy is optional.
    Show-Check -Label 'cargo-llvm-cov' -Version (Get-CargoToolLine -Subcommand 'llvm-cov') -Required $false | Out-Null
    Write-Host ''
    $wintun = Join-Path $Root 'bin\wintun.dll'
    if (Test-Path -LiteralPath $wintun) {
        $actual = (Get-FileHash -LiteralPath $wintun -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actual -eq $script:WintunSha256) {
            Write-Host '  [ OK ] Wintun payload SHA-256 matches the pinned official binary' -ForegroundColor Green
        } else {
            Write-Host "  [WARN] bin\wintun.dll SHA-256 differs from pinned release: $actual" -ForegroundColor Red
        }
    } else {
        Write-Host '  [MISS] bin\wintun.dll' -ForegroundColor Red
        $ok = $false
    }
    if (Get-Command wsl.exe -ErrorAction SilentlyContinue) {
        Write-Host '  [ OK ] WSL available for native Linux builds/tests (try: .\scripts\dev.cmd linux doctor)' -ForegroundColor Green
    } else {
        Write-Host '  [ -- ] WSL not detected; Linux checks are optional' -ForegroundColor DarkYellow
    }
    if (-not $ok) { throw 'Required development tools are missing. See docs/DEVELOPMENT.md.' }
    Write-Host 'Environment looks healthy.' -ForegroundColor Green
}

function Invoke-Wsl {
    param([string[]]$WslArgs)
    if ($null -eq (Get-Command wsl.exe -ErrorAction SilentlyContinue)) { throw 'wsl.exe is not available.' }
    $distro = if ($env:RADRUST_WSL_DISTRO) { $env:RADRUST_WSL_DISTRO } else { 'Ubuntu' }
    $drive = $Root.Substring(0, 1).ToLowerInvariant()
    $unixRoot = '/mnt/' + $drive + ($Root.Substring(2) -replace '\\', '/')
    $scriptPath = "$unixRoot/scripts/dev.sh"
    Write-Host "[wsl:$distro] $scriptPath $($WslArgs -join ' ')" -ForegroundColor DarkGray
    & wsl.exe -d $distro -- bash --noprofile --norc $scriptPath @WslArgs
    $code = $LASTEXITCODE
    if ($code -ne 0) { throw "WSL task exited with code $code" }
}

function Invoke-Tests { Invoke-Cargo @('nextest', 'run', '--workspace', '--all-targets', '--locked') }

function Invoke-Coverage {
    # Stable Rust for x86_64-pc-windows-gnu does not ship profiler_builtins, so
    # instrumentation is delegated to the native Linux toolchain in WSL.
    Invoke-Wsl -WslArgs @('coverage')
}

function Invoke-Audit {
    Assert-Cargo
    if ($null -eq (Get-CargoToolLine -Subcommand 'audit')) { throw 'cargo-audit is not installed. Run: cargo install cargo-audit --locked' }
    Invoke-Cargo @('audit', '--file', 'Cargo.lock')
}

function Resolve-Python {
    $py = Get-Command py.exe -ErrorAction SilentlyContinue
    if ($py) { return @{ Exe = $py.Source; Prefix = @('-3') } }
    foreach ($name in @('python.exe', 'python3.exe')) {
        $cmd = Get-Command $name -ErrorAction SilentlyContinue
        if ($cmd) { return @{ Exe = $cmd.Source; Prefix = @() } }
    }
    throw 'Python 3 was not found. Install Python 3 or run scripts/design/verify_design.py with any Python 3 interpreter.'
}

function Invoke-DesignCheck {
    $py = Resolve-Python
    $pyArgs = @()
    if ($py.Prefix) { $pyArgs += $py.Prefix }
    $pyArgs += 'scripts/design/verify_design.py'
    Write-Host ("[python] " + ($pyArgs -join ' ')) -ForegroundColor DarkGray
    & $py.Exe @pyArgs
    if ($LASTEXITCODE -ne 0) { throw "design check exited with code $LASTEXITCODE" }
}

function Invoke-Verify {
    Invoke-DesignCheck
    Invoke-Cargo @('fmt', '--all', '--', '--check')
    Invoke-Cargo @('clippy', '--workspace', '--all-targets', '--locked', '--', '-D', 'warnings')
    Invoke-Tests
}

function Show-ReleaseInfo {
    foreach ($name in 'radrust.exe', 'radrust-cli.exe', 'radrust-hub.exe') {
        $path = Join-Path $Root "target\release\$name"
        if (Test-Path -LiteralPath $path) {
            $item = Get-Item -LiteralPath $path
            $hash = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant()
            Write-Host ("  {0,-18} {1,10} bytes  sha256 {2}" -f $name, $item.Length, $hash)
        } else { Write-Host "  [MISS] $path" -ForegroundColor Red }
    }
}

function Show-Help {
    Write-Host @'
RadRust developer tasks

  .\scripts\dev.cmd doctor          Check toolchain, payloads and editor tools
  .\scripts\dev.cmd fmt             Format Rust sources
  .\scripts\dev.cmd check           Type-check all workspace targets
  .\scripts\dev.cmd lint            Clippy with warnings treated as errors
  .\scripts\dev.cmd test            Fast tests via cargo-nextest
  .\scripts\dev.cmd test-cargo      Canonical cargo test (all targets, locked)
  .\scripts\dev.cmd design-check    Verify approved Penpot design bundle and UI lock
  .\scripts\dev.cmd verify          design-check + fmt-check + clippy + nextest
  .\scripts\dev.cmd build           Build Windows debug binaries
  .\scripts\dev.cmd release         Build optimized Windows binaries (does not modify bin/dist)
  .\scripts\dev.cmd audit           Scan Cargo.lock with RustSec advisories
  .\scripts\dev.cmd coverage        LLVM line coverage of portable core in WSL
  .\scripts\dev.cmd doc             Build API documentation without dependencies
  .\scripts\dev.cmd e2e             Build CLI then run scripts\e2e.ps1 (legacy invite E2E)
  .\scripts\dev.cmd linux <task>    Run scripts/dev.sh inside WSL Ubuntu:
                                    doctor | check | lint | test | build | build-static
  .\scripts\dev.cmd help            Show this help

The release task writes only under target\release. Shipping artifacts in bin\ and
dist\ are updated deliberately by a release procedure, never as a side effect.
'@
}

try {
    Push-Location -LiteralPath $Root
    try {
        switch ($Task.ToLowerInvariant()) {
            'help'        { Show-Help }
            'doctor'      { Invoke-Doctor }
            'fmt'         { Invoke-Cargo @('fmt', '--all') }
            'fmt-check'   { Invoke-Cargo @('fmt', '--all', '--', '--check') }
            'check'       { Invoke-Cargo @('check', '--workspace', '--all-targets', '--locked') }
            'lint'        { Invoke-Cargo @('clippy', '--workspace', '--all-targets', '--locked', '--', '-D', 'warnings') }
            'test'        { Invoke-Tests }
            'test-cargo'  { Invoke-Cargo @('test', '--workspace', '--all-targets', '--locked') }
            'design-check' { Invoke-DesignCheck }
            'verify'      { Invoke-Verify }
            'build'       { Invoke-Cargo @('build', '--bins', '--locked') }
            'release'     {
                Invoke-Cargo @('build', '--release', '--bins', '--locked')
                Write-Host ''
                Write-Host 'Release binaries (target\release):'
                Show-ReleaseInfo
            }
            'audit'       { Invoke-Audit }
            'coverage'    { Invoke-Coverage }
            'doc'         { Invoke-Cargo @('doc', '--workspace', '--no-deps', '--document-private-items', '--locked') }
            'e2e'         {
                Invoke-Cargo @('build', '--bin', 'radrust-cli', '--locked')
                $exe = Join-Path $Root 'target\debug\radrust-cli.exe'
                & (Join-Path $PSScriptRoot 'e2e.ps1') -Exe $exe
                if ($LASTEXITCODE -and $LASTEXITCODE -ne 0) { throw "E2E exited with code $LASTEXITCODE" }
            }
            'linux'       {
                if ($Rest.Count -eq 0) { $Rest = @('help') }
                Invoke-Wsl -WslArgs $Rest
            }
            default       { throw "Unknown task '$Task'. Run .\scripts\dev.cmd help." }
        }
    } finally {
        Pop-Location
    }
    exit 0
} catch {
    Write-Host "[dev] FAILED: $($_.Exception.Message)" -ForegroundColor Red
    exit 1
}
