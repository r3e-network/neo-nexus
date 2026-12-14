# NeoNexus Gap Register — archive

The round-by-round closure entries from the thirty-second through the
seventy-sixth round, moved here verbatim from
[`NEONEXUS_GAP_REGISTER.md`](NEONEXUS_GAP_REGISTER.md) so that file stays inside
the maintenance-file line limit the source-quality gate enforces. Nothing in
this file is open work: the live register keeps the status table, the entries
that are still open, and the closures from the ninety-first round onwards; the
seventy-seventh through ninetieth rounds are kept in
[`NEONEXUS_GAP_REGISTER_ARCHIVE_2.md`](NEONEXUS_GAP_REGISTER_ARCHIVE_2.md).

### Closed in the thirty-second round

* **A pending upgrade hold could be entered but never left.** A scheduled
  acceptance that stopped verifying held its whole scope back until it verified,
  and the only ways out were waiting or deleting the node. `Status::Abandoned`
  now closes it: `放弃升级验收` / `abandon upgrade review` in the assistant and
  `--node-version-json … abandon-review` on the CLI keep the baseline, the
  progress and every recorded conflict, release the hold, and say plainly that
  this is not a verification — a closed review used to be summarised as
  `验收通过` for any non-pending row. The node page offers the action only while
  an acceptance is pending. The exit is operator-only: no agent tool can release
  a network-wide hold.

### Closed in the thirty-third round

* **The MCP endpoint was not a spec-compliant server.** It answered `tools/list`
  and `tools/call` only, so a client that follows the handshake — `initialize`,
  then `notifications/initialized`, then `ping` — could not connect at all. It
  now speaks revision `2025-06-18`: `initialize` returns the protocol version,
  the `tools` capability and the server name and version, `ping` answers an
  empty result, and a notification is acknowledged with `202` and no body,
  because a JSON-RPC notification must not be answered. The envelope is
  JSON-RPC end to end as well: a body that is not JSON answers `-32700` and one
  that is not a request object answers `-32600`, where the extractor used to
  answer an HTTP 422 carrying text no client can read. An absent `jsonrpc`
  field is still read as 2.0 so an existing caller keeps working, and a declared
  revision this endpoint does not speak is refused rather than answered in
  another dialect. Parsing the body in the handler rather than through `Json`
  did not widen the browser boundary: `require_session` is what enforces the
  Origin proof on every state-changing request.

### Closed in the thirty-fourth round

* **The exposition dropped two chain measurements it had already computed.**
  `seconds_since_head_block` — the age of a node's own head block — and
  `sampled_at_unix` were read from the observation layer, carried across
  `ChainMetricRow`, and never published by `push_chain_metrics`, so a scraper
  could not tell a three-day-old head block from a current one, nor a fresh
  sample from a stale one, while the row claimed to carry both. They are now
  `neonexus_node_seconds_since_head_block` and
  `neonexus_node_sampled_at_unix`; the second is an absolute timestamp because
  the exposition has no clock of its own. Two gates keep the class closed:
  every value that was read must reach the exposition, and every published
  family must be named in `docs/AGENT_API.md`. The second direction is new, and
  closed the fifteen workspace, host, process and missing-process families the
  page never mentioned.
* **The OpenAPI description implied the signer relay authenticates nothing.**
  `security: []` on `/signer/api/v1/*` means no workbench credential, not no
  authentication: the relay forwards the caller's own bearer token or Ed25519
  workload proof to the hosted service. Those paths now carry a `Signer Relay`
  tag whose description says so, and the MCP path documents its `202`, `400`
  and `403` answers instead of `200` alone.

### Closed in the thirty-fifth round

* **A refused agent action was journalled as `NodeStartFailed`, and counted
  toward the budget that refused it.** The refusal borrowed the kind of the
  action it was refusing — `NodeStartFailed` for a lifecycle tool and
  `RuntimeSmokeTested` for a sweep — and both are in the filter that produced
  the refusal. So the journal stated that a start had failed when nothing had
  been attempted, the entry was counted, and a model retrying against the
  refusal appended another one: a routable Critical alert on every retry, and a
  budget that could never recover. A new `agent-action-refused` kind is
  journalled at Warning and is in neither counted set.
* **The node page's breaker badge was computed by a different rule than the
  breaker.** It counted two kinds over the newest fifty events while
  enforcement counts four over two thousand rows, said "autonomous recovery
  permitted" beside "Autonomous Self-Healing: Off", and turned a failed
  journal read into green. `lifecycle_budget` is now the one rule both read: it
  reports `Unknown` when the journal cannot be read, and the badge is not
  rendered at all when healing is off.
* **The generated Hermes snippet stated the credential's scope as absolute.**
  `AuthIdentity::confined_to_node()` returns `None` as soon as the token also
  holds a fleet grant, and `mcp_endpoint` uses a second, stricter definition, so
  one token could be told it was instance-scoped while reading the fleet. The
  snippet now states which case it is describing.
* **`smoke_test_node` promised instance and RPC health checks it never ran.**
  The tool description, four buttons and `docs/web.md` all claimed the RPC
  socket; the handler runs `--version` / `--help` probes only. All of them now
  say what is probed, and the tool points at `get_node_status` and
  `diagnose_node` for the running instance.
* **`get_node_logs` reported "no log output" for a window with no complete
  line.** The CLI, the page and the diagnosis separate the two; the agent tool
  now does too, because `diagnose()` offers it as the next step and a model told
  the node wrote nothing may restart a node that is printing one very long line.

### Closed in the thirty-sixth round

* **A snapshot download URL could carry credentials.** The downloader checked
  scheme and host only, so `https://user:token@host/x.acc` was accepted, stored,
  rendered on `/snapshots`, written into a portable workspace backup and echoed
  in download errors — and neither redirect validator re-checked. Alert webhooks,
  federation servers, signer endpoints, the web origin and the local signer all
  refused such a URL already. `utils::url_guard` is now the one rule, applied to
  the snapshot URL, the runtime package URL, the runtime signature URL, both
  redirect validators and the catalogue source. A presigned query string is still
  accepted: that is how a snapshot is published, and refusing it would remove the
  feature rather than protect it.
