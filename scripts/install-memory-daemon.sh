#!/bin/bash
# =============================================================================
# VelesDB Memory Daemon Installer
# =============================================================================
# `velesdb-memory` normally speaks stdio: every MCP client (Claude Code,
# Claude Desktop, Windsurf, …) spawns its own server process, and the
# store's single-writer flock lets only ONE of those processes actually hold
# it open — so only one client can use memory at a time. This script builds
# `velesdb-memory` with the HTTP transport, runs ONE daemon (a macOS launchd
# agent, or a systemd user unit on Linux), and wires every supported client to
# it instead.
#
# The daemon serves HTTPS by default (a locally-generated CA + leaf
# certificate — some clients, e.g. Claude Desktop's "Add custom connector"
# UI, refuse any URL that isn't `https://`, even for 127.0.0.1). This script
# additionally trusts that CA in your macOS login keychain so a strict HTTPS
# client (a browser, `curl` without --cacert) connects with no warning — see
# step 5's "Trusting the local CA" output for what that step actually did on
# THIS run (macOS may require you to approve a system prompt).
#
# Windows has no macOS-equivalent launchd/keychain, so it gets its own mirror
# instead of a branch in this file: scripts/install-memory-daemon.ps1 (run as
# `pwsh -File scripts/install-memory-daemon.ps1`) — a per-user Scheduled Task
# instead of a launchd agent, CurrentUser\Root instead of the login keychain,
# same daemon, same client wiring, same flags (PowerShell-cased).
#
# Usage:
#   ./scripts/install-memory-daemon.sh [flags]
#   ./scripts/install-memory-daemon.sh --uninstall
#
# Flags:
#   --embedder=hash|ollama   Embedding backend (default: prompted, or 'hash' in CI/non-tty)
#   --port=PORT              HTTP port (default: 18090)
#   --store=PATH             Store directory (default: $HOME/.velesdb-memory)
#   --tls-dir=PATH           TLS material (CA + leaf cert) directory (default: $HOME/.velesdb-memory-tls)
#   --ollama-url=URL         Ollama endpoint (default: http://localhost:11434)
#   --extractor-model=MODEL  Ollama chat model powering `remember_extracted` (fact extraction
#                            + auto-built fact<->topic graph). Unset by default: the tool then
#                            reports extraction as unconfigured. The daemon is always BUILT with
#                            the backend, so enabling it later is a plist edit, not a rebuild.
#   --ollama-model=MODEL     Ollama embedding model (default: all-minilm; when unset it is
#                            auto-matched to an existing store's dimension, and any model whose
#                            dimension differs from that store is rejected — see VELES-004)
#   --ttl=SECONDS            Default TTL for new facts (default: prompted, empty = permanent)
#   --yes                    Assume yes to interactive prompts (e.g. `ollama pull`)
#   --skip-client=NAME       Skip wiring a client (repeatable): claude-code|codex|claude-desktop|windsurf|devin
#   --no-wire                Wire no client at all (the install wizard wires them itself)
#   --skip-ca-trust          Skip trusting the local CA in the login keychain
#   --wire-only              Skip build/daemon setup: only (re-)verify CA trust and re-wire the
#                            clients against an already-installed daemon (no prompts, fast)
#   --force-restart          Reload the daemon even if already running
#   --from-release[=TAG]     Install the prebuilt daemon binary (--features embedder-http,http,extractor-http) from a
#                            GitHub Release archive instead of `cargo install` (default TAG: the
#                            latest published velesdb-memory-vX.Y.Z release). Needs no Rust
#                            toolchain. Only active from the first release that publishes the
#                            archive onward — see the README's "HTTP transport" section.
#   --skip-checksum          Install a --from-release archive even if its .sha256 can't be
#                            fetched/verified (default: this is a hard error — the checksum
#                            only proves transfer integrity, not authenticity, but skipping it
#                            silently is worse). No effect without --from-release.
#   --uninstall              Remove the daemon and all client wiring (store and TLS material/CA
#                            trust are NEVER touched — same "never delete local state" policy)
#   -h, --help               Show this help
# =============================================================================

set -e

# Colors (same palette as scripts/install.sh)
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
BLUE='\033[0;34m'
NC='\033[0m'

# ---- require_jq: copied verbatim (in spirit) from the guard already used by
# integrations/agent-hooks/shared/hooks/lib/common.sh — every JSON edit
# in this script goes through jq to get escaping right, so fail loudly (not
# silently) if it's missing.
require_jq() {
  if ! command -v jq >/dev/null 2>&1; then
    echo "install-memory-daemon.sh: 'jq' is required but was not found on PATH." >&2
    exit 1
  fi
}

# ---- Defaults -------------------------------------------------------------
EMBEDDER=""
PORT="18090"
STORE="$HOME/.velesdb-memory"
# Sibling of the default store, matching velesdb_memory::tls::default_tls_dir
# — deliberately NOT nested inside STORE (see that function's doc comment:
# the store and the CA have independent lifecycles).
TLS_DIR="$HOME/.velesdb-memory-tls"
OLLAMA_URL="http://localhost:11434"
OLLAMA_MODEL="all-minilm"
# Empty means "no extraction backend": `remember_extracted` stays advertised and
# reports itself unconfigured. Deliberately NOT defaulted to a model — setting
# VELESDB_MEMORY_EXTRACTOR without VELESDB_MEMORY_EXTRACTOR_MODEL makes the
# daemon refuse to start, so a default here would break every install whose
# machine has not pulled that model.
EXTRACTOR_MODEL=""
OLLAMA_MODEL_SET=0
TTL=""
TTL_SET=0
ASSUME_YES=0
FORCE_RESTART=0
UNINSTALL=0
SKIP_CLIENTS=""
NO_WIRE=0
SKIP_CA_TRUST=0
WIRE_ONLY=0
FROM_RELEASE=0
FROM_RELEASE_TAG=""
SKIP_CHECKSUM=0

PLIST_LABEL="com.velesdb.memory"
PLIST_PATH="$HOME/Library/LaunchAgents/${PLIST_LABEL}.plist"
SYSTEMD_UNIT="velesdb-memory.service"
# Resolved by resolve_systemd_unit_path from the user manager's environment.
SYSTEMD_UNIT_PATH=""
# launchd | systemd | none — set by detect_daemon_kind.
DAEMON_KIND="none"
DAEMON_SUPPORTED=0
BIN_PATH="$HOME/.cargo/bin/velesdb-memory"
DESKTOP_CONFIG="$HOME/Library/Application Support/Claude/claude_desktop_config.json"
WINDSURF_CONFIG="$HOME/.codeium/windsurf/mcp_config.json"
DEVIN_CONFIG="$HOME/.config/devin/mcp_config.json"
# Where Devin kept its servers before v3000.3; it moves them to DEVIN_CONFIG at startup.
DEVIN_LEGACY_CONFIG="$HOME/.config/devin/config.json"
RELEASE_REPO="cyberlife-coder/VelesDB"

print_usage() {
  sed -n '2,59p' "$0" | sed 's/^# \{0,1\}//'
}

# ---- 0. Parse flags ---------------------------------------------------
for arg in "$@"; do
  case "$arg" in
    --embedder=*) EMBEDDER="${arg#*=}" ;;
    --port=*) PORT="${arg#*=}" ;;
    --store=*) STORE="${arg#*=}" ;;
    --tls-dir=*) TLS_DIR="${arg#*=}" ;;
    --ollama-url=*) OLLAMA_URL="${arg#*=}" ;;
    --ollama-model=*) OLLAMA_MODEL="${arg#*=}"; OLLAMA_MODEL_SET=1 ;;
    --extractor-model=*) EXTRACTOR_MODEL="${arg#*=}" ;;
    --ttl=*) TTL="${arg#*=}"; TTL_SET=1 ;;
    --yes) ASSUME_YES=1 ;;
    --skip-client=*) SKIP_CLIENTS="$SKIP_CLIENTS ${arg#*=}" ;;
    --no-wire) NO_WIRE=1 ;;
    --skip-ca-trust) SKIP_CA_TRUST=1 ;;
    --wire-only) WIRE_ONLY=1 ;;
    --force-restart) FORCE_RESTART=1 ;;
    --from-release) FROM_RELEASE=1 ;;
    --from-release=*) FROM_RELEASE=1; FROM_RELEASE_TAG="${arg#*=}" ;;
    --skip-checksum) SKIP_CHECKSUM=1 ;;
    --uninstall) UNINSTALL=1 ;;
    -h|--help) print_usage; exit 0 ;;
    *)
      echo -e "${RED}❌ Unknown flag: $arg${NC}"
      print_usage
      exit 1
      ;;
  esac
done

# --no-wire leaves every client alone; --uninstall removes their wiring and
# --wire-only does nothing but wire them: together they contradict each other.
refuse_no_wire_with() {
  echo -e "${RED}❌ --no-wire contradicts $1: $1 $2, which --no-wire leaves alone — pass one of them${NC}"
  exit 1
}
if [ "$NO_WIRE" = "1" ]; then
  [ "$UNINSTALL" = "1" ] && refuse_no_wire_with --uninstall "removes the client wiring"
  [ "$WIRE_ONLY" = "1" ] && refuse_no_wire_with --wire-only "only wires the clients"
