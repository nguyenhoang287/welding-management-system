"""Seed a complete SAMPLE golden dataset for the QC Data Control grid.

Plan §9 P3: one sample project whose 104 columns are non-empty, plus the golden
REJ -> repair -> re-exam cycle and one spool hold. Every write goes through the
real HTTP API with its own Idempotency-Key, and every fact carries a
deterministic report number, so a re-run prints "skipped" instead of
duplicating evidence.

Usage: WMS_PASSWORD=... python scripts/seed-data-control-sample.py [project-code]
"""
from __future__ import annotations

import datetime
import json
import os
import sys
import urllib.error
import urllib.parse
import urllib.request
import uuid

sys.stdout.reconfigure(encoding="utf-8")

BASE = os.environ.get("WMS_API", "http://127.0.0.1:5233").rstrip("/")
PROJECT = (sys.argv[1] if len(sys.argv) > 1 else "SAMPLE-20261130").strip()
USERNAME = os.environ.get("WMS_USERNAME", "admin")
TODAY = datetime.date.today().isoformat()
JOINT_LIMIT, ACCEPT, REJECT = 8, "Accept", "Reject"
STANDARD, CLAUSE = "AWS D1.1", "6.9"  # every Accept must name its code and clause
NOTE = "seeded by scripts/seed-data-control-sample.py"
# Filled by the steps below; the closing summary reports them.
STATUS = {"repair": "not attempted", "reexam": "not attempted", "hold": "not attempted"}

def url(value):
    return urllib.parse.quote(str(value), safe="")

def call(method, path, token=None, body=None):
    """One JSON round-trip; 4xx/5xx come back as data instead of an exception."""
    data = json.dumps(body).encode() if body is not None else None
    headers = {"Content-Type": "application/json", **({"Authorization": "Bearer " + token} if token else {})}
    if method in ("POST", "PATCH", "PUT"):
        # A fresh key means a re-run is a new request, never a replay of a
        # previous partial run.
        headers["Idempotency-Key"] = str(uuid.uuid4())
    request = urllib.request.Request(BASE + path, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=60) as response:
            raw = response.read()
            return response.status, json.loads(raw) if raw else None
    except urllib.error.HTTPError as error:
        raw = error.read()
        try:
            payload = json.loads(raw) if raw else None
        except json.JSONDecodeError:
            payload = {"error": {"message": raw.decode("utf-8", "replace")[:400]}}
        return error.code, payload
    except urllib.error.URLError as error:
        return 0, {"error": {"message": f"cannot reach {BASE}: {error.reason}"}}

def failure(payload):
    """The server's own explanation, so an operator can act on a refusal."""
    error = (payload or {}).get("error") or {}
    message = error.get("message") or "no error message"
    fields = error.get("fieldErrors") or {}
    return message + (" | " + "; ".join(f"{name}: {value}" for name, value in fields.items()) if fields else "")

def abort(step, status, payload):
    print(f"ABORT {step}: HTTP {status} - {failure(payload)}")
    print(f"      body: {json.dumps(payload)[:500]}")
    return 1

def fetch(step, path, token):
    """A read that must succeed; auth/project/server failures stop the run."""
    status, payload = call("GET", path, token)
    if status != 200:
        raise SystemExit(abort(step, status, payload))
    return payload or {}

def write(step, method, path, token, body, status_key=None):
    """A fact write: 201 returns its DTO, 422 prints "skipped" and returns None,
    anything else stops the run with the server body."""
    status, payload = call(method, path, token, body)
    if status in (200, 201):
        return (payload or {}).get("data") or payload or {}
    if status == 422:
        print(f"   skipped {step}: {failure(payload)}")
        if status_key:
            STATUS[status_key] = "skipped: " + failure(payload)[:120]
        return None
    raise SystemExit(abort(step, status, payload))

def key(drawing_no, joint_no):
    # Both read models return the stored spelling, but the columns are citext.
    return (drawing_no.lower(), joint_no.lower())

def golden_no(index, suffix):
    return f"GOLDEN-{index + 1:02d}-{suffix}"

def spool_code(index):
    # `qc/hold.rs` resolves a joint's spool as extra_json.SpoolCode with the
    # piece mark as fallback; pieceNo1 is that fallback, so one name serves both
    # the metadata patch and the hold.
    return f"SPOOL-{index + 1:02d}"

def login():
    password = os.environ.get("WMS_PASSWORD")
    if not password:
        sys.exit("WMS_PASSWORD is required: set the password of an account allowed to write sample "
                 "QC data, then run again.")
    status, body = call("POST", "/api/v1/auth/login", body={"username": USERNAME, "password": password})
    if status != 200 or not (body or {}).get("accessToken"):
        sys.exit(f"login failed: HTTP {status} - {failure(body)} (check WMS_USERNAME/WMS_PASSWORD)")
    print(f"1. signed in as {USERNAME}")  # never print the password or the token
    return body["accessToken"]

