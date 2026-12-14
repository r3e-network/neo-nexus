# Changelog

All notable changes to NeoNexus are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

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
- **An upgrade acceptance that can never pass can now be abandoned.** A pending
  review held its whole network's scheduled upgrades until it verified, and a
  node left unusable by the switch could never produce one, so the hold was
  permanent and deleting the node was the only exit. `放弃升级验收` /
  `abandon upgrade review` and `--node-version-json … abandon-review` close it:
  the baseline, progress and every conflict stay, the hold ends, and the
  confirmation names the scope, the peers it releases and whether this node is
  pinned. A closed review is no longer summarised as `验收通过` unless it
  verified. The exit is operator-only: no agent tool releases a network-wide hold.
- **The MCP endpoint completes the handshake a compliant client sends.** It
  answered `tools/list` and `tools/call` only, so a client that sends
  `initialize`, then `notifications/initialized`, then `ping` could not connect.
  It now speaks revision `2025-06-18`: `initialize` returns the protocol version,
  the `tools` capability and the server name and version, `ping` answers an
  empty result, and a notification is acknowledged with `202` and no body. A
  body that is not JSON is `-32700` and one that is not a request object is
  `-32600`, where the extractor answered an HTTP 422 no JSON-RPC client can
  read. An absent `jsonrpc` is still read as 2.0; another declared revision is
  refused rather than answered in another dialect.

- **`get_plugin_state` lets an agent read the plugin catalogue that applies to
  its node.** The console showed which plugins apply to a node and the tool
  surface did not, so a copilot asked to explain a launch configuration had no
  way to read it. The answer is the catalogue for the node's runtime, each entry
  saying whether this node's launch configuration decides it or the runtime
  does, and it reads the workspace record rather than the running process.

### Changed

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

- **An agent lifecycle action no longer costs it two of its five.** The
  breaker counts lifecycle transitions in the journal, and `restart_node`,
  `start_node` and `stop_node` each wrote a second entry of the counted
  kind beside the one the supervision layer had already written. An agent
  could therefore bounce a node three times rather than five, and the
  refusal it then read named a count twice the actions it had taken — a
  number the node page repeated. The entry the agent writes now records
  who asked and why under `agent-action-executed`, which the breaker does
  not count, so one action is one unit and the journal still says which
  credential did it.
- **A console that cannot read an instance agent association no longer
  reports a state it never saw.** Five paths folded a failed read of
  `node_hermes_agents` into a definite answer. The MCP surface refused with
  "the guest agent is not enabled", so an operator went to enrol an agent
  that was already enrolled; the heartbeat answered `autonomous_healing:
  false` after the beat had been stored, so an agent told its operator that
  self-healing had been taken away; `GET /api/nodes/{id}/agent` answered
  `enrolled: false` to a credential that may be a third-party model; the
  healing toggle told an operator to enrol an agent first; and saving the
  node form with the agent box ticked wrote a *fresh* enrolment over an
  association it had failed to read, dropping the healing grant, the last
  heartbeat and the reported version under a banner that said the node was
  updated. Each now says what it could not read: the MCP surface answers
  `-32000`, the heartbeat reports `status: recorded` with the grant null,
  the status endpoint returns every field unknown and keeps the database
  detail in the log, the toggle says nothing was changed, and the form
  leaves the association alone and names it in the flash.
- **A workspace archive no longer drops the agent and the procedures it was
  taken with.** `node_hermes_agents` and `hermes_skills` were not carried by
  the backup schema at all, so an operator who enrolled a copilot, let it
  write down procedures, exported a workspace and restored it after a disk
  loss got the fleet back with the copilot silently un-enrolled and everything
  it had been taught erased — and the import summary reported the nodes and
  plugin states as fully restored, because no counter existed that could come
  back zero. Archives are now schema 8 and carry each node's agent
  registration and stored procedures, and the export summary, the validation
  summary, the import summary, the CLI text and the restore confirmation page
  all count them. The one thing an archive records and never restores is the
  autonomous-healing grant: an agent comes back without the authority to
  restart or stop a node until an operator grants it again on the restored
  workspace, and the summary reports how many grants were withheld. The
  heartbeat and the agent version the archive recorded are not restored
  either: they are reports from an agent the restored workspace has never
  heard from, and the instance page reads both as measurements it took. An
  archive whose procedures collide — one id under two nodes, or two names on
  one node that differ only in case — is refused before anything is written,
  rather than failing inside the restore on a constraint error that names
  nothing an operator can act on.
- **A stored procedure this build can no longer run says so wherever it is
  offered.** A procedure is checked against the tool catalogue when it is
  written and again when an operator switches it on, but the catalogue moves
  with the build: a tool a later version no longer offers leaves an enabled
  procedure whose step can never run, and nothing re-reads it. `list_skills`
  now carries `runnable` and `blocked_reason` on every entry, and the instance
  panel names the step that cannot run, so neither an agent nor an operator
  reads "enabled" as "the agent can follow this". A read changes nothing:
  the stored state stays what the operator decided.
- **A restored procedure this build cannot run is no longer switched on.**
  Every path that writes a procedure checks it against the tool catalogue —
  the agent's own proposal, the form an operator writes with, and the review
  that switches one on — and a restore checked none of them, so an archive
  written by another build could hand this workspace a procedure that was
  switched on and named a tool that no longer exists. It lands `proposed`
  instead, which is where a procedure this build cannot run belongs, and the
  validation summary, the import summary, the CLI text and the restore
  confirmation page all report how many were restored that way.
- **A plugin package record whose files are gone no longer reads as
  installed.** The record is written once, at install time, and nothing
  re-checked it, so a directory removed by hand left a row saying `installed`
  over files this host no longer has — the same gap the runtime table closed
  with its own on-disk column. The Plugins page and the node's configuration
  tab now check the files the record names and say `record only — files
  missing` when they are not there.
