# WMS - one entry point for the development loop.
#
# WHY this script exists: the setup steps were spread over README.md, AGENTS.md,
# rust/scripts/*.ps1 and the CI workflow, and two things had no documented path at
# all - PostgreSQL itself and the first application account. A newcomer collected
# them by hand. Everything here already existed somewhere; this file only puts it
# in one place with one vocabulary.
#
# Rules it inherits from the repository (none are new):
#   * every process it starts hides its console window;
#   * credentials travel by environment or by prompt; the one exception is the
#     wms/wms development cluster, which is the same public pair the CI workflow
#     creates and is not a secret;
#   * writes are ON by default; pass -ReadOnly for maintenance mode;
#   * it never drops a database or deletes a data directory.
#
# Usage (from the repository root):
#   powershell -NoProfile -ExecutionPolicy Bypass -File wms.ps1 doctor
#   powershell -NoProfile -ExecutionPolicy Bypass -File wms.ps1 db init
#   powershell -NoProfile -ExecutionPolicy Bypass -File wms.ps1 up
#   powershell -NoProfile -ExecutionPolicy Bypass -File wms.ps1 seed
[CmdletBinding()]
param(
    [Parameter(Mandatory, Position = 0)]
    [ValidateSet('doctor', 'db', 'migrate', 'up', 'down', 'seed', 'test')]
    [string]$Command,

    # db takes a second word: init, status, stop.
    [Parameter(Position = 1)]
    [ValidateSet('', 'init', 'status', 'stop')]
    [string]$DbAction = '',

    # Where the dev cluster lives. The repository's own cluster is D:/pgdata-wms;
    # a newcomer may point this anywhere writable (or set WMS_PGDATA).
    [string]$PgData = $(if ($env:WMS_PGDATA) { $env:WMS_PGDATA } else { 'D:/pgdata-wms' }),
    [int]$Port = $(if ($env:WMS_PGPORT) { $env:WMS_PGPORT } else { 5433 }),

    [string]$Bind = '127.0.0.1:5233',
    [string]$DatabaseUrl = '',
    [switch]$ReadOnly,

    # Skip the cargo build in 'up' when the binaries already exist.
    [switch]$SkipBuild,
    # 'seed' only: name of the first Admin. The password is prompted, or read
    # from WMS_BOOTSTRAP_PASSWORD when set.
    [string]$AdminUsername = 'admin'
)

$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
# Honour CARGO_TARGET_DIR: the repository rule is to build OUTSIDE the working
# tree so a multi-gigabyte build does not land in it. A hardcoded rust\target
# would then find no binary and report "server not built yet" for ever.
$targetRoot = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'rust\target' }

# ---------------------------------------------------------------------------
# helpers
# ---------------------------------------------------------------------------

function Write-Step([string]$Text) { Write-Host "==> $Text" -ForegroundColor Cyan }
function Write-Ok([string]$Text) { Write-Host "  ok  $Text" -ForegroundColor Green }
function Write-Bad([string]$Text) { Write-Host "  x   $Text" -ForegroundColor Red }
function Write-Note([string]$Text) { Write-Host "  -   $Text" -ForegroundColor DarkGray }

# Locate pg_ctl. $env:PGBIN, then the standard Windows installs, then PATH.
function Find-PgBin {
    $candidates = @(
        $env:PGBIN,
        'C:\Program Files\PostgreSQL\17\bin',
        'C:\Program Files\PostgreSQL\18\bin'
    ) | Where-Object { $_ -and (Test-Path (Join-Path $_ 'pg_ctl.exe')) }
    # Where-Object flattens a one-item pipeline back to a scalar; @( ) restores the
    # array so [0] is the first candidate, not its first character.
    $candidates = @($candidates)
    if ($candidates) { return $candidates[0] }
    $onPath = Get-Command pg_ctl.exe -ErrorAction SilentlyContinue
    if ($onPath) { return (Split-Path -Parent $onPath.Source) }
    return $null
}

# The dev cluster's connection URL. The credentials are the wms/wms the CI uses,
# so a newcomer's cluster and the CI runner look the same. They only ever travel
# in a process environment, never into a file.
function Get-DevUrl {
    if (-not [string]::IsNullOrWhiteSpace($DatabaseUrl)) { return $DatabaseUrl }
    if (-not [string]::IsNullOrWhiteSpace($env:WMS_DATABASE_URL)) { return $env:WMS_DATABASE_URL }
    return "postgres://wms:wms@127.0.0.1:$Port/wms"
}