fi

should_skip() {
  [ "$NO_WIRE" = "1" ] && return 0
  case " $SKIP_CLIENTS " in
    *" $1 "*) return 0 ;;
    *) return 1 ;;
  esac
}

# The flag that made should_skip skip a client, for its messages.
skip_flag() {
  if [ "$NO_WIRE" = "1" ]; then echo "--no-wire"; else echo "--skip-client"; fi
}

# ---- 1. Preflight -------------------------------------------------------
preflight() {
  if [ "$FROM_RELEASE" != "1" ] && ! command -v cargo >/dev/null 2>&1; then
    echo -e "${RED}❌ 'cargo' not found — install Rust via https://rustup.rs then relaunch this script${NC}"
    echo -e "${RED}   (or pass --from-release to install a prebuilt binary instead — see --help)${NC}"
    exit 1
  fi

  # Only a source build needs the checkout: --from-release installs the
  # prebuilt archive, which is how the packaged install wizard runs this.
  if [ "$FROM_RELEASE" != "1" ]; then
    REPO_ROOT="$(git rev-parse --show-toplevel 2>/dev/null)" || {
      echo -e "${RED}❌ not inside a git checkout of VelesDB — run this script from within the repo (or pass --from-release)${NC}"
      exit 1
    }
  fi

  detect_daemon_kind
  if [ "$DAEMON_KIND" = "none" ]; then
    echo -e "${YELLOW}⚠️  No supported service manager (launchd on macOS, a systemd user session on Linux) — step 5 is skipped.${NC}"
    echo -e "${YELLOW}   This script still installs the binary and wires clients; start \`velesdb-memory --http --http-port $PORT\` yourself.${NC}"
  fi
}

# ---- Service manager: launchd (macOS) or a systemd user unit (Linux) -------
# A Linux host without a user bus (a container, an SSH session without
# lingering) has no `systemctl --user`; it gets no service rather than a
# unit nothing would ever start.
detect_daemon_kind() {
  case "$(uname -s)" in
    Darwin) DAEMON_KIND="launchd" ;;
    Linux)
      if command -v systemctl >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
        DAEMON_KIND="systemd"
      else
        DAEMON_KIND="none"
      fi
      ;;
    *) DAEMON_KIND="none" ;;
  esac
  if [ "$DAEMON_KIND" = "none" ]; then DAEMON_SUPPORTED=0; else DAEMON_SUPPORTED=1; fi
}

# The unit directory the running user manager searches: its own
# XDG_CONFIG_HOME, not this shell's — the manager started before this
# script, and a unit written elsewhere is "not found" by `enable`.
resolve_systemd_unit_path() {
  local config_home
  config_home="$(systemctl --user show-environment 2>/dev/null | sed -n 's/^XDG_CONFIG_HOME=//p' | head -1)"
  SYSTEMD_UNIT_PATH="${config_home:-$HOME/.config}/systemd/user/$SYSTEMD_UNIT"
}

# Where the running daemon's stderr goes, for "check …" hints.
daemon_log_hint() {
  case "$DAEMON_KIND" in
    launchd) echo "$HOME/Library/Logs/velesdb-memory/daemon.err.log" ;;
    systemd) echo "journalctl --user -u $SYSTEMD_UNIT" ;;
    *) echo "the daemon's own output" ;;
  esac
}

# ---- 2. Embedder resolution ----------------------------------------------
resolve_embedder() {
  if [ -n "$EMBEDDER" ]; then
    case "$EMBEDDER" in
      hash|ollama) return ;;
      *)
        echo -e "${RED}❌ --embedder must be 'hash' or 'ollama', got '$EMBEDDER'${NC}"
        exit 1
        ;;
    esac
  fi

  if [ -t 0 ]; then
    echo ""
    echo -e "${BLUE}Which embedder should velesdb-memory use?${NC}"
    echo "  1) hash    (offline, deterministic — default)"
    echo "  2) ollama  (semantic recall — needs a local Ollama)"
    printf 'Choice [1]: '
    read -r choice
    case "$choice" in
      2) EMBEDDER="ollama" ;;
      ""|1) EMBEDDER="hash" ;;
      *)
        echo -e "${RED}❌ invalid choice: $choice${NC}"
        exit 1
        ;;
    esac
  else
    EMBEDDER="hash"
    echo -e "${YELLOW}[velesdb-memory] Using the default 'hash' embedder: deterministic and fully offline, but NOT semantic — recall matches surface form, not meaning. Re-run with --embedder=ollama for real semantic recall.${NC}" >&2
  fi
}

# ---- 2b. TTL resolution ----------------------------------------------------
resolve_ttl() {
  if [ "$TTL_SET" != "1" ] && [ -t 0 ]; then
    echo ""
    printf '%sDefault TTL in seconds for new facts (empty = permanent):%s ' "$BLUE" "$NC"
    read -r TTL
  fi

  if [ -n "$TTL" ] && ! [[ "$TTL" =~ ^[0-9]+$ ]]; then
    echo -e "${RED}❌ --ttl must be a non-negative integer (seconds), got '$TTL'${NC}"
    exit 1
  fi
}

# ---- 3. Ollama setup (only when EMBEDDER=ollama) --------------------------
normalize_model_tag() {
  case "$1" in
    *:*) echo "$1" ;;
    *) echo "$1:latest" ;;
  esac
}

# ollama_has_model NAME: succeed iff NAME (normalized to :latest) is present in
# the local Ollama tag list. Prefers the HTTP /api/tags endpoint so a custom
# --ollama-url is honoured, and falls back to the `ollama` CLI if curl/jq can't
# reach it.
ollama_has_model() {
  local want tags_file have
  want="$(normalize_model_tag "$1")"
  tags_file="$(mktemp)"
  if curl -fsS --max-time 5 "$OLLAMA_URL/api/tags" >"$tags_file" 2>/dev/null; then
    have="$(jq -r --arg want "$want" '[.models[]?.name | select(. == $want)] | length' "$tags_file" 2>/dev/null || echo 0)"
    rm -f "$tags_file"
    [ "${have:-0}" != "0" ]
    return
  fi
  rm -f "$tags_file"
  ollama list 2>/dev/null | awk 'NR>1{print $1}' | grep -qxF "$want"
}

# detect_store_dim: echo the embedding dimension the store at $STORE was built
# at, or nothing if there is no store yet. Reads the per-collection config.json
# that velesdb-memory writes (a plain file — no flock needed, so it is safe to
# read while the daemon holds the store). The semantic collection is
# authoritative; the others are consistent fallbacks.
detect_store_dim() {
  local c cfg d
  for c in _semantic_memory _episodic_memory _procedural_memory; do
    cfg="$STORE/$c/config.json"
    if [ -f "$cfg" ]; then
      d="$(jq -r '.dimension // empty' "$cfg" 2>/dev/null)"
      if [ -n "$d" ] && [ "$d" != "null" ]; then
        printf '%s' "$d"
        return 0
      fi
    fi
  done
}

# probe_model_dim MODEL: echo the real output dimension of MODEL by asking the
# local Ollama server for one embedding and counting it. Empty on any failure
# (server down, model not pulled, cold-load timeout) — callers must treat empty
# as "could not verify", never as a dimension. The `type=="array"` guard keeps
# an error response ({"error":...}, whose .embedding is null) from being counted
# as dimension 0.
probe_model_dim() {
  local model="$1"
  curl -fsS --max-time 30 "$OLLAMA_URL/api/embeddings" \
    -d "$(jq -n --arg m "$model" '{model:$m, prompt:"x"}')" 2>/dev/null \
    | jq -r 'if (.embedding|type)=="array" then (.embedding|length) else empty end' 2>/dev/null
}