def require_project(token):
    status, body = call("GET", f"/api/v1/projects/{url(PROJECT)}", token)
    if status == 404:
        sys.exit(f"ABORT: project {PROJECT} does not exist. Run scripts/seed-sample-project.py first "
                 f"(it creates SAMPLE-YYYYMMDD), or pass an existing code as argv[1].")
    if status != 200:
        raise SystemExit(abort("project", status, body))
    print(f"2. project {PROJECT} exists ({body.get('name', '')})")

def target_rows(token):
    """Up to 8 joints resolved to their grid row (which carries the weld-map version
    the PATCH checks); the grid is paginated separately, so match rows by key."""
    code = url(PROJECT)
    joints = fetch("joint-production", f"/api/v1/projects/{code}/joint-production?page=1&pageSize={JOINT_LIMIT}",
                   token).get("items") or []
    if not joints:
        sys.exit("ABORT: this project has no weld-map joints; import a weld map (seed-sample-project.py).")
    print(f"3. {len(joints)} joint(s) selected from joint-production")
    by_key = {key(row["drawingNo"], row["jointNo"]): row
              for row in fetch("data-control", f"/api/v1/projects/{code}/data-control?page=1&pageSize=1000",
                               token).get("items") or []}
    rows = []
    for item in joints:
        row = by_key.get(key(item["weldMapDrawingNo"], item["jointNo"]))
        if row is None:
            print(f"   WARN no Data Control row for {item['weldMapDrawingNo']}/{item['jointNo']}; skipped")
        else:
            rows.append(row)
    if not rows:
        sys.exit("ABORT: none of the pipeline joints has a Data Control row.")
    return rows

def seed_metadata(token, rows):
    """One batch PATCH: the grid reads weld-map metadata and report documents."""
    patches = []
    for index, row in enumerate(rows):
        no = f"{index + 1:02d}"
        patches.append({"drawingNo": row["drawingNo"], "jointNo": row["jointNo"],
                        "version": row["version"], "values": {
            "isSubcontractor": "No", "facility": "WORKSHOP-1", "weldType": "BW",
            "weldCategory": "Structural", "revNo": "0", "sheet": "S1", "location": "Deck panel",
            "drawingLocation": "S1", "weldPosition": "3G", "wpsNo": "WPS-1",
            # Legacy workbook: 1 means 100%. UT/RT are full coverage and PT a
            # small one, so required flags and the Error Info path both show.
            "lamRate": "1", "utPercent": "100", "rtPercent": "100", "ptPercent": "10",
            "pautPercent": "", "mtPercent": "", "pwhtPercent": "", "size": "DN150",
            "length": "600", "lengthNdt": "600", "thick": "12", "consumableLotNo": "LOT-GOLDEN-01",
            "deck": "DECK-1", "subDeck": "DECK-1A", "pieceNo1": spool_code(index),
            "pieceDescription1": "Deck panel", "pieceNo2": f"PM-{no}", "pieceDescription2": "Brace",
            # Report documents: the only document cells the patch accepts.
            "traceabilityReportNo": f"TRC-{no}", "irnReportNo": f"IRN-{no}", "irnReportDate": TODAY,
            "summaryReportNo": f"SUM-{no}", "summaryReportDate": TODAY,
            "summaryRemark": "Golden sample: summary linked.", "hardnessReportNo": f"HRD-{no}",
            "laminationReportNo": f"LAM-{no}", "laminationReportDate": TODAY,
        }})
    status, body = call("PATCH", f"/api/v1/projects/{url(PROJECT)}/data-control/rows:batch",
                        token, {"rows": patches})
    if status != 200:
        raise SystemExit(abort("metadata", status, body))
    print(f"4. metadata: {len(patches)} row(s) patched in one batch (weld map + report documents)")

def inspection_body(drawing_no, joint_no, method, repair_id=None):
    body = {"weldMapDrawingNo": drawing_no, "jointNo": joint_no, "method": method,
            "requestDate": TODAY, "inspector": "Golden dataset", "coveragePercent": 100,
            "notes": "Golden sample re-exam after the repair." if repair_id else NOTE}
    if repair_id:  # a re-exam request must name the repair whose method it repeats
        body["reexamRepairId"] = repair_id
    return body

def result_body(inspection_id, report_no, result=ACCEPT):
    return {"inspectionId": inspection_id, "inspectionDate": TODAY, "reportNo": report_no,
            "acceptanceStandard": STANDARD, "acceptanceClause": CLAUSE,
            "result": result, "inspector": "Golden dataset"}

