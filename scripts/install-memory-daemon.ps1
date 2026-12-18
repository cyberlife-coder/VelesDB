# =============================================================================
# VelesDB Memory Daemon Installer — Windows
# =============================================================================
# PowerShell mirror of scripts/install-memory-daemon.sh (read that script's
# header first — same rationale, same daemon, same client wiring). This file
# only documents where Windows *diverges* from the macOS original:
#
#   - No launchd on Windows, and a Windows *service* needs an admin install.
#     Instead this script registers a per-user **Scheduled Task** (folder
#     `\VelesDB\`, trigger "at logon") — `Register-ScheduledJob` is
#     deprecated, so this uses `Register-ScheduledTask`. A Scheduled Task
#     action carries no environment block, so the daemon's env vars
#     (VELESDB_MEMORY_PATH, etc.) are baked into a tiny generated wrapper
#     `run-daemon.cmd` that `set`s them and then execs the binary — the
#     task's Action just launches that wrapper.
#   - CA trust targets the **CurrentUser\Root** certificate store (no admin
#     needed), via `certutil -addstore -user Root` — chosen over
#     `Import-Certificate` because certutil accepts the daemon's PEM output
#     natively across PowerShell versions, matching the "prefer certutil for
#     compat" guidance this script follows. Idempotency is checked by
#     thumbprint before importing, same spirit as the macOS strict-curl
#     ground-truth check.
#   - Client config paths follow Windows conventions: Claude Desktop
#     `%APPDATA%\Claude\claude_desktop_config.json` (stdio-only, so the
#     installer writes a pinned mcp-remote stdio→HTTPS bridge entry there with
#     NODE_EXTRA_CA_CERTS — same mechanism as macOS; the `npx.cmd` shim is
#     resolved explicitly because Desktop spawns the command without a
#     shell, and a bare/`.ps1` resolution would fail), Windsurf
#     `%USERPROFILE%\.codeium\windsurf\mcp_config.json`, Devin CLI
#     `%APPDATA%\devin\mcp_config.json` (documented at
#     https://docs.devin.ai/cli/extensibility/mcp/configuration — since v3000.3;
#     an entry of ours left in `%APPDATA%\devin\config.json`, which Devin
#     moves there at startup, is removed).
#   - JSON is edited with ConvertFrom-Json/ConvertTo-Json (no jq dependency
#     on Windows), with the same timestamped-backup-before-write policy.
#
# Everything else — flags, defaults, the "never delete local state" uninstall
# policy, the HTTPS-by-default daemon, the five wired clients — is the same
# product as scripts/install-memory-daemon.sh; read that file for the "why".
#
# Usage:
#   pwsh -File scripts/install-memory-daemon.ps1 [flags]
#   pwsh -File scripts/install-memory-daemon.ps1 -Uninstall
#
# Flags:
#   -Embedder <hash|ollama>   Embedding backend (default: prompted, or 'hash' in non-interactive)
#   -Port <port>              HTTP port (default: 18090)
#   -Store <path>             Store directory (default: $env:USERPROFILE\.velesdb-memory)
#   -TlsDir <path>            TLS material (CA + leaf cert) directory (default: $env:USERPROFILE\.velesdb-memory-tls)
#   -OllamaUrl <url>          Ollama endpoint (default: http://localhost:11434)
#   -ExtractorModel <model>   Ollama chat model powering `remember_extracted` (fact extraction
#                             + auto-built fact<->topic graph). Unset by default: the tool then
#                             reports extraction as unconfigured. The daemon is always BUILT with
#                             the backend, so enabling it later is a config edit, not a rebuild.
#   -OllamaModel <model>      Ollama embedding model (default: all-minilm)
#   -Ttl <seconds>            Default TTL for new facts (default: prompted, empty = permanent)
#   -Yes                      Assume yes to interactive prompts (e.g. `ollama pull`)
#   -SkipClient <name>        Skip wiring a client (repeatable): claude-code|codex|claude-desktop|windsurf|devin
#   -NoWire                   Wire no client at all (the install wizard wires them itself)
#   -SkipCaTrust              Skip trusting the local CA in the CurrentUser\Root store
#   -WireOnly                 Skip build/daemon setup: only (re-)verify CA trust and re-wire the
#                             clients against an already-installed daemon (no prompts, fast)
#   -ForceRestart             Re-register/restart the scheduled task even if already running
#   -FromRelease              Install the prebuilt daemon binary from a GitHub Release archive
#                             instead of building with cargo (see -FromReleaseTag). PowerShell
#                             parameter binding has no "flag with optional inline value" shape
#                             (unlike the shell script's `--from-release[=TAG]`), so the tag is a
#                             separate parameter here.
#   -FromReleaseTag <tag>     Pin the release tag to install from (default: latest
#                             velesdb-memory-v* release). Implies -FromRelease.
#   -SkipChecksum             Install a -FromRelease archive even if its .sha256 can't be
#                             fetched/verified (default: this is a hard error — the checksum
#                             only proves transfer integrity, not authenticity, but skipping it
#                             silently is worse). No effect without -FromRelease.
#   -Uninstall                Remove the scheduled task and all client wiring (store and TLS
#                             material/CA trust are NEVER touched — same "never delete local
#                             state" policy as the store)
#   -Help                     Show this help
# =============================================================================
#Requires -Version 7.0

