# Changelog

All notable changes to NeoNexus are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

No unreleased changes.

## [4.5.0] - 2026-12-16

### Release highlights

- Group nodes by environment, owner and tags. Labels appear in the instance
  list, filter the fleet, and are returned by `/api/fleet` and `get_node_config`.
- Extend Hermes and MCP with the workspace resources operators already see:
  node inventory, runtime catalogues, wallets, plugins, snapshots, backups,
  alerts, federation probes, private labs, read routes, readiness, signer
  profiles and routes, audit trails and background jobs. Every console JSON-RPC
  call is journalled with bounded, redacted output.
- Write per-node procedures from the instance page or let a guest agent propose
  them for operator approval. Procedures can call only tools the agent holds,
  stay within budgets and instance confinement, report outcomes, and can be
  deleted after confirmation.
- Register or unregister the signing account as a Neo N3 governance candidate
  through the same simulated, reviewed and explicitly approved flow as transfers
  and votes.
- Manage signer backends from `/signer/backends` with live reload; remove
  installed plugin packages after confirmation; browse signed snapshot
  catalogues, apply a snapshot through a confirmation page, and forget a
  snapshot record; download verified backup archives and support bundles from
  the console.
- Create API tokens with an expiry, rotate secrets from the console or CLI,
  verify downloaded release packages in the console, and submit a reviewed
  headless transaction once with `--node-tx-submit-json`.
- Tune observation batch size and probe timeout on Settings. Out-of-range health
  and watchdog policies are refused with field-level reasons; unknown filters
  are refused; failed metadata reads are reported instead of being displayed as
  missing files, empty collections or clean stops.

### Upgrade notes

Stop the manager and supervised processes and back up the complete workspace
before first launch. This release migrates SQLite workspaces to schema 25.
Opening a workspace adds the `node_labels` and `hermes_skills` tables, records
node creation and update timestamps, clears invented agent versions on rows
that never heartbeated, enforces unique node names (duplicates are renamed and
journalled), and makes signer-key and wallet-profile leases exclusive in the
database (conflicting bindings are released and journalled). Keep the old
workspace copy for rollback. A portable inventory export omits chain data,
private lab wallets and read routes.

See the [feature checklist](README.md#feature-checklist) and
[roadmap](README.md#roadmap).

The full 4.5.0 entry list is kept in
[docs/CHANGELOG-archive-3.md](docs/CHANGELOG-archive-3.md).

## [4.4.0] - 2026-12-13

### Release highlights

- Manage nodes through English and Chinese chat commands, with optional local inference for intent recognition and incident analysis. Sensitive changes require operator confirmation.
- Create and restart one-, four- and seven-node neo-go labs. Check consensus participation, committee membership, role designations and historical evidence through independent readers.
- Replay cached N3 blocks into independent neo-go and neo-rs databases. New verified Rust replicas use the execution auditor role to retain full state and application logs.
- Compare block hashes, state roots and individual transaction outputs. Resume interrupted checks and keep protected operations on hold while confirmed output differences remain unresolved.
- Monitor NeoFS Storage and Inner Ring services, persist alert deliveries across restarts and gate scheduled upgrades on independent verification.
- Review and sign N3 transfers, votes and vote withdrawals or Neo X native GAS transfers with explicit approval. Keep transaction details and signing credentials out of model requests.
- Read-only RPC checks pace requests after throttling and identify affected nodes when evidence remains unavailable.

### Upgrade notes

Stop the manager and supervised processes. Back up the complete workspace before first launch. This release migrates SQLite workspaces to schema 21. Keep the old workspace copy for rollback. A portable inventory export omits chain data, private lab wallets and read routes. Existing neo-rs roles are unchanged. Retaining application logs on an auditor uses additional disk space.

See the [feature checklist](README.md#feature-checklist) and [roadmap](README.md#roadmap).

## Older releases

The full 4.4.0 entry list, and every earlier release, are kept in
[docs/CHANGELOG-archive.md](docs/CHANGELOG-archive.md) and
[docs/CHANGELOG-archive-2.md](docs/CHANGELOG-archive-2.md).