# Tạo MỘT dự án mẫu đầy đủ dữ liệu để bấm autour trong app:
#   dự án + thợ + chứng chỉ + bản vẽ (cột tùy chỉnh) + weld map (1 batch)
#   + vật tư (đi qua IMPORT .xlsx) + pipeline sản xuất ở đủ các trạng thái
#   (đi qua IMPORT .xlsx) + vài task.
#
# Mọi ghi đều đi qua API như client thật — các import đúng endpoints
# materials:import / joint-stages:import / weld-map-rows:import.
#
# Chạy:  python scripts/seed-sample-project.py
# (Chỉ tạo được MỘT lần mỗi ngày — mã dự án trùng ngày sẽ báo và dừng.)
# Cần:   API đang chạy ở 127.0.0.1:5232 và biến môi trường
#         WMS_USERNAME / WMS_PASSWORD của tài khoản được phép ghi dữ liệu mẫu.
import json
import os
import sys
import time
import urllib.error
import urllib.request
import zipfile

sys.stdout.reconfigure(encoding="utf-8")

BASE = "http://127.0.0.1:5232"
USERNAME = os.environ.get("WMS_USERNAME", "admin")
PASSWORD = os.environ.get("WMS_PASSWORD")
if not PASSWORD:
    sys.exit("Thiếu WMS_PASSWORD: đặt mật khẩu tài khoản được phép trong biến môi trường rồi chạy lại.")
# Mã dự án cố định theo ngày chạy: chạy lại cùng một ngày sẽ báo đã có, không nhân bản.
CODE = time.strftime("SAMPLE-%Y%m%d")

TODAY = time.strftime("%Y-%m-%d")
DAYS_AGO = lambda n: time.strftime("%Y-%m-%d", time.localtime(time.time() - n * 86400))
DAYS_AHEAD = lambda n: time.strftime("%Y-%m-%d", time.localtime(time.time() + n * 86400))

# ----------------------------------------------------------------- http helpers

def call(method, path, token=None, data=None, raw=None, ct=None):
    req = urllib.request.Request(BASE + path, method=method)
    if token:
        req.add_header("Authorization", "Bearer " + token)
    if data is not None:
        req.data = json.dumps(data).encode()
        req.add_header("Content-Type", "application/json")
    if raw is not None:
        req.data = raw
        req.add_header("Content-Type", ct)
    try:
        with urllib.request.urlopen(req) as r:
            return r.status, r.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()

def multipart(token, path, filename, content):
    boundary = "----wmsseed"
    part = (f"--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\n"
            f"Content-Type: application/vnd.openxmlformats-officedocument.spreadsheetml.sheet\r\n\r\n").encode() \
        + content + f"\r\n--{boundary}--\r\n".encode()
    return call("POST", path, token, raw=part, ct=f"multipart/form-data; boundary={boundary}")

def json_of(body):
    return json.loads(body) if body else {}

# ----------------------------------------------------------------- xlsx helpers
# Một workbook tối giản, đủ cho ExcelReader (ClosedXML): chuỗi inline, không style.

def _cell(ref, text):
    text = text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")
    return f'<c r="{ref}" t="inlineStr"><is><t>{text}</t></is></c>'

def _workbook(path, rows):
    ncol = max(len(r) for r in rows)
    head = [_cell(f"{chr(65 + c)}1", str(r)) for c, r in enumerate(rows[0])]
    body = []
    for i, row in enumerate(rows[1:]):
        body.append([_cell(f"{chr(65 + c)}{i + 2}", str(v)) for c, v in enumerate(row)])
    sheet = ('<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
             '<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">'
             '<sheetData>' + "".join(f'<row r="{i + 1}">{"".join(r)}</row>'
                                     for i, r in enumerate([head] + body)) + '</sheetData></worksheet>')
    with zipfile.ZipFile(path, "w") as z:
        z.writestr("[Content_Types].xml",
            '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
            '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
            '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
            '<Default Extension="xml" ContentType="application/xml"/>'
            '<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>'
            '<Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>'
            '</Types>')
        z.writestr("_rels/.rels",
            '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
            '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
            '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>'
            '</Relationships>')
        z.writestr("xl/workbook.xml",
            '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
            '<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" '
            'xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">'
            '<sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>')
        z.writestr("xl/_rels/workbook.xml.rels",
            '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>'
            '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
            '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>'
            '</Relationships>')
        z.writestr("xl/worksheets/sheet1.xml", sheet)

# ----------------------------------------------------------------- dữ liệu mẫu

# LUỆT TÊN ROSTER: hệ thống lưu HOA + KHÔNG DẤU (Domain Names) — mọi tham chiếu
# tên thợ trong file import phải viết đúng dạng đó, nếu không là "not in the roster".
WELDERS = ["NGUYEN VAN HUNG", "TRAN MINH TUAN", "LE QUOC DUNG", "PHAM DUC THANG", "HOANG VAN LONG"]