[CmdletBinding()]
param(
    [ValidateSet('', 'hash', 'ollama')]
    [string]$Embedder = '',

    [int]$Port = 18090,

    [string]$Store = "$env:USERPROFILE\.velesdb-memory",

    # Sibling of the default store, matching velesdb_memory::tls::default_tls_dir —
    # deliberately NOT nested inside Store (independent lifecycles: wiping the store
    # to reset memory shouldn't also invalidate a CA Windows has been told to trust).
    [string]$TlsDir = "$env:USERPROFILE\.velesdb-memory-tls",

    [string]$OllamaUrl = 'http://localhost:11434',

    [string]$OllamaModel = 'all-minilm',
    # Empty means "no extraction backend". Deliberately NOT defaulted to a
    # model: setting VELESDB_MEMORY_EXTRACTOR without
    # VELESDB_MEMORY_EXTRACTOR_MODEL makes the daemon refuse to start, so a
    # default would break every install whose machine lacks that model.
    [string]$ExtractorModel = '',

    [string]$Ttl = '',

    [switch]$Yes,

    [string[]]$SkipClient = @(),

    [switch]$NoWire,

    [switch]$SkipCaTrust,

    [switch]$WireOnly,

    [switch]$ForceRestart,

    [switch]$FromRelease,

    [string]$FromReleaseTag = '',

    [switch]$SkipChecksum,

    [switch]$Uninstall,

    [switch]$Help
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# Captured HERE, at true script scope, not inside `function Main` further
# down: `$PSBoundParameters` is per-function-scope in PowerShell, so reading
# it from inside a nested function (even one invoked directly from the
# script's own top level, like Main) sees THAT function's own bound
# parameters — Main takes none, so `$PSBoundParameters.ContainsKey('Ttl')`
# there is unconditionally $false, no matter what the caller passed on the
# command line. This bit an earlier version of this script: `-Ttl 3600`
# would still get silently re-prompted-and-overwritten by Resolve-Ttl in an
# interactive session, because the "was -Ttl explicitly passed" check was
# reading the wrong scope's (always-empty) bound-parameters set.
$script:ScriptBoundParameters = $PSBoundParameters

# -FromReleaseTag implies -FromRelease (mirrors the shell script's `--from-release[=TAG]`
# accepting an inline tag without a separate boolean flag).
if ($FromReleaseTag -ne '') { $FromRelease = $true }

# ---- Fixed locations -------------------------------------------------------
$RepoOwner = 'cyberlife-coder'
$RepoName = 'VelesDB'
$RepoSlug = "$RepoOwner/$RepoName"

$TaskFolder = '\VelesDB\'
$TaskName = 'MemoryDaemon'
$ConfigRoot = "$env:LOCALAPPDATA\velesdb-memory"
$LogsDir = "$ConfigRoot\logs"
$WrapperPath = "$ConfigRoot\run-daemon.cmd"
$BinDir = "$env:USERPROFILE\.cargo\bin"
$BinPath = "$BinDir\velesdb-memory.exe"
$DesktopConfig = "$env:APPDATA\Claude\claude_desktop_config.json"
$WindsurfConfig = "$env:USERPROFILE\.codeium\windsurf\mcp_config.json"
# Documented at https://docs.devin.ai/cli/extensibility/mcp/configuration
# ("%APPDATA%\devin\mcp_config.json" on Windows, since v3000.3); Devin moves
# the mcpServers it finds in config.json, where they lived before, there.
$DevinConfig = "$env:APPDATA\devin\mcp_config.json"
$DevinLegacyConfig = "$env:APPDATA\devin\config.json"
# One outcome record per client (wired -> ..., refused: ..., skipped (...),
# not wired (...), with a stale entry left or removed appended), written when
# its wiring ends and printed by Show-Summary: the log line and the summary
# line are the same record, so a refused client is never summed up as wired.
$script:ClientOutcomes = @{}

function Write-Info { param([string]$Message) Write-Host $Message -ForegroundColor Blue }
function Write-Success { param([string]$Message) Write-Host $Message -ForegroundColor Green }
function Write-Warn { param([string]$Message) Write-Host $Message -ForegroundColor Yellow }
function Write-ErrorMsg { param([string]$Message) Write-Host $Message -ForegroundColor Red }

function Set-ClientOutcome {
    param([string]$Client, [string]$Outcome)
    $script:ClientOutcomes[$Client] = $Outcome
    $line = "-> $Client`: $Outcome"
    if ($Outcome -like '*stale entry left*' -or $Outcome -like '*entry may remain*' -or $Outcome -like 'skipped*') {
        Write-Warn $line
    } elseif ($Outcome -like 'wired*') {
        Write-Success $line
    } else {
        Write-ErrorMsg $line
    }
}

# A client that recorded no outcome was not wired.
function Get-ClientOutcome {
    param([string]$Client)
    if ($script:ClientOutcomes.ContainsKey($Client)) { return $script:ClientOutcomes[$Client] }
    return 'not wired (no outcome recorded)'
}

function Show-Usage {
    # Reprint the flag block from this file's own header — keeps `-Help`
    # honest (it can never drift from the comment a reader actually sees).
    $lines = Get-Content -Path $PSCommandPath -TotalCount 75
    ($lines | Select-Object -Skip 1) | ForEach-Object {
        if ($_ -match '^# ?(.*)$') { Write-Host $Matches[1] } else { Write-Host '' }
    }
}

if ($Help) { Show-Usage; exit 0 }

# -NoWire leaves every client alone; -Uninstall removes their wiring and
# -WireOnly does nothing but wire them: together they contradict each other.
foreach ($contradiction in @(
        @{ Set = $Uninstall; Flag = '-Uninstall'; Does = 'removes the client wiring' },
        @{ Set = $WireOnly; Flag = '-WireOnly'; Does = 'only wires the clients' })) {
    if ($NoWire -and $contradiction.Set) {
        Write-ErrorMsg "-NoWire contradicts $($contradiction.Flag): $($contradiction.Flag) $($contradiction.Does), which -NoWire leaves alone — pass one of them"
        exit 1
    }
}

function Test-Interactive {
    # Mirrors the shell script's `[ -t 0 ]`: only prompt when there's a real
    # console attached, not under CI / a redirected pipe.
    -not [System.Console]::IsInputRedirected
}

# Built inline (not via a helper function) deliberately: a function returning
# an empty collection gets unrolled to $null by PowerShell's pipeline output
# semantics (a real footgun here — -SkipClient is usually empty), so this
# constructs the HashSet directly into the script-scope variable instead.
$script:SkipSet = [System.Collections.Generic.HashSet[string]]::new([string[]]$SkipClient)

function Test-ShouldSkip {
    param([string]$Name)
    $NoWire -or $script:SkipSet.Contains($Name)
}

# The flag that made Test-ShouldSkip skip a client, for its messages.
$script:SkipFlag = if ($NoWire) { '-NoWire' } else { '-SkipClient' }

# ---- 1. Preflight -----------------------------------------------------------
function Invoke-Preflight {
    if (-not $FromRelease -and -not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        Write-ErrorMsg "'cargo' not found — install Rust via https://rustup.rs then relaunch this script (or use -FromRelease to install a prebuilt binary instead)."
        exit 1
    }

    # Only a source build needs the checkout: -FromRelease installs the
    # prebuilt archive, which is how the packaged install wizard runs this.
    if (-not $FromRelease) {
        try {
            $script:RepoRoot = (git rev-parse --show-toplevel 2>$null)
            if (-not $script:RepoRoot) { throw 'not a git checkout' }
        } catch {
            Write-ErrorMsg 'Not inside a git checkout of VelesDB — run this script from within the repo (or use -FromRelease).'
            exit 1
        }
    }

    $listener = Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($listener) {
        $proc = Get-Process -Id $listener.OwningProcess -ErrorAction SilentlyContinue
        $procPath = if ($proc) { $proc.Path } else { $null }
        if ($procPath -ne $BinPath) {
            $procName = if ($proc) { $proc.ProcessName } else { 'unknown' }
            Write-ErrorMsg "Port $Port is already in use by another process ($procName, pid $($listener.OwningProcess))."
            Write-ErrorMsg "Re-run with -Port <other-port>, or stop that process first."
            exit 1
        }
    }
}

# ---- 2. Embedder resolution --------------------------------------------------
function Resolve-Embedder {
    if ($script:Embedder -ne '') { return }

    if (Test-Interactive) {
        Write-Host ''
        Write-Info 'Which embedder should velesdb-memory use?'
        Write-Host '  1) hash    (offline, deterministic — default)'
        Write-Host '  2) ollama  (semantic recall — needs a local Ollama)'
        $choice = Read-Host 'Choice [1]'
        switch ($choice) {
            '2' { $script:Embedder = 'ollama' }
            { $_ -in @('', '1') } { $script:Embedder = 'hash' }
            default {
                Write-ErrorMsg "Invalid choice: $choice"
                exit 1
            }
        }
    } else {
        $script:Embedder = 'hash'
        Write-Warn "[velesdb-memory] Using the default 'hash' embedder: deterministic and fully offline, but NOT semantic — recall matches surface form, not meaning. Re-run with -Embedder ollama for real semantic recall."
    }
}

# ---- 2b. TTL resolution -------------------------------------------------------
# $script:TtlExplicitlySet is set once in Main (from $script:ScriptBoundParameters,
# captured at true script scope — see its own comment for why not
# $PSBoundParameters here) and read below.
function Resolve-Ttl {
    if (-not $script:TtlExplicitlySet -and (Test-Interactive)) {
        Write-Host ''
        $script:Ttl = Read-Host 'Default TTL in seconds for new facts (empty = permanent)'
    }

    if ($script:Ttl -ne '' -and $script:Ttl -notmatch '^[0-9]+$') {
        Write-ErrorMsg "-Ttl must be a non-negative integer (seconds), got '$script:Ttl'"
        exit 1
    }
}

# ---- 3. Ollama setup (only when Embedder = ollama) ---------------------------
function Get-NormalizedModelTag {
    param([string]$Model)
    if ($Model -match ':') { $Model } else { "$Model`:latest" }
}

function Initialize-Ollama {
    if ($script:Embedder -ne 'ollama') { return }

    if (-not (Get-Command ollama -ErrorAction SilentlyContinue)) {
        Write-ErrorMsg "'ollama' not found. See https://ollama.com/download for Windows install instructions."
        exit 1
    }

    try {
        $tags = Invoke-RestMethod -Uri "$OllamaUrl/api/tags" -TimeoutSec 2 -ErrorAction Stop
    } catch {
        Write-ErrorMsg "Ollama does not respond on $OllamaUrl — launch the Ollama app or run ``ollama serve``."
        exit 1
    }

    $wanted = Get-NormalizedModelTag -Model $OllamaModel
    $have = @($tags.models | Where-Object { $_.name -eq $wanted }).Count

    if ($have -eq 0) {
        if ($Yes) {
            Write-Warn "Pulling Ollama model '$OllamaModel'..."
            ollama pull $OllamaModel
        } elseif (Test-Interactive) {
            $reply = Read-Host "Model '$OllamaModel' not found locally. Pull it now? [y/N]"
            if ($reply -match '^(y|yes)$') {
                ollama pull $OllamaModel
            } else {
                Write-ErrorMsg "Run this first: ollama pull $OllamaModel"
                exit 1
            }
        } else {
            Write-ErrorMsg "Model '$OllamaModel' not found locally. Run: ollama pull $OllamaModel"
            exit 1
        }
    }
}

# ---- 4. Build (cargo) or install a prebuilt release archive -----------------
function Build-Daemon {
    Write-Warn 'Building velesdb-memory (--features embedder-http,http,extractor-http)...'
    # Always both features regardless of the runtime embedder choice above:
    # the hash/ollama switch stays a pure VELESDB_MEMORY_EMBEDDER runtime
    # choice, so flipping it later is a restart, never a rebuild.
    cargo install --path "$script:RepoRoot/crates/velesdb-memory" --bin velesdb-memory `
        --features embedder-http,http,extractor-http --force
    if ($LASTEXITCODE -ne 0) {
        Write-ErrorMsg 'cargo install failed.'
        exit 1
    }
}

function Resolve-LatestReleaseTag {
    # GitHub returns releases newest-first; velesdb-memory ships its own
    # velesdb-memory-vX.Y.Z tags (decoupled from the workspace vX.Y.Z line —
    # see release-memory.yml), created with --latest=false so they never
    # become the repo's overall "Latest release". A plain /releases/latest
    # call would therefore miss them entirely — list and filter instead.
    # HARDENING (same limitation as the shell installer's equivalent lookup):
    # only the first page (100 releases) is scanned; if velesdb-memory ever
    # accumulates more than 100 releases without pruning, pass -FromReleaseTag
    # explicitly instead of relying on this default.
    try {
        $releases = Invoke-RestMethod -Uri "https://api.github.com/repos/$RepoSlug/releases?per_page=100" -TimeoutSec 10
    } catch {
        Write-ErrorMsg "Could not list releases for $RepoSlug`: $($_.Exception.Message)"
        exit 1
    }
    $tag = $releases |
        Where-Object { $_.tag_name -match '^velesdb-memory-v[0-9]+\.[0-9]+\.[0-9]+$' -and -not $_.prerelease } |
        Select-Object -First 1 -ExpandProperty tag_name
    if (-not $tag) {
        Write-ErrorMsg "No published velesdb-memory-vX.Y.Z release found on $RepoSlug — this path needs a release that carries the daemon archive (see the README's -FromRelease note)."
        exit 1
    }
    $tag
}

