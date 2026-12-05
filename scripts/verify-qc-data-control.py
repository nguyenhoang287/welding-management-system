"""Smoke-check the new QC Data Control endpoints against a live Rust server.

Read-only apart from the dry-run import (which never commits). Set WMS_PASSWORD
and WMS_API before running. Prints one line per check and exits non-zero on a
contradiction.
"""
from __future__ import annotations

import io
import json
import os
import urllib.error
import urllib.request
import uuid

BASE = os.environ.get("WMS_API", "http://127.0.0.1:5233")
PROJECT = os.environ.get("WMS_PROJECT", "SAMPLE-20261130")


def call(method, path, token=None, body=None, data=None, content_type=None):
    headers = {}
    if token:
        headers["Authorization"] = "Bearer " + token
    if body is not None:
        data = json.dumps(body).encode()
        content_type = "application/json"
    if content_type:
        headers["Content-Type"] = content_type
    if method in ("POST", "PATCH", "PUT", "DELETE"):
        headers["Idempotency-Key"] = str(uuid.uuid4())
    request = urllib.request.Request(BASE + path, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=60) as response:
            return response.status, response.headers, response.read()
    except urllib.error.HTTPError as error:
        return error.code, error.headers, error.read()


def main():
    password = os.environ.get("WMS_PASSWORD")
    if not password:
        raise SystemExit("WMS_PASSWORD required")
    code, _, raw = call(
        "POST",
        "/api/v1/auth/login",
        body={"username": os.environ.get("WMS_USERNAME", "admin"), "password": password},
    )
    assert code == 200, (code, raw[:200])
    token = json.loads(raw)["accessToken"]
    failures = []

    def check(name, condition, detail=""):
        print(("PASS " if condition else "FAIL ") + name + (" " + detail if detail else ""))
        if not condition:
            failures.append(name)

    code, _, raw = call("GET", "/openapi/v1.json", token)
    spec = json.loads(raw)
    paths = spec.get("paths", {})
    for path in (
        f"/api/v1/projects/{{code}}/data-control:export",
        f"/api/v1/projects/{{code}}/data-control:import",
        f"/api/v1/projects/{{code}}/data-control/rows:batch",
        f"/api/v1/projects/{{code}}/qc/amendments",
        f"/api/v1/projects/{{code}}/qc/amendments/{{tail}}",
        f"/api/v1/projects/{{code}}/qc/orphan-joints",
    ):
        check("openapi " + path, path in paths)

    code, headers, raw = call(
        "GET", f"/api/v1/projects/{PROJECT}/data-control:export?template=true", token
    )
    check("export template 200", code == 200, str(code))
    check("export is xlsx", raw[:2] == b"PK", repr(raw[:4]))
    workbook = raw

    boundary = "----wmsverify" + uuid.uuid4().hex
    body = (
        f"--{boundary}\r\n"
        f'Content-Disposition: form-data; name="file"; filename="data-control.xlsx"\r\n'
        "Content-Type: application/vnd.openxmlformats-officedocument.spreadsheetml.sheet\r\n\r\n"
    ).encode() + workbook + f"\r\n--{boundary}--\r\n".encode()
    code, _, raw = call(
        "POST",
        f"/api/v1/projects/{PROJECT}/data-control:import?dryRun=true",
        token,
        data=body,
        content_type=f"multipart/form-data; boundary={boundary}",
    )
    check(
        "dry-run import refused or clean",
        code in (200, 422),
        str(code) + " " + raw[:120].decode(errors="replace"),
    )

    code, _, raw = call("GET", f"/api/v1/projects/{PROJECT}/qc/amendments/list", token)
    check("amendment list 200", code == 200, str(code))
    check("amendment list is array", isinstance(json.loads(raw), list))

    code, _, raw = call("GET", f"/api/v1/projects/{PROJECT}/qc/orphan-joints", token)
    check("orphan queue 200", code == 200, str(code))
    orphans = json.loads(raw)
    check("orphan queue is paged", isinstance(orphans.get("items"), list))
    check(
        "orphan rows carry sources",
        all(isinstance(item.get("sources"), list) for item in orphans.get("items", [])),
    )

    code, _, raw = call(
        "PATCH",
        f"/api/v1/projects/{PROJECT}/data-control/rows:batch",
        token,
        body={"rows": []},
    )
    check("empty batch is a validation refusal", code in (400, 422), str(code))

    if failures:
        raise SystemExit("failed: " + ", ".join(failures))


if __name__ == "__main__":
    main()
