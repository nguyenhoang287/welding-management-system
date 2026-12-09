"""Check the baseline numbers in AGENTS.md, README.md and README.vi.md against the repo.

The hand-written numbers drifted twice: AGENTS said migration 0024 / 57 tables
while the tree was at 0025 / 59, and the test breakdown named six crates while
the workspace had eleven. This script makes the prose accountable:

  * migration id and table count are derived from db/migrations/*.sql;
  * test counts are derived from cargo test --list, per crate;
  * every number the docs state must equal the derived one.

Run it after the test build (CI does); the per-crate --list then reuses the
already-built harnesses. Exit code 1 means a doc line is stale.
"""
from __future__ import annotations

import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
MIGRATIONS = ROOT / "db" / "migrations"
AGENTS = ROOT / "AGENTS.md"
README = ROOT / "README.md"
README_VI = ROOT / "README.vi.md"
READMES = (README, README_VI)
CRATES = [
    "wms-api",
    "wms-contract",
    "wms-core",
    "wms-desktop",
    "wms-file",
    "wms-manager",
    "wms-server",
    "wms-smoke",
    "wms-storage",
    "wms-sync",
    "wms-ui",
]


def sql_without_comments(text: str) -> str:
    text = re.sub(r"/\*.*?\*/", "", text, flags=re.S)
    return re.sub(r"--[^\n]*", "", text)


def schema_baseline() -> tuple[str, int]:
    files = sorted(MIGRATIONS.glob("*.sql"))
    if not files:
        raise SystemExit(f"no migrations under {MIGRATIONS}")
    latest = files[-1].name.split("_", 1)[0]
    text = sql_without_comments(
        "\n".join(path.read_text(encoding="utf-8") for path in files)
    )
    creates = {
        match.group(1).lower()
        for match in re.finditer(
            r"create\s+table\s+(?:if\s+not\s+exists\s+)?([a-z_][a-z0-9_]*)",
            text,
            re.I,
        )
    }
    drops = {
        match.group(1).lower()
        for match in re.finditer(
            r"drop\s+table\s+(?:if\s+exists\s+)?([a-z_][a-z0-9_]*)",
            text,
            re.I,
        )
    }
    # schema_migration is created by the runner, not by a migration file.
    return latest, len(creates - drops) + 1


def test_counts() -> dict[str, int]:
    counts: dict[str, int] = {}
    for crate in CRATES:
        result = subprocess.run(
            [
                "cargo",
                "test",
                "--manifest-path",
                "rust/Cargo.toml",
                "-p",
                crate,
                "--",
                "--list",
            ],
            cwd=ROOT,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        if result.returncode != 0:
            print(result.stdout)
            print(result.stderr, file=sys.stderr)
            raise SystemExit(f"cargo test --list failed for {crate}")
        counts[crate] = sum(
            1 for line in result.stdout.splitlines() if line.endswith(": test")
        )
    return counts


def require(pattern: str, text: str, label: str) -> re.Match[str]:
    match = re.search(pattern, text, re.M)
    if not match:
        raise SystemExit(f"{label}: expected pattern not found: {pattern}")
    return match


def stated_migration(text: str) -> str | None:
    """The live migration id a README states.

    The table writes the schema as a range (``0001``–``NNNN``), so match the
    range first and keep its END: the first number is always ``0001`` and says
    nothing about the tree. README.vi.md was not read at all before, which is
    how it sat 16 migrations behind.
    """
    ranged = re.search(r"migration[s]?\s+`?(\d{4})`?\s*[–-]\s*`?(\d{4})`?", text)
    if ranged:
        return ranged.group(2)
    single = re.search(r"migration\s+`?(\d{4})`?", text)
    return single.group(1) if single else None


def check_schema(latest: str, tables: int) -> list[str]:
    errors: list[str] = []
    agents = AGENTS.read_text(encoding="utf-8")

    match = require(
        r"tới\s+(\d{4})\s+\([^\n]*=\s*(\d+)\)",
        agents,
        "AGENTS.md migrations",
    )
    if (match.group(1), int(match.group(2))) != (latest, tables):
        errors.append(
            f"AGENTS.md migrations: says {match.group(1)}/{match.group(2)}, "
            f"tree has {latest}/{tables}"
        )

    for doc in READMES:
        text = doc.read_text(encoding="utf-8")
        stated = stated_migration(text)
        if stated is None:
            errors.append(f"{doc.name} migration: no migration id found")
        elif stated != latest:
            errors.append(
                f"{doc.name} migration: says {stated}, tree has {latest}"
            )
        for match in re.finditer(r"(\d+)\s+(?:bảng|tables)", text):
            if int(match.group(1)) != tables:
                errors.append(
                    f"{doc.name} table count: says {match.group(1)}, tree has {tables}"
                )
    return errors


def check_tests(counts: dict[str, int]) -> list[str]:
    errors: list[str] = []
    total = sum(counts.values())
    agents = AGENTS.read_text(encoding="utf-8")

    match = require(
        r"workspace\s+\*\*(\d+) PASS / 0 fail\*\*",
        agents,
        "AGENTS.md test total",
    )
    if int(match.group(1)) != total:
        errors.append(
            f"AGENTS.md test total: says {match.group(1)}, tree has {total}"
        )
    for crate, count in counts.items():
        match = re.search(rf"\b{re.escape(crate)}\s+(\d+)\b", agents)
        if not match:
            errors.append(f"AGENTS.md test breakdown: missing {crate}")
        elif int(match.group(1)) != count:
            errors.append(
                f"AGENTS.md {crate}: says {match.group(1)}, tree has {count}"
            )

    for doc in READMES:
        match = require(
            r"\*\*(\d+) PASS / 0 fail\*\*",
            doc.read_text(encoding="utf-8"),
            f"{doc.name} test total",
        )
        if int(match.group(1)) != total:
            errors.append(
                f"{doc.name} test total: says {match.group(1)}, tree has {total}"
            )
    return errors


def main() -> int:
    latest, tables = schema_baseline()
    counts = test_counts()
    total = sum(counts.values())
    errors = check_schema(latest, tables) + check_tests(counts)

    if errors:
        print("baseline drift:")
        for error in errors:
            print(f"  - {error}")
        print(
            f"derived: migration {latest}, tables {tables}, "
            f"tests {total} ({', '.join(f'{k} {v}' for k, v in counts.items())})"
        )
        return 1

    print(
        f"baseline ok: migration {latest}, tables {tables}, tests {total}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