function Install-FromRelease {
    $tag = if ($FromReleaseTag -ne '') {
        # HARDENING: the explicit tag goes straight into the download URL —
        # strict charset only (no path separators, no '..').
        if ($FromReleaseTag -notmatch '^[A-Za-z0-9._-]+$' -or $FromReleaseTag.Contains('..')) {
            Write-Error "invalid -FromReleaseTag '$FromReleaseTag' (allowed: A-Za-z0-9._-, no '..')"
            exit 1
        }
        $FromReleaseTag
    } else { Resolve-LatestReleaseTag }
    $target = 'x86_64-pc-windows-msvc'
    $asset = "velesdb-memory-daemon-$target.zip"
    $baseUrl = "https://github.com/$RepoSlug/releases/download/$tag"

    Write-Warn "Installing velesdb-memory from release $tag ($asset)..."

    $tempDir = Join-Path $env:TEMP "velesdb-memory-daemon-$tag"
    New-Item -ItemType Directory -Force -Path $tempDir | Out-Null
    $archivePath = Join-Path $tempDir $asset
    $checksumPath = "$archivePath.sha256"

    try {
        Invoke-WebRequest -Uri "$baseUrl/$asset" -OutFile $archivePath -ErrorAction Stop
    } catch {
        Write-ErrorMsg "Failed to download $baseUrl/$asset — this tag may predate the daemon archive (added in the release-memory.yml workflow after 0.11.0). $($_.Exception.Message)"
        Remove-Item -Path $tempDir -Recurse -Force -ErrorAction SilentlyContinue
        exit 1
    }

    # Blocking by default: a checksum that can't be fetched/verified is
    # treated the same as a mismatch (installing an unverified binary
    # silently is worse than a loud failure). -SkipChecksum is the explicit
    # opt-out. Note this only proves TRANSFER integrity (the bytes weren't
    # corrupted/truncated in flight) — it is not a cryptographic signature,
    # so it does not by itself prove the archive is authentic; the README's
    # "Installing the daemon without a Rust toolchain" section says so too.
    if ($SkipChecksum) {
        Write-Warn "Skipping checksum verification (-SkipChecksum) — the downloaded archive's integrity will not be checked."
    } else {
        try {
            Invoke-WebRequest -Uri "$baseUrl/$asset.sha256" -OutFile $checksumPath -ErrorAction Stop
        } catch {
            Write-ErrorMsg "Could not fetch the checksum for $asset ($baseUrl/$asset.sha256) — aborting rather than installing an unverified binary. Pass -SkipChecksum to install anyway (not recommended)."
            Remove-Item -Path $tempDir -Recurse -Force -ErrorAction SilentlyContinue
            exit 1
        }
        $expected = (Get-Content $checksumPath -Raw).Split(' ')[0].Trim().ToLowerInvariant()
        $actual = (Get-FileHash -Path $archivePath -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($expected -ne $actual) {
            Write-ErrorMsg "Checksum mismatch for $asset — expected $expected, got $actual. Aborting (the archive may be corrupt or tampered)."
            Remove-Item -Path $tempDir -Recurse -Force -ErrorAction SilentlyContinue
            exit 1
        }
        Write-Success 'Checksum verified (transfer integrity — not a signature of authenticity).'
    }

    $extractDir = Join-Path $tempDir 'extracted'
    Expand-Archive -Path $archivePath -DestinationPath $extractDir -Force

    $exe = Get-ChildItem -Path $extractDir -Filter 'velesdb-memory.exe' -Recurse | Select-Object -First 1
    if (-not $exe) {
        Write-ErrorMsg "velesdb-memory.exe not found inside $asset — unexpected archive layout."
        Remove-Item -Path $tempDir -Recurse -Force -ErrorAction SilentlyContinue
        exit 1
    }

    New-Item -ItemType Directory -Force -Path $BinDir | Out-Null
    Copy-Item -Path $exe.FullName -Destination $BinPath -Force
    Remove-Item -Path $tempDir -Recurse -Force -ErrorAction SilentlyContinue

    Write-Success "Installed $BinPath from $tag$(if ($SkipChecksum) { ' (unverified — -SkipChecksum)' })."
}

# ---- 5. Scheduled Task daemon -------------------------------------------------
function New-DaemonWrapper {
    New-Item -ItemType Directory -Force -Path $ConfigRoot | Out-Null
    New-Item -ItemType Directory -Force -Path $LogsDir | Out-Null

    # Empty TTL means "permanent" (VELESDB_MEMORY_DEFAULT_TTL unset) — matches
    # the server's own default, so the line is omitted entirely rather than
    # set to an empty value. Quoted (`set "VAR=value"`, not bare `set VAR=value`)
    # so a value containing `&`, `|`, `<`, `>`, `^`, or trailing spaces — a
    # store/TLS path or Ollama URL isn't guaranteed to avoid all of those —
    # doesn't get parsed as a batch operator instead of literal text.
    $ttlLine = if ($script:Ttl -ne '') { "set `"VELESDB_MEMORY_DEFAULT_TTL=$script:Ttl`"" } else { '' }
    # Both variables or neither: VELESDB_MEMORY_EXTRACTOR alone is a startup
    # failure (see $ExtractorModel's declaration).
    $extractorLines = if ($ExtractorModel -ne '') {
        "set `"VELESDB_MEMORY_EXTRACTOR=ollama`"`r`nset `"VELESDB_MEMORY_EXTRACTOR_MODEL=$ExtractorModel`""
    } else { '' }

    # A Scheduled Task action carries no environment block of its own, so this
    # wrapper is how the daemon's env vars actually reach the process — the
    # task just launches this .cmd. Output is redirected here too, since
    # Register-ScheduledTask has no stdout/stderr-path equivalent to launchd's
    # StandardOutPath/StandardErrorPath.
    $content = @"
@echo off
chcp 65001 >nul
set "VELESDB_MEMORY_PATH=$script:Store"
set "VELESDB_MEMORY_TLS_DIR=$script:TlsDir"
set "VELESDB_MEMORY_EMBEDDER=$script:Embedder"
set "VELESDB_MEMORY_OLLAMA_URL=$OllamaUrl"
set "VELESDB_MEMORY_OLLAMA_MODEL=$OllamaModel"
$extractorLines
$ttlLine
"$BinPath" --http --http-port $Port >> "$LogsDir\daemon.out.log" 2>> "$LogsDir\daemon.err.log"
"@

    # cmd.exe decodes a batch file using its active code page, which by
    # default is NOT UTF-8 — a non-ASCII $env:USERPROFILE (an accented
    # Windows username, e.g. a French "Céline") would otherwise get
    # corrupted when this file's UTF-8 bytes are misread, breaking every
    # `set` line that embeds $Store/$TlsDir/$BinPath. `chcp 65001` (above,
    # first line after @echo off — that ordering matters) switches cmd.exe's
    # active code page to UTF-8 for the rest of THIS script's execution
    # before any non-ASCII line is parsed. That only works paired with an
    # actual UTF-8-encoded file — hence -Encoding utf8NoBOM below (no BOM:
    # a BOM before `@echo off` is a known way to corrupt a batch file's
    # first line on some cmd.exe versions). cmd.exe also expects CRLF line
    # endings, so normalize explicitly rather than relying on how this
    # script's own here-string literal happens to be checked out.
    $content = ($content -replace "`r`n", "`n") -replace "`n", "`r`n"
    Set-Content -Path $WrapperPath -Value $content -Encoding utf8NoBOM -NoNewline
}

function Wait-DaemonHealth {
    param([string]$CaCertPath)
    Write-Warn 'Waiting for the daemon to answer /health...'
    $curl = Get-Command curl.exe -ErrorAction SilentlyContinue
    if (-not $curl) {
        Write-Warn 'curl.exe not found (expected on Windows 10 1803+/11) — skipping the active health check. Verify manually once the daemon starts.'
        return
    }
    for ($waited = 0; $waited -lt 5; $waited++) {
        & $curl.Source -fsS --max-time 1 --cacert $CaCertPath "https://127.0.0.1:$Port/health" *> $null
        if ($LASTEXITCODE -eq 0) { return }
        Start-Sleep -Seconds 1
    }
    Write-Warn "No response from /health within 5s — check $LogsDir\daemon.err.log"
}

function Set-Daemon {
    $script:DaemonAlreadyRunning = $false
    $caCert = "$script:TlsDir\ca-cert.pem"

    $existingTask = Get-ScheduledTask -TaskName $TaskName -TaskPath $TaskFolder -ErrorAction SilentlyContinue

    if ($existingTask -and -not $ForceRestart) {
        Write-Success "$TaskFolder$TaskName is already registered — skipping (pass -ForceRestart to reload)."
        $script:DaemonAlreadyRunning = $true
        if ($existingTask.State -ne 'Running') {
            Start-ScheduledTask -TaskName $TaskName -TaskPath $TaskFolder
        }
        # Still (re-)attempt CA trust even when the task itself isn't
        # restarted — a task can be "already registered" from a run that
        # predates the CA existing yet, which would otherwise leave the
        # local CA permanently untrusted.
        Wait-DaemonHealth -CaCertPath $caCert
        Enable-LocalCaTrust -CaCertPath $caCert
        return
    }

    if ($existingTask) {
        Write-Warn "-ForceRestart: unregistering the existing $TaskFolder$TaskName..."
        Unregister-ScheduledTask -TaskName $TaskName -TaskPath $TaskFolder -Confirm:$false -ErrorAction SilentlyContinue
    }

    New-DaemonWrapper

    $action = New-ScheduledTaskAction -Execute $WrapperPath
    $trigger = New-ScheduledTaskTrigger -AtLogOn
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
        -StartWhenAvailable -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1) `
        -ExecutionTimeLimit ([TimeSpan]::Zero)
    # RunLevel Limited: a *user*-level task, deliberately not "Highest" — this
    # installer never needs, and never asks for, admin rights.
    $principal = New-ScheduledTaskPrincipal -UserId "$env:USERDOMAIN\$env:USERNAME" -LogonType Interactive -RunLevel Limited

    Register-ScheduledTask -TaskName $TaskName -TaskPath $TaskFolder -Action $action `
        -Trigger $trigger -Settings $settings -Principal $principal -Force | Out-Null

    Start-ScheduledTask -TaskName $TaskName -TaskPath $TaskFolder

    Wait-DaemonHealth -CaCertPath $caCert
    Enable-LocalCaTrust -CaCertPath $caCert
}