* **The launch-pack secret boundary could not see a bare private key.** It decided
  by whether redaction would change the string, so a WIF or a raw 64-character hex
  key in a free-text field passed a check that then printed "no private keys,
  wallet passwords, mnemonics, seeds, tokens, or inline sensitive argv material".
  It now applies the same shape test the NEP-6 boundary already uses, with a
  `0x` prefix accepted; a field whose name says it is a digest is exempt, because
  a hex digest has the same shape as a hex key and `wallet_digest` is a digest.

### Closed in the thirty-seventh round

* **A downloaded log said nothing about itself and truncated in silence.** The
  download was the page's 200-line window, and the only note it carried
  appeared when the file exceeded the read budget — which most node logs do
  not — so a complete log arrived as a truncated one with nothing to say so.
  It now writes the whole read window unless the operator narrowed it, and
  every file opens with a header naming the node, the path, the window, the
  filters and how many of the matching lines are in it. The search pattern is
  named rather than echoed: it may be the secret the operator was checking for,
  and the export is taken from the masked text.
* **`--node-status` published a stored verdict as though it were a probe.** The
  row has no freshness filter and `checked_at_unix` was printed in neither
  variant, so a three-day-old "healthy" read exactly like a fresh one. The
  text report now says the probe is stored and how long ago it was taken, and
  the JSON carries `checked_at_unix`.
* **The node editor wrote a duty with neither gate the other writers enforce.**
  `set_node_role` checks neither `role_availability` nor `node_launch_support`,
  so `POST /nodes/{id}/edit` persisted a duty the launch path refuses, and
  persisted it again on every unrelated edit because the duty rides a hidden
  input. The editor now asks both gates about the row it is about to write and
  redraws the form with the reason instead of saving. A duty the node already
  holds is not re-gated, so a node given an unsupported one before this gate
  existed stays editable in every other field.

### Refuted in the thirty-seventh round

* **A neox-rs node was reported as listening on a WebSocket port nothing
  opens.** The source says the opposite: `launch::neox::reth_args`
  (`src/launch/neox.rs:86-92`) pushes `--ws`, `--ws.addr 127.0.0.1`,
  `--ws.port <ws_port>` and `--ws.api eth,net,web3,txpool` for `NeoXReth`
  whenever a WebSocket port is configured, so `ws_is_requested` is right to
  include it. What was wrong is the comment above that function, which claimed
  "no `--ws` flag exists anywhere in this repository"; it now names the path
  that emits them. Whether the fork accepts the flags is a claim about an
  external binary, and the module documents that it was checked against the
  fork's own `RpcServerArgs`.

### Closed in the thirty-eighth round

* **`/wallets` called a wallet that was signing unused.** "In use" read
  `last_used_at_unix`, a column with no production writer, so the usage filter
  and a search for "used" both answered from a value nothing had ever set, and
  a filter that matched nothing claimed the workspace had never validated a
  wallet while the tiles above it counted three. The filter now answers from the
  workspace's leases — a wallet is in use while a node holds it — and drops the
  usage question when the leases cannot be read rather than answering it with a
  guess. An empty result says the filter matched nothing. Binding a profile to
  a node now stamps `last_used_at_unix`, in the same transaction as the lease.

### Refuted in the thirty-eighth round

* **A private-lab member's P2P port was said to be "fixed" only in HTML.** The
  enforcement is in the schema: `protect_lab_network`
  (`src/repository/schema/tables/inventory.rs:285`) aborts any `UPDATE nodes`
  that changes a lab member's network, client, arguments, P2P port or storage
  engine, so `update_node_network`, the node editor and the assistant's listener
  operation are refused by the same rule and the change does not succeed. What
  was missing is a test: nothing pinned the trigger, so a refactor that dropped
  it would have broken every lab quietly. A regression test now pins the
  refusal, the unchanged port, and the two listeners a member may still move.

### Closed in the thirty-ninth round

* **The `JSON-RPC API` plugin toggle was inert on a neo-go node.** The row
  persisted, the page said "in launch configuration", and the toggle reported
  that it would take effect on the next launch — while the generated YAML
  decides RPC from `rpc_port` alone, so that launch was identical. The catalog
  entry stays, because it names a real capability, but the row now states
  whether RPC is served and links to the port that decides it; the repository,
  the Plugins page, the node page and the assistant refuse the switch and name
  the setting. This was the last open item of the thirty-fourth round's audits.
  The direction was taken from the automatic timeout of a questionnaire the
  operator did not answer, not from the operator: making the switch real would
  have needed a data migration for every neo-go node, while refusing it changes
  no node's configuration.
* **A support bundle failed whole when one node's log could not be read.** One
  unreadable log — a locked file, a permission, a directory where the log
  belongs — aborted the export, so the operator who needed the rest of the
  workspace got nothing. That node is now an entry with status `unreadable`,
  the reason and no findings; it is counted separately from warnings, critical
  findings and missing logs, and the bundle's status cannot read `ok` over
  evidence it never saw.
* **The log collector's line allowance was capped by a byte constant.**
  `MAX_LINE_LENGTH` — 64 KiB of one line — was applied as a line count in
  `acquire_budget`. It capped nothing, because the remaining global budget is
  always smaller, and it claimed a limit that did not exist. The allowance is
  now bounded by the global line budget alone; the constant is gone, since
  nothing truncates a line by length.
* **The fleet summary had no reader.** `DashboardSummary` was computed by no
  surface — console, CLI, API or agent tool — and its only query read plugin
  state once per node while a batch query sat beside it. Its
  `rpc_enabled_nodes` counted plugin rows, which for a neo-go node meant
  nothing. The module, its `WorkspaceQueries` wrapper and its test are removed.

### Closed in the fortieth round

* **The alert preview showed the saved policy, not the form.** "Show what
  would be sent" read what was stored, so a new webhook URL, a different
  provider or a lower severity floor was answered with the old policy's
  request — and the one thing the preview exists to catch, a target that does
  not fit the selected provider, was exactly what it could not see. The button
  is now a second submit on the routing form itself; the preview builds from
  the submitted values, saves nothing, and reports the verdict a save would
  give them.
* **The host-health banner claimed a scope the table did not have.** The node
  was injected as a search string, which is a substring match over names, ids
  and every reading in the row, and any typed search widened the table back to
  the whole host; a `node` parameter that named nothing fell through silently.
  `ProcessFilter` now carries an exact node id that survives every other
  filter, and an unresolved node says so instead of showing the host.