- **`--import-backup` records the import in the workspace journal.** The
  console has written a `BackupImported` entry since the import was first
  wired there; the CLI mutated a workspace with no audit entry at all, so an
  operator asking what replaced their fleet got an answer only if the restore
  had been done from a browser. Both `--import-backup` and
  `--import-backup-json` now record the same entry, carrying the counts the
  import reported.
- **A read-only node with a dormant signer binding starts again from the
  browser and the watchdog.** `launch_node` resolved the signer
  unconditionally, so a node that merely carried a binding demanded a
  registered backend even when its duty never signs — and the browser and the
  watchdog refused to start a node the CLI had always started. The launch now
  resolves only for a signing duty, exactly as the CLI does and as
  `prepare_node_signer_launch` and `expected_config_context` already assumed;
  a signing duty with no key bound is still refused.
- **`--generate-node-config` no longer destroys the file it writes over.** The
  path is one the operator names, and it may already hold a config somebody
  edited: a rerun with different ports overwrote those edits, and the write
  removed any plugin sidecar a bare render does not produce, with no copy left
  behind. `--reconcile-node-config` has always saved one. The generator now does
  too — for the primary file, every sidecar it replaces and every sidecar it
  deletes, named `<file>.generate-bak.<timestamp>` — and both the text and JSON
  reports list what it saved. A first generation has nothing to lose and reports
  `backup: none` rather than littering a directory with empty copies.
- **A reading too old to judge a node is no longer the reference head for its
  chain.** `reference_heads` grouped every node whose history carried a
  height, whatever its age, and elected the highest — so a node whose sampling
  stopped while it was ahead stayed the yardstick for as long as its rows were
  retained, and every healthy node on the chain was reported as behind a height
  nobody was producing. The guard chain already refused to judge that node from
  a reading this old; the election now refuses it too, on the same threshold
  (`stale_sample_seconds`), and a reading dated in the future is refused with
  it. A chain left with fewer than two fresh members reports no reference head
  rather than comparing a node against itself. When the monitor policy cannot
  be read, the default interval is used instead of a hardcoded 15s.
- **The exposition now says when a health verdict was reached.** The `state`
  label said what the workspace concluded and nothing said when, so a
  supervision loop that had stopped left `neonexus_node_health{state="healthy"}`
  published for as long as the database kept it and a scraper read a healthy
  node. `neonexus_node_health_judged_at_unix` carries the evaluation timestamp
  as an absolute value, so `time() - neonexus_node_health_judged_at_unix > 300`
  catches the stale verdict; it is absent, like the state itself, for a node
  nobody has judged.
- **A peer or mempool reply that cannot be read is no longer counted as zero.**
  A `getpeers` answer without a connected list, an unparseable
  `getconnectioncount`, `net_peerCount`, `eth_getBlockTransactionCountByNumber`
  or `txpool_status`, and a `getrawmempool` that answers with neither a list nor
  a detailed object all became "0 peers" or "0 transactions" — which classified
  a node nobody could read as `isolated` or idle, the one verdict an operator acts
  on immediately. The probes now fail with the shape they could not read, and an
  empty list is still a real zero. `--peer-health`, `--mempool-status`, the node
  page and the two agent tools report the failure instead of the number.
- **A node whose runtime was reinstalled can be bound again instead of being
  stranded.** Reinstalling a release after removing its record puts a different
  file at the same path, so the stamp the node's version history points at stops
  matching any registered package. The console then refused to start the node
  *and* refused to rebind that package as "already using the selected version",
  and the node page hid the option entirely — so a node stayed down until someone
  edited the workspace by hand. A switch is now refused only when the node is
  registered to exactly that package, the preview says the binding is being
  re-registered, and the page offers the package. Scheduled, rollback and
  recovery plans keep the old rule, because nothing may re-bind a node to its own
  slot by itself.
- **A console install can no longer take over a registered package id.** The
  catalogue id is the installation's primary key, so a release published under an
  id that is already registered — from another catalogue, or republished with a
  different file — silently rewrote that record and broke every node whose
  version history points at it. The install is now refused before anything is
  downloaded, and the refusal names the record in the way and how to replace it.
  The scheduled upgrade path already refused this.
- **A database that cannot be read no longer looks like an empty fleet.** The
  supervision loop turned a failed node-list read into "there are no nodes"
  and every caller then acted on it: finished processes were reaped and
  dropped without a journal entry, scheduled restarts were cancelled with
  nothing recorded, the observation loop forgot what it knew about every node,
  and a restart hold that could not be read counted as no hold at all — so a
  node an operator had parked while editing it could be relaunched. The read
  now fails loudly: exits stay for the next tick, schedules stay pending, the
  observation pass is skipped, and an unreadable hold is treated as a hold.
- **An empty attention queue no longer contradicts the tiles above it.** The
  queue's header read "last judged 3s ago" from the *newest* verdict while the
  summary tiles on the same page read "oldest verdict 3h old", so one node
  judged a second ago hid a node nobody had judged for hours — on the one
  screen whose whole job is to say that nothing needs doing. It now names the
  oldest verdict.
- **A workspace export is owner-only on Windows too.** The archive is plaintext
  JSON — node inventory, wallet profile records and event text — and on Windows
  it inherited the export directory's ACL, which under a default user profile
  lets other local accounts read it. It is now created with the same owner-only
  protection the workspace gives a config that holds a wallet unlock password,
  before anything is written, and the documentation gate measures that rather
  than asserting it.
- **`--import-backup` says when it created the workspace it imported into.**
  Opening a database creates it, so a mistyped path imported into a workspace
  nothing reads and still reported success. Rebuilding a workspace elsewhere is
  legitimate — the CI acceptance job does exactly that — so the import is not
  refused; both outputs now say that the target did not exist.
- **A failed check stays failed when its output is piped into a reader that
  closes early.** A write failure on stdout exited 0 whatever the command had
  concluded, so `neo-nexus --fleet-health … | head` reported success for a fleet
  that needed attention. The exit code now belongs to the command.
- **A busy database no longer blocks starting, stopping or restarting a node
  from the browser.** The external-process sweep held the supervisor lock across
  its database read on every tick; the read now happens before the lock is taken.
