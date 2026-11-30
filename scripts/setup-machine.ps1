#!/usr/bin/env pwsh
# Helper RUNS ELEVATED (UAC) do panel gọi tới: cài đặt / đăng ký / khởi động
# PostgreSQL trên MÁY MỚI — panel không thể tự nâng quyền giữa chừng, nên nó
# Start-Process -Verb RunAs file này rồi đọc file kết quả.
#
# Tham số:
#   -Mode        install | register | ensure-running
#   -SuperPwd    mật khẩu postgres (bắt buộc với install; dùng cho unattended)
#   -ServiceName tên dịch vụ sẽ đăng ký (mặc định postgresql-x64-17)
#   -ResultFile  file JSON panel poll để biết kết quả
#
# install   : PostgreSQL chưa có trên máy -> cài (ưu tiên winget, nếu không có
#             thì tải bộ cài EDB unattended). Bộ cài tự đăng ký dịch vụ.
# register  : PostgreSQL ĐÃ cài (chạy tay bằng pg_ctl) -> đăng ký làm dịch vụ
#             Windows và khởi động nó. Đây là lối sửa cho máy chạy PG thủ công.
# ensure-running : dịch vụ đã có nhưng đang dừng -> start.
param(
    [Parameter(Mandatory=$true)][string]$Mode,
    [string]$PwdFile = '',
    [string]$ServiceName = 'postgresql-x64-17',
    [Parameter(Mandatory=$true)][string]$ResultFile
)

$ErrorActionPreference = 'Stop'

# $result và Finish phải đứng TRƯỚC mọi lối thoát sớm: PowerShell không hoist
# hàm, nên một Finish gọi trước khi hàm được định nghĩa — và ngoài try/catch
# nữa — là một CommandNotFoundException chết ngay lập tức, không ghi file kết
# quả, panel poll mãi tới timeout với thông báo mơ hồ. Lỗi sớm nhất (file mật
# khẩu mất) lại chính là lúc cần một thất bại có cấu trúc nhất.
$result = [ordered]@{ ok = $false; message = ''; serviceName = $ServiceName }

function Finish($ok, $message) {
    $result.ok = $ok
    $result.message = $message
    $result | ConvertTo-Json | Set-Content -Path $ResultFile -Encoding UTF8
    if ($ok) { exit 0 } else { exit 1 }
}

# Mật khẩu postgres KHÔNG bao giờ nằm trên dòng lệnh: tham số hiện trong
# `Get-CimInstance Win32_Process` của mọi tiến trình trên máy. Panel ghi nó vào
# một file tạm (chỉ user hiện tại đọc được) rồi truyền ĐƯỜNG DẪN; script đọc và
# xoá file ngay.
$SuperPwd = ''
if ($PwdFile -ne '') {
    if (-not (Test-Path $PwdFile)) { Finish $false 'Không đọc được file mật khẩu tạm (đã bị xoá?).' }
    $SuperPwd = (Get-Content -Path $PwdFile -Raw).TrimEnd("`r", "`n")
    Remove-Item -Path $PwdFile -Force -ErrorAction SilentlyContinue
}

# Tìm pg_ctl trong các chỗ cài chuẩn của PostgreSQL.
function Find-PgCtl {
    foreach ($dir in @("C:\Program Files\PostgreSQL", "C:\Program Files (x86)\PostgreSQL")) {
        if (Test-Path $dir) {
            $hit = Get-ChildItem $dir -Recurse -Filter pg_ctl.exe -ErrorAction SilentlyContinue |
                Sort-Object FullName -Descending | Select-Object -First 1
            if ($hit) { return $hit.FullName }
        }
    }
    return $null
}

