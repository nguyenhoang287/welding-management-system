#!/usr/bin/env pwsh
# Build MOT BAN DUY NHAT: dist\server\WMS.Admin.exe (self-contained, khong can
# cai .NET). WMS.Server nam trong thu mục con wms-server\ do panel quan ly:
#   - Panel khoi dong => TU DONG bat WMS.Server (AutoStartServer = true).
#   - Bat/tat lai server: trang Server cua panel (xac nhan 2 lan bam).
#   - ExePath la duong dan TUONG DOI => copy ca thu muc dist\server\ di dau
#     may nao cung chay.
$ErrorActionPreference = 'Stop'
$dotnet = Join-Path $env:LOCALAPPDATA 'Microsoft\dotnet\dotnet.exe'
if (-not (Test-Path $dotnet)) { $dotnet = 'dotnet' }
$root = Split-Path -Parent $PSScriptRoot
$legacy = Join-Path $root 'archive\dotnet-20261130'
$out = Join-Path $root 'dist\server'

if (Test-Path $out) { Remove-Item $out -Recurse -Force }

Write-Host '== Step 1/2: publish WMS.Admin (panel - entry duy nhất)...'
& $dotnet publish (Join-Path $legacy 'src\WMS.Admin\WMS.Admin.csproj') `
    -c Release -r win-x64 --self-contained true `
    -p:PublishSingleFile=true -p:IncludeNativeLibrariesForSelfExtract=true `
    -o $out
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host '== Step 2/2: publish WMS.Server vao wms-server\ (payload do panel dieu khien)...'
& $dotnet publish (Join-Path $legacy 'src\WMS.Server\WMS.Server.csproj') `
    -c Release -r win-x64 --self-contained true `
    -p:PublishSingleFile=true -p:IncludeNativeLibrariesForSelfExtract=true `
    -o (Join-Path $out 'wms-server')
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

# Cau hinh: ExePath tuong doi + tu dong bat server cung panel.
$panelSettings = Join-Path $out 'appsettings.json'
$json = Get-Content $panelSettings -Raw | ConvertFrom-Json
$json.WmsControl.ExePath = 'wms-server\WMS.Server.exe'
if (-not ($json.WmsControl.PSObject.Properties.Name -contains 'AutoStartServer')) {
    $json.WmsControl | Add-Member NoteProperty AutoStartServer $true
} else {
    $json.WmsControl.AutoStartServer = $true
}

# Urls: ban publish KHONG duoc tu mo cong ra LAN. 0.0.0.0 voi HTTP la mat khau
# admin di tren mang o dang ro; panel tu choi khoi dong voi cau hinh do (xem
# PanelBindingPolicy). Chi ghi lai khi file dang thieu hoac con gia tri cu —
# mot cau hinh HTTPS/LAN do nguoi van hanh dat thi giu nguyen.
$urlsProperty = $json.PSObject.Properties.Name -contains 'Urls'
if (-not $urlsProperty -or [string]::IsNullOrWhiteSpace([string]$json.Urls) -or ([string]$json.Urls) -eq 'http://0.0.0.0:5240') {
    if (-not $urlsProperty) {
        $json | Add-Member NoteProperty Urls 'http://127.0.0.1:5240'
    } else {
        $json.Urls = 'http://127.0.0.1:5240'
    }
}
if ($json.PSObject.Properties.Name -contains 'Admin' -and
    -not ($json.Admin.PSObject.Properties.Name -contains 'AllowRemoteHttp')) {
    $json.Admin | Add-Member NoteProperty AllowRemoteHttp $false
}
$json | ConvertTo-Json -Depth 10 | Set-Content $panelSettings -Encoding UTF8

Write-Host ''
Write-Host 'DONE. Mot ban duy nhat tai dist\server\:'
Get-ChildItem $out -File |
    ForEach-Object { Write-Host ('  ' + $_.Name + '  (' + [math]::Round($_.Length / 1MB, 1) + ' MB)') }
Write-Host '  wms-server\  (WMS.Server - do panel dieu khien, khong can cham)'
Write-Host ''
Write-Host 'Cach dung: chay dist\server\WMS.Admin.exe => panel len tren 127.0.0.1:5240 va WMS.Server tu bat (5232).'
Write-Host 'Muon mo panel cho may khac trong LAN: bind HTTPS (cert hoac reverse proxy) roi doi Urls —'
Write-Host 'panel TU CHOI khoi dong voi HTTP ra ngoai loopback tru khi Admin:AllowRemoteHttp = true.'
Write-Host 'Copy nguyen thu muc dist\server\ sang may khac van chay (duong dan tuong doi).'
