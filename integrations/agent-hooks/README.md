# Agent hooks — continuous velesdb-memory usage

> **Portability**: ✅ the `velesdb-memory` MCP server and its tools work in
> any MCP client — nothing on this page is needed to use them · ⚠️ hooks are
> a *harness* feature, not part of MCP, so everything here is per-harness and
> non-portable by construction · ⚠️ replacing a tool result
> (`updatedToolOutput`) is Claude Code only.

Wiring the `velesdb-memory` MCP server into an agent (see
[`crates/velesdb-memory/README.md`](../../crates/velesdb-memory/README.md))
gives it the *tools*. It does not make the agent actually call
`load_working_context` at the start of every session or
`save_working_context` before every one ends — that only happens if the
agent remembers to, which it won't reliably do on its own. This directory
automates load/save, recall-before-edit, pre-compaction advice, tool-result
compression and evidence for feedback for [Claude Code](claude-code/) (six
tested hooks); load/save, recall-before-edit and part of that evidence for
[Codex CLI](codex/) (four tested hooks; tool-result replacement and check
outcomes remain unavailable); load/save, recall-before-edit, that evidence
and a reload nudge after compaction for [Devin CLI](devin/) (five tested
hooks; tool-result replacement remains unavailable); and a partial reminder
for [Windsurf](windsurf/) (one tested hook, with a delivery caveat). The parity
table below says exactly what exists where, and why each gap is a gap.

## Parity across harnesses

Status, not aspiration. ✅ = shipped here and asserted by
[`test/hooks.test.sh`](test/hooks.test.sh) · ⚠️ = shipped but weaker than the
Claude Code equivalent · ❌ = not shipped, with the reason spelled out.

| Loop step | Claude Code | Windsurf | Codex CLI | Devin CLI |
|---|---|---|---|---|
| Load working context at session start | ✅ `session-start.sh` on `SessionStart` | ⚠️ `pre-user-prompt.sh` on `pre_user_prompt`, once per `trajectory_id` — advisory text, see the delivery caveat below | ✅ `codex/hooks/session-start.sh` on `SessionStart`, via `additionalContext` | ✅ `devin/hooks/session-start.sh` on `SessionStart`, via `additionalContext`; `first_context_emit` dedupes the .claude pickup's second emit |
| Save/checkpoint working context | ✅ first Stop plus every later covered edit batch when opted in; otherwise the first Stop keeps the legacy save reminder | ⚠️ no end-of-session event is used: the *same* first-prompt reminder also asks for the save, hours in advance | ✅ same session-and-edit checkpoint as Claude; otherwise the first Stop keeps the legacy save reminder | ✅ same session-and-edit checkpoint as Claude, sharing the claude sentinel namespace so the .claude pickup's `stop.sh` cannot double the checklist |
| Require successful recall before the first repository edit | ✅ `pre-tool-use.sh` refuses `Edit`/`Write`; `post-tool-use.sh` marks only a successful VelesDB recall | ❌ not implemented | ✅ `codex/hooks/pre-tool-use.sh` refuses `apply_patch`; its PostToolUse partner applies the same success rule | ✅ `devin/hooks/pre-tool-use.sh` refuses `edit`/`write`/`notebook_edit`; its PostToolUse partner applies the same success rule |
| Name the exact memories recall returned in the Stop checklist | ✅ `post-tool-use.sh` records the ids of every successful `recall`, `recall_where`, `recall_fused` and `why`, with the server's `stale` verdict — only where the learning loop is opted in; `stop.sh` names them | ❌ not implemented | ✅ same, through `codex/hooks/post-tool-use.sh`, whose matcher already covers those tools | ✅ same, through `devin/hooks/post-tool-use.sh` reading the Devin `tool_response`'s `success`/`output`/`error` fields |
| Check outcomes as feedback evidence (test, build, lint) | ✅ `post-tool-use.sh` (exit 0) and `post-tool-use-failure.sh` (`Exit code N`) record a single check command; `stop.sh` lists one that failed then passed, or still fails | ❌ not implemented | ❌ **not shipped.** The PostToolUse matcher is limited to VelesDB tools, and the shape a Codex shell result reports its exit status in has not been measured here. Wiring it on an assumed field would record outcomes nobody verified | ✅ `devin/hooks/post-tool-use.sh` reads the trailing `Exit code[: ]N` line of an `exec` result — one PostToolUse event covers pass and fail, so Devin needs one script where Claude needs two |
| Reverts as feedback evidence | ✅ `stop.sh` reads git, in each repository the checkpoint names, for commits since the window `session-start.sh` opened whose message reverts another | ❌ not implemented | ✅ same, read at `Stop`, so it needs no shell payload | ✅ same, read at `Stop` |
| Compile the transcript before compaction | ✅ `pre-compact.sh` on `PreCompact` | ❌ Windsurf documents no compaction event. A VERIFIER: whether Cascade compacts at all in a way any hook can observe | ⚠️ **no pre-compaction hook is possible.** `PreCompact`/`PostCompact` support neither `additionalContext` nor a documented `decision`/`reason`, so nothing a hook prints there reaches the model. `codex/hooks/session-start.sh` compensates *after the fact* on `source == "compact"` | ⚠️ **no pre-compaction hook exists.** Devin fires `PostCompaction` *after* the compactor ran, so `devin/hooks/post-compaction.sh` inverts the design: instead of getting a save in first, it nudges the reload and the durable remembers the summary could not hold |
| Replace an oversized tool result | ✅ `post-tool-use.sh` via `hookSpecificOutput.updatedToolOutput` | ❌ **API gap.** Windsurf post-hooks cannot alter or block a result — "post-hooks cannot block since the action has already occurred" — and no documented field replaces one | ❌ **API gap as documented.** Codex `PostToolUse` can add `additionalContext`, or `decision: "block"` to substitute feedback for the result, but documents no equivalent of `updatedToolOutput` — it cannot hand back a *compiled* version of the real output | ❌ **API gap as documented.** Devin `PostToolUse` supports `additionalContext` and `updatedInput`, but documents no equivalent of `updatedToolOutput` |