setup_ollama() {
  [ "$EMBEDDER" = "ollama" ] || return 0

  if ! command -v ollama >/dev/null 2>&1; then
    echo -e "${RED}❌ 'ollama' not found.${NC}"
    case "$(uname -s)" in
      Darwin) echo "   Install it with: brew install ollama" ;;
      # Deliberately not an inline `curl | sh` one-liner: install-time
      # guidance text shouldn't itself model piping a remote script
      # straight into a shell. Point at Ollama's own install page instead,
      # same as the generic fallback below.
      Linux) echo "   See https://ollama.com/download for Linux install instructions" ;;
      *) echo "   See https://ollama.com/download" ;;
    esac
    exit 1
  fi

  local tags_file
  tags_file="$(mktemp)"
  if ! curl -fsS --max-time 2 "$OLLAMA_URL/api/tags" >"$tags_file" 2>/dev/null; then
    rm -f "$tags_file"
    echo -e "${RED}❌ Ollama does not respond on $OLLAMA_URL — launch the Ollama app or run \`ollama serve\`${NC}"
    exit 1
  fi

  rm -f "$tags_file"
  require_jq

  # ---- Embedding-dimension reconciliation (VELES-004 guard) -------------
  # A store is created at the embedding dimension of the model that first
  # wrote to it and can NEVER be read back by a model of a different
  # dimension (a 1024-dim bge-m3 store is unreadable by 384-dim all-minilm,
  # and the daemon fails at query time, not at launch). So: detect the
  # existing store's dimension, auto-pick a matching model when the user did
  # not force one, and hard-fail on any mismatch BEFORE the daemon is
  # (re)launched against an incompatible store.
  local store_dim
  store_dim="$(detect_store_dim)"

  if [ -n "$store_dim" ] && [ "$OLLAMA_MODEL_SET" != "1" ]; then
    # Model left at its default but a store already exists — prefer a
    # locally-present model whose *real* output dimension matches the store,
    # rather than the compiled default that may not.
    local picked="" cand
    for cand in bge-m3 mxbai-embed-large all-minilm "$OLLAMA_MODEL"; do
      if ollama_has_model "$cand" && [ "$(probe_model_dim "$cand")" = "$store_dim" ]; then
        picked="$cand"; break
      fi
    done
    if [ -n "$picked" ] && [ "$picked" != "$OLLAMA_MODEL" ]; then
      echo -e "${BLUE}ℹ️  Store at $STORE is ${store_dim}-dim; auto-selecting installed model '$picked' (dimension matches).${NC}"
      OLLAMA_MODEL="$picked"
    elif [ -z "$picked" ] && [ "$store_dim" = "1024" ]; then
      # Nothing installed matches a 1024-dim store — steer to bge-m3, the
      # reference 1024-dim model, and let the pull step below fetch it.
      echo -e "${YELLOW}ℹ️  Store at $STORE is 1024-dim but no matching model is installed; using 'bge-m3'.${NC}"
      OLLAMA_MODEL="bge-m3"
    fi
  fi

  # ---- Ensure the chosen model is pulled --------------------------------
  if ! ollama_has_model "$OLLAMA_MODEL"; then
    if [ "$ASSUME_YES" = "1" ]; then
      echo -e "${YELLOW}📥 Pulling Ollama model '$OLLAMA_MODEL'...${NC}"
      ollama pull "$OLLAMA_MODEL"
    elif [ -t 0 ]; then
      printf 'Model '\''%s'\'' not found locally. Pull it now? [y/N] ' "$OLLAMA_MODEL"
      read -r reply
      case "$reply" in
        y|Y|yes|YES) ollama pull "$OLLAMA_MODEL" ;;
        *)
          echo -e "${RED}❌ Run this first: ollama pull $OLLAMA_MODEL${NC}"
          exit 1
          ;;
      esac
    else
      echo -e "${RED}❌ Model '$OLLAMA_MODEL' not found locally. Run: ollama pull $OLLAMA_MODEL${NC}"
      exit 1
    fi
  fi

  # ---- Verify the model's real dimension against the store --------------
  local model_dim
  model_dim="$(probe_model_dim "$OLLAMA_MODEL")"
  if [ -z "$model_dim" ]; then
    echo -e "${YELLOW}⚠️  Could not probe '$OLLAMA_MODEL' embedding dimension via $OLLAMA_URL (model may still be loading); skipping the dimension cross-check.${NC}"
  elif [ -n "$store_dim" ] && [ "$model_dim" != "$store_dim" ]; then
    echo -e "${RED}❌ Embedding-dimension mismatch (VELES-004): the store at $STORE was built at ${store_dim} dimensions, but '$OLLAMA_MODEL' produces ${model_dim}.${NC}"
    echo -e "${RED}   A store can only be read by a same-dimension model. Fix one of:${NC}"
    echo -e "${RED}     • use a ${store_dim}-dim model  (bge-m3 and mxbai-embed-large both give 1024):  --ollama-model=bge-m3${NC}"
    echo -e "${RED}     • or start a fresh store at this model's dimension:  --store=\$HOME/.velesdb-memory-${model_dim}${NC}"
    exit 1
  elif [ -z "$store_dim" ]; then
    echo -e "${BLUE}ℹ️  No existing store at $STORE; it will be created at ${model_dim} dimensions (model '$OLLAMA_MODEL').${NC}"
  else
    echo -e "${GREEN}✅ Embedding dimension OK: '$OLLAMA_MODEL' → ${model_dim}, matches the store at $STORE.${NC}"
  fi
}

# ---- 4. Build --------------------------------------------------------------
build_daemon() {
  echo -e "${YELLOW}🔨 Building velesdb-memory (--features embedder-http,http,extractor-http)...${NC}"
  # Always both features regardless of the runtime embedder choice above:
  # the hash/ollama switch stays a pure VELESDB_MEMORY_EMBEDDER runtime
  # choice, so flipping it later is a restart, never a rebuild.
  cargo install --path "$REPO_ROOT/crates/velesdb-memory" --bin velesdb-memory \
    --features embedder-http,http,extractor-http --force
}

# ---- 4b. --from-release: install a prebuilt daemon binary, no cargo needed --
# Mirrors build_daemon()'s guarantee (--features embedder-http,http,extractor-http) without a Rust
# toolchain, by downloading the same binary release-memory.yml's
# build-daemon-archive job produces. Only active from the first release that
# ships the archive onward (added after 0.11.0) — an older/pinned tag simply
# 404s, with a message saying so rather than a bare curl error.
detect_release_target() {
  local os arch
  os="$(uname -s)"
  arch="$(uname -m)"
  case "$os" in
    Darwin)
      case "$arch" in
        arm64) echo "aarch64-apple-darwin" ;;
        x86_64) echo "x86_64-apple-darwin" ;;
        *) return 1 ;;
      esac
      ;;
    Linux)
      case "$arch" in
        x86_64) echo "x86_64-unknown-linux-gnu" ;;
        aarch64|arm64) echo "aarch64-unknown-linux-gnu" ;;
        *) return 1 ;;
      esac
      ;;
    *) return 1 ;;
  esac
}

# GitHub returns releases newest-first; velesdb-memory-vX.Y.Z tags are
# created with --latest=false (see release-memory.yml) so they never become
# the repo's overall "Latest release" — a plain /releases/latest call would
# miss them entirely, so this lists and filters instead.
# HARDENING: only the first page (100 releases) is scanned; if velesdb-memory
# ever accumulates more than 100 releases without pruning, pass
# --from-release=<tag> explicitly instead of relying on this default.
resolve_latest_release_tag() {
  require_jq
  local releases tag
  releases="$(curl -fsS --max-time 10 "https://api.github.com/repos/$RELEASE_REPO/releases?per_page=100")" || {
    echo -e "${RED}❌ could not list releases for $RELEASE_REPO${NC}" >&2
    exit 1
  }
  tag="$(echo "$releases" | jq -r '
    [.[] | select(.tag_name | test("^velesdb-memory-v[0-9]+\\.[0-9]+\\.[0-9]+$")) | select(.prerelease | not) | .tag_name]
    | first // empty
  ')"
  if [ -z "$tag" ]; then
    echo -e "${RED}❌ no published velesdb-memory-vX.Y.Z release found on $RELEASE_REPO — this path needs a release that carries the daemon archive (see the README's --from-release note)${NC}" >&2
    exit 1
  fi
  echo "$tag"
}

# place_binary SRC: install SRC as $BIN_PATH. Staged beside the target, then
# renamed over it: a rename replaces a binary a running daemon executes,
# where an in-place copy fails ("Text file busy") and aborts an upgrade.
place_binary() {
  mkdir -p "$(dirname "$BIN_PATH")"
  local staged="$BIN_PATH.new.$$"
  cp "$1" "$staged"
  chmod +x "$staged"
  mv -f "$staged" "$BIN_PATH"
}