# Run a script block with a hard wall-clock timeout, mirroring the shell
# script's `run_with_timeout` — used below because `certutil -addstore` can
# in principle block on a confirmation dialog, and this script must never
# hang forever waiting on it.
function Invoke-WithTimeout {
    param(
        [int]$Seconds,
        [string]$FilePath,
        [string[]]$ArgumentList
    )
    $proc = Start-Process -FilePath $FilePath -ArgumentList $ArgumentList -NoNewWindow -PassThru
    if (-not $proc.WaitForExit($Seconds * 1000)) {
        try { $proc.Kill() } catch {}
        return $false
    }
    return $proc.ExitCode -eq 0
}

# ---- 5b. Trust the local CA in the CurrentUser\Root store --------------------
function Enable-LocalCaTrust {
    param([string]$CaCertPath)

    if ($SkipCaTrust) {
        Write-Warn 'Skipping CA trust (-SkipCaTrust).'
        return
    }
    if (-not (Test-Path $CaCertPath)) {
        Write-Warn "No CA certificate at $CaCertPath (daemon may not have started — see the /health warning above) — skipping CA trust."
        return
    }

    # Ground-truth idempotency check first, same as the macOS script: if a
    # strict HTTPS request already succeeds against the SYSTEM/user trust
    # store, the CA is already trusted — skip re-running certutil.
    $curl = Get-Command curl.exe -ErrorAction SilentlyContinue
    if ($curl) {
        & $curl.Source -fsS --max-time 2 "https://127.0.0.1:$Port/health" *> $null
        if ($LASTEXITCODE -eq 0) {
            Write-Success 'Local CA already trusted (strict HTTPS request to the daemon succeeded).'
            return
        }
    }

    # Belt-and-braces: also check by thumbprint before importing, so a
    # `certutil` failure that still left the cert present doesn't loop.
    try {
        $cert = [System.Security.Cryptography.X509Certificates.X509Certificate2]::new($CaCertPath)
        $existing = Get-ChildItem Cert:\CurrentUser\Root | Where-Object { $_.Thumbprint -eq $cert.Thumbprint }
        if ($existing) {
            Write-Success 'Local CA already present in Cert:\CurrentUser\Root (by thumbprint) — skipping import.'
            return
        }
    } catch {
        Write-Warn "Could not read $CaCertPath as a certificate to check its thumbprint — attempting import anyway."
    }

    Write-Host ''
    Write-Info "Trusting the local CA in your user certificate store ($CaCertPath)..."
    Write-Warn '   Windows may show a security warning dialog — approve it within 60s. Without this,'
    Write-Warn '   HTTPS clients that verify certificates strictly (browsers, plain curl) will reject'
    Write-Warn '   this daemon''s certificate until you trust it, here or by hand later.'

    # certutil (not Import-Certificate) — accepts the daemon's PEM output
    # directly and natively targets the per-user store with `-user`, no admin
    # rights needed, and behaves consistently across PowerShell versions.
    $ok = Invoke-WithTimeout -Seconds 60 -FilePath 'certutil.exe' -ArgumentList @('-addstore', '-user', 'Root', "`"$CaCertPath`"")
    if ($ok) {
        # VERIFY, don't assume: certutil exiting 0 is not proof a strict TLS
        # client now accepts the daemon's certificate. Ground-truth it the
        # same way the idempotency check above does — curl WITHOUT --cacert,
        # i.e. against the user/system trust store.
        if ($curl) {
            & $curl.Source -fsS --max-time 2 "https://127.0.0.1:$Port/health" *> $null
            if ($LASTEXITCODE -eq 0) {
                Write-Success 'Local CA trusted AND verified: a strict HTTPS request to the daemon now succeeds.'
            } else {
                & $curl.Source -fsS --max-time 2 --cacert $CaCertPath "https://127.0.0.1:$Port/health" *> $null
                if ($LASTEXITCODE -eq 0) {
                    Write-Warn '   certutil reported success, but a strict HTTPS request to the daemon still fails'
                    Write-Warn '   certificate verification. Re-run this by hand and approve any security dialog:'
                    Write-Host "     certutil -addstore -user Root `"$CaCertPath`""
                } else {
                    Write-Warn "   CA imported, but the daemon is not answering /health right now, so the end-to-end"
                    Write-Warn "   verification could not run — check $LogsDir\daemon.err.log"
                }
            }
        } else {
            Write-Success 'Local CA imported into Cert:\CurrentUser\Root (curl.exe not found — could not verify end-to-end).'
        }
    } else {
        Write-Warn '   Could not confirm the CA trust automatically (no response within 60s, or the'
        Write-Warn '   command failed). The daemon is still up and serving HTTPS — this only affects'
        Write-Warn '   clients that verify certificates strictly. Run this yourself to finish:'
        Write-Host "     certutil -addstore -user Root `"$CaCertPath`""
    }
}

# ---- 6. Client wiring ---------------------------------------------------------
function Set-ClaudeCodeClient {
    if (Test-ShouldSkip 'claude-code') {
        Set-ClientOutcome 'claude-code' "skipped ($script:SkipFlag)"
        return
    }
    if (-not (Get-Command claude -ErrorAction SilentlyContinue)) {
        Set-ClientOutcome 'claude-code' "skipped ('claude' CLI not found)"
        return
    }

    # Removal is best-effort: a missing entry is normal, and PowerShell 7.3+
    # can turn a native non-zero status into a terminating exception.
    try {
        & claude mcp remove velesdb-memory -s user *> $null
    } catch {
        # Continue to the idempotent add below.
    }

    $addExit = 1
    try {
        & claude mcp add --transport http --scope user velesdb-memory "https://127.0.0.1:$Port/mcp" *> $null
        $addExit = $LASTEXITCODE
    } catch {
        if ($LASTEXITCODE -ne 0) { $addExit = $LASTEXITCODE }
    }
    if ($addExit -eq 0) {
        Set-ClientOutcome 'claude-code' "wired (user scope) -> https://127.0.0.1:$Port/mcp"
        Write-Warn '   Note: project/local-scope entries (if any) are not touched — check with `claude mcp list`.'
        Write-Warn '   Note: Node-based tools don''t always consult the Windows certificate store for TLS'
        Write-Warn '   trust. If Claude Code reports a certificate error despite the CA trust step above, set:'
        Write-Warn "     `$env:NODE_EXTRA_CA_CERTS = `"$script:TlsDir\ca-cert.pem`""
    } else {
        Set-ClientOutcome 'claude-code' 'failed: `claude mcp add` did not succeed'
    }
}