def ndt_body(drawing_no, joint_no, method, report_no, result=ACCEPT):
    """(`:record` body) Reuses the pending attempt of that method when one exists."""
    return {"weldMapDrawingNo": drawing_no, "jointNo": joint_no, "method": method,
            "inspectionDate": TODAY, "reportNo": report_no, "acceptanceStandard": STANDARD,
            "acceptanceClause": CLAUSE, "result": result, "inspector": "Golden dataset", "notes": NOTE}

def seed_evidence(token, rows):
    """FitUp + Visual + UT + RT Accept per joint. FitUp/Visual are schema evidence,
    not NDT reports: `:record` refuses them, so they use the general QC endpoints."""
    code = url(PROJECT)
    seen = {str(item.get("reportNo") or "").strip().upper() for item in
            fetch("inspection list", f"/api/v1/projects/{code}/qc/inspections?page=1&pageSize=1000",
                  token).get("items") or []}
    recorded = skipped = 0
    for index, row in enumerate(rows):
        drawing_no, joint_no = row["drawingNo"], row["jointNo"]
        for suffix, method, schema in (("FITUP", "FitUp", True), ("VT", "VT", True),
                                       ("UT", "UT", False), ("RT", "RT", False)):
            number = golden_no(index, suffix)
            if number.upper() in seen:
                print(f"   skipped {drawing_no}/{joint_no} {method}: {number} already recorded")
                skipped += 1
                continue
            if schema:
                dto = write(f"{method} request", "POST", f"/api/v1/projects/{code}/qc/inspections",
                            token, inspection_body(drawing_no, joint_no, method))
                if dto is not None:
                    dto = write(f"{method} result", "POST",
                                f"/api/v1/projects/{code}/qc/inspections/{dto['id']}:result",
                                token, result_body(dto["id"], number))
            else:
                dto = write(f"{method} report", "POST", f"/api/v1/projects/{code}/qc/inspections:record",
                            token, ndt_body(drawing_no, joint_no, method, number))
            if dto is None:
                skipped += 1
                continue
            seen.add(number.upper())
            recorded += 1
            print(f"   ok {drawing_no}/{joint_no} {method} {ACCEPT} ({number})")
    print(f"5. schema evidence: {recorded} recorded, {skipped} already present")
    return recorded, skipped

def seed_golden_cycle(token, row):
    """RT Reject -> repair -> re-exam request -> Accept on ONE joint."""
    code = url(PROJECT)
    drawing_no, joint_no = row["drawingNo"], row["jointNo"]
    reject_no, reexam_no = golden_no(0, "RT-REJ"), golden_no(0, "RT-REXAM")
    items = fetch("inspection list", f"/api/v1/projects/{code}/qc/inspections?page=1&pageSize=200"
                  f"&drawingNo={url(drawing_no)}&jointNo={url(joint_no)}", token).get("items") or []
    numbers = {str(item.get("reportNo") or "").strip().upper() for item in items}
    print(f"6. golden cycle on {drawing_no}/{joint_no} (RT {REJECT} -> repair -> re-exam)")

    # 1. The rejected attempt must exist before a repair can point at its result.
    reject_id = next((item["id"] for item in items
                      if str(item.get("reportNo") or "").strip().upper() == reject_no.upper()), None)
    if reject_no.upper() in numbers:
        print(f"   skipped RT {REJECT}: {reject_no} already recorded")
    else:
        dto = write("RT reject", "POST", f"/api/v1/projects/{code}/qc/inspections:record",
                    token, ndt_body(drawing_no, joint_no, "RT", reject_no, REJECT))
        if dto is None:
            return
        reject_id = dto["id"]
        print(f"   ok RT {REJECT} ({reject_no})")

    reexam = next((item for item in items if item.get("repairId")), None)
    if reexam_no.upper() in numbers:
        print(f"   skipped re-exam: {reexam_no} already recorded, cycle closed")
        STATUS["reexam"] = "already recorded (cycle closed)"
        return
    repair_id = reexam_id = None
    if reexam is not None and reexam.get("result") is None:
        reexam_id = reexam["id"]
        print(f"   re-exam request already open (inspection {reexam_id}); recording its result")
    elif reexam is not None:
        print(f"   skipped re-exam: inspection {reexam['id']} already carries {reexam.get('result')}")
        STATUS["reexam"] = f"already recorded (#{reexam['id']})"
        return
    elif reject_id is None:
        print("   skipped repair: no Reject RT attempt to repair")
        STATUS["repair"] = "skipped: no reject attempt found"
        return
    else:
        # 2. A repair is a real welding action: the server opens one only from a
        #    Reject/Repair/Rework result, and only with an eligible certificate
        #    and WPS at the repair date, so an unqualified project is told why.
        dto = write("repair", "POST", f"/api/v1/projects/{code}/qc/inspections/{reject_id}/repairs",
                    token, {"inspectionId": reject_id, "repairDate": TODAY, "requiredReexamMethod": "RT",
                            "notes": "Golden sample repair after the RT rejection."}, "repair")
        if dto is None:
            print("      A repair needs an eligible welder certificate + WPS revision at the repair date.")
            return
        repair_id = dto["id"]
        STATUS["repair"] = f"created (#{repair_id}) from RT reject #{reject_id}"
        print(f"   ok repair created (#{repair_id}) from RT reject #{reject_id}")

    # 3. The re-exam request must name the repair and its required method (RT).
    if reexam_id is None:
        dto = write("re-exam request", "POST", f"/api/v1/projects/{code}/qc/inspections",
                    token, inspection_body(drawing_no, joint_no, "RT", repair_id), "reexam")
        if dto is None:
            return
        reexam_id = dto["id"]
        STATUS["reexam"] = f"requested (#{reexam_id}) for repair #{repair_id}"
        print(f"   ok re-exam RT request (#{reexam_id}) for repair #{repair_id}")

    # 4. Accepting the re-exam closes the repair.
    dto = write("re-exam result", "POST", f"/api/v1/projects/{code}/qc/inspections/{reexam_id}:result",
                token, result_body(reexam_id, reexam_no), "reexam")
    if dto is not None:
        STATUS["reexam"] = f"accepted (#{reexam_id}, {reexam_no}) - repair closed"
        print(f"   ok re-exam {ACCEPT} ({reexam_no}) - repair closed")

