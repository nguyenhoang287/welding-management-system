"""Regression tests for the documentation checks. No DB, Rust build or HTTP needed."""

import importlib.util
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch


def load_script(name):
    path = Path(__file__).resolve().parents[1] / f"{name}.py"
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


baseline = load_script("check-baseline")
api = load_script("verify-api")


class BaselineTests(unittest.TestCase):
    def test_recreated_table_counts_once_and_runner_adds_ledger(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "0001_a.sql").write_text("CREATE TABLE thing (id int);", encoding="utf-8")
            (root / "0002_b.sql").write_text(
                "DROP TABLE IF EXISTS thing; -- CREATE TABLE ignored (id int);\n"
                "CREATE TABLE IF NOT EXISTS thing (id bigint);", encoding="utf-8",
            )
            with patch.object(baseline, "MIGRATIONS", root):
                self.assertEqual(baseline.schema_baseline(), ("0002", 2))

    def test_quick_mode_skips_test_builds(self):
        with (
            patch("sys.argv", ["check-baseline.py", "--quick"]),
            patch.object(baseline, "workspace_crates", return_value=["wms-example"]),
            patch.object(baseline, "test_counts") as counts,
            patch.object(baseline, "check_tests", return_value=[]),
            patch.object(baseline, "check_schema", return_value=[]),
            patch.object(baseline, "check_links", return_value=[]),
            patch("builtins.print"),
        ):
            self.assertEqual(baseline.main(), 0)
            counts.assert_not_called()

    def test_quick_mode_detects_wrong_crate_and_total(self):
        with tempfile.TemporaryDirectory() as temp:
            doc = Path(temp) / "AGENTS.md"
            doc.write_text("workspace **3 registered tests** (wms-old 2)", encoding="utf-8")
            with patch.object(baseline, "AGENTS", doc), patch.object(baseline, "READMES", ()):
                errors = baseline.check_tests(["wms-new"])
                self.assertIn("AGENTS.md test breakdown: missing wms-new", errors)
                self.assertIn("AGENTS.md test breakdown: unknown wms-old", errors)
                self.assertTrue(any("test total" in msg for msg in errors))

    def test_registered_inventory_does_not_use_historical_pass_totals(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            agents, english, vietnamese = (
                root / name for name in ("AGENTS.md", "README.md", "README.vi.md")
            )
            agents.write_text(
                "workspace **3 registered tests** (wms-example 3)\nPrevious run: 2 passed.",
                encoding="utf-8",
            )
            english.write_text("**3 registered tests**\nPrevious run: 2 passed.", encoding="utf-8")
            vietnamese.write_text("**3 test đã đăng ký**\nLần trước: 2 đạt.", encoding="utf-8")
            with (
                patch.object(baseline, "AGENTS", agents),
                patch.object(baseline, "READMES", (english, vietnamese)),
            ):
                self.assertEqual(baseline.check_tests(["wms-example"], {"wms-example": 3}), [])
                self.assertIn(
                    "AGENTS.md wms-example: says 3, tree has 4",
                    baseline.check_tests(["wms-example"], {"wms-example": 4}),
                )

    def test_links_are_relative_to_document(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            doc = root / "AGENTS.md"
            doc.write_text("[self](AGENTS.md#part)\n[stale](removed.md)", encoding="utf-8")
            with (
                patch.object(baseline, "ROOT", root),
                patch.object(baseline, "AGENTS", doc),
                patch.object(baseline, "READMES", ()),
            ):
                self.assertEqual(baseline.check_links(), ["AGENTS.md:2: missing link removed.md"])


class CatalogueTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.doc = Path(temp.name) / "contract.md"
        self.doc.write_text(
            f"intro\n{api.START}\n{api.WRITES}\n{api.END}\nafter\n", encoding="utf-8"
        )
        read = {"tags": ["Jobs"]}
        write = {"tags": ["Jobs"], "x-wms-write": True}
        self.common = {"/jobs": {"get": read}}
        self.full = {"/jobs": {"get": read, "post": write}, "/jobs/{id}:approve": {"post": write}}

    def test_update_is_repeatable_and_handles_mixed_paths(self):
        api.sync_contract(self.full, True, self.doc)
        result = self.doc.read_text(encoding="utf-8")
        self.assertIn("2 path / 3 operation", result)
        self.assertTrue(result.startswith("intro\n") and result.endswith("\nafter\n"))
        api.sync_contract(self.common, False, self.doc)
        api.sync_contract(dict(reversed(self.full.items())), False, self.doc)
        self.assertEqual(self.doc.read_text(encoding="utf-8"), result)
        self.assertEqual(api.concrete_path("/jobs/{id}:approve"), "/jobs/1:approve")

    def test_same_totals_do_not_hide_renamed_write_route(self):
        api.sync_contract(self.full, True, self.doc)
        renamed = self.full.copy()
        renamed["/jobs/{id}:close"] = renamed.pop("/jobs/{id}:approve")
        with self.assertRaises(SystemExit):
            api.sync_contract(renamed, False, self.doc)

    def test_read_only_update_and_stale_tables_fail_without_editing(self):
        before = self.doc.read_bytes()
        with self.assertRaises(SystemExit):
            api.sync_contract(self.common, True, self.doc)
        with self.assertRaises(SystemExit):
            api.sync_contract(self.full, False, self.doc)
        self.assertEqual(self.doc.read_bytes(), before)

    def test_missing_markers_leave_document_intact(self):
        self.doc.write_text("no markers", encoding="utf-8")
        with self.assertRaises(SystemExit):
            api.sync_contract(self.full, True, self.doc)
        self.assertEqual(self.doc.read_text(encoding="utf-8"), "no markers")