install_from_release() {
  local tag target asset base_url tmp_dir archive_path checksum_path expected actual

  if [ -n "$FROM_RELEASE_TAG" ]; then
    # HARDENING: an explicit tag goes straight into the download URL — only
    # accept the strict release-tag charset (no ../, no slashes) so a forged
    # tag cannot redirect the download outside this repo's releases.
    case "$FROM_RELEASE_TAG" in
      *[!A-Za-z0-9._-]*|*..*|"")
        echo -e "${RED}❌ invalid --from-release tag '$FROM_RELEASE_TAG' (allowed: A-Za-z0-9._-, no '..')${NC}" >&2
        exit 1 ;;
    esac
    tag="$FROM_RELEASE_TAG"
  else
    tag="$(resolve_latest_release_tag)"
  fi

  target="$(detect_release_target)" || {
    echo -e "${RED}❌ unsupported platform ($(uname -s) $(uname -m)) for --from-release — drop the flag to build from source with cargo instead${NC}"
    exit 1
  }

  asset="velesdb-memory-daemon-${target}.tar.gz"
  base_url="https://github.com/$RELEASE_REPO/releases/download/$tag"

  echo -e "${YELLOW}📥 Installing velesdb-memory from release $tag ($asset)...${NC}"

  tmp_dir="$(mktemp -d)"
  archive_path="$tmp_dir/$asset"
  checksum_path="$archive_path.sha256"

  if ! curl -fsSL --max-time 60 -o "$archive_path" "$base_url/$asset"; then
    echo -e "${RED}❌ failed to download $base_url/$asset — this tag may predate the daemon archive (added after 0.11.0)${NC}"
    rm -rf "$tmp_dir"
    exit 1
  fi

  # Blocking by default: a checksum that can't be fetched/verified is
  # treated the same as a mismatch (installing an unverified binary
  # silently is worse than a loud failure). --skip-checksum is the explicit
  # opt-out. This only proves TRANSFER integrity (the bytes weren't
  # corrupted/truncated in flight) — it is not a cryptographic signature, so
  # it does not by itself prove the archive is authentic; the README's
  # "Installing the daemon without a Rust toolchain" section says so too.
  if [ "$SKIP_CHECKSUM" = "1" ]; then
    echo -e "${YELLOW}⚠️  Skipping checksum verification (--skip-checksum) — the downloaded archive's integrity will not be checked.${NC}"
  else
    if ! curl -fsSL --max-time 10 -o "$checksum_path" "$base_url/$asset.sha256" 2>/dev/null; then
      echo -e "${RED}❌ could not fetch the checksum for $asset ($base_url/$asset.sha256) — aborting rather than installing an unverified binary. Pass --skip-checksum to install anyway (not recommended).${NC}"
      rm -rf "$tmp_dir"
      exit 1
    fi
    expected="$(awk '{print $1}' "$checksum_path")"
    if command -v sha256sum >/dev/null 2>&1; then
      actual="$(sha256sum "$archive_path" | awk '{print $1}')"
    else
      actual="$(shasum -a 256 "$archive_path" | awk '{print $1}')"
    fi
    if [ "$expected" != "$actual" ]; then
      echo -e "${RED}❌ checksum mismatch for $asset — expected $expected, got $actual. Aborting (the archive may be corrupt or tampered).${NC}"
      rm -rf "$tmp_dir"
      exit 1
    fi
    echo -e "${GREEN}✅ Checksum verified (transfer integrity — not a signature of authenticity).${NC}"
  fi

  tar -xzf "$archive_path" -C "$tmp_dir"
  if [ ! -f "$tmp_dir/velesdb-memory" ]; then
    echo -e "${RED}❌ velesdb-memory binary not found inside $asset — unexpected archive layout${NC}"
    rm -rf "$tmp_dir"
    exit 1
  fi

  place_binary "$tmp_dir/velesdb-memory"
  rm -rf "$tmp_dir"

  echo -e "${GREEN}✅ Installed $BIN_PATH from $tag$([ "$SKIP_CHECKSUM" = "1" ] && echo ' (unverified — --skip-checksum)')${NC}"
}

# ---- 5. The daemon service ------------------------------------------------
setup_daemon() {
  DAEMON_ALREADY_RUNNING=0
  case "$DAEMON_KIND" in
    launchd) setup_launchd_daemon ;;
    systemd) setup_systemd_daemon ;;
    *) echo -e "${YELLOW}⏭  Skipping daemon setup (no service manager) — start \`velesdb-memory --http --http-port $PORT\` yourself.${NC}" ;;
  esac
}

# check_port_free [own]: refuse a port another program already listens on.
# With `own`, a holder running exactly $BIN_PATH is let through (launchd:
# `ps -o comm=` gives macOS's full executable path). The systemd path passes
# nothing: it runs only once its own unit is stopped or absent, so any
# holder — even another velesdb-memory on another store — is foreign, and
# clients wired to it would reach the wrong store.
check_port_free() {
  if ! command -v lsof >/dev/null 2>&1; then
    return 0
  fi
  local holder_pid holder_cmd
  holder_pid="$(lsof -tiTCP:"$PORT" -sTCP:LISTEN 2>/dev/null | head -1 || true)"
  if [ -z "$holder_pid" ]; then
    return 0
  fi
  holder_cmd="$(ps -o comm= -p "$holder_pid" 2>/dev/null || true)"
  if [ "${1:-}" != "own" ] || [ "$holder_cmd" != "$BIN_PATH" ]; then
    echo -e "${RED}❌ Port $PORT is already in use by another process ($holder_cmd, pid $holder_pid).${NC}"
    echo -e "${RED}   Re-run with --port=<other-port>, or stop that process first.${NC}"
    exit 1
  fi
}

# Per-request observability (#1780). The deployed daemon logs by default —
# a daemon that says nothing is undiagnosable (#1727 cost two wrong
# diagnoses that way). The default filter below is the payload-safe incident
# preset declared in crates/velesdb-memory/src/logging.rs
# (INCIDENT_PRESET — a crate test refuses drift between these two
# files): per-request events plus rmcp's session lifecycle, never request
# content. Export VELESDB_MEMORY_LOG before running this installer to pick
# another filter, or export it EMPTY to deploy a silent daemon — the same
# blank-means-silence contract the daemon itself applies to the variable
# (hence `-`, not `:-`: only an UNSET variable gets the default).
resolve_log_filter() {
  LOG_FILTER="${VELESDB_MEMORY_LOG-info,rmcp::service=error,rmcp::transport::worker=debug,rmcp::transport::streamable_http_server=debug}"
}

# The daemon serves HTTPS by default and generates its CA + leaf cert on
# first start (see velesdb_memory::tls) — this check uses --cacert to trust
# exactly THAT CA rather than the system trust store, so it succeeds
# regardless of whether (or how quickly) the trust step that follows does.
wait_for_health() {
  local ca_cert="$TLS_DIR/ca-cert.pem"
  echo -e "${YELLOW}⏳ Waiting for the daemon to answer /health...${NC}"
  local waited=0
  while ! curl -fsS --max-time 1 --cacert "$ca_cert" "https://127.0.0.1:$PORT/health" >/dev/null 2>&1; do
    waited=$((waited + 1))
    if [ "$waited" -ge 5 ]; then
      echo -e "${YELLOW}⚠️  No response from /health within 5s — check $(daemon_log_hint)${NC}"
      return 1
    fi
    sleep 1
  done
}

# systemd_escape VALUE: VALUE inside a double-quoted unit-file word — `%`
# starts a specifier, `\` and `"` are quoting. exec_escape also doubles `$`,
# which ExecStart= (unlike Environment=) expands.
systemd_escape() {
  local value="$1"
  value="${value//\\/\\\\}"
  value="${value//\"/\\\"}"
  value="${value//%/%%}"
  printf '%s' "$value"
}

exec_escape() {
  local value
  value="$(systemd_escape "$1")"
  printf '%s' "${value//\$/\$\$}"
}

# The unit: the same daemon, environment and logging as the launchd agent;
# its stderr goes to the journal.
write_systemd_unit() {
  local env_lines=(
    "VELESDB_MEMORY_PATH=$STORE"
    "VELESDB_MEMORY_TLS_DIR=$TLS_DIR"
    "VELESDB_MEMORY_EMBEDDER=$EMBEDDER"
    "VELESDB_MEMORY_OLLAMA_URL=$OLLAMA_URL"
    "VELESDB_MEMORY_OLLAMA_MODEL=$OLLAMA_MODEL"
  )
  # Wired only when a model was given: see EXTRACTOR_MODEL's declaration.
  if [ -n "$EXTRACTOR_MODEL" ]; then
    env_lines+=("VELESDB_MEMORY_EXTRACTOR=ollama" "VELESDB_MEMORY_EXTRACTOR_MODEL=$EXTRACTOR_MODEL")
  fi
  # Empty TTL means "permanent": the key is omitted, as the server defaults.
  if [ -n "$TTL" ]; then
    env_lines+=("VELESDB_MEMORY_DEFAULT_TTL=$TTL")
  fi
  if [ -n "${LOG_FILTER// /}" ]; then
    env_lines+=("VELESDB_MEMORY_LOG=$LOG_FILTER")
  fi
  printf '%s\n' "[Unit]" "Description=velesdb-memory MCP daemon (https://127.0.0.1:$PORT/mcp)" "" "[Service]" \
    "ExecStart=\"$(exec_escape "$BIN_PATH")\" --http --http-port $PORT"
  local line
  for line in "${env_lines[@]}"; do
    printf 'Environment="%s"\n' "$(systemd_escape "$line")"
  done
  printf '%s\n' "Restart=on-failure" "RestartSec=2" "" "[Install]" "WantedBy=default.target"
}