- **The documented peer-health thresholds are the ones the code applies.** The
  reference described a `min_expected_peers` setting that exists nowhere: the
  classification is fixed at 0 / 1–2 / 3+ peers, and a reply that cannot be
  parsed is counted as zero peers rather than reported as unknown.
- **Parallel agent tool calls can no longer overspend an hourly budget.** Every
  budgeted tool — restart, stop, start, smoke sweep, safety snapshot, skill
  proposal and skill outcome report — counted this node's journal and then acted,
  so two calls arriving together both read a count under the limit and both
  acted: a model firing parallel tool calls spent more than the budget it was
  held to, and the journal recorded the overspend. The count and the action are
  now one step per node, held from before the count is read until the action has
  finished. Nodes never wait on each other and the read-only tools never take
  the lock.
- **A workspace backup can no longer contradict itself.** The export reads a
  workspace through many separate connections — six per node plus eight more
  — so a writer could commit between two of those reads and leave an archive
  holding a node whose wallet it does not carry, or an event naming a node it
  does not hold. The restore is transactional, so that surfaced as a restore
  that refuses, on the one artefact whose whole purpose is to restore. The
  export now brackets the whole read with a `PRAGMA data_version` fence and
  re-reads when another connection committed underneath it; after four
  overtaken attempts it holds a read transaction, so writers wait behind the
  read rather than racing it. Nothing blocks during the ordinary attempts:
  the fence holds no lock, so the supervisor keeps writing exactly as before.
- **A snapshot whose archive is already published is no longer reported as a
  failed apply.** The manifest is written after the archive is moved into place,
  so a failure there was raised as an error and the retry it invited was refused
  because the first attempt had already published its entries. The apply now
  says the archive is in place and only NeoNexus's record is missing.
- **A snapshot's import mode is decided by the file, not by a name NeoNexus
  wrote.** Whether an archive could be applied was read off the first of three
  names, so the page's "a single file, not an archive" asserted a fact about
  content nothing had read. The leading bytes of the cached file now decide, a
  name is consulted only for an absent or unrecognised file, and the page says which.
- **Verifying a snapshot hashes the file an apply would read.** `verify` hashed
  `source_path`, which for a downloaded snapshot is not a file on this host, and
  it was unreachable because caching records the digest it computed on the way
  in. It now hashes the cached file, names it in both messages, and stays
  available as **Re-verify**.
- **Two overlapping snapshot operations can no longer share a path.** A staging
  directory was named after the snapshot alone and a download's temporary file
  after its target, so two operators reset each other's staging tree and
  truncated each other's temporary file mid-digest. Applies are serialised in
  the process and a download's temporary name is unique to the operation.
- **A cached snapshot file that has been deleted is reported, not offered.** The
  inventory still showed it verified, offered **Apply**, and then failed with a
  message about the *source*. The row now says the cached file is gone and offers
  nothing, and the apply names the cached file.
- **The guest agent's status tool no longer promises numbers it does not
  return.** Its description advertised peer count and sync status, and an agent
  that infers them restarts a validator that is only catching up. The answer now
  carries its own block height and names peers and sync as not measured.
- **The JSON API no longer answers "this node has no duty, signer or agent"
  when the database could not be read.** `/api/nodes/{id}/iac`, `/api/fleet/iac`
  and `/api/fleet` swallowed those read failures and returned `200` with a
  manifest a validator could be deployed from; the MCP tools turned the same
  failures into "unbound", "not judged" and `404`. All of them now answer an
  error, and an MCP answer carries no detail to a third-party caller.
- **A credential confined to one instance is no longer told the host path of
  the binary.** `get_node_config` redacted the command line for exactly that
  reason and returned the absolute path of the binary beside it, naming the
  console's user and install layout to the one credential designed to be handed
  to a third-party model. A confined credential now receives the file name; a
  session or `admin_all` token still sees where the file lives.
- **`docs/AGENT_API.md` no longer calls the session cookie encrypted.** The
  value is an opaque random handle with nothing in it, held server-side; the
  sentence invited an operator to treat a copied cookie as protected.

- **Reconciling every drifted configuration no longer claims a workspace it did
  not finish.** The batch skipped any node whose workspace path, signing context
  or on-disk comparison it could not resolve, then answered "reconciled N" as if
  the whole fleet had been checked. Those nodes are now reported, and the pass
  fails with the node and the reason for each one it could not look at.
- **The restart-hold control now says what it will do, and refuses anything that
  does not.** It flipped whatever state the server happened to be in, so a double
  click or a stale tab undid the change under a success banner. Both buttons now
  post their intent, a submission without one is refused, and pressing a button
  whose state is already in place is idempotent and journals nothing.
- **An automatic-caching round that was discarded no longer disappears.** When
  the cache sources changed while the worker ran, its result was dropped in
  silence and the last journal entry kept claiming a healthy cache. That round is
  now journalled as a warning, and a pass that cannot read the source list says so.
- **A historical recheck that can never advance says so.** A backfill whose target
  left the local block cache fails identically on every later round and was
  journalled as "paused, waiting to retry". Those failures are now typed, and the
  journal tells the operator to stop the recheck and pick a new target.
- **A block-cache append held back by the witness names the witness.** Refusing
  to append because the two nodes do not yet agree on a height above the cached
  tip said only that the witness had not caught up, without saying which node
  that was or how far behind it stood. The refusal now names the witness node
  and states the witness height, the source height and the cached height.
- **Every member of a launch pack now gets its own health-check budget.** One
  deadline for the whole run let the first member consume the entire timeout and
  failed every later one at its first check. Each wait now starts its own budget,
  and the failure message is true.
- **A signer sidecar command may no longer carry a secret.** The command is copied
  into four pack files that claim to hold references only, and an inline
  `--password` or `--token` was flagged only after the fact. Such a command is now
  refused when the roster is built and when a plan is read back from a manifest.