* **Three pages stated a scope or a verdict they had not computed.** `/alerts`
  said chain health is evaluated for every node while the observation loop
  returns before evaluating anything when the RPC health monitor is off;
  `/compare` divided the matching heights by the whole range, so heights nobody
  had examined read as disagreement; `/federation` counted a peer that had
  never been probed under "Not current" and labelled its enabled filter
  "Status". Each now says what it computed, and the alerts queue note states
  which tiles cover the latest N delivery attempts and which is the whole
  outbox.
* **Fourteen groups of unreferenced code are gone.** The generic form `Draft`
  and its builder, the NeoGo and NeoRs catalog data and the build-instruction
  helper, two `AlertProvider` target accessors, the `AuthMode` enum, two neo-rs
  config entry points, three metric label helpers,
  `replace_plugin_installations`, the magic-override query API,
  `ApiToken::with_expiration` and five accessors — each re-checked for a caller
  in `src/` and `tests/` before it was removed. The neo-cli metrics adapter lost
  its sidecar lifecycle with them: nothing started the sidecar, so `stop` could
  only ever read a pid that was never set, and both are gone. G16 stays open —
  the substantive adapters are still never constructed.

### Closed in the forty-first round

Three read-only audits: the guest-agent tool surface, the web layer's read
failures, and backup restore. Every claim was re-read in the source before it
was acted on, and two were refuted that way.

* **Enrolling a guest agent could grant it the right to restart a node on its
  own.** The editor's pre-checked box wrote an association with autonomous
  healing on, so creating a node handed a machine the authority to restart a
  validator — while provisioning a token on a node with no association built the
  same record and switched healing off. One enrolment, two different grants,
  decided by which surface performed it, and the box was already ticked. Every
  registration path now records the association with healing off; the instance
  page is the only place that grants it, and a grant already made survives an
  edit.
* **An agent that had never sent a heartbeat was shown as `0.5.0`.** The column
  default was a version nothing had read, and a bare heartbeat overwrote a
  version the agent had actually reported. The column is empty until a heartbeat
  carries one, the page says `version not reported`, a heartbeat without a
  version leaves the last reported one alone, and schema 22 clears the rows that
  never heartbeat — rows that did heartbeat keep their value, because nothing can
  tell a reported `0.5.0` from an assumed one.
* **A credential scoped to several instances was treated as unrestricted.** A
  grant naming two nodes passed the namespace check for any node, so a token
  limited to two instances could address a path the router adds later. It is now
  confined to the instances it names, and the refusal says which.
* **Fifteen places turned a read failure into an empty, healthy fleet.**
  `/monitor` (the node list and the restart ledger), `/nodes` (roles, agents,
  signers, the chain view and the held nodes), `/operations`, `/alerts`, the
  activity, health and summary tabs, `/logs` and the API-key and federation
  delete forms each rendered an unreadable workspace as nothing to report — the
  same green an empty fleet earns. Each now names what could not be read, and a
  delete form that cannot confirm the row exists revokes nothing.
* **Provisioning a guest-agent token could mint against state nobody had read.**
  A failed read of the node list or the association was swallowed and the handler
  redirected as though it had succeeded. A read failure now returns before any
  token is minted or revoked, and a disabled agent is re-enabled with the healing
  grant it already held rather than re-registered from scratch.
* **A confined credential could name another instance by a short name.**
  Messages were redacted only for peer names of four characters or more, so a
  three-character instance name reached a credential the tool descriptions and
  `docs/AGENT_API.md` both promise will never see one. Every other name is
  replaced now; a short name that is also an ordinary word costs the sentence
  some readability, which the doc comment says.
* **`take_snapshot` spent no budget, and a failed stop or export left no
  trace.** The export is journalled and limited to three an hour, counted from
  the node's own journal so an operator's own exports count too, and a failure is
  recorded as the new `agent-action-failed` rather than as an exit that did not
  happen.
* **Diagnosis reported a check that had not run as a clean result.** A
  cache-conflict or identity read that failed was answered as no conflict and no
  identity; both now carry a flag saying the check was not completed.
* **Two audited claims were refuted by the source and left alone.**
  `independent_source: true` is accurate: the inspection refuses a peer that is
  the node itself, so the reader is never the node being read. The other, a
  check-then-act race in the agent action budget, was marked unverified by its
  own audit; it is reproduced and closed in the forty-fifth round.

Not yet acted on, from the backup-restore audit: a destructive import behind a
`window.confirm` and nothing else, an export with no read transaction across its
6N+8 reads, a restore that drops a snapshot's verification columns, a wallet
upsert ordered before the lease release, events deduplicated by message text,
settings keys the archive does not carry, a support bundle that publishes its zip
before the directory rename, a `replace_file` that deletes before it renames, and
a web import missing the CLI's no-active-node check.

### Closed in the forty-second round

The backup-restore audit's nine findings, each read in the source first. Six
are closed here; the other three are below with what closing them would take.

* **A console import was one click from overwriting the workspace.** The button
  posted straight to the restore behind a `data-confirm`, which is behaviour of
  the bundled script: with scripting disabled the first click replaced the
  workspace with nothing to read. Its sentence also named four kinds of row while
  a restore writes twelve, so even the prompt understated what it was about to do.
  A write now takes two requests, and the first answers with a page that lists
  what the archive holds and what it would overwrite.
* **The console did not refuse an import over running nodes.** The CLI has always
  refused it and `docs/operator-benchmarks.md` states it as a safety pattern, but
  the console's handler never looked: the same archive could be applied from a
  browser over live nodes, rewriting the binary path, arguments and ports of
  processes the supervisor is running and releasing the signer lease a running
  node holds. One guard now serves both surfaces.
* **A restore that changed a wallet's identity failed outright.** The profile
  upsert will not change a wallet's digest, address and path while any node holds
  it: its `WHERE` matches no row, the statement reports zero changes and the call
  errors — which inside the restore's one transaction takes the whole restore with
  it. The restore wrote profiles before releasing the leases those nodes held, so
  an archive that changed the identity of a wallet its own nodes held was refused
  even though it was about to replace exactly those nodes. Leases are released
  first now. (This entry originally said the guard refused silently and the
  restore reported success; that was wrong and is corrected in the forty-fourth
  round.)
* **Restoring a workspace's own backup duplicated its journal.** An archive
  carries the redacted message, so an entry whose stored text mentioned a secret
  never matched itself on the way back in and came back as a second row holding a
  message the workspace never had. An entry already present is recognised by what
  it would have exported as.