### Why the Windsurf gap is smaller than it looks — and the caveat that matters more

Earlier revisions of this page asserted that Windsurf exposes a single
lifecycle hook. **That is wrong.** The Cascade hooks reference (checked
2026-07-25) documents twelve events: `pre_read_code`, `post_read_code`,
`pre_write_code`, `post_write_code`, `pre_run_command`, `post_run_command`,
`pre_mcp_tool_use`, `post_mcp_tool_use`, `pre_user_prompt`,
`post_cascade_response`, `post_cascade_response_with_transcript`, and
`post_setup_worktree`. So the missing end-of-session reminder is **unwritten
work, not a platform limit** — though the fit is imperfect:
`post_cascade_response` fires after *every* response rather than once at the
end, and `post_cascade_response_with_transcript` hands over a JSONL
transcript path, which is exactly the input `compile_transcript` wants.
Neither is implemented here, and neither should be shipped until someone has
run it against a real install.

⚠️ **Delivery caveat — read this before trusting the Windsurf hook.** Windsurf's
documented contract sends a hook's stdout/stderr to the *Cascade UI* when
`show_output` is true, and states that the **agent** sees a message only when
a *pre*-hook exits with code **2** — which also blocks the action.
`pre-user-prompt.sh` prints to stdout and exits 0, so on the documented
contract its reminder reaches the **human**, not the model. It was not
switched to exit 2 because that would block the user's prompt. A VERIFIER, on
a real Windsurf install: whether `pre_user_prompt` stdout is additionally
prepended to the model's context. Until someone checks, treat the Windsurf
integration as a user-facing nudge, not an enforced loop.

### What Codex can and cannot do

The Codex hooks reference (checked 2026-08-04) lists `SessionStart`,
`SessionEnd`, `PreToolUse`, `PermissionRequest`, `PostToolUse`, `PreCompact`,
`PostCompact`, `UserPromptSubmit`, `SubagentStart`, `SubagentStop` and `Stop`,
configured from `~/.codex/hooks.json`, `<repo>/.codex/hooks.json` or a
`[hooks]` table in `config.toml`, with a Claude-Code-shaped
`event → matcher → handler` structure. The stdin payload carries
`session_id`, `transcript_path`, `cwd`, `hook_event_name`, `model` and
`permission_mode`, plus event-specific fields such as `source` on
`SessionStart`, `tool_name`/`tool_input`/`tool_response` on tool events, and
`stop_hook_active`/`last_assistant_message` on `Stop`. The common field names
match Claude Code, which is why [`codex/hooks/`](codex/hooks/) can share the
sentinel and config-resolution logic.

Two limits shape what is shipped there, and both are documented, not guessed:

- **`hookSpecificOutput.additionalContext` is injected for `SessionStart`,
  `SubagentStart`, `PreToolUse`, `PostToolUse`, `UserPromptSubmit`,
  `SubagentStop` and `Stop` — but *not* for `SessionEnd`, `PreCompact`,
  `PostCompact` or `PermissionRequest`.** Since `PreCompact` also has no
  documented `decision`/`reason` output, a Codex pre-compaction hook has no
  channel that reaches the model at all. Nothing is shipped for it; the
  `SessionStart` hook compensates after the fact via `source == "compact"`.
- **`PostToolUse` cannot replace the tool output.** It can add context, or
  `decision: "block"` to substitute *feedback* for the result — which
  discards the result rather than compressing it. So the one hook that makes
  Claude Code sessions structurally cheaper has no Codex counterpart.

This was also measured on a real `codex-cli 0.146.0-alpha.9.2` build with the
stable `hooks` feature: strict config accepted the hook table, `PostToolUse`
received both a real shell call and a real MCP call, and the MCP payload carried
`tool_name`, `tool_input`, `tool_response`, `tool_use_id`, and
`isError: false`. That establishes the success-side sentinel design; the
scripts still fail closed for missing or error responses.

**Sources checked 2026-08-04** (living documents — re-check before relying on
any ❌ above): Cascade hooks reference,
<https://docs.devin.ai/desktop/cascade/hooks> (`docs.windsurf.com` redirects
there); Codex hooks reference, <https://learn.chatgpt.com/docs/hooks>
(`developers.openai.com/codex/hooks` redirects there).

## Install with the guided installer

