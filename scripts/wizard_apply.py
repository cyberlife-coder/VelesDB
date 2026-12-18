"""The install wizard's apply step: the plan, executed.

apply_plan refuses the whole plan when a config it would rewrite is
refused, then prepares Ollama and the embedder, the binary or the shared
daemon (whose /health must answer before any harness is rewired), wires
every installed harness, and installs the skills and hooks. Each step
returns a status; statuses_failed says whether one failed or was refused.
"""

from __future__ import annotations

from pathlib import Path
from typing import Callable

import wizard_binary
import wizard_embedder
import wizard_harnesses
import wizard_plan
import wizard_skills_hooks
import wizard_write


_NOT_REWIRED = "harnesses: NOT rewired — configs untouched"


def _readable_store(plan: dict, embedder: "wizard_embedder.Embedder",
                    session: "wizard_embedder.Session") -> "tuple[str | None, list[str], bool]":
    """(binary path, statuses, ok). stdio needs a binary on disk; so does a
    store migration, which must also precede any daemon start (the daemon
    refuses a store its embedder cannot read)."""
    daemon = plan["proposed_mode"] == "daemon"
    store = Path(plan["store"])
    statuses: list[str] = []
    bin_path = None
    if not daemon or wizard_embedder.needs_migration(embedder, store):
        bin_path, status = wizard_binary.ensure_binary(plan["platform"], dry=session.dry)
        statuses.append(status)
    ok, more = wizard_embedder.reconcile_store(embedder, store, bin_path, session, locked=plan.get("lock", {}).get("locked", False))
    return bin_path, statuses + more, ok


def _prepare_server(plan: dict, embedder: "wizard_embedder.Embedder",
                    session: "wizard_embedder.Session") -> "tuple[str | None, list[str], bool]":
    """(binary path, statuses, ok to wire). Daemon mode delegates the binary
    to install-memory-daemon, then needs /health to answer before any
    harness is rewired."""
    bin_path, statuses, ok = _readable_store(plan, embedder, session)
    if not ok:
        return None, statuses + [_NOT_REWIRED], False
    if plan["proposed_mode"] != "daemon":
        return bin_path, statuses, True
    if session.dry:
        return None, statuses + ["daemon: would run install-memory-daemon (installs the binary), then probe /health"], True
    ok, detail = wizard_binary.run_daemon_installer(plan["platform"], plan.get("port", 18090), Path(plan["store"]),
                                                    session.yes, embedder)
    if not ok:
        return None, statuses + [f"daemon: FAILED — {detail}",
                                 "harnesses: NOT rewired — the daemon endpoint is not answering; configs untouched"], False
    return None, statuses + [f"daemon: up — {detail}"], True


def _wire_planned(plan: dict, bin_path: "str | None", env: "dict[str, str]", dry: bool) -> "list[str]":
    """Wire every installed harness to the plan's mode."""
    mode, port = plan["proposed_mode"], plan.get("port", 18090)
    url = wizard_write.daemon_url(port) if mode == "daemon" else None
    statuses = []
    for h in (h for h in plan["harnesses"] if h["installed"]):
        if wizard_plan.is_wired_to(h, url):
            statuses.append(f"{h['name']}: already wired to {url} — untouched")
        elif wizard_harnesses.skip_reason(h):
            statuses.append(wizard_harnesses.skipped(h["name"], wizard_harnesses.skip_reason(h)))
        else:
            statuses.append(wizard_write.wire_harness(h, mode, bin_path, port, env, dry=dry))
    return statuses


_NOTHING_APPLIED = "nothing applied — fix or remove the config(s) above, then re-run the wizard"


def _refused_configs(plan: dict) -> "list[str]":
    """A REFUSED status per installed harness whose config is refused
    (unreadable, or one the writers would not replace)."""
    return [f"{h['name']}: REFUSED — {h['config_error']}" for h in plan["harnesses"]
            if h["installed"] and h.get("config_error")]


def _decline(_question: str) -> bool:
    """--apply asks nothing: a step needing consent is refused unless --yes."""
    return False


def apply_plan(plan: dict, dry: bool = True, yes: bool = False,
               confirm: "Callable[[str], bool]" = _decline) -> list[str]:
    """Execute the plan's actions. Returns per-action status strings; any
    status containing FAILED or REFUSED means the apply did not fully succeed
    (main() turns that into a non-zero exit code). A planned harness whose
    config is refused refuses the whole plan before any step runs: no
    Ollama, no binary, no daemon, no harness."""
    refused = _refused_configs(plan)
    if refused:
        return refused + [_NOTHING_APPLIED]
    wanted = wizard_plan.plan_embedder(plan)
    session = wizard_embedder.Session(wizard_embedder.Ops(wanted.url or wizard_embedder.OLLAMA_URL), confirm,
                                      yes=yes, dry=dry)
    embedder, statuses = wizard_embedder.prepare_ollama(wanted, plan["platform"]["os"], session)
    if embedder is None:
        return statuses + [_NOT_REWIRED]
    bin_path, more, ok = _prepare_server(plan, embedder, session)
    statuses += more
    if not ok:
        return statuses
    statuses += _wire_planned(plan, bin_path, wizard_plan.server_env(Path(plan["store"]), embedder), dry)
    if not dry:
        statuses += wizard_skills_hooks.install_skills(plan) + wizard_skills_hooks.install_hooks(plan)
    return statuses


def statuses_failed(statuses: "list[str]") -> bool:
    return any(("FAILED" in st or "REFUSED" in st) for st in statuses)


def apply_and_report(plan: dict, yes: bool, colon: str, **confirm: "Callable[[str], bool]") -> int:
    """Apply PLAN, printing each status under a heading (COLON is the
    French spacing of its colon, or none); the exit code: 1 when a step
    failed or was refused. CONFIRM is apply_plan's consent prompt."""
    print(f"Application du plan{colon}")
    statuses = apply_plan(plan, dry=False, yes=yes, **confirm)
    for status in statuses:
        print(f"  - {status}")
    return 1 if statuses_failed(statuses) else 0
