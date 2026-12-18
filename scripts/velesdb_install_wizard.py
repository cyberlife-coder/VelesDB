#!/usr/bin/env python3
"""End-user install wizard for velesdb-memory (#2759, PR-A: detection + plan).

PR-A scope: detect and PLAN, never mutate. The wizard answers three
questions before touching anything:

  1. which agent harnesses are installed on this machine (Claude Code,
     Codex, Cursor, Cline, Zed, opencode, Claude Desktop, Windsurf, Devin,
     Vibe) and whether velesdb-memory is already wired into them (stdio
     direct, or already pointing at a shared daemon);
  2. whether the store is currently LOCKED — `velesdb.lock` is a
     single-writer flock (VELES-031 DatabaseLocked in
     velesdb-core Database::open_impl): a harness running velesdb-memory
     in direct stdio holds it, and a second direct process would fail;
  3. which mode to propose: `stdio` (one harness, no lock) or `daemon`
     (several harnesses, or a lock already held — the shared HTTPS
     daemon is the workaround: it holds the lock once, every client
     connects over HTTP).

PR-B adds the apply step (binary install + client wiring + skills/hooks),
PR-C the stdio→daemon switch when the lock is held by a live harness.

This file is the entry point (the command line); the wizard's parts are its
sibling modules: wizard_harnesses (detection), wizard_store_lock (the lock),
wizard_plan (the plan), wizard_render and wizard_menu (the plan shown, the
interactive menu), wizard_apply (the apply step) with wizard_write (config
writes), wizard_binary (binary and daemon) and wizard_skills_hooks, and
wizard_resources (the bundled resources).

Usage:
    python3 scripts/velesdb_install_wizard.py                # interactive plan
    python3 scripts/velesdb_install_wizard.py --dry-run      # print plan, change nothing
    python3 scripts/velesdb_install_wizard.py --json         # machine-readable plan
"""

from __future__ import annotations

import argparse
import contextlib
import json
import os
import sys
from pathlib import Path

import wizard_apply
import wizard_embedder
import wizard_menu
import wizard_plan
import wizard_render

DEFAULT_STORE = Path.home() / ".velesdb-memory"
#: Discreet publisher marker, embedded in packaged builds and printed by
#: --version. Real code signing happens in the release pipeline (signtool /
#: codesign with CI secrets) — never in this repo.
PUBLISHER = "WiScale"
try:
    # injected at packaging time by scripts/package_wizard.py (compiled into
    # the packaged binary) — proves the artifact is an official build
    from _wizard_build_meta import BUILD_SIGNATURE, BUILD_VERSION  # type: ignore
except ImportError:
    BUILD_SIGNATURE = None
    BUILD_VERSION = None
#: The velesdb-memory release a packaged wizard was built with; a checkout
#: has no release version of its own.
__version__ = BUILD_VERSION or "source"


def _argument_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--store", default=str(DEFAULT_STORE), help="store directory (default: ~/.velesdb-memory)")
    parser.add_argument("--mode", choices=["stdio", "daemon"], default=None, help="force install mode (default: proposed)")
    parser.add_argument("--port", type=int, default=18090, help="daemon port (daemon mode)")
    parser.add_argument("--home", default=str(Path.home()), help="home directory to scan (testing)")
    parser.add_argument("--dry-run", action="store_true", help="print the plan, change nothing")
    parser.add_argument("--json", action="store_true", help="print the plan as JSON (machine-readable)")
    parser.add_argument("--no-cli-scan", action="store_true", help="detect harnesses by config files only (testing)")
    parser.add_argument("--apply", action="store_true", help="execute the plan (non-interactive)")
    parser.add_argument("--yes", action="store_true",
                        help="assume yes: install Ollama, pull the model, migrate the store, daemon installer prompts")
    parser.add_argument("--embedder", choices=["hash", "ollama"], default=None,
                        help="embedding backend (default: the model the store records, else hash)")
    parser.add_argument("--embedder-model", default=None,
                        help="Ollama embedding model, e.g. bge-m3, all-minilm, nomic-embed-text, mxbai-embed-large")
    parser.add_argument("--ollama-url", default=None,
                        help="Ollama endpoint (default: VELESDB_MEMORY_EMBEDDER_URL, else http://localhost:11434)")
    parser.add_argument("--version", action="store_true", help="print version and publisher, then exit")
    return parser


def main(argv: "list[str] | None" = None) -> int:
    _replace_unencodable()
    parser = _argument_parser()
    args = parser.parse_args(argv)
    if args.version:
        return _print_version()
    ollama_url = _checked(parser, args)
    plan = wizard_plan.build_plan(Path(args.home), Path(args.store), args.mode, args.port,
                                  scan_cli=not args.no_cli_scan, embedder=(args.embedder, args.embedder_model),
                                  ollama_url=ollama_url)
    return _run(plan, args)


def _replace_unencodable() -> None:
    """Legacy Windows consoles (cp1252/cp850) must never crash on a glyph:
    replace unencodable chars instead of raising UnicodeEncodeError."""
    for stream in (sys.stdout, sys.stderr):
        reconfigure = getattr(stream, "reconfigure", None)
        if reconfigure is not None:
            with contextlib.suppress(OSError, ValueError):
                reconfigure(errors="replace")


def _print_version() -> int:
    print(f"velesdb-install-wizard {__version__} — {PUBLISHER}")
    if BUILD_SIGNATURE:
        print(f"signature: {BUILD_SIGNATURE}")
    return 0


def _checked(parser: argparse.ArgumentParser, args: argparse.Namespace) -> "str | None":
    """The Ollama endpoint ARGS name, once they are checked: a usage error
    exits 2 (parser.error)."""
    error = _usage_error(args)
    if error:
        parser.error(error)
    try:
        return wizard_embedder.resolve_url(args.ollama_url, dict(os.environ))
    except ValueError as e:
        parser.error(str(e))


def _usage_error(args: argparse.Namespace) -> "str | None":
    """What is wrong with ARGS beyond what argparse checks, or None."""
    if args.json and args.apply:
        return "--json and --apply are mutually exclusive"
    if not 1 <= args.port <= 65535:
        return "--port must be in 1..65535"
    if args.embedder == "hash" and args.embedder_model:
        return "--embedder-model needs --embedder=ollama"
    return None


def _run(plan: dict, args: argparse.Namespace) -> int:
    """What ARGS ask of PLAN: JSON, apply, a dry run (also off a terminal),
    else the boxed plan and the interactive menu. The exit code."""
    if args.json:
        print(json.dumps(plan, indent=2, ensure_ascii=False))
        return 0
    if args.apply:
        wizard_render.print_plan(plan)
        return wizard_apply.apply_and_report(plan, args.yes, ":")
    if args.dry_run or not (sys.stdin.isatty() and sys.stdout.isatty()):
        wizard_render.print_plan(plan)
        print("\n(dry-run: --apply pour exécuter, ou lancez sans flag en interactif)", file=sys.stderr)
        return 0
    wizard_render.print_plan_pretty(plan)
    return wizard_menu.interactive_menu(plan, args)


if __name__ == "__main__":
    raise SystemExit(main())