- **A signer that declares a sidecar command but no argv plan is no longer
  reported as "no sidecars".** `--launch-pack-sidecars[-json]` dropped such a
  signer and answered `status: empty` with exit code 0, while
  `--validate-launch-pack` fails the very same state. The report now refuses and
  names the signer.
- **A failing provisioning check no longer asserts what it just failed.**
  `wallet-provisioning-entries` printed "entries match committee signer
  references" on its FAIL line, so the common mismatch — the same number of
  entries, a different number of wallet references — looked like a pass. Both
  checks now state what differs.
- **The Windows start script no longer splits an argument that holds a space.**
  `Start-Process -ArgumentList $Args` joins an array with spaces and quotes
  nothing, so a `--config` path under `C:\Users\First Last` reached the node as
  two arguments. The script now passes one pre-quoted command line.

- **A stored federation probe is no longer presented as a peer's state now.** A
  peer that was switched off, whose URL changed, that the monitor no longer polls
  or that aged out was still badged healthy and counted. A record now carries why
  it is not current (`Disabled`, `Monitor off`, `Old URL`, `Stale`).
- **A peer with one node up out of twenty is no longer probed healthy.** The
  remote verdict asked only whether *one* node was running. A peer is healthy
  only when every node it publishes is running, none is catching up and none is
  in error; the message names how many are syncing.
- **A confirmed `Stop lab` is checked against the members the review page
  listed.** The second post stopped whatever the lab happened to contain when
  the click arrived, so a stale tab could take out a lab that had gained or lost
  a member. The review page pins the members it showed and the confirmation
  refuses if the lab no longer matches them.
- **An unreadable stored lab profile is no longer reported as a non-signer.** The
  security tab read a failure to resolve a validator key as "this lab member does
  not sign blocks". The tab, the banner and the health tab now say the signing
  identity could not be read and that the stored lab profile has to be fixed.

- **A node started while a fast-sync archive is being unpacked is no longer
  written to.** The apply checked the node was stopped before opening the
  archive, and opening one takes minutes. The console now reloads the node
  immediately before anything is published and refuses if it is running.
- **The host load chart no longer draws a line across a gap in its readings.**
  Every consecutive pair was joined, so a stalled tick was drawn as a ramp, and
  the caption claimed the configured cadence. Each series now starts again after a
  gap, and the caption reports the cadence, gaps and longest gap actually recorded.
- **The public status says how old its chain-state counts are.**
  `syncingNodes` and `nodesNeedingAttention` are read from stored verdicts, which
  stop moving when the monitoring loop is off — so `nodesNeedingAttention: 0`
  could mean "nobody needs attention" or "nobody is looking".
  `/api/public/status` now carries `monitoringEnabled`, `chainStateAgeSeconds`
  and `chainStateStale`, and a disabled monitor's description says verdicts keep
  their last value.
- **One missed RPC reply no longer pages anyone.** The observation loop journalled
  `rpc-health-checked` on any change, so the first failed round produced a
  Critical entry while the state machine still wanted three consecutive failures.
  A failure is journalled only once it has lasted that long, and never twice.
- **A fast-sync archive that cannot be published leaves nothing behind.** The
  archive is moved into the node's chain data directory one entry at a time, so
  a failure part-way through left the entries that had already landed there,
  where nothing removed them and the next attempt failed with "already exists".
  The publish now takes back everything it created and moved, and the error says
  whether the directory is clean or names what it could not remove.
- **A snapshot that is a single file is no longer reported as applied.** Anything
  that was not a `.tar`, `.tar.gz` or `.zip` — an `.acc` export, most commonly —
  was copied into a directory no client reads, and the console then said the
  snapshot had been applied. The apply is now refused with the reason before
  anything is written, and the page says why instead of offering a button.
- **A workspace backup carries the whole event journal.** The export took only
  the 256 newest events, so a restore replaced the target's journal with a
  truncated one. Every event is now written.
- **A stall at the highest head this workspace can see is attributed to the
  chain.** `stall_scope` returned `Node` unconditionally, so `StallScope::Chain`
  was never produced and a chain that stopped producing was reported on each of
  its nodes as that node's own fault. A stalled node that no node on its chain is
  ahead of is now `Chain`, and its reason says so.
- **A fast-sync archive is no longer written into a directory the node never
  reads.** A node whose arguments name a config file of its own is launched
  without a managed config, so where it keeps its chain data is whatever that
  file says. Applying an archive still wrote into the managed path and reported
  success — "snapshot applied to node X — N files" — for data that node would
  never open. The apply is now refused with the reason, nothing is created on
  disk, and the Fast-sync archives page says why instead of offering a button.
  Neo X nodes that pass `--datadir` are unaffected: the flag decides the
  directory there.
- **The ports tab uses the launcher's own rule for an operator config.** The tab
  looked for `--config`, `--config=` and `--config-file`, while the launcher
  also treats `-c` and `--config-path` as a config NeoNexus did not write. A
  neo-go node started with `-c mine.yml` was therefore shown the binds NeoNexus
  writes into a managed config it does not inject.
- **A log line number is now the line's position in the file.** Every surface
  that prints a log tail numbered the lines from the start of its own window, so
  the same line carried four different numbers across the logs page, the
  download, the monitoring tab and the CLI — none of them the position an
  operator needs to find that line on the host. The reader now counts the
  newlines before the window; a log whose earlier part is too large to scan says
  so, and its numbers are stated as counting from the first line shown.
- **Stopping or restarting a selection of instances now reviews first.**
  `POST /nodes/batch-action` took a stop or restart as a single form post, so
  one click on the nodes page signalled every selected instance and nothing on
  the page said what the selection would do. A batch stop or restart now
  answers with a review page that names the instances and changes nothing until
  the same post is repeated with `confirm=yes`. Starting a selection and the
  read-only smoke sweep still run in one step, because neither takes anything
  out of service.
