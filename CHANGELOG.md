# Changelog

All notable changes to NeoNexus are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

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
- **The agent is no longer told that a recovered read failed.**
  `get_monitoring_health` took the newest entry of a kind, and the same kind now
  carries both ends of an outage, so a recovery would have been reported as the
  last failure. It reads the newest warning of that kind instead.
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
- **A restart policy nobody could read is not the built-in default.** The
  supervision loop read the watchdog policy once at startup and fell back to
  `default_restart_policy()` on a failed read — and that default has automatic
  restarts on. A workspace that did not answer therefore relaunched a crashed
  node under a budget no operator chose, including every node of an operator
  who had switched automatic restarts off. The loop now runs under
  `unreadable_restart_policy()` — the same numbers with automatic restarts off
  — until the workspace answers, journals `watchdog-policy-unreadable` once,
  and settles a crash in that state with the reason rather than claiming that
  restarts are off. A read that starts failing later keeps the last policy it
  read, because cancelling a scheduled retry would leave a node down, and says
  in the journal that a change saved now does not take effect.
- **A stored procedure is judged runnable by one catalogue, whichever
  credential asks.** `list_skills` validated against the caller own
  catalogue while the instance panel, the review that switches a procedure
  on and a restore all validate against the instance credential the console
  issues. A workspace-wide caller was therefore told a procedure naming
  `take_snapshot` was runnable while the page said this build cannot run it
  and refused to enable it — one stored row carrying two opposite verdicts
  about the one question `runnable` exists to answer. The answer is now
  judged against the instance credential, and the tool description says so.
- **A failed safety snapshot no longer reads as a snapshot that exists,
  and the export budget is the workspace own.** `take_snapshot` returned a
  failed export as an ordinary tool result, so a model reading the text as
  success went on to the irreversible step the snapshot was taken for; every
  sibling tool already set `isError`. The budget was counted from one node
  journal while the tool description promised an operator own exports
  counted too — the console journals its `/backup` export with no node at
  all, so it never appeared, and a fleet of N instances could take 3N
  plaintext archives of every node configuration, API-token digests and
  signer bindings in an hour. The count is now workspace-wide, read by kind
  so a busy journal cannot push the exports out of the window, and the
  export takes the workspace lock rather than one node, so two instances
  cannot each read a count under the limit and both act.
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
