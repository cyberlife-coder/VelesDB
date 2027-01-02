"""A break of the next major release passes only when it is recorded."""

from __future__ import annotations

import contextlib
import importlib.util
import io
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
SPEC = importlib.util.spec_from_file_location(
    "check_semver_breaks", ROOT / "scripts" / "check-semver-breaks.py"
)
guard = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(guard)

CHECKED = "     Checked [   0.588s] 196 checks: 194 pass, 2 fail, 0 warn, 49 skip\n"
REMOVED = """
--- failure inherent_method_missing: pub method removed or renamed ---

Description:
A publicly-visible method or associated fn is no longer available under its prior name.
        ref: https://doc.rust-lang.org/cargo/reference/semver.html#item-remove

Failed in:
  Index::gone, previously in file /tmp/target/git-v8/abc/crates/core/src/search.rs:16
  Index::gone, previously in file /tmp/target/git-v8/abc/crates/core/src/search.rs:16
"""
CHANGED = """
--- failure trait_method_parameter_count_changed: pub trait method parameter count changed ---

Description:
A trait method now takes a different number of parameters.

Failed in:
  Codec::prepare now takes 4 instead of 3 parameters, in file /home/me/core/src/codec.rs:149
"""
GONE = "inherent_method_missing: Index::gone"
PREPARE = (
    "trait_method_parameter_count_changed: "
    "Codec::prepare now takes 4 instead of 3 parameters"
)


class SemverBreaksTests(unittest.TestCase):
    def run_guard(self, report: str, recorded: str | None, *extra: str) -> tuple[int, str, str]:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "report.txt").write_text(report, encoding="utf-8")
            listed = root / "breaks.txt"
            if recorded is not None:
                listed.write_text(recorded, encoding="utf-8")
            argv = ["--root", tmp, "--recorded", "breaks.txt", "--report-file", f"{tmp}/report.txt"]
            out = io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
                code = guard.main([*argv, *extra])
            return code, out.getvalue(), listed.read_text(encoding="utf-8") if listed.exists() else ""

    def test_recorded_breaks_pass(self) -> None:
        code, _, _ = self.run_guard(CHECKED + REMOVED + CHANGED, f"# why\n\n{GONE}\n{PREPARE}\n")
        self.assertEqual(code, 0)

    def test_a_break_nobody_recorded_is_refused_and_named(self) -> None:
        code, out, _ = self.run_guard(CHECKED + REMOVED + CHANGED, f"{GONE}\n")
        self.assertEqual(code, 1)
        self.assertIn(PREPARE, out)
        self.assertNotIn(GONE, out)

    def test_a_recorded_break_that_is_gone_is_refused(self) -> None:
        code, out, _ = self.run_guard(CHECKED + CHANGED, f"{GONE}\n{PREPARE}\n")
        self.assertEqual(code, 1)
        self.assertIn(GONE, out)

    def test_no_break_and_none_recorded_passes(self) -> None:
        self.assertEqual(self.run_guard(CHECKED, "# none\n")[0], 0)

    def test_a_report_that_checked_nothing_is_no_pass(self) -> None:
        for report in (
            "",
            "error: failed to retrieve index of crate versions from registry\n",
            "     Checked [   0.000s] 0 checks: 0 pass, 245 skip\n",
        ):
            self.assertEqual(self.run_guard(report, "# none\n")[0], 2, report)

    def test_a_failure_without_an_item_is_no_pass(self) -> None:
        report = CHECKED + "\n--- failure new_lint: a shape the parser does not know ---\n"
        self.assertEqual(self.run_guard(report, "# none\n")[0], 2)

    def test_a_missing_list_is_no_pass(self) -> None:
        self.assertEqual(self.run_guard(CHECKED, None)[0], 2)

    def test_write_keeps_the_comments_at_the_head(self) -> None:
        code, _, listed = self.run_guard(CHECKED + REMOVED + CHANGED, "# why\nold: x\n", "--write")
        self.assertEqual(code, 0)
        self.assertEqual(listed, f"# why\n{GONE}\n{PREPARE}\n")


if __name__ == "__main__":
    unittest.main()