The [install wizard](../../docs/guides/MCP_SERVER_SETUP.md#install) installs
these hooks for every detected host that has them (Claude Code, Codex,
Windsurf, Devin), with the `velesdb-memory` binary and the skills, after
checking `bash` and `jq`:

```bash
# Linux · macOS
curl -fsSL https://raw.githubusercontent.com/cyberlife-coder/VelesDB/main/scripts/install-wizard.sh | sh
```

```powershell
# Windows (PowerShell)
irm https://raw.githubusercontent.com/cyberlife-coder/VelesDB/main/scripts/install-wizard.ps1 | iex
```

The packaged wizard bundles this directory, so no checkout is needed; it
calls the same `scripts/sync-agent-hooks.py --install --client <host>` the
sections below describe. It needs a velesdb-memory release that
publishes the wizard (the release workflow attaches it from now on).

## Install — Claude Code

Both variants need `bash` and `jq` on `PATH`. The installer refuses to create
an inert hook tree without `jq`, and the drift check reports if an installed
tree later loses it. If the dependency disappears at runtime, `PreToolUse`
exits with the host's blocking code before any covered edit; the other
lifecycle reminders may still be treated as failed hooks by the host.

**Global (recommended for continuous CLI usage — every project, one-time
setup).** One command does both halves — the scripts and the six
`settings.json` entries:

```bash
python3 scripts/sync-agent-hooks.py --install
```

It touches only the entries that are *ours* (defined below), merges at hook
granularity (a foreign hook may share a group with ours), backs
`settings.json` up before writing, replaces it atomically, and never prints its
contents. Three more modes are worth knowing:

```bash
python3 scripts/sync-agent-hooks.py --check --strict   # in step / drifted / absent, per artefact; absent, or not ours and naming the tree, fails
python3 scripts/sync-agent-hooks.py --install --dry-run # say what would change, write nothing
python3 scripts/sync-agent-hooks.py --uninstall         # remove ours, and only ours
```

A hook command is *ours* if and only if it is byte-identical to a command an
installer wrote, or a release's by-hand instructions gave, for a file directly
in the installed hook tree. Every release's installer writes one form, `bash `
and the file's path quoted by `shlex.quote`; the by-hand instructions gave
three, for the hook scripts they wire: `bash <path>`, `bash '<path>'` and, for
Devin, `bash "$HOME/.config/devin/hooks/velesdb-memory/<script>"`. So
`--install` replaces a by-hand entry with its own, and `--uninstall` removes
it. No shell is parsed: an edited command (an option added, `~` or, but in
Devin's form, `$HOME` for the home directory, a second command, a heredoc, a
line continuation) is not ours, and both leave it in place, an install adding
its own entry beside it. Such a handler *names the tree* if and only if its
command holds, quotes aside and with or without its backslashes, the path of
that client's hook tree (absolute, from the home directory as `~`, `$HOME` or
`${HOME}`, or, when it is set and the tree is under it, from `$CODEX_HOME` or
`$DEVIN_CONFIG_HOME`, in braces or not), starting and ending where a path does
(no letter, digit or one of `_.+~@%-` beside it, no `}` before it):
`/backup/Users/you/.claude/hooks/velesdb-memory`, `${ROOT}/Users/you/…`,
`…/velesdb-memory-old`, another client's tree and a project's own copy are
other paths. Every mode names each one that does (`left a handler under Stop in
<registry>: it names <tree>, and is not a command this installer writes`;
`--check` says `found`), and `--check --strict` fails on it, whatever it runs
there: a hook it runs would run twice. Remove it by hand. `--uninstall` keeps
every file this repository does not ship that only such a handler runs, and
names that file too. What an installer writes is read back as ours whatever
HOME holds (`$USER`, `${HOME}`, a quote, a space, a backtick).

Two runs never interleave: a run that writes takes an exclusive `flock` on
HOME (and on a client root outside it), a check a shared one, and `--stage
DIR` an exclusive one on `DIR` for the whole run, from before it reads `DIR`
to the end of its report, undo included (a second run staging the same `DIR`
waits, then refuses it: `<DIR> already holds claude-code, codex, windsurf,
devin`; a run stopped while another waits names only what it left). A run that finds the
lock held says `waiting for another run of sync-agent-hooks` and waits.
Ctrl-C at any point releases what the run locked and exits 130 with one
line, never a traceback. What it says is read off the disk, the same way on
every platform, and nothing holds Ctrl-C off: a rename a Ctrl-C stopped
happened if and only if its source is gone (one that failed with an error
did not), and a write stands once its last rename happened (the
registry's, its staging file gone; `--stage`'s last tree, its staged tree
gone). Before a client's write stands it is put back (an uninstall's
removals are not): a first install says `interrupted; nothing changed`,
whatever the client's directory held, HOME as it was; `rolled back` is said
only once a tree an install replaced is put back (`interrupted; rolled back:
codex`), and of several clients one with nothing to put back is `unchanged`.
A stage stopped before its last move removes every tree it moved, and only
those, and says `interrupted; nothing changed`. Once a write stands, a
Ctrl-C anywhere after it — the rename completing, its cleanup, its report —
says the client is done (`interrupted; installed: codex`, `interrupted;
staged: ...`; an uninstall whose hook files are not all gone yet, left part
way) and names every path left behind, every hook file an interrupted
uninstall left included, and a Ctrl-C while a write is put back, whether an
error or a Ctrl-C stopped it, names what it left and what is missing. **On Windows, which has no `flock`,
runs are not locked against each other**: do not run two at once there (two
runs staging one `DIR` can both write in it; the one whose move finds the
other's tree removes only its own, and its line names the other run's trees
as left behind, and `DIR` too when `DIR` did not exist and this run made it). Nothing is said about it on each run;
`not locked: <reason> (<path>)` is said only when a lock that should have
worked cannot be taken (a directory that cannot be opened, `flock` refused
by a network filesystem), and the run goes on unlocked.

