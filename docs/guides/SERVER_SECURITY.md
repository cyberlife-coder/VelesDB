# Server Security & Operations Guide

VelesDB is a **local-first** embedded database. The `velesdb-server` binary exposes VelesDB over HTTP on your local network or as a backend for your application. All security features are **opt-in** — by default the server runs without authentication or TLS, which is ideal for local development.

This guide covers the server's operational features: authentication, TLS, graceful shutdown, health monitoring, and CORS.

> **See also:** [CONFIGURATION.md](CONFIGURATION.md) for the full configuration reference (all options, env vars, CLI flags, TOML keys).

---

## Table of Contents

1. [Running the Server](#1-running-the-server)
2. [Authentication Setup](#2-authentication-setup)
3. [TLS Setup](#3-tls-setup)
4. [Graceful Shutdown](#4-graceful-shutdown)
5. [Health Endpoints](#5-health-endpoints)
6. [CORS, origins and hosts](#6-cors-origins-and-hosts)

---

## 1. Running the Server

### From a release binary

```bash
./velesdb-server
```

The server starts on `127.0.0.1:8080` with data stored in `./velesdb_data/`. No authentication, no TLS — ready for local development.

### From source

```bash
cargo run -p velesdb-server
```

Run from a checkout this way, the server never sends the update check: the
repository's `.cargo/config.toml` turns it off for every process cargo
starts. A binary built with `cargo build -p velesdb-server` and started
directly (`./target/debug/velesdb-server`) behaves as a released one.

### With a configuration file

```bash
velesdb-server --config velesdb.toml
```

Or via environment variable:

```bash
export VELESDB_CONFIG=./velesdb.toml
velesdb-server
```

### Common startup options

```bash
# Custom port and data directory
velesdb-server --port 9090 --data-dir /var/lib/velesdb

# Equivalent with env vars
VELESDB_PORT=9090 VELESDB_DATA_DIR=/var/lib/velesdb velesdb-server
```

### Configuration priority

The server merges configuration from multiple sources. **Highest priority wins:**

```
CLI flags / Environment variables  >  TOML file  >  Defaults
```

| Option | CLI flag | Env var | Default |
|--------|----------|---------|---------|
| Bind address | `--host` | `VELESDB_HOST` | `127.0.0.1` |
| Port | `--port` | `VELESDB_PORT` | `8080` |
| Data directory | `--data-dir` | `VELESDB_DATA_DIR` | `./velesdb_data` |
| Config file | `--config` | `VELESDB_CONFIG` | *(none)* |

See [CONFIGURATION.md](CONFIGURATION.md) for the complete option list.

---

## 2. Authentication Setup

VelesDB supports **Bearer token authentication** via API keys. When enabled, all endpoints except health checks require a valid `Authorization: Bearer <key>` header.

### Enabling authentication

**Option A: Environment variable (recommended for quick setup)**

```bash
# Single key
export VELESDB_API_KEYS="my-secret-key-1"

# Multiple keys (comma-separated)
export VELESDB_API_KEYS="key-for-app-a,key-for-app-b,key-for-admin"

velesdb-server
```

**Option B: Configuration file**

```toml
# velesdb.toml
[auth]
api_keys = [
    "key-for-app-a",
    "key-for-app-b",
    "key-for-admin",
]
```

### Making authenticated requests

```bash
curl -H "Authorization: Bearer key-for-app-a" \
     http://localhost:8080/v1/collections
```

### Unauthenticated responses

When auth is enabled, requests without a valid token receive:

```http
HTTP/1.1 401 Unauthorized
Content-Type: application/json

{"error": "Unauthorized", "message": "invalid API key"}
```

### Public endpoints (always accessible)

These endpoints **bypass authentication**, even when API keys are configured:

- `GET /health` and `GET /v1/health` — Liveness probe
- `GET /ready` and `GET /v1/ready` — Readiness probe

Everything else requires the key, **including `GET /metrics`**: the Prometheus
exposition leaks collection names and write rates, so it is deliberately not
public (`crates/velesdb-server/src/auth.rs::is_public_path`).

### Key rotation best practices

VelesDB supports multiple simultaneous API keys, which enables zero-downtime key rotation:

1. **Add the new key** alongside the existing one:
   ```bash
   export VELESDB_API_KEYS="old-key,new-key"
   ```
2. **Restart the server** — both keys are now valid.
3. **Update your clients** to use the new key.
4. **Remove the old key** once all clients have migrated:
   ```bash
   export VELESDB_API_KEYS="new-key"
   ```
5. **Restart the server** to revoke the old key.

> **Tip:** Use long, random strings for API keys (e.g., `openssl rand -hex 32`). Treat them like passwords — never commit them to version control.

### Disabling authentication

Authentication is **disabled by default**. If you previously enabled it, simply remove the `VELESDB_API_KEYS` env var or the `[auth]` section from your TOML file and restart the server.

---

## 3. TLS Setup

VelesDB supports HTTPS via **rustls** (a pure-Rust TLS implementation). When TLS is configured, the server binds with HTTPS. Otherwise, it serves plain HTTP.

### Enabling TLS

You need a PEM-encoded certificate file and a PEM-encoded private key file.

**Option A: Environment variables**

```bash
export VELESDB_TLS_CERT=/path/to/cert.pem
export VELESDB_TLS_KEY=/path/to/key.pem
velesdb-server
```

**Option B: CLI flags**

```bash
velesdb-server --tls-cert /path/to/cert.pem --tls-key /path/to/key.pem
```

**Option C: Configuration file**

```toml
# velesdb.toml
[tls]
cert = "/path/to/cert.pem"
key = "/path/to/key.pem"
```

### Generating certificates for development

Use [mkcert](https://github.com/FiloSottile/mkcert) to create locally-trusted certificates:

```bash
# Install the local CA (one-time)
mkcert -install

# Generate cert for localhost
mkcert -cert-file cert.pem -key-file key.pem localhost 127.0.0.1 ::1

# Start with TLS
velesdb-server --tls-cert cert.pem --tls-key key.pem
```

Your browser and tools will trust these certificates automatically on your machine.

### Generating certificates for production (local network)

For exposing VelesDB on a local network, use [Let's Encrypt](https://letsencrypt.org/) with a domain name, or generate a self-signed certificate:

```bash
# Self-signed certificate (valid 365 days)
openssl req -x509 -newkey rsa:4096 -keyout key.pem -out cert.pem \
  -days 365 -nodes -subj "/CN=velesdb.local" \
  -addext "subjectAltName=DNS:velesdb.local,DNS:localhost,IP:127.0.0.1" \
  -addext "basicConstraints=critical,CA:FALSE"
```

> **Note:** Clients connecting with self-signed certificates will need to trust the CA or disable certificate verification.

### TLS validation

The server validates TLS configuration at startup and will refuse to start if:

- Only one of `cert` or `key` is provided (both are required).
- The certificate or key file does not exist.
- The files contain invalid PEM data.

Error messages are clear and specific — check the server logs if startup fails.
For example, setting only one half of the pair aborts startup with
`tls_cert is set but tls_key is missing`.

### Making requests over HTTPS

With a self-signed certificate, point the client at the certificate:

```bash
curl --cacert cert.pem https://localhost:8080/health
```

Or skip verification during development only (never in production):

```bash
curl -k https://localhost:8080/health
```

### Complete example: Auth + TLS

```toml
# velesdb.toml
[server]
host = "0.0.0.0"
port = 8443
allowed_hosts = ["velesdb.example.com"]  # the name clients use; others get 421

[auth]
api_keys = ["my-secure-key"]

[tls]
cert = "./certs/cert.pem"
key = "./certs/key.pem"
```

```bash
curl -H "Authorization: Bearer my-secure-key" \
     https://localhost:8443/v1/collections
```

---

## 4. Graceful Shutdown

VelesDB handles shutdown signals gracefully to prevent data loss.

### Shutdown sequence

When the server receives **SIGTERM** or **SIGINT** (Ctrl+C):

1. **Stop accepting new connections** — the listening socket closes.
2. **Drain active requests** — in-flight requests are allowed to complete, with a **30-second timeout**. Requests that exceed the timeout are dropped. A connection that waits for its next request is closed at once.
3. **Flush all WALs** — the server calls `Database::flush_all()` to persist all write-ahead logs to disk. This covers all collection types (vector, graph, metadata).
4. **Log shutdown status** — the server logs "Shutdown complete" before exiting.
5. **Exit cleanly** — the process exits with code 0.

### WAL flush guarantee

The graceful shutdown ensures that **all data written before the shutdown signal is persisted to disk**. This is the key safety guarantee: you will not lose acknowledged writes due to a clean shutdown.

If a WAL flush fails for a specific collection, the server logs a warning but continues shutting down other collections. Check the logs for any flush warnings.

### Shutdown timeout

The connection drain timeout is **30 seconds**. Connections that are still active after this period are terminated. This prevents a single slow client from blocking shutdown indefinitely.

Over HTTPS, a client has **10 seconds** to complete its TLS handshake.

### Signals

| Signal | Trigger | Behavior |
|--------|---------|----------|
| `SIGINT` | Ctrl+C in terminal | Graceful shutdown |
| `SIGTERM` | Process manager / `kill` | Graceful shutdown |
| `SIGKILL` | `kill -9` | **Immediate termination** — no WAL flush, possible data loss |

> **Avoid `kill -9`** unless the server is truly unresponsive. Always prefer `SIGTERM` to allow WAL flushing.

---

## 5. Health Endpoints

VelesDB provides two health endpoints for monitoring and orchestration. Both bypass authentication.

### GET /health (Liveness)

Returns 200 OK as long as the server process is running. Use this to check if the server is alive.

```bash
curl http://localhost:8080/health
```

```json
{
  "status": "ok",
  "version": "8.2.0"
}
```

This endpoint **always returns 200** — if it doesn't respond, the process is down.

### GET /ready (Readiness)

Returns 200 OK only when the database is fully loaded and ready to serve requests. Returns 503 during startup (while collections are loading from disk).

```bash
curl http://localhost:8080/ready
```

**Ready (200):**

```json
{
  "status": "ready",
  "version": "8.2.0"
}
```

**Not ready (503):**

```json
{
  "status": "not_ready",
  "version": "8.2.0"
}
```

### Monitoring usage

Use these endpoints with your monitoring tool of choice:

```bash
# Simple health check script
while true; do
  STATUS=$(curl -s -o /dev/null -w "%{http_code}" http://localhost:8080/ready)
  if [ "$STATUS" -ne 200 ]; then
    echo "VelesDB is not ready (HTTP $STATUS)"
  fi
  sleep 10
done
```

### Startup check

Wait for the server to be ready before sending traffic:

```bash
# Wait for readiness after starting the server
velesdb-server &
until curl -sf http://localhost:8080/ready > /dev/null 2>&1; do
  echo "Waiting for VelesDB..."
  sleep 1
done
echo "VelesDB is ready!"
```

---

## 6. CORS, origins and hosts

CORS decides whether a **web page served from another origin** may read the
server's responses through a visitor's browser. It does not restrict `curl`,
the SDKs, or any other non-browser client, and it is not access control: API
keys are.

### The default: same origin only

By default no origin is configured and the server sends **no** CORS header, so
a browser lets only pages served from the server's own origin read its
responses. Up to 7.1.0 the default was the opposite, `Access-Control-Allow-Origin: *`,
and that default is why this one changed:

- **Allow-all without API keys** lets any web page open in a browser on a
  machine that can reach the server read *and* write through it — including a
  server bound to `127.0.0.1`, because the browser making the request runs on
  that machine. For a local-first database, every site the user visits.
- **Allow-all with API keys** is safer: a foreign page gets nowhere unless it
  knows a key, since the permissive policy never allows credentials (cookies)
  and the server's only credential is the `Authorization: Bearer` header the
  page would have to set itself.

Allow-all is still available, written explicitly (`cors_origins = ["*"]`); the
server logs a warning at startup when it is on.

### What the closed default protects, exactly

A page from another origin can still make the browser *send* a request: CORS
decides what the page may read and which requests need the server's consent
first (a preflight), not what leaves the browser. The server therefore checks
three things itself. With the default policy:

- **Only requests addressed to a host the server answers to are served.** Any
  request, whatever its method, whose `Host` header is not `localhost`, a
  `127.0.0.0/8` address, `[::1]`, the bind host (unless it is `0.0.0.0`/`::`)
  or an entry of `[server] allowed_hosts` is refused with
  `421 Misdirected Request` (see [DNS rebinding](#dns-rebinding-and-the-host-check)).
- **No response can be read** by a page from another origin.
- **No request that changes state runs.** The origin guard refuses with `403`
  every request whose method is not `GET`, `HEAD` or `OPTIONS` when its
  `Origin` header names an origin the policy does not allow — with the default,
  any origin but the server's own; `Origin: null` (a sandboxed frame, a
  `file://` page) is never allowed except by `["*"]`. The guard checks the
  origin only: the `[cors]` methods and headers shape the CORS answers a
  browser reads, not what the guard lets through. That covers every `POST`, `PUT`, `PATCH`
  and `DELETE`, with or without a body, including the body-less maintenance
  routes (`.../flush`, `.../index/rebuild`, `.../compact`, ...).
- **Defence in depth on bodies.** A request sent without a preflight can only
  carry `text/plain`, `application/x-www-form-urlencoded` or
  `multipart/form-data`; every route that takes a body refuses those (the JSON
  routes require `application/json`, `POST .../points/stream`
  `application/x-ndjson`, `POST .../points/raw` `application/octet-stream`,
  with `415` otherwise).

What the guard does not look at:

- **Requests without `Origin`** — curl, the SDKs, a backend calling the server.
  A browser attaches `Origin` to every request that is not `GET` or `HEAD`
  (the Fetch standard), so no page can send a state-changing request without
  one.
- **`GET` requests**, which change nothing; a foreign page can send one but
  never read the answer.
- **The server's own origin**, recognised by `Origin`'s host and port
  equalling the request's `Host` (the scheme's default port, 80 or 443, is
  assumed where either leaves it out), so Swagger UI and any page the server
  serves keep working. That comparison is trusted only because the `Host`
  check ran first.

With `cors_origins` listing origins, those origins pass the guard as well;
with `["*"]`, every origin does.

CORS is not access control. If anything but you can reach the port — another
user on the machine, the network, a container neighbour — set
`VELESDB_API_KEYS`.

### DNS rebinding and the Host check

A page on `evil.example.com` can make that name resolve to `127.0.0.1` after
it has loaded. Its requests then reach a server on the loopback while the
browser still treats them as same-origin, so neither CORS nor the origin guard
stops them — and the default server, on `127.0.0.1:8080` without API keys,
would answer reads and writes alike. The one thing the page cannot change is
the `Host` header, which still says `evil.example.com`. Hence the check:

- Answered with no configuration: `localhost`, `127.0.0.0/8`, `[::1]`, and
  the bind host unless it is `0.0.0.0` or `::`. A loopback server needs no
  setting.
- `[server] allowed_hosts` (`--allowed-hosts`, `VELESDB_ALLOWED_HOSTS`) adds
  names or addresses, matched case-insensitively with the port ignored. An
  entry is a bare name or address: a port, a scheme, a path, a `*.` pattern or
  a trailing dot is refused at startup, and an IP address is compared as an
  address (`FE80:0:0::1` matches `[fe80::1]`). `["*"]` turns the check off,
  which brings the rebinding exposure back; the server warns at startup when
  it does. In the variable and the flag, spaces around commas and empty items
  are ignored, and an empty variable counts as unset.
- A `Host` that is not `name[:port]` or `[IPv6][:port]` with a numeric port
  (`localhost:evil`, `[::1]junk`), or that is not readable text, is refused
  rather than read as the loopback name it starts with.
- `/health` and `/ready` (and their `/v1/` forms, exactly) answer any `Host`:
  orchestrator probes address the server by IP. They reveal the status and
  the server version, nothing about the data.
- `X-Forwarded-Host` is never read — any client can send it. Behind a reverse
  proxy, forward the original `Host` (nginx `proxy_set_header Host $host;`) and
  list the public name in `allowed_hosts`.
- `X-Forwarded-For` is read for the rate limit only, and only from the proxies
  of `trusted_proxies`
  ([Rate Limiting](CONFIGURATION.md#rate-limiting)).
- Refused requests get `421 Misdirected Request`, RFC 9110's code for a request
  sent to a server that does not answer for its authority. A distinct status
  from the origin guard's `403` tells an operator which check fired, and a
  browser does not cache it. The `421` carries no CORS header — the check runs
  before CORS — so a page on another origin cannot read it either.

### Allowing a browser front end

```toml
# velesdb.toml
[server]
# Exact origins: scheme://host[:port], no path, no trailing slash.
cors_origins = ["https://app.example.com", "http://localhost:3000"]
```

Each origin is compared byte for byte with the browser's `Origin` header:
`https://app.example.com` admits neither `https://app.example.com.evil.net`
nor `http://app.example.com`. An entry that can never match (a path, a
trailing `/`, no scheme) or `"*"` mixed into a list is refused at startup
rather than quietly allowing nothing or everything. `[cors] allowed_origins` is
the same list under its older name — set one of the two; the `[cors]` table
also holds methods, headers, credentials and the preflight cache
([SERVER_DEPLOYMENT.md](SERVER_DEPLOYMENT.md#4-cors)).
A front end served through a reverse proxy on another origin needs that public
origin in `cors_origins`, and the proxy's public host in `allowed_hosts`.

`cors_enabled = false` is a master switch: no CORS header is sent whatever the
list says, which gives the same protection as the default (see
[What the closed default protects](#what-the-closed-default-protects-exactly)).
Exposed beyond `127.0.0.1`, set `VELESDB_API_KEYS` whatever the CORS setting.

`"*"` must stand alone, and the permissive policy it selects allows every
method and header and never credentials: `[cors] allow_credentials = true`, or
methods, headers or a preflight cache set next to it, are refused at startup
rather than silently ignored.

---

Last updated: 2026-10-30 · Applies to: velesdb-core 8.2.0