- **Stopping a private lab now reviews first.** The lab page's `Stop lab`
  button took every validator in the lab out of service in one post, while the
  assistant's own lab operation already reviewed the members it planned for.
  The first post now answers with a review page naming every member and how many
  are running, and signals nothing until it is confirmed. `Start stopped nodes`
  still runs in one step, because it only brings members back up.
- **A `node` parameter that names nothing no longer resolves to another
  instance on `/plugins` and `/roles`.** Both pages fell back to the first
  registered node when the parameter matched nothing — a stale bookmark, or a
  link to an instance that has since been deleted — so the page showed another
  instance's plugin toggles and a duty form already preset to it, under a URL
  that named neither. One click then switched a plugin or assigned a duty on a
  node nobody chose. An empty parameter still defaults to the first instance;
  a parameter that names something now says so, names the instances that do
  exist, and selects none. `/logs` already behaved this way.
- **The federation table's headers name the columns they sit over.** `Status`
  was printed over the profile's enabled badge and `Last probe` over the
  probe's own status, so two columns were labelled with something they do not
  contain and the enabled state had no header at all. They are now `Enabled`
  and `Probe status`, in the order the cells are built.
- **A node with RPC switched off is no longer told its RPC surface passes.**
  The runtime checks emitted a green `RPC` pass for every neo-go and neo-rs
  node regardless of `rpc_port`, and a neo-cli node was judged on its RpcServer
  plugin alone — so a node with `rpc_port == 0`, which has no listener and
  whose own console refuses queries for that reason, was reported as having a
  working RPC surface in readiness, the fleet score and the Operations
  findings. RPC off is now stated as a fact at info severity: it is a
  deliberate setting, so it is neither a pass nor a fault, and it costs the
  score nothing.
- **Re-provisioning an instance's agent token now revokes the credential it
  replaces.** Provisioning minted a fresh credential every time and left every
  earlier one live, so the one control an operator would reach for after a leak
  reported a rotation that never happened. It is now an atomic rotation: the
  tokens that speak only for that instance are revoked and the replacement is
  minted in the same transaction. A token that also carries a broader grant is
  left alone, counted, journalled as a warning and named on the page.
- **A runtime package's detached signature is now actually checked.** The
  per-package Ed25519 path was unreachable: the only place a package manifest is
  built hard-coded no signature and no key, so every installation was recorded as
  unverified and the `Signature Verified` tile could never read anything but `0`.
  A catalogue entry may now publish a `signature_url`, verified against the
  catalogue's key over HTTPS, and the review states per release whether a
  signature will be verified, refused for want of a key, or never published.
- **The instance security tab no longer claims the workspace accepts no key
  material.** `Zero Key Ingress` asserted that raw private keys, WIFs, NEP-2
  payloads and passphrases are never accepted or persisted. Two of the four were
  false: wallet validation *requires* an encrypted NEP-2 account key, and a
  wallet's unlock password is written into the node's managed configuration file
  because the client reads it from there. The row now states the real boundary —
  what validation refuses, what a signer wallet must carry, and where the
  password goes (owner-only file, never the workspace database).
- **The "Test Ping" button is gone; it was manufacturing the green badge it
  claimed to verify.** Pressing it wrote a heartbeat no agent had sent, and the
  card then rendered `Hermes Guest Agent Active` over an agent that had never
  connected — the same page also reported `is_alive: true` to the agent API.
  The console cannot reach the agent at all: the agent reports in, and the
  token it would need is shown once and cannot be replayed, so there is no
  honest liveness control to keep. The card now says so and points at the MCP
  curl, which is the only real check; the `/nodes/{id}/agent/test-ping` route
  is removed with it.
- **The configuration table no longer leads with a path that does not exist.**
  The `Config file` column showed `/neo/fleet/{name}/config.json` as its
  primary label. No route serves that path, no record carries that field and
  nothing writes such a file, so an operator copying it into a script or a
  ticket was chasing a fiction. The column now leads with the node's real
  managed config path and names the node second.
- **Two mechanical guards for the same class of defect.** The page-honesty
  suite now rejects `Zero Key Ingress` as a verdict rendered from a literal,
  and rejects `/neo/fleet/` as a path the workspace neither serves nor writes,
  so neither wording can return unnoticed.
- **A workspace configuration export belongs to the network its nodes run in.**
  The export rendered every node from its duty alone, so a private lab validator
  was written with the default private magic, no seed list, no standby committee
  and no wallet — a different network from the one the node joins — while the
  page said the export was the same file the CLI writes. It now resolves the lab
  identity, committee and wallet a launch uses, and the signer context for a
  signer-bound node, so the files it writes are the files a launch writes.
  Because that is what those files are, a signer-bound node's exported file can
  carry its wallet unlock password: the page says so, the directory is
  owner-only, and it belongs with the node directory rather than in a shared
  folder.
- **Readiness and fleet diagnostics describe the configuration a launch writes.**
  Every finding rendered the node from its definition alone, so the surfaces
  agreed with themselves and with nothing else: a single-validator private lab
  was reported on the default magic with an empty seed list and committee, and a
  signer-bound node was validated as a plain relaying one. Launch and restart
  readiness, the fleet score, the Operations findings, the readiness report, the
  support bundle and `--workspace-readiness*` now resolve the same context a
  launch uses, read-only, and report a node whose context cannot be resolved.
- **Drift detection and "Put it back" no longer switch a signing duty off.**
  The comparator, the reconciler, the preview and the assistant's
  `check_config_drift` rendered the expected configuration without the node's
  signer, so every signer-bound node read as permanently drifted and the repair
  on offer rewrote the managed file with its Consensus/StateRoot/P2PNotary
  sections disabled — then reported the file it had just written as matching.
  All five paths now resolve the signer values a launch uses, read-only: no
  lease is claimed, no process is spawned and no remote signer is contacted.
