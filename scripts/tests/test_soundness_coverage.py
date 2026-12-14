"""docs/SOUNDNESS.md, held to the production files that hold `unsafe`.

`docs/reference/ARCHITECTURE.md` says each `unsafe` block is justified in
SOUNDNESS.md, and the page presents itself as a full audit with a file count.
Both were written once and the tree moved: three production files with
`unsafe` were absent from the page, and the page still described an `unsafe
fn` and a PyO3 pattern the code no longer has.

So the two lists are confronted here, in both directions:

  * every production file that holds `unsafe` is named on the page, by its
    path under `crates/velesdb-core/src/` or, for another crate, by
    `<crate>/src/<path>`;
  * every code span of the page's inventory (the `Files` column of the
    Overview table, and each `### Module` heading) names a file or a directory
    of the tree, in that same spelling, and that file or directory holds
    `unsafe`: a name that is neither is a file that was moved or removed;
  * the count the page states is the count of the tree, and the crates it
    lists are the crates those files are in.

What a production file is, and what an `unsafe` site is, are not redefined:
`check-file-budgets.py` owns the first (it leaves out `*_tests.rs`, `tests.rs`,
`tests/` and `benches/`) and `verify_unsafe_safety_template.py` the second
(`unsafe {`, `unsafe impl` and `unsafe fn`, comments scrubbed).
"""

from __future__ import annotations

import importlib.util
import re
import tempfile
import unittest
from pathlib import Path
from types import ModuleType

ROOT = Path(__file__).resolve().parent.parent.parent
PAGE = ROOT / "docs" / "SOUNDNESS.md"
CORE = "crates/velesdb-core/src/"

SPAN = re.compile(r"`([^`\n]+)`")
COUNT = re.compile(r"\*\*(\d+) production files\*\*")
CRATES = re.compile(r"production files\*\* hold `unsafe`, in the crates\s+(.*?)\.", re.S)
OVERVIEW = re.compile(r"^## Overview\n(.*?)(?=^## )", re.M | re.S)
MODULE_HEADING = re.compile(r"^### Modules?: (.*)$", re.M)


def _load(name: str) -> ModuleType:
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), ROOT / "scripts" / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


BUDGETS = _load("check-file-budgets")
TEMPLATE = _load("verify_unsafe_safety_template")


def holds_unsafe(source: str) -> bool:
    return bool(TEMPLATE.find_unsafe_sites(source) or TEMPLATE.find_unsafe_fn_sites(source))


def unsafe_files(root: Path = ROOT) -> "list[str]":
    """Repo-relative paths of the production files that hold `unsafe`."""
    found = []
    for path in sorted(root.glob("crates/*/src/**/*.rs")):
        if BUDGETS.is_scanned_file(path) and holds_unsafe(path.read_text(encoding="utf-8")):
            found.append(path.relative_to(root).as_posix())
    return found


def page_name(path: str) -> str:
    """How the page names a file: under core's `src/`, or `<crate>/src/...`."""
    return path[len(CORE):] if path.startswith(CORE) else path[len("crates/"):]


def resolved(name: str, files: "list[str]", root: Path = ROOT) -> "list[str] | None":
    """The unsafe files a name of the inventory stands for; None when it names no path."""
    name = name.removeprefix("crates/")
    for candidate in (CORE + name, "crates/" + name):
        if (root / candidate).is_dir():
            return [path for path in files if path.startswith(candidate.rstrip("/") + "/")]
        if (root / candidate).is_file():
            return [path for path in files if path == candidate]
    return None


def stale_names(page: str, root: Path = ROOT) -> "dict[str, list[str]]":
    """The inventory names that are no path of the tree, and those without `unsafe`."""
    files = unsafe_files(root)
    found = {name: resolved(name, files, root) for name in inventory_names(page)}
    return {
        "no such path": [name for name, held in found.items() if held is None],
        "no unsafe": [name for name, held in found.items() if held == []],
    }


def inventory_names(page: str) -> "list[str]":
    """The code spans of the Overview `Files` column and of the `### Module` headings."""
    names: "list[str]" = []
    overview = OVERVIEW.search(page)
    for row in (overview.group(1) if overview else "").splitlines():
        cells = row.split("|")
        if len(cells) >= 5 and "---" not in row:
            names += SPAN.findall(cells[3])
    for heading in MODULE_HEADING.findall(page):
        names += SPAN.findall(heading)
    return names