# (welder index, discipline, process, position, code, origin, validUntil — None = theo chính sách 180 ngày)
CERTIFICATES = [
    (0, "Structural", "SMAW", "3G", "3G-SMAW-H01", "Pre-Qualified", DAYS_AHEAD(700)),
    (0, "Structural", "GMAW", "4G", "4G-GMAW-H01", "New Qualified", None),
    (1, "Structural", "SMAW", "6G", "6G-SMAW-T01", "Pre-Qualified", DAYS_AHEAD(700)),
    (1, "Piping", "GTAW", "6G", "6G-GTAW-T01", "Pre-Qualified", DAYS_AHEAD(20)),   # sắp hết hạn
    (2, "Piping", "SMAW", "6G", "6G-SMAW-D01", "Pre-Qualified", DAYS_AGO(30)),     # đã hết hạn
    (3, "Structural", "FCAW", "3G", "3G-FCAW-T01", "New Qualified", None),
    (3, "Piping", "GTAW", "5G", "5G-GTAW-T01", "Pre-Qualified", DAYS_AHEAD(700)),
    (4, "Structural", "SMAW", "3G", "3G-SMAW-L01", "Pre-Qualified", DAYS_AHEAD(700)),
]

DRAWINGS = [
    ("D-101", "Dàn nhiệt section A", "Piping", "Current", "PA-07", DAYS_AGO(21)),
    ("D-102", "Dàn nhiệt section B", "Piping", "Current", "PA-07", DAYS_AGO(18)),
    ("D-103", "Vỏ thân lò", "Structural", "Current", "PA-03", DAYS_AGO(30)),
    ("D-104", "Bình tích áp", "Structural", "ForConstruction", "PA-09", DAYS_AGO(14)),
    ("D-105", "Ống góp chính", "Piping", "Current", "PA-08", DAYS_AGO(10)),
]

JOINTS = {
    "D-101": ["J-01", "J-02", "J-03", "J-04"],
    "D-102": ["J-01", "J-02", "J-03"],
    "D-103": ["J-01", "J-02"],
    "D-104": ["J-01", "J-02"],
    "D-105": ["J-01"],
}

# HEATS: (heat, mtc, description, grade, spec, size, qty, unit, received)
HEATS = [
    ("H-2601", "MTC-2601", "Tấm thép 12mm", "S355J2", "EN 10025-2", "12x2000x6000", "24.5", "tấm", DAYS_AGO(20)),
    ("H-2602", "MTC-2602", "Tấm thép 20mm", "S355J2", "EN 10025-2", "20x2500x9000", "12", "tấm", DAYS_AGO(20)),
    ("H-2603", "MTC-2603", "Ống vô tínc 6\"", "SA-106B", "ASME B36.10", "6\" sch 40", "48", "m", DAYS_AGO(16)),
    ("H-2604", "MTC-2604", "Ống vô tínc 4\"", "SA-106B", "ASME B36.10", "4\" sch 40", "72", "m", DAYS_AGO(16)),
    ("H-2605", "MTC-2605", "Ống vô tínc 2\"", "SA-106B", "ASME B36.10", "2\" sch 80", "96", "m", DAYS_AGO(12)),
    ("H-2606", "MTC-2606", "Thép hình H200", "S275JR", "EN 10025-2", "H200x200", "36", "cây", DAYS_AGO(9)),
    ("H-2607", "MTC-2607", "Thép tấm 8mm", "S355J2", "EN 10025-2", "8x1500x3000", "18", "tấm", DAYS_AGO(6)),
    ("H-2608", "MTC-2608", "Flange DN150 PN16", "SA-105", "ASME B16.5", "DN150", "24", "cái", DAYS_AGO(3)),
]

