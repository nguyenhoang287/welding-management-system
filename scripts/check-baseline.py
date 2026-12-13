"""Check local documentation, schema and test counts. --quick never builds Rust."""
from __future__ import annotations

import argparse
import json
import os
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


def workspace_crates() -> list[str]:
    # Use Cargo's own membership rules, including excludes and globs.
    result = subprocess.run(
        [
            "cargo", "metadata", "--manifest-path", "rust/Cargo.toml",
            "--format-version", "1", "--no-deps", "--locked",
        ],
        cwd=ROOT,
        stdout=subprocess.PIPE,
        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
    )
    if result.returncode:
        raise SystemExit("Cannot read the Rust workspace with cargo metadata --locked.")
    data = json.loads(result.stdout)
    members = set(data["workspace_members"])
    return sorted(p["name"] for p in data["packages"] if p["id"] in members)


def check_links() -> list[str]:
    """Check relative Markdown links only, without fetching external resources."""
    errors = []
    docs = [
        AGENTS, *READMES, *ROOT.glob("docs/*.md"), *ROOT.glob("db/*.md"),
        *ROOT.glob("rust/*/AGENTS.md"),
    ]
    for doc in docs:
        for number, line in enumerate(doc.read_text(encoding="utf-8").splitlines(), 1):
            for link in re.findall(r"\]\(([^)\s]+)\)", line):
                path = link.split("#", 1)[0]
                if not path or re.match(r"^[a-z]+:|^//", path, re.I):
                    continue
                if not (doc.parent / path).exists():
                    errors.append(f"{doc.relative_to(ROOT)}:{number}: missing link {path}")
    return errors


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
    # Replay DDL in migration order. A later migration can reuse a dropped name.
    tables: set[str] = set()
    for verb, table in re.findall(
        r"\b(create|drop)\s+table\s+(?:if\s+(?:not\s+)?exists\s+)?([a-z_][a-z0-9_]*)",
        text,
        re.I,
    ):
        if verb.lower() == "create":
            tables.add(table.lower())
        else:
            tables.discard(table.lower())
    # schema_migration is created by the runner, not by a migration file.
    return latest, len(tables) + 1


def test_counts(crates: list[str]) -> dict[str, int]:
    # The harness lists registered tests, including #[ignore] tests. This
    # measures inventory, not executed or passing tests.
    counts: dict[str, int] = {}
    for crate in crates:
        result = subprocess.run(
            [
                "cargo",
                "test",
                "--manifest-path",
                "rust/Cargo.toml",
                "--locked",
                "-p",
                crate,
                "--",
                "--list",
            ],
            cwd=ROOT,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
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
        values = re.findall(r"(\d+)\s+(?:bảng|tables)", text)
        if not values:
            errors.append(f"{doc.name}: missing table count")
        for value in values:
            if int(value) != tables:
                errors.append(
                    f"{doc.name} table count: says {value}, tree has {tables}"
                )
    return errors


def check_tests(crates: list[str], counts: dict[str, int] | None = None) -> list[str]:
    errors: list[str] = []
    agents = AGENTS.read_text(encoding="utf-8")
    breakdown = require(
        r"workspace\s+\*\*(\d+) registered tests\*\*\s*\(([^)]*)\)",
        agents,
        "AGENTS.md test total and crate counts",
    )
    entries = re.findall(r"\b(wms-[\w-]+)\s+(\d+)\b", breakdown.group(2))
    stated = {name: int(n) for name, n in entries}
    if len(stated) != len(entries):
        errors.append("AGENTS.md: duplicate crate count")
    for crate in sorted(set(stated) - set(crates)):
        errors.append(f"AGENTS.md test breakdown: unknown {crate}")
    for crate in crates:
        if crate not in stated:
            errors.append(f"AGENTS.md test breakdown: missing {crate}")
        elif counts is not None and stated[crate] != counts[crate]:
            errors.append(f"AGENTS.md {crate}: says {stated[crate]}, tree has {counts[crate]}")

    total = sum((stated if counts is None else counts).values())
    source = "breakdown" if counts is None else "tree"
    if int(breakdown.group(1)) != total:
        errors.append(
            f"AGENTS.md test total: says {breakdown.group(1)}, {source} has {total}"
        )

    for doc in READMES:
        match = require(
            r"\*\*(\d+) (?:registered tests|test đã đăng ký)\*\*",
            doc.read_text(encoding="utf-8"),
            f"{doc.name} test total",
        )
        if int(match.group(1)) != total:
            errors.append(
                f"{doc.name} test total: says {match.group(1)}, {source} has {total}"
            )
    return errors


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--quick", action="store_true",
        help="Check links, schema, crate names and stated totals without cargo test.",
    )
    args = parser.parse_args()
    os.environ.setdefault("CARGO_BUILD_JOBS", "2")
    latest, tables = schema_baseline()
    crates = workspace_crates()
    errors = check_links() + check_schema(latest, tables)
    # Fail on stale links or inconsistent totals before invoking test harnesses.
    errors += check_tests(crates)
    summary = f"migration {latest}, tables {tables}, crates {len(crates)}"
    if not errors and not args.quick:
        counts = test_counts(crates)
        errors = check_tests(crates, counts)
        summary += f", tests {sum(counts.values())}"
    elif args.quick:
        summary += " (quick check, Rust tests not counted)"

    if errors:
        print("baseline drift:")
        for error in errors:
            print(f"  - {error}")
        print(f"derived: {summary}")
        return 1

    print(f"baseline ok: {summary}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