# Codex 0.113 introduced native Streamable HTTP session recovery. Use that
# transport directly so an expired-session 404 can trigger re-initialization
# instead of being swallowed by a stdio bridge.
function Set-CodexClient {
    if (Test-ShouldSkip 'codex') {
        Set-ClientOutcome 'codex' "skipped ($script:SkipFlag)"
        return
    }
    if (-not (Get-Command codex -ErrorAction SilentlyContinue)) {
        Set-ClientOutcome 'codex' 'not wired (CLI not detected)'
        return
    }

    try {
        $versionOutput = ((& codex --version 2>&1) | Out-String).Trim()
        $versionExit = $LASTEXITCODE
    } catch {
        Set-ClientOutcome 'codex' 'not wired (version check failed)'
        Write-Warn 'Could not read the Codex version — leaving its MCP configuration untouched.'
        return
    }
    if ($versionExit -ne 0) {
        Set-ClientOutcome 'codex' 'not wired (version check failed)'
        Write-Warn 'Could not read the Codex version — leaving its MCP configuration untouched.'
        return
    }
    if ($versionOutput -match '(?im)\bcodex(?:-cli)?\s+v?([0-9]+)\.([0-9]+)\.([0-9]+)') {
        $major = [int]$Matches[1]
        $minor = [int]$Matches[2]
    } elseif ($versionOutput -match '^\s*v?([0-9]+)\.([0-9]+)\.([0-9]+)\s*$') {
        $major = [int]$Matches[1]
        $minor = [int]$Matches[2]
    } else {
        Set-ClientOutcome 'codex' 'not wired (unrecognized version)'
        Write-Warn "Unrecognized Codex version ('$versionOutput') — native HTTP requires Codex 0.113 or newer; skipping safely."
        return
    }

    if ($major -eq 0 -and $minor -lt 113) {
        Set-ClientOutcome 'codex' 'not wired (requires >= 0.113)'
        Write-Warn "Codex $major.$minor is too old for reliable native HTTP session recovery (minimum 0.113) — skipping."
        return
    }

    $url = "https://127.0.0.1:$Port/mcp"
    # `codex mcp add` updates the named entry in place. Deliberately do not
    # remove first: a failed validation/write must not erase a working entry.
    $addExit = 1
    try {
        & codex mcp add velesdb-memory --url $url *> $null
        $addExit = $LASTEXITCODE
    } catch {
        if ($LASTEXITCODE -ne 0) { $addExit = $LASTEXITCODE }
    }
    if ($addExit -eq 0) {
        Set-ClientOutcome 'codex' 'wired (native HTTP)'
        Write-Success "Codex wired through native Streamable HTTP -> $url"
    } else {
        Set-ClientOutcome 'codex' 'not wired (add failed)'
        Write-ErrorMsg 'Failed to wire Codex; no existing velesdb-memory entry was removed first.'
    }
}