# ---- 5a. systemd user unit (Linux) -------------------------------------------
setup_systemd_daemon() {
  resolve_systemd_unit_path
  if systemctl --user is-active --quiet "$SYSTEMD_UNIT"; then
    if [ "$FORCE_RESTART" != "1" ]; then
      echo -e "${GREEN}✅ $SYSTEMD_UNIT is already active — skipping (pass --force-restart to restart).${NC}"
      DAEMON_ALREADY_RUNNING=1
      trust_local_ca "$TLS_DIR/ca-cert.pem"
      return 0
    fi
    echo -e "${YELLOW}🔁 --force-restart: stopping the existing $SYSTEMD_UNIT...${NC}"
    systemctl --user stop "$SYSTEMD_UNIT" || true
  fi
  check_port_free
  resolve_log_filter
  mkdir -p "$(dirname "$SYSTEMD_UNIT_PATH")"
  write_systemd_unit > "$SYSTEMD_UNIT_PATH"
  systemctl --user daemon-reload
  if ! systemctl --user enable --now "$SYSTEMD_UNIT"; then
    echo -e "${RED}❌ systemctl --user enable --now $SYSTEMD_UNIT failed — see $(daemon_log_hint)${NC}"
    exit 1
  fi
  echo -e "${GREEN}✅ $SYSTEMD_UNIT enabled ($SYSTEMD_UNIT_PATH) — it starts with your session.${NC}"
  echo -e "${YELLOW}   To keep it running after you log out: loginctl enable-linger \"\$USER\"${NC}"
  # Clients are wired only to a unit that answers: wiring them to a port the
  # unit never bound would hand them whatever else listens there.
  if ! wait_for_health; then
    echo -e "${RED}❌ $SYSTEMD_UNIT did not answer /health — clients NOT wired. See $(daemon_log_hint)${NC}"
    exit 1
  fi
  trust_local_ca "$TLS_DIR/ca-cert.pem"
}

# ---- 5b. launchd agent (macOS) -----------------------------------------------
setup_launchd_daemon() {
  local uid
  uid="$(id -u)"

  if launchctl print "gui/$uid/$PLIST_LABEL" >/dev/null 2>&1; then
    if [ "$FORCE_RESTART" != "1" ]; then
      echo -e "${GREEN}✅ $PLIST_LABEL is already loaded — skipping (pass --force-restart to reload).${NC}"
      DAEMON_ALREADY_RUNNING=1
      # Still (re-)attempt CA trust even when the daemon itself isn't
      # restarted: a daemon can be "already loaded" from a run that predates
      # the CA existing yet (e.g. a binary rebuilt/kickstarted outside this
      # script), which used to leave the local CA permanently untrusted
      # because this early return skipped straight past the trust step below.
      trust_local_ca "$TLS_DIR/ca-cert.pem"
      return 0
    fi
    echo -e "${YELLOW}🔁 --force-restart: unloading the existing $PLIST_LABEL...${NC}"
    launchctl bootout "gui/$uid/$PLIST_LABEL" 2>/dev/null || true
  fi

  check_port_free own

  mkdir -p "$HOME/Library/Logs/velesdb-memory"
  mkdir -p "$(dirname "$PLIST_PATH")"

  # Empty TTL means "permanent" (VELESDB_MEMORY_DEFAULT_TTL unset) — matches
  # the server's own default, so omit the key entirely rather than setting it
  # to an empty string.
  # Wired only when a model was given: see EXTRACTOR_MODEL's declaration for
  # why an unconditional VELESDB_MEMORY_EXTRACTOR would be a startup failure.
  EXTRACTOR_PLIST_ENTRY=""
  if [ -n "$EXTRACTOR_MODEL" ]; then
    EXTRACTOR_PLIST_ENTRY="    <key>VELESDB_MEMORY_EXTRACTOR</key><string>ollama</string>
    <key>VELESDB_MEMORY_EXTRACTOR_MODEL</key><string>$EXTRACTOR_MODEL</string>"
  fi
  TTL_PLIST_ENTRY=""
  if [ -n "$TTL" ]; then
    TTL_PLIST_ENTRY="    <key>VELESDB_MEMORY_DEFAULT_TTL</key><string>$TTL</string>"
  fi

  resolve_log_filter
  LOG_PLIST_ENTRY=""
  if [ -n "${LOG_FILTER// /}" ]; then
    LOG_PLIST_ENTRY="    <key>VELESDB_MEMORY_LOG</key><string>$LOG_FILTER</string>"
  fi

  cat > "$PLIST_PATH" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>$PLIST_LABEL</string>
  <key>ProgramArguments</key>
  <array>
    <string>$BIN_PATH</string>
    <string>--http</string>
    <string>--http-port</string>
    <string>$PORT</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>VELESDB_MEMORY_PATH</key><string>$STORE</string>
    <key>VELESDB_MEMORY_TLS_DIR</key><string>$TLS_DIR</string>
    <key>VELESDB_MEMORY_EMBEDDER</key><string>$EMBEDDER</string>
    <key>VELESDB_MEMORY_OLLAMA_URL</key><string>$OLLAMA_URL</string>
    <key>VELESDB_MEMORY_OLLAMA_MODEL</key><string>$OLLAMA_MODEL</string>
$EXTRACTOR_PLIST_ENTRY
$TTL_PLIST_ENTRY
$LOG_PLIST_ENTRY
  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardOutPath</key><string>$HOME/Library/Logs/velesdb-memory/daemon.out.log</string>
  <key>StandardErrorPath</key><string>$HOME/Library/Logs/velesdb-memory/daemon.err.log</string>
</dict>
</plist>
PLIST

  local bootstrap_output=""
  if ! bootstrap_output="$(launchctl bootstrap "gui/$uid" "$PLIST_PATH" 2>&1)"; then
    case "$bootstrap_output" in
      *"Input/output error"*)
        echo -e "${YELLOW}⚠️  bootstrap hit an I/O error — retrying after a bootout...${NC}"
        launchctl bootout "gui/$uid/$PLIST_LABEL" 2>/dev/null || true
        launchctl bootstrap "gui/$uid" "$PLIST_PATH"
        ;;
      *"Service is disabled"*)
        echo -e "${YELLOW}⚠️  Service is disabled — enabling and retrying...${NC}"
        launchctl enable "gui/$uid/$PLIST_LABEL"
        launchctl bootstrap "gui/$uid" "$PLIST_PATH"
        ;;
      *"Permission denied"*|*"Operation not permitted"*)
        echo -e "${RED}❌ Permission denied writing/loading $PLIST_PATH — check MDM restrictions or admin rights.${NC}"
        exit 1
        ;;
      *)
        echo -e "${RED}❌ launchctl bootstrap failed:${NC}"
        echo "$bootstrap_output"
        exit 1
        ;;
    esac
  fi
  launchctl enable "gui/$uid/$PLIST_LABEL"

  wait_for_health || true
  trust_local_ca "$TLS_DIR/ca-cert.pem"
}

# Linux has no per-user trust store an installer can write without root, so
# it says what to run instead of escalating on its own.
linux_ca_guidance() {
  local ca_cert="$1"
  if curl -fsS --max-time 2 "https://127.0.0.1:$PORT/health" >/dev/null 2>&1; then
    echo -e "${GREEN}✅ Local CA already trusted (strict HTTPS request to the daemon succeeded).${NC}"
    return 0
  fi
  echo ""
  echo -e "${BLUE}🔐 The daemon's local CA is $ca_cert. Trusting it needs root, so this script does not:${NC}"
  echo "     Debian/Ubuntu: sudo cp \"$ca_cert\" /usr/local/share/ca-certificates/velesdb-memory.crt && sudo update-ca-certificates"
  echo "     Fedora/Arch:   sudo trust anchor --store \"$ca_cert\""
  echo -e "${YELLOW}   Node-based clients (Claude Code, the Desktop bridge) can trust it without root:${NC}"
  echo "     export NODE_EXTRA_CA_CERTS=\"$ca_cert\""
}

# Run "$@" with a hard wall-clock timeout of $1 seconds, killing it (and
# reaping it, so it never lingers as an orphan) if it's still running past
# the deadline. macOS ships no `timeout(1)`/`gtimeout` by default, so this is
# a portable bash implementation — used below because `security
# add-trusted-cert` can block indefinitely on a system authorization prompt
# (see trust_local_ca), and this script must never hang forever waiting on
# it.
run_with_timeout() {
  local secs="$1"
  shift
  "$@" &
  local pid=$!
  local waited=0
  while kill -0 "$pid" 2>/dev/null; do
    if [ "$waited" -ge "$secs" ]; then
      kill -9 "$pid" 2>/dev/null || true
      wait "$pid" 2>/dev/null || true
      return 124
    fi
    sleep 1
    waited=$((waited + 1))
  done
  wait "$pid"
}

