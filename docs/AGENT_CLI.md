# NeoNexus Headless CLI & JSON Automation Reference

**Version**: 4.4.0
**Last Updated**: December 13, 2026

Companion to [AGENT_API.md](AGENT_API.md), which documents the HTTP REST,
metrics, MCP and signer relay surfaces. Moved out of that file verbatim, apart
from one heading level, so both stay inside the maintenance-file line limit the
source-quality gate enforces.

---

Use the commands below for headless operations. Confirm the workspace and node before issuing a write.

## Installed runtime changes

```bash
neo-nexus --node-version-json neonexus.db NODE
neo-nexus --node-version-json neonexus.db NODE review
neo-nexus --node-version-json neonexus.db NODE plan PACKAGE_ID
neo-nexus --node-version-json neonexus.db NODE plan-rollback
neo-nexus --node-version-json neonexus.db NODE abandon-review
```

The first command reads history. The second returns `review` and `network_hold`. A null review indicates no stored online acceptance for this node. Check `active_witness` before interpreting a verified result. A null value means only local continuity was checked. `baseline.witness` preserves the original selection even if the operator later replaces an unavailable witness. Compare `checked_version` with `sequence` to identify a subsequent rebind. The last two commands verify a proposed target without switching it. Use `apply PACKAGE_ID` or `rollback` after the process has stopped. Both leave it stopped and retain the data directory. Check database compatibility before restarting. A rollback, downgrade or recovery pins that node against scheduled upgrades. The `pin` and `unpin` commands change this setting without stopping the node. The `abandon-review` command closes an acceptance that cannot complete: it keeps the evidence, releases the network hold, and never reports the runtime as verified. These CLI writes apply immediately. Browser chat requires a separate confirmation.

## Fleet & Node Lifecycle Supervision

### Query Fleet Status
```bash
cargo run -- --node-list-json /path/to/neonexus.db
```

### Query Single Node
```bash
cargo run -- --node-status-json /path/to/neonexus.db "node-01"
```

### Node Lifecycle Control
```bash
cargo run -- --node-start /path/to/neonexus.db "node-01"
cargo run -- --node-stop /path/to/neonexus.db "node-01"
cargo run -- --node-restart /path/to/neonexus.db "node-01"
```

---

## P2P Network Isolation & Health Probe

Probes peer connectivity and classifies network health for Neo N3 and Neo X nodes. Detects network isolation and insufficient peer density:

```bash
cargo run -- --peer-health-json 127.0.0.1:10332 neo-n3
cargo run -- --peer-health-json 127.0.0.1:8545 neo-x
```

**JSON Output Schema**:
```json
{
  "endpoint": "127.0.0.1:10332",
  "family": "neo-n3",
  "connected_count": 14,
  "unconnected_count": 3,
  "bad_count": 0,
  "connectivity": "healthy",
  "sample_peers": [
    {
      "address": "198.51.100.10",
      "port": 10333
    }
  ]
}
```

**Peer Health Status Classification (`connectivity`)**:
- `healthy`: Connected peers $= 3$ or more.
- `sparse`: Connected peers $1$ or $2$ (under-peered warning).
- `isolated`: Connected peers $= 0$ (critical network isolation alert).

These thresholds are fixed in this build — there is no `min_expected_peers`
setting to change them, so a three-node private network reads `sparse` on every
member. A reply this build cannot parse fails the command instead of counting as
zero peers: an unreadable node is not an isolated one.

---

## Mempool Depth & Congestion Telemetry

Inspects transaction pool depth and evaluates backlog congestion across Neo N3 and Neo X:

```bash
cargo run -- --mempool-status-json 127.0.0.1:10332 neo-n3
cargo run -- --mempool-status-json 127.0.0.1:8545 neo-x
```

**JSON Output Schema**:
```json
{
  "endpoint": "127.0.0.1:10332",
  "family": "neo-n3",
  "total_count": 97,
  "verified_count": 85,
  "unverified_count": 12,
  "congestion": "normal"
}
```

**Mempool Status Classification (`congestion`)**:
- `normal`: Total count $< 500$ transactions.
- `elevated`: Total count between $500$ and $2,000$ transactions.
- `congested`: Total count $> 2,000$ transactions.

A reply that carries no transaction list, or a count this build cannot parse,
fails the command rather than reporting an empty pool.

---

## Configuration Drift Detection & Reconciliation

Audits configuration divergence between disk files and workspace golden records, and performs atomic, zero-loss reconciliation with automated backups.

The golden record is the file a launch writes — duty, plugins, private-lab identity and the node's signer included — so a signer-bound node compares equal to the file its own start produced. A signing node whose backend or key cannot be resolved is refused with that reason; it is never compared against, or reconciled into, a configuration without its signer.

### Check Configuration Drift
```bash
cargo run -- --check-config-drift-json /path/to/neonexus.db "node-01" /path/to/config.json
```

**JSON Output Schema**:
```json
{
  "node_name": "node-01",
  "node_type": "neo-cli",
  "config_path": "/path/to/config.json",
  "status": "drifted",
  "differences": [
    {
      "category": "network",
      "detail": "P2P port changed from 10333 to 10334"
    }
  ],
  "expected_hash": "f6e5d4c3b2a1...",
  "actual_hash": "a1b2c3d4e5f6..."
}
```

### Reconcile Drifted Configuration
```bash
cargo run -- --reconcile-node-config-json /path/to/neonexus.db "node-01" /path/to/config.json
```

**JSON Output Schema**:
```json
{
  "node_name": "node-01",
  "config_path": "/path/to/config.json",
  "reconciled": true,
  "backup_path": "/path/to/config.json.drift-bak.1726135200",
  "bytes_written": 1420,
  "post_check_status": "in_sync"
}
```

---

## State Checkpoints, Quarantined Backup & Restore

### Export Workspace Backup
`--export-backup` / `--export-backup-json` write a 0600 plaintext JSON workspace export, NOT encrypted — one pretty-printed `neonexus-backup-<unix>.json` file (not tar.gz, no passphrase).
```bash
cargo run -- --export-backup-json /path/to/neonexus.db /path/to/backups
```

### Validate Backup Integrity & Manifest
```bash
cargo run -- --validate-backup-json /path/to/backups/neonexus-backup-1700000000.json
```

### Restore Backup (Zero-Trust Quarantined)
```bash
cargo run -- --import-backup-json /path/to/target.db /path/to/backups/neonexus-backup-1700000000.json
```

> 🛡️ **Quarantine Contract**: Restored nodes have their binary and execution arguments quarantined until explicitly rebound with `--node-rebind-runtime` to prevent unauthorized execution of untrusted paths.

---

## Workspace Readiness & Integrity Probes

### Workspace Readiness Check
Evaluates port conflicts across P2P, RPC, and sidecars, verifies runtime presence, and identifies configuration flaws. Configuration findings are computed against the file a launch would write for that node — its duty, lab identity and signer included — so a node whose signer route cannot be resolved is reported as such instead of being scored against a plain relaying render:
```bash
cargo run -- --workspace-readiness-json /path/to/neonexus.db
```

### Workspace Database Integrity
```bash
cargo run -- --workspace-integrity-json /path/to/neonexus.db
```
