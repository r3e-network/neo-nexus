# NeoNexus Gap Register — archive, second volume

The round-by-round closure entries from the seventy-seventh through one
hundred and twenty-third rounds, moved here verbatim from
[`NEONEXUS_GAP_REGISTER.md`](NEONEXUS_GAP_REGISTER.md) so that file stays inside
the maintenance-file line limit the source-quality gate enforces. Nothing in
this archive is open work: the live register keeps the status table, the
entries that are still open, and the closures from the hundred and twenty-fourth
round onwards. The earlier closures from the thirty-second through seventy-sixth
rounds are in
[`NEONEXUS_GAP_REGISTER_ARCHIVE.md`](NEONEXUS_GAP_REGISTER_ARCHIVE.md).

### Closed in the hundred and twenty-third round

* **A restore could give one port to two nodes.** `restore_workspace_backup`
  upserted archive nodes without comparing their ports against the nodes the
  archive does not name, although the node editor and `update_node_network`
  both require ports to be unique across the workspace and the confirmation
  page promises an unnamed node keeps its own configuration. The restore
  transaction now claims the non-zero ports of untouched nodes, then the ports
  of restored nodes, and refuses with both node names and the port on a
  collision. Ports of nodes the archive replaces are excluded so a restore may
  swap ports between two of its own nodes; zero RPC ports are skipped.
* **One test pins it**: import an archive whose node uses RPC port 20332 into a
  workspace whose existing node still holds 20332, and require the refusal to
  name both nodes and the port while leaving the target with only its original
  node. Reverted, the import succeeds and leaves two nodes on that port.
### Closed in the hundred and twenty-second round

* **An archive of nodes with RPC disabled failed its own validator.**
  Port `0` is the sentinel a node stores when RPC is disabled, and the node
  editor and `update_node_network` already skip it when checking collisions.
  `backup_node_ports` put every RPC port into the archive uniqueness map, so
  two RPC-disabled nodes in one export collided on `duplicate backup node port
  0` and the workspace could not validate or restore its own archive.
  `backup_node_ports` now drops zero ports; zero P2P or WebSocket ports are
  still refused earlier by `validate_node_config`.
* **One test pins it**: export a workspace holding two nodes with RPC disabled
  and distinct P2P ports, validate the snapshot (expecting two nodes counted)
  and import it into a fresh repository (expecting both restored). Reverted,
  validation fails with `duplicate backup node port 0`.

### Closed in the hundred and twenty-first round

* **A shutdown that could not read a node row reported success.**
  `shutdown_owned` stops each process only this workbench owns and then reads
  the node row to settle it to `Stopped` only when the row still names that
  generation. The read was an `else if let Ok(node)`, so a failed read left
  the failure list empty and shutdown returned clean while the row could keep
  saying the node runs. It is now a `match` whose `Err` arm records
  `could not read the node to settle its stopped process` against the node id.
* **One test pins it**: drop the `nodes` table after an owned process is
  started and running, call `shutdown_owned`, and require an error naming the
  node and that phrase while the process is no longer managed. Reverted, the
  call returns `Ok` and the test fails at `expect_err`.

### Closed in the hundred and twentieth round

* **A skill step the dispatcher would refuse passed validation.** Schema
  validation only checked the JSON-schema keywords the catalogue publishes, so
  a step could pass it and still fail at execution: `get_workspace_events` with
  an unknown event kind label, `query_node_rpc` with a method outside the
  read-only allowlist, and `plan_runtime_change` with neither or both of
  `package_id` and `rollback`. `propose_skill`, `list_skills`, the instance
  panel and the enable gate now apply those dispatcher constraints too.
* **One test pins it**: four refused proposals followed by a valid one, plus a
  stored row with a refused step that must list as not runnable and refuse to
  be enabled. Reverted, the unknown-kind proposal is stored and the test fails.

### Closed in the hundred and nineteenth round

* **A stored skill that breaks the shape rules read as runnable and could be
  enabled.** `validate_steps` only checked steps against the tool catalogue;
  the shape rules (at least one step, at most eight, bounded notes) were only
  checked on write. A row written by an older build or injected into the
  database with no steps or nine steps was returned by `list_skills` with
  `runnable: true`, rendered without a warning and accepted by the review
  endpoint. `blocked_reason` now runs the shape check before the step check,
  and the enable gate uses the same verdict.
* **One test pins it**: rows with zero and nine steps inserted directly into
  `hermes_skills`, checked through `list_skills` and the enable endpoint.
  Reverted, the empty procedure reads as runnable and the test fails.

### Closed in the hundred and eighteenth round

* **A full journal window reset an agent action budget.** The hourly breaker
  for lifecycle tools and skill proposals and outcomes read the newest 500
  rows of the node journal of any kind and filtered in Rust; the event filter
  clamps any limit to 500. Heavy logging, including the `AgentActionRefused`
  entries written by refusals themselves, evicted the counted actions, the
  breaker read zero and the next action was allowed. Each counted kind is now
  read through a kind-filtered query, so unrelated entries cannot push it out.
* **One test pins it**: five restarts followed by 520 unrelated console
  command entries, then a restart tool call must still answer with the
  tripped breaker. Reverted, the restart is allowed and the test fails.

### Closed in the hundred and seventeenth round

* **A cached snapshot path that was not a regular file read as a missing
  file.** The inventory row, the apply confirmation and the unapplicable
  reason all asked `Path::is_file()`, so a cached path holding a directory —
  or one whose metadata could not be read — produced "The cached file is no
  longer on disk". The row also told the operator to cache the snapshot again
  while offering no Cache control once a cache path was recorded. The path is
  now classified as missing, not a regular file or unreadable; the row and
  the confirmation say which one was found, and a missing cached file gets
  its Download and Cache controls back.
* **One test pins it**: a cached archive replaced by a directory at the same
  path, on both the inventory and the apply confirmation page, plus unit tests
  for an unreadable stat and a directory. Reverted, the page says "no longer
  on disk", offers no Cache control, and the test fails.

### Closed in the hundred and sixteenth round

* **The live chain probe rendered an unreadable signing key as an absent one.**
  `maybe_probe_live_chain` folded the signer binding read, the private lab
  validator key read and `registry.key_info` into `Option<String>`, so a
  missing backend or malformed lab profile produced the "No node key" badge
  and the summary "this node has no key to compare". The probe now carries
  why the key is unknown: governance standing warns that the key could not be
  read, the designation badge reads "Key not read", and the summary says the
  comparison was skipped. A local signer's configured key still resolves.
* **One test pins it**: a running validator node bound to a backend this
  registry does not contain, probed against a stub JSON-RPC server. Reverted,
  the page answers "No node key" and the test fails.

### Closed in the hundred and fifteenth round

* **The security tab rendered an unreadable lab profile as an ordinary node.**
  `render_tab_security` matched the stored record with `if let Ok(Some(..))`:
  a lab membership whose JSON no longer parses fell through to the public
  posture, which reads as "No duty assigned", "no NEP-6 wallet bound" and
  offers signer and wallet binding controls — the opposite of a lab member,
  where external wallets and signer bindings are disabled. The failure now
  renders the tab's "could not be read" panel naming the private lab profile.
* **One test pins it**: a validator lab member whose stored profile is
  rewritten to invalid JSON. Reverted, the page still answers 200 with the
  ordinary posture and the test fails.

### Closed in the hundred and fourteenth round

* **The observation pass's batch size and probe timeout were not editable.**
  `ObservationPolicy` took `max_nodes_per_tick` and `probe_timeout` from
  hard-coded defaults, so an operator with an unreachable fleet could not
  shorten the worst pass. Both now live in an `ObservationBudget` stored as
  workspace settings (`observation.max_nodes_per_tick` 1 to 32, default 4;
  `observation.probe_timeout_seconds` 1 to 30, default 3), edited in the RPC
  health monitor panel of the Settings page, saved and journaled beside the
  monitor policy, carried in workspace backups, exposed to the hermes
  chain-progress tool, and read by the observation loop on every pass. A
  failed read skips the pass with the journaled unreadable policy instead of
  sampling with defaults; a blank form field keeps the stored value.
* **Two tests pin it**: the repository round trip with clamping, and the
  Settings page form saving, keeping blanks, and refusing a non-numeric batch
  size in its own panel. Reverted, both fail to compile without the new model
  and repository methods.

### Closed in the hundred and thirteenth round

* **A plugin install whose rollback failed hid where the old package went.**
  `replace_plugin_directory` moved the existing package aside and published
  the new one, and restored the old one with `let _ = fs::rename(..)`: when
  the publish failed and the restore failed too, the error named only the
  publish, leaving the target directory gone with nothing saying the previous
  package was still on disk under the backup name. The failure now carries
  whether the restore succeeded, or that it failed and the backup path where
  the previous package still sits.
* **One test pins it**: a publish failure handed a restore error, a restore
  that succeeded, and no previous package. Reverted, the test no longer
  compiles because the helper is gone.

### Closed in the hundred and twelfth round

* **Two confirmation pages rendered an unreadable directory as an absent one.**
  The snapshot apply confirmation folded `std::fs::read_dir` into `.ok()` and
  the plugin removal confirmation used `symlink_metadata(..).is_ok()`: a
  permission refusal or a path that is not a directory read as "it does not
  exist yet, and the apply creates it" on one page and as "the removal will
  be refused rather than reported as done" on the other. Only `NotFound`
  says the directory is absent now; any other failure is shown with its error
  and says the page cannot tell whether the path exists or what it holds.
* **One test pins each page**: a snapshot confirmation whose data directory is
  a file, and a pure presence label handed a permission refusal. Reverted,
  the first fails the assertion and the second no longer compiles because the
  helper is gone.

### Closed in the hundred and tenth round

* **An identity history review treated a failed peer read as no peer at all.**
  `history::Review::gather` closed both the lab-membership read and the fleet
  read with `.ok()?`, and re-read the chosen peer with `.ok()`: an unreadable
  workspace cleared any review already recorded for the conflicting block hash
  and left the conflict looking as if no independent node could be tried. The
  reads now return errors naming the lab membership, the fleet, or the peer
  re-read, and the failure propagates through `review_history` and the
  identity run: nothing is saved from a broken read, the background identity
  loop logs that the check could not be recorded, and a manual run reports it.
* **One test pins it**: an undecodable lab magic and then an undecodable node
  port each fail the peer context with the read named, while a readable
  workspace returns its empty membership and one-node fleet. Reverted, the
  test fails against the old implementation, which had no such helper.

### Closed in the hundred and ninth round