- **A console query no longer pages anyone, and its journal entry is bounded.**
  A refused read-only query was journalled as a warning, and the default alert
  policy routes every warning to a webhook — so an operator exploring a node
  from the console paged themselves for each mistyped method, each receipt that
  was not found and each node that was still starting. Console entries are
  informational now: the outcome of a question someone chose to ask belongs in
  the journal, and a node that is actually in trouble is reported by the
  observation layer, which measures it. The method is bounded and redacted the
  same way the params already were, because the form takes free text and one
  request could otherwise write megabytes into the event table. The recorded
  size is the rendered answer's, and both the journal entry and the page say so
  rather than claiming it is what the node returned.
- **The plugin switch and the Hermes self-healing switch now say what they will
  do, and refuse anything that does not.** Both controls read the current state
  and flipped it, so a double click, a stale tab or a replayed form reversed the
  change it was meant to make — under a success banner, with nothing in the
  journal saying so. Every button now posts its intent, a submission without one
  is refused, and pressing a button whose state is already in place is idempotent
  and journals nothing.
- **A plugin installation is no longer reported as failed after it succeeded.**
  Once the new directory was in place, a failure to delete the backup directory
  turned a completed install into an error, so an operator retried an install
  that had already worked. That cleanup failure is now a warning in the log and
  the install reports what actually happened.
- **Turning a plugin off no longer reads as uninstalling it.** The badge said
  "disabled", which an operator reads as "removed"; neo-cli loads a plugin by
  whether its assembly directory exists, so the package is still on disk and
  still loaded by the node it was installed for. The badge now states whether
  the plugin is in the launch configuration, and the page and the toggle result
  both say that the installed package stays on disk.
- **The plugin install instructions no longer imply a publisher check.** The
  page said the upload was verified against a signature; NeoNexus only checks
  the SHA-256 digest the operator supplies, and verifies no publisher signature
  at all. It now says exactly that.
- **A plugin list or a runtime directory that cannot be read is no longer
  rendered as empty.** A failed listing fell back to an empty vector, so a
  workspace whose plugin records could not be read showed no plugins and no
  error, and the runtime directory page did the same. Both surfaces now state
  that the list could not be read, and the runtime page gives the redacted
  reason.
- **A runtime catalogue change is journalled under its own kind.** Saving a
  catalogue profile wrote no event at all, and deleting one reused the runtime
  upgrade policy event, so the journal could not tell a catalogue change from an
  upgrade policy change. Saving now writes runtime-catalog-profile-updated and
  deleting uses the same new kind.
- **A refused transaction submission now carries the node's own reason.** When
  the node answered a JSON-RPC error, the outcome said the transaction "may
  already exist" — a guess that sent operators looking for a duplicate that was
  never there. The node's own message is now kept, redacted and bounded to 400
  characters with its error code, and the outcome says the node refused the
  transaction and did not write it to the pool.
- **A node that reports no validity window is refused instead of given an
  unbounded one.** A missing maxvaliduntilblockincrement fell back to an
  unlimited window, so a transaction could be signed with an expiry the node
  never agreed to. The quote now fails closed when the node reports no usable
  window.
- **A wallet page that cannot read its bindings says so.** A failed read
  rendered every wallet as unbound and offered a Delete link for each, so an
  operator could conclude a bound signer wallet was unbound and delete its
  profile. An unreadable binding now renders as unknown, offers no delete, and
  the page carries a warning.
- **Deleting a wallet profile against an unreadable workspace is no longer a
  404.** A read failure and a genuinely absent profile both answered "not
  found", so a transient failure looked like a profile that had never existed.
  Only an absent profile is a 404 now; a failed read is a 500 that names the
  reason.
- **API token comparison is now what its comment claimed.** The comparison
  returned on the first differing byte while the comment called it constant
  time. It now accumulates over every byte without an early exit.
- **The headless transaction panel says how to broadcast.** It stated that the
  CLI signs without broadcasting but not what the operator does next. It now
  names the signed_transaction_base64 field the CLI prints, says the CLI has no
  broadcast step, and that the console queries on the page are read-only and
  cannot send it.
- **A runtime installation record can be removed, through a page that says what
  survives.** Nothing deleted one, so a package installed from the wrong profile
  stayed in the table for good — and the same release could never be installed
  again, because the install path refuses a release that already has a record.
  `/runtimes` now links each row to a server-rendered confirmation page that
  names the package, states that no file is deleted, lists the nodes that match
  the record and would stop reading as registered runtimes, and refuses while a
  runtime job is running. The removal is journalled under its own kind.
- **A runtime record no longer reads as an installed runtime over a binary that
  is gone.** The record is written once, at install time, and nothing re-checked
  it: a directory removed by hand left a row reading as installed, and the tiles
  counted it and summed its bytes. The table now says whether the recorded
  binary is still on disk, the counts and the storage tile report what is, and a
  record that outruns the disk is stated rather than counted.
- **A log line that merely says something was not found is no longer diagnosed
  as a missing file.** The rule matched a bare `not found`, which neo-go and
  neo-rs write for peers, transactions, accounts and blocks — so an ordinary
  lookup produced a Critical "Missing file or command" with a recommendation to
  probe the binary path, and, because that rule is evaluated before the crash and
  lock rules, it could hide the real cause on a line that mentioned both. The
  rule now matches the forms a missing path actually takes.
- **A log window that holds no complete line is no longer reported as a log that
  was never written.** A file larger than the window whose last line has no
  newline yields no readable line, and four surfaces called that the same thing
  as an empty log: the diagnosis said the log had no retained output, the logs
  page said the node had not written anything, the monitoring tab said the
  buffer was clean, and the CLI printed "No log output recorded". Each now says
  what is true of the window.
- **The log diagnosis counts every pattern it found, not only the rows it
  shows.** Findings are one per kind and capped at five, so "Found 5 actionable
  log pattern(s)" over thirteen matching lines read as a total. The summary now
  states how many matches and how many kinds there were, and how many it shows.
- **A support bundle no longer calls itself fine when it has no log evidence.**
  The status counted criticals and warnings only, so a workspace whose logs were
  moved, or never written, produced `status: ok` over entries that all read
  `no-log`. Those entries now put the bundle into `review`, and the README
  counts them.