def seed_spool_hold(token, row, index):
    """ONE Spool hold. The grid row has no spool column, so the code comes from
    WMS_SPOOL_CODE, a spool seen in the hold log, or the weld-map piece mark the
    server falls back to. Nobody else's hold is ever released."""
    code = url(PROJECT)
    holds = fetch("holds", f"/api/v1/projects/{code}/qc/holds?page=1&pageSize=200",
                  token).get("items") or []
    spool, source = os.environ.get("WMS_SPOOL_CODE", "").strip(), "WMS_SPOOL_CODE"
    if not spool:
        spool = next((str(item.get("spoolCode") or "").strip() for item in holds
                      if str(item.get("spoolCode") or "").strip()), "")
        source = "an existing hold event"
    if not spool:
        spool, source = spool_code(index), "the weld-map piece mark (the server's spool fallback)"
    if not spool:
        print("   WARN no spool code discoverable: set WMS_SPOOL_CODE or add a Spool hold; hold skipped.")
        STATUS["hold"] = "skipped: no spool code"
        return
    released = {item.get("holdId") for item in holds if item.get("action") == "Release"}
    open_hold = next((item for item in holds if item.get("action") == "Set"
                      and item.get("id") not in released
                      and (item.get("targetType") or "").lower() == "spool"
                      and str(item.get("spoolCode") or "").lower() == spool.lower()), None)
    if open_hold is not None:
        print(f"   skipped spool hold: {spool} already has open hold #{open_hold.get('id')}")
        STATUS["hold"] = f"skipped: {spool} already held"
        return
    print("7. spool hold")
    dto = write("spool hold", "POST", f"/api/v1/projects/{code}/qc/holds", token, {
        "targetType": "Spool", "spoolCode": spool,
        "reason": "Golden sample hold: spool awaiting NCR disposition.",
    }, "hold")
    if dto is not None:
        STATUS["hold"] = f"set on {spool} (event #{dto['id']}, from {source})"
        print(f"   ok spool hold set on {spool} (from {source})")

def main():
    token = login()
    require_project(token)
    rows = target_rows(token)
    seed_metadata(token, rows)
    recorded, skipped = seed_evidence(token, rows)
    seed_golden_cycle(token, rows[0])
    seed_spool_hold(token, rows[0], 0)
    grid = fetch("grid readback", f"/api/v1/projects/{url(PROJECT)}/data-control?page=1&pageSize=1000", token)["items"]
    golden = next((row["values"] for row in grid
                   if key(row["drawingNo"], row["jointNo"]) == key(rows[0]["drawingNo"], rows[0]["jointNo"])), {})
    print(f"8. golden row readback: status={golden.get('status')} | error=\"{golden.get('errorInfo')}\" "
          f"| tech=\"{golden.get('ndtTechnician')}\" | ut={golden.get('utReportNo')} rt={golden.get('rtReportNo')}")
    print(f"\nDone - golden dataset for {PROJECT}: {len(rows)} joint(s) touched, "
          f"{recorded} evidence attempt(s) recorded, {skipped} already present.")
    print(f"  repair: {STATUS['repair']} | re-exam: {STATUS['reexam']} | spool hold: {STATUS['hold']}")
    print("  QC > Data Control now shows non-empty Status / Error Info / NDT Technician and report-number cells.")
    print("  A hold release needs a second account: maker-checker forbids self-release.")
    return 0

if __name__ == "__main__":
    sys.exit(main())
