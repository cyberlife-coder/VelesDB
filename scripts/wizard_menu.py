"""The install wizard's interactive menu: apply the plan, show it as JSON,
quit, or choose the embeddings model. EOF or Ctrl-C quits, so piping the
wizard never blocks.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Callable

import wizard_apply
import wizard_embedder
import wizard_plan
import wizard_render


def _ask_yes_no(question: str) -> bool:
    try:
        return input(f"{question} [y/N] ").strip().lower() in ("y", "yes", "o", "oui")
    except (EOFError, KeyboardInterrupt):
        print()
        return False


def _choose_embedder(plan: dict, args) -> dict:
    """The embeddings menu: catalog + local Ollama models, ranked against
    the store. Returns the plan rebuilt for the chosen model."""
    store = wizard_embedder.read_store(Path(plan["store"]))
    url = (plan.get("embedder") or {}).get("url")
    local = wizard_embedder.Ops(url or wizard_embedder.OLLAMA_URL).tags() or []
    try:
        chosen = wizard_embedder.choose_embedder(store, local, input)
    except (EOFError, KeyboardInterrupt):
        print()
        return plan
    selection = (chosen.backend, None if chosen.backend == "hash" else chosen.model)
    return wizard_plan.build_plan(Path(args.home), Path(plan["store"]), args.mode, plan["port"],
                                  scan_cli=not args.no_cli_scan, embedder=selection, ollama_url=url)


#: The menu, as it is shown: each choice's number and label.
_MENU = (("1", "Appliquer ce plan maintenant"), ("2", "Voir le plan en JSON"),
         ("3", "Quitter sans rien changer (dry-run)"), ("4", "Choisir le modèle d'embeddings (Ollama, local)"))


def interactive_menu(plan: dict, args) -> int:
    """Numbered menu on a TTY: apply / json / quit / embeddings. EOF or
    Ctrl-C -> quit (dry-run), so piping the wizard never blocks."""
    color = wizard_render.ui_color()
    code = None
    while code is None:
        answer = _menu_answer(color)
        choice = _MENU_CHOICES.get(answer, _invalid_choice) if answer is not None else _quit
        plan, code = choice(plan, args)
    return code


def _menu_answer(color: bool) -> "str | None":
    """The menu, shown, then the user's answer, trimmed and lowercased; None
    on EOF or Ctrl-C."""
    print()
    for key, label in _MENU:
        print(wizard_render.paint(f"  [{key}] {label}", "36" if key == "1" else "0", color))
    try:
        return input("Choix [1/2/3/4] : ").strip().lower()
    except (EOFError, KeyboardInterrupt):
        print()
        return None


def _show_json(plan: dict, _args) -> "tuple[dict, int | None]":
    print(json.dumps(plan, indent=2, ensure_ascii=False))
    return plan, None


def _pick_embedder(plan: dict, args) -> "tuple[dict, int | None]":
    plan = _choose_embedder(plan, args)
    wizard_render.print_plan_pretty(plan)
    return plan, None


def _quit(plan: dict, _args) -> "tuple[dict, int | None]":
    return plan, 0


def _apply_now(plan: dict, args) -> "tuple[dict, int | None]":
    return plan, apply_and_report(plan, args.yes, " :", confirm=_ask_yes_no)


def _invalid_choice(plan: dict, _args) -> "tuple[dict, int | None]":
    print("Choix invalide.")
    return plan, None


#: What each answer to the menu does: (the plan, rebuilt or not; the exit
#: code, or None to ask again).
_MENU_CHOICES: "dict[str, Callable[[dict, object], tuple[dict, int | None]]]" = {
    "1": _apply_now, "y": _apply_now, "apply": _apply_now,
    "2": _show_json, "json": _show_json,
    "3": _quit, "q": _quit, "n": _quit, "": _quit,
    "4": _pick_embedder,
}


def apply_and_report(plan: dict, yes: bool, colon: str, **confirm: "Callable[[str], bool]") -> int:
    """Apply PLAN, printing each status under a heading (COLON is the
    French spacing of its colon, or none); the exit code: 1 when a step
    failed or was refused. CONFIRM is apply_plan's consent prompt."""
    print(f"Application du plan{colon}")
    statuses = wizard_apply.apply_plan(plan, dry=False, yes=yes, **confirm)
    for status in statuses:
        print(f"  - {status}")
    return 1 if wizard_apply.statuses_failed(statuses) else 0
