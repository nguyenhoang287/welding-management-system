<#
.SYNOPSIS
    Build, test and run the desktop client against the API, from one command.

.DESCRIPTION
    The browser client has been retired. This script starts WMS.Server, waits for
    health, then starts the Windows desktop app. Ctrl+C stops both process trees.

.EXAMPLE
    .\scripts\dev-fast.ps1
    .\scripts\dev-fast.ps1 -SkipTests
#>
[CmdletBinding()]
param(
    [switch]$SkipTests,
    [int]$ServerPort = 5232
)

$ErrorActionPreference = 'Stop'

# P5-S3 (01/12/2026): the .NET desktop/server are archived. This dev loop is kept
# for anyone explicitly restoring the rollback source; production now uses the
# Rust server and Rust desktop (rust/scripts/*).
$archive = Join-Path (Split-Path -Parent $PSScriptRoot) 'archive\dotnet-20261130'
if (Test-Path -LiteralPath $archive) {
    Write-Host 'The .NET source is archived under archive/dotnet-20261130; use the Rust scripts instead.' -ForegroundColor Yellow
    return
}

$root = Split-Path -Parent $PSScriptRoot
$dotnet = Join-Path $env:LOCALAPPDATA 'Microsoft\dotnet\dotnet.exe'
if (-not (Test-Path $dotnet)) { $dotnet = 'dotnet' }

Write-Host "Building..." -ForegroundColor Cyan
& $dotnet build (Join-Path $root 'WMS.sln') -c Release --nologo
if ($LASTEXITCODE -ne 0) { throw "The build failed." }

if (-not $SkipTests) {
    Write-Host "Testing..." -ForegroundColor Cyan
    & $dotnet test (Join-Path $root 'WMS.sln') -c Release --no-build --nologo
    if ($LASTEXITCODE -ne 0) { throw "The tests failed." }
}

$serverUrl = "http://127.0.0.1:$ServerPort"
$env:ASPNETCORE_ENVIRONMENT = 'Development'

Write-Host "Starting the server on $serverUrl ..." -ForegroundColor Cyan

function Stop-Tree([System.Diagnostics.Process]$process) {
    if (-not $process -or $process.HasExited) { return }
    taskkill /PID $process.Id /T /F *> $null
    if (-not $process.HasExited) { Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue }
}

$serverOut = Join-Path $env:TEMP 'wms-dev-server.out'
$serverErr = Join-Path $env:TEMP 'wms-dev-server.err'
$server = Start-Process -FilePath $dotnet `
    -ArgumentList "run --project `"$root\src\WMS.Server\WMS.Server.csproj`" -c Release --no-build --no-launch-profile --urls $serverUrl" `
    -RedirectStandardOutput $serverOut -RedirectStandardError $serverErr -PassThru -NoNewWindow

$ready = $false
for ($i = 0; $i -lt 40; $i++) {
    Start-Sleep -Milliseconds 500
    try {
        $response = Invoke-WebRequest "$serverUrl/healthz" -UseBasicParsing -TimeoutSec 2 -ErrorAction Stop
        if ($response.StatusCode -eq 200) { $ready = $true; break }
    }
    catch { }
}

if (-not $ready) {
    Stop-Tree $server
    Write-Host "The server did not come up. Its log:" -ForegroundColor Red
    Get-Content $serverErr -ErrorAction SilentlyContinue | Select-Object -Last 20
    throw "The server did not start."
}
Write-Host "The server is up." -ForegroundColor Green

Write-Host "Starting the desktop client..." -ForegroundColor Cyan
$desktopOut = Join-Path $env:TEMP 'wms-dev-desktop.out'
$desktopErr = Join-Path $env:TEMP 'wms-dev-desktop.err'
$desktop = Start-Process -FilePath (Join-Path $root 'src\WMS.Desktop\bin\Release\net10.0-windows10.0.17763.0\WMS.exe') `
    -RedirectStandardOutput $desktopOut -RedirectStandardError $desktopErr -PassThru

Write-Host ""
Write-Host "Server:  $serverUrl" -ForegroundColor Green
Write-Host "Desktop: src\WMS.Desktop\bin\Release\net10.0-windows10.0.17763.0\WMS.exe" -ForegroundColor Green
Write-Host ""
Write-Host "The first administrator is created by hand, once:" -ForegroundColor Yellow
Write-Host "  dotnet run --project src/WMS.Server -- --create-admin --username <name> --password <password>"
Write-Host ""
Write-Host "Press Ctrl+C to stop the server." -ForegroundColor Cyan

try {
    while ($true) {
        Start-Sleep -Seconds 1
        if ($server.HasExited) { Write-Host "The server stopped." -ForegroundColor Red; break }
        if ($desktop.HasExited) { Write-Host "The desktop client stopped." -ForegroundColor Yellow; }
    }
}
finally {
    Stop-Tree $desktop
    Stop-Tree $server
}