* **A support bundle could leave an orphan archive.** The `.zip` was published
  before the bundle directory was renamed into place, and the name chooser skips
  any name that exists — so a failure in the digest or the rename left a published
  archive describing a bundle that was never published, forever. The directory is
  published first and the archive second, and a failure removes both.
* **Replacing a cached snapshot destroyed the file it was replacing.** The move
  deleted the target before renaming onto it, so a failed move left neither the
  verified archive nor the new one at its published name. `fs::rename` already
  replaces an existing file atomically on both platforms, so nothing is deleted
  first.

Still open from the same audit:

* **An archive carries neither a snapshot's cached file and verification nor the
  alert routing policy.** A restore therefore clears the first and keeps the
  target's second. The review page now says both before anything is written;
  carrying them is a separate decision, because the cached path is host-specific
  and the webhook URL is a secret the archive would have to hold in plaintext.

### Closed in the forty-third round

The gap the objective named and the repository did not have: there was no
skill mechanism at all. A search for `skill` across `src/` returned nothing,
so an agent that had learned a procedure had nowhere to put it.

* **A guest agent can now write down a reusable procedure, and an operator
  decides whether it may follow it.** `propose_skill` stores an ordered list
  of calls to tools the agent already has, in the `proposed` state, where
  nothing can run it; the instance page enables, disables or rejects it, and
  each decision is journalled.
* **A skill grants nothing, and that is enforced rather than documented.** A
  step is an ordinary tool call, so the autonomous-healing grant, a restart
  hold, the hourly budgets and instance confinement apply when it runs. A
  step must name a tool from the caller's own `tools/list` answer and pass
  only keys that tool's schema accepts, and the same check runs again at the
  moment an operator enables the skill.
* **The catalogue is one list for two questions.** `tools/list` and skill
  validation read the same `catalogue(confined)`, so a procedure cannot name a
  tool the agent was never handed and the two cannot drift apart.
* **Reported use is not confused with approved use.** `use_count` and
  `helped_count` only move while a skill is enabled, proposals and outcome
  reports carry their own hourly budgets counted from the journal, and a name
  is unique per node regardless of case so a second procedure cannot shadow
  the first.

Still open, unchanged by this round: the backup-restore items above.

### Closed in the forty-fourth round

Reading the source before acting on the register's second open item showed the
item was half wrong, and that the account written in the forty-second round was
wrong outright.

* **The wallet guard never refused silently.**
  `upsert_neo_wallet_profile_on` checks the affected-row count and fails, so a
  restore that would swap a bound wallet's identity failed as a whole rather than
  reporting success and keeping the target's identity. What the ordering change in
  the forty-second round bought was turning a hard failure into a working restore.
  The comment, the CHANGELOG entry and the register entry that described it as
  silence are corrected.
* **The half that was real is now diagnosable.** A profile held by a node the
  archive does not replace is still refused — swapping a wallet under a node that
  is signing with it is exactly what the guard exists to prevent — but the refusal
  said only "release the bound wallet profile". It now names the profile and the
  node holding it, so an operator knows what to release or what to add to the
  archive.
* **An export can no longer write an archive that contradicts itself.** This
  was the other open item, and it did not need the fourteen connection-taking
  read variants the audit assumed. SQLite's `PRAGMA data_version`, read twice on
  one connection, says whether another connection committed in between; the
  exporter takes that fence before its first read and checks it after its last,
  re-reading when a writer got in. The fence holds no lock and no transaction, so
  the ordinary attempts block nobody. Only after four overtaken attempts does it
  hold a read transaction, so a workspace written to faster than it can be read
  still produces an archive instead of refusing — and the reads it protects, on
  other connections, keep working under a shared lock.
* **Two tests pin the fence**: reads on other connections do not move it, a
  commit does, a fresh fence starts from the current state, and a held barrier
  does not lock out the reads it exists to protect.
* **Two repository tests pin both halves**: the refusal names the holder and
  leaves the workspace untouched, and the same archive applies when it replaces
  the node that held the wallet.

### Closed in the forty-fifth round

The one item this register still held as unverified. It was real, and it was
reproducible: with the guard disabled, twelve parallel `propose_skill` calls
spent six of a five-an-hour budget in three runs out of four.

* **A budgeted agent action counted the journal and then acted, so parallel
  calls could each pass the same count.** Every budgeted tool — restart, stop,
  start, smoke sweep, safety snapshot, skill proposal and outcome report — read
  a count and then did something irreversible. Two calls arriving together both
  read a count under the limit and both acted, so a model firing parallel tool
  calls spent more than the budget it was held to, and the journal recorded the
  overspend. The count and the action are now one step per node: a lock taken
  before the count is read and held until the action has finished. Nodes do not
  wait on each other, and the read-only tools never take it.
* **One test pins it**: twelve proposals arriving at once leave exactly five
  skills, five `agent-skill-proposed` entries and seven refusals.
### Closed in the forty-sixth round

Three read-only audits — the CLI, metrics/observation/supervision, and plugin
and runtime version control — plus a re-read of this register. Six things are
closed here; what the audits found and this round did not fix is listed at the
end of the section.

* **An empty attention queue contradicted the tiles above it.** The queue's
  header took the newest verdict while the tiles took the oldest
  (`src/web/pages/home.rs:237-246` against `:120-131`), so one node judged a
  second ago hid a node judged hours ago on the one screen whose job is to say
  that nothing needs doing. It now names the oldest verdict, and a test seeds
  both and asserts the page never says "last judged" again.
* **A workspace export was not owner-only on Windows.** The temp file set a
  mode on Unix and nothing anywhere else, so a plaintext archive inherited the
  export directory's ACL. It now calls `secret_file::protect_secret` before a
  byte is written, and the documentation gate reads the file back through the
  fail-closed credential reader instead of asserting the claim.
* **`--import-backup` reported success after creating a workspace nobody
  reads.** Opening a repository creates it, and the import never said so. Both
  outputs now carry `created_database`, and the text says what that means.
* **A failed check became a success when its stdout was closed early.**
  `src/main.rs` exited 0 on a write failure whatever the command concluded, so
  a fleet that needed attention piped into `head` reported success.
* **The documented peer thresholds were not the ones the code applies.** The
  reference described a `min_expected_peers` setting that exists nowhere.