- **The support bundle says what it does not redact.** `privacy.txt` described
  a "redacted node inventory", while the inventory and the log diagnosis carry
  absolute host paths — which on Windows and macOS include the account name. The
  note now says so instead of implying the whole file was scrubbed.
- **A finding's line number in the support bundle says what it counts.** When
  the reader could not count the lines before the window, the number is a
  position inside the window; the page and the CLI both said so and the text
  report did not, so a support engineer opened the file at a line that was not
  there.
- **Truncating one node's log goes through a confirmation page.** The control
  posted straight to the truncation with `data-confirm`, which is behaviour of
  the bundled script: with scripting disabled the first click destroyed the log
  with nothing in between to read. Both entries are now links to a page that
  names the file, its size and whether the node is still writing to it.
- **Creating an API token or importing a wallet profile refuses a path that is
  not a workspace.** Opening a database creates it, so a mistyped path minted a
  token — and printed the bearer secret — into a workspace the running console
  never reads. Every other token command already refused such a path.
- **`--designation` fails only when a key was compared and found absent.** With
  no public key nothing about this node was checked, yet it exited 1 — so a
  script gating on the exit code alarmed on a node that may well be designated.
  The JSON field was nullable for the same reason; the exit code now agrees.
- **The headless restart hold is idempotent, and keeps the original hold.** A
  release on a node that was never held journalled a policy change that never
  happened, and a second hold overwrote the time and reason an incident review
  reads. Both now say nothing changed and journal nothing.
- **The help text describes the workbench options as what they are.** `--bind`,
  `--port`, `--web-token-file` and `--web-public-origin` are parsed only after
  `--web`, so a command written from the help was rejected as unknown. The help
  now shows them as `--web` sub-options, lists `-h` and `-V`, and says that a
  node with no verdict yet does not fail `--fleet-health`.
- **An operator's restart hold now binds the agent's own tools.** `restart_node`
  and `start_node` ignored a hold the watchdog honours; the lifecycle budget
  counts starts and stops over a full hour of the journal, a failed action
  returns `isError`, and confined IaC and drift answers carry file names.
- **A removal or a failed read no longer states the opposite of the fact.**
  Deleting a runtime installation record says that a stopped node bound to it
  will refuse to start; a failed pin no longer replaces the Critical reason a
  node was left stopped; and a failed duty, wallet, hold or quarantine read is
  no longer rendered as an absence, including in the live chain probe.
- **The node page states only the binds and upgrades it computed.** The P2P bind
  comes from the generator's own rule, a loopback multiaddress is offered only
  for a loopback bind, and a newer package reads as installed rather than as an
  available upgrade while it is pinned, held or unscheduled.
- **Two chain measurements that were computed are now exported.** The age of a
  node's own head block and the moment its newest sample was taken were read from
  the node, carried into the Prometheus row and then dropped at the exposition, so
  a scraper could not tell a three-day-old head block from a current one.
  `neonexus_node_seconds_since_head_block` and `neonexus_node_sampled_at_unix` are
  published; the second is absolute because the exposition has no clock of its own.
- **Every exported metric is documented, and the build enforces both ways.** The
  page named eight chain families and nothing about the fifteen workspace, host,
  process and missing-process ones the same endpoint publishes. A test now fails
  when the exposition publishes a family the page never names.
- **The OpenAPI description no longer implies the signer relay authenticates
  anything.** `security: []` there means no workbench credential, not no
  authentication: the relay forwards the caller's own bearer or workload proof.
  A `Signer Relay` tag says so, and the MCP path lists its `202`/`400`/`403`.
- **A refused agent action is journalled as itself, and spends none of the budget
  that refused it.** The refusal borrowed `node-start-failed`, which the breaker
  counts, so the journal stated a start had failed when nothing was attempted and
  every retry appended another Critical alert. It is now `agent-action-refused`
  at Warning, and the node page's breaker badge reads the same rule.
- **The generated Hermes snippet states the scope the router actually applies.**
  It claimed the token is refused outside `/api/nodes/{id}/`, which holds only for
  a token carrying nothing else — one that also holds a fleet-wide read grant is
  not confined. The snippet now says which case it describes.
- **The binary probe no longer claims an RPC check it never makes.** The agent
  tool, four buttons and `docs/web.md` all promised the node's RPC socket; the
  handler runs `--version`/`--help` probes only. The agent's log tool also stops
  reporting a window with no complete line as a node that wrote nothing.
- **No download URL may carry a credential.** Snapshot downloads, runtime
  packages, their signature URLs, both redirect validators and the catalogue
  source accepted `https://user:token@host/…`, which every other URL surface
  refuses. A presigned query string is still accepted — that is how a snapshot is
  published.
- **The launch-pack secret boundary sees a key by its shape.** It decided by
  whether redaction would change the string, so a WIF or a raw hex key pasted
  into `wallet_path` passed. It now applies the same shape test the NEP-6
  boundary uses; a field whose name says it is a digest is exempt.
- **A downloaded log says what it is, and no longer truncates in silence.** The
  download was the page's 200-line window with nothing said about it. It now
  writes the whole read window unless the operator narrowed it, and opens with a
  header naming the node, path, window, filters and how many matching lines it
  holds. The search pattern is named rather than echoed: it may be the secret
  being checked for.
- **`--node-status` dates the RPC verdict it publishes.** The row is a stored
  probe, not one the command ran, and neither variant printed when it was taken,
  so a three-day-old "healthy" read exactly like a fresh one. The text report
  says the probe is stored and how long ago it was taken; the JSON carries
  `checked_at_unix`.
- **The node editor asks the same two gates `/roles` asks before it writes a
  duty.** `set_node_role` checks neither `role_availability` nor
  `node_launch_support`, so a forged or stale form could persist a duty the
  launch path refuses, and persist it again on every unrelated edit because the
  duty rides a hidden input. A duty the node already holds is not re-gated, so
  an unsupported one stays editable in every other field.