# ---- 5b. Trust the local CA in the macOS login keychain --------------------
# `security add-trusted-cert` (no `-d`, so it targets the USER trust-settings
# domain, not the admin one — no sudo needed) does two things: (1) import the
# certificate item into the keychain (fast, no prompt), and (2) write a Trust
# Settings record marking it as a trusted root for SSL (this is the part that
# actually makes a strict TLS client accept it). Empirically, step (2) can
# block on a macOS system authorization prompt (Touch ID / password) that
# only an interactive login session can answer — there is no way to detect
# in advance whether THIS run will show one, so this is wrapped in
# `run_with_timeout` and, on timeout or failure, falls back to printing the
# exact command to run by hand instead of leaving the terminal stuck.
trust_local_ca() {
  local ca_cert="$1"

  if [ "$SKIP_CA_TRUST" = "1" ]; then
    echo -e "${YELLOW}⏭  Skipping CA trust (--skip-ca-trust).${NC}"
    return 0
  fi
  if [ "$DAEMON_SUPPORTED" != "1" ]; then
    return 0
  fi
  if [ "$DAEMON_KIND" = "systemd" ]; then
    linux_ca_guidance "$ca_cert"
    return 0
  fi
  if ! command -v security >/dev/null 2>&1; then
    echo -e "${YELLOW}⚠️  'security' CLI not found — skipping automatic CA trust.${NC}"
    return 0
  fi
  if [ ! -f "$ca_cert" ]; then
    echo -e "${YELLOW}⚠️  No CA certificate at $ca_cert (daemon may not have started — see the /health warning above) — skipping CA trust.${NC}"
    return 0
  fi

  # Ground-truth idempotency check: ask curl to verify the daemon's cert
  # against the SYSTEM trust store (no --cacert override). If that already
  # succeeds, the CA is trusted — skip re-running `add-trusted-cert`, which
  # would otherwise re-trigger a Touch ID/password prompt on every re-run of
  # this script even when nothing needs to change.
  if curl -fsS --max-time 2 "https://127.0.0.1:$PORT/health" >/dev/null 2>&1; then
    echo -e "${GREEN}✅ Local CA already trusted (strict HTTPS request to the daemon succeeded).${NC}"
    return 0
  fi

  local keychain
  keychain="$(security default-keychain -d user 2>/dev/null | tr -d '[:space:]"')"
  if [ -z "$keychain" ]; then
    keychain="$HOME/Library/Keychains/login.keychain-db"
  fi
  local trust_cmd=(security add-trusted-cert -r trustRoot -p ssl -k "$keychain" "$ca_cert")

  echo ""
  echo -e "${BLUE}🔐 Trusting the local CA in your login keychain (${ca_cert})...${NC}"
  echo -e "${YELLOW}   macOS may show a system prompt asking you to approve this (Touch ID / password) —${NC}"
  echo -e "${YELLOW}   approve it within 60s. Without this, HTTPS clients that verify certificates strictly${NC}"
  echo -e "${YELLOW}   (browsers, plain \`curl\`) will reject this daemon's certificate until you trust it,${NC}"
  echo -e "${YELLOW}   here or by hand later.${NC}"

  if run_with_timeout 60 "${trust_cmd[@]}"; then
    # VERIFY, don't assume: `add-trusted-cert` exiting 0 is not proof a
    # strict TLS client will now accept the daemon's certificate (trust
    # settings can land in an unexpected domain/keychain). Ground-truth it
    # the same way the idempotency check above does — a curl WITHOUT
    # --cacert, i.e. against the system trust store.
    if curl -fsS --max-time 2 "https://127.0.0.1:$PORT/health" >/dev/null 2>&1; then
      echo -e "${GREEN}✅ Local CA trusted AND verified: a strict HTTPS request to the daemon now succeeds.${NC}"
    elif curl -fsS --max-time 2 --cacert "$ca_cert" "https://127.0.0.1:$PORT/health" >/dev/null 2>&1; then
      # Daemon reachable with --cacert but not without it → the trust
      # settings did NOT take effect, despite add-trusted-cert exiting 0.
      echo -e "${YELLOW}⚠️  add-trusted-cert reported success, but a strict HTTPS request to the daemon still${NC}"
      echo -e "${YELLOW}   fails certificate verification. Re-run this by hand and approve any system prompt:${NC}"
      echo "     ${trust_cmd[*]}"
    else
      echo -e "${YELLOW}⚠️  CA trust was recorded, but the daemon is not answering /health right now, so the${NC}"
      echo -e "${YELLOW}   end-to-end verification could not run — check $HOME/Library/Logs/velesdb-memory/daemon.err.log${NC}"
    fi
  else
    echo -e "${YELLOW}⚠️  Could not confirm the CA trust automatically (no response to the system prompt within${NC}"
    echo -e "${YELLOW}   60s, or the command failed). The daemon is still up and serving HTTPS — this only${NC}"
    echo -e "${YELLOW}   affects clients that verify certificates strictly. Run this yourself to finish:${NC}"
    echo "     ${trust_cmd[*]}"
  fi
}

# ---- 6. Client wiring -------------------------------------------------
# set_outcome CLIENT OUTCOME: CLIENT's one outcome record (wired → …,
# refused: …, skipped (…), not wired (…), with a stale entry left or removed
# appended), written when its wiring ends and printed by the summary: the
# log line and the summary line are the same record, so a refused client is
# never summed up as wired. bash 3.2 (macOS) has no associative arrays: one
# CLIENT_OUTCOME_<name> variable per client.
set_outcome() {
  local color="$GREEN"
  case "$2" in
    *"stale entry left"*|*"entry may remain"*|skipped*) color="$YELLOW" ;;
    wired*) ;;
    *) color="$RED" ;;
  esac
  printf -v "CLIENT_OUTCOME_${1//-/_}" '%s' "$2"
  echo -e "${color}→ $1: $2${NC}"
}

# outcome_of CLIENT: its record; a client that recorded none was not wired.
outcome_of() {
  local var="CLIENT_OUTCOME_${1//-/_}"
  echo "${!var:-not wired (no outcome recorded)}"
}

wire_claude_code() {
  if should_skip "claude-code"; then
    set_outcome claude-code "skipped ($(skip_flag))"
    return 0
  fi
  if ! command -v claude >/dev/null 2>&1; then
    set_outcome claude-code "skipped ('claude' CLI not found)"
    return 0
  fi

  claude mcp remove velesdb-memory -s user >/dev/null 2>&1 || true
  if claude mcp add --transport http --scope user velesdb-memory "https://127.0.0.1:$PORT/mcp" >/dev/null; then
    set_outcome claude-code "wired (user scope) → https://127.0.0.1:$PORT/mcp"
    echo -e "${YELLOW}   Note: project/local-scope entries (if any) are not touched — check with \`claude mcp list\`.${NC}"
    echo -e "${YELLOW}   Note: Node-based tools don't always consult the macOS keychain for TLS trust. If Claude${NC}"
    echo -e "${YELLOW}   Code reports a certificate error despite the CA trust step above, set:${NC}"
    echo -e "${YELLOW}     export NODE_EXTRA_CA_CERTS=\"$TLS_DIR/ca-cert.pem\"${NC}"
  else
    set_outcome claude-code "failed: \`claude mcp add\` did not succeed"
  fi
}

# Codex 0.113 introduced a native Streamable HTTP MCP client which reacts to
# an expired-session 404 by establishing a fresh session. Keep this path
# native: putting mcp-remote in front would reintroduce the bridge whose
# expired-session handling this installer is meant to avoid.
wire_codex() {
  if should_skip "codex"; then
    set_outcome codex "skipped ($(skip_flag))"
    return 0
  fi
  if ! command -v codex >/dev/null 2>&1; then
    set_outcome codex "not wired (CLI not detected)"
    return 0
  fi

  local version_output
  if ! version_output="$(codex --version 2>&1)"; then
    set_outcome codex "not wired (version check failed)"
    echo -e "${YELLOW}⚠️  Could not read the Codex version — leaving its MCP configuration untouched.${NC}"
    return 0
  fi
  local major="" minor=""
  if [[ "$version_output" =~ [Cc]odex(-cli)?[[:space:]]+v?([0-9]+)\.([0-9]+)\.([0-9]+) ]]; then
    major="${BASH_REMATCH[2]}"
    minor="${BASH_REMATCH[3]}"
  elif [[ "$version_output" =~ ^[[:space:]]*v?([0-9]+)\.([0-9]+)\.([0-9]+)[[:space:]]*$ ]]; then
    major="${BASH_REMATCH[1]}"
    minor="${BASH_REMATCH[2]}"
  else
    set_outcome codex "not wired (unrecognized version)"
    echo -e "${YELLOW}⚠️  Unrecognized Codex version ('$version_output') — native HTTP requires Codex 0.113 or newer; skipping safely.${NC}"
    return 0
  fi

  if [ "$major" -eq 0 ] && [ "$minor" -lt 113 ]; then
    set_outcome codex "not wired (requires >= 0.113)"
    echo -e "${YELLOW}⚠️  Codex $major.$minor is too old for reliable native HTTP session recovery (minimum 0.113) — skipping.${NC}"
    return 0
  fi

  local url="https://127.0.0.1:$PORT/mcp"
  # `codex mcp add` updates the named entry in place. Deliberately do NOT
  # remove it first: if validation or the write fails, the user's existing
  # configuration remains available.
  if codex mcp add velesdb-memory --url "$url" >/dev/null 2>&1; then
    set_outcome codex "wired (native HTTP)"
    echo -e "${GREEN}✅ Codex wired through native Streamable HTTP → $url${NC}"
  else
    set_outcome codex "not wired (add failed)"
    echo -e "${RED}❌ Failed to wire Codex; no existing velesdb-memory entry was removed first.${NC}"
  fi
}