* **The external-process sweep held the supervisor lock across a database
  read** (`src/supervision/external.rs:17-25`), so a busy database delayed every
  start, stop and restart from the browser. The read now precedes the lock.

Re-read against the source in this round, and no longer true: **G37** (deleting
a node revokes the tokens confined to it,
`src/repository/nodes_plugins/nodes/delete.rs:44`), **G41** (the integrity
checker derives its expectation from an in-memory workspace built by the
production schema builder, `src/workspace_integrity/schema/reference.rs:43-51`)
and **G12** in part (`src/web/pages/nodes/detail.rs:499` and
`src/web/api/hermes_tools.rs:1339` do import `chain_state`; its fixed
thresholds are what the reference now states).

Still open from the same audits:

* `--generate-node-config` overwrites an existing file with no backup, while
  `--reconcile-node-config` saves one first.
* A node whose signer binding its current duty does not use is refused by the
  browser and started by the CLI: the two paths do not share the preflight.
* `--import-backup` still writes no audit entry, though the console import does.
* `neonexus_node_health` carries no verdict age, so a scraper cannot tell a
  fresh verdict from one frozen while monitoring was off.
* `chain_state` peer and mempool telemetry count an unparseable reply as zero,
  which classifies a single-node private network as `isolated` — closed in the
  forty-ninth round.
* The supervision loop treats a failed database read as an empty fleet and as
  "not held" — closed in the forty-seventh round.
* The reference chain head is not age-limited, so a stopped node's last height
  can define the chain head for the nodes still running.
* Reinstalling a runtime version after removing its record replaces the file
  the node's version history pins, and the console then refuses both to start
  the node and to rebind that package — closed in the forty-eighth round.
* The console install rewrites an existing `package_id` with different
  contents, which the scheduled upgrade path refuses — closed in the
  forty-eighth round.
* The plugin "installed" badge reads the database and never the disk, and the
  recorded digest describes an upload temporary file that is then deleted.

### Closed in the forty-seventh round

The highest-harm item the forty-sixth round left open, read in the source
first: a failed database read was an empty fleet.

* **`EngineState::nodes()` returned an empty list when the workspace could not
  be read**, and four callers acted on "there are no nodes" as if it were a
  fact. `reconcile_exits` reaped finished processes and then dropped every exit
  that matched no node, so a crash was neither journalled nor restarted and the
  next sweep settled the node as merely stopped; `run_due_restarts` consumed the
  pending timestamp and cleared the schedule of every node it could not see; the
  observation loop's `forget_missing` dropped everything it remembered about
  every node; and `reconcile_startup` settled nothing. The read is now a
  `Result`, the fleet is read *before* exits are reaped and *before* due
  restarts are consumed, and each caller returns with a warning instead of
  acting on an empty list.
* **A restart hold that could not be read counted as no hold.** Both
  `schedule_restart` and `run_due_restarts` used `if let Ok(Some(..))`, so a
  failed read let the watchdog relaunch a node an operator had parked while
  editing it — the one thing the hold exists to prevent. An unreadable hold is
  now treated as a hold, and the journal entry says that it could not be read.
* **One test pins the distinction**: a workspace whose file has been moved away
  answers with an error rather than an empty fleet.

### Closed in the forty-eighth round

The two runtime items the forty-sixth round's plugin-and-version audit left
open, read in the source first. Both were reproduced: with the old rule in
place the two new tests fail.

* **A reinstalled runtime left a node unable to start *and* unable to be
  rebound.** `Plan::build` refused any package whose path and version matched
  the node's, so once a reinstall replaced the file the version history pins,
  the node's `after` stamp resolved to nothing: `verify_binding` cancelled the
  launch, `rollback_target` refused, and the one repair — binding the package
  that is registered now — was refused as "already using the selected
  version". The node page hid that option as well. The refusal is now an exact
  stamp match (`src/core/runtime_change.rs:358-371`), automatic operations keep
  the old rule, and `already_bound` decides what the page offers
  (`src/web/pages/nodes/detail_tabs/summary.rs:414-426`).
* **A console install could take over a registered package id.**
  `upsert_runtime_installation` upserts on `package_id`, and the only guard was
  "same client, version and platform", so a release republished under an id
  that was already registered with a different file rewrote the record nodes
  were bound to. `apply` now refuses that before downloading
  (`src/web/runtime_ops.rs:85-99`), as `register_scheduled_package` already
  did.
* **Two tests pin the repair**: a reinstalled package is bindable and the node
  launches again, and a recovery plan still may not re-bind the same slot.

### Closed in the forty-ninth round

The telemetry item the forty-sixth round's metrics audit left open, read in the
source first.

* **An unreadable peer or mempool reply was a zero.** `probe_neo_n3_peers` took
  `connected_array.map_or(0, ..)` and `unwrap_or(0)` on the count call,
  `probe_neox_peers` turned every unparseable `net_peerCount` into `0`, and the
  mempool probes did the same for `getrawmempool` and `txpool_status` — so a node
  that answered in a shape this build does not understand read as `isolated` or
  idle, and the CLI exited non-zero on it. Every one of those paths now fails
  with the shape it could not read (`src/chain_state/peers.rs`,
  `src/chain_state/mempool.rs`), a `getpeers` reply without a connected list
  falls through to the count call instead of reporting isolation, and an empty
  list is still a real zero. `reply_quantity` in `src/chain_state/model.rs` is
  the one place that decides whether a reply states a number.
* **Three tests pin it**: a reply that states no quantity is not a zero, a
  `getpeers` reply without a connected list states nothing, and a mempool reply
  carrying neither list states nothing.

### Closed in the seventy-sixth round

* **A restore could switch on a procedure this build cannot run.** Every
  path that writes a procedure checks its steps against the tool catalogue —
  `propose_skill`, the form an operator writes with, and the review that
  switches one on — and the restore checked none of them, only the shape. An
  archive written by a build that offered a tool this one does not could
  therefore hand the workspace a procedure that was switched on and whose
  step could never run, and the failure would surface at execution instead
  of at review, which is exactly what the enable-path re-check exists to
  prevent. Such a procedure is now restored `proposed`, and the validation
  summary, the import summary, the CLI text and the confirmation page report
  how many were.
* **One test pins it**: an archive holding two enabled procedures, one of
  which names a tool this build does not offer, restores that one proposed
  and the other switched on, and both summaries count the demotion. Reverted
  to a restore that keeps the archived state, it fails on the count.