An installed copy that drifts from this repository is the failure mode this
exists for: the hooks a session runs live outside any repository, and measured
on 2026-08-02 they had diverged in *both* directions at once — the repository
ahead on the model-facing text, the install ahead on function.

**The shared library is composed, not committed.** `shared/hooks/lib/common.sh`
is the only copy of the library every host ships as `lib/common.sh` — the
`# >>> only: <host>…` regions in it name which hosts each block belongs to,
and the installer generates each staged tree's copy from it. Edit that file,
never a generated one; `python3 scripts/sync-agent-hooks.py --stage DIR`
builds every host's installable tree under `DIR`, for inspection or for an
install by hand (`--client codex` builds that host's alone; `--dry-run` says
which trees it would build and writes nothing). It builds a new tree and replaces nothing: give it a
directory of its own each time (`"$(mktemp -d)"`), not one it already staged
into.

<details>
<summary>Doing it by hand</summary>

The hooks are copied from a **staged** tree, never from
`claude-code/hooks/` itself: that directory holds no `lib/common.sh` (see
above), and every hook sources it. The steps are chained with `&&`: one that
fails ends the block, so a `mktemp` or a staging that did not work is never
followed by a copy.

```bash
STAGED="$(mktemp -d)" &&
  python3 /path/to/velesdb/scripts/sync-agent-hooks.py --stage "$STAGED" &&
  mkdir -p ~/.claude/hooks/velesdb-memory &&
  cp -R "$STAGED/claude-code/." ~/.claude/hooks/velesdb-memory/ &&
  chmod +x ~/.claude/hooks/velesdb-memory/*.sh
```

Then merge this into `~/.claude/settings.json`'s `"hooks"` key — note the
**absolute** path, not `$CLAUDE_PROJECT_DIR` (there is no single project to
be relative to for a global install):

```json
{
  "hooks": {
    "SessionStart": [
      { "hooks": [{ "type": "command", "command": "bash '/Users/you/.claude/hooks/velesdb-memory/session-start.sh'" }] }
    ],
    "Stop": [
      { "hooks": [{ "type": "command", "command": "bash '/Users/you/.claude/hooks/velesdb-memory/stop.sh'" }] }
    ],
    "PreCompact": [
      { "hooks": [{ "type": "command", "command": "bash '/Users/you/.claude/hooks/velesdb-memory/pre-compact.sh'" }] }
    ],
    "PreToolUse": [
      { "matcher": "^(Edit|Write)$", "hooks": [{ "type": "command", "command": "bash '/Users/you/.claude/hooks/velesdb-memory/pre-tool-use.sh'" }] }
    ],
    "PostToolUse": [
      { "hooks": [{ "type": "command", "command": "bash '/Users/you/.claude/hooks/velesdb-memory/post-tool-use.sh'" }] }
    ],
    "PostToolUseFailure": [
      { "matcher": "^Bash$", "hooks": [{ "type": "command", "command": "bash '/Users/you/.claude/hooks/velesdb-memory/post-tool-use-failure.sh'" }] }
    ]
  }
}
```

A later `--install` replaces these entries with its own, and `--uninstall`
removes them. Until then `--check` calls each one `drifted` (it runs the same
script, spelled as the installer does not write it), unless the installer
quotes that path too: with a space in your home directory's path, say, the two
commands are the same, and the entry is `in step`.

</details>

`PostToolUse` additionally needs a `velesdb-memory` binary on `PATH` that
knows the `compile-stdin` subcommand. Until you have one, the hook is
an identity transform — it detects the missing capability and passes every
tool result through untouched. The hook process still has a small local
latency cost even though it saves no paid-model tokens on that path.

Works with zero further setup (each project defaults to
`project = basename(cwd)`, `session = "rolling"`) — drop a
`.velesdb-hooks.json` (format below) in a project root only where you want a
deliberate project label instead of the directory name. The configured
`session` is a default, not a pin: once a conversation saves its working
context under another session of the same project, or loads one that exists,
its reminders name that session: `SessionStart` the last it saved, or else the
last it loaded; `PreCompact` and `Stop`, which ask for a save, only one it
saved, and otherwise the configured one. A save or load that names another
project is never adopted for this one; it is kept under that project, as if
the call had been made from there. A load that found nothing, a failed call,
a project name that is empty or holds a control character, and a session
name outside `[A-Za-z0-9][A-Za-z0-9._:-]{0,127}` are ignored. The blocking
recall-before-edit guard is stricter: it stays disabled unless that file sets
`enforce_learning_loop` to `true`.