# wire_json_client NAME CONFIG_PATH JQ_FILTER REQUIRE_EXISTING_DIR [JQ_ARGS...]
# REQUIRE_EXISTING_DIR=1 skips (rather than creating) the client's config
# directory when absent — used for Claude Desktop and Devin, whose directories
# only exist if the app itself is installed; Windsurf's is created if missing.
# Any extra arguments are passed straight to jq (e.g. --argjson entry '...'),
# so a caller can build a value safely with jq -n instead of string-splicing
# shell variables into the filter.
# rewrite_json FILE FILTER [JQ ARGS...]: FILE replaced by jq's FILTER of it,
# through a temporary file beside it that already has FILE's mode (cp -p):
# the replace keeps the mode, and never crosses a filesystem. Non-zero, FILE
# as it was, when jq fails. A symlinked FILE is the caller's to refuse.
rewrite_json() {
  local file="$1" filter="$2" tmp
  shift 2
  tmp="$(mktemp "$(dirname "$file")/.velesdb-memory.XXXXXX")" || return 1
  if cp -p "$file" "$tmp" && jq "$@" "$filter" "$file" > "$tmp" && mv "$tmp" "$file"; then
    return 0
  fi
  rm -f "$tmp"
  return 1
}

wire_json_client() {
  local name="$1" config_path="$2" jq_filter="$3" require_existing_dir="$4"
  shift 4
  if should_skip "$name"; then
    set_outcome "$name" "skipped ($(skip_flag))"
    return 0
  fi

  local config_dir
  config_dir="$(dirname "$config_path")"
  if [ "$require_existing_dir" = "1" ] && [ ! -d "$config_dir" ]; then
    set_outcome "$name" "skipped (not detected: no $config_dir)"
    return 0
  fi
  mkdir -p "$config_dir"
  if [ -L "$config_path" ]; then
    set_outcome "$name" "refused: $config_path is a symlink — refusing to touch it"
    return 0
  fi

  require_jq
  local existed=0
  [ -f "$config_path" ] && existed=1
  if [ "$existed" = "0" ]; then
    echo '{}' > "$config_path"
  fi
  if ! jq -e . "$config_path" >/dev/null 2>&1; then
    set_outcome "$name" "refused: $config_path is not valid JSON — fix or remove it manually, then re-run"
    return 0
  fi
  if [ "$existed" = "1" ]; then
    cp "$config_path" "${config_path}.bak.$(date +%s)"
  fi

  if rewrite_json "$config_path" "$jq_filter" "$@"; then
    set_outcome "$name" "wired → $config_path"
  else
    set_outcome "$name" "refused: jq could not update $config_path"
  fi
}