### Closed in the seventy-fifth round

* **An archive dropped the agent and the procedures it was taken with.**
  `node_hermes_agents` and `hermes_skills` were not in the backup schema, so
  a restore after a disk loss came back with the copilot silently un-enrolled
  and everything it had been taught erased, while the import summary reported
  the nodes and plugin states as fully restored — nothing in the file or in
  the summary revealed the loss. Archives are now schema 8 and carry both; the
  export, validation and import summaries, the CLI text and the restore
  confirmation page count agent registrations, stored procedures and healing
  grants.
* **The autonomous-healing grant is recorded and never restored.** An archive
  is a file: handing a machine the authority to restart a validator back is a
  decision an operator makes on the restored workspace. The association is
  written with the grant off, the count of withheld grants is reported, and
  the confirmation page says so before anything is overwritten.
* **The archive's heartbeat and agent version are not restored.** They are
  reports from an agent the restored workspace has never heard from, and the
  instance page reads both as measurements it took: a restored row showed a
  last ping that never happened on this host and a version no agent here ever
  sent — the same class of invented value a migration already clears for
  enrolments that never reported. The association comes back with the switch
  it had, no heartbeat and no version.
* **A colliding archive is refused before it writes.** `hermes_skills.id` is
  the primary key of the whole table and the name index is per node and
  case-insensitive, so one id under two nodes, or two names differing only in
  case, would have failed inside the restore transaction on a constraint error
  naming nothing an operator can act on. Both are refused by validation, where
  the message names the row.
* **Four tests pin it**: an enrolled agent with two procedures survives a
  round trip with the grant withheld; a second restore replaces what the target
  held and does not accumulate; an archive written before agents were carried
  still restores with neither field; and the two collisions, unreadable steps
  and an unknown state are refused with nothing written. Reverted to an archive
  that carries nothing, three of them fail; reverted to a restore that hands
  the grant back, the round trip fails.

### Closed in the seventy-fourth round

* **A name collision told the agent to do something nothing can do.**
  `propose_skill` answered a taken name with "ask the operator to reject the
  one that exists", but `save_hermes_skill` refuses a name held by any stored
  procedure whatever its state, a rejected one stays on record, and nothing
  deletes a procedure — so the advice could never be followed, and an agent
  retrying the same name would be told to ask for it again on every attempt.
  The refusal now says what is true: a stored procedure keeps its name for as
  long as it is on record, so rejecting the one that exists does not free it,
  and the proposal needs another name.
* **One test pins it**: a proposal is rejected by an operator, and the same
  name proposed again is still refused — with the stored spelling named, no
  advice to reject, and the statement that the name stays taken. Reverted to
  the old sentence, it fails on the advice.

### Closed in the seventy-third round

* **An operator could not write a procedure, only review the ones the agent
  proposed.** `HermesSkillOrigin::Operator` has always existed, the schema has
  always accepted it and the panel has always rendered "written by an operator"
  — and nothing constructed it, so an operator who already knew the procedure
  they wanted had no way to record it. The instance page now carries a form
  that writes one: the rows arrive as three repeated fields, a form whose rows
  do not line up or that carries a field the page does not write is refused,
  and the procedure is held to the rules a proposal is held to — every step
  names a tool the credential issued for this instance may call and passes only
  arguments that tool accepts, and the name must be one this node does not
  already hold. It lands `proposed`, so the review that switches on a proposal
  is still the only thing that lets an agent follow it.
* **The write is journalled as `operator-skill-authored`**, a kind of its own
  rather than `agent-skill-proposed`: the proposal budget is counted from the
  journal, so an operator writing a procedure would otherwise spend the hourly
  allowance of the agent.
* **Two tests pin it**: a written procedure lands proposed, is journalled under
  the new kind, reads back as written by an operator and is switched on by the
  same review; and six refusals — a workspace-wide tool, a tool that manages
  skills, an argument above a declared maximum, arguments that are not JSON, a
  step that names no tool and no name at all — plus a name this node already
  holds in another case, none of which store or journal anything. Reverted,
  both fail.

### Closed in the seventy-second round

* **A published name held by a link was replaced instead of refused.**
  `ensure_replaceable` decided with `Path::exists` and `Path::is_file`, and both
  follow links: a published name that was a symbolic link to a regular file
  passed the check, so publishing renamed the link aside and deleted it — an
  operator who had pointed an export somewhere else found a plain file there
  and no link, and whatever the link had named was never touched again. A link
  whose target was gone read as nothing at all, so it was neither refused nor
  set aside and a rollback had nothing to put back. The name is now inspected
  with `fs::symlink_metadata`, which does not follow links, so anything that is
  not a regular file is refused before a byte is written, and an inspection
  error other than a missing name is returned with the path instead of being
  read as absent.
* **Two tests pin it**: a name held by a link is refused before anything is
  written, and so is a dangling one. Where a link cannot be created the tests
  return early and say so. Reverted to the follow-the-link check, both fail.

### Closed in the seventy-first round

* **A stored skill step could hold an argument the tool would refuse.**
  `validate_steps` checked only the keys a step passes and the ones the tool
  requires, so a proposal could store a line count above the window, a manifest
  format nobody offers, or a number where a string belongs — and an operator
  reads a procedure and enables it on the strength of that check, while
  `propose_skill` promises that every step passes only arguments that tool
  accepts. The value is now checked against the schema the catalogue publishes:
  `type`, `minimum`, `maximum`, `maxLength`, `enum`, `minItems` and `maxItems`.
  The same check runs again when a skill is switched on, so a step stored under
  an older build is refused at review rather than by an agent failing to follow
  it.
* **Two tests pin it**: six refusals at proposal time, and a step written
  straight into the workspace with a line count the current build no longer
  accepts is refused at enable with the bound named, stays proposed, and
  journals no approval. Reverted to the key-only check, both fail.

### Closed in the seventieth round

* **The log tool handed to an agent advertised an unbounded `lines` argument
  and clamped it in silence.** `get_node_logs` declared `"lines": { "type":
  "integer", "default": 50 }` with no bounds, while the dispatcher clamped
  the value to 1..=500. A client validating against the catalogue would send a
  thousand lines, be handed five hundred, and read them as the whole tail — the
  same silent narrowing the empty-window sentence in this tool was written to
  prevent. Its sibling `get_runtime_events` has always declared 1..=100 and
  refused anything outside it with `-32602`; the log tool now does the same, and
  both the bound and the 64 KiB window come from named constants so the
  catalogue and the dispatcher cannot drift.
