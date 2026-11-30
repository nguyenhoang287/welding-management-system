#!/usr/bin/env pwsh
# Publish the Windows desktop program as one self-contained exe plus its loose
# web assets, into dist/desktop. A workshop machine gets that folder, copies it
# anywhere, double-clicks WMS.exe, and needs no .NET installed and no files
# from this repository — the two things the dev runs always quietly had.
#
# The wwwroot folder stays LOOSE beside the exe on purpose: the WebView's file
# provider reads the host page, the styles and blazor.webview.js from disk, and
# appsettings.json stays editable with notepad for pointing a machine at its
# server.
$ErrorActionPreference = 'Stop'
# Máy dev chuẩn cài SDK vào LOCALAPPDATA; một máy chỉ có bản cài hệ thống (hoặc
# một CI runner) chỉ có `dotnet` trên PATH. build-server.ps1 và dev-fast.ps1
# đều có fallback này — script thứ ba của cùng nhóm không được chết sớm hơn.
$dotnet = Join-Path $env:LOCALAPPDATA 'Microsoft\dotnet\dotnet.exe'
if (-not (Test-Path $dotnet)) { $dotnet = 'dotnet' }
$root = Split-Path -Parent $PSScriptRoot
$legacy = Join-Path $root 'archive\dotnet-20261130'
$out = Join-Path $root 'dist\desktop'
# Publish vào một thư mục còn nguyên file cũ là để file tồn đọng lẫn vào zip
# bên dưới — build-server.ps1 dọn trước khi publish vì cùng lý do.
if (Test-Path $out) { Remove-Item $out -Recurse -Force }

& $dotnet publish (Join-Path $legacy 'src\WMS.Desktop\WMS.Desktop.csproj') -c Release `
    -r win-x64 --self-contained true `
    -p:PublishSingleFile=true `
    -p:IncludeNativeLibrariesForSelfExtract=true `
    -o $out @args
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Get-ChildItem $out -Recurse -File |
    Sort-Object Length -Descending |
    Select-Object -First 6 @{n='File';e={$_.FullName.Substring($out.Length + 1)}},
        @{n='MB';e={[math]::Round($_.Length / 1MB, 1)}}

# One zip a person can carry to a workshop machine. The version comes from the
# csproj so the name never disagrees with the About box.
$csproj = [xml](Get-Content (Join-Path $root 'src\WMS.Desktop\WMS.Desktop.csproj'))
$version = $csproj.Project.PropertyGroup.Version | Select-Object -First 1
$zip = Join-Path $root "dist\wms-desktop-$version.zip"
if (Test-Path $zip) { Remove-Item $zip }
Compress-Archive -Path (Join-Path $out '*') -DestinationPath $zip
Write-Host "packed $([math]::Round((Get-Item $zip).Length / 1MB, 1)) MB -> $zip"