class DetectionTests(unittest.TestCase):
    def test_a_block_an_impl_and_a_function_are_sites(self) -> None:
        for source in ("let x = unsafe { *p };", "unsafe impl Send for T {}", "pub unsafe fn f() {}"):
            with self.subTest(source=source):
                self.assertTrue(holds_unsafe(source))

    def test_the_word_in_a_comment_is_not_a_site(self) -> None:
        self.assertFalse(holds_unsafe("// an `unsafe fn` by napi's design\n/// no unsafe { here }\nfn f() {}\n"))

    def test_test_modules_are_not_production_files(self) -> None:
        files = unsafe_files()
        self.assertEqual([path for path in files if path.endswith(("_tests.rs", "/tests.rs"))], [])
        self.assertIn("crates/velesdb-core/src/alloc_guard.rs", files)

    def test_a_file_of_another_crate_is_named_with_its_crate(self) -> None:
        self.assertEqual(page_name("crates/velesdb-core/src/storage/mmap.rs"), "storage/mmap.rs")
        self.assertEqual(page_name("crates/velesdb-node/src/tasks.rs"), "velesdb-node/src/tasks.rs")


class InventoryTests(unittest.TestCase):
    """A tree of four files, and a page that names them rightly or not."""

    def setUp(self) -> None:
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        sources = (("simd/dot.rs", "unsafe { k() }"), ("simd/mod.rs", "fn f() {}"), ("sim/none.rs", "fn h() {}"), ("plain.rs", "fn g() {}"))
        for name, source in sources:
            path = self.root / CORE / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(source + "\n", encoding="utf-8")

    def stale(self, heading: str) -> "dict[str, list[str]]":
        return stale_names(f"# Page\n\n### Modules: {heading}\n\nText.\n", self.root)

    def test_a_file_and_a_directory_that_hold_unsafe_are_accepted(self) -> None:
        self.assertEqual(self.stale("`simd/dot.rs` and `simd/`"), {"no such path": [], "no unsafe": []})

    def test_a_name_that_is_neither_a_file_nor_a_directory_is_refused(self) -> None:
        self.assertEqual(self.stale("`simd/dot.rs` and `simd/removed_long_ago.rs`")["no such path"], ["simd/removed_long_ago.rs"])

    def test_a_name_cut_short_is_no_path(self) -> None:
        self.assertEqual(self.stale("`simd/dot.rs` and `mod.rs`")["no such path"], ["mod.rs"])

    def test_a_file_without_unsafe_is_refused(self) -> None:
        self.assertEqual(self.stale("`simd/mod.rs`, `plain.rs`")["no unsafe"], ["simd/mod.rs", "plain.rs"])

    def test_a_directory_is_not_credited_with_the_files_of_a_longer_name(self) -> None:
        self.assertEqual(self.stale("`sim` and `sim/`")["no unsafe"], ["sim", "sim/"])

    def test_the_overview_files_column_is_read_too(self) -> None:
        page = "## Overview\n\n| Category | Usage | Files |\n|---|---|---|\n| **K** | `kernel` | `simd/gone.rs` |\n\n## Next\n"
        self.assertEqual(stale_names(page, self.root)["no such path"], ["simd/gone.rs"])


class CoverageTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.page = PAGE.read_text(encoding="utf-8")
        cls.files = unsafe_files()

    def test_every_production_file_with_unsafe_is_on_the_page(self) -> None:
        missing = [path for path in self.files if page_name(path) not in self.page]
        self.assertEqual(missing, [], "production files with `unsafe` that docs/SOUNDNESS.md does not name")

    def test_every_name_of_the_inventory_is_a_path_that_holds_unsafe(self) -> None:
        self.assertGreater(len(inventory_names(self.page)), 30, "the Overview table and the Module headings were not read")
        self.assertEqual(
            stale_names(self.page),
            {"no such path": [], "no unsafe": []},
            "code spans of the inventory of docs/SOUNDNESS.md that name no file or directory, or one without `unsafe`",
        )

    def test_the_count_the_page_states_is_the_count_of_the_tree(self) -> None:
        stated = COUNT.findall(self.page)
        self.assertEqual(stated, [str(len(self.files))], "the page states its file count once, as `**N production files**`")

    def test_the_crates_the_page_lists_are_the_crates_of_those_files(self) -> None:
        listed = CRATES.search(self.page)
        self.assertIsNotNone(listed, "the inventory line names the crates that hold `unsafe`")
        self.assertEqual(sorted(SPAN.findall(listed.group(1))), sorted({path.split("/")[1] for path in self.files}))


if __name__ == "__main__":
    unittest.main()