* **One test pins it**: the catalogue carries the bound, both ends of the range
  still answer, and 0, 501, -1, a string and a fraction are refused without any
  log output in the reply. Reverted to the clamp, it fails on the declared
  minimum.

### Closed in the sixty-ninth round

* **A smoke sweep ran the node's binary for an agent whose operator had paused
  healing.** The agent configuration the console hands out lists
  `smoke_test_node` among the tools that act on a node, under the heading that
  says every one of them needs the autonomous-healing grant. `restart_node`,
  `start_node` and `stop_node` enforced it; the sweep checked only its
  ten-per-hour budget, so a paused instance still executed its installed binary.
  The grant is now checked before the budget, and the tool description an agent
  reads says so.
* **The existing refusal test covers it**: the loop that asserts every acting
  tool is forbidden without the grant now includes `smoke_test_node`. Without
  the check it fails with a 200 and a real sweep result.

### Closed in the sixty-eighth round

* **Every export that writes a text file beside a JSON file could publish one
  half of itself.** The readiness report, the event journal export and the
  launch-pack validation all wrote the text with `fs::write` and then the JSON,
  and `fs::write` truncates before it writes. So a reader could see a
  half-written artifact; a failure on the second write left a report with no
  machine-readable half; and replacing a file an earlier export had left
  destroyed it before the new set was known to be publishable.
  `src/utils/artifact.rs` now publishes a set as one unit: every file is staged
  under a unique temporary name, a published name held by something that is not
  a regular file is refused before anything is written, an existing file is
  moved aside rather than deleted, and a failure part-way through puts the
  previous set back and says what is left to do. All four writers use it — the
  release packager keeps only its own staging, and its sixty-seventh-round
  publish and rollback logic is gone.
* **Three tests pin the helper and one pins a writer**: a set is published whole
  and replaces the previous one, a name held by a directory is refused before
  anything is written, a publish that fails part-way restores the previous
  file, and a readiness export that cannot finish leaves no text half and no
  staging file behind.

### Closed in the sixty-seventh round

* **A release package that failed to finish publishing had already replaced
  the one that was published.** `package_binary` deleted the archive under its
  final name, renamed the new one into place, and only then wrote the sidecar
  manifest and the checksum — so a failure anywhere in the last two steps left
  a directory holding a new archive beside the manifest and checksum of the
  old one. The set looks complete, does not verify, and the package the
  operator already had is gone. The whole set is now staged under temporary
  names before any published name changes, the digest the manifest carries is
  taken from the archive about to be published, a published name held by
  anything that is not a regular file is refused before anything is written,
  and publishing moves the existing files aside rather than deleting them so a
  failure part-way through puts the previous package back.
* **Two tests pin it**: a run that cannot finish leaves the previous archive
  and checksum byte-for-byte and no staging or set-aside file behind, and
  re-packaging a version replaces the whole set and still verifies.

### Closed in the sixty-sixth round

* **Every staged upgrade workspace in one test run drew the same launch
  ports.** `setup()` handed each workspace 21202 and 21204, and the launch
  port probe binds for real, so a sibling workspace holding a port turned
  the launch into a readiness blocker long before `verify_binding` ran.
  `changed_file_after_switch_cannot_launch_or_leave_a_starting_lease` failed
  at random, and the same collision could make a launch that was supposed to
  be rejected succeed. Ports are now handed out per `setup()`, and
  `two_workspaces_in_one_run_do_not_share_launch_ports` pins the invariant.
* **Seen once, not reproduced, and left alone**:
  `rejected_start_recovers_verified_process_and_pins_the_previous_version`
  failed a single time at its `activate_staged(..).unwrap_err()`, with no port
  collision in play. The candidate is the 600 ms settle window of
  `confirm_startup` in `src/supervisor/process/lifecycle.rs`, which reports
  `Survived` whenever `try_wait` has not answered by the deadline — a first
  run of a freshly written executable under antivirus could exceed it. Nine
  further runs, three of them under 24 CPU burners, passed. No speculative
  change was made; the observation is recorded here instead.

### Closed in the sixty-fifth round

* **A smoke probe that answered without identifying the runtime was reported
  as a pass.** `RuntimeSmokeStatus::Review` means the probe command exited
  cleanly but never named the runtime. The node page said the probe passed,
  the event was journalled at info severity, and a batch sweep counted the
  node among the successes. A third banner kind (`FlashKind::Warning`, amber)
  now carries the review, the single-node message uses the status label, the
  event severity follows the status, and a sweep counts reviews separately
  and says how many need review. `is_success()` is unchanged: it still drives
  the CLI exit code, and `tests/unit/runtime_smoke/behavior.rs` asserts that.

### Closed in the sixty-fourth round

* **A failed support bundle export destroyed a bundle another call had
  already published.** The exporter chose a name by testing for existence,
  staged the archive, and on any failure removed the destination directory —
  including the one a concurrent export had just renamed into place. A
  failed export now removes only what it published: the staging directory and
  the staged archive, and the destination directory only when the rename
  itself is what failed.
  `a_failed_export_does_not_destroy_the_bundle_another_call_published` makes
  the window deterministic, by publishing a non-empty directory of the same
  name from another thread between the choice of name and the rename.

### Closed in the sixty-third round

* **A log that could not be read was read as a log that did not change.**
  `detect_file_change` claims to detect deletion, but a path that cannot be
  stat-ed answered no change, so the cursor kept its offset into a file that
  was gone. Whatever appeared next at that path was read from the stale
  offset — past the beginning, possibly mid-line, with the fatal errors in
  everything skipped never seen. A cursor whose path cannot be read is now
  rotated and released, so the next file is read as a baseline.

### Closed in the sixty-second round

* **A skill was reviewed against the widest tool catalogue rather than the
  credential that follows it.** Enabling a skill re-checked its steps against
  the full catalogue while the proposal had been validated against the
  caller own. A skill is followed by the node guest agent, and the credential
  the console tells operators to issue for that agent holds only the instance
  grant — so a procedure reaching the whole workspace could be approved here
  and then refused at every step the agent took. Review now reads the
  catalogue an instance-confined credential is offered, and the refusal says
  why.

