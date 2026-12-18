"""Claude Desktop's way to the shared daemon: the mcp-remote bridge.

claude_desktop_config.json runs stdio servers only: Desktop never reads a
`url` entry. install-memory-daemon writes Desktop a stdio entry that runs
the pinned mcp-remote through npx, a plain HTTPS client of the daemon, with
NODE_EXTRA_CA_CERTS naming the daemon's CA so the bridge verifies TLS
(never NODE_TLS_REJECT_UNAUTHORIZED=0). The wizard writes the same entry
(resolve, entry: pinned against the installer by a contract test), and
reads an existing bridge whose URL is the daemon's as wired to it (url_of).
"""

from __future__ import annotations

import os
import re
import shutil
import subprocess
from pathlib import Path
from typing import NamedTuple

#: The audited bridge, as both installers pin it.
MCP_REMOTE = "mcp-remote@0.1.38"
#: The oldest Node.js MCP_REMOTE runs on.
MIN_NODE = (20, 18, 1)
#: What a Desktop entry needs to reach the daemon without the bridge.
_BY_HAND = "or add the daemon URL in Desktop: Settings → Connectors → Add custom connector"
NO_NODE = ("Claude Desktop runs stdio servers only, and its bridge to the daemon (mcp-remote) needs Node.js: "
           f"npx and node are not on PATH — install Node.js {'.'.join(map(str, MIN_NODE))}+ and re-run, {_BY_HAND}")


class Bridge(NamedTuple):
    """The program that runs the bridge (npx, by its absolute path: Desktop
    starts it without a shell and with a minimal PATH), its environment, and
    the Node.js check that found it can run."""

    command: str
    env: "dict[str, str]"
    checked: str = ""


def ca_cert() -> Path:
    """The daemon's CA, where install-memory-daemon generates it: in the
    home of the account that runs it (HOME, %USERPROFILE%)."""
    return Path.home() / ".velesdb-memory-tls" / "ca-cert.pem"


def resolve(os_name: str) -> "Bridge | str":
    """The bridge as install-memory-daemon writes it on OS_NAME (npx.cmd and
    node.exe on Windows, and no PATH, as the PowerShell installer), or why
    there is none: no Node.js, one too old for MCP_REMOTE, or TLS
    verification turned off. Runs `node --version`."""
    windows = os_name == "windows"
    npx, node = shutil.which("npx.cmd" if windows else "npx"), shutil.which("node.exe" if windows else "node")
    if npx is None or node is None:
        return NO_NODE
    version = _node_version(node)
    refusal = _node_refusal(version)
    if refusal:
        return refusal
    env = {"NODE_EXTRA_CA_CERTS": str(ca_cert())}
    return Bridge(npx, env if windows else {**env, "PATH": f"{os.path.dirname(node)}:/usr/bin:/bin"},
                  f"`{node} --version` gave {version}")


def _node_version(node: str) -> "str | None":
    """What `NODE --version` says, as vX.Y.Z, or None."""
    try:
        r = subprocess.run([node, "--version"], capture_output=True, text=True, timeout=10, stdin=subprocess.DEVNULL)
    except (OSError, subprocess.SubprocessError):
        return None
    found = re.match(r"v?(\d+)\.(\d+)\.(\d+)", r.stdout.strip()) if r.returncode == 0 else None
    return found.group(0) if found else None


def _node_refusal(version: "str | None") -> "str | None":
    if os.environ.get("NODE_TLS_REJECT_UNAUTHORIZED") == "0":
        return ("NODE_TLS_REJECT_UNAUTHORIZED=0 turns TLS verification off — unset it and re-run "
                "(NODE_EXTRA_CA_CERTS is how the bridge trusts the daemon)")
    minimum = ".".join(map(str, MIN_NODE))
    if version is None:
        return f"the Node.js version could not be established ({MCP_REMOTE} needs {minimum}+), {_BY_HAND}"
    if tuple(map(int, re.findall(r"\d+", version))) < MIN_NODE:
        return f"Node.js {version} is too old for {MCP_REMOTE} ({minimum}+) — upgrade it and re-run, {_BY_HAND}"
    return None


def entry(bridge: Bridge, url: str) -> dict:
    """Desktop's entry for the daemon at URL, through BRIDGE."""
    return {"command": bridge.command, "args": ["-y", MCP_REMOTE, url, "--transport", "http-only"],
            "env": dict(bridge.env)}


def url_of(server: dict) -> "str | None":
    """The URL an mcp-remote bridge entry connects to, or None for any other
    entry: the first URL among the arguments after `mcp-remote[@version]`."""
    args = _strings(server.get("args"))
    start = next((i for i, a in enumerate(args) if a.split("@")[0] == "mcp-remote"), None)
    if start is None:
        return None
    return next((a for a in args[start + 1:] if a.startswith(("https://", "http://"))), None)


def _strings(args: object) -> "list[str]":
    return [a for a in args if isinstance(a, str)] if isinstance(args, list) else []
