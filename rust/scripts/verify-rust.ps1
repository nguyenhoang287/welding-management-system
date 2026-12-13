param(
    [ValidateSet('Debug', 'Release')]
    [string]$Configuration = 'Release',
    [switch]$SkipSmoke
)

# The Rust-only gate uses the same smoke CLI as local development.
# Database tests must run against a real PostgreSQL, so WMS_TEST_CONNECTION is
# mandatory — a skipped probe is not a passing gate.
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
if ([string]::IsNullOrWhiteSpace($env:WMS_TEST_CONNECTION)) {
    throw 'WMS_TEST_CONNECTION is required so the database probes and the smoke server use the same PostgreSQL cluster.'
}
$manifest = Join-Path $root 'rust\Cargo.toml'
$previousJobs = $env:CARGO_BUILD_JOBS
$previousRustUrl = $env:WMS_RUST_URL
$previousApiUrl = $env:WMS_API_URL
$env:CARGO_BUILD_JOBS = '2'
Push-Location $root
$server = $null
try {
    & cargo fmt --manifest-path $manifest --all -- --check
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    & cargo check --manifest-path $manifest --workspace --all-targets
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    & cargo clippy --manifest-path $manifest --workspace --all-targets -- -D warnings
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    & cargo test --manifest-path $manifest --workspace
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    $profile = $Configuration.ToLowerInvariant()
    $buildArgs = @('build', '--manifest-path', $manifest, '-p', 'wms-server', '-p', 'wms-manager', '-p', 'wms-desktop')
    if ($Configuration -eq 'Release') { $buildArgs += '--release' }
    & cargo @buildArgs
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    if (-not $SkipSmoke) {
        if ([string]::IsNullOrWhiteSpace($env:WMS_PASSWORD)) {
            throw 'WMS_PASSWORD is required for the authenticated Rust smoke tests. Use an authorized test account; no password is embedded.'
        }
        # The smoke server owns 5233 for this gate. Refuse an unknown listener
        # instead of killing a process this script did not start.
        # Honour CARGO_TARGET_DIR: the repo rule builds outside the working
        # tree, so the binary is not under rust\target.
        $targetRoot = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'rust\target' }
        $expected = Join-Path $targetRoot "$profile\wms-server.exe"
        $listeners = @(Get-NetTCPConnection -LocalPort 5233 -State Listen -ErrorAction SilentlyContinue)
        foreach ($connection in $listeners) {
            $owner = Get-Process -Id $connection.OwningProcess -ErrorAction SilentlyContinue
            if ($owner -and $owner.Path -ne $expected) {
                throw "Port 5233 is held by PID $($connection.OwningProcess), not this Rust server build."
            }
            if ($owner) { Stop-Process -Id $owner.Id -Force }
        }
        # ProcessStartInfo works on Windows PowerShell 5.1 as well as pwsh;
        # Start-Process -Environment is 7-only and would break the local gate
        # on the same machines this script is meant to certify.
        . (Join-Path $PSScriptRoot 'ConnectionString.ps1')
        $databaseUrl = ConvertTo-PostgresUrl -InputText $env:WMS_TEST_CONNECTION
        $psi = [System.Diagnostics.ProcessStartInfo]::new()
        $psi.FileName = $expected
        $psi.WorkingDirectory = $root
        $psi.UseShellExecute = $false
        $psi.CreateNoWindow = $true
        $psi.WindowStyle = [System.Diagnostics.ProcessWindowStyle]::Hidden
        $psi.EnvironmentVariables['WMS_DATABASE_URL'] = $databaseUrl
        $psi.EnvironmentVariables['WMS_BIND'] = '127.0.0.1:5233'
        $psi.EnvironmentVariables['WMS_MIGRATIONS_DIR'] = (Join-Path $root 'db\migrations')
        $psi.EnvironmentVariables['WMS_ENABLE_WRITES'] = 'true'
        $psi.EnvironmentVariables['RUST_LOG'] = 'wms_server=info'
        # The two subcommands read different URL variables. Pin both to this
        # process so a developer's exported API URL cannot redirect parity.
        $env:WMS_RUST_URL = 'http://127.0.0.1:5233'
        $env:WMS_API_URL = $env:WMS_RUST_URL
        $server = [System.Diagnostics.Process]::Start($psi)
        $ready = $false
        for ($i = 0; $i -lt 100; $i++) {
            if ($server.HasExited) { break }
            Start-Sleep -Milliseconds 200
            try {
                $response = Invoke-WebRequest 'http://127.0.0.1:5233/readyz' -UseBasicParsing -TimeoutSec 1 -ErrorAction Stop
                if ($response.StatusCode -eq 200) { $ready = $true; break }
            } catch {}
        }
        if (-not $ready) { throw 'Rust server did not become ready for the smoke tests.' }

        # CI checks the read-only catalogue. This instance also mounts writes.
        & python (Join-Path $root 'scripts\verify-api.py') $env:WMS_RUST_URL --check-docs
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        & cargo run --manifest-path $manifest -p wms-smoke -- parity
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        & cargo run --manifest-path $manifest -p wms-smoke -- idempotency
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }

    # The binaries above were built from this tree in one Cargo invocation.
    & (Join-Path $root 'rust\scripts\build-rust-release.ps1') -Configuration $profile -SkipBuild
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    Write-Host 'Rust-only gate passed; no .NET SDK or runtime is required.'
}
finally {
    $env:CARGO_BUILD_JOBS = $previousJobs
    $env:WMS_RUST_URL = $previousRustUrl
    $env:WMS_API_URL = $previousApiUrl
    if ($server -and -not $server.HasExited) {
        Stop-Process -Id $server.Id -Force -ErrorAction SilentlyContinue
    }
    Pop-Location
}