* **A block-cache review saved without its corroboration when a read failed.**
  The corroborating peer is chosen from `lab_members` and the node list, and
  both reads were closed with `.ok()?`: an unreadable lab membership, node
  list, or re-read of the chosen peer turned into an absent corroboration,
  which the saved review and its JSON could not tell apart from "every other
  live node was considered and none could help". The corroboration gather
  now returns an error naming the read, and the review pass propagates it:
  the background loop journals that the pass did not complete and keeps the
  previous record, and a manual run reports the failure.
* **One test pins it**: a lab membership whose stored magic cannot be decoded
  makes the corroboration return an error naming the lab-membership read,
  while a readable table with no other node is still an absent corroboration.
  Reverted, the test fails on the old Option signature.

### Closed in the hundred and eighth round

* **An unreadable lab membership was read as a fleet with no labs.** The
  evaluation fell back to an empty expected-peer map when `lab_members` could
  not be read, which gave a solitary lab node (expected 0) the classifier
  default of peers expected and produced a false no-peer verdict. The read now
  propagates with its name; the round judges nothing and journals that a read
  the fleet verdict depends on failed, and the wording of that entry and the
  recovery no longer names the stored verdicts as the only dependency.
* **One test pins it**: a lab membership whose profile cannot be parsed stops
  the evaluation with the read named and writes no verdict; reverted, the
  evaluation returns Ok and the test fails on it.

### Closed in the hundred and seventh round

* **Two controls reported a failed read as something that is not there.** The
  binary probe flash prefixed every load failure with "node not found",
  including a workspace read, and the wallet import form turned every
  `canonicalize` failure into "wallet file not found". A failed fleet read now
  reads "smoke test failed: ..." and the wallet refusal names a path that could
  not be read with the system reason; a missing node or file still says not
  found.
* **Two tests pin it**: a node whose stored port cannot be decoded makes the
  probe redirect carry "smoke test failed" and not "node not found"; a
  permission error on a wallet path keeps "could not be read" and the system
  sentence while a missing one still says not found. Reverted, the web test
  fails on "node not found".

### Closed in the hundred and sixth round

* **A registered snapshot could not be removed from the workspace.** The
  deferred inventory record now has a control: `/snapshots` links each row to a
  confirmation page that says only the workspace record is removed — the source
  archive, any cached copy and a node's chain data stay — and the POST that
  follows deletes the row and journals `snapshot-removed`. A second removal is
  answered as not found instead of a success.
* **Two tests pin it**: the repository forgets the record without touching the
  source or cached files and reports a repeated delete as false; over HTTP the
  inventory link, the confirmation wording, the removal, the journal entry,
  the surviving files and the repeated-removal refusal are checked. Reverted,
  the web test fails because the inventory offers no way to remove a row.

### Closed in the hundred and fifth round

* **The RPC console and the delete confirmation reported a failed fleet read as
  a missing node.** Both looked the node up through a fleet read whose failure
  they folded into "no such node", so the console flashed that the node was not
  found and the confirmation silently sent the operator back to the fleet. Both
  now name the failed fleet read and leave the node untouched.
* **Two tests pin it**: a node whose stored port cannot be decoded makes the
  console redirect carry the failed fleet read and not "was not found", and the
  delete confirmation redirect carries the same reason; both succeed again once
  the port is restored. Reverted, each fails on the old answer.

### Closed in the hundred and fourth round

* **A delete refused because the fleet could not be read said the node was not
  found.** The handler looked the node up through a fleet read whose failure
  it folded into a missing node, so the flash told the operator the node was
  gone when it was there and nothing had been deleted. The failed read is now
  named and the node is left untouched.
* **One test pins it**: a node whose stored port cannot be decoded makes the
  delete redirect carry the failed fleet read, not "was not found", and the
  node remains in the workspace; reverted, it fails on the old sentence.

### Closed in the hundred and third round

* **The journal filter silently offered no kinds or no nodes when it could not
  read them.** The kind list is built from the events that have occurred and
  the node list from the fleet; each fell back to an empty list on a failed
  read, so the filter rendered with only "All kinds" or "All nodes" while the
  journal kept showing entries — the one thing the kind list comment says must
  not happen, because an operator who picks a kind and gets nothing cannot
  tell a quiet workspace from a broken filter. Both reads are now answered or
  the page reports that the journal could not be loaded.
* **Two tests pin it**: an event whose stored severity cannot be decoded makes
  the kind filter refuse the page, and a node whose stored port cannot be
  decoded makes the node filter do the same; both fail on the old fallback.

### Closed in the hundred and second round

* **The instance page hid a console history it could not read.** The config
  tab's console history fell back to an empty list when its read failed, so the
  panel naming who ran the last commands — the operator or the agent — simply
  vanished and looked like no command had ever run. It now says the history
  could not be read.
* **The instance page described a node with every plugin off when the plugin
  state could not be read.** The plugin state fell back to an empty list, and
  the generated config preview, the drift check and the inline plugin toggles
  all read it — so a failed read stated a node with no plugins enabled. The
  page now fails like it already did for the duty, the signer lease and the
  guest agent.
* **One test pins both**: a console command whose stored severity cannot be
  decoded makes the config tab say the history could not be read, and a plugin
  row this build cannot decode makes the instance page redirect with the failed
  read named instead of rendering. Reverted one at a time, each assertion fails.

### Closed in the hundred and first round

* **The edit form rendered stored settings it could not read as none, and then
  saved them back.** The duty, plugin state, signer lease and guest agent the
  editor showed each fell back to an empty value when its read failed: a failed
  plugin read unchecked every plugin, a failed signer read left both boxes
  blank, a failed duty read chose the default preset, and a failed guest agent
  read unticked the box. The form is the whole submitted state — a plugin it
  did not render comes back unticked and a blank signer pair is read as a
  release — so saving it, even after changing only the name, wrote those
  defaults over the stored settings. The edit form and the clone form now read
  each of them with a named cause and refuse to render when one fails.
* **The duty gate no longer re-gates on a duty it failed to read.** `duty_refusal`
  read the current duty with `ok().flatten()`, so a failed read became "no
  duty" and the gate either refused with the wrong reason or compared against
  nothing. A failed read is now named and blocks the save.
* **One test pins it**: with the duty, a plugin, the signer binding and the
  guest agent each corrupted in turn, the edit page refuses to show the form
  and says which read failed, the clone page refuses for a corrupt plugin list,
  and the form returns once the rows are restored. Reverted, it fails.

### Closed in the hundredth round

* **The editor judged drafts against an empty fleet when the fleet could not
  be read.** `EditorContext::load` and `load_nodes` fell back to an empty
  list, so a name already in use, a port already taken and an instance that
  exists all passed unchecked on save, and the edit page treated a read
  failure as a node that does not exist and redirected to the list, dropping
  the form. The context now returns a result, and every caller answers a
  failure with a page that names it.
* **The key page could claim there were no other credentials.** After
  creating an API key it re-read the inventory and fell back to an empty
  list, showing an empty table beside the one secret. Refusing the page would
  have lost a secret that is shown only once, so the page renders and says
  the inventory could not be read.
* **One test pins it**: a node whose stored port cannot be decoded makes the
  edit page say the fleet could not be read and render no form, and the form
  comes back once the port is restored. Reverted, it fails.

### Closed in the ninety-ninth round

* **The agent was blind to the workspace's own journal.** Every entry a
  monitor writes about a workspace-wide read carries no node, and the
  agent's journal tool is node-scoped, so none of them ever reached it — not
  the failure, not the recovery the ninety-sixth round added, not a policy
  change. It could ask whether a read works right now, and nothing about what
  had happened.
* **A filter option rather than a post-filter.** `RuntimeEventFilter` gained
  `workspace_level_only`, which adds one condition to the shared event SQL, so
  the query returns the newest workspace-level entries. Fetching the newest
  rows and dropping the node ones would have answered "no history" on any
  busy workspace.
* **`get_workspace_events` reads them, with an optional `kind`.** An unknown
  label is refused rather than answered as an empty history, since an agent
  reads an empty answer as "nothing happened". Messages go through the same
  redaction and instance confinement as the node journal.
* **One test pins it**: the tool is offered, returns the workspace entry,
  never returns a node's own entry, honours the kind filter, and refuses an
  unknown kind. Reverted, it fails on the offered catalogue.

### Closed in the ninety-eighth round

* **The automatic upgrade probe stopped without saying so.** Its pass hangs
  off one read of the upgrade policy: no schedule is evaluated and no upgrade
  runs, while the Settings page keeps showing the schedule the workspace
  holds. A failed read wrote a log line once a second for as long as the read
  stayed broken, and nothing in the journal — so an operator could not tell a
  schedule that was not due from one that was not being evaluated.
* **One entry per outage, and one when it ends.** The probe now remembers
  whether the last pass could read the policy, writes one
  `runtime-upgrade-policy-unreadable` entry naming what did not run, and one
  information entry of the same kind when the read works again. The log line
  that repeated every second is gone with it. `get_monitoring_health` answers
  this read as well.
* **One test pins it**: a workspace whose policy cannot be decoded leaves
  exactly one failure entry across two passes, no upgrade run entry, one
  recovery entry, and a second failure entry after the read breaks again.
  Reverted, it fails with `left: 0, right: 1`.

### Closed in the ninety-seventh round

* **The identity monitor stopped without saying so.** Its scheduling pass
  hangs off one read of the watched nodes, and a failed read returned after a
  log line: no node was scheduled, none was pruned, and the retained
  membership results kept answering the agent's identity questions as if they
  were current. Nothing in the journal distinguished that from a fleet with
  nothing to check.
* **One entry per outage, and one when it ends.** The pass now writes one
  `identity-targets-unreadable` entry naming what did not run, and one
  information entry of the same kind when the read works again.
  `get_monitoring_health` answers this read as well, which the existing web
  test enforces: it walks every kind whose label ends in `-unreadable` and
  fails if the tool does not answer it.
* **One test pins it**: a workspace whose watch table cannot be read leaves
  exactly one failure entry across two scheduling passes, no second entry for
  the same outage, one recovery entry, and a second failure entry after the
  read breaks again. Reverted, it fails with `left: 0, right: 1`.

### Closed in the ninety-sixth round

* **An outage that ended read exactly like one still running.** Seven reads
  have a dedicated journal entry saying they failed, and none of them wrote
  anything when the read worked again; the NeoFS and historical recheck
  monitors cleared their flag without even a log line. An operator, an
  exported bundle or an agent reading the journal saw the start of a failure
  and no end, so a monitor that recovered days ago was indistinguishable from
  one still broken.
