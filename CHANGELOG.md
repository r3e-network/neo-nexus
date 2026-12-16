# Changelog

All notable changes to NeoNexus are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- **Grouping labels reach the fleet API and every agent.** The instance list
  showed grouping labels but `/api/fleet`, which scripts and monitors poll, and
  the instance `get_node_config` tool did not, so a monitor or copilot could
  not see how an instance is grouped. Each fleet node now carries a `labels`
  object with environment, owner and tags (unset values null) and the endpoint
  answers 500 when labels cannot be read instead of reporting none;
  `get_node_config` returns the same object, reports a failed labels read as
  an error, and the OpenAPI schema names the field.
- **A node can be grouped by environment, owner and tags.** The Tags tab said
  "Environment: Production" for every node, testnet included, and named a cloud
  control plane that does not exist; nobody could set either value and the
  instance list had no grouping column. Each node now carries optional
  environment, owner and comma-separated tags (64 characters each for the first
  two, up to 16 tags of 32 characters) stored in a new `node_labels` table
  (schema version 24, created for existing workspaces on open and removed with
  the node). The Tags tab edits them through `POST /nodes/{id}/labels` and
  journals `node-updated`; the instance list shows a Labels column, builds
  environment and owner selects from stored values, and filters by tag. An
  invalid tag is refused without replacing stored labels, and matching ignores
  ASCII case.
- **The observation pass's size and timeout are now settings.** The sampling
  loop contacted at most four nodes per pass and waited three seconds per call,
  with no way to change either: on a fleet whose nodes were unreachable the
  worst pass was fixed at that cost. The Settings page's RPC health monitor
  panel now edits `max_nodes_per_tick` (1 to 32) and `probe_timeout_seconds`
  (1 to 30), stored with the workspace, read on every pass — a failed read
  skips the pass and journals the unreadable policy rather than running with
  numbers nobody chose — and included in workspace backups. Blank fields keep
  the stored value, so a script posting the older two-field form still works,
  and the hermes chain-progress tool reports the budget beside the monitor.