# Claude Desktop is a DIFFERENT mechanism than every other client here:
# claude_desktop_config.json never reads a url/type:"http" entry (confirmed on
# macOS, same binary/config format on Windows), and Desktop's "Add custom
# connector" UI verifies TLS through Chromium/Node — which does not reliably
# consult the OS certificate store — so even a trusted local CA can leave the
# UI path rejecting the daemon's certificate. The reliable, zero-UI-steps
# path (same as the shell script) is a stdio→HTTPS bridge: an `mcp-remote`
# entry in the config file, with NODE_EXTRA_CA_CERTS pointing at the daemon's
# CA so the bridge verifies TLS strictly (never NODE_TLS_REJECT_UNAUTHORIZED=0
# — that disables verification entirely). The bridge is a plain HTTPS client
# of the daemon: it never opens the store itself, so no lock conflict.
# The `npx.cmd` shim is resolved explicitly (as an absolute path): Desktop
# spawns the command without a shell, so a bare name or a
# `.ps1` shim would fail to launch.
function Set-ClaudeDesktopClient {
    if (Test-ShouldSkip 'claude-desktop') {
        Set-ClientOutcome 'claude-desktop' "skipped ($script:SkipFlag)"
        return
    }

    $configDir = Split-Path -Path $DesktopConfig -Parent
    if (-not (Test-Path $configDir)) {
        Set-ClientOutcome 'claude-desktop' "skipped (not detected: no $configDir)"
        return
    }

    $caCert = "$script:TlsDir\ca-cert.pem"
    $url = "https://127.0.0.1:$Port/mcp"

    # Always run the audited bridge version through npx. A globally installed
    # mcp-remote has unknown version and transport defaults, so it is ignored.
    $bridgeCmd = $null
    $bridgeArgs = @('-y', 'mcp-remote@0.1.38', $url, '--transport', 'http-only')
    $npx = Get-Command 'npx.cmd' -ErrorAction SilentlyContinue
    $node = Get-Command 'node.exe' -ErrorAction SilentlyContinue
    if ($npx) {
        $bridgeCmd = $npx.Source
    }

    if (-not $bridgeCmd -or -not $node) {
        Write-Host ''
        Write-Warn 'Claude Desktop needs a stdio->HTTPS bridge (mcp-remote), which needs Node.js —'
        Write-Warn "   'npx.cmd'/'node.exe' not found on PATH. Two ways to finish:"
        Write-Warn '   a) install Node.js (https://nodejs.org) and re-run: pwsh -File scripts/install-memory-daemon.ps1 -WireOnly'
        Write-Warn '   b) or use Desktop''s UI: Settings -> Connectors -> Add custom connector, paste:'
        Write-Host "        $url"
        Write-Warn '      (no API key needed — but this path requires the CA-trust step above to have'
        Write-Warn '      succeeded, and Desktop''s own TLS stack may still refuse a local CA).'
        Set-ClientOutcome 'claude-desktop' 'skipped (no npx.cmd/node.exe on PATH for the mcp-remote bridge)'
        return
    }

    try {
        $nodeVersion = ((& $node.Source --version 2>&1) | Out-String).Trim()
        $nodeVersionExit = $LASTEXITCODE
    } catch {
        $nodeVersion = ''
        $nodeVersionExit = 1
    }
    if ($nodeVersionExit -ne 0 -or $nodeVersion -notmatch '^v?([0-9]+)\.([0-9]+)\.([0-9]+)') {
        Write-Warn 'Could not establish the Node.js version — leaving Claude Desktop untouched.'
        Write-Warn '   mcp-remote@0.1.38 currently requires Node.js >=20.18.1.'
        Set-ClientOutcome 'claude-desktop' 'skipped (Node.js version unknown)'
        return
    }
    $nodeMajor = [int]$Matches[1]
    $nodeMinor = [int]$Matches[2]
    $nodePatch = [int]$Matches[3]
    $nodeTooOld = $nodeMajor -lt 20 -or
        ($nodeMajor -eq 20 -and $nodeMinor -lt 18) -or
        ($nodeMajor -eq 20 -and $nodeMinor -eq 18 -and $nodePatch -lt 1)
    if ($nodeTooOld) {
        Write-Warn "Node.js $nodeVersion is too old for mcp-remote@0.1.38 (minimum 20.18.1)."
        Write-Warn '   Upgrade Node.js and re-run with -WireOnly; Claude Desktop was left untouched.'
        Set-ClientOutcome 'claude-desktop' "skipped (Node.js $nodeVersion is older than 20.18.1)"
        return
    }

    if ($env:NODE_TLS_REJECT_UNAUTHORIZED -eq '0') {
        Write-ErrorMsg 'Refusing to wire Claude Desktop while NODE_TLS_REJECT_UNAUTHORIZED=0 disables TLS verification.'
        Write-Warn '   Remove that variable and re-run with -WireOnly; NODE_EXTRA_CA_CERTS is the supported trust path.'
        Set-ClientOutcome 'claude-desktop' 'refused: NODE_TLS_REJECT_UNAUTHORIZED=0 disables TLS verification'
        return
    }

    # VERIFY the exact TLS path the bridge will use BEFORE writing any
    # config: Node does not consult the Windows certificate store by default,
    # so the CA-trust step above proves nothing for the bridge —
    # NODE_EXTRA_CA_CERTS is what makes Node accept this CA, and this probe
    # exercises precisely that.
    if (Test-Path $caCert) {
        $previousCa = $env:NODE_EXTRA_CA_CERTS
        $env:NODE_EXTRA_CA_CERTS = $caCert
        try {
            & $node.Source -e 'require("https").get(process.argv[1],(r)=>process.exit(r.statusCode===200?0:1)).on("error",()=>process.exit(1));setTimeout(()=>process.exit(1),8000);' "https://127.0.0.1:$Port/health" *> $null
            $nodeOk = ($LASTEXITCODE -eq 0)
        } catch {
            $nodeOk = $false
        } finally {
            $env:NODE_EXTRA_CA_CERTS = $previousCa
        }
        if ($nodeOk) {
            Write-Success 'Node accepts the daemon''s certificate via NODE_EXTRA_CA_CERTS — the Desktop bridge will verify TLS strictly.'
        } else {
            Write-Warn "Node could not fetch https://127.0.0.1:$Port/health with NODE_EXTRA_CA_CERTS=$caCert."
            Write-Warn '   Writing the Claude Desktop entry anyway — if Desktop shows velesdb-memory as'
            Write-Warn "   disconnected, check $LogsDir\daemon.err.log and re-run with -WireOnly."
        }
    } else {
        Write-Warn "No CA certificate at $caCert yet — the Desktop bridge entry is written but can only"
        Write-Warn '   be verified once the daemon has started and generated it (re-run with -WireOnly).'
    }

    $entry = [PSCustomObject]@{
        command = $bridgeCmd
        args    = [string[]]$bridgeArgs
        env     = [PSCustomObject]@{ NODE_EXTRA_CA_CERTS = $caCert }
    }

    Set-JsonClient -Name 'claude-desktop' -ConfigPath $DesktopConfig -RequireExistingDir $true -Mutator {
        param($json)
        if (-not $json.PSObject.Properties['mcpServers']) {
            $json | Add-Member -NotePropertyName 'mcpServers' -NotePropertyValue ([PSCustomObject]@{})
        }
        if ($json.mcpServers.PSObject.Properties['velesdb-memory']) {
            $json.mcpServers.'velesdb-memory' = $entry
        } else {
            $json.mcpServers | Add-Member -NotePropertyName 'velesdb-memory' -NotePropertyValue $entry
        }
        $json
    }.GetNewClosure()
    Write-Warn '   Restart Claude Desktop fully (system tray -> Quit, not just closing the window) — then'
    Write-Warn '   velesdb-memory appears in Settings -> Developer as "running".'
}