* **Each recovery is journalled once, at information severity.** The seven
  sites now write one entry per recovery, of the same kind, naming what
  resumes: validator verdicts, chain comparison, fleet evaluation, NeoFS
  monitoring, the recheck, observation or the restart policy. Information
  severity on purpose: a recovery is not an alert, it does not page, and it
  does not resolve an alert the failure raised.
* **The agent is not handed a recovery as the last failure.**
  `get_monitoring_health` took the newest entry of a kind, which after this
  change is often the recovery. It now reads the newest warning of that kind,
  and the web test pins it: a journalled failure followed by a journalled
  recovery still answers with the failure.
* **Six tests pin it**: each monitor test asserts one recovery entry per
  outage, and all six fail with `left: 0, right: 1` against the previous
  behaviour.

### Closed in the ninety-fifth round

* **The documentation could no longer grow.** Three maintenance files sat
  within a few lines of the 1000-line limit the source-quality gate enforces:
  `docs/AGENT_API.md` at 996, `CHANGELOG.md` at 983 and this register at 977.
  The next round that documented itself would have failed the build on the
  gate rather than on the code.
* **Split, not trimmed.** The headless CLI and JSON automation reference
  moved verbatim to `docs/AGENT_CLI.md`, headings promoted one level and a
  pointer left behind; the oldest unreleased fixes moved to
  `docs/CHANGELOG-archive.md`, whose 4.0.0 and earlier entries moved to
  `docs/CHANGELOG-archive-legacy.md`; and the forty-seventh through
  forty-ninth closure entries moved to the register archive. Nothing was
  rewritten or dropped, and both registers say what now lives where.
* **The backup documentation gate follows the move.** `DOCUMENTED_IN` reads
  `docs/AGENT_CLI.md` as well, so a claim about the export in the new file is
  measured against the bytes the exporter writes exactly as before, and
  `docs/AGENT_API.md` keeps the measured description beside its pointer.

### Closed in the ninety-fourth round

* **The agent could not see that the monitoring it reads had stopped.** Every
  entry saying a read failed is written without a node, and
  `get_runtime_events` filters by this node, so none of them ever reached the
  model: it read the last verdicts as current and reported a healthy node
  while nothing was judging it.
* **`get_monitoring_health` answers one row per read the monitors hang off** —
  whether that read works right now, and the newest entry saying it failed. It
  is offered to a credential confined to one instance because it names no
  node, and it performs the read rather than inferring from the journal,
  because an entry records a moment: a monitor that has been failing for a
  week holds one entry from the start of it.
* **A test pins it**: a journalled failure with no node does not appear in
  this node's journal, the tool is offered and carries it, and every kind
  whose label says a read failed has to be answered — so a new one cannot
  land in the journal and stay invisible. Reverted, it fails on a catalogue
  without the tool.

### Closed in the ninety-third round

* **The validator view stopped in silence when the recorded duties could not
  be read.** `consensus_health` reads the duty table and the stored verdicts
  together and returned without a word when either failed. A duty table this
  build cannot decode therefore wrote no consensus health entry, scheduled no
  witness check and offered no node to the advisor, while the journal kept
  showing the last validator verdicts — and nothing distinguished that from a
  fleet whose validators had nothing to report.
* **It now says so once per outage**, naming what did not run, and resumes
  quietly once the table can be read again. The verdict read stays quiet on
  purpose: the evaluation that runs moments earlier in the same pass already
  journals that the fleet was not judged, and a second entry for one failure
  would say the outage is two.
* **A test pins it**: a duty row this build cannot decode writes one entry
  across two due rounds, no validator verdict, and a second entry after a
  recovery. Reverted, it fails on a journal with no such entry.

### Closed in the ninety-second round

* **Chain comparison stopped in silence when the private lab membership
  could not be read.** The scheduling pass and the per-wake pass that starts
  a comparison both hang off one read of `lab_members`, and a failed read
  returned without a word: no pair was scheduled, no unfinished pair was
  retried, and nothing in the journal distinguished that from a fleet with
  nothing to compare. The audit progress and chain dispute answers kept coming
  from records nothing was refreshing, and the compare page still promised
  that monitoring retries missing evidence automatically.
* **It now says so once per outage**, naming what did not run, and resumes
  quietly once the table can be read again. The block cache review already
  journalled its own unreadable lab table; the comparison scheduler did not.
* **A test pins it**: a membership row whose magic this build cannot hold
  leaves one entry across two per-wake passes and a scheduling pass, and a
  second after a recovery. Reverted, it fails on a journal with no such entry.

### Closed in the ninety-first round

* **Two monitors stopped in silence when their target list could not be
  read.** The NeoFS monitor and the historical recheck monitor each hang
  their whole round off one read — the registered services, the job list —
  and a failed read returned without a word. The panel kept showing the last
  NeoFS readings and the recheck page kept showing the last progress, so a
  service that had stopped being sampled looked like one with nothing to
  report, and a job that had stopped advancing looked like one that was
  waiting.
* **Each now says so once per failure**, naming what did not run, and resumes
  quietly once the list can be read again. The sibling that follows the block
  cache already logged its own unreadable source list; these two were the
  ones that did not.
* **Two tests pin it**: a service list this build cannot turn into an
  endpoint and a job row whose target height it cannot hold each write one
  entry over two rounds, and a second after a recovery. Reverted, both fail
  on a journal with no such entry.

### Found in the thirty-fourth round, now fully closed

Four read-only audits of the capability surfaces. Ranked by operator harm;
none of it has been run, so every claim is from source reading. Twelve of the
fourteen are closed above and two were refuted when the source was read again;
the last open item, the inert neo-go toggle, was closed in the thirty-ninth
round.

**Read this section as a record of the audit as it was written, not as a list
of open work.** The entries below are kept verbatim, in the present tense they
were written in. Many have been closed since. The ones listed here were re-read
against the source in the forty-sixth round and no longer hold; anything else
in this section has to be re-verified against the source before it is acted on.

Re-verified in the forty-sixth round, no longer true:

* **G1** — the four hardcoded alarms and their tiles are gone. The Alerts page
  renders provider, pending, delivered, failed and skipped counts
  (`src/web/pages/alerts.rs:144-159`) and carries a note saying what replaced
  the alarm table (`:160-166`).
* **G2** — the node Monitoring tab reads this node's real process sample and
  the measured head latency, and prints "not measured" when there is none
  (`src/web/pages/nodes/detail_tabs/monitoring.rs:42-59`).
* **G3** — the Health page chart is drawn from `state.metrics().history()`
  (`src/web/pages/monitor.rs:193`) rather than from a literal path.
* **G4** — one long-lived `MetricsStore` per server state
  (`src/web/state.rs:67`, `:127`, `:226`); the page reads `state.metrics()`
  (`src/web/pages/metrics_page.rs:50`) instead of building a throwaway
  collector.
* **G14** — routing reads the event kind and the node: `AlertRoutingPolicy`
  carries `kinds` and `node_ids` (`src/alerts/policy.rs:18-29`) and
  `should_route_alert` applies both (`src/alerts/routing.rs:24-41`). The
  preview is reachable from the browser (`src/web/control/settings.rs:546`).
* **G15** — the documented series are emitted, with more beside them:
  `neonexus_node_running`, `neonexus_node_health`,
  `neonexus_node_block_height`, `neonexus_node_header_height`,
  `neonexus_node_peers_connected`, `neonexus_node_rpc_latency_seconds`,
  `neonexus_node_head_lag_blocks`,
  `neonexus_node_seconds_since_height_changed`,
  `neonexus_node_seconds_since_head_block` and
  `neonexus_node_sampled_at_unix`
  (`src/metrics/prometheus/families/chain.rs:79-215`).
* **G26** — the console can export and import: `POST /backup` and
  `POST /backup/import` are both registered (`src/web/router.rs:298-302`).
* **G29** — federation servers can be created, edited and deleted from the
  console: `/federation/new`, `/federation/{id}`, `/federation/{id}/edit` and
  `/federation/{id}/delete` are registered (`src/web/router.rs:200-207`) and
  reach the repository (`src/web/pages/federation.rs:562`, `:582`, `:736`).
* **G30** — the console produces the artefacts an incident needs:
  `POST /operations/support-bundle`, `/operations/readiness-report`,
  `/operations/integrity-check` and `/operations/release-verify`
  (`src/web/router.rs:158-171`), `POST /nodes/{id}/config/reconcile` and
  `POST /config/reconcile-all` (`:174-175`, `:220-221`), drift on the
  configuration page (`src/web/pages/config.rs:92`) and as an agent tool
  (`src/web/api/hermes_tools.rs:1187`), `POST /events/export`
  (`src/web/pages/events.rs:334`) and `POST /wallets/validate`
  (`src/web/router.rs:289`).
* **G36** — every `EventKind` variant now has to have a construction site or
  be listed as reserved, and the test fails in both directions
  (`tests/unit/events/construction/tests.rs:233-284`).

---

## Root causes

**R1 — The AWS costume is rendered as literals, not bound to state.**
The console was authored as a visual pastiche of EC2/CloudWatch/SSM/KMS. Where a real AWS console would bind a value, NeoNexus interpolates a string constant. This single decision generates ~20 of the register's entries, including all four Critical fabrications. The tell is structural: `fn active_alarms_table() -> String` (src/web/pages/alerts.rs:122) **takes no arguments**; `render_tab_monitoring` (src/web/pages/nodes/detail_tabs.rs:407) receives `&WebState` and `&[RpcHealthRecord]` and uses them only for `block_count`; `layout_with_density` (src/web/html/page.rs:59-65) has no fleet parameter yet renders a green `Health 2/2` pill on every page. It also generates the terminology sprawl: one signer binding wears five AWS service names, and the vocabulary borrowed (IAM/KMS/Instance Profile) teaches a wrong model because in AWS those are genuinely distinct services.

**R2 — There is no observation layer. The product has one chain read and no derived state.**
`src/rpc_health/probe/methods.rs:28-37` issues exactly two calls (`getversion`/`getblockcount`, or `web3_clientVersion`/`eth_blockNumber`), and `src/rpc_health/probe.rs:59-64` derives status from `ok_count`: how many of the two answered. Nothing anywhere compares successive heights, compares a height to a reference, times a request, counts peers on the health path, or evaluates a threshold. `RpcHealthRecord` (src/rpc_health/model/record.rs:4-13) has no latency and no peer field; there is no metrics history table at all (`grep -rn "metric" src/repository/` is empty). Consequently every alarm surface has nothing to bind to, alert routing can only express a severity floor, Prometheus has no chain dimension, and `syncing_nodes` had to be faked from a process state. R1 fills the resulting vacuum with green literals — R1 and R2 compound.

