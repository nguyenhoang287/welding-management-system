<#
.SYNOPSIS
    Build, test and run the whole thing, from one command.

.DESCRIPTION
    The development loop for a two-project system: the server on one port, the
    web client on another, and the client pointed at the server. Running the two
    by hand is four terminals and a remembered port; running them from one
    script is one terminal and no remembering.

    It starts the server, waits for it to answer, starts the web client, and
    opens a browser at the sign-in screen. Ctrl+C stops both.

.EXAMPLE
    .\scripts\dev-fast.ps1
    .\scripts\dev-fast.ps1 -NoBrowser
    .\scripts\dev-fast.ps1 -SkipTests
#>
[CmdletBinding()]
param(
    [switch]$NoBrowser,
    [switch]$SkipTests,
    [int]$ServerPort = 5232,
    [int]$WebPort = 5281
)

$ErrorActionPreference = 'Stop'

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

# The server is started with --no-launch-profile so that the URL is the one
# asked for here, not the one in launchSettings.json. The client is told where
# the server is through its own appsettings.Development.json.
#
# The environment is set EXPLICITLY. Without it the server runs as Production,
# reads no development settings, and answers every cross-origin call from the
# browser with a refusal the console does not explain.
$serverUrl = "http://127.0.0.1:$ServerPort"
$webUrl = "http://127.0.0.1:$WebPort"

$env:ASPNETCORE_ENVIRONMENT = 'Development'

Write-Host "Starting the server on $serverUrl ..." -ForegroundColor Cyan
$serverOut = Join-Path $env:TEMP 'wms-dev-server.out'
$serverErr = Join-Path $env:TEMP 'wms-dev-server.err'
$server = Start-Process -FilePath $dotnet `
    -ArgumentList "run --project `"$root\src\WMS.Server\WMS.Server.csproj`" -c Release --no-build --no-launch-profile --urls $serverUrl" `
    -RedirectStandardOutput $serverOut -RedirectStandardError $serverErr -PassThru -NoNewWindow

# Wait for the server to answer before starting the client: a client that loads
# before the server is up shows an error the user would blame on the app.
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
    if (-not $server.HasExited) { Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue }
    Write-Host "The server did not come up. Its log:" -ForegroundColor Red
    Get-Content $serverErr -ErrorAction SilentlyContinue | Select-Object -Last 20
    throw "The server did not start."
}
Write-Host "The server is up." -ForegroundColor Green

Write-Host "Starting the web client on $webUrl ..." -ForegroundColor Cyan
$webOut = Join-Path $env:TEMP 'wms-dev-web.out'
$webErr = Join-Path $env:TEMP 'wms-dev-web.err'
$web = Start-Process -FilePath $dotnet `
    -ArgumentList "run --project `"$root\src\WMS.Web\WMS.Web.csproj`" -c Release --no-build --no-launch-profile --urls $webUrl" `
    -RedirectStandardOutput $webOut -RedirectStandardError $webErr -PassThru -NoNewWindow

if (-not $NoBrowser) {
    Start-Sleep -Seconds 4
    Start-Process $webUrl
}

Write-Host ""
Write-Host "Server:  $serverUrl" -ForegroundColor Green
Write-Host "Web:     $webUrl" -ForegroundColor Green
Write-Host ""
Write-Host "The first administrator is created by hand, once:" -ForegroundColor Yellow
Write-Host "  dotnet run --project src/WMS.Server -- --create-admin --username <name> --password <password>"
Write-Host ""
Write-Host "Press Ctrl+C to stop both." -ForegroundColor Cyan

try {
    while ($true) {
        Start-Sleep -Seconds 1
        if ($server.HasExited) { Write-Host "The server stopped." -ForegroundColor Red; break }
        if ($web.HasExited) { Write-Host "The web client stopped." -ForegroundColor Red; break }
    }
}
finally {
    foreach ($process in @($web, $server)) {
        if ($process -and -not $process.HasExited) {
            Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
        }
    }
}