# Write-JsonFile PATH JSON
# The one writer of the JSON configs this script edits: the whole document
# (ConvertTo-Json -Depth 100, the deepest it serialises: a deeper document is
# refused by name, never truncated), as UTF-8 without BOM on every PowerShell
# version. Throws, PATH left as it was, when it refuses.
function Write-JsonFile {
    param([string]$Path, $Json)
    $truncated = $null
    $text = $Json | ConvertTo-Json -Depth 100 -WarningAction SilentlyContinue -WarningVariable truncated
    if ($truncated) {
        throw "$Path nests deeper than 100 levels, more than ConvertTo-Json writes whole — left unchanged"
    }
    $file = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
    [System.IO.File]::WriteAllText($file, $text + [Environment]::NewLine, [System.Text.UTF8Encoding]::new($false))
}

# Set-JsonClient NAME CONFIG_PATH MUTATOR REQUIRE_EXISTING_DIR
# REQUIRE_EXISTING_DIR skips (rather than creates) the client's config
# directory when absent — used for Devin, whose directory only exists if the
# CLI itself is installed; Windsurf's is created if missing (same split as
# the shell script's wire_json_client callers).
function Set-JsonClient {
    param(
        [string]$Name,
        [string]$ConfigPath,
        [scriptblock]$Mutator,
        [bool]$RequireExistingDir
    )
    if (Test-ShouldSkip $Name) {
        Set-ClientOutcome $Name "skipped ($script:SkipFlag)"
        return
    }

    $configDir = Split-Path -Path $ConfigPath -Parent
    if ($RequireExistingDir -and -not (Test-Path $configDir)) {
        Set-ClientOutcome $Name "skipped (not detected: no $configDir)"
        return
    }
    New-Item -ItemType Directory -Force -Path $configDir | Out-Null

    $existed = Test-Path $ConfigPath
    try {
        $raw = if ($existed) { Get-Content -Path $ConfigPath -Raw } else { '{}' }
        $json = $raw | ConvertFrom-Json -ErrorAction Stop
    } catch {
        Set-ClientOutcome $Name "refused: $ConfigPath is not valid JSON — fix or remove it manually, then re-run"
        return
    }

    if ($existed) {
        $backup = "$ConfigPath.bak.$([DateTimeOffset]::UtcNow.ToUnixTimeSeconds())"
        Copy-Item -Path $ConfigPath -Destination $backup
    }

    try {
        $json = & $Mutator $json
        Write-JsonFile -Path $ConfigPath -Json $json
        Set-ClientOutcome $Name "wired -> $ConfigPath"
    } catch {
        Set-ClientOutcome $Name "refused: $($_.Exception.Message)"
    }
}

function Set-WindsurfClient {
    Set-JsonClient -Name 'windsurf' -ConfigPath $WindsurfConfig -RequireExistingDir $false -Mutator {
        param($json)
        if (-not $json.PSObject.Properties['mcpServers']) {
            $json | Add-Member -NotePropertyName 'mcpServers' -NotePropertyValue ([PSCustomObject]@{})
        }
        $entry = [PSCustomObject]@{ serverUrl = "https://127.0.0.1:$Port/mcp" }
        if ($json.mcpServers.PSObject.Properties['velesdb-memory']) {
            $json.mcpServers.'velesdb-memory' = $entry
        } else {
            $json.mcpServers | Add-Member -NotePropertyName 'velesdb-memory' -NotePropertyValue $entry
        }
        $json
    }
}

# Devin CLI reads its MCP servers from mcp_config.json since v3000.3, and moves
# the mcpServers it finds in config.json there at startup: the entry goes to
# mcp_config.json, and an entry of ours left in config.json is removed, or
# Devin would move the stale copy back.
function Set-DevinClient {
    Set-JsonClient -Name 'devin' -ConfigPath $DevinConfig -RequireExistingDir $true -Mutator {
        param($json)
        if (-not $json.PSObject.Properties['mcpServers']) {
            $json | Add-Member -NotePropertyName 'mcpServers' -NotePropertyValue ([PSCustomObject]@{})
        }
        $entry = [PSCustomObject]@{ url = "https://127.0.0.1:$Port/mcp"; transport = 'http' }
        if ($json.mcpServers.PSObject.Properties['velesdb-memory']) {
            $json.mcpServers.'velesdb-memory' = $entry
        } else {
            $json.mcpServers | Add-Member -NotePropertyName 'velesdb-memory' -NotePropertyValue $entry
        }
        $json
    }
    if (-not (Test-ShouldSkip 'devin')) { Remove-StaleDevinEntry }
}

# The velesdb-memory entry of a JSON config's mcpServers, or $null.
function Get-OurEntry {
    param($Json)
    if ($Json -and $Json.PSObject.Properties['mcpServers'] -and $Json.mcpServers -and
        $Json.mcpServers.PSObject.Properties['velesdb-memory']) {
        return $Json.mcpServers.'velesdb-memory'
    }
    return $null
}

# Removes the velesdb-memory entry from Devin's config.json once mcp_config.json
# holds ours; the rest of config.json (its version, hooks, other servers) is kept.
# A config.json it cannot parse or write is reported by name, never left silently.
function Remove-StaleDevinEntry {
    if (-not (Test-Path $DevinLegacyConfig) -or -not (Test-Path $DevinConfig)) { return }
    try {
        $current = Get-Content -Path $DevinConfig -Raw | ConvertFrom-Json -ErrorAction Stop
    } catch {
        return  # Set-JsonClient reported it, and wrote no entry there
    }
    if ($null -eq (Get-OurEntry $current)) { return }
    try {
        $legacy = Get-Content -Path $DevinLegacyConfig -Raw | ConvertFrom-Json -ErrorAction Stop
    } catch {
        Set-ClientOutcome 'devin' "$(Get-ClientOutcome 'devin'); a stale velesdb-memory entry may remain in $DevinLegacyConfig — it is not valid JSON; remove it by hand if it is there"
        return
    }
    if ($null -eq (Get-OurEntry $legacy)) { return }
    Copy-Item -Path $DevinLegacyConfig -Destination "$DevinLegacyConfig.bak.$([DateTimeOffset]::UtcNow.ToUnixTimeSeconds())"
    $legacy.mcpServers.PSObject.Properties.Remove('velesdb-memory')
    try {
        Write-JsonFile -Path $DevinLegacyConfig -Json $legacy
    } catch {
        Set-ClientOutcome 'devin' "$(Get-ClientOutcome 'devin'); stale entry left in $DevinLegacyConfig — $($_.Exception.Message)"
        return
    }
    Set-ClientOutcome 'devin' "$(Get-ClientOutcome 'devin'); its stale entry removed from $DevinLegacyConfig"
}

