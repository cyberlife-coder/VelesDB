"""The install wizard's plan: what apply would do, decided before anything
is touched.

build_plan detects the harnesses and the store lock, proposes a mode —
`stdio` (one harness, no lock) or `daemon` (several harnesses, or a lock
already held: the shared HTTPS daemon holds it once and every client
connects over HTTP) — chooses the embedder against the store, and lists an
action per harness: wire, create, skip or refuse. A config the writers
would refuse is refused by the plan, so apply refuses it before any step.
"""

from __future__ import annotations

from pathlib import Path

import wizard_binary
import wizard_bridge
import wizard_claude
import wizard_embedder
import wizard_entries
import wizard_harnesses
import wizard_mcp_config
import wizard_paths
import wizard_settings_lock
import wizard_store_lock
import wizard_write


def propose_mode(harnesses: list[dict], lock: dict) -> str:
    """daemon when the store lock is held by ANY live process (a second direct
    writer would fail with VELES-031) or several harnesses are installed;
    stdio for the single-harness, lock-free case."""
    if lock["locked"]:
        return "daemon"
    installed = [h for h in harnesses if h["installed"]]
    return "daemon" if len(installed) > 1 else "stdio"


def build_plan(home: Path, store: Path, mode: str | None, port: int, scan_cli: bool = True,
               embedder: "tuple[str | None, str | None]" = (None, None), ollama_url: "str | None" = None) -> dict:
    """`embedder` is (--embedder, --embedder-model); unset, the store's
    recorded model is kept (see wizard_embedder.default_embedder).
    `ollama_url` is a non-default Ollama endpoint (wizard_embedder.resolve_url)."""
    plat = wizard_paths.detect_platform()
    harnesses = wizard_harnesses.detect_harnesses(home, plat["os"], scan_cli=scan_cli)
    lock = wizard_store_lock.detect_lock(store)
    proposed = mode or propose_mode(harnesses, lock)
    actions = []
    if lock["locked"] and wizard_store_lock.lock_holder_is_memory(lock):
        actions.append(
            {"step": "lock-switch",
             "detail": f"store lock held by direct velesdb-memory pid {lock['holder_pid']} "
                       f"({lock['holder_cmd']}) — switch that harness from stdio to the shared daemon"}
        )
    if proposed == "daemon":
        actions.append(
            {"step": "daemon", "detail": f"one shared HTTPS daemon on 127.0.0.1:{port} holds the lock once (install-memory-daemon)"}
        )
    profile = wizard_embedder.read_store(store)
    chosen = wizard_embedder.describe(wizard_embedder.select_embedder(*embedder, profile, url=ollama_url), profile)
    actions += _embedder_actions(chosen)
    actions += _harness_actions(harnesses, proposed, port, server_env(store, wizard_embedder.from_plan(chosen)))
    return {
        "platform": plat,
        "store": str(store),
        "port": port,
        "lock": lock,
        "harnesses": harnesses,
        "proposed_mode": proposed,
        "embedder": chosen,
        "actions": actions,
        "checks": _plan_checks(harnesses),
        "warnings": _plan_warnings(harnesses),
    }


def _plan_warnings(harnesses: "list[dict]") -> "list[str]":
    """What the plan leaves as it is and the user should know about: a Claude
    Code local-scope entry takes precedence over the user scope in its
    project, and the wizard edits only the user scope; a file the harness
    read before that cannot be read, or that its client is writing, may still
    hold our entry; a client's lock left by a crash."""
    installed = [h for h in harnesses if h["installed"]]
    return [*(f"{h['name']}: a local-scope velesdb-memory entry in {', '.join(h['local_scope_projects'])} "
              f"takes precedence there over the one the wizard writes (user scope), and the wizard does not "
              f"edit project scopes — check with `claude mcp list` in that project"
              for h in installed if h.get("local_scope_projects")),
            *(warning for h in installed for warning in _legacy_warnings(h))]


def _legacy_warnings(h: dict) -> "list[str]":
    """What may be left in the files harness H read before, and its locks."""
    return [*(f"{h['name']}: a stale velesdb-memory entry may remain in {path} — {reason}; "
              f"remove it by hand if it is there" for path, reason in h.get("legacy_unread", {}).items()),
            *(f"{h['name']}: its stale velesdb-memory entry is left in {path} — {reason}"
              for path, reason in h.get("legacy_locked", {}).items()), *wizard_settings_lock.stale_warnings(h)]


def _harness_actions(harnesses: "list[dict]", mode: str, port: int,
                     env: "dict[str, str] | None" = None) -> "list[dict]":
    """A wire action per installed harness not yet wired to this target, a
    skip for each the writer would not rewrite, and a refusal for each whose
    config is refused: apply then changes nothing at all. ENV is a stdio
    entry's environment (server_env)."""
    installed = [h for h in harnesses if h["installed"]]
    target = wizard_write.wire_target(mode, port, installed, env=env)
    for h in installed:
        h["legacy_locked"] = _legacy_locks(h)
        h.update(_writer_verdict(h, target), **_planned_bridge(h, target))
    found = (_harness_action(h, target.transport, target.url) for h in installed)
    return [action for action in found if action is not None]