- **A registered snapshot can be forgotten.** A fast-sync snapshot manifest
  entered with the wrong digest, or pointing at a source that is gone, stayed in
  the inventory for the life of the database: there was no way to remove it.
  Every row now links to a confirmation page that says what is removed (the
  workspace record) and what is not (the source archive, any cached copy, a
  node's chain data), and the POST that follows forgets the record and journals
  `snapshot-removed`. Removing a record that is already gone is answered as not
  found rather than as a success.
- **An agent can read the workspace's own journal.** Every entry a monitor
  writes about a read the whole workspace shares — a read that failed, the
  recovery that followed, a policy change — carries no node, so the
  node-scoped journal tool never returned one: the agent could ask whether a
  read works right now, but not what happened. `get_workspace_events` reads
  them newest first, with an optional `kind` label, and an unknown label is
  refused rather than answered as an empty history. The repository filter
  gained `workspace_level_only`, so the query returns those entries instead
  of taking the newest rows and dropping most of them afterwards.
- **An agent can tell a quiet fleet from a fleet nobody is watching.** Every
  entry that says a monitoring read failed is written without a node, and the
  agent's journal tool is node-scoped, so none of them ever reached the model
  whose job is to watch the node: it read the last verdicts as current and
  reported a healthy node. `get_monitoring_health` answers one row per read
  the monitors hang off — whether that read works right now, and the newest
  entry saying it failed — and is offered to a credential confined to one
  instance, because it names no node. An entry records a moment rather than a
  state, so the two are kept apart, and a readable row says the read works
  rather than that a monitor is switched on.
- **An agent can ask its own node a read-only question the operator could
  already ask.** The node page has a JSON-RPC console bounded to a curated
  read-only allowlist, and a credential confined to one instance was offered
  three fixed probes and a diagnosis instead — so a model asked what a
  transaction says had nothing to read it with. `query_node_rpc` runs one
  method from that same allowlist against this node, refuses anything outside
  it by name before spending a request, journals every call as an agent
  console command, and returns the answer clipped to 16 KiB with the size of
  the whole answer named. The console history on the node page now says who
  asked, so an agent's query cannot pass for the operator's own.
- **An operator can write a procedure for a node, not only review the ones
  its agent proposes.** The skill model has always carried an operator origin
  and the instance panel has always rendered one, but nothing could write it:
  an operator who already knew the procedure they wanted had no way to record
  it. The instance page now carries a form that writes one. It is held to the
  same rules a proposal is held to — every step names a tool the agent
  credential issued for this instance may call and passes only arguments that
  tool accepts, and the name must be one this node does not already hold — and
  it lands `proposed`, so the review that switches on a proposal is the only
  thing that lets the agent follow it. The write is journalled as
  `operator-skill-authored`, a kind of its own so the writes of an operator
  never count against the hourly proposal budget of the agent.
- **A guest agent can propose reusable procedures, and an operator decides
  which ones it may follow.** The agent had a tool surface and nowhere to keep
  anything it learned: every diagnosis was rebuilt from scratch, and "let the
  agent improve itself" had no place to land. A skill is a stored procedure — an
  ordered list of calls to tools the agent already has — that the agent writes
  down with `propose_skill`, an operator enables on the instance page, and the
  agent reports on with `record_skill_outcome`. It grants nothing: each step is
  an ordinary tool call, so the autonomous-healing grant, a restart hold, the
  hourly budgets and instance confinement still apply when a step runs, and an
  agent can only ever write `proposed`. Every step must name a tool from the
  caller's own `tools/list` answer and pass only keys that tool's schema
  accepts — one catalogue now answers both questions, so a procedure cannot name
  something the agent was never handed — and the check runs again when an
  operator enables one, so a tool removed in a later build surfaces at review
  rather than at execution. Names are unique per node regardless of case,
  proposals and outcome reports carry their own hourly budgets counted from the
  journal, and `use_count`/`helped_count` only move while a skill is enabled.
  Five journal kinds record the life of one: `agent-skill-proposed`,
  `agent-skill-enabled`, `agent-skill-disabled`, `agent-skill-rejected` and
  `agent-skill-used`. Workspace schema 23 adds the `hermes_skills` table.
- **Register and unregister the signing account as a governance candidate.**
  Neo N3 governance was readable but not actionable from the workbench: the
  console showed candidates, the committee and the next validators, and could
  sign a vote, yet an operator running a validator had to leave the workbench to
  become a candidate. `注册候选人` / `register candidate` and `注销候选人` /
  `unregister candidate` now open the same reviewed, simulated and explicitly
  approved flow as a vote, from the assistant and through the `--node-tx-*` CLI
  intent. The candidate key must belong to the signing account, because the
  chain only accepts a candidate's own witness; a key the sender does not own is
  refused before a transaction is built, rather than signed into a call that
  could never succeed. The quote states the chain's candidate register price —
  1000 GAS by default, committee-adjustable, and already part of the simulated
  system fee — before an operator approves it, and says that neither call grants
  a validator or committee seat by itself.
- **Every console command is journalled, and no answer can flood the page.** The
  node's read-only JSON-RPC console acted on a node and left no trace. The
  Networking tab and `--node-rpc-json` now both write an `rpc-console-command`
  entry — the method, a bounded and redacted copy of the params, and either the
  answered size or the refusal — and the console lists the last eight. A rendered
  answer is clipped to its first 64 KiB on a character boundary and says how many
  bytes the node returned; the journal records the full size.
- **A downloaded release package can be verified from the console.** Checking a
  build's manifest, checksums, sizes, entry names, ZIP structure and — with a
  trusted Ed25519 key and a detached signature — its publisher was reachable only
  from the CLI. `/operations` now carries the form: a dist directory, its
  `.manifest.json` or its `.zip`, and optionally the key and signature. The answer
  is the verifier's own result, a verified package is journalled as
  `release-package-verified`, and a refusal leaves no entry claiming otherwise.
- **A published snapshot catalogue can be browsed, and an entry registered.** The
  loader, its requirement that a remote catalogue carry a detached Ed25519
  signature, and the compatibility filter had no surface to reach them, so
  registering a published snapshot meant typing nine fields including a
  64-character digest the catalogue already states. `/snapshots` now carries a
  browse form that lists what a catalogue offers for the focused node; Register
  posts the entry's own fields to the existing save handler. Loading writes nothing.

- **An installed plugin package can be removed.** Turning a plugin off leaves
  the assembly directory in place, so a package installed by mistake stayed on
  the node's disk for good. The Plugins page now links each installed package to
  a confirmation page that says what will be deleted and that it cannot be
  undone. Removal is refused while the node is running, while the plugin is
  still in the launch configuration, and while an install job for that node is
  in flight. Only the package's own directory goes, recomputed from the node's
  workspace and the plugin id. Journalled as `plugin-package-removed`.
- **`get_runtime_events` lets an agent read back its own actions.** It returns
  this instance's journal newest first (`limit` 1–100), redacted, and a confined
  credential does not receive another instance's id or name.
- **A signer backend route can be switched from the console.** `/signer/backends`
  now offers Use as console, Use as relay and their Clear buttons for the
  eligible backends, editing only the top-level route keys (comments kept),
  validating the opened registry before saving, reloading live and journalling
  `signer-route-changed` or naming a failed journal write in the flash.
### Changed

- **The maintenance documents were split instead of being left at the gate.**
  Three files sat within a few lines of the 1000-line maintenance limit the
  source-quality gate enforces, so the next documented round would have failed
  the build. The headless CLI and JSON automation reference moved verbatim to
  `docs/AGENT_CLI.md`; the oldest unreleased fixes moved to
  `docs/CHANGELOG-archive.md`, whose 4.0.0 and earlier entries moved to
  `docs/CHANGELOG-archive-legacy.md`; and the forty-seventh through forty-ninth
  closure entries moved to the register archive. The backup documentation gate
  now reads the new CLI reference as well.
- **Applying a fast-sync snapshot goes through a page that says what it will
  write.** The apply was a form on an inventory row: one click, nothing to read,
  and a rewrite of a node's chain data directory that cannot be undone. The row
  now links to a page naming the snapshot, the archive and the directory, and
  the POST that follows it is what writes. A running node, an unknown data
  directory, a snapshot that is not cached and verified and a cached file that is
  gone are refused on the page rather than offered a button the apply rejects.
- **The public readiness probe answers from a short window, off the async
  workers, with a deadline.** Anonymous `/ready` is polled every few seconds and
  one evaluation renders every node's expected configuration, so on a large
  fleet a burst of probes was an amplifier and a slow database left it hanging.
  The answer is now held for three seconds per server, the evaluation runs on a
  blocking thread, and one that does not finish in five seconds answers
  `503 unknown`. `/api/readiness` keeps the live path for an authorised caller.

- **A private Neo X node is no longer told a chain identity nothing computed.**
  The readiness readout passed a private network with a chain id, a block period
  and a validator count — numbers about a chain whose genesis NeoNexus refuses
  to generate, one a fallback the node may never have used, able to contradict
  the node's own `--networkid` in the same report. The check now repeats only
  what the arguments name, says the rest belongs to a chain spec it does not
  read, and is informational. Public networks are unchanged.
- **A neo-go node no longer offers a JSON-RPC switch that changes nothing.** The
  catalog listed the entry, the toggle wrote a row, and the page said the change
  would take effect on the next launch — but the generated YAML decides RPC from
  `rpc_port` alone, so that launch was identical. The row now states whether RPC
  is served and links to the port that decides it, and the repository, the console
  and the assistant refuse the switch and name the setting instead.

- **The alert preview builds from the form, not from the saved policy.** "Show
  what would be sent" read what was stored, so a new webhook URL, a different
  provider or a lower severity floor was answered with the old policy's request
  — and the one thing the preview exists to catch, a target that does not fit the
  provider, was exactly what it could not see. It now saves nothing, and says when
  a save with those values would be refused.

- **Enrolling a guest agent no longer grants it the right to restart a node on
  its own.** The editor's pre-checked box wrote an association with autonomous
  healing on, so creating a node handed a machine the authority to restart a
  validator — while provisioning a token on a node with no association built the
  same record and switched healing off, and the instance page presents the grant
  as a separate, louder decision. Every registration path now records the
  association with healing off; the instance page is the only place that grants
  it, and a grant already made survives an edit.
- **A guest agent's version is shown only when the agent reported one.** An
  agent that had never sent a heartbeat was stored and displayed as `0.5.0`, a
  version nothing had read, and a bare heartbeat overwrote a version the agent
  had actually reported. The column stays empty until a heartbeat carries one,
  the page says `version not reported`, and a heartbeat without a version leaves
  the last reported one alone. Schema 22 clears the rows that never heartbeat.
- **A credential scoped to several instances is confined to those instances.**
  A multi-instance grant was treated as unrestricted, so a token limited to two
  nodes could address any path the router adds later. It is now confined to the
  instances it names, and the refusal says which.
- **`take_snapshot` spends the journal budget every other changing tool spends.**
  Three workspace exports an hour, counted from the node's own journal so an
  operator's own exports count too. A stop or an export that fails is journalled
  as `agent-action-failed` instead of leaving no trace.

### Fixed

- **A historical backfill diagnostic now names why its snapshot could not be
  read.** The diagnostic folded `snapshot` into `None`, so a shared cache path
  that was not a regular file, an unreadable cache or a mismatched target all
  produced the same "cannot verify" notice. It now carries the reason — the
  underlying OS or database error, a wrong-kind cache path or a target hash
  mismatch — into the notice and actions shown to the operator and agent.
- **The instance details now show the chain data directory a node will use.**
  The details tab listed ports, binary and storage driver but never the resolved
  data directory, so a Neo X node with `--datadir` or a neo-go node with an
  external `--config-file` gave no hint where snapshots and backups would read
  or write. The resolved path is shown from the same helper snapshot apply uses;
  when an external config file decides the path and NeoNexus cannot read it, the
  row says so instead of guessing.
- **A backup import target that is not a regular file says so before opening.**
  `--import-backup` decided whether it was creating a database with
  `!db_path.is_file()`, so a directory or an uninspectable path was treated as a
  new database and failed later inside SQLite with a generic open error. The
  target is now classified first: a directory is named as not a regular file,
  an inspection failure carries its OS error, and only a missing path is
  reported as creating a new database.
- **Two replica path checks no longer fold a failed metadata read into a wrong
  answer.** The offline replay destination check and the verified replica
  publication check asked `Path::is_symlink()` / `is_dir()` / `try_exists()`, so a
  permission or I/O error was reported as an invalid node directory, an existing
  chain-data directory or an invalid replica path instead of naming the failed
  inspection. Both now classify missing, directory, file, symlink and other
  entries through one metadata result and propagate the OS error.
- **A config generation output path that cannot be inspected says so.**
  `--generate-node-config` asked `Path::is_dir()`, which reports false on a
  metadata error: a malformed or unreadable output path fell through to the
  writer and failed with the generic "failed to generate ... config" message.
  The generator now classifies the path first and names the inspection error;
  a missing path and a directory keep their existing behaviour.
- **Removing a plugin package checks its installation record before deleting
  anything.** The removal path folded a failed `list_plugin_installations` read
  into "no record", deleted the package from the node's `Plugins` tree, then
  failed to delete the unreadable record and left the managed upload archive
  behind without explaining the read failure. A failed record read now refuses
  the removal before touching the files and names the database error.
- **A neo-cli runtime-root check that cannot resolve a path no longer reports a
  mismatch.** `check_neo_cli_signing_runtime_root` fell back to the raw path
  when canonicalizing the binary or the node working directory failed, so a
  permission or malformed-path error on the node directory was rendered as
  "place a per-node neo-cli runtime" against a root that was never compared.
  An unresolvable binary or working directory now says it could not be
  resolved, and only a missing working directory keeps the uncanonicalized
  path for the normal comparison.
- **A headless signed transaction can be submitted once from the CLI.** The
  signing command printed `signed_transaction_base64` and stopped, so an
  operator working without the browser had to hand the transaction to another
  tool. `--node-tx-submit-json <db> <node> <intent.json> <approval-sha256>
  <confirmed-txid>` requires both the reviewed approval hash and the full
  transaction ID from the preview, simulates and signs the intent afresh,
  verifies the witness, expiry and node binding again, and sends one
  `sendrawtransaction` request through the same submission path as the
  assistant. It journals `transaction-submission` before and after the request,
  reports the node's own refusal reason, and leaves an unknown outcome as
  unknown rather than inviting a retry. The node page and transactions guide
  now name the command.
- **A shared block-cache path that cannot be inspected is no longer reported as
  no cache.** The block-cache helpers asked `Path::is_file()` and
  `Path::is_symlink()`, which turn a metadata error into `false`: a permission or
  I/O failure on `n3-blocks.sqlite3` was answered as "no cache" by replay, verify
  and replica creation, as "the shared cache is missing" in replica receipts,
  and as an unrecoverable "no local blocks to verify" by backfill — never
  retried. One classifier now separates missing, regular file, wrong kind and
  uninspectable paths, and the client database `CURRENT` checks distinguish an
  unreadable directory from an incomplete replay.
- **The second, unwired set of node metrics adapters is gone.**
  `src/metrics/prometheus/*_adapter.rs` carried five types implementing the
  supervisor traits, with hardcoded metrics URLs and sync-progress parsers that
  invented a mainnet target height and peer counts. Nothing constructed them —
  the live registry uses `src/supervisor/model/log_parsers.rs` and the
  observation layer supplies chain metrics — so they were only a second,
  fabricated answer waiting to be wired. The five files and their re-exports
  were removed, and a guard test keeps adapter implementations out of the
  exposition module.
- **A standalone private Neo X Geth node's chain id now comes from its own
  `--networkid` argument everywhere.** The readiness gate already required that
  flag on a private node, but the config generator and validator both still used
  a hard-coded `1230000` fallback and the chain identity readout said NeoNexus
  wrote a different id into the managed config — so the file, its validation
  and the client's launch argument disagreed. The generator, the validator and
  the readout now read the same trimmed `--networkid value` or
  `--networkid=value` argument, falling back to the profile or default only when
  no valid argument is present; public networks and neox-rs keep their existing
  ids.
- **A neo-cli signing node can place its per-node runtime tree from the console.**
  The readiness check refused a neo-cli consensus, oracle or state-validator node
  whose binary sat in a shared runtime directory, and told the operator to
  place a per-node runtime under the node working directory — with no control
  that could do it. The node's security tab now links a confirmation page that
  previews the copy, and its POST copies the runtime tree beside the current
  binary into the node's working directory, refuses symbolic links, missing
  role plugin assemblies and files that would mix runtime versions, keeps
  existing non-runtime files untouched, then points the node at the copy and
  journals `node-updated`. The shared runtime is never changed, and a node
  with a managed runtime change on record is refused because its launch checks
  the binary against the registered package.
- **A console lab launch-pack export keeps each validator's duty and wallet
  context.** The exporter rendered node configs from the routing profile alone,
  so a neo-go validator exported from the Private labs page lost its Consensus
  service section and lab wallet path. The request now carries each node's
  local lab wallet, and the exporter renders configs with the planned role and
  that wallet, keeping the signing configuration intact alongside the launch
  pack.
- **A private lab can export its launch pack, using the identity the lab was
  created with.** `PrivateNetworkDeploymentExporter::write` had no production
  caller, the lab template was not persisted, and the exporter derived the
  network magic from the template instead of the lab's stored identity. Lab
  creation now records its template beside the persisted magic; the Private
  labs page exports a launch pack from the stored members, roles, ports and
  committee keys into `private-networks/`, rejects running members, and
  journals `private-network-launch-pack-exported`; creation journals
  `private-network-materialized`.
- **A workspace backup carries alert routing scope without carrying the
  webhook credential.** The export whitelist omitted every alert routing
  setting, so restoring a workspace silently lost its provider, severity floor,
  timeout, kind filters, node scope and enabled flag. Those settings are now
  exported, while `alert_routing.webhook_url` is written blank — never the
  stored URL — and restore rejects an archive whose webhook setting carries a
  value, then clears any webhook already on the target workspace so restored
  events cannot go to an older destination. An enabled route without a URL is
  reported by the policy validation for the operator to finish.
- **A console-installed plugin no longer records an upload path that is
  deleted after the job.** The background installer removed the uploaded
  archive on success while the installation record and installed manifest kept
  naming it as `source_path`. A successful install keeps the archive in the
  workspace `plugin-uploads` directory; a failed one still cleans up, and a
  replaced or removed package removes its managed upload archive.
- **A runtime binary that cannot be inspected is no longer called not
  installed.** `make_executable` on Windows asked `Path::is_file()`, which
  reported a directory and a failed metadata read as a binary that was not
  installed. The check now classifies the metadata on every platform: a
  regular file proceeds, another existing kind is not a file, NotFound keeps
  the not-installed wording, and any other failure names the inspection error.
- **A signer sidecar binary candidate that cannot be inspected is no longer
  called missing from PATH.** `find_signer_binary_on_path` asked
  `candidate.is_file()`, which folds a metadata failure into false, so a
  permission refusal or malformed PATH entry was reported as binary not found.
  The lookup now returns a result: a regular file resolves, another kind and
  NotFound continue, and any other failure reports the candidate and reason.
- **A log read that fails is no longer treated as an empty collection round.**
  The collector discarded the result of `read_range` with `.ok()`, so a
  permission refusal or I/O failure became "nothing new" with no warning. The
  range read now carries the log path in its error, and only a NotFound in the
  chain is still read as the file having vanished; any other failure reaches
  the collector's per-node warning.
- **A log whose metadata cannot be read is no longer treated as missing by
  the log collector.** `collect_single_node_logs` asked
  `fs::metadata(log_path).ok()`, so a permission refusal or I/O error read as
  a log that does not exist and its observations stalled with no warning. Only
  NotFound now means there is no log to tail; any other failure is returned
  and reported through the per-node log-collection warning.
- **A temporary artifact name held by a dangling link is cleaned up too.** The
  `discard` helper asked `Path::exists()` before removing each staged temporary
  file, which answers false for a dangling link, so cleanup left the link
  behind. It now removes the temporary name directly and ignores absence, with
  no pre-check to misread.
- **A support bundle log entry no longer calls an uninspectable log absent.**
  The unreadable-log entry asked `Path::exists()`, which answers false for a
  metadata failure as well as for a missing path. The diagnosis now reports
  `exists` as `null` when the filesystem cannot be inspected, `true` or `false`
  only when the path was actually checked, and the readable case keeps its
  confirmed answer.
- **A release binary that cannot be inspected after canonicalization is no
  longer called a non-file.** `resolve_binary_path` asked `is_file()` on the
  resolved binary, folding a metadata failure and a removal race into the same
  not-a-file refusal. The check now classifies the metadata: a regular file
  proceeds, another existing kind is not a file, NotFound says the binary was
  not found, and any other failure names the inspection error.
- **A cached snapshot that cannot be inspected after canonicalization is no
  longer called a non-file.** `FastSyncSnapshotManager::verify` asked `is_file()`
  on the resolved cached path, folding a metadata failure and a removal race
  into the same not-a-file refusal. The check now classifies the metadata: a
  regular file proceeds, another existing kind is not a file, NotFound says
  the file is no longer on disk, and any other failure names the inspection
  error.
- **A runtime or snapshot source that cannot be inspected after
  canonicalization is no longer called a non-file.** Both `verified_source_path`
  helpers asked `is_file()` on the resolved path, folding a metadata failure or
  a removal race into the same not-a-file refusal. The check now classifies the
  metadata: a regular file proceeds, another existing kind is not a file,
  NotFound says the source was not found, and any other failure names the
  inspection error.
- **A plugin package path that cannot be inspected after canonicalization is
  no longer called a non-file.** `verified_plugin_source` asked `is_file()`
  after resolving the path, which folded a metadata failure and a removal race
  into the same not-a-file refusal. The check now classifies the metadata:
  a regular file proceeds, another existing kind is not a file, NotFound says
  the source was not found, and any other failure names the inspection error.
- **A release package input that cannot be inspected is no longer called a
  wrong kind of input.** `resolve_release_manifest` asked `Path::is_dir()`
  before deciding whether the input was a dist directory, manifest or archive,
  so a malformed or unreadable path fell through to the generic must-be-a-dist
  message. The input is now classified with `fs::metadata`: a directory is
  resolved as before, an existing non-directory keeps the extension checks,
  absence keeps the existing path checks, and any other failure stops
  verification naming the input and reason.
- **A configuration reconciliation no longer overwrites a drifted config
  without a backup when the file cannot be inspected.** The backup branch
  asked `Path::exists()` about the config before saving the copy, so a metadata
  failure that was not absence skipped the backup and let the atomic write
  proceed. Only NotFound now means there is nothing to copy; an existing file
  is backed up, and any other metadata failure stops the reconcile naming the
  path and reason.
- **A publish target that changed while a file set was staged is inspected
  again instead of tested with `Path::exists()`.** `publish_one` asked
  `exists()` before moving an existing file aside, so a symbolic link planted
  after the preflight check — including a dangling one — read as nothing there
  and was replaced, and a metadata failure could publish over a name nobody
  inspected. The publish step now classifies the destination with
  `symlink_metadata`: a regular file is moved aside, absence proceeds, a link
  or other non-file is refused as not a regular file, and any other failure
  stops the publish naming the path and reason.
- **A snapshot import no longer treats a dangling link at its target or
  temporary name as free.** The archive entry writer checked both names with
  `Path::exists()`, so a dangling link read as nothing there: the target link
  could be replaced after the entry was written, and a link at the temporary
  name was followed by `File::create`, writing the entry where the link pointed.
  The temporary entry is now removed after an explicit metadata read and created
  with `create_new`, and the target is checked with `symlink_metadata`: an
  existing entry, link included, is refused as already present, absence
  proceeds, and any other failure stops the import naming the path and reason.
- **A support bundle entry that cannot be inspected is no longer quietly left
  out of the archive.** The archive writer asked `Path::is_dir()` and
  `Path::is_file()` about each entry, so a metadata failure read as neither and
  the file vanished from the `.zip` with no warning. Entries are now classified
  from one metadata read: directories recurse, regular files are added, other
  kinds and entries that vanished are skipped, and any other failure stops the
  archive naming the path and the reason.
- **A backup file that cannot be inspected is no longer skipped when finding
  the latest workspace backup.** The backup directory scan asked
  `Path::is_file()` about each entry, which reports false for a metadata failure
  as well as for a directory, so an unreadable newer backup fell out of the
  scan and an older one could be offered as the latest. A present regular file
  is still listed, directories and NotFound entries are still skipped, and any
  other failure now stops the scan naming the path and the reason.
- **A workspace backup name that cannot be inspected is no longer handed out as
  free.** The workspace exporter asked `Path::exists()` about the candidate
  backup file for the base name and each sequence number, so a metadata failure
  other than absence — and a dangling link — read as an empty slot. Only
  NotFound now counts as a free name; any present entry, link included, is
  occupied, and any other failure stops the export naming the path and reason.
- **A support bundle name that cannot be inspected is no longer handed out as
  free.** The bundle exporter asked `Path::exists()` about each candidate
  directory and archive, which reports false both for a failed stat and for a
  dangling link. Only NotFound now counts as a free name; any present entry,
  link included, is occupied, and any other failure stops the export naming the
  path and the reason.
- **A CI workflow path that cannot be inspected is no longer called missing.**
  The CI policy check asked `Path::is_file()` about the workflow it was handed,
  so a permission refusal or a malformed path produced the same message as a
  mistyped path, and a directory was called absent too. It now reads the
  metadata once: a file is checked, a directory or other non-file says it is
  not a regular file, absence keeps the does-not-exist wording, and any other
  failure says the path could not be inspected and names the reason.
- **A backup name whose directory cannot be inspected is no longer handed out
  as free.** The shared backup-name allocator asked `Path::exists()` about each
  candidate beside the config, so a metadata failure that was not absence read
  as an empty slot — potentially overwriting an existing backup or failing
  later with no hint that the name was never checked. Only NotFound now counts
  as free; a failed inspection is returned as an error naming the path and the
  reason, for both drift reconciliation and the headless generator.
- **A neo-cli plugin assembly that cannot be inspected is no longer called not
  installed.** The signing-runtime root check matched `symlink_metadata` with
  `Err(_)`, so a permission refusal or a malformed path produced the same
  message as an assembly that is not there — both in the read-only check and
  when preparing a launch. Only absence now says the assembly is not installed;
  any other stat failure says it could not be inspected and names the reason,
  while a directory or link keeps its regular-file message.
- **A NeoFS service path that cannot be inspected is no longer called missing
  or not regular.** Loading a NeoFS deployment checked its config, wallet and
  program with `symlink_metadata(...).is_ok_and(...)`, so a path the OS refused
  to inspect — a malformed path, or a permission refusal — produced the same
  message as a file that is absent or is a directory. Each case now has its own
  wording: absence says the path is missing, a directory or other non-file says
  it is not a regular file, and an inspection failure names the reason. All
  three name the path that failed.
- **A wrapper runtime no longer stands in for a wrapped path that cannot be
  inspected.** The smoke test looked for the wrapped runtime with
  `Path::is_file()`, so a malformed or unreadable argument was skipped and the
  wrapper executable was hashed and reported as the verified runtime binary. A
  failed inspection is now remembered, a later readable argument still wins,
  and with none the evidence is unavailable and names the path that could not
  be inspected.
- **A failed launch-pack file or directory check now says what it found.**
  Validation checks for node configs, scripts, sidecar wallets and the wallet
  provisioning documents answered a failure with the bare path, whether the
  path was absent, was a directory where a file belonged or could not be read.
  File and directory checks now distinguish an absent path, the wrong kind and
  a failed inspection with the reason; passing checks keep the path they
  printed.
- **A preflight binary path that cannot be inspected is no longer called
  missing.** The runtime preflight asked `Path::exists()` about a binary that
  did not resolve, so a permission error or a malformed path was reported as
  not found or not found on PATH. Only absence now reads as not found, a path
  that exists but is not a file keeps its wording, and an inspection failure
  names the reason.
- **A configuration path that cannot be inspected is no longer called
  missing.** Drift detection asked `Path::exists()` about the node config and
  each neo-cli sidecar, so a permission error or a malformed path was answered
  as an absent configuration file or a missing plugin sidecar. Absence alone
  now produces those reports; any other metadata failure is returned as an
  error naming the path and the reason, and reconciliation refuses before
  touching any file.
- **A sidecar binary path that cannot be inspected is no longer called
  missing.** The private-network launch-pack validator asked `Path::exists()`
  and `is_file()` about each committee signer's binary, which answer false
  both for an absent path and for a path whose metadata cannot be read or is
  malformed, so an inspection failure printed `sidecar binary missing`. It now
  reads the metadata once, keeps the missing message for absence alone,
  reports a directory as not a file, names the reason when inspection fails,
  and decides executable permissions from the same metadata.
- **A plugin, runtime or snapshot source that cannot be inspected is no longer
  called missing.** The plugin and runtime package checks and snapshot source
  and cached-file checks asked `canonicalize()`, and every failure was reported
  as the path not being found or no longer being on disk — including a path the
  host refused to inspect and one that was never well-formed. A failure other
  than absence now says the path could not be inspected and carries the reason,
  while a genuinely absent path keeps its existing message.

- **A release package path or backup location of the wrong kind is no longer
  called missing.** The release verifier, sidecar manifest lookup and backup
  discovery asked `is_file()` or `is_dir()`, which answer false both for an
  absent path and for a directory, a file or a path whose metadata cannot be
  read. Release sidecar manifests, archives, checksums and detached signatures
  now say whether they are absent, not a regular file or could not be
  inspected, and `WorkspaceBackupImporter::latest_backup_path` refuses a backup
  location that is not a directory instead of answering that no backup exists.

- **A transaction intent path of the wrong kind is no longer called missing.**
  The CLI transaction preview, check and sign commands asked `is_file()` about
  the intent file, which answers false for a directory or an unreadable path
  just as for an absent one, so pointing `--node-tx-preview-json` at a folder
  sent the operator to look for a missing file. They now use the shared
  workspace file check and say whether the path is absent, not a regular file
  or could not be inspected.

- **The backup page no longer calls an export path of the wrong kind no
  export yet.** The page asked `is_dir()` on the workspace export directory,
  which answers false both for a directory that does not exist yet and for a
  file sitting where the export directory belongs or a path whose metadata
  cannot be read — so a blocked export path was described as a workspace that
  had never been backed up, with a button that could only fail. The page now
  separates absent, directory, not a directory and unreadable; only absence
  reads as no export yet, a wrong kind or unreadable path is reported as what
  was found and what clears it, and the restore panel stays available.

- **A workspace command no longer calls a directory or an unreadable path a
  missing database.** The CLI's workspace commands asked `is_file()` whether
  `neonexus.db` (or the node config given to `--validate-node-config`) was
  there, which answers false both for an absent path and for one that exists as
  a directory or whose metadata cannot be read — so pointing a command at a
  folder sent the operator looking for a typo, and an unreadable file was
  called missing. A shared check now reports absence, a path that is not a
  regular file and a failed inspection separately, and every workspace command,
  config export, backup export, reports, API token command, wallet import,
  drift check and node-config validation use it.

- **A runtime record whose path is a directory or unreadable no longer reads as
  missing on disk.** The runtimes table, its tiles and the removal confirmation
  all asked `binary_path.is_file()`, which answers false both for an absent path
  and for one that exists as a directory or whose metadata cannot be read — so a
  directory at the recorded path was counted as gone and the page invited an
  operator to remove a record over a package that might still be there. A
  `RuntimeBinaryState` now separates present, missing, wrong kind and unreadable;
  the badge, tile counts and confirmation page say which one they found.

- **A plugin install whose record cannot be saved no longer leaves files no
  record names — or replaces the package it was meant to supersede.** The
  browser job published the new tree and then wrote the installation row, so a
  failed write left the package on disk and, over an existing plugin, the
  previous version already deleted. The installer now keeps the previous
  directory until a caller-supplied commit succeeds: a failed commit removes
  the new tree, puts the previous package back (or leaves nothing installed)
  and reports which of those happened, while a successful one discards the
  backup as before.

- **A node started while a plugin package was unpacked no longer receives the
  package.** The browser upload job re-read the node once before hashing and
  unpacking the archive, and nothing checked it again until the staged tree
  replaced the plugin directory — so a node started in that window got the
  plugin written under it. The installer now calls a caller-supplied guard once
  the package is staged and before the publish replaces anything; the job
  re-reads the node there and refuses when it is no longer stopped and settled,
  removes the staging tree and leaves any installed package untouched, and the
  job fails with `nothing was published` instead of recording an installation.

- **A failed workspace integrity check now says what failed.** `POST
  /operations/integrity-check` reported only the counts — "X table(s) and Y
  index(es) checked, Z foreign-key violation(s)" — so the one screen an
  operator opens to learn whether the database is damaged never named the
  missing table, column, index or schema version. The failure message now
  appends the report's failure reasons, and the checker stops calling a path
  that exists but is not a regular file a database that "does not exist".

- **A plugin record no longer calls a path of the wrong kind "files missing".**
  The installed badge on the Plugins page and the node configuration tab
  answered with `is_dir() && is_file()`, which returns `false` both for a path
  that is absent and for one that is there but a different kind, or whose
  metadata cannot be read. A package directory replaced by a plain file, a
  manifest path that is a directory, or a check refused by permissions all
  read as "record only — files missing". The check now separates installed,
  missing, wrong kind and unreadable, naming the path kind and the error, and
  both surfaces say what was actually found.

- **A restore no longer gives one port to two nodes.** The archive validates
  ports among its own nodes, but a restore keeps the nodes the archive does
  not name, and both the node editor and the network update path require ports
  to be unique across the whole workspace. Restoring over a target that already
  held a node on the same port inserted a second node on it and left the
  workspace with two listeners that later probes and launches could not tell
  apart. The restore transaction now compares the ports the archive claims with
  every node it does not replace and refuses the import, naming both nodes and
  the port; ports held by nodes the archive does replace do not count, so two
  restored nodes may still swap ports.

- **An archive of nodes with RPC disabled no longer fails its own validator.**
  A node records port `0` when RPC is switched off, and two such nodes both
  carry it. The backup validator inserted every RPC port into its uniqueness
  map, so the second node failed with `duplicate backup node port 0`: a
  workspace with two RPC-disabled nodes could neither check nor restore the
  archive it had just exported. Zero ports are now skipped, as the node editor
  and the network update path already do; a zero P2P or WebSocket port is
  still refused by the per-node config check.

- **A shutdown that cannot read a node row no longer reports a clean stop.**
  `shutdown_owned` stopped the process this workbench owned and then read the
  node row to settle it to `Stopped`; when that read failed the error was
  dropped, the failure list stayed empty and shutdown returned success while
  the row could still name that process as running. The row is now read in a
  `match`, so a failure is recorded against the node id and shutdown reports
  the row it could not settle, while the process it owned is still stopped.

- **A skill step the dispatcher would refuse is no longer stored or called**
  **runnable.** Schema validation accepted steps whose arguments the tool then
  rejects: an event kind label this build does not know, an RPC method outside
  the read-only console allowlist, and a runtime-change plan with neither or
  both of `package_id` and `rollback`. Proposal, the list the agent reads, the
  instance panel and the enable gate now refuse or block those steps, so the
  failure surfaces at review rather than at execution.
- **A stored skill that breaks the shape rules is no longer called runnable**
  **or enabled.** The shape rules — at least one step, at most eight, bounded
  notes — were checked only when a skill was written, while the list the agent
  reads and the review gate that switches a skill on re-ran only the step
  catalogue check. A row written by an older build or repaired in the database
  with no steps was listed as runnable and could be enabled. The list, the
  instance panel and the enable gate now re-check the shape first.
- **A busy journal can no longer reset an agent action budget.** The hourly
  breaker for restarts, starts, stops, smoke tests and skill proposals and
  outcome reports counted matching events from the newest 500 rows of the
  node's journal, whatever their kind. A node that logged heavily — including
  the `AgentActionRefused` entry each refused attempt writes — pushed its own
  counted actions out of that window, so the breaker read zero and let the
  next action through with no operator involved. Each counted kind is now
  queried by kind, so unrelated entries cannot evict it.
- **A cached snapshot path that is not a regular file no longer reads as a**
  **missing file.** The snapshot inventory, the apply confirmation and the
  unapplicable reason asked `Path::is_file()`, so a cached path holding a
  directory — or one whose metadata could not be read — printed "The cached
  file is no longer on disk", and the apply page refused with "Cache the
  snapshot again first" while the row offered no Cache control once a cache
  path was recorded. The path is now classified as missing, not a regular
  file, or unreadable; the row and the confirmation say which one it found,
  and a missing cached file gets its Download and Cache controls back.
- **The live chain probe no longer calls an unreadable signing key an absent**
  **one.** `maybe_probe_live_chain` asked the signer registry for the node's
  public key and folded every failure into `None`, so a node whose bound
  backend was missing from this build's registry — or whose private lab
  profile could not be read — got a "No node key" badge and a designation
  summary saying it had no key to compare, while the instance page beside it
  reported the backend as unavailable. The probe now distinguishes a key that
  is absent from one that could not be read: the governance line warns that
  standing is unknown and names why, the designation badge reads "Key not
  read", and the summary says whether the node is among the designated keys
  was not checked. A local signer's configured key is still read as before.
- **The security tab no longer presents an unreadable lab profile as an**
  **ordinary node.** `render_tab_security` matched the stored record with
  `if let Ok(Some(profile))`, so a lab membership that failed to parse or read
  fell through to the public posture, which states "No duty assigned" and
  offers signer and wallet binding controls — the opposite of a lab member,
  where external wallets and signer bindings are disabled. The read failure
  now renders the tab's own "could not be read" panel and keeps the Hermes
  card.
- **A plugin install whose rollback failed no longer hides where the old**
  **package went.** Replacing a plugin directory moves the existing one aside,
  publishes the new one, and puts the old one back if the publish fails — but
  that restore was `let _ = fs::rename(..)`: when it failed too, the error
  named only the publish, so the operator found the plugin directory gone
  with nothing saying it was still on disk under the backup name. The failure
  now reports whether the previous package was put back, or that it could not
  be and names the backup path holding it.
- **Two confirmation pages no longer call an unreadable path an absent one.**
  The snapshot apply confirmation read the node's data directory with
  `read_dir(..).map(..).ok()` and the plugin removal confirmation stat'ed the
  package directory with `.is_ok()`. Both folded every failure into "it is
  not there yet": the snapshot page told the operator the apply would create
  the directory, and the plugin page said the removal would be refused rather
  than reported as done, when the truth was that the path could not be read.
  Only `NotFound` says the directory is absent now; any other error is shown
  with its message, so neither page claims a state it did not read.
- **An identity history review no longer vanishes when its peer reads fail.**
  The review that looks for a second node to re-check a conflicting block hash
  read the lab membership and the fleet with `.ok()?`. An unreadable
  `lab_members` or node list therefore discarded a review already recorded
  for the conflict and reported the situation as one with no independent peer
  to try, with no trace of the read that failed. The review pass now fails
  with the read named instead: the check is not recorded from the broken read,
  the background loop logs the failed check, and a manual run reports it.
- **A block-cache review no longer drops its corroboration when a read fails.**
  The peer chosen to corroborate an issue comes from `lab_members` and the
  fleet, and both reads were folded into "no peer": an unreadable lab
  membership or node list saved a review with no corroboration, which reads
  as if every other live node had been considered and none could help. The
  review pass now fails with the read named, so the background loop journals
  that this pass did not complete and keeps the previous record, and a manual
  run reports the failure instead of a review without the advisory.
- **An unreadable lab membership no longer reads as "no labs" on the fleet
  health board.** The evaluation read the expected peer count per lab node
  with a fallback to an empty map, so a lab table this build could not decode
  gave every node an unknown expectation — and the classifier then treated a
  solitary lab node (which should have no peers) like one that should, raising
  a false "nobody to talk to" verdict for a node working as configured. The
  round now stops and journals that a read the verdict depends on failed, like
  it already did for the stored verdicts, and writes no verdict from it.
- **Two controls no longer report a failed read as something that is not
  there.** The binary probe flashed "node not found" for any failure to load
  the node, including a workspace read that failed, so the operator went
  looking for a node that was still registered. The wallet import form reported
  every path it could not resolve as "wallet file not found" — including
  permission and resolution failures — and now says the path could not be read
  with the system's reason. A genuinely missing file and a genuinely missing
  node still say so.
- **The RPC console and the delete confirmation no longer call a node missing
  when the fleet could not be read.** The console looked the node up through a
  fleet read whose failure it folded into "no node", and told the operator the
  node was not found instead of naming the read error. The delete confirmation
  did the same, dropping a failed read into a bare redirect to the fleet with
  no explanation. Both now refuse the request and name the failed fleet read;
  the node is left untouched.
- **A delete refused because the fleet could not be read no longer says the
  node was not found.** The handler looked the node up through a fleet read
  that failed, folded the error into "no node", and flashed that the node was
  not found — when the node was there, nothing had been deleted, and the
  operator could not tell a failed read from a stale bookmark. It now reports
  the failed read and leaves the node untouched.
- **The journal filter no longer drops the kinds or nodes it could not read.**
  The kind list is built from the events that have occurred and the node list
  from the fleet; a failed read of either fell back to an empty list, so the
  filter silently offered only "All kinds" or "All nodes" while the journal
  kept showing entries. An operator could not tell a quiet workspace from a
  broken filter. Both reads are now answered, and a failure reports that the
  journal could not be loaded instead of rendering the filter without them.
- **The instance page no longer hides a console history or plugin state it
  could not read.** The console history fell back to an empty list when its
  read failed, so the panel that names who ran the last commands — the operator
  or the agent — simply vanished, looking like no command had ever run; it now
  says the history could not be read. The plugin state fell back to an empty
  list too, and the generated config, the drift check and the plugin toggles
  described a node with every plugin off; the page now fails like it already
  did for the duty, the signer lease and the guest agent.
- **The node editor no longer renders stored settings it could not read as
  none.** The duty, plugin state, signer lease and guest agent the edit form
  shows each fell back to an empty value when its read failed: every plugin
  came back unticked, both signer boxes blank, the duty back to the default
  preset and the guest agent unticked. The form is the whole submitted state —
  an unticked plugin is saved as disabled and a blank signer pair is read as a
  release — so saving it after changing only the name wrote those defaults over
  the stored settings. The edit form and the clone form now read each setting
  with a named cause and refuse to render when one fails. The duty gate on save
  no longer treats a failed read of the stored duty as no duty either.
- **The node editor no longer validates a draft against an empty fleet.** Its
  context and its save path read the fleet and fell back to an empty list when
  the read failed: a name already in use, a port already taken and an instance
  that exists all went unchecked, and the edit page answered that the node did
  not exist while dropping the form. Both now refuse the read failure with a
  page that names it. The same read was behind the runtime list and the signer
  leases the editor offers, which fell back to empty as well.
- **An API key page no longer claims there are no other credentials.** After
  creating a key the page re-reads the inventory and fell back to an empty list
  when the read failed, showing an empty table beside the one secret. The
  secret is shown only once, so the page still renders — and says the inventory
  could not be read instead of listing nothing.
- **The automatic upgrade probe now says when it cannot read its policy.**
  The whole pass hangs off one read of the upgrade policy: no schedule is
  evaluated and no upgrade runs, while the Settings page keeps showing the
  schedule the workspace holds. A failed read wrote one log line a second, for
  as long as the read stayed broken, and nothing in the journal — so an
  operator could not tell a schedule that was not due from one that was not
  being evaluated. The probe now writes one `runtime-upgrade-policy-unreadable`
  entry per outage, and one information entry when the read works again.
  `get_monitoring_health` answers this read too.
- **A round that could not read the watched nodes now says it scheduled no
  identity check.** The identity monitor hangs its whole scheduling pass off one
  read of the watched nodes: no node is scheduled, none is pruned, and the
  retained membership results keep answering the identity questions an agent
  asks as if they were current. A failed read returned with a log line and
  nothing else. The round now writes one `identity-targets-unreadable` entry per
  outage naming what did not run, and one information entry when the read works
  again. `get_monitoring_health` answers this read too.
- **A monitor that recovers now says so.** Every read whose failure is
  journalled — the watchdog restart policy, the RPC health monitor policy, the
  stored node health, the recorded node duties, the registered NeoFS services,
  the historical recheck jobs and the private lab membership — wrote an entry
  when it started failing and nothing when it worked again, and two of the
  seven wrote no log line either. An outage that had ended read exactly like
  one still running, so nobody reading the journal could tell a broken monitor
  from a recovered one. Each now writes one information entry per recovery,
  naming what resumes. A recovery is not an alert: it does not page, and it
  does not resolve an alert the failure raised.
- **A round that could not read the recorded node duties now says it judged
  no validator.** The validator view and the consensus witness schedule both
  hang off one read of the duty table, and a failed read returned without a
  word: no consensus health entry was written, no node was offered to the
  advisor, and nothing in the journal distinguished that from a fleet whose
  validators had nothing to report. The round now writes one
  `node-roles-unreadable` entry per outage naming what did not run, and
  resumes quietly once the table can be read again. The stored verdicts are
  read again in the same pass, and when that read fails the evaluation that
  ran moments earlier has already journalled it, so no second entry is
  written for one failure.
- **A chain comparison round that could not read the private lab membership
  now says it started nothing.** The scheduling pass and the per-wake pass
  that starts a comparison both hang off one read of the lab membership
  table, and a failed read returned without a word: no pair was scheduled, no
  unfinished pair was retried, and nothing in the journal distinguished that
  from a fleet with nothing to compare. The audit progress and chain dispute
  answers kept coming from records nothing was refreshing, and the compare
  page still promised that monitoring retries missing evidence automatically.
  The round now writes one `lab-groups-unreadable` entry per outage naming
  what did not run, and resumes quietly once the table can be read again.
- **Two monitors that could not read their target list now say they ran
  nothing.** The NeoFS monitor and the historical recheck monitor each hang
  their whole round off one read — the registered services, the job list —
  and a failed read returned in silence. A NeoFS service whose readings had
  stopped looked exactly like one with nothing to report, and a recheck job
  whose progress had stopped looked exactly like one that was waiting. Each
  now journals one entry per failure naming what did not run, and resumes
  quietly once the list can be read again. The sibling that follows the
  block cache already logged its own unreadable source list.
- **A round that could not read the fleet's verdicts now says it judged
  nothing.** Every surface reads the stored node health back as current,
  and a failed read used to end the evaluation in silence: no node was
  judged, no verdict was stored, and the console kept showing whatever it
  last believed. The read is refused rather than defaulted on purpose — a
  workspace written by a newer build may hold a state this one has never
  heard of — so the failure is a real one and now has a voice. The
  evaluation answers with what it read, the caller journals one
  `node-health-unreadable` entry per failure naming what did not run, and
  the quorum view is skipped rather than handed an empty history. The
  block cache, identity and chain comparisons that read no verdict keep
  running.
- **An observation pass that could not read its policy now says it ran
  nothing.** The RPC health monitor policy gates the whole pass — sampling, the
  fleet health verdict, the block cache, the NeoFS and backfill monitors and the
  consistency checks — and a failed read returned in silence, so the console kept
  showing the last values as if they were current and nothing anywhere said the
  loop had stopped. It now logs and journals one
  `rpc-health-monitor-policy-unreadable` entry per failure, not one per second,
  naming what did not run; a pass that reads its policy again resumes quietly.
- **A copilot can read whether the console still counts it as alive.** The
  instance page, the fleet list and the agent status endpoint all decide whether
  an agent is alive, and no tool told the agent itself: `get_node_config`
  reported the version a heartbeat carried and not the heartbeat, so a copilot
  could not tell a current enrolment from one the operator had been looking at as
  stale for days. `hermes_copilot` now carries `last_heartbeat_unix` and
  `is_alive`, and the tool description names them; an agent that never sent a
  beat reports null rather than a beat this console invented.
- **A lab member that fails to start is journalled as a failed start.** Starting
  a private lab called the bare launch and folded every failure into one flash
  line naming the lab, so a validator that never came up left nothing in its own
  journal: an operator or a copilot reading that node later saw no failed start,
  and no alert ever routed. The lab path now writes the same operator trail as the
  node page, the batch bar and the chat.
- **A lab operation in one workspace no longer blocks another.** The permit that
  keeps two lab operations from interleaving was a process-wide static, so an
  unrelated workspace in the same process was refused with "Another private lab
  operation is in progress". It is held in the server state now, per workspace.
- **A write that failed is not a lost race.** The supervision loop read a
  failed status transition as "a concurrent Stop/Edit/Delete won", so a crash
  the workspace could not record made the watchdog give up on a node that had
  died, and a clean exit it could not record left the journal silent while the
  row kept claiming to run. Both now say what happened and what did not. The
  sweep that settles a row nobody holds a handle for no longer claims the node
  was never supervised here — a node whose exit could not be recorded reaches
  that sweep too.
- **A stale runtime row that could not be settled is not reported as
  recovered.** The startup sweep counted every row it classified and wrote
  `Recovered N stale runtime state records` whatever the write did, so a
  workspace whose writes were failing was told it had put right state it had
  never touched, while the row kept claiming to run with nothing behind it. A
  failed settle and a row another controller had already moved on are now both
  left out of the count, and the entry names what could not be settled.
- **An agent action an operator's decision refuses is journalled.** The rate
  limit already wrote `agent-action-refused`; a restart hold and a withdrawn
  autonomous-healing grant answered the model and wrote nothing, so an agent
  pushing against an operator's decision all night left a journal that read as
  a quiet node. Both now record the refused tool and the reason under the kind
  the breaker already uses, with the hold reason redacted exactly as the
  answer redacts it.
- **The details tab hid a configured WebSocket port whenever HTTP RPC was
  disabled.** The summary read `Disabled` for the WebSocket row whenever
  `rpc_port` was zero, although Neo X clients open their WebSocket listener
  from `ws_port` independently of HTTP RPC. The row now reports the configured
  port (or `Not configured` when none), so an operator can see the listener a
  node will open.
- **The access key page no longer claims AWS services that do not exist.**
  Its form promised "IAM audit tracking in CloudTrail", labelled grants as
  "IAM Permission Boundary Policies", called the credentials "IAM access keys"
  and described bearer tokens as "Signed", although tokens are opaque secrets
  verified against a stored SHA-256 hash and nothing here talks to AWS. The
  page now names plain scoped permissions, verified bearer tokens and the
  protected workspace API endpoints the keys actually authorize.
- **The IaC tab promised deployments and a CLI command that do not exist.**
  It carried invented "IaC v1.3" and "Multi-Cloud Ready" badges, referenced an
  unpublished `neonexus/...` image and offered `neo-nexus node add`; it now
  calls the files starter manifests, replaces the image with a
  `registry.example.invalid` placeholder, drops `?format=cli`, and renames the
  JSON `iam_signer_lease` field to `signer_binding`; one web test pins it.
- **Unknown monitor checkbox filters were silently ignored.** A `high_cpu` or `high_memory` value outside the accepted on/off spellings read as unchecked and listed unfiltered processes; both now warn and list no process.
- **An agent could not read the signer audit trail.** Workspace-only `get_signer_audit`
  returns keys, callers and newest 50 audit entries with labels; confined credentials cannot call it.
- **The API token page called its tokens access keys.** Navigation, CLI, API tool descriptions and the page copy now all say API token.
- **RPC health interval and observation budget values are refused, not clamped.** Out-of-range saves keep the stored policy and show the reason under the field.
- **Watchdog restart bounds are refused, not clamped.** More than 20 attempts, a base delay under 1s or a cap below the base now fail with the reason under the owning field and keep the stored policy; the form states the bounds, and one web test pins three cases.
- **A wallet validation with warnings wore the clean pass badge.** The dry-run validation badge now says Passed with warnings whenever warning_count is above zero; one web test pins a version-2.0 wallet with a warning.
- **A stored agent skill could not be deleted.** The fleet skills page and instance skill card now link to a confirmation page and POST that removes the procedure, journals agent-skill-deleted and returns to the right page; one web test pins the confirmation, deletion and repeated-delete refusal.
- **A protected-route cache check no longer swallows a network lookup failure.** Validation derives the N3 magic from the lab membership it already read, so the clear-cache guard cannot be skipped by a failed lookup.
- **An unknown UI density choice was silently saved as comfortable.** The density form now accepts only comfortable or compact, refuses anything else with a message and leaves the stored preference unchanged.
- **Removing a runtime catalogue had no confirmation page.** The Remove
  button relied on a script prompt; each catalogue now links to a page naming
  its label, source and status, and only its POST removes it.
- **Removing a read route relied on a script prompt.** The Compare page now links to GET /compare/routes/{name}/delete, which names the target, saved height, witness and standby and only its POST removes the route; a missing route redirects with a message.

### Removed

- **Code nothing reaches.** The generic form `Draft` and its builder, the NeoGo
  and NeoRs catalog data, two alert target accessors, an unused auth-mode enum,
  two neo-rs config entry points, three metric label helpers, the neo-cli sidecar
  starter, a plugin-installation replace wrapper, the magic-override query API and
  five accessors — every one with no caller in `src/` or `tests/`.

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

The full 4.4.0 entry list, and every release before it, are kept in
[docs/CHANGELOG-archive.md](docs/CHANGELOG-archive.md) and
[docs/CHANGELOG-archive-2.md](docs/CHANGELOG-archive-2.md).