**R3 — Capabilities are implemented in core and wired to exactly one surface, with no parity gate.**
`src/chain_state/`, `WorkspaceSupportBundleExporter`, `WorkspaceBackupImporter`, `ConfigDriftDetector`/`ConfigReconciler`, `WorkspaceIntegrityChecker`, `preview_alert_route`, `FastSyncSnapshotCatalog`, `PrivateNetworkPlanner`/`DeploymentExporter`, `create_remote_server`, `NodeRole::designation()` — each is complete, tested, and reachable from at most one of {CLI, tests}. Nothing fails the build when a registered route has no nav entry, a form action names no route, an `EventKind` has no construction site (51 of 93), or two same-named adapter hierarchies coexist with the substantive one unused. The same absence lets derived state be recomputed per call site — chain identity in three modules, "expected schema" in two, the role fallback in four — so they drift.

---

## Theme 1 — Fabricated state (fix first; it actively ends investigations)

**G1. The Alerts page ships four hardcoded alarms permanently reading `● OK`, including block-height stall and peer-count-low.** *(merged: 4 findings)*
`src/web/pages/alerts.rs:122 fn active_alarms_table() -> String` takes no argument and returns a literal `vec![]`; every state cell is `html::raw_cell(r#"<span class="badge running">● OK</span>"#)` at :128, :139, :150, :161. Rows: :137 `NeoNode-BlockHeight-Stall` / :140 `ChainHeadDelta >= 5 blocks (30s) without progress`; :148 `NeoNode-PeerCount-Low` / :151 `ConnectedPeers < 3 for 2 consecutive evaluations`; :159 `NeoNode-SignerLease-Expiring` / :162 `SignerLeaseTTL < 300s threshold remaining`. Tiles are literals too (:80 `"0 In alarm"`, :81 `"4 OK"`), mirrored on the landing page (src/web/pages/home.rs:151-152). `ChainHeadDelta`, `ConnectedPeers`, `SignerLeaseTTL` appear nowhere else in src/. No alarm evaluator exists anywhere in the codebase. Note the raw quantities for three of the four *do* exist elsewhere (host CPU at monitor.rs:99, block height at probe/methods.rs:30, peer count at log_parsers/helpers.rs:76) — the page is disconnected from telemetry it already has. **Delete the table and the tiles; rename the destination to what is real (routing policy + `list_alert_deliveries` journal).**

**G2. Node detail "Monitoring" tab prints invented CPU, memory, latency, watchdog and four more green alarms.** *(merged: 4 findings)*
src/web/pages/nodes/detail_tabs.rs:417-431 — `"1.2% (Active)"`, `"64.5 MB"`, `"3.2 ms"`, selected only by `node.status.is_running()`, rendered under :483 `CloudWatch Instance Telemetry` / :484 "Near real-time instance metrics…" with provenance labels `Process private bytes` (:500) and `Loopback probe latency` (:510). The sparkline at :473 is a fixed literal path. :520 `Watchdog Armed (5 retries/60m)` contradicts the real, operator-editable policy (src/watchdog/policy.rs:3-5 — 3 attempts, 2s base, 30s cap, plus an `enabled` flag the badge ignores). :525/:529/:533/:537 are four unconditional `● OK` cards, including `● OK (Lease Valid)` on a function that receives no signer argument — so it reads green on a Consensus node the same page flags `requires Signer Lease` at :242. Real per-process CPU/RSS exist and are rendered honestly one page away (src/web/pages/monitor.rs:202-204 via `MetricsSnapshot::node_process`, src/metrics/types/snapshot/summary.rs:7). **RPC latency has no real counterpart anywhere in src/ — it must read "not measured", not be wired.**

**G3. The Health page draws a fake 60-minute chart and an unconditional `● Healthy` watchdog verdict, above inert controls.** *(merged: 3 findings)*
src/web/pages/monitor.rs:285 `<path d="M0,105 Q120,95 240,100 T450,70 T650,90 L800,{cpu_y} …"` — only the terminal point is live (:252-253), under axis labels :290 `-60m … Now` and caption :264 `1h Window · 1m Period`. No host metric is ever persisted: every consumer builds a throwaway `MetricsCollector::new(Duration::ZERO)` (metrics_page.rs:49, home.rs:107, workspace.rs:103, support_bundle/context.rs:79) and the interval-aware `refresh_if_due` (collector.rs:35) has zero callers. The 1h/3h/…/1w and Period pills (:84-95) are bare `<span>`s with a hover restyle (styles.rs:870) and no handler; `MonitorQuery` (:19-26) has no time field. :133 `● Healthy` is a constant that never reads `WatchdogStatus` (src/watchdog/model.rs:17-21), so it stays green while `WatchdogExhausted` (src/supervision/restarts.rs:152) sits in the journal. **Note: this page's CPU/memory *numbers* are real** — only the history, the selectors and the watchdog tile are fabricated.

**G4. All CPU percentages are deterministically stale, so the High-CPU filter never matches on a saturated host.**
Three `refresh_all()` calls back to back (collector.rs:20, :21, :30) with no interval; sysinfo 0.38.4 refuses to recompute CPU inside `MINIMUM_CPU_UPDATE_INTERVAL` (200ms), so the value freezes at the first sample — since-boot average on Linux, ~0 on macOS. Per-process CPU divides a near-zero delta by a stale global jiffy total and is then snapped to `0.0` by `clean_usage_percent`. Consequences: `src/metrics/filter.rs:81 row.cpu_usage_percent() >= 50.0` returns empty always, the CPU sort is inert, and `neonexus_system_cpu_usage_percent` cannot track load. **Hold one long-lived collector in shared state, refresh on the supervision tick, serve the last snapshot.**

**G5. The Configuration page reports "● In Sync" from `Path::is_file()` while advertising drift verification.**
src/web/pages/config.rs:142-146 and the "0 Drifted" tile at :113 derive from `row.managed_path.is_file()`; the header at :74 claims "configuration drift verification". The real SHA-256 + semantic comparator (`ConfigDriftDetector::check`, src/config/drift.rs:96-151) is reachable only from `--check-config-drift`. Mitigation: Start/Restart rewrite the managed config (src/node_lifecycle.rs:170), so the badge is wrong for edited-but-not-restarted nodes and for running nodes edited post-launch. Same page asserts encryption that does not exist: :97 "SecureString encrypted via AWS KMS default key" and :112 `("KMS Encryption", "AWS-KMS (active)")` — no AWS SDK in Cargo.toml, `grep -rni "encrypt" src/config/` empty. Files *are* 0600 (src/config/export/atomic.rs:114, :125), so the false negative is about disk encryption and backup exclusion, not permissions — and the generated configs embed **plaintext wallet unlock passwords** (src/config/generator/neo_cli.rs:116, neo_go/services.rs:57).

**G6. Status-check arithmetic is incoherent and absence counts as a pass.** *(merged: 3 findings)*
src/web/pages/nodes/detail_tabs.rs:273 grants `🟢 2/2 System & Instance Checks Passed` when `node.rpc_port == 0 || latest_rpc.is_none_or(|r| r.status == Healthy)` — a node that has never been probed is indistinguishable from a passing one, and the tile below it says `Pending` (:323). The same tab defines four checks (:334, :341, :348, :355) then reports `🔴 2/4 Checks Failed (Signer Missing)` for one failure (:270). The fleet list maps `is_running()` straight to `● 2/2 passed` (list.rs:283, home.rs:42) regardless of probe state. The global header pill is a static literal (src/web/html/page.rs:121-123). **One `checks()` function, one denominator, an explicit Unknown outcome.**

**G7. Security-group, storage, tag, instance-type and placement chrome assert facts about infrastructure that does not exist.** *(merged: 6 findings)*
- Firewall: `Inbound Security Group Rules (Firewall Ruleset)` (detail_tabs.rs:629) with `Rule Status: Open`. The CIDRs are not arbitrary — they mirror NeoNexus's own generated binds (neo_go/build.rs:20-21,42,56; neo_rs.rs:52,64; neo_cli/sidecar.rs:117) — but they are rendered as literals (:583, :592, :601) and go stale the moment operator `args` diverge (args pass through verbatim, launch/planner.rs:24 → spawn.rs:30; a `--config` arg suppresses the managed config entirely). neox-reth gets no generated bind at all. The same tab contradicts itself: `endpoints_card` shows P2P as `127.0.0.1:{port}` (detail.rs:547) under a row saying `0.0.0.0/0`. No firewall capability exists (`grep -rni "iptables|pfctl|ufw|nftables" src/` → UI captions only).
- Storage: `vol-{first 8 chars of node id}`, `/dev/xvda (Root)`, `/var/lib/neonexus/data`, `3000 IOPS (gp3)`, `Attached` (detail_tabs.rs:666-676). Only the Driver/Engine column is real. The actual directory is `node_workspace_path(...)` and there is no disk-size measurement anywhere in src/. :704 guarantees WAL integrity for a third-party storage engine NeoNexus does not implement.
- Tags: `Environment / Production` hardcoded for every node including testnet (detail_tabs.rs:716), under a "cost allocation and access control" claim (:745), read-only.
- Instance type: `t3.{node_type}-{role_slug}` (detail_tabs.rs:29-33) and preset "⚡ Flavor: 8 vCPU · 32 GB RAM" (presets.rs:27, :122) — nothing allocates CPU/RAM/IO; `NewNode` has no such field.
- Placement: `nexus-az-1a` on five surfaces (home.rs:54 + header :72, list.rs:201/:349, detail_tabs.rs:55, config.rs:159), `vpc-{network}`, `Account: 0123-4567-8901` (home.rs:116), three inconsistent region strings.
- Virtualization: `x86_64 Native Sandbox` / `Hypervisor: NeoNexus Workbench Daemon` (detail_tabs.rs:144-147) over `Command::new(&spec.binary_path)` (spawn.rs:28) — wrong on arm64 and materially changes an operator's threat model for an untrusted client binary.

