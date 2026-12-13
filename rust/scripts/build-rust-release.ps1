#!/usr/bin/env pwsh
# Rust deliverables stay separate from the .NET rollback package. This script only
# defaults to dist\rust\; it never replaces or deletes dist\desktop or dist\server.
#
# Resource checklist per package (why each folder is copied or deliberately not):
#   desktop : the UI is compiled in (include_str! CSS) and the dioxus window
#             needs no asset folder on disk — the exe travels alone.
#   server  : migrations are READ FROM DISK (WMS_MIGRATIONS_DIR), so the package
#             must stage db\migrations\*.sql beside the exe; the script refuses
#             to zip an empty migrations folder.
#   manager : admin migrations are EMBEDDED (include_str! of db\migrations-admin)
#             and the UI has no wwwroot/assets — the exe travels alone, plus a
#             hidden launcher that only forwards configuration.
param(
    [ValidateSet('desktop', 'server', 'manager', 'all')]
    [string]$Package = 'all',
    [ValidateSet('debug', 'release')]
    [string]$Configuration = 'release',
    [string]$OutputDirectory,
    # Copying stale binaries after a source change is how a "release" ends up older
    # than the gate that passed. The package rebuilds unless -SkipBuild is explicit.
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
# Honour CARGO_TARGET_DIR. The repo rule is to build OUTSIDE the working tree so
# a 4-6 GB build does not land in it; a hardcoded rust\target would then find
# no binary and fail with "Missing ...". The default stays rust\target.
$targetRoot = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'rust\target' }
$Configuration = $Configuration.ToLowerInvariant()
$target = Join-Path $targetRoot $Configuration
$out = if ($OutputDirectory) { [IO.Path]::GetFullPath($OutputDirectory) } else { Join-Path $root 'dist\rust' }
if ([IO.Path]::GetPathRoot($out) -eq $out) { throw 'A package output directory must not be a drive root.' }
$out = $out.TrimEnd('\', '/')
foreach ($legacy in @((Join-Path $root 'dist\desktop'), (Join-Path $root 'dist\server'))) {
    if ([string]::Equals($out, $legacy, [StringComparison]::OrdinalIgnoreCase) -or
        $out.StartsWith(($legacy + '\'), [StringComparison]::OrdinalIgnoreCase) -or
        $legacy.StartsWith(($out + '\'), [StringComparison]::OrdinalIgnoreCase)) {
        throw 'The Rust package output cannot replace a legacy release.'
    }
}
for ($part = $out; $part; $part = [IO.Path]::GetDirectoryName($part)) {
    if ((Test-Path -LiteralPath $part) -and ((Get-Item -LiteralPath $part -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'The package output directory and its parents cannot be symbolic links or junctions.'
    }
}
$packages = if ($Package -eq 'all') { @('desktop', 'server', 'manager') } else { @($Package) }
$binaries = @{
    desktop = 'wms-desktop.exe'
    server = 'wms-server.exe'
    manager = 'wms-manager.exe'
}


function Assert-DirectChild([string]$Base, [string]$Child) {
    $parent = [IO.Path]::GetFullPath($Base).TrimEnd('\', '/')
    $full = [IO.Path]::GetFullPath($Child)
    if (-not [string]::Equals([IO.Path]::GetDirectoryName($full), $parent, [StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing a package path outside $Base."
    }
    if (Test-Path -LiteralPath $full) {
        $item = Get-Item -LiteralPath $full -Force
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "Refusing a package path that is a link: $full"
        }
    }
}

function Test-Executable([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    try {
        $reader = [IO.BinaryReader]::new($stream)
        if ($stream.Length -lt 128 -or $reader.ReadUInt16() -ne 0x5a4d) { throw "Not a Windows executable: $Path" }
        $stream.Position = 0x3c
        $offset = $reader.ReadInt32()
        if ($offset -lt 64 -or $offset -gt ($stream.Length - 4)) { throw "Invalid executable header: $Path" }
        $stream.Position = $offset
        if ($reader.ReadUInt32() -ne 0x4550) { throw "Invalid executable signature: $Path" }
    } finally { $stream.Dispose() }
}

function Assert-ZipMatches([string]$Directory, [string]$Archive) {
    if ($PSVersionTable.PSEdition -eq 'Desktop') {
        Add-Type -AssemblyName System.IO.Compression.FileSystem
    }
    $base = $Directory.TrimEnd('\', '/') + [IO.Path]::DirectorySeparatorChar
    $archiveFile = [IO.Compression.ZipFile]::OpenRead($Archive)
    $sha = [Security.Cryptography.SHA256]::Create()
    try {
        $expected = @(Get-ChildItem -LiteralPath $Directory -Recurse -File)
        if ($archiveFile.Entries.Count -ne $expected.Count) { throw 'Unexpected number of files in the archive.' }
        foreach ($file in $expected) {
            $relative = $file.FullName.Substring($base.Length).Replace('\', '/')
            $entry = $archiveFile.GetEntry($relative)
            if (-not $entry -or $entry.Length -ne $file.Length) { throw "Missing or truncated archive entry: $relative" }
            $read = $entry.Open()
            try { $hash = [BitConverter]::ToString($sha.ComputeHash($read)).Replace('-', '') }
            finally { $read.Dispose() }
            if ($hash -ne (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash) {
                throw "Archive contents do not match the staged file: $relative"
            }
        }
    } finally {
        $sha.Dispose()
        $archiveFile.Dispose()
    }
}

function Move-PackageItem([string]$From, [string]$To, [bool]$Directory) {
    if ($Directory) { [IO.Directory]::Move($From, $To) }
    else { [IO.File]::Move($From, $To) }
}

New-Item -ItemType Directory -Path $out -Force | Out-Null
$stage = Join-Path $out (".wms-staging-" + [guid]::NewGuid().ToString('N'))
Assert-DirectChild $out $stage
$lockFile = Join-Path $out '.wms-package.lock'
Assert-DirectChild $out $lockFile
try {
    $packageLock = [IO.File]::Open($lockFile, [IO.FileMode]::OpenOrCreate, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
} catch {
    throw "Could not acquire the package lock in $out; another packager may be running: $_"
}
$promotions = [Collections.Generic.List[object]]::new()
$preserveStage = $false
try {
    $null = New-Item -ItemType Directory -Path $stage
    if (-not $SkipBuild) {
        $buildArgs = @('build', '--locked', '-j', '2', '--manifest-path', (Join-Path $root 'rust\Cargo.toml'))
        foreach ($name in $packages) { $buildArgs += @('-p', "wms-$name") }
        if ($Configuration -eq 'release') { $buildArgs += '--release' }
        & cargo @buildArgs
        if ($LASTEXITCODE -ne 0) { throw 'Cargo build failed; existing release packages were not changed.' }
    }
    foreach ($name in $packages) {
        $destination = Join-Path $stage $name
        $source = Join-Path $target $binaries[$name]
        if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
            throw "Missing built binary: $source"
        }
        Test-Executable $source
        New-Item -ItemType Directory -Path $destination | Out-Null
        Copy-Item -LiteralPath $source -Destination $destination
        $copy = Join-Path $destination $binaries[$name]
        if ((Get-FileHash -LiteralPath $source).Hash -ne (Get-FileHash -LiteralPath $copy).Hash) {
            throw "Copied executable does not match the build: $copy"
        }

    if ($name -eq 'server') {
        # The launcher delegates URL conversion to this file; packaging only the
        # launcher would make the copied release fail at its first dot-source.
        & (Join-Path $PSScriptRoot 'tests\ConnectionString.Tests.ps1')
        # A PowerShell script signals failure with `throw`/`$?`, not
        # `$LASTEXITCODE` (which belongs to native commands and can be stale in
        # a -SkipBuild package run).
        if (-not $?) { throw 'Connection-string regression tests failed.' }
        New-Item -ItemType Directory -Path (Join-Path $destination 'migrations') | Out-Null
        Copy-Item (Join-Path $root 'db\migrations\*.sql') `
            -Destination (Join-Path $destination 'migrations')
        # The Rust server refuses to boot on an empty migrations dir; catching it
        # here says WHICH artifact was staged wrong instead of a launch failure
        # on the workshop machine.
        $migrationCount = (Get-ChildItem (Join-Path $destination 'migrations') -Filter '*.sql').Count
        if ($migrationCount -eq 0) {
            throw 'No .sql migrations staged beside wms-server.exe; the packaged server could never start.'
        }
        # Rust reads environment variables, not a .NET-shaped file. Keep a
        # launcher with the package so a copied folder still has an unambiguous
        # configuration entry point and starts without a console window.
        @'
# Launcher generated by rust/scripts/build-rust-release.ps1 - edit there, not here.
#
# The console window is hidden (repo rule: scripts never flash a console) and the
# script waits for /readyz so a caller gets a hard failure instead of a
# half-started server. Writes are ON by default; pass -ReadOnly for maintenance mode.
#
# Credentials travel by environment, never on the command line and never baked
# into the package: the script refuses to start without -DatabaseUrl or
# WMS_DATABASE_URL.
param(
    [string]$DatabaseUrl = '',
    [string]$Bind = '127.0.0.1:5233',
    [switch]$ReadOnly,
    [string]$LogDirectory = ''
)
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'ConnectionString.ps1')
if ([string]::IsNullOrWhiteSpace($DatabaseUrl)) {
    $DatabaseUrl = $env:WMS_DATABASE_URL
}
if ([string]::IsNullOrWhiteSpace($DatabaseUrl)) {
    throw 'No connection string: pass -DatabaseUrl or set WMS_DATABASE_URL. Release packages must not carry database credentials.'
}
$DatabaseUrl = ConvertTo-PostgresUrl -InputText $DatabaseUrl
if ([string]::IsNullOrWhiteSpace($LogDirectory)) {
    $stateRoot = $env:LOCALAPPDATA
    if ([string]::IsNullOrWhiteSpace($stateRoot)) { $stateRoot = [IO.Path]::GetTempPath() }
    $LogDirectory = Join-Path $stateRoot 'WMS\server-logs'
}
$null = New-Item -ItemType Directory -Path $LogDirectory -Force
$run = 'server-' + [DateTime]::UtcNow.ToString('yyyyMMdd-HHmmss') + '-' + [guid]::NewGuid().ToString('N').Substring(0,8)
$launch = @{
    FilePath = Join-Path $PSScriptRoot 'wms-server.exe'
    WorkingDirectory = $PSScriptRoot
    RedirectStandardOutput = Join-Path $LogDirectory "$run.out.log"
    RedirectStandardError = Join-Path $LogDirectory "$run.err.log"
    WindowStyle = 'Hidden'
    PassThru = $true
}
# Give the background child its own log handles. Otherwise a caller capturing
# launcher output stays attached to the server's inherited stdout pipe.
$settings = @{
    WMS_DATABASE_URL = $DatabaseUrl
    WMS_BIND = $Bind
    WMS_MIGRATIONS_DIR = Join-Path $PSScriptRoot 'migrations'
    WMS_ENABLE_WRITES = if ($ReadOnly) { 'false' } else { 'true' }
    RUST_LOG = 'wms_server=info'
}
$previous = @{}
try {
    foreach ($key in $settings.Keys) {
        $previous[$key] = [Environment]::GetEnvironmentVariable($key, 'Process')
        [Environment]::SetEnvironmentVariable($key, $settings[$key], 'Process')
    }
    $process = Start-Process @launch
} finally {
    foreach ($key in $previous.Keys) {
        [Environment]::SetEnvironmentVariable($key, $previous[$key], 'Process')
    }
}
$ready = $false
for ($i = 0; $i -lt 100; $i++) {
    if ($process.HasExited) { break }
    Start-Sleep -Milliseconds 200
    try {
        $response = Invoke-WebRequest "http://$Bind/readyz" -UseBasicParsing -TimeoutSec 1
        if ($response.StatusCode -eq 200) { $ready = $true; break }
    } catch {}
}
if (-not $ready) {
    if ($process.HasExited) {
        throw "Rust server exited with code $($process.ExitCode) before /readyz answered."
    }
    $process.Kill()
    $process.WaitForExit()
    throw "Rust server did not become ready at $Bind. See $($launch.RedirectStandardError)."
}
Write-Output "Rust server ready at $Bind (PID $($process.Id))."
'@ | Set-Content (Join-Path $destination 'start-rust-server.ps1') -Encoding UTF8
        Copy-Item (Join-Path $PSScriptRoot 'ConnectionString.ps1') `
            -Destination (Join-Path $destination 'ConnectionString.ps1')
    }

    if ($name -eq 'manager') {
        # NO admin bootstrap in the package: setup/create-admin stays inside the
        # manager UI where it is locked once an admin exists. A pre-seeded or
        # generated password would hand every deployment the same credential.
        #
        # The launcher hides only the console; the manager window stays visible
        # because it IS the product. The PostgreSQL URL travels through the
        # process environment so it never appears on a command line that other
        # local processes can read.
        @'
# Launcher generated by rust/scripts/build-rust-release.ps1 - edit there, not here.
#
# The manager embeds its own admin migrations and ships no wwwroot/assets, so
# this folder deliberately carries only the executable and this launcher.
#
# No admin account is created here and no password is generated or stored:
# first-run setup happens inside the manager UI and stays locked once an admin
# exists.
param(
    # PostgreSQL admin backend shared with WMS.Admin. Falls back to
    # WMS_MANAGER_DATABASE_URL. A PostgreSQL URL is required.
    [string]$PostgresUrl = '',
    # Manager state directory (logs, backups). Sessions live in Windows
    # Credential Manager, never in a file here. Empty means the manager
    # default: %LOCALAPPDATA%\WMS\manager.
    [string]$DataDir = ''
)
$ErrorActionPreference = 'Stop'
if ([string]::IsNullOrWhiteSpace($PostgresUrl)) {
    $PostgresUrl = $env:WMS_MANAGER_DATABASE_URL
}
if ([string]::IsNullOrWhiteSpace($PostgresUrl)) {
    throw 'No PostgreSQL URL: pass -PostgresUrl or set WMS_MANAGER_DATABASE_URL.'
}
$psi = [System.Diagnostics.ProcessStartInfo]::new()
$psi.FileName = Join-Path $PSScriptRoot 'wms-manager.exe'
$psi.WorkingDirectory = $PSScriptRoot
$psi.UseShellExecute = $false
$psi.CreateNoWindow = $true
$psi.WindowStyle = [System.Diagnostics.ProcessWindowStyle]::Hidden
if (-not [string]::IsNullOrWhiteSpace($PostgresUrl)) {
    $psi.EnvironmentVariables['WMS_MANAGER_DATABASE_URL'] = $PostgresUrl
}
if ([string]::IsNullOrWhiteSpace($DataDir)) {
    $psi.Arguments = 'ui'
} else {
    $psi.Arguments = 'ui --data-dir "' + $DataDir + '"'
}
$process = [System.Diagnostics.Process]::Start($psi)
if ($process.HasExited) {
    throw "wms-manager exited immediately with code $($process.ExitCode)."
}
Write-Output "WMS manager started (PID $($process.Id))."
'@ | Set-Content (Join-Path $destination 'start-wms-manager.ps1') -Encoding UTF8
        # A corrupted copy of the manager would only surface as a blank window on
        # the workshop machine. --version is a clap short-circuit: no data
        # directory, no database, no side effects.
        $version = & (Join-Path $destination 'wms-manager.exe') --version
        if ($LASTEXITCODE -ne 0) { throw 'wms-manager.exe --version failed inside the staged package.' }
        Write-Host "manager binary check: $version"
    }


        $publicFolder = Join-Path $out $name
        Assert-DirectChild $out $publicFolder
        $publicMetadata = Join-Path $publicFolder 'package-info.json'
        Assert-DirectChild $publicFolder $publicMetadata
        if (Test-Path -LiteralPath $publicMetadata -PathType Leaf) {
            $previous = Get-Content -Raw -LiteralPath $publicMetadata | ConvertFrom-Json
            if ($previous.profile -ne $Configuration) {
                throw "The existing $name package uses profile $($previous.profile). Specify a separate -OutputDirectory."
            }
        }
        [ordered]@{
            package = $name
            profile = $Configuration
            executable = $binaries[$name]
            sha256 = (Get-FileHash -LiteralPath $copy -Algorithm SHA256).Hash
        } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $destination 'package-info.json') -Encoding UTF8
        $zipName = "wms-$name-$Configuration.zip"
        $zip = Join-Path $stage $zipName
        Compress-Archive -Path (Join-Path $destination '*') -DestinationPath $zip
        Assert-ZipMatches $destination $zip
        foreach ($entry in @(@{Name=$name; Directory=$true}, @{Name=$zipName; Directory=$false})) {
            $final = Join-Path $out $entry.Name
            $incoming = Join-Path $stage $entry.Name
            $saved = Join-Path $stage ("previous-" + $entry.Name)
            Assert-DirectChild $out $final
            Assert-DirectChild $stage $incoming
            Assert-DirectChild $stage $saved
            if ((Test-Path -LiteralPath $final) -and ((Test-Path -LiteralPath $final -PathType Container) -ne $entry.Directory)) {
                throw "Unexpected existing package item type: $final"
            }
            $promotions.Add([pscustomobject]@{
                Final=$final; Incoming=$incoming; Previous=$saved
                Directory=$entry.Directory; Saved=$false; Published=$false
            })
        }
    }

    # All selected packages have been built, staged, zipped and checked.
    # Keep the previous release until both the directory and archive promote.
    try {
        foreach ($item in $promotions) {
            if (Test-Path -LiteralPath $item.Final) {
                Move-PackageItem $item.Final $item.Previous $item.Directory
                $item.Saved = $true
            }
            Move-PackageItem $item.Incoming $item.Final $item.Directory
            $item.Published = $true
        }
    } catch {
        $original = $_
        for ($i = $promotions.Count - 1; $i -ge 0; $i--) {
            $item = $promotions[$i]
            try {
                if ($item.Published) { Move-PackageItem $item.Final $item.Incoming $item.Directory }
                if ($item.Saved) { Move-PackageItem $item.Previous $item.Final $item.Directory }
            } catch {
                $preserveStage = $true
                Write-Warning "Could not automatically restore $($item.Final). Keep $stage for recovery: $_"
            }
        }
        throw $original
    }
    foreach ($name in $packages) {
        $destination = Join-Path $out $name
        $zip = Join-Path $out "wms-$name-$Configuration.zip"
        $size = [math]::Round((Get-Item -LiteralPath $zip).Length / 1MB, 2)
        Write-Host "$name -> $destination ($size MiB zip)"
    }
} finally {
    try {
        if (-not $preserveStage -and (Test-Path -LiteralPath $stage)) {
            Assert-DirectChild $out $stage
            Remove-Item -LiteralPath $stage -Recurse -Force
        }
    } finally {
        $packageLock.Dispose()
    }
}