# Pipeline: mỗi joint một khối dòng liên tiếp — thứ tự trong file là thứ tự ghi.
# (drawing, joint, stage, result, event date, welder index hoặc None)
STAGES = [
    # D-101/J-01 — XONG TOÀN BỘ
    ("D-101", "J-01", "Cutting", "Passed", DAYS_AGO(12), None),
    ("D-101", "J-01", "Dimension", "Passed", DAYS_AGO(11), None),
    ("D-101", "J-01", "FitUp", "Passed", DAYS_AGO(10), None),
    ("D-101", "J-01", "Welding", "Passed", DAYS_AGO(8), 0),
    ("D-101", "J-01", "Visual", "Passed", DAYS_AGO(7), None),
    ("D-101", "J-01", "NDT", "Passed", DAYS_AGO(5), None),
    # D-101/J-02 — LỖI NDT CHƯA SỬA (kẹt ở NDT)
    ("D-101", "J-02", "Cutting", "Passed", DAYS_AGO(11), None),
    ("D-101", "J-02", "Dimension", "Passed", DAYS_AGO(10), None),
    ("D-101", "J-02", "FitUp", "Passed", DAYS_AGO(9), None),
    ("D-101", "J-02", "Welding", "Passed", DAYS_AGO(7), 1),
    ("D-101", "J-02", "Visual", "Passed", DAYS_AGO(6), None),
    ("D-101", "J-02", "NDT", "Failed", DAYS_AGO(4), None),
    # D-101/J-03 — ĐANG FITUP
    ("D-101", "J-03", "Cutting", "Passed", DAYS_AGO(8), None),
    ("D-101", "J-03", "Dimension", "Passed", DAYS_AGO(6), None),
    # D-101/J-04 — LỖI CUTTING, MỞ LẠI
    ("D-101", "J-04", "Cutting", "Failed", DAYS_AGO(5), None),
    # D-102/J-01 — KẸT Ở DIMENSION
    ("D-102", "J-01", "Cutting", "Passed", DAYS_AGO(7), None),
    ("D-102", "J-01", "Dimension", "Failed", DAYS_AGO(5), None),
    # D-102/J-02 — ĐANG DIMENSION
    ("D-102", "J-02", "Cutting", "Passed", DAYS_AGO(4), None),
    # còn lại: chưa bắt đầu
]

TASKS = [
    ("Chữa lỗi NDT D-101/J-02", "RT chỉ ra lack of fusion — mài lại và hàn phục hồi.", DAYS_AHEAD(3), "High"),
    ("Nhập MTC heat H-2603", "MTC bản cứng chưa scan vào hồ sơ vật tư.", DAYS_AHEAD(5), "Normal"),
    ("Kiểm tra chứng chỉ sắp hết hạn", "Chứng chỉ 6G-GTAW của Trần Minh Tuấn hết hạn trong 20 ngày.", DAYS_AHEAD(10), "High"),
]

# ----------------------------------------------------------------- chạy