**Per-project** (vendor the scripts into one repo, e.g. to check them in for
teammates):

```bash
STAGED="$(mktemp -d)" &&
  python3 /path/to/velesdb/scripts/sync-agent-hooks.py --stage "$STAGED" &&
  mkdir -p .claude/hooks/velesdb-memory &&
  cp -R "$STAGED/claude-code/." .claude/hooks/velesdb-memory/ &&
  chmod +x .claude/hooks/velesdb-memory/*.sh
```

As for the global install, the copy comes from a staged tree, which is the
only place the composed `lib/common.sh` exists.

Then merge [`claude-code/settings-snippet.json`](claude-code/settings-snippet.json)
(which uses `$CLAUDE_PROJECT_DIR`-relative paths — only correct when the
scripts are vendored inside *that* project) into the project's own
`.claude/settings.json`. Finally, drop a `.velesdb-hooks.json` at the
project root (format below).

⚠️ Pasting the per-project snippet's `$CLAUDE_PROJECT_DIR`-relative command
into `~/.claude/settings.json` does not give you a global install by
itself — that path only resolves inside a project that also has its own
vendored copy of the scripts. Use the global pattern above instead.

## Install — Windsurf

```bash
python3 scripts/sync-agent-hooks.py --install --client windsurf
```

The installer lays the hooks tree under
`~/.codeium/windsurf/hooks/velesdb-memory/` — including the `lib/common.sh`
it composes from the shared source — and merges this into
`~/.codeium/windsurf/hooks.json`'s `"hooks"` key, leaving every foreign
handler in place:

```json
{
  "hooks": {
    "pre_user_prompt": [
      { "command": "bash '/Users/you/.codeium/windsurf/hooks/velesdb-memory/pre-user-prompt.sh'", "show_output": true }
    ]
  }
}
```

Same `.velesdb-hooks.json` config format as Claude Code (below) — the hook
walks up from the payload's `cwd` looking for one.