- **`/wallets` no longer calls a wallet that is signing unused.** "In use" read
  `last_used_at_unix`, a column nothing wrote, so a leased wallet was filtered
  out by the usage filter and by a search for "used", and a filter that matched
  nothing claimed the workspace had never validated a wallet while the tiles
  above it counted three. The filter now answers from the workspace's leases — a
  wallet is in use while a node holds it — and says so when the leases cannot be
  read; an empty result says the filter matched nothing. Binding a profile to a
  node stamps `last_used_at_unix`, which had no production writer at all.
- **A support bundle is written even when one node's log cannot be read.** One
  unreadable log failed the whole export, so the operator who needed the rest of
  the workspace got nothing. That node is now an entry with status `unreadable`,
  the reason and no findings; it is counted separately, and the bundle's status
  cannot read `ok` over evidence it never saw.
- **The log collector's line allowance is no longer capped by a byte constant.**
  `MAX_LINE_LENGTH` — 64 KiB of one line — was applied as a line count, which
  capped nothing because the global budget is smaller. The allowance is bounded
  by the global line budget alone, and a test pins it.
- **The unused fleet summary is gone.** `DashboardSummary` had no reader in the
  console, the CLI, the API or the agent tools, and its only query read plugin
  state once per node. The module, its `WorkspaceQueries` wrapper and its test
  are removed.

- **The host-health table is scoped to the node its banner names.** The node was
  injected as a search string — a substring match — and any typed search widened
  the table back to the whole host. The scope is now an exact node id that survives
  every other filter, and a node that cannot be resolved says so.
- **The alerts page no longer promises a chain-health watch that is switched
  off.** It stated that chain health is evaluated for every node, while the
  observation loop returns before evaluating anything when the RPC health monitor
  is disabled. The notice now follows the stored policy and says what stops.
- **A comparison no longer counts heights it never examined as disagreement.**
  The heading divided the matching heights by the whole range, so "3 of 10 agree"
  was printed for a run that had checked three heights and found all three in
  agreement. The denominator is the examined count, and what was skipped is said.
- **Federation separates a peer nobody has polled from a stale one.** "Not
  current" included a server with no probe at all, and the filter labelled
  "Status" filtered the enabled switch. There is now a "Never probed" tile, and
  the filter is named for what it filters.
- **The alerts queue note no longer covers a tile it does not describe.** It said
  the counts cover the latest N delivery attempts, printed under five tiles of
  which Pending is the whole outbox.

- **A page that could not read the fleet no longer renders an empty, healthy
  one.** `/monitor`, `/nodes`, `/operations`, `/alerts`, the activity tab, the
  runtime panel, the dBFT section, the log size readout and the API-key and
  federation delete forms each turned a read failure into an empty result and
  drew the same "nothing to report" an empty fleet would. Each now names what
  could not be read, and a delete form that cannot confirm the row exists
  revokes nothing.
- **Provisioning a guest-agent token reads before it writes.** A failed read of
  the node list or the association was swallowed and the handler redirected as
  though it had succeeded, so a token could be minted or revoked against state
  nobody had read. A read failure now returns before either, and a disabled
  agent is re-enabled with the healing grant it already held rather than
  re-registered from scratch.
- **A confined credential cannot name another instance by a short name.**
  Messages were redacted only for peer names of four characters or more, so a
  three-character instance name reached a credential documented never to see
  one.
- **Diagnosis says when a check did not run.** A cache-conflict or identity read
  that failed was reported as no conflict and no identity, which reads as a
  clean result; both now carry a flag saying the check was not completed.

- **A workspace import from the console is reviewed before it writes.** The
  button posted straight to the restore behind a `data-confirm`, which is
  behaviour of the bundled script: with scripting disabled the first click
  replaced the workspace with nothing to read, and the sentence it showed named
  four kinds of row while a restore writes twelve. The first request now answers
  with a page that lists what the archive holds, what it would overwrite and what
  it would leave alone; only a request carrying `confirm=yes` writes.
- **The console refuses an import over a workspace with a node running.** The
  CLI has always refused it and the safety notes say so, but the console's
  handler did not check — so the same archive could be applied from a browser
  over live nodes, rewriting the binary path, arguments and ports of processes
  the supervisor is running and releasing the signer lease a running node holds.
  The refusal runs before the review page too, so the page never offers a button
  the import will refuse, and a node list that cannot be read is not a fleet with
  nothing running.
- **A restore that changes a wallet's identity no longer fails outright.** A
  wallet profile's upsert will not change its digest, address and path while any
  node holds it: its `WHERE` matches no row, the statement reports zero changes and
  the call errors — which inside the restore's single transaction takes the whole
  restore with it. The restore wrote the profiles before it released the leases
  those nodes held, so an archive that changed the identity of a wallet its own
  nodes held was refused even though it was about to replace exactly those nodes.
  Leases are released first now. A profile held by a node the archive does not
  replace is still protected and the restore still fails, but the refusal now names
  the profile and the node holding it instead of saying only "release the bound
  wallet profile".
- **Restoring a workspace's own backup no longer duplicates its journal.** An
  archive carries the redacted message, so an entry whose stored text mentioned a
  secret never matched itself on the way back in and came back as a second row
  holding a message the workspace never had. An entry already present is now
  recognised by what it would have exported as.
- **A support bundle no longer leaves an orphan archive behind.** The `.zip` was
  published before the bundle directory was renamed into place, so a failure in
  the digest or the rename left a published archive describing a bundle that was
  never published — and the name chooser skips any name that exists, so it was
  never reused and never cleaned. The directory is published first and the archive
  second, and a failure removes both.
- **Replacing a cached snapshot archive no longer destroys the verified file.**
  The move deleted the target before renaming onto it, so a failed move left
  neither the verified archive it was replacing nor the new one at its published
  name. `fs::rename` already replaces an existing file atomically on both
  platforms, so nothing is deleted first, and a move that fails takes the staged
  download with it.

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
[docs/CHANGELOG-archive.md](docs/CHANGELOG-archive.md).
