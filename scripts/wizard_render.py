"""The install wizard's plan, as text.

print_plan prints it plainly; print_plan_pretty draws it in a box for an
interactive terminal, stdlib only and identical on Windows, macOS and
Linux: a Unicode box when the console is UTF-8, ASCII on legacy Windows
consoles (cp1252/cp850), ANSI colors only when the terminal advertises
support.
"""

from __future__ import annotations

import os
import shutil
import sys
import textwrap


def _embedder_line(plan: dict) -> str:
    e = plan.get("embedder")
    if not e:
        return "hash"
    dim = f"{e['dimension']}d" if e["dimension"] else "?d"
    stored = f"{e['store_model'] or 'non enregistré'}, {e['store_dimension']}d" if e["store_dimension"] else "aucun store"
    return f"{e['backend']}/{e['model']} ({dim}) — store : {stored} → {e['verdict']}"


def _lock_holder_label(lock: dict, unknown: str) -> str:
    return f"pid {lock['holder_pid']} ({lock['holder_cmd']})" if lock["holder_pid"] else unknown


def _entry_label(harness: dict) -> str:
    if harness.get("config_error"):
        return "refused"
    if harness.get("config_skipped"):
        return "not read"
    return harness["velesdb_memory_entry"] or "absent"


def _action_line(action: dict) -> str:
    line = f"{action['step']}: {action.get('harness', action.get('detail', ''))}"
    if action.get("from"):
        line += f" {_endpoint(action['from'], action.get('from_url'))}->{_endpoint(action['to'], action.get('to_url'))}"
        line += f" — {action['path']}" if action.get("path") else ""
        line += "".join(f"; its stale entry in {file} removed" for file in action.get("stale") or ())
    elif action.get("harness") and action.get("detail"):
        line += f" — {action['detail']}"
    return line.strip()


def _plan_notes(plan: dict, colon: str) -> "list[str]":
    """The checks the plan ran, then what it warns about, one line each."""
    return ([f"Vérifié{colon} {check}" for check in plan.get("checks", [])]
            + [f"Attention{colon} {warning}" for warning in plan.get("warnings", [])])


def _endpoint(mode: str, url: "str | None") -> str:
    """A wire action's side, with its URL: a port change then reads as one."""
    return f"{mode} ({url})" if url else mode


def _print_harnesses(plan: dict) -> None:
    installed = [h for h in plan["harnesses"] if h["installed"]]
    for h in installed:
        print(f"  - {h['name']}: velesdb-memory = {_entry_label(h)}" + (f" ({h['config']})" if h["config"] else ""))
    if not installed:
        print("  (aucun)")


def print_plan(plan: dict) -> None:
    p = plan["platform"]
    print(f"Platform: {p['os']}/{p['arch']}")
    print(f"Store:    {plan['store']}")
    lock = plan["lock"]
    if lock["locked"]:
        print(f"Lock:     HELD by {_lock_holder_label(lock, 'unknown pid')} — a live process owns the store (VELES-031)")
    else:
        print("Lock:     free")
    print(f"Mode proposé: {plan['proposed_mode']}")
    print(f"Embeddings: {_embedder_line(plan)}")
    print("Harnais détectés:")
    _print_harnesses(plan)
    print("Actions prévues:")
    for a in plan["actions"]:
        print(f"  - {_action_line(a)}")
    if not plan["actions"]:
        print("  (aucune — déjà à jour)")
    for note in _plan_notes(plan, ":"):
        print(note)


def _ui_charset(enc: "str | None" = None) -> tuple[str, str, str, str, str, str]:
    """Box-drawing charset: Unicode on UTF-8 consoles, ASCII on legacy Windows
    consoles (cp1252/cp850). Returns (top-left, horiz, vert, top-right,
    bottom-left, bottom-right)."""
    enc = (enc if enc is not None else (sys.stdout.encoding or "")).lower()
    if "utf" in enc or enc == "cp65001":
        return "┌", "─", "│", "┐", "└", "┘"
    return "+", "-", "|", "+", "+", "+"


def ui_color() -> bool:
    if os.environ.get("NO_COLOR"):
        return False
    enc = (sys.stdout.encoding or "").lower()
    if "utf" not in enc or not sys.stdout.isatty():
        return False
    return os.name != "nt" or bool(os.environ.get("WT_SESSION") or os.environ.get("ANSICON"))


def paint(text: str, code: str, color: bool) -> str:
    return f"\033[{code}m{text}\033[0m" if color else text


def _box(title: str, lines: list[str], color: bool, enc: "str | None" = None, max_width: int = 100) -> str:
    """Draw a box, wrapping content to the terminal width (capped) so long
    action lines never blow up the layout."""
    tl, hz, vr, tr, bl, br = _ui_charset(enc)
    term = shutil.get_terminal_size(fallback=(80, 24)).columns
    width = min(max([len(title) + 4] + [len(x) for x in lines] + [40]), max_width, max(term, 40))
    wrapped: list[str] = []
    for x in lines:
        if not x:
            wrapped.append("")
            continue
        indent = "  " if x.startswith("  ") else ""
        wrapped.extend(textwrap.wrap(x, width=width - 4, subsequent_indent=indent) or [""])
    width = max([len(title) + 4] + [len(x) for x in wrapped] + [40])
    out = [paint(f"{tl}{hz} {title} {hz * max(width - len(title) - 3, 0)}{tr}".rstrip(), "1", color)]
    for x in wrapped:
        pad = width - len(x) - 1
        out.append(f"{vr} {x}{' ' * max(pad, 0)}{vr}")
    out.append(f"{bl}{hz * (width - 2)}{br}")
    return "\n".join(out)


def _pretty_lock_line(lock: dict, color: bool) -> str:
    if lock["locked"]:
        return paint(f"VERROUILLÉ par {_lock_holder_label(lock, 'pid inconnu')} (VELES-031)", "31", color)
    return paint("libre", "32", color)


def print_plan_pretty(plan: dict) -> None:
    """Boxed rendering of the plan for interactive terminals."""
    color = ui_color()
    p = plan["platform"]
    lock_line = _pretty_lock_line(plan["lock"], color)
    lines = [
        f"Plateforme : {p['os']}/{p['arch']}",
        f"Store      : {plan['store']}",
        f"Lock       : {lock_line}",
        f"Mode proposé : {paint(plan['proposed_mode'], '36', color)}",
        f"Embeddings : {_embedder_line(plan)}",
        "",
        "Harnais détectés :",
    ]
    installed = [h for h in plan["harnesses"] if h["installed"]]
    for h in installed:
        lines.append(f"  • {h['name']} — velesdb-memory = {_entry_label(h)}")
    if not installed:
        lines.append("  (aucun)")
    lines += ["", "Actions prévues :"]
    for a in plan["actions"]:
        lines.append(f"  • {_action_line(a)}")
    if not plan["actions"]:
        lines.append("  (aucune — déjà à jour)")
    lines += _plan_notes(plan, " :")
    print(_box("velesdb-memory — assistant d'installation", lines, color))