function Test-PgRunning {
    param([string]$PgBin)
    if (-not $PgBin) { return $false }
    $ready = Join-Path $PgBin 'pg_isready.exe'
    & $ready -h 127.0.0.1 -p $Port -t 1 2>$null | Out-Null
    return ($LASTEXITCODE -eq 0)
}

# Waits for /readyz so the caller gets a hard failure instead of a half-started
# server - the same contract start-rust-server.ps1 gives.
function Wait-Ready {
    param([System.Diagnostics.Process]$Process, [string]$Url)
    for ($i = 0; $i -lt 150; $i++) {
        if ($Process.HasExited) { return $false }
        try {
            $r = Invoke-WebRequest $Url -UseBasicParsing -TimeoutSec 1 -ErrorAction Stop
            if ($r.StatusCode -eq 200) { return $true }
        } catch {}
        Start-Sleep -Milliseconds 200
    }
    return $false
}

# The repository's rule: a started process must not flash a console window. The
# URL travels through the environment, never the command line.
function Start-WmsServer {
    param([string]$Exe, [string]$Url, [string]$MigrationsDir, [switch]$ReadOnlyMode)
    $psi = [System.Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = $Exe
    $psi.WorkingDirectory = $root
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.WindowStyle = [System.Diagnostics.ProcessWindowStyle]::Hidden
    $psi.EnvironmentVariables['WMS_DATABASE_URL'] = $Url
    $psi.EnvironmentVariables['WMS_BIND'] = $Bind
    $psi.EnvironmentVariables['WMS_MIGRATIONS_DIR'] = $MigrationsDir
    $psi.EnvironmentVariables['WMS_ENABLE_WRITES'] = if ($ReadOnlyMode) { 'false' } else { 'true' }
    $psi.EnvironmentVariables['RUST_LOG'] = 'wms_server=info'
    [System.Diagnostics.Process]::Start($psi)
}

# Runs wms-server.exe synchronously and returns its exit code. Used for the
# one-shot modes (--migrate, --bootstrap-admin) that never bind.
function Invoke-ServerOnce {
    param([string]$Exe, [string]$Url, [string[]]$ServerArgs = @(), [hashtable]$ExtraEnv = @{})
    $psi = [System.Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = $Exe
    $psi.WorkingDirectory = $root
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.WindowStyle = [System.Diagnostics.ProcessWindowStyle]::Hidden
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.EnvironmentVariables['WMS_DATABASE_URL'] = $Url
    $psi.EnvironmentVariables['WMS_MIGRATIONS_DIR'] = Join-Path $root 'db\migrations'
    $psi.EnvironmentVariables['RUST_LOG'] = 'wms_server=info'
    foreach ($k in $ExtraEnv.Keys) { $psi.EnvironmentVariables[$k] = $ExtraEnv[$k] }
    foreach ($a in $ServerArgs) { $psi.ArgumentList.Add($a) }
    $p = [System.Diagnostics.Process]::Start($psi)
    $stdout = $p.StandardOutput.ReadToEndAsync()
    $stderr = $p.StandardError.ReadToEndAsync()
    $p.WaitForExit()
    $text = ($stdout.Result + $stderr.Result).Trim()
    if ($text) { $text -split "`n" | ForEach-Object { Write-Note $_ } }
    return $p.ExitCode
}

# ---------------------------------------------------------------------------
# commands
# ---------------------------------------------------------------------------

function Invoke-Doctor {
    Write-Step 'doctor'
    $blocking = 0
    $pgBin = Find-PgBin
    if ($pgBin) { Write-Ok "PostgreSQL bin: $pgBin" }
    else {
        Write-Bad 'PostgreSQL not found (looked in $env:PGBIN, C:\Program Files\PostgreSQL\{17,18}\bin, PATH). Install PostgreSQL 17, then run doctor again.'
        $blocking++
    }
    if (Test-PgRunning $pgBin) { Write-Ok "PostgreSQL is accepting connections on 127.0.0.1:$Port" }
    else { Write-Note "PostgreSQL is not running on port $Port - run: wms.ps1 db init (it starts the cluster)" }

    if (Test-Path (Join-Path $PgData 'PG_VERSION')) { Write-Ok "cluster data directory: $PgData" }
    else { Write-Note "no cluster at $PgData yet - run: wms.ps1 db init" }

    if (Get-Command cargo.exe -ErrorAction SilentlyContinue) { Write-Ok "cargo: $((Get-Command cargo.exe).Source)" }
    else { Write-Bad 'cargo not found - install Rust from https://rustup.rs'; $blocking++ }

    if (Get-Command python.exe -ErrorAction SilentlyContinue) { Write-Ok "python: $((Get-Command python.exe).Source)" }
    else { Write-Note 'python not found (only scripts/seed-sample-project.py and scripts/verify-api.py need it)' }

    $serverExe = Join-Path $targetRoot 'debug\wms-server.exe'
    if (Test-Path $serverExe) { Write-Ok "debug server built: $serverExe" }
    else { Write-Note 'server not built yet - run: wms.ps1 up (it builds first)' }

    if ($blocking -eq 0) {
        Write-Host ''
        Write-Host 'Nothing blocking. Next: wms.ps1 up' -ForegroundColor Green
    } else {
        Write-Host ''
        Write-Bad "$blocking blocking problem(s). Fix those first."
        exit 1
    }
}

function Invoke-Db {
    param([string]$Action)
    if (-not $Action) { throw 'db needs an action: wms.ps1 db init | status | stop' }
    $pgBin = Find-PgBin
    if (-not $pgBin) { throw 'PostgreSQL not found. Install PostgreSQL 17, then run wms.ps1 doctor.' }
    $pgCtl = Join-Path $pgBin 'pg_ctl.exe'

    if ($Action -eq 'status') {
        if (Test-PgRunning $pgBin) { Write-Ok "PostgreSQL is running on 127.0.0.1:$Port (data: $PgData)" }
        else { Write-Note "PostgreSQL is not running on port $Port (data: $PgData)" }
        return
    }

    if ($Action -eq 'stop') {
        if (-not (Test-PgRunning $pgBin)) { Write-Note 'not running'; return }
        $proc = Start-Process -FilePath $pgCtl `
            -ArgumentList @('-D', $PgData, 'stop') `
            -WindowStyle Hidden -PassThru
        if (-not $proc.WaitForExit(60000)) { throw 'pg_ctl stop did not exit within 60 seconds' }
        if ($proc.ExitCode -ne 0) { throw "pg_ctl stop failed with exit code $($proc.ExitCode)" }
        Write-Ok 'cluster stopped'
        return
    }

    # init: create the cluster when there is none, start it when it is down,
    # make sure the wms database exists. Each step is a no-op when already done.
    if (Test-Path (Join-Path $PgData 'PG_VERSION')) {
        Write-Note "cluster already initialised at $PgData"
    } else {
        if (Test-Path $PgData) { throw "The directory $PgData exists but is not a cluster (no PG_VERSION). Refusing to initdb into it." }
        New-Item -ItemType Directory -Path $PgData -Force | Out-Null
        $pwfile = Join-Path $env:TEMP 'wms-pg-pw.txt'
        Set-Content -Path $pwfile -Value 'wms' -NoNewline
        try {
            & (Join-Path $pgBin 'initdb.exe') -D $PgData -U wms -A scram-sha-256 "--pwfile=$pwfile" --encoding=UTF8 --locale=C
        } finally { Remove-Item $pwfile -Force -ErrorAction SilentlyContinue }
        if ($LASTEXITCODE -ne 0) { throw "initdb failed with exit code $LASTEXITCODE" }
        # The same two settings the CI runner writes: the dev port and UTC.
        Add-Content -Path (Join-Path $PgData 'postgresql.conf') -Value "port = $Port`ntimezone = 'UTC'"
        Write-Ok "cluster initialised at $PgData (port $Port)"
    }

    if (Test-PgRunning $pgBin) {
        Write-Note 'cluster is already running'
    } else {
        # The log must NOT live inside PGDATA: crash recovery fsyncs the data
        # directory and cannot reopen a file the postmaster holds open. That
        # produced a "sharing violation", killed the startup process and left
        # every later start failing. Keep it beside the data directory.
        $log = "$PgData.log"
        $ctlOut = "$PgData.ctl.log"
        # pg_ctl start returns once postgres.exe is up; the server keeps running on
        # its own. WaitForExit is on pg_ctl, never on its postgres.exe descendant.
        $proc = Start-Process -FilePath $pgCtl `
            -ArgumentList @('-D', $PgData, '-l', $log, 'start') `
            -WindowStyle Hidden -PassThru `
            -RedirectStandardOutput $ctlOut `
            -RedirectStandardError "$ctlOut.err"
        if (-not $proc.WaitForExit(60000)) { throw 'pg_ctl start did not exit within 60 seconds' }
        if ($proc.ExitCode -ne 0) {
            Get-Content $log -ErrorAction SilentlyContinue | Select-Object -Last 20 | ForEach-Object { Write-Note $_ }
            throw "pg_ctl start failed with exit code $($proc.ExitCode)"
        }
        Write-Ok 'cluster started'
    }

    # createdb fails when the database already exists; that is the idempotent case.
    $env:PGPASSWORD = 'wms'
    $createdb = Join-Path $pgBin 'createdb.exe'
    & $createdb -h 127.0.0.1 -p $Port -U wms wms 2>&1 | ForEach-Object { Write-Note "$_" }
    Write-Ok "database wms is present on 127.0.0.1:$Port"
    Write-Note 'next: wms.ps1 up'
}

function Ensure-ServerBuilt {
    param([switch]$Skip)
    $serverExe = Join-Path $targetRoot 'debug\wms-server.exe'
    if ($Skip -and (Test-Path $serverExe)) { return $serverExe }
    Write-Step 'building wms-server + wms-desktop (debug)'
    # The repository's RAM rule: two jobs at a time.
    $env:CARGO_BUILD_JOBS = '2'
    & cargo build --manifest-path (Join-Path $root 'rust\Cargo.toml') -p wms-server -p wms-desktop
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
    return $serverExe
}

function Invoke-Migrate {
    $serverExe = Join-Path $targetRoot 'debug\wms-server.exe'
    if (-not (Test-Path $serverExe)) { $serverExe = Ensure-ServerBuilt }
    Write-Step 'migrate'
    $code = Invoke-ServerOnce -Exe $serverExe -Url (Get-DevUrl) -ServerArgs @('--migrate')
    if ($code -ne 0) { throw "wms-server --migrate exited with code $code" }
    Write-Ok 'schema is up to date'
}

function New-BootstrapAdmin {
    param([string]$ServerExe)
    $password = $env:WMS_BOOTSTRAP_PASSWORD
    if ([string]::IsNullOrWhiteSpace($password)) {
        $secure = Read-Host -Prompt 'Password for the first Admin (app login)' -AsSecureString
        $password = [System.Net.NetworkCredential]::new('', $secure).Password
    }
    if ([string]::IsNullOrWhiteSpace($password)) { throw 'No password given for the first Admin.' }
    Write-Step "creating the first Admin ($AdminUsername)"
    $code = Invoke-ServerOnce -Exe $ServerExe -Url (Get-DevUrl) -ServerArgs @('--bootstrap-admin', $AdminUsername) `
        -ExtraEnv @{ WMS_BOOTSTRAP_PASSWORD = $password }
    if ($code -eq 3) {
        # Exit 3 is the bootstrap's own refusal: the database is not empty. That is
        # the normal state of every machine after the first run, so it is a note.
        Write-Note 'an Admin already exists - nothing to create'
        return $false
    }
    if ($code -ne 0) { throw "wms-server --bootstrap-admin exited with code $code" }
    Write-Ok "Admin '$AdminUsername' created. Sign in with it in the desktop app."
    return $true
}

function Get-DevStatePath { Join-Path $env:TEMP 'wms-dev-state.json' }

function Invoke-Up {
    $serverExe = Join-Path $targetRoot 'debug\wms-server.exe'
    $desktopExe = Join-Path $targetRoot 'debug\wms-desktop.exe'
    if ($SkipBuild -and -not ((Test-Path $serverExe) -and (Test-Path $desktopExe))) {
        throw '-SkipBuild was given but the debug binaries are missing. Run wms.ps1 up once without it.'
    }

    # 1. PostgreSQL: init on first run, start when down. No-op when already up.
    Invoke-Db -Action 'init'

    # 2. Build (unless skipped). The RAM rule is applied inside Ensure-ServerBuilt.
    if (-not $SkipBuild) { Ensure-ServerBuilt | Out-Null }

    # 3. Migrate + first Admin. The bootstrap exits 3 when an Admin exists, which
    #    New-BootstrapAdmin turns into a note, so 'up' is safe to repeat.
    Invoke-Migrate
    New-BootstrapAdmin -ServerExe $serverExe | Out-Null

    # 4. Start the server, wait for /readyz, then the desktop.
    Write-Step "starting server on http://$Bind"
    $server = Start-WmsServer -Exe $serverExe -Url (Get-DevUrl) -MigrationsDir (Join-Path $root 'db\migrations') `
        -ReadOnlyMode:$ReadOnly
    if (-not (Wait-Ready -Process $server -Url "http://$Bind/readyz")) {
        if (-not $server.HasExited) { Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue }
        throw "The server did not become ready at http://$Bind. Run wms.ps1 migrate to see its output."
    }
    Write-Ok "server ready (PID $($server.Id))"

    $env:WMS_API_URL = "http://$Bind"
    $desktop = Start-Process -FilePath $desktopExe -WorkingDirectory (Split-Path -Parent $desktopExe) `
        -WindowStyle Hidden -PassThru
    $state = [ordered]@{
        serverPid = $server.Id
        desktopPid = $desktop.Id
        apiUrl = "http://$Bind"
        startedAt = (Get-Date).ToString('o')
    }
    $state | ConvertTo-Json | Set-Content -LiteralPath (Get-DevStatePath) -Encoding UTF8
    Write-Ok "desktop started (PID $($desktop.Id))"
    Write-Host ''
    Write-Host "Up. API http://$Bind - stop with: wms.ps1 down" -ForegroundColor Green
}

function Invoke-Down {
    Write-Step 'down'
    $statePath = Get-DevStatePath
    if (-not (Test-Path $statePath)) { Write-Note 'no running dev session recorded'; return }
    $state = Get-Content -LiteralPath $statePath -Raw | ConvertFrom-Json
    foreach ($id in @($state.desktopPid, $state.serverPid)) {
        if (-not $id) { continue }
        $p = Get-Process -Id $id -ErrorAction SilentlyContinue
        if ($p -and $p.ProcessName -like 'wms-*') { Stop-Process -Id $id -Force -ErrorAction SilentlyContinue }
    }
    Remove-Item -LiteralPath $statePath -Force -ErrorAction SilentlyContinue
    Write-Ok 'server and desktop stopped (PostgreSQL is left running - wms.ps1 db stop stops it)'
}

function Invoke-Seed {
    $serverExe = Join-Path $targetRoot 'debug\wms-server.exe'
    if (-not (Test-Path $serverExe)) { $serverExe = Ensure-ServerBuilt }
    if (-not (Test-PgRunning (Find-PgBin))) { throw 'PostgreSQL is not running. Run wms.ps1 db init first.' }
    Invoke-Migrate
    $created = New-BootstrapAdmin -ServerExe $serverExe
    if ($created) {
        Write-Note 'the sample project is seeded through the API and needs the server. Run wms.ps1 up, then wms.ps1 seed again.'
        return
    }
    if (-not $env:WMS_PASSWORD) {
        $secure = Read-Host -Prompt "Password for '$AdminUsername' (used by the seed script)" -AsSecureString
        $env:WMS_PASSWORD = [System.Net.NetworkCredential]::new('', $secure).Password
    }
    if (-not (Test-PgRunning (Find-PgBin))) { throw 'unreachable' }
    Write-Step 'seeding the sample project through the API'
    $env:WMS_USERNAME = $AdminUsername
    & python (Join-Path $root 'scripts\seed-sample-project.py')
    if ($LASTEXITCODE -ne 0) { throw "seed-sample-project.py exited with code $LASTEXITCODE" }
    Write-Ok "sample project seeded. Open the desktop app and pick SAMPLE-<today>."
}

function Invoke-Test {
    Write-Step 'test (fmt, check, test, clippy - same gate as CI, no smoke)'
    if (-not (Test-PgRunning (Find-PgBin))) { throw 'PostgreSQL is not running. Run wms.ps1 db init first.' }
    $env:WMS_TEST_CONNECTION = "Host=127.0.0.1;Port=$Port;Database=wms;Username=wms;Password=wms"
    $env:CARGO_BUILD_JOBS = '2'
    Push-Location $root
    try {
        & cargo fmt --manifest-path (Join-Path $root 'rust\Cargo.toml') --all -- --check
        if ($LASTEXITCODE -ne 0) { throw 'cargo fmt --check failed' }
        & cargo check --manifest-path (Join-Path $root 'rust\Cargo.toml') --workspace --all-targets
        if ($LASTEXITCODE -ne 0) { throw 'cargo check failed' }
        & cargo test --manifest-path (Join-Path $root 'rust\Cargo.toml') --workspace -j 2
        if ($LASTEXITCODE -ne 0) { throw 'cargo test failed' }
        & cargo clippy --manifest-path (Join-Path $root 'rust\Cargo.toml') --workspace --all-targets -- -D warnings
        if ($LASTEXITCODE -ne 0) { throw 'cargo clippy failed' }
    } finally { Pop-Location }
    Write-Ok 'gate passed'
}

# ---------------------------------------------------------------------------
# dispatch
# ---------------------------------------------------------------------------

switch ($Command) {
    'doctor' { Invoke-Doctor }
    'db' { Invoke-Db -Action $DbAction }
    'migrate' { Invoke-Migrate }
    'up' { Invoke-Up }
    'down' { Invoke-Down }
    'seed' { Invoke-Seed }
    'test' { Invoke-Test }
}