def _legacy_locks(h: dict) -> "dict[str, str]":
    """The files H read before, holding our entry, that their client is
    writing: why each is left."""
    refusals = {file: wizard_settings_lock.refusal(Path(file), h["kind"]) for file in h.get("legacy_configs", [])}
    return {file: refusal for file, refusal in refusals.items() if refusal}


def _writer_verdict(h: dict, target: "wizard_entries.Target") -> dict:
    """The writer's own refusal or skip of a config the plan rewrites, and of
    no other: the file it would not replace (config_write_refusal), or the
    rewrite apply would write, built dry and in memory. The plan shows it,
    and apply skips or refuses as planned. The binary and the environment
    do not change whether a config can be rewritten."""
    if h["kind"] == "claude-cli":
        return _claude_verdict(h, target)
    if not _rewritten(h, target.url):
        return {}
    for path, build in wizard_write.writes(h, target):
        refusal = wizard_write.config_write_refusal(path, h["kind"])
        if refusal:
            return {"config_error": refusal}
        try:
            build()
        except wizard_mcp_config.Unreadable as e:
            return {"config_error": str(e)}
        except wizard_mcp_config.Unrewritable as e:
            return {"config_skipped": str(e)}
    return {}


def _claude_verdict(h: dict, target: "wizard_entries.Target") -> dict:
    """Claude Code refused when its CLI would mangle a value of the entry
    apply passes it (wizard_claude.refusal), for each binary apply may wire."""
    if h.get("config_error") or is_wired_to(h, target.url):
        return {}
    targets = [target] if target.transport == "http" else \
        [target._replace(bin_path=str(path)) for path in wizard_binary.planned_binaries()]
    refusal = next(filter(None, (wizard_claude.refusal(h, each) for each in targets)), None)
    return {"config_error": refusal} if refusal else {}


def _rewritten(h: dict, url: "str | None") -> bool:
    """Whether apply rewrites the harness's config file."""
    unread = h.get("config_error") or h.get("config_skipped")
    return bool(h.get("config")) and h["kind"] != "claude-cli" and not unread and not is_wired_to(h, url)


def _harness_action(h: dict, target: str, url: "str | None") -> "dict | None":
    if h.get("config_error"):
        return {"step": "refuse", "harness": h["name"],
                "detail": f"{h['config_error']} — nothing is applied until it is fixed"}
    if is_wired_to(h, url):
        return None
    reason = wizard_harnesses.skip_reason(h)
    if reason:
        return {"step": "skip", "harness": h["name"], "detail": reason}
    action = {"step": "wire", "harness": h["name"], "from": h["velesdb_memory_entry"] or "absent", "to": target,
              "from_url": h.get("velesdb_memory_url"), "to_url": url, "stale": wizard_write.cleaned(h)}
    if h.get("config") and not Path(h["config"]).exists():
        return {**action, "step": "create", "path": h["config"]}
    return action


def _planned_bridge(h: dict, target: "wizard_entries.Target") -> dict:
    """Claude Desktop's bridge as the plan resolved it, kept on its harness
    for apply, and the Node.js check that resolved it, for the plan."""
    bridge = target.bridge
    if h["kind"] != "claude-desktop-json" or bridge is None:
        return {}
    if isinstance(bridge, wizard_bridge.Bridge):
        return {"bridge": bridge._asdict(), "check": bridge.checked or "Node.js found"}
    return {"bridge": bridge, "check": bridge}


def _plan_checks(harnesses: "list[dict]") -> "list[str]":
    """The checks the plan ran besides reading configs (_planned_bridge)."""
    return [f"{h['name']}: {h['check']}" for h in harnesses if h.get("check")]


def is_wired_to(harness: dict, target: "str | None") -> bool:
    """Whether HARNESS's entry already points at TARGET, the daemon URL (None
    in stdio mode). An http entry on another port or path is rewired, and a
    stdio entry always is: it carries the embedder in its environment."""
    return target is not None and harness["velesdb_memory_entry"] == "http" \
        and harness.get("velesdb_memory_url") == target and not harness.get("legacy_configs")


def _embedder_actions(chosen: dict) -> list[dict]:
    dim = f"{chosen['dimension']}d" if chosen["dimension"] else "dimension probed after pull"
    actions = [{"step": "embedder", "detail": f"{chosen['backend']}/{chosen['model']} ({dim}) — store {chosen['verdict']}"}]
    if chosen["verdict"] == wizard_embedder.MIGRATE:
        actions.append({"step": "migrate", "detail": f"re-embed the store ({chosen['store_model'] or 'unrecorded'}, "
                                                     f"{chosen['store_dimension']}d) with velesdb-memory migrate-embeddings"})
    return actions


def plan_embedder(plan: dict) -> "wizard_embedder.Embedder":
    section = plan.get("embedder")
    return wizard_embedder.from_plan(section) if section else wizard_embedder.HASH


def server_env(store: Path, embedder: "wizard_embedder.Embedder") -> "dict[str, str]":
    """What a stdio velesdb-memory needs: its store and its embedder."""
    return {"VELESDB_MEMORY_PATH": str(store), **wizard_embedder.server_env(embedder)}
