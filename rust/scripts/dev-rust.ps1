# Build and run the Rust server and desktop against the local development database.
# The console stays hidden; health failures report the paths to the captured logs.
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [string]$Bind = '127.0.0.1:5233',
    [string]$DatabaseUrl = '',
    [switch]$EnableWrites,
    # Separate from -EnableWrites: report downloads may record exports while
    # business writes stay disabled.
    [switch]$EnableExportLogging
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$stateDir = Join-Path $env:TEMP ('wms-rust-dev-' + [Guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Path $stateDir | Out-Null
$statePath = Join-Path $stateDir 'state.json'
$serverPid = $null
$desktopPid = $null

if ([string]::IsNullOrWhiteSpace($DatabaseUrl)) {
    $DatabaseUrl = $env:WMS_DATABASE_URL
}
if ([string]::IsNullOrWhiteSpace($DatabaseUrl)) {
    $DatabaseUrl = $env:WMS_TEST_CONNECTION
}
if ([string]::IsNullOrWhiteSpace($DatabaseUrl)) {
    $DatabaseUrl = 'postgres://wms:wms@127.0.0.1:5433/wms'
}

if (-not $SkipBuild) {
    & cargo build --manifest-path (Join-Path $root 'rust\Cargo.toml') -p wms-server -p wms-desktop
    if ($LASTEXITCODE -ne 0) { throw 'Rust build failed.' }
}

$server = Join-Path $root 'rust\target\debug\wms-server.exe'
$desktop = Join-Path $root 'rust\target\debug\wms-desktop.exe'
foreach ($path in @($server, $desktop)) {
    if (-not (Test-Path -LiteralPath $path)) { throw "Missing Rust binary: $path" }
}

$env:WMS_DATABASE_URL = $DatabaseUrl
$env:WMS_BIND = $Bind
$env:WMS_MIGRATIONS_DIR = Join-Path $root 'db\migrations'
$env:WMS_ENABLE_WRITES = if ($EnableWrites) { 'true' } else { 'false' }
$env:WMS_ENABLE_EXPORT_LOGGING = if ($EnableExportLogging) { 'true' } else { 'false' }
$env:RUST_LOG = 'wms_server=info,tower_http=info'
$serverOut = Join-Path $stateDir 'server.out.log'
$serverErr = Join-Path $stateDir 'server.err.log'
$desktopOut = Join-Path $stateDir 'desktop.out.log'
$desktopErr = Join-Path $stateDir 'desktop.err.log'

$serverProcess = Start-Process -FilePath $server `
    -WorkingDirectory $root `
    -WindowStyle Hidden `
    -RedirectStandardOutput $serverOut `
    -RedirectStandardError $serverErr `
    -PassThru
$serverPid = $serverProcess.Id

$state = [ordered]@{
    root = $root
    serverPid = $serverPid
    desktopPid = $desktopPid
    server = $server
    desktop = $desktop
    apiUrl = "http://$Bind"
    writesEnabled = [bool]$EnableWrites
    exportLoggingEnabled = [bool]$EnableExportLogging
    stateDir = $stateDir
}
$state | ConvertTo-Json | Set-Content -LiteralPath $statePath -Encoding UTF8

$ready = $false
for ($i = 0; $i -lt 100; $i++) {
    Start-Sleep -Milliseconds 200
    if ($serverProcess.HasExited) { break }
    try {
        $response = Invoke-WebRequest "http://$Bind/readyz" -UseBasicParsing -TimeoutSec 1 -ErrorAction Stop
        if ($response.StatusCode -eq 200) { $ready = $true; break }
    } catch {}
}
if (-not $ready) {
    Write-Host 'Rust server did not become ready. Logs:' -ForegroundColor Red
    Get-Content -LiteralPath $serverOut -ErrorAction SilentlyContinue | Select-Object -Last 30
    Get-Content -LiteralPath $serverErr -ErrorAction SilentlyContinue | Select-Object -Last 30
    if (-not $serverProcess.HasExited) {
        & taskkill.exe /PID $serverPid /T /F
    }
    throw "Rust server did not become ready at http://$Bind"
}

$env:WMS_API_URL = "http://$Bind"
$desktopProcess = Start-Process -FilePath $desktop `
    -WorkingDirectory (Split-Path -Parent $desktop) `
    -WindowStyle Hidden `
    -RedirectStandardOutput $desktopOut `
    -RedirectStandardError $desktopErr `
    -PassThru
$desktopPid = $desktopProcess.Id
$state.desktopPid = $desktopPid
$state | ConvertTo-Json | Set-Content -LiteralPath $statePath -Encoding UTF8

Write-Host "Rust server: http://$Bind (PID $serverPid)" -ForegroundColor Green
Write-Host "Rust desktop: PID $desktopPid" -ForegroundColor Green
Write-Host "Logs: $stateDir" -ForegroundColor Green

try {
    while (-not $serverProcess.HasExited) {
        Start-Sleep -Seconds 1
    }
    Write-Host "Rust server stopped with code $($serverProcess.ExitCode)." -ForegroundColor Yellow
}
finally {
    foreach ($id in @($desktopPid, $serverPid)) {
        if (-not $id) { continue }
        $process = Get-Process -Id $id -ErrorAction SilentlyContinue
        if ($process) { & taskkill.exe /PID $id /T /F }
    }
}
