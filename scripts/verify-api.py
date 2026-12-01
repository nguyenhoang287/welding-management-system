"""Probe every endpoint the server publishes, and report what it answers.

A build proves the code compiles. A unit test proves a rule. Neither proves that
the ROUTE exists, that its parameters bind, or that it refuses an anonymous
caller instead of throwing. Those are the failures that reach a user, and the
only way to see them is to ask the running server.

It reads the OpenAPI document the server publishes, so it covers every route
automatically rather than a list somebody has to keep in step.
"""
import json
import sys
import urllib.error
import urllib.request

sys.stdout.reconfigure(encoding="utf-8", errors="replace")

BASE = sys.argv[1] if len(sys.argv) > 1 else "http://127.0.0.1:5233"


def get(path, method="GET", body=None):
    data = body.encode("utf-8") if body is not None else None
    headers = {"Content-Type": "application/json"} if data is not None else {}
    request = urllib.request.Request(BASE + path, method=method, data=data, headers=headers)
    try:
        with urllib.request.urlopen(request, timeout=15) as response:
            return response.status, response.read().decode("utf-8", "replace")
    except urllib.error.HTTPError as error:
        return error.code, error.read().decode("utf-8", "replace")
    except Exception as error:
        return None, str(error)


print("Reading the OpenAPI document ...")
status, body = get("/openapi/v1.json")
if status != 200:
    print(f"FAILED: /openapi/v1.json answered {status}")
    sys.exit(1)

document = json.loads(body)
paths = document.get("paths", {})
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

        # A path with a parameter in it needs a value. Any value will do: what is
        # being checked is that the ROUTE resolves and the parameters bind, not
        # that the row exists.
        concrete = path
        for part in path.split("/"):
            if part.startswith("{") and part.endswith("}"):
                name = part[1:-1]
                if name.endswith(":long") or name == "id" or "id" in name.lower():
                    concrete = concrete.replace(part, "1")
                else:
                    concrete = concrete.replace(part, "test")

        answer, text = get(concrete, method.upper(), body="{}" if method != "get" else None)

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