# ---- 7. Uninstall --------------------------------------------------------------
function Invoke-Uninstall {
    Write-Warn 'Uninstalling the velesdb-memory daemon and client wiring...'

    Unregister-ScheduledTask -TaskName $TaskName -TaskPath $TaskFolder -Confirm:$false -ErrorAction SilentlyContinue
    Remove-Item -Path $WrapperPath -Force -ErrorAction SilentlyContinue

    if (Get-Command claude -ErrorAction SilentlyContinue) {
        $removeExit = 1
        try {
            & claude mcp remove velesdb-memory -s user *> $null
            $removeExit = $LASTEXITCODE
        } catch {
            if ($LASTEXITCODE -ne 0) { $removeExit = $LASTEXITCODE }
        }
        if ($removeExit -ne 0) {
            Write-Warn 'Could not remove the Claude Code entry; continuing with the remaining clients.'
        }
    }
    if (Get-Command codex -ErrorAction SilentlyContinue) {
        $removeExit = 1
        try {
            & codex mcp remove velesdb-memory *> $null
            $removeExit = $LASTEXITCODE
        } catch {
            if ($LASTEXITCODE -ne 0) { $removeExit = $LASTEXITCODE }
        }
        if ($removeExit -ne 0) {
            Write-Warn 'Could not remove the Codex entry; continuing with the remaining clients.'
        }
    }

    foreach ($cfg in @($DesktopConfig, $WindsurfConfig, $DevinConfig, $DevinLegacyConfig)) {
        if (Test-Path $cfg) {
            try {
                $json = Get-Content -Path $cfg -Raw | ConvertFrom-Json -ErrorAction Stop
                if ($json.PSObject.Properties['mcpServers'] -and $json.mcpServers.PSObject.Properties['velesdb-memory']) {
                    $json.mcpServers.PSObject.Properties.Remove('velesdb-memory')
                    Write-JsonFile -Path $cfg -Json $json
                }
            } catch {
                Write-Warn "Skipped $cfg ($($_.Exception.Message))."
            }
        }
    }

    Write-Success "Uninstalled. The store ($Store by default) and the TLS material/CA ($TlsDir by default)"
    Write-Success '   were both left untouched — same policy as the store: nothing local is ever deleted by'
    Write-Success '   an uninstall. This also means the certificate trust you approved earlier stays valid, so a'
    Write-Success '   future reinstall needs no new trust prompt. Remove either by hand if you want them gone.'
}

# ---- 8. Summary -----------------------------------------------------------------
function Show-Summary {
    Write-Host ''
    Write-Info '==============================================='
    Write-Info '  velesdb-memory daemon — summary'
    Write-Info '==============================================='
    $embedderSummary = if ($WireOnly) { '(unchanged — -WireOnly)' } else { $script:Embedder }
    $ttlSummary = if ($WireOnly) {
        '(unchanged — -WireOnly)'
    } elseif ($script:Ttl -ne '') {
        $script:Ttl
    } else {
        'permanent (no expiry)'
    }
    Write-Host "  Embedder:  $embedderSummary"
    Write-Host "  Port:      $Port"
    Write-Host "  Store:     $script:Store"
    Write-Host "  TLS CA:    $script:TlsDir\ca-cert.pem"
    Write-Host "  TTL:       $ttlSummary"

    $curl = Get-Command curl.exe -ErrorAction SilentlyContinue
    $up = $false
    if ($curl) {
        & $curl.Source -fsS --max-time 1 --cacert "$script:TlsDir\ca-cert.pem" "https://127.0.0.1:$Port/health" *> $null
        $up = ($LASTEXITCODE -eq 0)
    }
    if ($up) {
        $suffix = if ($script:DaemonAlreadyRunning) { ' (already registered, not restarted)' } else { '' }
        Write-Host "  Daemon:    " -NoNewline
        Write-Success "running -> https://127.0.0.1:$Port/mcp$suffix"
    } else {
        Write-Host "  Daemon:    " -NoNewline
        Write-Warn "not confirmed up — check $LogsDir\daemon.err.log"
    }

    foreach ($client in @('claude-code', 'codex', 'claude-desktop', 'windsurf', 'devin')) {
        Write-Host "  $client`: $(Get-ClientOutcome $client)"
    }
    Write-Host ''
}

# ---- Main -----------------------------------------------------------------------
function Main {
    if ($Uninstall) {
        Invoke-Uninstall
        exit 0
    }

    # -WireOnly: (re-)verify CA trust and re-wire every client against an
    # ALREADY-installed daemon — no cargo build, no task re-registration, no
    # interactive prompts. Both the "fix the wiring / Node got installed
    # later" fast path for users and the testable entry point for this
    # script's client-wiring logic (idempotent by construction: every wiring
    # step backs up and merges, never overwrites).
    if ($WireOnly) {
        # Show-Summary reads this under Set-StrictMode; Set-Daemon (which
        # normally sets it) is deliberately skipped on this path.
        $script:DaemonAlreadyRunning = $true
        $caCert = "$script:TlsDir\ca-cert.pem"
        $curl = Get-Command curl.exe -ErrorAction SilentlyContinue
        $daemonUp = $false
        if ($curl -and (Test-Path $caCert)) {
            & $curl.Source -fsS --max-time 2 --cacert $caCert "https://127.0.0.1:$Port/health" *> $null
            $daemonUp = ($LASTEXITCODE -eq 0)
        }
        if (-not $daemonUp) {
            Write-Warn "No daemon answering on https://127.0.0.1:$Port/health — -WireOnly only re-wires"
            Write-Warn '   clients; run the full installer (without -WireOnly) if the daemon was never set up.'
        }
        Enable-LocalCaTrust -CaCertPath $caCert
        Set-ClaudeCodeClient
        Set-CodexClient
        Set-ClaudeDesktopClient
        Set-WindsurfClient
        Set-DevinClient
        Show-Summary
        exit 0
    }

    # Read from $script:ScriptBoundParameters (captured at true script scope,
    # above the param() block) — NOT $PSBoundParameters here, which inside
    # this function would be Main's own (always-empty) bound parameters. See
    # the comment where $script:ScriptBoundParameters is assigned.
    $script:TtlExplicitlySet = $script:ScriptBoundParameters.ContainsKey('Ttl')

    Invoke-Preflight
    Resolve-Embedder
    Resolve-Ttl
    Initialize-Ollama
    if ($FromRelease) { Install-FromRelease } else { Build-Daemon }
    Set-Daemon
    Set-ClaudeCodeClient
    Set-CodexClient
    Set-ClaudeDesktopClient
    Set-WindsurfClient
    Set-DevinClient
    Show-Summary
}

Main
