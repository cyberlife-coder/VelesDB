"""The per-crate AGENTS.md pages, held to the crates and the CI they describe.

Each crate carries a short contract page beside the root `AGENTS.md`. A page
states facts other files own, and the page of `velesdb-rustdoc-guard` had
drifted on every one of them: it described a crate that guards rustdoc builds
(the crate checks the descriptions two other crates publish), named a lint no
crate root denies, and linked a README the crate does not have.

So the copies are derived here instead of trusted:

  * a relative link on a page resolves to a file;
  * a `rustdoc::` lint a page names is denied at a crate root;
  * a `cargo test` command a page gives with its CI leg names only packages
    that leg tests;
  * the page of a crate others take as a path dev-dependency names each of
    them, which is how it says what the crate is for.

Regex over the files, standard library only, as `test_ci_gate_reachability.py`
explains for the suites about the gates.
"""

from __future__ import annotations

import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
CRATES = ROOT / "crates"
CI = ROOT / ".github" / "workflows" / "ci.yml"

RELATIVE_LINK = re.compile(r"\]\((?!https?://|mailto:|#)([^)#\s]+)(?:#[^)]*)?\)")
RUSTDOC_LINT = re.compile(r"rustdoc::([a-z_]+)")
CRATE_DENY = re.compile(r"^#!\[deny\(([^\]]*)\)\]", re.M)
LEG_ROW = re.compile(r"\{ leg: ([\w-]+), +pkgs: \"([^\"]*)\"")
LEG_COMMAND = re.compile(r"`(cargo test [^`\n]*)` \(CI leg `([\w-]+)`\)")
PACKAGE = re.compile(r"-p ([\w-]+)")
PATH_DEPENDENCY = re.compile(r"^([\w-]+) = \{ path = \"\.\./([\w-]+)\"", re.M)
DEV_SECTION = re.compile(r"^\[dev-dependencies\]\n(.*?)(?=^\[|\Z)", re.M | re.S)


def pages() -> "dict[str, str]":
    """Crate name to the text of its contract page."""
    found = sorted(CRATES.glob("*/AGENTS.md"))
    return {page.parent.name: page.read_text(encoding="utf-8") for page in found}


def denied_rustdoc_lints() -> "set[str]":
    """The `rustdoc::` lints some crate root denies."""
    lints: "set[str]" = set()
    for root in sorted(CRATES.glob("*/src/lib.rs")):
        for attribute in CRATE_DENY.findall(root.read_text(encoding="utf-8")):
            lints.update(RUSTDOC_LINT.findall(attribute))
    return lints


def leg_packages() -> "dict[str, set[str]]":
    """Test matrix leg to the packages it tests."""
    rows = LEG_ROW.findall(CI.read_text(encoding="utf-8"))
    return {leg: set(PACKAGE.findall(pkgs)) for leg, pkgs in rows}


def dev_dependents(crate: str) -> "list[str]":
    """The crates that take `crate` as a path dev-dependency."""
    takers = []
    for manifest in sorted(CRATES.glob("*/Cargo.toml")):
        sections = DEV_SECTION.findall(manifest.read_text(encoding="utf-8"))
        named = {path for body in sections for _, path in PATH_DEPENDENCY.findall(body)}
        if crate in named:
            takers.append(manifest.parent.name)
    return takers


class ReaderTests(unittest.TestCase):
    """The readers find what they are held against, or the suite proves nothing."""

    def test_every_crate_page_is_read(self) -> None:
        self.assertGreaterEqual(len(pages()), 11)

    def test_the_denied_lints_are_read(self) -> None:
        self.assertIn("broken_intra_doc_links", denied_rustdoc_lints())

    def test_the_matrix_legs_are_read(self) -> None:
        legs = leg_packages()
        self.assertIn("velesdb-core", legs["core"])
        self.assertGreater(len(legs["rest"]), 1)

    def test_a_path_dev_dependency_is_read(self) -> None:
        self.assertIn("velesdb-memory", dev_dependents("velesdb-rustdoc-guard"))


class CratePageTests(unittest.TestCase):
    """Every fact a crate page copies is the fact its owner states."""

    def test_a_relative_link_resolves(self) -> None:
        for crate, text in pages().items():
            for target in RELATIVE_LINK.findall(text):
                with self.subTest(crate=crate, link=target):
                    self.assertTrue((CRATES / crate / target).exists())

    def test_a_named_rustdoc_lint_is_denied_at_a_crate_root(self) -> None:
        denied = denied_rustdoc_lints()
        for crate, text in pages().items():
            for lint in sorted(set(RUSTDOC_LINT.findall(text))):
                with self.subTest(crate=crate, lint=lint):
                    self.assertIn(lint, denied)

    def test_a_command_given_with_its_leg_names_packages_the_leg_tests(self) -> None:
        legs = leg_packages()
        cited = 0
        for crate, text in pages().items():
            for command, leg in LEG_COMMAND.findall(text):
                cited += 1
                with self.subTest(crate=crate, leg=leg):
                    self.assertIn(leg, legs)
                    self.assertLessEqual(set(PACKAGE.findall(command)), legs[leg])
        self.assertGreater(cited, 0)

    def test_a_dev_dependency_crate_names_the_crates_that_take_it(self) -> None:
        checked = 0
        for crate, text in pages().items():
            for taker in dev_dependents(crate):
                checked += 1
                with self.subTest(crate=crate, taker=taker):
                    self.assertIn(f"`{taker}`", text)
        self.assertGreater(checked, 0)


if __name__ == "__main__":
    unittest.main()