**Only `pre_user_prompt` is wired here** — Windsurf documents eleven other
events (see [Parity across harnesses](#parity-across-harnesses)), but none is
a `Stop`/`PreCompact` equivalent and none is implemented yet. So
`pre-user-prompt.sh` folds BOTH halves of the loop into its single
first-of-session reminder: load working context now, **and** save it again
before the session ends — because no second reminder is wired.
`trajectory_id` from Windsurf's payload is the once-per-session sentinel key
(falls back to the parent PID if ever absent). The hook also reads `cwd` from
the payload and falls back to `$PWD`; `cwd` is not a documented common field
for `pre_user_prompt`, so in practice the fallback is what resolves
`.velesdb-hooks.json`.

⚠️ On Windsurf's documented contract this reminder is shown to **you**, not
injected into the model's context — see the delivery caveat in the parity
section before relying on it.

## Install — Codex CLI

```bash
python3 scripts/sync-agent-hooks.py --install --client codex
```

The installer atomically copies the four scripts and reconciles only the
entries of `~/.codex/hooks.json` that are ours (the rule under
[Install — Claude Code](#install--claude-code)); foreign hooks remain
untouched. Codex requires review of changed non-managed hooks: open `/hooks`,
inspect these definitions, and trust them. The installer never bypasses that
security step. Use `--client all` to reconcile Claude and Codex together.

The equivalent manual snippet and `config.toml` form, the MCP server wiring,
and the full rationale for the remaining tool-output gap are in
[`codex/README.md`](codex/README.md).

Same `.velesdb-hooks.json` config format as Claude Code (below); the Codex
payload documents `cwd` as a common field, so the walk-up lookup works from
the payload rather than from a `$PWD` fallback.

## Install — Devin CLI

```bash
python3 scripts/sync-agent-hooks.py --install --client devin
```

The installer lays the five scripts under `~/.config/devin/hooks/velesdb-memory/`
and reconciles only the entries that are ours (the rule under
[Install — Claude Code](#install--claude-code)) inside the
`"hooks"` key of `~/.config/devin/config.json`; foreign hooks — including the
ones Devin picks up from `~/.claude/settings.json` — remain untouched. Use
`--client all` to reconcile every supported client together.

Devin CLI **also reads `.claude/settings.json` hooks** (when
`read_config_from.claude` is enabled, the default), so a session can run both
the Claude-registered scripts and these. The devin set is built for that
overlap: `first_context_emit` silences the second identical SessionStart
nudge, and `stop.sh` deliberately shares the claude sentinel namespace so the
second Stop hook sees the first's checklist marker instead of blocking twice.

Two payload differences shape the scripts: Devin's `tool_response` is
`{success, output, error}` (the shared library reads that shape everywhere it
reads the Claude/Codex ones), and hooks get the project directory as
`DEVIN_PROJECT_DIR` in the environment rather than a payload `cwd`. Devin has
no `PreCompact` — `post-compaction.sh` runs on `PostCompaction` instead, and
no `PostToolUseFailure` — one `PostToolUse` carries both pass and fail.

The ready-made [`devin/hooks.v1.json`](devin/hooks.v1.json) is also a valid
project-level `.devin/hooks.v1.json` for a per-repo install.

## The structural constraint that shapes this whole design

**velesdb-memory's store is mono-process, guarded by an flock.** While a
Claude Code session is running, *its own* `velesdb-memory` MCP server
process holds that lock for the whole session. A hook is a plain shell
command Claude Code shells out to — if that hook script tried to open the
same store itself (a second `velesdb-memory` invocation, or any direct
file access), it would block on, or fail to acquire, a lock already held
by the session's own server process. Two processes cannot both hold the
lock; a hook that tries becomes a second process.

So hooks in this directory **never touch the store**. They drive the
*model*, not the store: each hook reads its JSON payload from stdin and
prints a JSON instruction that tells the model — which already holds an
MCP connection to the one server allowed to touch the store — to call a
specific tool itself. The lock is never contended because there is only
ever one process (the session's own MCP server) that ever opens the
store.

This is why, for example, the `SessionStart` hook cannot pre-load context
and hand it to the model directly (that would require opening the store
from the hook) — it can only tell the model to call
`load_working_context` itself.

**The one thing the constraint does *not* forbid.** The lock guards the
*store*, and it is taken at store-open time only (`Database::open`, keyed by
the data directory). The deterministic context compiler is a different
animal: `ContextCompiler::compile` is pure — no store, no index, no
embeddings, no clock — and velesdb-memory's `context` feature is
`persistence`-free by design. So a hook *can* compile text in a separate
process, as long as that process never opens a store. That is precisely what
`velesdb-memory compile-stdin` does: it short-circuits in `main` before the
store open, the same way `--version` does. `PostToolUse` below is the one hook
that uses it. The three advisory hooks drive the model; `PreToolUse` can deny
an edit but does not compile content.

## The six Claude Code hooks

(Windsurf's one wired hook, `pre_user_prompt`, is documented in its own
install section above — it folds the same load/save loop into one event.)

| Event | What it does | Mechanism |
|---|---|---|
| `SessionStart` | Fires on every session start (new, resume, clear, or post-compact). Emits `additionalContext` telling the model to call `load_working_context(project, session)` as its first action if it hasn't already, naming the last session this conversation saved for the project, or else the last it loaded, or else the configured one; after a compaction (`source: "compact"`) it asks for that load again. | `hookSpecificOutput.additionalContext` — supported by `SessionStart`. |
| `Stop` | Fires whenever Claude is about to stop responding, not only at final session exit. In an opted-in repository it blocks on the first Stop and after each later covered edit batch with the four-step checklist and `save_working_context`; each continuation passes. Without enforcement it retains the legacy first-Stop save reminder. Either names only a session this conversation saved, and otherwise the configured one: never one it only loaded. The checklist names each edited repository's own. | `{"decision":"block","reason":"..."}` plus repository-and-session first-Stop markers, a session-wide queue carrying every edited repository identity, and an atomic pending/delivered manifest that makes an interrupted checklist recoverable. |
| `PreCompact` | Fires before the transcript is compacted (manual or auto-triggered). The **first** `PreCompact` per session is blocked with a reason telling the model to `compile_transcript` the about-to-be-compacted transcript (deterministic compression, not lossy compaction) and `save_working_context` first, naming only a session this conversation saved, and otherwise the configured one; later ones pass through. | Its own block-once-then-pass sentinel, separate from edit checkpoints. |
| `PreToolUse` | In an opted-in project, refuses the first `Edit`/`Write` until the same host session has completed a successful VelesDB recall in that repository. | Exit 2 with an actionable reason; the refused target is queued so a successful recall remains bound to it even if the host `cwd` is elsewhere. |
| `PostToolUse` | Marks a successful VelesDB recall for the edit guard and records the ids it returned, and records the session of a successful `save_working_context`, or of a `load_working_context` that found one, for the reminders above. Separately, when a schema-valid `Bash` result exceeds the size threshold, compiles it through `velesdb-memory compile-stdin` — line by line with `--tool-output` when the binary supports it, the Bash command as query — and replaces the view only if fidelity and net-savings gates pass. | Success-gated sentinel plus shape-preserving `hookSpecificOutput.updatedToolOutput` for compression. |
| `PostToolUseFailure` | In an opted-in repository, records a single test, build or lint command whose `Bash` call failed with a documented `Exit code N`; `PostToolUse` records the same command's later success. A pipe, a chain, a subshell or an expansion is never recorded: its exit status is not the check's own. | Private per-session records, two per command, each replaced atomically. |

**Design note — the only hook that reduces the payload itself.** The three
lifecycle continuations can only ask the model to call a tool; whether context
actually shrinks is the model's decision. `PostToolUse` is different: its output
schema replaces the tool result before it ever enters the transcript. A
300 KB `Bash` result compiled here is 300 KB that never gets re-sent on
every later turn — the compression is structural, not advisory.

Because it runs on *every* tool call and *replaces* content, its safety
rules are strict, and each is covered by `test/hooks.test.sh`:

- **Nothing is deleted.** The complete original Bash output object is
  serialized as JSON under `$TMPDIR/velesdb-agent-hooks-$UID/tool-output/` and its
  path is quoted in the replacement, so the agent can `Read` it back — the
  out-of-store equivalent of a retrieval handle.
- **Identity fallback everywhere.** Missing `jq`, missing binary, a binary
  too old to know `compile-stdin`, a compilation error, an empty compiled
  result — each emits `{}` and leaves the tool result exactly as it was.
- **Bounded.** A velesdb-memory released *before* `compile-stdin` ignores
  the subcommand and starts the MCP server on the piped stdin. A pure-bash
  watchdog (no `timeout`, absent from stock macOS) bounds the call, and a
  cached capability probe tells old binaries from new ones without guessing
  versions.
- **Schema allowlist, not denylist.** Only `Bash` is enabled because Claude's
  `{stdout, stderr, interrupted, isImage}` output is documented and pinned by
  fixtures. `Grep` and `WebFetch` stay off until their schemas are verified;
  `Read` and `Edit` stay excluded because their value *is* the exact bytes.
- **Positive net gain.** `risk: low` or `medium` is necessary, not sufficient:
  the compiler's gross saving must also cover every footer byte plus a
  configurable net margin. Otherwise the original passes through.

Every numeric knob below is a decimal integer written without a leading zero
(`05` is refused, like `1+1`), and a refused or out-of-range value leaves the
tool result untouched.

| Env var | Default | Meaning |
|---|---|---|
| `VELESDB_HOOK_COMPRESS_TOOLS` | `Bash` | May disable `Bash`; naming another tool does not opt an unverified output schema into replacement. |
| `VELESDB_HOOK_MIN_BYTES` | `12000` | Below this, pass through — compiling would cost more than it saves. |
| `VELESDB_HOOK_MIN_SAVED_TOKENS` | `128` | Conservative minimum net saving after counting each footer byte as one token. |
| `VELESDB_HOOK_TOKEN_BUDGET` | `2000` | Token budget handed to `compile-stdin`. |
| `VELESDB_HOOK_TOKEN_BUDGET_MAX` | twice `VELESDB_HOOK_TOKEN_BUDGET` | Ceiling a `risk: high` compilation may retry at. Set it equal to the budget to forbid the retry. |
| `VELESDB_MEMORY_BIN` | `velesdb-memory` on `PATH` | Binary to invoke. |
| `VELESDB_HOOK_PROBE_TIMEOUT` | `10` | Seconds the capability probe may take, from 1 to 60. |
| `VELESDB_HOOK_COMPILE_TIMEOUT` | `20` | Seconds each compilation attempt may take, from 1 to 60. |

**Fidelity.** A compilation the compiler reports as `risk: high` is **refused**,
not shipped: `high` means at least one fragment it classifies as critical — a
code fence, a negative constraint, an exact value, a URL — did not survive
verbatim. The hook retries once at the ceiling first, because the budget is
usually what is too tight rather than the content being incompressible; a
268 KB cargo log measures `high` at 2 000 tokens and `medium` at 4 000. When
the ceiling does not rescue it — a 584 KB thread-stack sample stays `high` at
2 000, 4 000, 8 000 and 16 000 — the tool result is left byte-identical and the
reason goes to stderr.

The wire check is fail-closed too: only explicit `risk: low` and
`risk: medium` results may replace a tool result. A missing field, an unknown
enum value, or a value of the wrong JSON type leaves the original untouched.

Claude also ignores a replacement whose value does not match the built-in
tool's output shape. The hook therefore preserves the complete host-provided
`Bash` object and changes only `stdout`/`stderr`; the fixture follows the
[current Claude hooks contract](https://code.claude.com/docs/en/hooks#posttooluse-decision-control).

Archiving the original is not a substitute for this. On the `compile-stdin`
path the compiler runs with no store and no bridge, so the `ctx://source/…`
handles it mints resolve to **nothing**; the temp file is the only way back,
and a model that was never told to look will not look.

This gate lives where the compression does, so it is Claude Code only. Codex
cannot host the compression hook at all (see the parity table above), and there
the same discipline exists only as guidance in the `velesdb-context-optimizer`
skill.

**Design note — why `PreCompact` blocks instead of using
`additionalContext`:** the original plan for this feature assumed
`PreCompact` could carry `additionalContext` like `SessionStart`/`Stop`.
Checking the actual hook output schema shows it cannot —
`PreCompact`'s output only supports the top-level `decision` + `reason`
pair (no `hookSpecificOutput` wrapper at all for this event). Blocking
once per session with `reason` is the only channel that reaches the
model, so that's what's implemented; blocking *every* `PreCompact` was
rejected as unsafe (auto-compaction can retrigger repeatedly on a long
session, and refusing it every time risks the transcript never
compacting).

## Evidence for feedback: what is observed, and what is never automatic

`feedback` is a reward, so the `Stop` checklist hands the model evidence rather
than asking for its impression. It names:

- **the exact memories this session's recalls returned** — the `id_str` of every
  memory in a successful `recall`, `recall_where` or `recall_fused` result and
  every node of a `why` result, each marked when the server reported it
  `stale` (an anchored file changed, see the velesdb-memory README);
- **check outcomes** (Claude Code only) — a test, build or lint command that
  failed and then passed, or still fails. A command that only passed is not
  listed: a green run after a recall does not show that the memory helped;
- **reverts** — a commit in an edited repository, since the last checkpoint,
  whose message says `This reverts commit <sha>`.

**No signal drives `feedback` by itself.** A hook never opens the store (see
the constraint below), and no observed outcome names the memory that caused
it. The checklist therefore asks for `feedback` only on a listed memory whose
effect one of the listed outcomes demonstrates, citing it, and for no feedback
on the others. The one automatic effect is server-side: a `stale` lesson is
ranked lower by `recall`, without its learned confidence changing.

**User corrections are not recorded.** Detecting one would mean classifying the
text of a prompt, and a correction cannot be told apart reliably from a
question, a quotation or a change of plan; a guessed reward is the
self-assessment this design removes.

The records live beside the edit records, under the same rules: one private
directory per kind and host session, one atomically replaced file per memory or
per check, at most 64 of each — past that cap the OLDEST records are evicted
and the checklist says the list is truncated and by how many. A `stale`
verdict also writes a tombstone: it is the strongest verdict of the window and
a later recall that did not judge anchors never clears it. Records are kept
only where the learning loop is opted in, and session evidence idle for more
than a week is pruned at `SessionStart`. A link or a malformed record — or a
forged entry in a recovered manifest — makes `Stop` block and report it
instead of following or discarding it. The checkpoint that names them consumes
them, through the same pending/delivered manifest as the edited repositories,
so an interrupted `Stop` re-emits the same evidence.

The reverts are read through one hardened `git` helper shared by both hosts:
`env` scrubbed of `GIT_DIR`/`GIT_WORK_TREE`/`GIT_INDEX_FILE`/
`GIT_CONFIG_PARAMETERS`, `GIT_CONFIG_NOSYSTEM=1`, `--no-optional-locks`,
`log.showSignature=false`, no fsmonitor and `core.pager=cat` — so no program a
repository's own config names can run at `Stop`.

## `.velesdb-hooks.json` config format

Place at your project root. Lifecycle hooks walk up from the payload's `cwd`;
the edit guard instead walks from Claude's `file_path` or every Codex patch
target (`Add`, `Update`, `Delete`, and `Move`), falling back to `cwd` only when
the documented target is absent. Every lookup is bounded to 20 directories:

```json
{
  "project": "my-project",
  "session": "rolling",
  "enforce_learning_loop": true
}
```

- `project` — a stable label for this codebase/product. Defaults to
  `basename(cwd)` if the file or field is missing.
- `session` — a stable slot id, not a fresh id per run. Defaults to
  `"rolling"`. Using a stable id (rather than each hook's own
  `session_id`) is deliberate: it makes `load_working_context` /
  `save_working_context` accumulate one continuously-updated state across
  every Claude Code session on this project, instead of fragmenting into
  one throwaway slot per session that nothing else ever reads back.
- `enforce_learning_loop` — explicit opt-in for recall-before-edit and the
  four-step Stop checklist. Defaults to `false`; missing or malformed config
  must never block an unrelated repository.

When the target repository differs from `cwd`, the refused edit records that
repository as pending. The next successful supported VelesDB recall in the
same host session promotes it when the recall runs from that root, when it is
the sole pending target from an unconfigured cwd, or when the recall explicitly
filters that project. A recall filtering a project promotes every pending
worktree of that project, since subagents share their parent's host session
and a recall's memories are per project, not per checkout; it also unlocks the
opted-in root it runs from when that root belongs to the project, whether or
not an edit there was refused first. A multi-repository
patch may therefore need
one refused-attempt/recall cycle per unseen repository. After the edit passes,
independent per-repository records let concurrent hooks feed a session-wide
`Stop` checkpoint without losing an identity.

Policy discovery canonicalizes the nearest existing parent directory. A final
symlink that crosses an opted-in repository boundary is refused even after
recall; invoke the edit through its physical path instead.

All three fields are optional. With no config file, load/save and compiler
guidance still work (defaulting `project` to the directory name and `session`
to `"rolling"`), but recall-before-edit remains disabled. This keeps a global
hook install from blocking unrelated repositories.

## Testing

```bash
bash test/hooks.test.sh
```

Simulates the stdin payload each harness documents for each event and asserts
the exact JSON the script prints back (including edit-triggered Stop
checkpoints, `PreCompact`'s block-once/pass-after behaviour, and the Codex
`source == "compact"` branch). It also shellchecks every script and rejects
hardcoded home paths.
Run it after touching any script in `claude-code/hooks/`, `windsurf/hooks/`
or `codex/hooks/`.

What it cannot do: prove every harness version sends those fields. The Claude
Code assertions are backed by hooks run for real; Codex MCP and shell payloads
were measured on the version recorded above; Windsurf remains contract-only.

## Why `PreCompact` only nudges `compile_transcript`, never calls it directly

Given the mono-process flock constraint above, `PreCompact` cannot call
`compile_transcript` itself — only the model's own MCP connection can. The
hook's `reason` tells the model to call it with the transcript about to be
compacted, trading lossy compaction for a deterministic, auditable one.

## License

MIT — see [`LICENSE`](LICENSE). It covers the hook scripts and snippets in
this directory. The `velesdb-memory` server they tell an agent to call is
under the VelesDB Core License 1.0, like every artifact that embeds the
engine; [`docs/LICENSING.md`](../../docs/LICENSING.md) is the authoritative
map.
