# NeoNexus Agent Protocol & Automation API Reference

**Version**: 4.5.0
**Last Updated**: December 16, 2026
**Default Base URL**: `http://127.0.0.1:8080`

---

## Table of Contents

1. [Overview & Automation Surfaces](#overview--automation-surfaces)
2. [Authentication & RBAC](#authentication--rbac)
   - [Session Cookie Authentication](#session-cookie-authentication)
   - [Bearer Token Authentication](#bearer-token-authentication)
   - [Managing API Tokens (Web & CLI)](#managing-api-tokens-web--cli)
3. [Security & Rate Limiting Boundaries](#security--rate-limiting-boundaries)
4. [HTTP REST Endpoints](#http-rest-endpoints)
   - [Public Liveness: GET /healthz](#get-healthz)
   - [Public Readiness: GET /ready](#get-ready)
   - [Public Status: GET /api/public/status](#get-apipublicstatus)
   - [Fleet Inventory: GET /api/fleet](#get-apifleet)
   - [Readiness Diagnostics: GET /api/readiness](#get-apireadiness)
   - [Background Jobs: GET /api/jobs](#get-apijobs)
   - [Prometheus Metrics: GET /api/metrics-prometheus](#get-apimetrics-prometheus)
   - [Cloud Node IaC: GET /api/nodes/{id}/iac](#get-apinodesidiac)
   - [Cloud Fleet Manifest: GET /api/fleet/iac](#get-apifleetiac)
   - [Hermes AI Copilot MCP: POST /api/nodes/{id}/mcp](#post-apinodesidmcp)
   - [Signer Relay: POST /signer/api/v1/...](#signer-relay-endpoints)
5. [Headless CLI & JSON Automation Reference](AGENT_CLI.md)
6. [Error Handling Specification](#error-handling-specification)

---

## Overview & Automation Surfaces

NeoNexus provides two complementary, production-grade automation surfaces designed for continuous integration, infrastructure orchestration, and observability agents:

1. **HTTP REST & Metrics Service**: Fast, read-oriented API served directly from the embedded axum/tokio server. Supports role-based Bearer tokens, Prometheus scrapers, and browser sessions.
2. **Headless CLI JSON Automation**: Rich, scriptable CLI actions returning structured JSON with guaranteed zero-panic exit codes (`0` on success, non-zero on failure), executing identically in CI/CD pipelines, local terminals, and remote bastion servers without requiring a running web daemon.

```
┌─────────────────────────────────────────────────────────────────────────┐
│                           NeoNexus Core Facade                          │
├────────────────────────────────────┬────────────────────────────────────┤
│         HTTP Web & REST API        │        Headless CLI Engine         │
│  - /api/fleet                      │  - --peer-health-json              │
│  - /api/readiness                  │  - --mempool-status-json           │
│  - /api/jobs                       │  - --check-config-drift-json       │
│  - /api/metrics-prometheus         │  - --reconcile-node-config-json    │
│  - /signer/api/v1/...              │  - --workspace-readiness-json      │
│  - Bearer Token RBAC Middleware    │                                 │
│  - /healthz  /ready  (public)      │                                 │
└────────────────────────────────────┴────────────────────────────────────┘
```

---

## Authentication & RBAC

NeoNexus enforces strict defense-in-depth authentication. Unauthenticated requests to protected endpoints return `401 Unauthorized`.

### Session Cookie Authentication

Browser-based requests use an opaque, short-lived session identifier carried in an HTTP cookie. The value is a random handle with nothing in it — it is neither signed nor encrypted — and the session it names is held server-side, so a copied cookie is usable until that session expires or is deleted:
- **Cookie Name**: `neonexus_session`
- **Flags**: `HttpOnly; SameSite=Strict; Path=/` (plus `Secure` when HTTPS origin is configured)
- **TTL**: 12-hour idle TTL (`SESSION_TTL`), 24-hour absolute max lifetime (`SESSION_MAX_LIFETIME`), max 1,024 active sessions (`MAX_SESSIONS`)

### Bearer Token Authentication

Automated clients, CI/CD runners, and monitoring agents authenticate via standard HTTP `Authorization` headers:

```http
GET /api/fleet HTTP/1.1
Host: 127.0.0.1:8080
Authorization: Bearer <HEX_ENCODED_32_BYTE_SECRET>
```

#### Token Permission Scopes

| Scope | Allowed Operations | Typical Use Case |
|---|---|---|
| `read_fleet` | `/api/fleet`, `/api/jobs`, `/api/logs`, `/api/plugins`, `/api/metrics-prometheus`, `/public-metrics`, `/api/nodes/{id}/{metrics,logs/tail,iac}`, `/api/fleet/iac` | Prometheus scrapers, Grafana dashboards |
| `read_readiness` | `/api/readiness` | Deployment gates, pre-flight sanity checks |
| `admin_all` | All API endpoints and headless token operations | Orchestration systems, automated operators |
| `hermes_agent:<node-id>` | `/api/nodes/<node-id>/mcp`, `/api/nodes/<node-id>/agent`, `/api/nodes/<node-id>/agent/heartbeat` | One instance's guest copilot |

#### Instance Confinement

A token whose *only* grants are `hermes_agent:<node-id>` is **confined** to that
instance, the way a cloud instance profile is. The authentication boundary
rejects it with `403` on any path outside `/api/nodes/<node-id>/`, including
every fleet-wide endpoint and any other instance's routes. This is decided from
the request path at the single authentication choke point, so an endpoint added
later is confined by default rather than reachable until it is explicitly gated.

Adding any fleet-wide grant (`read_fleet`, `read_readiness`, `admin_all`) to the
same token removes the confinement — the operator asked for something broader
and gets it.

A token holding agent grants for two different instances is confined to both of
them and to nothing else; it is not treated as unconfined.

The node's own REST reads — `/api/nodes/<node-id>/metrics`,
`/api/nodes/<node-id>/logs/tail` and `/api/nodes/<node-id>/iac` — are gated on
`read_fleet`, which a confined token by definition cannot hold, so a confined
credential gets `403` on them. The same data is reachable through the MCP tool
surface (`get_node_status`, `get_node_logs`, `get_node_iac`) on
`/api/nodes/<node-id>/mcp`. Do not answer that `403` by asking the operator for
`read_fleet`: adding it is precisely the escalation the confinement exists to
prevent.

> 🔒 **Security Guarantee**: NeoNexus never persists plaintext tokens. Only the SHA-256 cryptographic digest is stored in the workspace database. The plaintext secret is displayed **exactly once** upon creation.

### Managing API Tokens (Web & CLI)

Tokens can be minted, inspected, and revoked through either the Web UI (`/settings/api-tokens`) or directly via the headless CLI:

#### Create Scoped API Token

```bash
cargo run -- --create-api-token /path/to/neonexus.db "ci-orchestrator" admin_all
# Optional expiry in days (1 to 3650); omit to never expire:
cargo run -- --create-api-token /path/to/neonexus.db "ci-temporary" read_fleet 30
```

**Standard Output**:
```text
Created API token 'ci-orchestrator' (ID: 019553f2-89ab-7000-8000-000000000001)
Permissions: admin_all

Bearer Token (save now - plaintext secret cannot be recovered):
4a8b2c1d9e0f3a4b5c6d7e8f90123456789abcdef0123456789abcdef0123456
```

#### List Active Tokens

```bash
cargo run -- --list-api-tokens /path/to/neonexus.db
cargo run -- --list-api-tokens-json /path/to/neonexus.db
```

**JSON Output Format**:
```json
[
  {
    "id": "019553f2-89ab-7000-8000-000000000001",
    "name": "ci-orchestrator",
    "permissions": ["admin_all"],
    "created_at_unix": 1726135200,
    "expires_at_unix": null,
    "is_expired": false
  }
]
```

#### Rotate Token

```bash
cargo run -- --rotate-api-token /path/to/neonexus.db "019553f2-89ab-7000-8000-000000000001"
```

#### Revoke Token

```bash
cargo run -- --revoke-api-token /path/to/neonexus.db "019553f2-89ab-7000-8000-000000000001"
```

---

## Security & Rate Limiting Boundaries

NeoNexus rejects external tampering and resource exhaustion through kernel-level and middleware safeguards:

| Boundary | Enforcement Mechanism | Failure Behavior |
|---|---|---|
| **Signer Relay** | Max 256 KiB body (`MAX_REQUEST_BODY_BYTES`), 15s default timeout (`NEONEXUS_SIGNER_SERVICE_TIMEOUT_SECONDS`, `1..=120`s + 2s relay margin), bounded concurrency semaphore (`admit`) | `413 Payload Too Large` / `408 Request Timeout` / `503 Service Unavailable` |
| **Plugin Uploads** | Bounded multipart streaming (up to 2 GiB), path traversal checks | Fails before writing files to disk |
| **Origin Hardening** | Exact match on `Origin` / `Referer` headers for state changes | `403 Forbidden` |
| **Brute-Force Guard** | Exponential delay after 5 consecutive failed logins (`LOGIN_BACKOFF_BASE = 5s`, `LOGIN_BACKOFF_MAX = 300s`) | `429 Too Many Requests` with progressive backoff |

---

## HTTP REST Endpoints

### GET /healthz

Public endpoint verifying process liveness and basic server responsiveness.
It says nothing about the workspace: a live process with a broken workspace
still answers `200` here.

- **Auth**: None (Public)
- **Response Code**: `200 OK`
- **Response Format**:
```json
{
  "status": "ok",
  "application": "NeoNexus",
  "version": "4.5.0"
}
```

---

### GET /ready

Public readiness probe. It answers the question a load balancer asks — *should
work come here* — and, unlike `/healthz`, it is about the workspace rather than
the process.

- **Auth**: None (Public)
- **Response Code**: `200 OK` when the workspace can serve, `503 Service
  Unavailable` when it is blocked or cannot be judged
- **Response Format**:
```json
{
  "status": "ready",
  "score": 100,
  "node_count": 2,
  "ready_nodes": 2,
  "warning_count": 0,
  "critical_count": 0
}
```

`status` is one of `ready`, `review` (warnings only) or `blocked` (a critical
finding). The probe publishes counts only — which node is blocked, and where
its configuration lives, stay behind the session and `/api/readiness`.

---

### GET /api/public/status

Inventory-minimized public status endpoint for load balancers.

- **Auth**: None (Public)
- **Response Code**: `200 OK`
- **Response Format**:
```json
{
  "status": {
    "totalNodes": 2,
    "runningNodes": 1,
    "syncingNodes": 1,
    "errorNodes": 0,
    "totalBlocks": null,
    "totalPeers": null,
    "nodesNeedingAttention": 0,
    "monitoringEnabled": true,
    "chainStateAgeSeconds": 12,
    "chainStateStale": false,
    "timestamp": 1760000000000
  }
}
```

`totalBlocks` and `totalPeers` are always `null`: detailed chain state is not
published here, and a `0` would be a different statement from "not published".

`syncingNodes` and `nodesNeedingAttention` are read from stored chain-state
verdicts, which stop moving when the monitoring loop is switched off. Read
`monitoringEnabled`, `chainStateAgeSeconds` and `chainStateStale` beside them:
`nodesNeedingAttention: 0` with `chainStateStale: true` means nobody is looking,
not that nobody needs attention.

---

### GET /api/fleet

Returns a snapshot of configured Neo N3 and Neo X nodes. IDs contain 1 to
128 ASCII characters. They start with a letter or digit and may also include
hyphens and underscores after the first character.

For process status polling, use `GET /api/fleet?view=process` with the same
credentials. Each entry in `nodes` contains only `id` and `status`. The status
labels are `Running`, `Starting`, `Stopped` and `Error`. Omit the query parameter
to request the complete inventory.

The full inventory uses the same case-sensitive lifecycle labels. `health`
is the last stored chain assessment and may be historical. `rpc_health` is a
display label for the most recent probe of the configured endpoint. Its
values include `healthy`, `degraded`, `unreachable`, `disabled` and `no probe yet`.
The optional ` · block N` suffix on `healthy` contains a raw block count.
Do not parse a height from this label or rely on it for freshness or network
identity. A missing, mismatched or future-dated probe yields `no probe yet`.

- **Auth**: Bearer token with `read_fleet` or active session
- **Response Code**: `200 OK`
- **Response Format**:
```json
{
  "nodes": [
    {
      "id": "node-01",
      "name": "N3-Validator-Alpha",
      "role": "validator",
      "flavor": "4 vCPU · 16 GB RAM · NVMe · Leased Signer",
      "client": "neo-cli",
      "status": "Running",
      "network": "mainnet",
      "p2p_port": 10333,
      "rpc_port": 10332,
      "ws_port": 10334,
      "rpc_health": "healthy · block 121",
      "health": "Healthy",
      "lab_magic": null,
      "signer_binding": "local-wallet/wallet-N123",
      "signer_backend_loaded": true,
      "signer_backend_ready": true,
      "signer_backend_label": "Local encrypted wallet",
      "signer_backend_kind": "local-wallet",
      "hermes_connected": false,
      "hermes_agent": null
    },
    {
      "id": "node-02",
      "name": "NeoX-EVM-Beta",
      "role": "",
      "flavor": "General Purpose VM",
      "client": "neox-geth",
      "status": "Running",
      "network": "testnet",
      "p2p_port": 20333,
      "rpc_port": 8545,
      "ws_port": null,
      "rpc_health": "healthy",
      "health": null,
      "lab_magic": null,
      "signer_binding": null,
      "signer_backend_loaded": null,
      "signer_backend_ready": null,
      "signer_backend_label": null,
      "signer_backend_kind": null,
      "hermes_connected": false,
      "hermes_agent": null
    }
  ]
}
```

---

### GET /api/readiness

The workspace's readiness report: the verdict, the findings, and where each
finding is resolved. A score tells you something is wrong; a finding with a
destination tells you what to do.

- **Auth**: Bearer token with `read_readiness` or active session
- **Response Code**: `200 OK`
- **Response Format**:
```json
{
  "status": "blocked",
  "score": 60,
  "node_count": 2,
  "ready_nodes": 1,
  "warning_count": 1,
  "critical_count": 1,
  "findings": [
    {
      "severity": "critical",
      "node_id": "node-1a2b",
      "node_name": "rpc-1",
      "title": "Runtime binary",
      "detail": "Binary path: /opt/neo/neo-node was not found.",
      "resolution": "runtime-manager",
      "resolution_label": "Runtimes",
      "resolution_action": "Open Runtimes",
      "resolution_hint": "Install, verify, or apply node runtime binaries.",
      "resolution_href": "/runtimes"
    }
  ],
  "nodes": [
    {
      "node_id": "node-1a2b",
      "node_name": "rpc-1",
      "score": 40,
      "status": "blocked",
      "critical_count": 1,
      "warning_count": 0,
      "checks": [
        {
          "severity": "critical",
          "title": "Runtime binary",
          "detail": "Binary path: /opt/neo/neo-node was not found.",
          "resolution": "runtime-manager",
          "resolution_action": "Open Runtimes",
          "resolution_hint": "Install, verify, or apply node runtime binaries."
        }
      ]
    }
  ]
}
```

`status` is `ready`, `review` or `blocked`. `resolution_href` is ready to
follow: it points at the surface that resolves the finding.

---

### GET /api/jobs

The background jobs, newest first, with the progress of the running ones. A
long install that only says "running" cannot be waited on.

- **Auth**: Bearer token with `read_fleet` or active session
- **Response Code**: `200 OK`
- **Response Format**:
```json
{
  "jobs": [
    {
      "id": "6f1c...",
      "lane": "runtime",
      "description": "install runtime neo-go/v0.104.0",
      "status": "running",
      "detail": "",
      "progress": {
        "stage": "downloading the package",
        "completed": null,
        "total": null,
        "percent": null,
        "summary": "downloading the package"
      },
      "started_at_unix": 1760000000,
      "finished_at_unix": null
    }
  ]
}
```

`status` is `running`, `done` or `failed`. `progress` is present only while the
job is running, and `progress.percent` only when the work can be counted.

---

### GET /api/metrics-prometheus

Exposes comprehensive fleet metrics formatted for Prometheus scrapers (also aliased at `GET /public-metrics` with identical `require_session` + `read_fleet` authentication). Note that `GET /api/nodes/{node_id}/metrics` returns JSON (`NodeMetricsResponse`) only.

- **Auth**: Bearer token with `read_fleet` or active session
- **Response Code**: `200 OK`
- **Content-Type**: `text/plain; version=0.0.4; charset=utf-8`
- **Sample Output**:
```prometheus
# HELP neonexus_node_running 1 when NeoNexus believes a process is running for this node, 0 otherwise.
# TYPE neonexus_node_running gauge
neonexus_node_running{node_id="node-a1b2",node_name="rpc-1",client="neo-go",network="private",chain="1230000"} 1

# HELP neonexus_node_health 1 for the node's current chain health state, carried in the state label.
# TYPE neonexus_node_health gauge
neonexus_node_health{node_id="node-a1b2",node_name="rpc-1",client="neo-go",network="private",chain="1230000",state="healthy"} 1

# HELP neonexus_node_block_height Blocks the node reported holding. Absent when the height was not read.
# TYPE neonexus_node_block_height gauge
neonexus_node_block_height{node_id="node-a1b2",node_name="rpc-1",client="neo-go",network="private",chain="1230000"} 6245100

# HELP neonexus_node_rpc_latency_seconds Round trip of the node's head call, in seconds. Absent when not measured.
# TYPE neonexus_node_rpc_latency_seconds gauge
neonexus_node_rpc_latency_seconds{node_id="node-a1b2",node_name="rpc-1",client="neo-go",network="private",chain="1230000"} 0.011
```

Also published per node: `neonexus_node_header_height`,
`neonexus_node_peers_connected`, `neonexus_node_head_lag_blocks`,
`neonexus_node_seconds_since_height_changed`,
`neonexus_node_seconds_since_head_block`,
`neonexus_node_sampled_at_unix` and
`neonexus_node_health_judged_at_unix`.

The two staleness witnesses answer different questions, and a rule written
against one is wrong against the other.
`neonexus_node_seconds_since_height_changed` cannot tell a stuck node from a
halted chain, and is blind for the first stall window after a fresh start.
`neonexus_node_seconds_since_head_block` is the age of the node's own head
block, so it fires on a node's very first sample — but it depends on the
local clock, and is absent rather than zero when the clock looks wrong.
`neonexus_node_sampled_at_unix` is an absolute timestamp rather than an age,
because the exposition has no clock of its own: write
`time() - neonexus_node_sampled_at_unix > 120` for "this node has not been
sampled for two minutes".
`neonexus_node_health_judged_at_unix` is the same for the verdict itself: the
`state` label says what the workspace concluded and this says when, so
`time() - neonexus_node_health_judged_at_unix > 300` catches a supervision
loop that has stopped and left a stale `healthy` behind.

Also published:

- **Workspace** (no labels): `neonexus_workspace_status`,
  `neonexus_metrics_captured_at_unix`,
  `neonexus_workspace_node_processes`,
  `neonexus_workspace_missing_processes`.
- **Host** (no labels): `neonexus_system_cpu_usage_percent`,
  `neonexus_system_memory_usage_percent`,
  `neonexus_system_total_memory_bytes`,
  `neonexus_system_used_memory_bytes`,
  `neonexus_system_available_memory_bytes`, `neonexus_system_processes`.
- **Managed node process** (labelled by node and pid):
  `neonexus_node_process_cpu_usage_percent`,
  `neonexus_node_process_memory_bytes`,
  `neonexus_node_process_virtual_memory_bytes`,
  `neonexus_node_process_uptime_seconds`.
- **Supervised node whose process is gone**: `neonexus_node_missing_process`,
  one sample per node marked running that has no process.

Every family the endpoint publishes is named in this section, and the build
fails when the two disagree in either direction.

**A value that was not read produces no series.** Prometheus has no null, and a
missing series is how it says "no data" — so a node whose client does not
implement `getconnectioncount` emits no `neonexus_node_peers_connected` sample
rather than a zero. A rule that alerts on zero peers should therefore use
`neonexus_node_peers_connected == 0`, which fires only on a node that was asked
and answered zero. Use `neonexus_node_health{state="isolated"}` if you want the
workspace's own verdict instead.

`chain` is the network magic the node **actually joined**, read from its own
`getversion`, not the network it was configured with. Two nodes labelled
`network="private"` can be on different chains, and summing their heights would
be meaningless.

---

### GET /api/nodes/{node_id}/logs/tail

Returns the redacted tail of a single supervised node's stdout/stderr log file (default `50` lines, clamped `1..=200`, 64 KiB read budget).

- **Auth**: Bearer token with `read_fleet` or active session
- **Query Parameters**:
  - `lines` (optional): integer `1..=200` (defaults to `50`)
- **Response Format** (`200 OK`):
```json
{
  "node_id": "node-a1b2",
  "node_name": "rpc-1",
  "exists": true,
  "total_lines": 12,
  "truncated": false,
  "lines": ["2026-12-12 INFO node alive"]
}
```

---

### GET /api/plugins

Returns catalog plugin inventory, optionally filtered by `node_type`.

- **Auth**: Bearer token with `read_fleet` or active session
- **Query Parameters**:
  - `node_type` (optional): `neo-cli`, `neo-go`, `neo-rs`, `neox-geth`, `neox-rs` (`400 Bad Request` on unsupported value)
- **Response Format**:
```json
{
  "node_type": "neo-cli",
  "plugins": [
    {
      "id": "state-service",
      "name": "StateService",
      "category": "State & Indexing",
      "description": "MPT state verification and historical state root RPC",
      "compatible_node_types": ["neo-cli"],
      "requires_restart": true
    }
  ]
}
```

---

### GET /api/nodes/{id}/iac

Exports declarative Infrastructure-as-Code (IaC) specifications and cloud launch templates for a specific node.

- **Auth**: Bearer token with `read_fleet` or active session
- **Query Parameters**:
  - `format`: `json` (Declarative instance spec), `k8s` (Kubernetes Pod YAML), `docker` (Docker shell script), `cloudformation` (CloudFormation YAML), `terraform` (Terraform HCL). Default: `json`. Unsupported values return `400 Bad Request`. Container manifests reference `registry.example.invalid/neonexus/...` as a placeholder image the operator must build and publish; these are starter templates, not applied deployments.
- **Response Code**: `200 OK`
- **Headers**:
  - `Content-Type`: `application/json`, `application/x-yaml`, `text/x-shellscript`, or `application/x-tf`
  - `Content-Disposition`: `attachment; filename="node-<name>.<ext>"`

---

### GET /api/fleet/iac

Generates unified multi-node cluster deployment manifests for the entire fleet.

- **Auth**: Bearer token with `read_fleet` or active session
- **Query Parameters**:
  - `format`: `compose` (Docker Compose `docker-compose.yml`), `k8s` (Multi-document Kubernetes YAML), `cloudformation` (AWS CloudFormation stack YAML), `terraform` (HashiCorp Terraform HCL). Default: `compose`. Unsupported values return `400 Bad Request`.
- **Response Code**: `200 OK`
- **Headers**:
  - `Content-Type`: `application/x-yaml` or `application/x-tf`
  - `Content-Disposition`: `attachment; filename="docker-compose.yml"`, `"k8s-fleet.yaml"`, `"fleet-cloudformation.yaml"`, or `"fleet-main.tf"`

---

### GET /api/nodes/{id}/agent and POST /api/nodes/{id}/agent/heartbeat

Inspects Hermes guest agent association status (`GET /api/nodes/{id}/agent`) or updates its heartbeat (`POST /api/nodes/{id}/agent/heartbeat`) for a single instance.

- **Auth**: Bearer token with `hermes_agent:<node-id>` (or `admin_all`) or active session

---

### POST /api/nodes/{id}/mcp

Nous Hermes AI Copilot Model Context Protocol (MCP) JSON-RPC 2.0 endpoint for autonomous node supervision and self-healing.

- **Auth**: Bearer token with `hermes_agent:<node-id>` or active session
- **Protocol**: MCP JSON-RPC 2.0, revision `2025-06-18` — `initialize`, `ping`, `tools/list`, `tools/call`, and `notifications/*` acknowledged with `202` and no body. A client that asks for another revision is told which one this server speaks rather than refused
- **Precondition**: the instance must have an **enabled** agent association.
  Holding a credential is not enrolment — an instance whose operator has not
  switched the copilot on exposes no tool surface and answers `403` with
  JSON-RPC error `-32002`. Provisioning a scoped token from the instance page
  enrols the agent, and switches back on one the operator had disabled —
  otherwise the rotation would report success and hand back a dead secret.
  Autonomous healing is a separate grant made on the instance page; neither the
  node editor nor this control grants it.
- **Available Autonomous Tools**:
  - `get_node_status`: Inspect process status, chain health verdict, restart hold, ports, signer lease, whether its backend is loaded and whether its signing identity is ready, the lifecycle action budget the circuit breaker enforces (counted over the last hour, or unknown when the journal cannot be read) and the zero-based block index from an explicitly requested probe. Stopped nodes are skipped. On N3 a mismatched magic suppresses the index. A missing magic leaves the network unverified. Use `get_peer_health` for live peer connectivity and `diagnose_node` for block progress.
  - `get_node_config`: Inspect declarative role, network, grouping labels (environment, owner, tags), wallet binding, signer lease, automatic-restart hold, runtime version pin, inspection source, identity witness and identity watches. The signer lease also reports whether the bound backend is loaded and ready to sign (a NeoOS service needs its restricted signing identity), its label and kind, and its Neo N3/Neo X signing capabilities. A confined credential is not told the id or name of another instance serving as an inspection source or identity witness
  - `get_node_logs` returns a bounded tail. Credentials are masked before
    selecting lines. Model-facing logs also mask URLs and common private
    addresses. A 4 KiB lookback covers ordinary multiline credentials near
    the window boundary. Longer values can exceed this context. Keep secrets
    out of logs. A read failure returns an error.
  - `get_workspace_events`: The journal entries that belong to no single instance, newest first, `limit` 1–100 and an optional `kind` label. A failed read is a warning entry and the read working again an information entry of the same kind, so both ends of an outage are here; an unknown `kind` is refused rather than answered as no history
  - `get_runtime_events`: This instance's journal, newest first, `limit` 1–100
    (default 50). Messages are redacted, and a confined credential does not see
    another instance named in them
  - `restart_node`: Self-healing restart. Requires the **autonomous healing**
    grant on the association — a missing association is not consent — is refused
    while an operator holds automatic restarts of this node (`-32002`), and
    shares a budget of 5 lifecycle actions per hour counted from this node's
    journal. `403` / `-32001` without the grant
  - `stop_node`: Gracefully quiesce process and release ports. Same grant, same
    budget. A stop that fails is journalled as `agent-action-failed`, leaves the
    node as it was, and spends no budget
  - `start_node`: Supervised instance launch. Same grant, same hold, same budget
  - `smoke_test_node` runs bounded binary probes. A review result requires manual identification. For a direct neo-node 0.24.0 binary, an isolated read-only check distinguishes a missing RocksDB provider from an absent test database.
  - `get_node_iac`: Export cloud launch template, Kubernetes Pod YAML, or Docker run script
  - `check_config_drift`: Compare on-disk managed configuration and neo-cli sidecars against workspace expectations
  - `get_plugin_state`: Which launch-configuration plugins apply to this node, which are enabled for its next launch, and which the runtime decides itself. Reads the workspace record, not the running process, so it does not prove that a running instance loaded what the record says
  - `get_role_capabilities`: This node current duty and every role with its label, description, signer requirement, whether this node client supports it (`supported`, `unsupported` or `unverified`) with the reason when not, and whether this build can launch it for this node with the reason when not. Read only; no duty is changed, and extra arguments are refused with `-32602`
  - `get_peer_health`: Read a running node’s live peer counts and connectivity over local RPC. The report omits addresses and the endpoint. A null count is unknown.
  - `get_mempool_status`: Read a running node’s live pool depth and congestion over local RPC. Verified and unverified counts are null when unavailable. The report omits transaction identifiers and the endpoint. A failed or rate-limited read returns an error when no supported alternative provides a usable reading.
  - `query_node_rpc` runs one read-only method from the node console allowlist. HTTP 429 ends the query without a retry. MCP may mask or omit internal addresses and sensitive keys or values before rendering. The UTF-8 prefix is limited to 16 KiB. The clipping notice gives the full rendered size after redaction in bytes. Treat clipped output as incomplete JSON. The agent console journal records only a count for string or nested arguments, or a byte length for oversized raw input. Local CLI behavior and permissions are unchanged.
  - `get_monitoring_health`: Which of this workspace's monitoring reads work right now, and the newest journal entry saying each one failed. A later entry saying the read works again is not a failure and is not shown here. An entry records a moment, not a state, and a readable row says the read works rather than that a monitor is switched on
  - `get_signer_profiles`: The signer backends loaded in this workbench, which one serves the console or public relay route, and each backend's id, label, kind, roles, single key id when known, whether its signing identity is ready and its signing capabilities. No file path, endpoint or credential is returned. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_signer_audit`: The signer service's current key and caller inventory (key id, label, network, address and signing enabled; caller id, label, auth mode and disabled) plus its newest 50 audit entries with id, time, action, outcome, key and caller ids with labels, transaction id, origin, reason and detail. No private key material, caller token or file path is returned. Reading changes nothing. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_wallet_profiles`: The NEP-6 wallet profiles registered in this workspace with id, label, primary address, wallet version, digest, account counts (total, encrypted, default, watch-only), validation and last-use times and the node leasing each profile. No file path or secret is returned. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_neofs_status`: Sample the workspace's registered NeoFS metrics endpoints and report each service's name, kind, port, supervised lifecycle state, reachability, health, epoch and placement flags. A failed sample is reported unreachable with its error, not as a healthy value. No process is changed. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_runtime_inventory`: Every runtime installation registered in this workspace with package id, label, client, version, SHA-256 digest, size, signature state, install time, whether the recorded binary is present now and its state label (`on disk`, `missing on disk`, unreadable or not a regular file). No host path is returned. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_private_labs`: Every managed private lab grouped by network magic with its member count, each member id, name, client, version, process status, duty, RPC and P2P ports, and the validator quorum overview (configured, required, running, process margin, condition and samples). Heights stay null when no current sample exists. No process is changed. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_workspace_nodes`: Every node registered in this workspace with id, name, recorded duty label and slug (null when none), wallet profile id, signer binding (backend id, key id, whether the backend is loaded and whether its signing identity is ready), client, version, process status, network, RPC, P2P and WebSocket ports, private lab magic when it belongs to a lab, grouping labels (environment, owner, tags), stored observation health label (null when never observed), restart hold and runtime version pin, plus Hermes copilot enrolment (enabled, autonomous healing, last heartbeat, reported version when given and whether it counts as alive, or null when unenrolled). Stored records do not prove a live process or listener. No host path is returned. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_workspace_identity`: Every node identity binding in this workspace: each node id and name, its inspection source and identity witness (id, name, whether that reader node is running, chain magic and genesis) when configured, and the watched duty and fingerprint list ordered by duty and fingerprint. Unconfigured bindings are null and a node with no watches reports an empty list. No host path is returned. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_workspace_skills`: Every stored agent skill procedure in this workspace grouped by node with node id and name: each skill reports id, name, description, origin (`operator` or `agent`), state (`proposed`, `enabled`, `disabled` or `rejected`), whether it can still be followed on this build (`runnable` and `blocked_reason` judged against the instance credential catalogue), step count, the tool and note of each step, rationale, created and updated times, and self-reported use and helped counts with last use time, plus workspace counts by state and runnability. Reading changes nothing and enables no procedure. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_workspace_upgrade_reviews`: Every stored runtime-upgrade acceptance review in this workspace with node id and name, whether it is pending, and the review detail (sequence, scope, baseline witness, starting height, replacement, status, progress and required heights, common tip, conflicts and summary), plus each pending review's scope hold naming the subject node and the other nodes on the same scope whose scheduled upgrades it holds. Read only; nothing is restarted or upgraded. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_read_routes`: Every read route configured in this workspace with its name, current target node id and name, network id, genesis, saved checkpoint (height, block hash, state root), optional guard witness and standby node ids and names, and unresolved query incident count. This does not verify the route live: use `verify_route_view` or `query_read_route`. No process or route is changed. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_fleet_readiness`: The workspace readiness verdict (`ready`, `review` or `blocked`), score, node counts, findings across every node with severity, title, detail and suggested resolution surface, and each node's checks. Returns the same payload as `GET /api/readiness` computed from stored workspace state without changing or starting anything. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_plugin_inventory`: Every node registered in this workspace with its applicable plugins (id, name, category, description, whether enabled, what decides it and whether a restart is required) and recorded plugin installation packages (plugin id, SHA-256 digest, package and expanded sizes, file count, install time, whether files are present now and a state label). No host path is returned. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_workspace_alert_status`: Workspace-level alert delivery scope, minimum severity, key event kind coverage, queued, in-flight and retrying counts, next retry and cooldown times, recent delivery outcomes and a summary. Destinations, response bodies and raw messages are never returned. This differs from `get_alert_status`, which reports only the selected node delivery scope. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_host_health`: This host's current health snapshot: capture time, CPU and memory usage percentages, total, used and available memory bytes, host process count, each supervised node process (node id and name, pid, status, CPU and memory) and missing processes, plus the watchdog policy (enabled, maximum restart attempts) and nodes whose restart budget is exhausted. A failed read is an error, not a zero reading. No host path is returned. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_workspace_access_keys`: Every API token registered in this workspace with id, display id, name, permission grants, creation and expiry times and whether the token has expired. Secret hashes and plaintext secrets are never returned. Reading changes nothing. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_workspace_policies`: Workspace operational policies: watchdog automatic restart (enabled, maximum attempts, base and maximum delay seconds, jitter), RPC health monitor (enabled, interval seconds), observation pass budget (maximum nodes per tick, probe timeout seconds) and runtime upgrade scheduling (enabled, catalog profile, interval minutes, signed catalog requirement, nodes per run, maintenance window, wave delay, last checked and applied times). A failed read is an error, not a default policy. No credential or host path is returned. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_federation_status`: The federation monitor policy (enabled, interval seconds) and every configured remote server with id, name, base URL, description, enabled flag, whether its latest stored probe still describes the peer now, the not-current reason when it does not (Disabled, Monitor off, Old URL or Stale), the latest probe status, counts and message when one exists, and summary counts. A stored probe is historical evidence, not a live check. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_workspace_snapshots`: Every fast-sync snapshot registered in this workspace with id, label, network, runtime, expected and verified SHA-256, verification time, recorded size, download size cap, whether a download URL is recorded, stage (declared, downloadable, cached or verified), import mode, whether the archive can be applied, cached file state and label, and compatible nodes with whether their data directory is known. No host path or URL is returned. A stored record does not prove the cached file is usable now. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_workspace_backups`: The workspace backup export directory state (`directory` or `missing`) and every completed backup archive written there with file name, byte size and modification time, newest first. Temporary files, unrelated files and directories are not listed. A missing export directory is reported as missing, while a path that is not a directory or cannot be read is an error, not an empty list. No host path is returned. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_workspace_jobs`: Workspace background jobs newest first with id, lane, description, status (`running`, `done` or `failed`), result or failure detail, progress stage, counts, percent and summary while running, and start and finish times, plus counts by status. Returns what `GET /api/jobs` returns; reading does not start, stop or change a job. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_workspace_logs`: Every node log file state in this workspace (`file`, `missing`, `not_a_file` or `unreadable`) with node id, name, client, process status, byte size and modification time when regular, and the inspection error when unreadable. Paths are not returned and log contents are not read; use `get_node_logs` for this node tail. A confined credential is not offered it and is refused (`403` / `-32003`)
  - `get_runtime_catalog_profiles`: Every runtime catalog profile registered in this workspace with id, label, enabled flag, source kind (remote or local) with the remote URL or local file name only, signature source kind and detail, whether a signature public key is configured, the Ed25519 public key, size limit, last load time, last signature verification state and last loaded bytes. Full local paths are not returned. A confined credential is not offered it and is refused (`403` / `-32003`)
- **Failure semantics**: a lifecycle action that did not happen comes back as a
  result carrying `isError: true`, so a model does not read a failed restart as
  a completed one. A workspace read that failed is a JSON-RPC error rather than
  an answer reporting absence.
- **Operator-only tool**: `take_snapshot` writes a whole-workspace backup
  covering every instance, so it is neither listed for nor callable by a
  confined credential (`403` / `-32003`). A session or `admin_all` token gets it,
  at most 3 per hour counted from this node's journal — so an operator's own
  `/backup` export spends the same budget. A failed export is journalled as
  `agent-action-failed`.
- **Skill tools** (node-scoped, no grant needed):
  - `list_skills`: this node's stored procedures and their review state
  - `propose_skill`: write a procedure down — `name`, `description`,
    `steps` (`[{tool, arguments?, note?}]`, 1 to 8) and optional `rationale`.
    At most 5 proposals per hour, counted from this node's journal
  - `record_skill_outcome`: report using an enabled skill and whether it
    helped. At most 20 per hour
  - **A skill grants nothing.** It is an ordered list of calls to tools this
    credential already has, so the autonomous-healing grant, a restart hold,
    the hourly budgets and instance confinement still apply to each step when
    it runs. A proposal is inert until an operator enables it on the instance
    page; an agent can only ever write `proposed`
  - Every step must name a tool from the caller's own `tools/list` answer and
    pass only keys that tool's `inputSchema` accepts, and a skill may not
    contain the skill tools themselves. The same check runs again when an
    operator enables one, so a tool removed in a later build surfaces at
    review rather than at execution
  - Journal kinds: `agent-skill-proposed`, `agent-skill-enabled`,
    `agent-skill-disabled`, `agent-skill-rejected`, `agent-skill-deleted`,
    `agent-skill-used`. `use_count` and `helped_count` are what the agent
    reported, and are only counted while the skill is enabled
  - An operator can also write one on the instance page, held to the same
    rules and journalled as `operator-skill-authored`; it lands `proposed`.
    Deleting a stored procedure from the instance or fleet skills page journals
    `agent-skill-deleted`, discards its use counters and frees its name.

---

### Chain inspection through Hermes

Call `tools/call` on the selected node. Each tool below accepts an empty
arguments object. The subject's signer binding and watch list stay on that
node even when an independent N3 reader supplies public chain evidence.

| Tool | Access | Result |
| --- | --- | --- |
| `compare_chain_state` | Workspace | Set `peer_id`, `height` and `trace: true` for up to 64 outputs at one height, starting at optional `tx_offset`. A plain offset checks eight. Inspect `execution.locations`, `witnesses[].transaction_result` and `all_transaction_outputs_agree`. A verified page alone does not establish whole-block coverage. When `rate_limited_nodes` lists IDs, wait before repeating the read or request a shorter range |
| `diagnose_node` | Node | Progress, log findings, recent consensus checks, runtime change age and pin state, registration consistency, whether the bound signer backend is loaded and ready to sign, and suggested actions. Registration checks do not hash the file |
| `inspect_node_identity` | Node | Live network ID, genesis and height. N3 also checks the bound public key against committee, validators and role designations |
| `inspect_consensus_witnesses` | Node | N3 witnesses or public Neo X dBFT seals. Optional `count` from 1 to 16 defaults to 8. Optional `end_height` must be positive |
| `get_consensus_monitor` | Node | Last automatic result, freshness, most recent verified window and unresolved failures |
| `get_alert_status` | Node | Read delivery coverage, queue depth, receiver cooldown, next retry and latest outcomes by event ID. Confined tokens see only their node. No destination, payload or response body is returned. |
| `get_upgrade_review` | Node | Latest scheduled restart review for this node and any pending hold from a peer on this network. No arguments. Read-only. A confined credential is told a peer is holding without being told which |
| `get_runtime_history` | Node | Current registration, compatible installed packages for this client and platform (id, label, version, SHA-256, size, signature state and whether currently bound), pin, schedule enablement, undo candidate and up to 32 changes. No arguments. Registration alone does not verify the on-disk file |
| `plan_runtime_change` | Node | Check target size, SHA-256, platform, network and role constraints. Supply `{"package_id":"local-rs"}` or `{"rollback":true}`. Returns `requires_stop`, `pinned_after` and dependency counts. Read only |
| `get_identity_monitor` | Workspace | N3 watch IDs, retained membership results, freshness, outstanding failures and history reviews |
| `get_inspection_source` | Workspace | Selected N3 reader, optional identity witness, candidates, and nodes that depend on the subject for inspection |
| `get_consensus_overview` | Workspace | Validator processes, dBFT threshold and observed height agreement for the selected managed private lab. Agreement does not establish actual signing |
| `get_audit_progress` | Workspace | Persisted cross-client sampling, pending catch-up, unresolved disagreements involving this node, monitoring policy and observation budget. A sample does not verify history before monitoring began |
| `list_chain_disputes` | Workspace | Up to 20 unresolved monitoring records involving this node, with historical evidence and the remaining height interval. Use `compare_chain_state` to recheck live data |
| `verify_route_view` | Workspace | Check an account balance, public transaction receipt or N3 governance through a guarded route. Supply `route`, `view` (`balance`, `governance` or `receipt`) and a public `subject`; never private material |
| `plan_route_handoff` | Workspace | Preview a guarded read route switch from this node to another replica. Read only: no live checks, publication, process or signer changes |
| `query_read_route` | Workspace | Read a named workspace route with public JSON-RPC parameters. Inspect assurance and witness before relying on results; guarded queries may advance verified checkpoints and journal mismatches |
| `get_route_incidents` | Workspace | Up to 128 unresolved response differences for a workspace route. Excludes RPC input and response payloads |
| `get_replica_report` | Workspace | Compare the saved N3 replica creation receipt with the current cache. This does not verify live state |
| `plan_verified_replica` | Workspace | Preview replay of cached N3 blocks into a fresh node. Read only: does not launch a process, create a node or change routing |

Workspace tools require an operator session or `admin_all`. A node-scoped
agent can see that the evidence came from an independent reader without
receiving the reader's name, ID or configuration. The reader's height and
signature evidence cannot establish the local node's sync progress or prove
which machine signed a block.

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_inspection_source","arguments":{}}}
```

Candidates have matching workspace network settings. The manager verifies
the network ID and genesis at binding time and checks the pinned values on
each inspection. A `source_mismatch` result rejects the new data and retains
the previous verified window. To change readers, use the confirmation flow
in chat or the operator CLI. These tools do not change the binding.

An optional `identity_witness` requires two distinct readers to agree on
network, genesis, height, block hash and complete membership sets for
the queried duties. The live identity tool checks all six duties. A
watch-only monitor checks just the watched duties. Neither the consensus
signature monitor nor transaction routing uses this second reader.
`paired` on a sample records successful cross-checking. On the monitor
it indicates the current setting. Do not infer a fresh sample from it.

`failure.dispute` can include `primary_height`, `witness_height`, `different`
and `unavailable`. A height difference does not establish a fork. A
same-block membership mismatch remains critical if a reader later goes
offline. Use `last_attempt` and, when present, `last_dispute` for the more
recent failure. Node-scoped results omit reader names and identifiers.

If both readers serve state roots, paired checks also require the roots at
the sampled height to match. `state_root_verified: false` means the report
cannot attest to that equality. An unresolved `state_mismatch` pins the
original block. A newer matching head alone cannot clear it. When
`last_attempt` is `state_pending`, recheck `failure.state_conflict_height`
on both readers. A separate four-second probe of same-height disputes
can populate `failure.dispute.trace`. Its `finding` distinguishes
`same_state`, `missing_root`, `different_state`, `different_block`,
`unstable` and `unavailable`. Treat `earliest_observed` as the earliest
difference within the probe window. `execution_fields` contains only
confirmed field differences.

Workspace callers can pass `{"admission":true}` to `get_block_cache` to
inspect the per-network witness and latest batch accepted by two nodes.
This option is exclusive with `verify` and `height`. A null `witness` allows
single-source appends. `latest` describes historical coverage even after
the operator clears the witness. Inspect `from`, `through`, and
`cross_client` before attributing independent verification to a height.
A confirmed conflict blocks the batch and records a dispute. Verify the
original range before switching routes.

For a workspace, call `get_block_cache` with `{"backfill":true}` alone to
read the supplemental verification progress. `through` is the last committed
height, `next` the next cached candidate, and `cached` the current cache tip.
An active `job` includes a fixed `target`, `target_hash`, `remaining`, reader
IDs and the most recent `failure`. A null job can mean completion or
cancellation. Compare `through` with the requested target. Background work
requires RPC monitoring. Changes require a confirmed local command.

Read `blocked` independently of `job`. If two readers agree but their
evidence contradicts the local cache, a workspace retains a hold for each
conflicting height on that N3 network. `conflict_heights` lists up to 64 in
ascending order. `first_conflict` contains the earliest outstanding original
observation. Its `local_hash`, `local_root`, `live_hash` and `live_root` are
historical evidence. A stopped job or a newer matching tip cannot resolve a
hold. Recovery requires a successful two-reader backfill of the affected
height with at least the original level of evidence.

`get_block_cache_review` overlays the earliest `network_conflict` and returns
`blocked: true` and `verified: false` even if individual samples pass.
`diagnose_node.cache_conflict` only contains the affected height, problem
category and agreement flag. The flag describes the initial observation.

Only the source node gets a `diagnose_node.cache_backfill` summary while
its task exists. `status` distinguishes `paused` monitoring, a `stopped`
source, an `unavailable` local target or progress record, `retrying` after a
failed attempt, `scheduled` work and a `finishing` job. A null `through`
indicates unavailable evidence. This projection omits identifiers, hashes
and failure text.

In `get_block_cache_review`, a `conflicting_records` issue indicates two
different retained state roots for the same block. Compare `expected_root`
(original), `rechecked_root` (supplement) and `actual_root` (live, if known).
Live agreement alone cannot resolve this discrepancy.

In `diagnose_node.progress`, heights are zero-based indexes. The configured
network comes from the selected node. On public N3, `network_identity` is
`matched` for this observation or `prior_match` for a continuous earlier
check with `prior_identity_age_seconds`. A local reading with no verified
network is `unverified`. A rejected or missing observation is `unavailable`.
`sample_age_seconds` measures the RPC sample separately from
`health.age_seconds`, which measures the saved verdict. When
`health.current` is false the verdict's state and advice are withheld.
The separate operator preview `node.diagnose` only renders the local
read-only plan. It performs no probe, model call or operation.

For N3, `diagnose_node.identity_monitor` summarizes the last accepted sample
and any unresolved failure without watch IDs or peer identifiers. Treat
`current: false` as historical evidence. A fresh sample can still contain
unknown memberships. The workspace tool `get_identity_monitor` also returns
the underlying report and detailed `failure.review` when available.

`failure.sample` identifies the outstanding alert. `failure.last_attempt`
describes the latest unsuccessful attempt. If a reader stops responding
after a confirmed history conflict, the critical alert persists. A higher
tip must still match the retained block at `anchor_height`. Cross-client
evidence is advisory, even when two live nodes agree with each other.

---

### Signer Relay Endpoints

The signer relay forwards transaction, consensus, EIP-191, and raw digest signatures to configured local-wallet, local-signer, or NeoOS custody services.

- `POST /signer/api/v1/sign/transaction`: Sign Neo N3 or Neo X transaction
- `POST /signer/api/v1/sign/consensus`: Sign Neo N3 dBFT consensus payload
- `POST /signer/api/v1/sign/eip191-fulfillment`: Sign Neo X EIP-191 personal message
- `POST /signer/api/v1/sign/raw`: Sign bounded raw hex digest payload
- `GET /signer/api/v1/keys/{id}`: Inspect signer key metadata without revealing private keys

---

## Headless CLI & JSON Automation Reference

The headless CLI and JSON automation reference, including installed runtime
changes, fleet and node lifecycle supervision, the P2P health probe, mempool
telemetry, configuration drift reconciliation, state checkpoints and readiness
probes, moved to [docs/AGENT_CLI.md](AGENT_CLI.md) with its JSON schemas and
the thresholds this build fixes.

`--export-backup` / `--export-backup-json` write a 0600 plaintext JSON workspace export, NOT encrypted — one pretty-printed `neonexus-backup-<unix>.json` file (not tar.gz, no passphrase). The checkpoint, validate and quarantined-restore commands are in that file.

---

## Error Handling Specification

HTTP API errors return a JSON object with a single descriptive `error` message:

```json
{
  "error": "Node test-node not found"
}
```

Two specialized surfaces use their own structured envelopes:
- **MCP (`/api/nodes/{id}/mcp`)**: JSON-RPC 2.0 `{ "jsonrpc": "2.0", "id": ..., "error": { "code": -32001, "message": "..." } }`. A body that is not JSON answers `400` with `-32700`; a JSON body that is not a request object, or one declaring another JSON-RPC revision, answers `400` with `-32600`; an unknown method answers `-32601`.
- **Signer Relay (`/signer/api/v1/*`)**: Refusal body `{ "allowed": false, "code": "...", "message": "..." }`.

### Common HTTP Status Codes

| Condition | HTTP Status | Description | Action |
|---|---|---|---|
| Missing / unknown node or key | 404 | Resource identifier not registered in workspace | Check `GET /api/fleet` or `--node-list` |
| Invalid query/body parameter | 400 | Unsupported `format` or `node_type` filter | Pass documented enum values |
| Unauthenticated API call | 401 | Missing or invalid Bearer token / session | Authenticate or mint token with `--create-api-token` |
| Scope or Origin denial | 403 | Token lacks permission/confinement or CSRF `Origin` mismatch | Check token scope (`read_fleet`, `read_readiness`, `admin_all`) |
| Oversized signer payload | 413 | Request payload exceeds 256 KiB (`MAX_REQUEST_BODY_BYTES`) | Reduce payload size |
| Login throttle triggered | 429 | Repeated failed logins triggered backoff (5s..=300s) | Wait and retry with valid token |
| Relay concurrency saturated | 503 | Signer relay permit semaphore exhausted | Retry with backoff |