**G8. The Events journal attributes actions by grepping the message text, and calls itself immutable.** *(merged: 2 findings)*
src/web/pages/events.rs:130-134: `if event.message.contains("Hermes") || event.message.contains("probe")` → `arn:neo:agent::hermes-ai`, else `arn:neo:iam::nexus:operator`, rendered in a column headed `User Identity`. `RuntimeEvent` has no actor field. The page claims :77 "CloudTrail-grade immutable audit journal" over a plain table with no hash chain, no signature, no trigger (src/repository/schema/tables/observability.rs:32), plus a live arbitrary-insert path via backup import (src/repository/events_health/events/restore.rs:4,57). (The signer page's "immutable signing audit logs" at signer/overview/panels.rs:17 refers to a *remote* NeoOS `GET /audit` log this app cannot write or prune — different subject.)

**G9. A node with no duty is displayed as a real duty, four different ways.** *(merged: 2 findings)*
`None` renders as "Observer" on the detail banner and Tags tab (detail_tabs.rs:28, :720), "Node" in the fleet list (list.rs:297) and MCP `role_label` (hermes_mcp.rs:274) — which sits next to `"role": "observer"` in the same object (:273) — `"observer"` in all five IaC generators (iac_spec.rs:44,78,156,212,286), `"standard"` in api.rs:73, and `"rpc-api"` pre-selected on reopening the editor (presets.rs:98-102, node_form.rs:295), which silently assigns the RPC duty on save. Observer is a real, separately selectable duty with real plugin effects (neo_cli/presets.rs:101-114). Two preset cards resolve to no duty at all — `"relay"` and `"custom"` (node_form.rs:150) — so an operator who picks "P2P Gossip Relay" (presets.rs:31) gets a duty-less node displayed as Observer. **One `Option<NodeRole>` renderer; never substitute a variant for None.**

**G10. MCP tool descriptions promise telemetry the handler does not return.**
src/web/api/hermes_mcp.rs:122 advertises "real-time health, block height, peer count, and sync status". The handler (:238-250) emits name/status/client/network/ports/RPC-health/PID/signer/healing. Block height leaks through only when healthy, inside `report.message()` (src/rpc_health/model/report.rs:26-40); peer count and sync status are never returned — although `SyncProgressResponse` (src/web/api.rs:180-185) exists in the same layer. The consumer may hold autonomous restart authority (`autonomous_healing`, hermes_mcp.rs:344).

---

## Theme 2 — No chain observation (the product's stated job)

**G11. "Running but not syncing" is undetectable; health status is method-reachability.** *(merged: 5 findings)*
`src/rpc_health/probe.rs:59-64`. Height is fetched and stored with a timestamp (probe.rs:50-53; observability.rs:52-61) and *displayed* (fleet.rs:83 `healthy · block N`; detail_tabs.rs:291 trend table; :503 "Block Sync Height") but never compared to its predecessor, to a reference head, or to a clock. No `getblockheadercount`, `getbestblockhash`, or `eth_syncing` anywhere. A log-derived `SyncProgress { current_height, target_height, sync_percentage, peers_connected }` does exist (src/supervisor/model/log_parsers.rs:31-36) and reaches `GET /api/nodes/{id}/metrics` (api.rs:180-232) — but neo-rs has no parser (log_parsers.rs:229), **both Neo X parsers gate on strings the clients never emit** (geth: `"Chain imported"` + `block=` vs real `Imported new chain segment blocks=`; reth: `"Block #"` + `"state root"` + `targetheight=`), no HTML page renders it, and its event severity is hardcoded `Info` (process.rs:402). The parsers are covered by a tautological test whose fixtures were written to match the parser (tests/unit/supervision/tests.rs:167-206), which is why CI is blind to it. **Make head-lag a stored field on the health record; derive Degraded/Stalled from it; drive Neo X sync from `eth_syncing` rather than log text.**

**G12. `src/chain_state/` — governance, designation, peer and mempool telemetry — is complete and reachable only from a CLI that takes a hand-typed endpoint.** *(merged: 4 findings)*
`classify_connectivity` (peers.rs:171-177, `0 => Isolated`) and `classify_congestion` (mempool.rs:174-182) are implemented, tested, and drive CLI exit codes (chain.rs:89-93, :115-119) — and nothing else. No src/web/ file imports `chain_state`; there is no peer or mempool `EventKind` and no Prometheus family (`src/metrics/prometheus/families/` is system/processes/workspace/missing only). The CLI signature is `--peer-health <rpc-endpoint> [neo-n3|neo-x]` (chain.rs:102) even though `node_rpc_endpoint(node)` (rpc_health/probe/endpoint.rs:4) and `node_type.family()` both exist. Thresholds are compile-time constants: a 4-node private network reads "Healthy" at 3 peers; 500 tx reads "Elevated" on a chain configured for 5,000-tx blocks (config/format/network.rs:90-93). **Poll on the RPC-health schedule, persist per node, surface on the node page, key CLI commands by node id.**

**G13. Duty→designation is dead code: assigning Oracle/StateValidator/Notary never checks the chain, and designation is never remembered.** *(merged: 2 findings)*
`NodeRole::designation()` (src/roles/role/model.rs:94-103) has zero non-test callers. `designation_status` (chain_state/designation.rs:27) is CLI-only, asks only at current height, and takes an optional public key as argv — omitting it exits 1, identical to "not designated" (chain.rs:23-26 + model.rs:39-41). Nothing persists the answer: no `designation` in src/repository/, no event kind. Meanwhile `apply_role` (roles.rs:200-209) gates only on the local `role_availability` table. The node's key *is* derivable per node id (`node_signer_bindings`, inventory.rs:37-42 → node_signer.rs:209/:225/:270). **So NeoNexus cannot say "your Oracle designation was revoked at 03:14" — the case where a node keeps running and stops doing its job.**

**G14. Alert routing can express exactly one condition: a global severity floor.**
`AlertRoutingPolicy` (src/alerts/policy.rs:11-18) is five global settings keys; `should_route_alert` (routing.rs:8-15) never reads `event.node_id` or `event.kind`. One provider, one URL — "Critical to PagerDuty, Warning to Slack" is unexpressible; so is "page on the validator, warn on observers". Nothing numeric can enter the decision, because nothing numeric is evaluated (R2). Delivery is one event per 1s tick (alerts.rs:32, engine.rs:25). Partial mitigations that exist: a kind+node dedup key for PagerDuty/Opsgenie/Datadog (payloads/common.rs:16) and edge-triggered RPC-health events (health_events.rs:66-71). `preview_alert_route` (src/alerts/preview.rs:49) exists and is CLI-only, so a pasted webhook cannot be test-fired from the browser.

**G15. Documented Prometheus metrics do not exist and the real exposition has no chain dimension.**
docs/AGENT_API.md:266/271/276 document `neonexus_node_running`, `neonexus_node_block_height`, `neonexus_node_rpc_latency_seconds` — zero hits in src/. Actual output is fixed at src/metrics/prometheus.rs:26-29: 4 workspace + 6 system + 4 process gauges + `neonexus_node_missing_process`. Labels are node_id/node_name/pid/status only (labels.rs:4-8). A working `add_chain_labels` exists (neox_geth_adapter.rs:51) and is never called.

**G16. Two same-named metrics-adapter hierarchies; the substantive one (1,853 lines that can scrape a node's own `/metrics`) is never constructed.**
src/metrics/prometheus/*_adapter.rs vs the unit structs in src/supervisor/model/metrics.rs registered at adapters.rs:59-99. The live one only returns a URL string (web/api.rs:218). Neo X metrics URLs are hardcoded to ports nothing listens on — `http://localhost:8546/metrics` (geth's *WebSocket* default, which the repo itself calls out at neox/geth/model.rs:52) and `:9091` — and `_rpc_port` is discarded, so the value is a per-host constant that collides with two nodes. Neither launch path emits `--metrics` and neither config has a metrics key; `generate_config` is never called outside tests. **Wiring the substantive adapters would supply the block height and peer count Theme 2 is missing.**

**G17. `syncing_nodes` counts processes inside a ~600 ms launch window.**
src/web/public_api.rs:46 `count_status(&nodes, NodeStatus::Starting)`; `Starting`→`Running` transitions after `LAUNCH_SETTLE_WINDOW = 600ms` (supervisor/process/lifecycle.rs:25, node_lifecycle.rs:239-256). Rendered under a column literally headed "Syncing" (federation.rs:240, :259). Adjacent fields are honestly `None` (public_api.rs:47-49), which makes this the lone chain-word-on-a-process-counter. Federation's Blocks/Peers columns are consequently always `—` for the NeoNexus↔NeoNexus topology and every probe message ends `0 blocks` (federation/parsing.rs:49-51).

---

## Theme 3 — Configs that produce nodes which cannot work

**G18. Neo N3 nodes are rendered with no seed list and no committee, and readiness reports "ready".** *(merged: 2 findings; empirically reproduced)*
Every launch renders with `profile: None` (src/node_lifecycle.rs:170-175). Fallbacks: `Network::Private => Vec::new()` for seeds (config/format/network.rs:79) and committee (committee.rs:81), magic 1_230_000 (network.rs:13). Reproduced with `--generate-node-config`: neo-go private → `SeedList: []`, `StandbyCommittee: []`, **"ready, 10 pass, 0 critical"**; neo-rs private → `seed_nodes = []`, "ready, 24 pass"; neo-cli private → the entire ProtocolConfiguration is `{"Network": 1230000}`. neo-cli is worst because it *omits* the keys (generator/neo_cli.rs:71-76 writes SeedList/ValidatorsCount/StandbyCommittee only under a profile), so it falls back to compiled-in **public** defaults and dials mainnet seeds while carrying magic 1230000. Validation cannot catch any of it: neo_cli.rs:39 gates the committee checks on `profile.is_some()` and never checks SeedList; neo_go.rs:46 and neo_rs/p2p.rs:56 check `len >= 0`. Contrast the Neo X path, which does fail closed (diagnostics/checks/chain.rs:69-78). **Persist network identity (magic, seeds, committee, validators count) on the node or a network entity and derive the profile from the DB on every render, so Start and the launch pack produce byte-identical configs.**

**G19. Private-network chain identity is never persisted and the authoring path is unreachable.** *(merged: 3 findings)*
`RuntimeConfigProfile` (config/format/types.rs:8-14) is constructed in two places, neither reachable from web or CLI: private_network/exporter/writer/nodes.rs:33 and magic_override.rs:387. `PrivateNetworkPlanner::plan`, `PrivateNetworkPlan::to_new_nodes` and `PrivateNetworkDeploymentExporter::write` have **no callers in src/** — only tests. `PrivateNetworkMaterialized` / `PrivateNetworkLaunchPackExported` (events/kind.rs:49-50) are never emitted. The CLI can only *validate* a pack it cannot produce (`--validate-launch-pack`). The only whole-network record is the on-disk `DeploymentManifest` (private_network/schema/manifest.rs:9-25), never linked to workspace rows. And the nav item named "Private network" (nav.rs:85-90) opens the per-node duty support matrix (pages/roles.rs:49-55).

**G20. Three neo-cli duties are accepted, provisioned, and then never actually performed.** *(merged: 2 findings)*
StateValidator: the duty promises "Sign and publish state roots" (roles/role/model.rs:65), the plugin is enabled, the wallet is opened (`"IsActive": wallet.is_some_and(can_unlock)`, neo_cli.rs:119), the runtime root is verified — and `"AutoVerify": false` is hardcoded in a zero-argument `fn state_service()` (generator/neo_cli/sidecar.rs:192), pinned by a test at tests/unit/config/generator/neo_cli/sidecar/tests.rs:122. neo-go flips the same switch from the wallet (neo_go/services.rs:35,:45). Oracle: `"AutoStart": false` (:178) and `"Nodes": []` (:170) under a comment saying the operator fills it in — there is no field anywhere to fill it in, `GenerationContext` has no peers slot, and src/config/export/node.rs:187-208 rewrites every sidecar on each Start. `stdin(Stdio::null())` (supervisor/process/spawn.rs:32) denies the process the `start oracle` console command that would compensate. The dBFT sidecar in the *same file* varies `AutoStart` by signer (:202,:207), so this is asymmetry, not a platform limit. Readiness reports clean.

**G21. Neo X Consensus is offered and is structurally impossible to launch.**
`role_availability(NeoXGeth|NeoXReth, Consensus) => Supported` (roles/role/availability.rs:127) and `/roles` applies it. Launch then fails every way: no key → node_signer.rs:131-137; LocalWallet → :299-302 "uses NeoX key material and cannot consume a Neo N3 NEP-6 signer profile"; LocalSigner/NeoOsService → :307-313 "only neo-cli consensus is supported". The same dead end exists for neo-rs (:296-298). No `--validator`/`--miner` flag is emitted anywhere. **Derive the duty picker from what the launch path can produce, not from a hand-maintained matrix** — and note `role_availability` is consulted by *nothing* on the launch path despite roles.rs:2-4 claiming it is, so an unsupported duty (e.g. Oracle on neo-rs) is silently accepted and simply never takes effect.

**G22. Chain identity is computed in three places from a constant and never reconciled with operator flags.** *(merged: 2 findings)*
`neox_chain_id(node.network, profile)` is re-derived in the generator (neox/geth.rs:30), the validator (validation/runtimes/neox/geth.rs:15-16) and the readiness readout (diagnostics/checks/chain.rs:38) — all with `profile: None` at launch. `has_chain_argument` (chain.rs:85-91) tests only for a flag's *presence*; no flag-value extraction exists in src/. So after readiness blocks with "Add `--networkid <your chain id>`", one report can simultaneously acknowledge `--networkid 12345` and print "chain id 1230000". Worse, the blocker's stated reason is false for geth — the managed private config already pins a private id and kills discovery (geth.rs:26,:30,:49-50) — while the thing that actually matters (`geth init` against a genesis) is never verified, and `--datadir.chain` clears the gate while selecting nothing. For `Network::Private` the readout also asserts block period and validator count (format/neox.rs:75-87) as a **Pass** for a genesis NeoNexus explicitly refuses to generate.

**G23. Neo X peers, WebSocket, and the EVM surface are unaddressable.** *(merged: 3 findings)*
`static_nodes`/`trusted_nodes` are hardcoded empty (neox/geth.rs:51-52, reth.rs:48); private bootnodes are empty (format/neox.rs:38) with `--disable-discovery` (launch/neox.rs:89). There is no peer/enode field on `NodeConfig` and no form. Wiring is possible only through the free-text "Extra arguments" box, since `push_missing` (neox.rs:106) yields to operator flags and a `--config` arg bypasses the managed render — undiscoverable, not impossible. (And the geth validator raises a **false critical** for any non-empty private BootstrapNodes, validation/runtimes/neox/geth.rs:60-67.) A WS port set on a neox-rs node is validated (types/ports.rs:8), reserved against other nodes (port_planner/planner.rs:73), surfaced as `ws://127.0.0.1:{p}` and badged `Open` in the security-group table (detail_tabs.rs:596-602) — and never opened: no `--ws*` flag exists anywhere in src/. `HTTP_MODULES` is a 4-element const (geth.rs:17) and reth gets no `--http.api`, so the two Neo X clients expose different RPC surfaces for reasons the operator cannot see or change.

**G24. Promoting a neo-cli node to a signing duty always fails closed with an instruction the console cannot carry out.**
src/core/node_signer.rs:419-424 requires the binary's parent directory to equal the node working dir. Managed installs land in `<workspace>/runtimes/<type>/<version>/<platform>` and copy only the executable (runtime/package/installation.rs:44-63); plugins install under `<workspace>/nodes/<id>/Plugins` (plugins/manager.rs:62-66). **No chip the editor offers can ever satisfy the gate**, so Consensus/Oracle/StateValidator on neo-cli requires shell access to hand-place a runtime tree. Readiness does not run this preflight, so it surfaces only at Start.

---

## Theme 4 — Unreachable capability and dead ends

**G25. On a fresh workspace the entire runtime install path is unreachable, so there is no supported way to bring up a first node.**
`upsert_runtime_catalog_profile` (repository/runtime_assets/catalog_profiles.rs:4) has exactly one non-test caller: backup import (backup/workspace_importer/apply/profiles.rs:36). No route, no CLI flag, no schema seed. `/runtimes` renders `String::new()` (pages/runtimes.rs:319-320) and "No runtime catalog profiles are configured" (:407). The chain is circular — the upgrade policy requires a `catalog_profile_id` (runtime/policy/validation.rs:14) obtainable only from a backup of a workspace that could never have created one. **Ship a default Neo catalog profile as a schema seed and add an "Add catalog" form.**

**G26. Workspace backup cannot be exported *or* imported from the console.** *(merged: 3 findings)*
The page's only button posts to `/backup/export`; the only registered route is `POST /backup` (router.rs:169-170) and there is no fallback layer — so the click 404s and neither the archive nor the `BackupExported` event is produced. The page is in no nav section and no page links to it (its own handler passes nav key `"backup"`, which matches nothing). There is no import route at all; `WorkspaceBackupImporter::{validate_path, import_path}` are CLI-only, while the page promises the round trip at backup.rs:65. **Add a route-to-form parity test: every `control_form` action string in src/web/pages/ must resolve to a registered route.**

**G27. Restore quarantines every node with a blank binary path, and the stored original is never shown.** *(merged: 2 findings)*
restore.rs:54-55 writes `""` for binary_path and args, :66-73 stores the real values in `node_runtime_quarantine`. `quarantined_runtime_spec` (:98) is `pub(crate)`, not on `WorkspaceQueries`, and its only caller is the backup exporter — so the operator retypes argv the database is holding. The console *can* fix it (saving the editor clears quarantine, update.rs:53; chips auto-fill the binary, fields.rs:126) but the action is unnamed, the word "quarantine" appears nowhere in src/web/, the preflight message names a CLI flag (preflight/command_path/check.rs:15), and the one clickable remediation is misrouted: checks/binary.rs:20 tags `RuntimeResolution::RuntimeManager` → `/runtimes` (model/check.rs:107) instead of the `/nodes/{id}/edit` its own text names.

**G28. Signer backends exist only as process environment; registering one has no UI and needs a restart.** *(merged: 3 findings)*
`SignerRegistry::from_process_environment()` at startup (web/state.rs:217); the registry has no insert/reload. No route creates a `SignerBackendProfile`; importing a NEP-6 wallet stores metadata only (wallet_ops.rs:79). `binding.rs:182` says "Configure the signer registry before binding this node" with no link and no form. Once a backend exists, binding a node *does* work (POST /nodes/{id}/signer) — but the key id it demands as free text is not shown in the keys table (no key_id column, panels.rs:123), and the detail page shows the truncated *public key* instead; the id appears only in the URL and, for keys with audit history, in `label (key_id)` (overview/audit.rs:47). `sole_key_id` returns `None` for `NeoOsService` (registry/backend.rs:176), so there is no auto-fill for the case the whole /signer surface exists for, and a typo is caught only on first dispatch. There is no key rotation: `/signer/callers/{id}/rotate` exists, key routes are generate/delete/state/policy only — rotation is 8 manual steps across 6 pages with the node down throughout and no designation pre-check.

**G29. Federation servers can be listed and toggled but not created, edited, or deleted.**
Routes are read+toggle (router.rs:124-126). `create_remote_server` / `update_remote_server` / `delete_remote_server` are called only from tests; the sole production insert is backup import. The page tells the operator to write Rust (federation.rs:116). Every neighbouring entity has an in-page create form.

**G30. Nine core capabilities are CLI-only; the console cannot produce the artifacts an incident needs.** *(merged: 7 findings)*
Support bundle (`WorkspaceSupportBundleExporter::write`, sole caller cli/actions/reports.rs:104) — readiness + integrity + metrics + redacted log diagnosis in a checksummed zip, and the operator filing the ticket is the one least likely to have shell access; `EventKind::SupportBundleExported` exists so the console can *display* a bundle it cannot trigger. Readiness report and event-journal exports (`--export-readiness-report`, `--export-event-journal`) — /operations offers only a raw `/api/fleet` link, /events has a filter and no export even though `EventJournalReporter::write` accepts exactly the `RuntimeEventFilter` the page just applied. Workspace integrity check (`--workspace-integrity`) — computed for support bundles (`integrity_status`, support_bundle/model/manifest.rs:21), never shown live. Config drift + reconcile. Alert preview. Wallet validation report (web import calls `profile_from_path` only, so a wallet with WARNs imports with "imported successfully"). Snapshot catalogue browse + `compatible_entries` compatibility filter (implemented, zero callers) while /runtimes has a full catalogue→review→install flow. Release package verification.

**G31. Automatic runtime upgrade runs, but records nothing and ignores the policy checkbox it stores.**
The engine is real and wired (supervision/state.rs:109 → upgrade.rs), stops/downloads/installs/rebinds/restarts within a batch size and maintenance window. But it never calls `upsert_runtime_installation`, so /runtimes keeps listing old versions; every per-node failure is `warn!` only (:161,:178,:203,:236,:246,:254,:262) with the two fleet-level `record_event` calls carrying `node_id: None` — so /events shows "batch completed: 0/3 successful" with no reason anywhere in the browser; and `require_signed_catalog` (saved at policies/runtime_upgrade/save.rs:30, offered at settings.rs:243-248) has no reader in upgrade.rs, whose only consumer is a display string. There is no rollback: `update_node` overwrites `binary_path` with no prior value retained, and `RuntimeUpgradePlan.from_binary_path` (runtime/package/planning.rs:15) is reached only from tests.

**G32. The config text an operator needs to diagnose a crash loop is unreadable in the browser.**
/config renders a path (config.rs:147-151); `ConfigGenerator::render_for_node` is never called from src/web/ (only drift, export and diagnostics). The log-diagnosis remediation button routes back to /config (model/check.rs:104). Validator *findings* do surface on /operations (:137), but never the bytes. **Render the managed config inline, redacted through `redact_sensitive_text` as /logs already does, with a diff against disk.**

**G33. Stopping a crash loop means disabling automatic restart fleet-wide.**
One workspace watchdog policy (settings.rs:40, router.rs:219), read for every node (restarts.rs:29). The node page offers Start/Reboot/Stop/smoke only. Separately, the watchdog's *only* trigger is an unclean process exit (restarts.rs:74-75, :92) — `probe_rpc_health` never touches `self.watchdog` and `watch_external_processes` only marks a vanished PID Stopped. So it cannot act on an hour of Unreachable, and it cannot stop relaunching the node you are trying to edit.

---

## Theme 5 — Data model

**G34. A node cannot express where it runs.** No host/address/server column on `nodes` (inventory.rs:6-20); every endpoint is `http://127.0.0.1:{rpc_port}` (rpc_health/probe/endpoint.rs:4); the only spawn is local `Command::new`. Federation is a parallel, read-only universe of aggregate counters with no join to nodes. **A fleet is by definition multi-host; add `hosts` + `nodes.host_id` (default a seeded `local`) and make federation one transport among several.**

**G35. No history on nodes, and no timestamps.** `nodes` has no `created_at_unix`/`updated_at_unix` unlike every other entity (cf. observability.rs:12-13); `update_node` is a plain UPDATE that never loads the prior binary/version/ports; the upgrader's `from_version`→`to_version` pair appears only in a `tracing` macro (upgrade.rs:232), and `EventKind::RuntimeApplied` has zero emission sites. "What version was this on last Tuesday, what did we roll back from" is unanswerable. Restored nodes have no recorded add time (restore.rs emits no event).

**G36. 51 of 93 `EventKind` variants are never constructed.** Two flavours: operations that genuinely run and silently skip the journal (`--import-backup` and `--reconcile-node-config` mutate the workspace with no audit entry; also support-bundle, readiness, integrity, release verification), and kinds naming features with no caller at all (PrivateNetworkMaterialized, EventsPruned, the whole metrics/exporter family). The operator-facing consequence is narrower than a dead filter vocabulary, because /events has **no kind filter at all** — `EventKind::ALL` is referenced only from tests, and the page offers severity, free text and a row limit (events.rs:107-112), with no node select and no time bound. **Add a compile-time or test-time assertion that every variant has a construction site.**

**G37. Deleting a node drops its health rows and leaves its scoped token listed as Active forever.** delete.rs:19-28 deletes `rpc_health_checks` (≤24 rows, block height only — no latency is stored anywhere) and never touches `api_tokens`, which have no FK to nodes. The surviving credential is inert (UUID ids are never reused; namespace confinement + 404), so this is hygiene, not access — but nothing in the UI marks it orphaned.

**G38. Node name is a join key without a UNIQUE constraint.** No UNIQUE on `nodes.name` (inventory.rs:8); the launch-pack exporter keys by name (private_network/exporter/writer/nodes.rs:16-25) while uniqueness is checked only at plan time. Duplicate names silently write one member's config twice.

**G39. Structured grouping is one axis (role) plus free text.** No environment/tag/owner column; `NodeInventoryFilter` is `{status, query}` with substring matching over id/name/type/network (types/node_inventory.rs:33-45). Type and network are *not* filterable axes — only Status and Role are selects (list.rs:106-131). Alert routing therefore cannot be scoped to anything. Meanwhile the UI hardcodes an Environment tag (G7). Related: `node_roles` is one row per node, but `plugin_states` is genuinely many-to-many and is what drives neo-cli's emitted sidecars — the real single-duty limit is neo-go's exclusive `match role` over its four signing services (generator/neo_go/services.rs:33-39).

**G40. Data directory is expressible only as free-text args, and snapshot apply ignores it.** No data-path field; managed defaults are `<workspace>/nodes/<id>/`. Neo X honours an operator `--datadir` verbatim (launch/neox.rs:49,:109-113) and neo-go/neo-rs/Neo X honour `--config`; **neo-cli has no escape** (config_args.rs:5; `STORAGE_PATH_TEMPLATE` at neo_cli.rs:22,:93). Snapshot fast-sync always writes `<workspace>/nodes/<id>/data/<network>` (control/maintenance.rs:47-49), ignoring a custom datadir.

**G41. The integrity checker's required-table list has already drifted** — `workspace_integrity/schema/tables/core.rs` omits `node_signer_bindings` (whose unique index at migrations.rs:112 is the anti-double-signing constraint), `node_hermes_agents`, `node_runtime_quarantine`, `api_tokens`. Two hand-maintained declarations of one schema. **Derive expected schema from the creation statements.**

---

## Theme 6 — IA and terminology

**G42. Two competing navigations with different labels and coverage.** The sidebar (`nav::SECTIONS`) vs the `Services ▾` menu (html/page.rs:86-107): "Runtimes" vs "AMIs & Runtimes", "Configuration" vs "CloudFormation & Config", "Signer" vs "KMS Key Management". The menu omits Logs, Readiness, Federation, Roles, Wallets, Plugins, Metrics, Settings, and uniquely contains `/settings/api-tokens` — which has no nav entry despite marking Settings active, while Settings itself contains no `<a href>` at all. **Generate the menu from `nav::SECTIONS` or delete it.**

**G43. Up to four names per destination, and breadcrumbs that link to themselves.** `/monitor` = nav "Health", breadcrumb "CloudWatch / Metrics / All metrics" (both crumbs href `/monitor`), title "CloudWatch Metrics & Telemetry". `/config` = "Configuration" / "Systems Manager / Application Management / Parameter Store & Config" / "Systems Manager · Application Configuration" / "CloudFormation & Config". The word the operator clicked never appears on the page that opens. Six destinations (roles, plugins, wallets, settings, metrics, backup) have neither `page_head` nor breadcrumb; the Wallets import form is light-themed inside the dark shell (wallets.rs:120-132).

**G44. One signer binding wears five names; three unreconciled identity vocabularies.** "IAM Signer Lease" (detail_tabs.rs:81), "3. IAM SIGNER LEASE" (:348), "IAM Signer Role" with a KMS ARN as its value (list.rs:204+:180), "IAM Signer" (list.rs:401), "IAM Instance Profile & Signer Identity" labelling the actual control (node_editor/fields.rs:468), "Node signer" (binding.rs:187). Sidebar "Signer" → breadcrumb "KMS / Customer managed keys". "Wallets" is a fourth thing — except `SignerBackendKind::LocalWallet` is also called "Local encrypted wallet". "Lease" itself is **legitimate** (exclusivity is enforced at signing/isolation.rs:66-72, migrations.rs:112-113, node_signer.rs:160-172); what is invented is the TTL/AutoRenew vocabulary (alerts.rs:158-165) and the static "Lease Valid" tile. **Pick "signer binding" (node side) and "key" (custody side); delete the rest.**

**G45. Nav items name the wrong feature.** "Private network" → the duty matrix (G19). "EBS Snapshots" → *inbound* fast-sync archives, while the storage tab's "📸 Create Snapshot Backup" (detail_tabs.rs:698) points at it as if it captured state — the inverse direction — and the real workspace backup is unreachable (G26). "Consensus" vs "⚡ Validator" for the same duty on adjacent surfaces, with a role filter offering 5 of 8 duties (list.rs:123-130) so State/StateValidator/Notary nodes vanish from every filtered view.

**G46. Per-node context is dropped on every hop, and the one link that tries to carry it is broken.** `/logs?node=`, `/plugins?node=`, `/roles?node=` accept scope; `/monitor`, `/snapshots`, `/alerts`, `/config` do not. The node activity card links `/events?q={name}` (activity.rs:54) while the events search field is named `query` (events.rs:23,:109) — "View Full Audit Journal →" silently dumps the whole workspace journal.

**G47. Compact density silently breaks the instance drawer.** The drawer renders whenever any node is visible and is populated from `visible.first()` (list.rs:147-161); JS updates it from `tr[data-node-id]` (script.rs:282), which the comfortable table emits (:360) and the compact table does not (:458). On the density setting intended for large fleets, the drawer is pinned to node A while the operator believes they clicked node B. Also: Health and Metrics are the same `collect_snapshot` rendered twice, one of them a raw `<pre>` dump with no header and strictly less than the other.

---

## Suggested sequencing

1. **Delete every fabricated value** (G1, G2, G3, G5-KMS, G6, G7, G8-identity). This is a subtractive change, lands in days, and immediately stops the console lying during incidents. Adopt one rule: *no status word that is not a function of state*; enforce with a lint/review gate on literal `● OK` / `passed` / `Healthy` strings in src/web/pages/.
2. **Build the observation layer** (G11, G12, G16). One probe tick that stores height + head-lag + peer count + last-height-change per node; derived `Stalled`/`Isolated` states; a `metrics_samples` table. This is the prerequisite for real alarms, real charts, real Prometheus, a health-aware watchdog (G33), and scoped alert rules (G14).
3. **Make the first run work** (G25, G18, G26). Seed a catalog profile; persist network identity and render from it; fix the backup form action and add import.
4. **Add a parity gate** (root R3): registered GET route ⇒ nav entry or inbound link; `control_form` action ⇒ registered route; `EventKind` variant ⇒ construction site; core capability ⇒ declared surfaces. This is what stops Theme 4 from regrowing.
5. Data model (G34, G35), then IA/terminology (Theme 6) as a single naming pass once the surfaces are settled.

### Closed in the ninetieth round

* **An agent could not ask its own node a question the operator could ask.**
  The node page has a read-only JSON-RPC console bounded to a curated
  allowlist, and a credential confined to one instance was offered three
  fixed probes and a diagnosis instead. A model asked what a transaction
  says had nothing to read it with, while the operator reading the same page
  could. `query_node_rpc` runs one method from that same allowlist against
  this node, so the tool adds no method an operator could not already run.
* **The console history now says who asked.** An agent's query would
  otherwise have been indistinguishable from the operator's own in the node
  page's console history, so an autonomous agent could run queries that read
  as the operator's. `console_event` carries the actor, and the page,
  `--node-rpc-json` and the agent tool each name themselves.
* **A tool answer is clipped smaller than a page answer, and says so.** A
  page carries 64 KiB because a browser renders it; a model reads into a
  context window one `getblock` reply would fill, so the tool returns 16 KiB
  and names the size of the whole answer and a way out an agent can take.
* **One test pins it**: the instance copilot is offered the tool, a method
  outside the allowlist is refused by name, a stopped node is reported as
  stopped, and both calls are journalled naming the agent. Reverted, it fails
  on a catalogue without the tool.

### Closed in the eighty-ninth round

* **A round that could not read the fleet's verdicts judged nothing and
  said nothing.** The evaluation reads the stored node health once, and
  every surface — the attention queue, the fleet list, the node page —
  reads those verdicts back as current. A failed read returned an empty
  history map, so the round wrote no verdict at all while the console kept
  showing whatever it last believed. The read is refused rather than
  defaulted on purpose: a workspace written by a newer build may hold a
  state this one has never heard of, and mapping it to anything would turn
  an unrecognised incident into a pass. The evaluation now answers with
  what it read, and the caller journals one `node-health-unreadable` entry
  per failure naming what did not run.
* **No verdict is built from the histories a failed read returned.** The
  quorum view takes them as an argument, and `None` skips it instead of
  standing in an empty map for them. The checks that read no verdict —
  block cache, identity, chain comparisons — keep running.
* **One test pins it**: two due rounds over a health row this build cannot
  decode write one entry and write no `node-health-changed`; after a
  recovery a new failure writes a second. Reverted, it fails on a journal
  with no such entry.

### Closed in the eighty-eighth round

* **A pass that could not read its policy ran nothing and said nothing.** The
  RPC health monitor policy gates the whole observation pass, and a failed read
  returned in silence: no sampling, no fleet verdict, no block cache, NeoFS,
  backfill or consistency check, while every surface kept showing the last
  values as if they were current. The same function already logged the
  node-list read failure it sits beside. It now logs and journals one
  `rpc-health-monitor-policy-unreadable` entry per failure — this read happens
  on every wake, so one per second would be noise — and resumes quietly once
  the policy can be read again.
* **One test pins it**: two passes over an undecodable setting write one entry
  naming what did not run and sample nothing; after a recovery a new failure
  writes a second. Reverted, it fails on a journal with no such entry.

### Closed in the eighty-seventh round

* **The agent could not read its own liveness.** Every surface an operator
  reads decides whether an agent is alive, and the one tool that reports the
  copilot enrolment to the agent itself reported only the version a heartbeat
  carried. `hermes_copilot` now carries `last_heartbeat_unix` and `is_alive`,
  and the tool description names them so a model knows the fields exist.
* **One test pins it**: a fresh beat reads alive, a beat from years ago reads
  stale, and the recorded timestamp is reported as itself. Reverted, it fails on
  an answer whose copilot object holds neither field.

### Closed in the eighty-sixth round

* **A lab start that failed left no trace on the node that failed.** The lab
  loop called the bare launch and collected the error into one flash line for
  the whole lab, so a member that never came up had nothing in its own journal:
  an operator or a copilot reading that node later saw no failed start, and
  nothing routed an alert. The path now journals through `operator_launch`, the
  same trail the node page, the batch bar and the chat write.
* **The lab permit was process-wide.** A static semaphore refused a lab
  operation in one workspace because an unrelated workspace in the same process
  was busy. It is held in the server state now, per workspace, for the same
  reason the readiness sample is.
* **One test pins it**: a lab member that cannot start is journalled as a failed
  start. Reverted, it fails on a journal with no such entry, and the lab tests
  running beside it are refused by the process-wide permit.

### Closed in the eighty-fifth round

* **A failed write was read as a lost race.** The supervision loop treated a
  status transition that returned an error exactly as it treated one that
  returned `false` — "a concurrent Stop/Edit/Delete won" — so a crash the
  workspace could not record made the watchdog drop the node without a word,
  and a clean exit it could not record left the journal silent while the row
  kept claiming to run. Both now name what happened and what did not, through
  an entry whose own failure to write is logged rather than swallowed.
* **The sweep no longer claims a node was never supervised here.** It knows
  only that it holds no handle, and a node whose exit could not be recorded
  reaches it too.
* **Two tests pin it**: a crash whose claim is refused is journalled as
  unscheduled rather than dropped, and a clean exit whose settle is refused is
  journalled rather than silent. Reverted, both fail on a journal with no such
  entry.
### Closed in the eighty-fourth round

* **A settle that never landed was counted as a recovery.** `reconcile_startup`
  classified every stale row and wrote `Recovered N stale runtime state records`
  whatever the write did, so a workspace whose writes were failing was told it
  had put right state it had never touched, while the row kept claiming to run
  with nothing behind it. A failed settle and a row another controller had
  already moved on are now both left out of the count, and the entry names what
  could not be settled.
* **One test pins it**: with every settle to stopped refused, the journal says
  the row could not be settled and the row still records what the previous
  process left behind. Reverted, it reads `Recovered 1 stale runtime state
  records`.
* **The register's oldest closure entries moved to its archive**, so the live
  file stays inside the maintenance-file line limit: the fiftieth through
  sixty-fifth rounds now sit in `NEONEXUS_GAP_REGISTER_ARCHIVE.md` beside the
  thirty-second through forty-sixth.
### Closed in the eighty-third round

* **A refusal an operator's decision made left nothing behind.** The agent's
  rate-limit refusal journalled `agent-action-refused`, but a restart hold and
  a withdrawn autonomous-healing grant answered the model and wrote no entry
  at all — so an agent that spent the night pushing against an operator's
  decision left a journal that read as a quiet node. Both refusals now journal
  the tool that was refused and the reason, under the same kind the breaker
  uses, with the hold reason redacted as the answer redacts it.
* **One test pins it**: three tools refused by a hold and one by a withdrawn
  grant each leave an entry naming the tool. Reverted, the journal holds none.
### Closed in the eighty-second round

* **A restart policy nobody could read was the built-in default.** The
  supervision loop read the watchdog policy once at startup and fell back to
  `default_restart_policy()` when the read failed — and that default has
  automatic restarts on. A workspace that did not answer therefore relaunched
  crashed nodes under a budget no operator chose, including every node of an
  operator who had switched automatic restarts off. The loop now runs under
  `unreadable_restart_policy()` (the same numbers, automatic restarts off)
  until the workspace answers, journals `watchdog-policy-unreadable` once, and
  settles a crash in that state by saying the policy could not be read rather
  than that restarts are off. A read that starts failing later keeps the last
  policy read — cancelling a scheduled retry would leave a node down — and
  says in the journal that a change saved now does not take effect.
* **One test pins it**: a node that crashes while the stored policy cannot be
  decoded is not relaunched, and the journal carries the reason. Reverted, the
  watchdog restarts it three times.
### Closed in the eighty-first round

* **One stored procedure carried two opposite runnability verdicts.**
  `list_skills` validated against the caller catalogue while the panel, the
  enable gate and a restore all validate against the instance credential
  the console issues, so a workspace-wide caller read `runnable: true` for
  a procedure the instance page refuses to enable. The answer is now
  judged against the instance credential, and the tool description says
  which credential that is.
* **One test pins it**: a procedure proposed under a workspace-wide
  credential that names a workspace-only step lists as not runnable, with
  the step named. Reverted, it fails on `runnable: true`.

### Closed in the eightieth round

* **A failed safety snapshot was answered as a snapshot that exists.** The
  `take_snapshot` result carried no `isError`, so a model reading the text
  as success went on to the irreversible step the snapshot was taken for.
  Every sibling tool already set it.
* **The export budget counted one node journal while the tool promised the
  workspace.** The console journals its own `/backup` export with no node,
  so an operator export never counted, and a fleet of N instances could
  take 3N plaintext archives of the whole workspace in an hour. The count
  is now workspace-wide, read by kind so a busy journal cannot push the
  exports out of the window, and the export takes the workspace lock
  rather than one node.
* **Two tests pin it**: a failed export answers `isError: true`, and three
  exports — two from the console, one from another instance — refuse a
  fourth. Reverted, one fails on the missing flag and the other on an
  archive that was written anyway.

### Closed in the seventy-ninth round

* **An agent lifecycle action was counted twice by its own breaker.** The
  supervision layer journals `node-started` / `node-restarted` /
  `node-stopped` for every transition, and the agent tools journalled the
  same counted kind a second time to record who asked and why. One action
  spent two of the five an agent is held to, so it could bounce a node
  three times, and the refusal named a count twice the actions taken — a
  number the node page repeated. The attribution entry is now
  `agent-action-executed`, a kind the breaker does not count, so the
  journal still says which credential acted.
* **One test pins it**: three real transitions through the agent tools
  leave three counted entries and three attribution entries, and the
  fourth action is still inside the budget. Reverted to the counted kind,
  it fails with six.

### Closed in the seventy-eighth round

* **A failed read of an instance agent association was reported as a state
  nobody observed.** Five paths turned `load_hermes_agent(..).ok().flatten()`
  into a definite answer. The MCP admission gate refused with "the guest
  agent is not enabled", so an operator went to enrol an agent that was
  already enrolled; the heartbeat answered `autonomous_healing: false`
  after the beat had been stored; `GET /api/nodes/{id}/agent` answered
  `enrolled: false` to a credential that may be a third-party model; the
  healing toggle told the operator to enrol an agent first; and saving the
  node form with the agent box ticked wrote a fresh enrolment over an
  association it had not read — dropping the healing grant, the last
  heartbeat and the reported version under a success banner. Each now
  reports the failure itself, and the surface that writes refuses to write.
* **Five tests pin it**, one per surface, using a dropped association table
  and a stored `agent_version` this build cannot decode so that the write
  lands and the read back does not. Reverted, all five fail on their own
  surface.

### Closed in the seventy-seventh round

* **A stored procedure this build can no longer run was offered as though it
  could.** A procedure is checked against the tool catalogue when it is
  written and again when an operator switches it on, but the catalogue moves
  with the build: a tool a later version no longer offers leaves an enabled
  procedure whose step can never run, and nothing re-reads it. `list_skills`
  answered with the stored row and nothing else, so an agent read "enabled"
  and found out by calling a tool that is not there, and the instance panel
  rendered the same row as though an operator could rely on it. Every entry
  in `list_skills` now carries `runnable` and `blocked_reason`, and the panel
  names the step that cannot run. A read changes nothing: the stored state
  stays what the operator decided, because switching it off is theirs.
* **Two tests pin it**: the tool answer marks a procedure that names a tool
  this build does not offer as not runnable, with the reason naming the step
  and the state left untouched; and the instance panel names the same step.
  Reverted, each fails on its own surface.