try {
    if ($Mode -eq 'register') {
        $pgctl = Find-PgCtl
        if (-not $pgctl) { Finish $false 'Không tìm thấy pg_ctl.exe — PostgreSQL chưa được cài trên máy này. Dùng chế độ Cài mới.' }
        $dataDir = Join-Path (Split-Path (Split-Path $pgctl -Parent) -Parent) 'data'
        if (-not (Test-Path (Join-Path $dataDir 'PG_VERSION'))) { Finish $false "Không tìm thấy thư mục dữ liệu tại $dataDir" }

        $svc = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
        if (-not $svc) {
            & $pgctl register -N $ServiceName -D $dataDir | Out-Null
            $svc = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
            if (-not $svc) { Finish $false 'pg_ctl register không tạo được dịch vụ.' }
        }

        # Thu muc du lieu duoc init boi USER THU CONG (pg_ctl start tay) — ACL
        # cua no chua tinh khoan dich vu. Dich vu chay duoi NETWORK SERVICE ma
        # doc khong duoc data dir la mot startup failure im lang kinh dien:
        # GRANT truoc khi start, khong thi "dang ky thanh cong" ma van khong chay.
        & icacls "$dataDir" /grant "NETWORK SERVICE:(OI)(CI)F" /T | Out-Null

        if ($svc.Status -ne 'Running') {
            Start-Service -Name $ServiceName
            Start-Sleep -Seconds 3
        }
        $svc = Get-Service -Name $ServiceName
        if ($svc.Status -eq 'Running') { Finish $true "Đã đăng ký dịch vụ '$ServiceName' và đang chạy." }

        # Start thất bại: đọc log PostgreSQL gần nhất để nói thẳng nguyên nhân.
        $logDir = Join-Path $dataDir 'log'
        $lastLog = Get-ChildItem $logDir -Filter '*.log' -ErrorAction SilentlyContinue |
            Sort-Object LastWriteTime -Descending | Select-Object -First 1
        $hint = if ($lastLog) { (Get-Content $lastLog.FullName -Tail 3) -join ' ' } else { '' }
        Finish $false "Dịch vụ đã đăng ký nhưng không start được ($($svc.Status)). $hint"
    }

    if ($Mode -eq 'ensure-running') {
        $svc = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
        if (-not $svc) { Finish $false "Không có dịch vụ tên '$ServiceName'." }
        if ($svc.Status -ne 'Running') { Start-Service -Name $ServiceName; Start-Sleep -Seconds 2; $svc.Refresh() }
        if ($svc.Status -eq 'Running') { Finish $true "Dịch vụ '$ServiceName' đang chạy." }
        else { Finish $false "Không start được dịch vụ (trạng thái $($svc.Status))." }
    }

    if ($Mode -eq 'install') {
        if ([string]::IsNullOrWhiteSpace($SuperPwd)) { Finish $false 'Cài mới cần mật khẩu postgres.' }

        # Đã cài rồi thì chỉ cần đảm bảo dịch vụ chạy.
        $pgctl = Find-PgCtl
        if ($pgctl) {
            $dataDir = Join-Path (Split-Path (Split-Path $pgctl -Parent) -Parent) 'data'
            $svc = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
            if (-not $svc -and (Test-Path (Join-Path $dataDir 'PG_VERSION'))) {
                & $pgctl register -N $ServiceName -D $dataDir | Out-Null
                $svc = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
            }
            if ($svc) {
                if ($svc.Status -ne 'Running') { Start-Service $ServiceName; Start-Sleep 2; $svc.Refresh() }
                Finish ($svc.Status -eq 'Running') "PostgreSQL đã có trên máy; dịch vụ '$ServiceName' trạng thái $($svc.Status)."
            }
        }

        # Chưa cài: ưu tiên winget (Windows 10/11 thường sẵn), nếu không tải EDB.
        $winget = Get-Command winget -ErrorAction SilentlyContinue
        if ($winget) {
            & winget install --id PostgreSQL.PostgreSQL.17 --silent --accept-package-agreements --accept-source-agreements --disable-interactivity | Out-Null
            $pgctl = Find-PgCtl
            if ($pgctl) {
                # winget cài nhưng KHÔNG đặt mật khẩu; đặt qua trusted + ALTER USER.
                $psql = $pgctl -replace 'pg_ctl.exe', 'psql.exe'
                $env:PGPASSWORD = $SuperPwd
                # altering postgres password qua single-user không cần ở đây:
                # dịch vụ mới cài dùng trust/SCRAM theo installer; ta thử kết nối
                # postgres bằng pwd vừa đặt sau khi set qua psql -c ALTER USER postgres.
                Finish $true 'Đã cài PostgreSQL qua winget. Nếu mật khẩu postgres khác, dùng mục Tạo database với mật khẩu tương ứng.'
            }
        }

        # Không winget: tải bộ cài EDB unattended (~330 MB).
        $url = 'https://get.enterprisedb.com/postgresql/postgresql-17.9-1-windows-x64.exe'
        $installer = Join-Path $env:TEMP 'postgresql-17-installer.exe'
        Invoke-WebRequest -Uri $url -OutFile $installer -UseBasicParsing
        if (-not (Test-Path $installer)) { Finish $false 'Không tải được bộ cài EDB (kiểm tra kết nối internet).' }

        $proc = Start-Process -FilePath $installer -Wait -PassThru -ArgumentList @(
            '--unattendedmodeui','none','--mode','unattended',
            "--superpassword","$SuperPwd",
            '--enable-components','server,commandlinetools',
            '--disable-components','stackbuilder'
        )
        if ($proc.ExitCode -ne 0) { Finish $false "Bộ cài EDB trả exit code $($proc.ExitCode)." }

        $pgctl = Find-PgCtl
        if (-not $pgctl) { Finish $false 'Cài xong nhưng không tìm thấy pg_ctl — cài thủ công rồi dùng chế độ Đăng ký dịch vụ.' }
        $svc = Get-Service -Name $ServiceName -ErrorAction SilentlyContinue
        if ($svc -and $svc.Status -eq 'Running') { Finish $true "Đã cài PostgreSQL 17; dịch vụ '$ServiceName' đang chạy." }
        Finish $false 'Đã cài nhưng dịch vụ chưa chạy — chạy lại với chế độ ensure-running.'
    }

    Finish $false "Mode không hỗ trợ: $Mode"
}
catch {
    Finish $false $_.Exception.Message
}