def main():
    s, b = call("POST", "/api/v1/auth/login", data={"username": USERNAME, "password": PASSWORD})
    if s != 200:
        print(f"Đăng nhập thất bại: {s} {b[:200]}")
        return 1
    token = json_of(b)["accessToken"]
    print(f"1. đăng nhập OK (admin)")

    s, b = call("GET", f"/api/v1/projects/{CODE}", token)
    if s == 200:
        print(f"DỪNG: dự án {CODE} đã tồn tại (chạy lại cùng ngày). Đổi CODE trong script nếu muốn bộ mới.")
        return 1
    s, b = call("POST", "/api/v1/projects", token, {"code": CODE})
    if s not in (200, 201):
        print(f"Tạo dự án thất bại: {s} {b[:300]}")
        return 1
    s, b = call("GET", f"/api/v1/projects/{CODE}", token)
    version = json_of(b)["version"]
    s, b = call("PATCH", f"/api/v1/projects/{CODE}", token, {
        "version": version,
        "name": "Dự án mẫu — Dàn nhiệt lò hơi",
        "client": "Nhiệt Điện Miền Bắc",
        "location": "Bắc Ninh",
    })
    if s not in (200, 201):
        print(f"  đặt tên dự án: {s} {b[:200]}")
    print(f"2. dự án {CODE} đã tạo (Dự án mẫu — Dàn nhiệt lò hơi)")

    welder_ids = []
    for name in WELDERS:
        s, b = call("POST", "/api/v1/welders", token, {"name": name})
        if s not in (200, 201):
            print(f"  tạo thợ {name} thất bại: {s} {b[:200]}"); return 1
        data = json_of(b)["data"]
        wid = data["id"] if "id" in data else data["result"]["id"]
        welder_ids.append(wid)
    print(f"3. {len(welder_ids)} thợ đã tạo")

    ok_certs = 0
    for (wi, disc, proc, pos, code, origin, valid_until) in CERTIFICATES:
        payload = {"discipline": disc, "process": proc, "position": pos, "code": code,
                   "origin": origin, "dateOfTest": DAYS_AGO(160)}
        if valid_until:
            payload["validUntil"] = valid_until
        s, b = call("POST", f"/api/v1/welders/{welder_ids[wi]}/certificates", token, payload)
        if s in (200, 201):
            ok_certs += 1
        else:
            print(f"  chứng chỉ {code} ({WELDERS[wi]}): {s} {b[:220]}")
    print(f"4. {ok_certs}/{len(CERTIFICATES)} chứng chỉ đã tạo (có 1 hết hạn, 1 sắp hết hạn)")

    s, b = call("GET", f"/api/v1/projects/{CODE}/field-sets/Drawing", token)
    version = json_of(b)["version"]
    s, b = call("PUT", f"/api/v1/projects/{CODE}/field-sets/Drawing", token, {
        "version": version,
        "customFields": [{"key": "paNo", "label": "Mã PA", "type": "Text", "order": 0}],
    })
    print(f"5. cột tùy chỉnh 'Mã PA' cho bản vẽ: {s}")

    ok_drawings = 0
    for (no, title, disc, status, pa, issued) in DRAWINGS:
        s, b = call("POST", f"/api/v1/projects/{CODE}/drawings", token, {
            "number": no, "revision": "0", "title": title, "discipline": disc,
            "status": status, "issueDate": issued, "receivedDate": issued,
            "extra": {"paNo": pa},
        })
        if s in (200, 201):
            ok_drawings += 1
        else:
            print(f"  bản vẽ {no}: {s} {b[:220]}")
    print(f"6. {ok_drawings}/{len(DRAWINGS)} bản vẽ đã tạo")

    wm_rows = [["ProjectCode", "FacilityCode", "AFCDrawingNo", "AFCSheet", "AFCRev",
                "WeldMapDrawingNo", "WMSheet", "WMRev", "PieceMarkNo", "PieceDescription",
                "PieceMat", "PieceMarkNo02", "PieceDescriptionNo02", "Piece2Mat", "JointNo",
                "WeldType", "UTLAMPercent", "UTPercent", "MTPercent", "RTPercent",
                "PTPercent", "PAUTPercent", "WPSNo"]]
    wm_i = 0
    for drawing, joints in JOINTS.items():
        for j in joints:
            wm_i += 1
            wm_rows.append(["SAMPLE", "WORKSHOP-1", "AFC-001", "S1", "0",
                            drawing, "S1", "0", f"P-{100 + wm_i}", "Dàn nhiệt",
                            "SA-106B", f"P-{200 + wm_i}", "Dàn nhiệt 2", "SA-106B",
                            j, "BW", "10", "10", "0", "0", "0", "0", f"WPS-{(wm_i % 3) + 1}"])
    _workbook("sample-weldmap.xlsx", wm_rows)
    s, b = multipart(token, f"/api/v1/projects/{CODE}/weld-map-rows:import",
                     "weldmap.xlsx", open("sample-weldmap.xlsx", "rb").read())
    if s != 200:
        print(f"Weld map import thất bại: {s} {b[:400]}"); return 1
    print(f"7. weld map import OK — {json_of(b)['rowCount']} joint")

    mt_rows = [["Heat no", "MTC no", "Description", "Grade", "Spec", "Size", "Qty", "Unit", "Received date"]]
    for (h, mtc, desc, grade, spec, size, qty, unit, received) in HEATS:
        mt_rows.append([h, mtc, desc, grade, spec, size, qty, unit, received])
    _workbook("sample-materials.xlsx", mt_rows)
    s, b = multipart(token, f"/api/v1/projects/{CODE}/materials:import",
                     "materials.xlsx", open("sample-materials.xlsx", "rb").read())
    if s != 200:
        print(f"Vật tư import thất bại: {s} {b[:400]}"); return 1
    report = json_of(b)
    print(f"8. vật tư import OK — {report['rowCount']} heat (mới {report['created']})")

    st_rows = [["Weld map drawing", "Joint no", "Stage", "Result", "Event date", "Welder", "Notes"]]
    for (drawing, joint, stage, result, when, wi) in STAGES:
        st_rows.append([drawing, joint, stage, result, when, WELDERS[wi] if wi is not None else "", ""])
    _workbook("sample-stages.xlsx", st_rows)
    s, b = multipart(token, f"/api/v1/projects/{CODE}/joint-stages:import",
                     "stages.xlsx", open("sample-stages.xlsx", "rb").read())
    if s != 200:
        print(f"Pipeline import thất bại: {s} {b[:600]}"); return 1
    report = json_of(b)
    print(f"9. pipeline import OK — {report['rowCount']} bước (đủ: 1 joint xong, 1 lỗi NDT, 1 kẹt dimension, 1 mở lại cutting, 2 đang làm, còn lại mới)")

    ok_tasks = 0
    for (title, notes, due, priority) in TASKS:
        s, b = call("POST", "/api/v1/tasks/", token,
                    {"title": title, "notes": notes, "dueDate": due, "priority": priority})
        if s in (200, 201):
            ok_tasks += 1
        else:
            print(f"  task '{title}': {s} {b[:200]}")
    print(f"10. {ok_tasks}/{len(TASKS)} task đã tạo")

    s, b = call("GET", f"/api/v1/projects/{CODE}/dashboard", token)
    if s == 200:
        dash = json_of(b)
        print(f"11. dashboard: {json.dumps(dash)[:300]}")
    print(f"\nXONG — mở app, chọn dự án {CODE} ở màn chọn dự án.")
    return 0

if __name__ == "__main__":
    sys.exit(main())
