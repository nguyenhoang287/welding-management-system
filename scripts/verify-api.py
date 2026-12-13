"""Probe every endpoint the server publishes, and report what it answers.

A build proves the code compiles. A unit test proves a rule. Neither proves that
the ROUTE exists, that its parameters bind, or that it refuses an anonymous
caller instead of throwing. Those are the failures that reach a user, and the
only way to see them is to ask the running server.

It reads the OpenAPI document the server publishes, so it covers every route
automatically rather than a list somebody has to keep in step.
"""
import argparse
import json
import pathlib
import re
import sys
import urllib.error
import urllib.request

CONTRACT = pathlib.Path(__file__).resolve().parents[1] / "docs" / "api-contract.md"
START = "<!-- wms-openapi:start -->"
WRITES = "<!-- wms-openapi:writes -->"
END = "<!-- wms-openapi:end -->"


def route_table(paths, write):
    rows = {}
    for path, operations in paths.items():
        for method, operation in operations.items():
            if bool(operation.get("x-wms-write")) == write:
                key = (operation["tags"][0], path)
                rows.setdefault(key, []).append(method.upper())
    lines = ["| Nhóm | Đường dẫn | Phương thức |", "|---|---|---|"]
    for (tag, path), methods in sorted(rows.items()):
        lines.append(f"| {tag} | `{path}` | {', '.join(sorted(methods))} |")
    return "\n".join(lines), sum(map(len, rows.values()))


def sync_contract(paths, update, contract=CONTRACT):
    # The read-only server in CI can check the common routes but must never
    # replace the production catalogue with its smaller view.
    common, reads = route_table(paths, False)
    writes, extra = route_table(paths, True)
    if not reads or (update and not extra):
        sys.exit("Cannot refresh the catalogue without a full, write-enabled server.")
    text = contract.read_text(encoding="utf-8")
    before, start, rest = text.partition(START)
    actual, end, after = rest.partition(END)
    if not start or not end or actual.count(WRITES) != 1 or START in actual or END in after:
        sys.exit("Missing OpenAPI table markers in docs/api-contract.md section 6.")
    expected = f"\n\n### Có ở cả hai chế độ ({reads} operation)\n\n{common}\n\n"
    if extra:
        expected += (
            f"{WRITES}\n\n### Chỉ khi bật ghi ({extra} operation)\n\n{writes}\n\n"
            f"Tổng khi bật ghi **{len(paths)} path / {reads + extra} operation**, "
            "bao gồm các route hệ thống.\n\n"
        )
    else:
        actual = actual.partition(WRITES)[0]
    if actual != expected:
        if not update:
            sys.exit("API section 6 differs. Run --update-docs against a write-enabled build.")
        contract.write_text(before + START + expected + END + after, encoding="utf-8")
        print("Updated docs/api-contract.md section 6.")
    else:
        print(f"API section 6 matches {reads + extra} mounted operations.")


def concrete_path(path):
    # Keep literal action suffixes such as {id}:approve intact.
    def sample(match):
        name = match[1].lower()
        return "1" if "id" in name or name.endswith(":long") else "test"

    return re.sub(r"\{([^{}]+)\}", sample, path)


def get(base, path, method="GET", body=None):
    data = body.encode("utf-8") if body is not None else None
    headers = {"Content-Type": "application/json"} if data is not None else {}
    request = urllib.request.Request(base + path, method=method, data=data, headers=headers)
    try:
        with urllib.request.urlopen(request, timeout=15) as response:
            return response.status, response.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as error:
        return error.code, error.read().decode("utf-8", "replace")
    except Exception as error:
        return None, str(error)


def main():
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", nargs="?", default="http://127.0.0.1:5233")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check-docs", action="store_true", help="Compare mounted routes to API section 6.")
    mode.add_argument("--update-docs", action="store_true", help="Refresh API section 6 from a write-enabled build.")
    args = parser.parse_args()
    base = args.base.rstrip("/")

    print("Reading the OpenAPI document ...")
    status, body = get(base, "/openapi/v1.json")
    if status != 200:
        print(f"FAILED: /openapi/v1.json answered {status}")
        sys.exit(1)

    document = json.loads(body)
    paths = document.get("paths", {})
    if not paths:
        sys.exit("FAILED: empty OpenAPI catalogue")
    print(f"  {len(paths)} paths, "
          f"{sum(len(v) for v in paths.values())} operations")

    failures = []
    anonymous_ok = []

    for path, operations in sorted(paths.items()):
        for method in sorted(operations):
            # The anonymous routes are the ones that are SUPPOSED to answer without a
            # token: health, readiness, the catalogue itself, sign in, refresh,
            # sign out.
            anonymous = path in ("/healthz", "/readyz", "/openapi/v1.json",
                                 "/api/v1/auth/login", "/api/v1/auth/refresh",
                                 "/api/v1/auth/logout")

            answer, text = get(
                base, concrete_path(path), method.upper(), body="{}" if method != "get" else None
            )

            if answer is None:
                failures.append(f"{method.upper():6} {path} -> no answer: {text[:120]}")
                continue

            # 500 is the failure that matters: the route exists and then something
            # broke while running it. Every other answer is honest — 400 for a body
            # that does not fit, 401 for no token, 404 for a row that is not there,
            # 422 for a rule, 503 for a database that is not there.
            if answer >= 500 and answer != 503:
                failures.append(f"{method.upper():6} {path} -> {answer} {text[:160]}")
            elif answer == 401 and not anonymous:
                # Correct: the route is protected.
                pass
            elif answer == 200 and not anonymous and "auth" not in path and "me" not in path:
                # A protected route answering 200 without a token would be a hole.
                anonymous_ok.append(f"{method.upper()} {path}")

    print()
    if anonymous_ok:
        # Recording the hole is not deciding it: a protected route that answers 200
        # without a token IS a failure, and a script that prints it and exits 0 is
        # a green checkmark over an open door.
        failures.extend(f"answers 200 without a token: {entry}" for entry in anonymous_ok)

    if failures:
        print("FAILED:")
        for failure in failures:
            print(f"  - {failure}")
        sys.exit(1)

    print(f"Every route answered. {len(paths)} paths checked.")
    if args.update_docs or args.check_docs:
        sync_contract(paths, args.update_docs)


if __name__ == "__main__":
    main()