### Closed in the sixty-first round

* **A failed read answered the model with the host own paths and errors.**
  `check_config_drift` trims the managed config path out of a successful
  answer for a confined credential, then returned that same path — and the
  owning account with it — whenever the read failed; `get_plugin_state`
  returned the workspace table name and the SQLite error. The caller of an
  MCP tool may be a third-party model, and `read_failed` already existed for
  exactly this. Both now log the chain and answer only what could not be
  read; the one refusal that is safe and actionable is answered before the
  read, so the generic failure does not swallow it.

### Closed in the sixtieth round

* **The CLI, the support bundle and the exported readiness report evaluated
  the fleet without the recorded duties.** The console, the home page and the
  JSON API pass the duties and the nodes root, so a neo-cli node holding a
  signing duty whose plugins load beside a shared binary is blocked there —
  and these three surfaces called the same node ready. All three now derive
  and pass the same inputs, so an operator comparing the page with the file
  they hand to someone else gets one answer.

### Closed in the fifty-ninth round

* **A workspace this build cannot open was reported ok.** Workspace integrity
  answered ok for a database whose `PRAGMA user_version` is newer than the
  schema this build knows, while `Repository::open` refuses exactly that
  database — so an operator running the health check before an upgrade was
  told the workspace was fine and then hit a hard failure on open.
  `is_success()` now also requires the recorded user version to be at most
  the supported schema version, the supported version is exposed once from
  the repository module so the report and the open gate cannot drift apart,
  and the summary says which version the build supports.

### Closed in the fifty-eighth round

* **A mistyped login token spent the sign preview the operator had already
  reviewed.** The sign form re-asks for the workspace login token, and the
  handler consumed the single-use preview before checking it — so a wrong
  token destroyed the reviewed plan and left nothing to retry, while the
  failure page claimed the request had expired. The handler authenticates
  first and returns a page that says the preview is still there; the nonce
  stays single-use, and only a request that can actually sign may spend it.

### Closed in the fifty-seventh round

* **The agent could stop a node an operator was holding.** An operator holds
  automatic restarts of a node so the watchdog will not relaunch it while
  they edit it. The agent restart and start tools already refused to act on a
  held node; stop did not — so a model could be told that the node was held
  and stop it on the next call, and the watchdog will not bring a held node
  back. `stop_node` now applies the same hold check, and its description
  says so.

### Closed in the fifty-sixth round

* **A count a federation peer did not publish was read as a count of zero.**
  A peer that publishes every node running but never sends `errorNodes` was
  badged healthy, because a missing count was read as zero — and the verdict
  text said the opposite: counts that were not published at all are not a
  pass. The verdict now requires the peer to actually publish an error count
  and a syncing count of zero, and the journalled line writes an unpublished
  count as unknown. An empty workspace keeps its pass: a count that was not
  published cannot describe a node that does not exist.

### Closed in the fifty-fifth round

* **A plugin package record read as installed over files the host no longer
  has.** The record is written once, at install time, and nothing re-checked
  it, so a directory removed by hand left a row saying `installed` over files
  this host no longer has — the same gap the runtime table closed with its own
  on-disk column. `PluginInstallation::is_on_disk` checks the directory and
  the manifest the record names, and both the Plugins page and the node
  configuration tab say `record only — files missing` when they are not there.
  A unit test covers the predicate and an integration test covers the page in
  both states; both fail without the check.

### Closed in the fifty-fourth round

* **`--import-backup` mutated a workspace with no audit entry.** The console
  has written `BackupImported` since the import was first wired there, so an
  operator asking what replaced their fleet got an answer only if the restore
  had been done from a browser. Both CLI forms now record the same entry,
  carrying the counts the import reported.

### Closed in the fifty-third round

* **A read-only node with a dormant signer binding could not start from the
  browser or the watchdog.** `launch_node` resolved the signer unconditionally,
  so a node that merely carried a binding demanded a registered backend even
  when its duty never signs. It now resolves only for a signing duty, as the
  CLI and `prepare_node_signer_launch` already do; a signing duty with no key
  bound is still refused.

### Closed in the fifty-second round

* **`--generate-node-config` overwrote and deleted without a copy.**
  `write_node_config_to_path` committed over whatever was at the path the
  operator named, and `remove_stale_sidecars` deleted every plugin config a
  bare render does not produce — the one path that could lose an operator's
  edits silently, while `--reconcile-node-config` has always saved one.
  `write_node_config_to_path_backing_up` now copies the primary file and every
  sidecar it replaces or deletes, from the same stale list the deletion uses;
  two tests pin both cases and fail against the old generator.

### Closed in the fifty-first round

The last open item from the forty-sixth round's metrics and observation
audit.

* **A stale reading could be the reference head.** `reference_heads` grouped
  every node whose history carried a height, whatever its age, and elected the
  highest. A node whose sampling stopped while it was ahead therefore stayed
  the yardstick for its chain for as long as its rows were retained, and every
  healthy node on that chain reported a lag against a height nobody was
  producing — while the guard chain was refusing to judge that same node from
  that same reading. The election now applies `stale_sample_seconds`
  (`src/observe/classify.rs`), the number the guard chain and the public status
  already shared, and a reading dated in the future is refused with it.
  `src/observe/fleet.rs`, `src/core/node_health.rs` and
  `src/supervision/observation/evaluate.rs` all pass it, so a page cannot
  compare a node against a reading the state machine would have rejected.
* **One test pins it**: a reading too old to judge a node cannot be the
  reference head. It fails against the old election.

### Closed in the fiftieth round

The last telemetry item the forty-sixth round's metrics audit left open.

* **A health verdict published no age.** `ChainMetricRow` carried
  `health_state` and nothing else about the judgement, so the exposition
  said what the workspace concluded and never when. A supervision loop that
  had stopped left `neonexus_node_health{state="healthy"}` in place for as
  long as the database kept it, and a scraper read a healthy node.
  `neonexus_node_health_judged_at_unix` now carries
  `NodeHealth::evaluated_at_unix` (`src/web/api.rs`,
  `src/metrics/prometheus/families/chain.rs`), absent for a node never
  judged — a timestamp for a verdict that does not exist would be a second
  fabrication on top of the first.
* **Three tests pin it**: the moment is published as an absolute timestamp,
  an unjudged node publishes neither series, and an unread timestamp emits
  no sample rather than a zero.