# Claude Desktop is a DIFFERENT mechanism than every other client here:
# claude_desktop_config.json never reads a url/type:"http" entry (confirmed:
# it does not even try to connect), and Desktop's "Add custom connector" UI
# verifies TLS through Chromium/Node — which does NOT reliably consult the
# macOS keychain — so even a keychain-trusted local CA can leave the UI path
# rejecting the daemon's certificate. The reliable, zero-UI-steps path is a
# stdio→HTTPS bridge: an `mcp-remote` entry in the config file, with
# NODE_EXTRA_CA_CERTS pointing at the daemon's CA so the bridge verifies TLS
# strictly (never NODE_TLS_REJECT_UNAUTHORIZED=0 — that disables verification
# entirely). The bridge is a plain HTTPS client of the daemon: it never opens
# the store itself, so there is no flock conflict.
wire_claude_desktop() {
  if should_skip "claude-desktop"; then
    set_outcome claude-desktop "skipped ($(skip_flag))"
    return 0
  fi

  local config_dir
  config_dir="$(dirname "$DESKTOP_CONFIG")"
  if [ ! -d "$config_dir" ]; then
    set_outcome claude-desktop "skipped (not detected: no $config_dir)"
    return 0
  fi

  local ca_cert="$TLS_DIR/ca-cert.pem"
  local url="https://127.0.0.1:$PORT/mcp"

  # Always run the audited bridge version through npx. A globally installed
  # `mcp-remote` has unknown version and transport defaults, so it is ignored.
  # Absolute paths on purpose: Desktop launched from Finder/Dock inherits
  # launchd's minimal PATH (/usr/bin:/bin:/usr/sbin:/sbin), which contains
  # neither Homebrew nor nvm — a bare "npx" there fails with ENOENT. The
  # entry's env also carries an explicit PATH because npx is a
  # `#!/usr/bin/env node` script.
  local bridge_cmd="" node_bin=""
  local -a bridge_args=("-y" "mcp-remote@0.1.38" "$url" "--transport" "http-only")
  if command -v npx >/dev/null 2>&1; then
    bridge_cmd="$(command -v npx)"
  fi
  node_bin="$(command -v node 2>/dev/null || true)"

  if [ -z "$bridge_cmd" ] || [ -z "$node_bin" ]; then
    echo ""
    echo -e "${YELLOW}⚠️  Claude Desktop needs a stdio→HTTPS bridge (mcp-remote), which needs Node.js —${NC}"
    echo -e "${YELLOW}   'npx'/'node' not found on PATH. Two ways to finish:${NC}"
    echo -e "${YELLOW}   a) install Node.js (e.g. \`brew install node\`) and re-run: $0 --wire-only${NC}"
    echo -e "${YELLOW}   b) or use Desktop's UI: Settings → Connectors → Add custom connector, paste:${NC}"
    echo "        $url"
    echo -e "${YELLOW}      (no API key needed — but this path requires the CA-trust step above to have${NC}"
    echo -e "${YELLOW}      succeeded, and Desktop's own TLS stack may still refuse a local CA).${NC}"
    set_outcome claude-desktop "skipped (no npx/node on PATH for the mcp-remote bridge)"
    return 0
  fi

  local node_version node_major node_minor node_patch
  if ! node_version="$("$node_bin" --version 2>&1)"; then
    echo -e "${YELLOW}⚠️  Could not establish the Node.js version — leaving Claude Desktop untouched.${NC}"
    echo -e "${YELLOW}   mcp-remote@0.1.38 currently requires Node.js >=20.18.1.${NC}"
    set_outcome claude-desktop "skipped (Node.js version unknown)"
    return 0
  fi
  if [[ ! "$node_version" =~ ^v?([0-9]+)\.([0-9]+)\.([0-9]+) ]]; then
    echo -e "${YELLOW}⚠️  Could not establish the Node.js version — leaving Claude Desktop untouched.${NC}"
    echo -e "${YELLOW}   mcp-remote@0.1.38 currently requires Node.js >=20.18.1.${NC}"
    set_outcome claude-desktop "skipped (Node.js version unknown)"
    return 0
  fi
  node_major=$((10#${BASH_REMATCH[1]}))
  node_minor=$((10#${BASH_REMATCH[2]}))
  node_patch=$((10#${BASH_REMATCH[3]}))
  if (( node_major < 20 \
    || (node_major == 20 && node_minor < 18) \
    || (node_major == 20 && node_minor == 18 && node_patch < 1) )); then
    echo -e "${YELLOW}⚠️  Node.js $node_version is too old for mcp-remote@0.1.38 (minimum 20.18.1).${NC}"
    echo -e "${YELLOW}   Upgrade Node.js and re-run $0 --wire-only; Claude Desktop was left untouched.${NC}"
    set_outcome claude-desktop "skipped (Node.js $node_version is older than 20.18.1)"
    return 0
  fi

  if [ "${NODE_TLS_REJECT_UNAUTHORIZED:-}" = "0" ]; then
    echo -e "${RED}❌ Refusing to wire Claude Desktop while NODE_TLS_REJECT_UNAUTHORIZED=0 disables TLS verification.${NC}"
    echo -e "${YELLOW}   Unset it and re-run $0 --wire-only; NODE_EXTRA_CA_CERTS is the supported trust path.${NC}"
    set_outcome claude-desktop "refused: NODE_TLS_REJECT_UNAUTHORIZED=0 disables TLS verification"
    return 0
  fi

  # VERIFY the exact TLS path the bridge will use BEFORE writing any config:
  # Node does not consult the macOS keychain, so the keychain-trust step
  # above proves nothing for the bridge — NODE_EXTRA_CA_CERTS is what makes
  # Node accept this CA, and this probe exercises precisely that.
  if [ -f "$ca_cert" ]; then
    if run_with_timeout 10 env NODE_EXTRA_CA_CERTS="$ca_cert" "$node_bin" -e '
        require("https").get(process.argv[1], (r) => process.exit(r.statusCode === 200 ? 0 : 1))
          .on("error", () => process.exit(1));
        setTimeout(() => process.exit(1), 8000);
      ' "https://127.0.0.1:$PORT/health" >/dev/null 2>&1; then
      echo -e "${GREEN}✅ Node accepts the daemon's certificate via NODE_EXTRA_CA_CERTS — the Desktop bridge will verify TLS strictly.${NC}"
    else
      echo -e "${YELLOW}⚠️  Node could not fetch https://127.0.0.1:$PORT/health with NODE_EXTRA_CA_CERTS=$ca_cert.${NC}"
      echo -e "${YELLOW}   Writing the Claude Desktop entry anyway — if Desktop shows velesdb-memory as${NC}"
      echo -e "${YELLOW}   disconnected, check $HOME/Library/Logs/velesdb-memory/daemon.err.log and re-run with --wire-only.${NC}"
    fi
  else
    echo -e "${YELLOW}⚠️  No CA certificate at $ca_cert yet — the Desktop bridge entry is written but can only${NC}"
    echo -e "${YELLOW}   be verified once the daemon has started and generated it (re-run with --wire-only).${NC}"
  fi

  require_jq
  local entry
  entry="$(jq -n \
    --arg cmd "$bridge_cmd" \
    --arg ca "$ca_cert" \
    --arg path "$(dirname "$node_bin"):/usr/bin:/bin" \
    --args \
    '{command: $cmd, args: $ARGS.positional, env: {NODE_EXTRA_CA_CERTS: $ca, PATH: $path}}' \
    -- "${bridge_args[@]}")"

  wire_json_client "claude-desktop" "$DESKTOP_CONFIG" \
    '.mcpServers["velesdb-memory"] = $entry' 1 \
    --argjson entry "$entry"
  echo -e "${YELLOW}   Restart Claude Desktop fully (menu bar → Quit, not just closing the window) — then${NC}"
  echo -e "${YELLOW}   velesdb-memory appears in Settings → Developer as \"running\".${NC}"
}

wire_windsurf() {
  wire_json_client "windsurf" "$WINDSURF_CONFIG" \
    '.mcpServers["velesdb-memory"] = {"serverUrl":"https://127.0.0.1:'"$PORT"'/mcp"}' \
    0
}

# Devin CLI reads its MCP servers from mcp_config.json since v3000.3 (its
# "MCP Configuration" docs), and moves the `mcpServers` it finds in config.json
# there at startup: the entry goes to mcp_config.json, and an entry of ours
# left in config.json is removed, or Devin would move the stale copy back.
wire_devin() {
  wire_json_client "devin" "$DEVIN_CONFIG" \
    '.mcpServers["velesdb-memory"] = {"url":"https://127.0.0.1:'"$PORT"'/mcp","transport":"http"}' \
    1
  should_skip devin || drop_stale_devin_entry
}

# Removes the velesdb-memory entry from Devin's config.json, once mcp_config.json
# holds ours; the rest of config.json (its version, hooks, other servers) is kept.
drop_stale_devin_entry() {
  local entry='.mcpServers["velesdb-memory"]'
  [ -f "$DEVIN_LEGACY_CONFIG" ] && [ -f "$DEVIN_CONFIG" ] || return 0
  jq -e "$entry" "$DEVIN_CONFIG" >/dev/null 2>&1 || return 0
  if ! jq empty "$DEVIN_LEGACY_CONFIG" >/dev/null 2>&1; then
    set_outcome devin "$(outcome_of devin); a stale velesdb-memory entry may remain in $DEVIN_LEGACY_CONFIG — it is not valid JSON; remove it by hand if it is there"
    return 0
  fi
  jq -e "$entry" "$DEVIN_LEGACY_CONFIG" >/dev/null 2>&1 || return 0
  if [ -L "$DEVIN_LEGACY_CONFIG" ]; then
    set_outcome devin "$(outcome_of devin); stale entry left in $DEVIN_LEGACY_CONFIG — it is a symlink, refusing to touch it"
    return 0
  fi
  cp "$DEVIN_LEGACY_CONFIG" "${DEVIN_LEGACY_CONFIG}.bak.$(date +%s)"
  if rewrite_json "$DEVIN_LEGACY_CONFIG" "del($entry)"; then
    set_outcome devin "$(outcome_of devin); its stale entry removed from $DEVIN_LEGACY_CONFIG"
  else
    set_outcome devin "$(outcome_of devin); stale entry left in $DEVIN_LEGACY_CONFIG — jq could not rewrite it"
  fi
}

# ---- 7. Uninstall -----------------------------------------------------
do_uninstall() {
  echo -e "${YELLOW}🗑  Uninstalling the velesdb-memory daemon and client wiring...${NC}"
  local uid
  uid="$(id -u)"
  launchctl bootout "gui/$uid/$PLIST_LABEL" >/dev/null 2>&1 || true
  rm -f "$PLIST_PATH"
  if command -v systemctl >/dev/null 2>&1; then
    resolve_systemd_unit_path
  fi
  if [ -n "$SYSTEMD_UNIT_PATH" ] && [ -f "$SYSTEMD_UNIT_PATH" ]; then
    systemctl --user disable --now "$SYSTEMD_UNIT" >/dev/null 2>&1 || true
    rm -f "$SYSTEMD_UNIT_PATH"
    systemctl --user daemon-reload >/dev/null 2>&1 || true
  fi

  if command -v claude >/dev/null 2>&1; then
    claude mcp remove velesdb-memory -s user >/dev/null 2>&1 || true
  fi
  if command -v codex >/dev/null 2>&1; then
    codex mcp remove velesdb-memory >/dev/null 2>&1 || true
  fi

  if command -v jq >/dev/null 2>&1; then
    for cfg in "$DESKTOP_CONFIG" "$WINDSURF_CONFIG" "$DEVIN_CONFIG" "$DEVIN_LEGACY_CONFIG"; do
      [ -f "$cfg" ] && jq -e '.mcpServers["velesdb-memory"]' "$cfg" >/dev/null 2>&1 || continue
      if [ -L "$cfg" ]; then
        echo -e "${YELLOW}⚠️  $cfg is a symlink — remove its velesdb-memory entry by hand${NC}"
      else
        rewrite_json "$cfg" 'del(.mcpServers["velesdb-memory"])' || true
      fi
    done
  fi

  echo -e "${GREEN}✅ Uninstalled. The store ($STORE by default) and the TLS material/CA ($TLS_DIR by default)${NC}"
  echo -e "${GREEN}   were both left untouched — same policy as the store: nothing local is ever deleted by${NC}"
  echo -e "${GREEN}   an uninstall. This also means the keychain trust you approved earlier stays valid, so a${NC}"
  echo -e "${GREEN}   future reinstall needs no new trust prompt. Remove either by hand if you want them gone.${NC}"
}

# ---- 8. Summary -------------------------------------------------------
print_summary() {
  echo ""
  echo -e "${BLUE}═══════════════════════════════════════════${NC}"
  echo -e "${BLUE}  velesdb-memory daemon — summary${NC}"
  echo -e "${BLUE}═══════════════════════════════════════════${NC}"
  echo "  Embedder:  $EMBEDDER"
  echo "  Port:      $PORT"
  echo "  Store:     $STORE"
  echo "  TLS CA:    $TLS_DIR/ca-cert.pem"
  echo "  TTL:       ${TTL:-permanent (no expiry)}"
  if [ "$DAEMON_SUPPORTED" = "1" ]; then
    if curl -fsS --max-time 1 --cacert "$TLS_DIR/ca-cert.pem" "https://127.0.0.1:$PORT/health" >/dev/null 2>&1; then
      if [ "$DAEMON_ALREADY_RUNNING" = "1" ]; then
        echo -e "  Daemon:    ${GREEN}running${NC} → https://127.0.0.1:$PORT/mcp (already loaded, not restarted)"
      else
        echo -e "  Daemon:    ${GREEN}running${NC} → https://127.0.0.1:$PORT/mcp"
      fi
    else
      echo -e "  Daemon:    ${YELLOW}not confirmed up${NC} — check $(daemon_log_hint)"
    fi
  else
    echo -e "  Daemon:    ${YELLOW}not started (no service manager)${NC}"
  fi
  for client in claude-code codex claude-desktop windsurf devin; do
    echo "  $client: $(outcome_of "$client")"
  done
  echo ""
}

# ---- Main -------------------------------------------------------------
main() {
  if [ "$UNINSTALL" = "1" ]; then
    do_uninstall
    exit 0
  fi

  # --wire-only: (re-)verify CA trust and re-wire every client against an
  # ALREADY-installed daemon — no cargo build, no daemon restart, no
  # interactive prompts. This is both the "my client config broke / Node got
  # installed later, fix the wiring" fast path for users and the testable
  # entry point for this script's client-wiring logic (idempotent by
  # construction: every wiring step backs up and merges, never overwrites).
  if [ "$WIRE_ONLY" = "1" ]; then
    detect_daemon_kind
    if ! curl -fsS --max-time 2 --cacert "$TLS_DIR/ca-cert.pem" "https://127.0.0.1:$PORT/health" >/dev/null 2>&1; then
      echo -e "${YELLOW}⚠️  No daemon answering on https://127.0.0.1:$PORT/health — --wire-only only re-wires${NC}"
      echo -e "${YELLOW}   clients; run the full installer (without --wire-only) if the daemon was never set up.${NC}"
    fi
    trust_local_ca "$TLS_DIR/ca-cert.pem"
    wire_claude_code
    wire_codex
    wire_claude_desktop
    wire_windsurf
    wire_devin
    EMBEDDER="(unchanged — --wire-only)"
    TTL="(unchanged — --wire-only)"
    print_summary
    exit 0
  fi

  preflight
  resolve_embedder
  resolve_ttl
  setup_ollama
  if [ "$FROM_RELEASE" = "1" ]; then
    install_from_release
  else
    build_daemon
  fi
  setup_daemon
  wire_claude_code
  wire_codex
  wire_claude_desktop
  wire_windsurf
  wire_devin
  print_summary
}

# Sourcing the script (its tests do) defines the functions without running.
if [ "${BASH_SOURCE[0]}" = "$0" ]; then
  main
fi
