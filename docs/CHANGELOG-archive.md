# NeoNexus changelog archive

Released versions, moved out of [CHANGELOG.md](../CHANGELOG.md) so that file
stays within the maintenance-file size limit. CHANGELOG.md keeps each release's
highlights and upgrade notes.

## Unreleased — earlier fixes

These entries were written for the unreleased line and moved here verbatim
so [CHANGELOG.md](../CHANGELOG.md) stays within the maintenance-file size
limit; the newest unreleased entries stay in that file.

Entries moved to the second volume: [docs/CHANGELOG-archive-unreleased-2.md](CHANGELOG-archive-unreleased-2.md).

- **`get_plugin_state` lets an agent read the plugin catalogue that applies to
  its node.** The console showed which plugins apply to a node and the tool
  surface did not, so a copilot asked to explain a launch configuration had no
  way to read it. The answer is the catalogue for the node's runtime, each entry
  saying whether this node's launch configuration decides it or the runtime
  does, and it reads the workspace record rather than the running process.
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
- **A corrupt signer binding was reported as an unbound node.** The fleet list,
  `/api/fleet`, the signer binding page and the node editor read leases through
  `list_all_signer_bindings`, which silently skipped any row it could not turn
  into a `SignerKeyRef`. A stored binding broken by an older build or a manual
  edit therefore disappeared from the inventory while the node still held a
  key — the double-signing hazard the lease table exists to stop — and the
  editor rendered a form with no lease until a second read happened to catch
  it. Listing now fails with the node id and `invalid signer binding`; the
  list page names the unreadable leases, `/api/fleet` answers 500, and editor
  failures keep the cause chain in the notice. A workspace with a healthy
  lease list is unchanged.
- **Rotating one API token permission could delete a token that also held an
  unknown grant.** `rotate_api_token_for_permission` parsed stored permissions
  into the variants this build knows and then treated a token whose parsed set
  matched only the rotated permission as carrying that permission alone, so a
  token issued with a newer build's permission beside `hermes_agent:<node>`
  was revoked instead of reported as retained. Rotation now compares the raw
  stored grants and counts any unrecognised grant as broader; reading and
  authentication still ignore unknown variants rather than failing the token.
- **An agent smoke failure was journalled below the console severity.** The
  console and batch smoke sweeps journal `Review` at Warning and a failed,
  timed-out or blocked probe at Critical, while the agent's `smoke_test_node`
  mapped every non-pass outcome to Warning — so a binary the agent found
  missing or broken did not reach alert rules keyed to Critical. The mapping
  now lives on `RuntimeSmokeStatus::journal_severity` and is called by the
  node page, the batch bar and the agent tool; a test pins the agent answer at
  Critical.
- **The health tab re-read the restart hold and restored quarantine after the
  page had already loaded them.** Both panels opened their own SQLite
  connection and folded a failed read into no panel, so a transient failure on
  the second read hid a held watchdog or a restored launch command the page
  had just confirmed. The detail page now passes the loaded hold and quarantine
  spec into `HealthTabFacts`; the panels render from that one read, saving two
  connections per page render.
- **The ports tab advertised RPC and WebSocket listeners a disabled neo-cli
  RpcServer plugin never opens.** NeoNexus emits the RPC and WebSocket
  sidecar only for an enabled `RpcServer`; with the plugin off the table still
  said loopback reachable and the endpoint card offered the URL, though no
  listener is written. The detail page now passes the plugin state into the
  networking facts, and a disabled plugin shows the RPC port as reserved-not-
  listening and the endpoints card as reserved only.
- **Two nodes could hold one wallet profile in the database.** The application
  path and backup validation refused a second lease, but `node_wallets` had no
  unique constraint, so an older workspace, a hand-edited database or a
  restored archive could hold the same profile on two nodes — two nodes able
  to sign with one NEP-6 key. Schema version 25 adds a unique index on
  `wallet_profile_id`; existing workspaces with conflicting rows release the
  lease from every claimant and journal why instead of guessing which node
  should keep it.
- **An unreadable token store was reported as an invalid credential.** Bearer
  authentication called `verify_token_secret` and matched only `Ok(Some(token))`;
  a database read error fell through to the ordinary 401, telling an API client
  its credential was rejected while the workspace could not be read, which
  could send automation rotating a valid key. The middleware now logs the
  failure and answers 500 `internal server error` for a token verification
  error, keeping 401 only for an unknown or expired token.
- **Workspace backups dropped every node's grouping labels.** Labels live in the
  separate `node_labels` table, so `NodeBackup` carried none and an archive
  restored a fleet with every environment, owner and tag erased while the
  summary reported the nodes as fully restored. The archive now carries a
  defaulted `labels` block (archives written before it still load), export
  reads the stored labels, restore validates them and writes or clears them
  in the same transaction, and export, validation, import and the console
  confirmation page count the labelled nodes.
- **Workspace backups dropped every node's restart hold.** The per-node
  exemption from automatic restart lives in `node_restart_holds`, so an archive
  restored a held node eligible for the watchdog while the summary reported it
  fully restored — the opposite of the operator's decision. `NodeBackup` now
  carries a defaulted `restart_hold` (legacy archives still load), export reads
  it, restore writes or clears it in the same transaction and the summary,
  validation and confirmation page count held nodes.
- **Workspace backups dropped every node's runtime pin.** A pin excludes a node
  from scheduled upgrades and lives in `node_runtime_pins`, so a restored
  pinned node came back eligible for the next upgrade wave while the summary
  reported it fully restored. `NodeBackup` now carries a defaulted
  `runtime_pin` block (legacy archives still load), export reads the stored
  pin, restore writes or clears it in the same transaction and the summaries
  and confirmation page count pinned nodes.
- **Workspace backups dropped every registered NeoFS monitor.** Monitors live
  in `neofs_monitors`, so an archive restored a workspace whose NeoFS
  monitoring had silently stopped watching every registered service. The
  archive now carries a defaulted `neofs_monitors` list (legacy archives still
  load); export reads the registered endpoints, restore adds or replaces the
  monitors it names in the same transaction while monitors it does not name
  stay, refusing a port held by a kept monitor, and the summaries and
  confirmation page count them.
- **Workspace backups dropped every node's inspection source and identity
  witness.** Both bindings live in their own tables, so an archive restored a
  workspace whose identity checks silently fell back to trusting the node's own
  RPC while the summary reported everything restored. `NodeBackup` now carries
  defaulted `inspection_source` and `identity_witness` blocks (legacy archives
  still load), export reads them, restore clears the old rows before node
  updates, writes or clears them after all nodes exist, and validation refuses
  unknown, self-referencing, shared or chain-mismatched sources; the summaries
  and confirmation page count both.
- **Workspace backups dropped every automatic cache source.** The per-network
  N3 block-cache source and size limit live in `n3_cache_sources`, so an
  archive restored a workspace whose automatic caching had silently stopped.
  The archive now carries a defaulted `n3_cache_sources` list (legacy archives
  still load); export reads the policies, validation refuses malformed,
  duplicate or non-N3 sources, restore replaces the named networks in the same
  transaction while other networks keep theirs and a node a kept network
  depends on is refused, and the summaries and confirmation page count them.
- **Workspace backups dropped every node's identity watches.** Watch entries
  live in `identity_watches`, so an archive restored a workspace whose identity
  monitoring had silently stopped watching every selected identity. `NodeBackup`
  now carries a defaulted `identity_watches` list (legacy archives still load),
  export reads the stored watches, restore validates duties and fingerprints
  and replaces the overwritten node's list in the same transaction, and the
  summaries and confirmation page count the entries.
- **Workspace backups dropped the installed runtime registry.** Runtime package
  records live in `runtime_installations`, so an archive restored a workspace
  whose runtime list was empty and whose upgrade planning and rollback baseline
  had no registered packages. The archive now carries a defaulted
  `runtime_installations` list (legacy archives still load), export records
  each package path, checksum and signature evidence, validation refuses
  malformed or duplicate records, restore upserts the records it names in the
  same transaction while other records stay, and the summaries and confirmation
  page count them and say the files themselves are not carried.
- **The backup page claimed every artifact was captured and the review page
  said alert routing never travels.** The page promised the archive captured
  every file and the review said alert routing was not carried, although
  non-secret routing settings have travelled since the hundred and sixty-second
  round and only the webhook URL is withheld. Both pages now say the archive
  carries database records and policies, list what is not carried — chain data
  and logs, files named by records, private lab memberships and wallets, read
  routes, and observation history — note that package files are not copied, and
  explain the blank webhook URL restored with routing settings.
- **The agent configuration tool hid the node's restart hold and runtime pin.**
  `get_node_config` returned labels and the signer lease but not two own-node
  guardrails a copilot must respect before proposing restarts or upgrades, so
  it could not tell a held or pinned node from a free one. Both are now
  returned (`restart_hold` with time and reason, `version_pin` with reason and
  time) for confined and operator callers, a failed read is an error rather
  than null, and the tool description names them.
- **The fleet API did not report a node's restart hold or runtime pin.** The
  node page and agent configuration tool exposed both guardrails, while
  `/api/fleet` returned only labels and signer binding, so external monitors
  could not tell a held or pinned node from a free one. Fleet nodes now carry
  `restart_hold` and `version_pin` (null when unset), a failed read answers 500
  instead of nulls, and the OpenAPI schema describes both fields.
- **A held node whose crash could not be recorded kept its running row.** When
  the watchdog found an operator-held node crashed, it dropped a failed Error
  status write with `let _ =`: the row kept claiming to run and the journal
  mentioned only the hold. The skip entry now names the refused write and its
  reason, and a failed journal write is logged like other check failures.
- **The fleet API omitted each node's runtime version and storage engine.**
  `/api/fleet` listed client, ports and guards but not the recorded runtime
  version or storage engine, so version dashboards could not read them from the
  inventory endpoint. Fleet nodes now carry `runtime_version` and
  `storage_engine`, and the OpenAPI schema describes both fields.
- **Neither the agent configuration tool nor the fleet API reported a node's
  wallet binding.** Both showed the signer lease while the bound Neo N3 wallet
  profile id was invisible, so a copilot or script could not tell which wallet
  a node would load. `get_node_config` and `/api/fleet` nodes now carry
  `wallet_binding` (null when unbound), failed reads are errors or 500, and the docs describe it.
- **The node monitoring panel reported an unreadable sample history as not
  enough history.** Its sample query used `unwrap_or_default()`, so a failed
  read rendered the "not enough sampled history yet" message as though no
  rounds existed. The panel now shows a warning naming the read failure and
  stating that it does not mean no samples were recorded.
- **A fleet verdict that could not be stored was lost without a word.** The
  observation loop discarded failed writes of a health verdict and its
  timeline entry, so pages kept showing the previous verdict as current. A
  write failure is now journalled once per node as `node-health-unrecorded`
  with its cause; a refused timeline entry is named on the change itself.
- **An unreadable sample history was judged as a node with no samples.** When
  the fleet history snapshot failed, the per-node fallback dropped a node
  whose history could not be read and judged it from an empty window, replacing
  its stored verdict. That node is now skipped and journalled once as
  `node-history-unreadable` with its cause; it is judged again once readable.
- **A failed launch could leave its row saying Starting without a word.** When
  the error or restored status could not be written, the failure message named
  only the original error while the row kept a lease nothing would release.
  Each such failure, and failed-child cleanup, now says the status write was
  refused, names the cause, and warns the row may still show its old status.
- **The agent could not see the lifecycle budget before hitting the breaker.**
  The instance page showed how many of five hourly lifecycle actions were
  spent, but `get_node_status`, which an agent reads before acting, did not.
  It now reports `Lifecycle Budget: N/5`, and says unknown with the journal
  read failure when that journal cannot be read instead of claiming zero.
- **The console journal command always showed twenty entries.** The assistant
  read a fixed twenty events with no count argument, while the agent tool
  accepted 1 to 100. `事件记录 50` and its English and journal spellings now
  take the same 1 to 100 bound, name the range when asked for more, and the
  command help lists the counted form.
- **The console log command stopped at two hundred lines.** The assistant
  refused more than 200 lines while the agent log tool accepted 1 to 500, so
  the same request succeeded or failed depending which entry asked. Both now
  read one shared 500-line constant and the console names 1 to 500 when asked
  for more.
- **A full or unavailable assistant conversation was reported as busy.** The
  submit handler mapped every failure to a 409 busy sentence, so a full
  64-session table or a failed store told the operator to refresh and retry
  a request that could not succeed. Only a busy conversation is now a 409;
  other failures keep their own status and sentence.
- **Agent action budgets counted by reading thousands of rows.** The breaker
  and skill counters pulled up to 2,000 full event rows per kind and filtered
  them in memory, and a busier journal could cap the count. A SQLite count
  over the kind and node indexes now returns the exact hourly total in one
  query for every lifecycle action and workspace export budget.
- **The watchdog tile said a node was past its retry budget forever.** Its
  query read the newest 200 exhausted entries, so a busy journal could push
  a node out, and an old exhaustion marker survived the start or stop that
  settled it. The lookup now asks SQLite whether any later start, restart or
  stop cleared the marker and only counts nodes still in Error.
- **The journal filter forgot kinds that happened earlier.** Its dropdown came
  from the newest 500 events, so once five hundred newer entries arrived an
  older watch or alert kind disappeared from the list and looked as though it
  had never happened. The list now asks SQLite for every distinct stored kind
  and still fails the page rather than dropping one it cannot decode.
- **Node panels said unavailable without the reason.** The health tab identity
  and consensus witness checks and the runtime switch panel fleet schedule
  note dropped the read error, so a failed database read looked like a missing
  feature. They now include the cause, and the identity and witness notes say
  that a failed read does not mean no record exists.
- **The CLI log command silently clamped its line count.** `--node-logs` turned
  a request for 99999 lines or 0 lines into 2000 or 1 without saying so, so a
  script read the result as the window it asked for. Out-of-range values are
  now refused with the accepted 1 to 2000 range, matching the agent and
  console surfaces.
- **Nine agent tools were undocumented.** The protocol reference omitted the
  guarded route, replica and chain-monitoring tools the catalogue offers, so
  an operator reading the contracts could not know they exist. All are now
  described in `docs/AGENT_API.md`, and a parity test fails when the catalogue
  offers a tool the reference does not name.
- **A minted caller token now survives a failed inventory read.** Creating or
  rotating a caller answered with a one-time token; when the inventory read
  that followed failed, the page dropped the token and showed only the failure
  — after a rotation the previous token was already dead, losing the caller's
  only credential. The failure page now keeps the token and shown-once notice.
- **A local wallet's password is re-checked before a node is pointed at it.**
  The native-service path handed a password file's current contents to node
  configuration without proving it still unlocked the pinned account, so a
  changed file was written and only failed when the node started. The password
  must now decrypt the pinned account and match the key held since startup.
- **A Neo X mempool count the node answered without a number now asks
  txpool_status.** A null or unreadable pending-block count failed the whole
  probe even though the fallback method was supported; the Neo N3 path already
  fell back. The probe now falls back for an unreadable reply as well as a
  failed call, so a pool that is readable through txpool_status is reported.
- **Verifying a wallet now says when it passed with warnings and records
  when it was checked.** A stored profile's Verified column kept showing the
  import time, and a file that validated with warnings was answered as all
  checks passed. The POST now stores the fresh verification time, keeps the
  last-used time, and names the warnings; a failed save is reported as such.
- **The CLI wallet import now applies the console's path rule.** Importing a
  wallet outside the workspace database directory used to succeed and store
  the path as typed, so the console's later verify refused a profile the CLI
  had accepted. Both surfaces now share one resolver that requires the file
  to be under the workspace and stores the canonical path.
- **Mempool capacity use is no longer computed from a partial count.** When
  the node reported verified transactions but no unverified count, the
  derivation treated the missing half as zero and showed a percentage of
  capacity that understated the pool; the ratio now requires both counts and
  reads as unknown until both have been sampled.
- **Role changes and lab exports now report a journal entry that could not be
  written.** Both wrote their audit event with the result discarded, so a
  change or export whose journal insert failed still showed plain success.
  The role banner now turns into a warning and the export answer names the
  missing entry, with the failure logged.
- **A backup carrying an unknown duty is refused instead of restoring as
  no duty.** An unparseable non-empty role was folded into none, so a
  validator restored as a relay and any duty the target node held was cleared,
  with the summary reporting zero duties. Import validation now fails with the
  node and value named; absent or empty roles still restore as no duty.
- **Confirming a backup restore now checks it is the archive that was
  reviewed.** The review page returned only the path, so a file replaced
  between review and confirmation applied a different archive under the
  earlier approval. The review embeds a SHA-256 and size fingerprint, and a
  confirmation without a matching fingerprint is refused and must be reviewed.
- **Federation and snapshot pages stop misstating what is configured.** A
  filter matching nothing claimed no snapshots or peers were registered, and
  the peer removal review promised polling while the monitor was off. Filtered
  empty states now say nothing matched, probe history notes its 12-row window,
  and a federation interval outside 30 to 7200 seconds is refused, not clamped.
- **Backup, snapshot and log operations now report an audit entry they could
  not write.** Export, import, validation, snapshot save, cache, verify and
  removal, and log clearing wrote their journal event with the result
  discarded, so a failed insert still looked like plain success. Each now logs
  the failure and names the missing entry in its web flash or CLI warning.
- **Restoring an archive keeps the duplicate events inside it.** Deduplication
  checked only whether a matching row existed at all, so two identical events
  in one archive restored once and the count was short. A restore now counts
  matching rows already here before inserting and consumes one per archived
  occurrence, so duplicates restore and re-importing the same archive adds none.
- **Integrity checks now compare an index's definition, not just its columns.**
  A named index was checked by uniqueness and column list only, so dropping the
  `WHERE` predicate from `active_upgrade_by_network` or rewriting an expression
  still satisfied the reference. The stored creation SQL is normalized and
  compared too, so a rewritten partial or expression index is reported missing.
- **The chat log command separates a missing, empty or windowless log from
  zero matches.** A missing log file, an empty file and a 64 KiB window that
  ends inside one long line all answered "0 lines matched". Each now has its
  own sentence, a read failure keeps its cause, and a truncated file says only
  its last 64 KiB was searched.
- **Confirmed assistant changes now report a journal entry they could not
  write.** Node creation, a NeoFS monitor change and node-scoped changes
  applied with the event result discarded, so a failed insert looked like
  ordinary success. Each now logs the failure and appends a note that the
  change took effect but the audit event could not be recorded.
- **Version comparison no longer drops a malformed component.** The numeric
  core was split on non-digits and unparseable or overflowing segments were
  discarded, so `1.x.3` compared as `1.3` and an overflowing component as
  zero, reversing upgrade decisions. Cores are now parsed as dotted numeric
  parts and fall back to text comparison when any part is not a number.
- **An empty workspace is no longer reported as launch-ready.** With no nodes
  registered the fleet score was 100/100, readiness status was ready and the
  home, operations, CLI text and report text all claimed every node passed.
  An empty fleet now reports `unrated` / not evaluated on those surfaces, and
  its score is 0 rather than a perfect one.
- **An N3 receipt no longer reports success when its execution log cannot be
  read.** A failed `getapplicationlog` call was discarded and the receipt fell
  back to the transaction's own `vmstate` without the log consistency checks,
  or answered with a generic missing-result line. The failure is now named and
  no result is inferred from unverified data.
- **Plugin and runtime actions now report an audit entry they could not write.**
  Plugin toggle, package removal and install, runtime catalogue save/delete and
  installation removal wrote their journal event with the result discarded,
  and runtime installation noted but did not surface a failed load record.
  Each now logs the failure and names the missing entry in its flash/answer.
- **Runtime installations no longer overwrite each other on normalised
  versions.** Install directories used `safe_fragment(version)`, which lower-
  cases and drops punctuation, so `1.0.0-RC1` and `1.0.0-rc1` shared one path
  and the second install replaced the first binary. The directory now carries a
  short digest of the exact package id and version.
- **A runtime install that cannot record its manifest no longer replaces the
  binary it could not name.** The verified binary was moved into place before
  `runtime-install.json` was written, so a failed write reported a failed
  install over the new binary. The manifest now stages beside its destination
  and the previous binary is restored on failure, naming whether it was.
- **A CLI node action that cannot be journaled no longer reports a plain
  success.** Start, restart and stop, restart-hold and release, and the local
  RPC query wrote their audit entry with the result discarded, so an operator
  got a clean answer with nothing in the journal. Each now names the missing
  entry in its answer (or on stderr for JSON output) while keeping the outcome.
- **A wallet action or config export that cannot be journaled now says so.**
  Importing and deleting a wallet profile and exporting every node config
  discarded the failed audit write while showing a plain success flash. Each
  now keeps the completed action and names the missing journal entry in the
  banner, the same way plugin and runtime actions already do.
- **A federation server change that cannot be journaled now says so.** Adding,
  editing, enabling, disabling and removing a federation server discarded the
  failed audit write behind a plain success flash. Each now keeps the change
  and names the missing journal entry in its flash, as plugin, runtime, wallet
  and config actions already do.
- **The first monitor reading no longer shows an unmeasured CPU figure.** A
  cold page served before the first supervision tick took one `sysinfo`
  refresh, which only sets a baseline, so its CPU percentage was a since-boot
  average or zero. The store now settles its first reading with two refreshes
  a minimum interval apart, as the one-shot CLI sampler already did.
- **A transaction submission whose outcome cannot be journaled now says so.**
  The pre-submit approval entry was required, but the outcome entry after the
  node answered was written with the result discarded, so a refused insert
  left an accepted, refused or unknown outcome unrecorded and an ordinary
  answer. The reply now keeps the node outcome and names the missing entry.
- **Hermes tool answers now name an audit entry they could not write.** The
  restart, start, stop, safety snapshot, smoke test and node RPC tools, plus
  the healing, hold, rate-limit and budget refusals, discarded the result of
  their journal write, so a refused insert left the action or refusal with no
  audit trail while the model saw a plain answer. Each answer now names it.
- **Node control actions on the web now name an audit entry they could not
  write.** Single and batch smoke sweeps, the restart hold, runtime rebind
  and per-node runtime preparation, grouping labels and network updates
  discarded the result of their journal write behind a plain flash. Each now
  keeps the completed action and appends the missing entry to its flash.
- **Access key, settings and operations actions now name a failed journal
  write.** API key creation and revocation, watchdog, monitor and federation
  policy saves and operations buttons such as the integrity check discarded
  their audit result, so a refused insert showed an ordinary answer. Each now
  keeps the completed action and names the missing entry in its answer.
- **Node binding and detail actions now name a failed journal write.** Signer
  and wallet binding changes, the autonomous-healing toggle, Hermes token
  provisioning and the node page RPC console discarded their audit result, so
  a refused insert showed a plain answer. Each now keeps the completed action
  and names the missing entry in its flash or page notice.
- **Creating or editing a node now names an audit entry it could not write.**
  The node editor recorded `node-created` and `node-updated` with the result
  discarded, so a refused insert still flashed that the node was added or
  updated as a clean success. Both answers now keep the saved node and append
  the missing journal entry to the flash beside any settings left unapplied.
- **The neox-rs config header now names its WebSocket and API flags.** The
  managed file listed only HTTP and P2P while the launch plan also passed
  `--http.api` and, when a ws port was configured, the `--ws` listener flags,
  so an operator could not tell what would listen. The header now matches the
  plan, and the gap register no longer claims reth lacks those flags.
- **Event journal export and release verification now name a failed journal
  write.** The export recorded its own journal entry with the result
  discarded, and the release verifier did the same, so a refused insert left
  no trace that either happened. An export now carries a journal-warning
  response header, and a verified package page shows a warning notice.
- **The instance list no longer ignores a filter value it cannot decode.**
  Unknown status, network or client query values were dropped while the URL
  still carried the filter, so the list showed the whole fleet as if it had
  matched. Such a value now warns with the accepted choices and lists no
  instance until the filter is corrected.
- **The CLI event journal export now journals its own run.**
  `--export-event-journal` took a copy of the audit trail and left no mark in
  it, while the Web export already recorded `event-journal-exported`. The CLI
  now records the export (success or failure) and names a failed journal write
  in its output or error without losing the report files.
- **Node start, stop and failed start now name a missed journal write.** The
  supervision launch and stop paths and the operator failure trail discarded
  the result of their audit write, so a node page flash could report a
  launched, stopped or failed node with no journal entry and no hint that it
  was missing. Each answer now keeps the outcome and appends the missing entry.
- **CLI workspace reports now journal their own runs.** The integrity check,
  support bundle and readiness report commands wrote their files and returned
  without the audit entry the Web operations page records. Each now records
  its event on success and names a failed journal write in its output (or on
  stderr for JSON) while keeping the report files.
- **CLI config export and reconcile now journal their own runs.** Exporting
  node configs and reconciling a drifted config wrote files without the
  `config-exported` / `config-applied` entries their Web controls record. Each
  now records its event and names a failed journal write in its output (or on
  stderr for JSON) while keeping the written files.
- **CLI backup export now journals its own run.** `--export-backup` and its
  JSON form wrote the workspace archive without the `backup-exported` entry
  the Web backup button records. Both now record the export with its node
  count, bytes and path, and name a failed journal write in the output (or on
  stderr for JSON) while keeping the archive.
- **CLI wallet import and runtime rebind now journal their own runs.**
  Importing a wallet profile and rebinding a node runtime wrote the same
  workspace changes their Web controls journal without the audit entry. Both
  now record `neo-wallet-profile-imported` and `node-updated`, and name a failed
  journal write in their output while keeping the stored change.
- **CLI API token management now journals its own runs.** Creating and revoking
  a token from the command line stored or removed the credential without the
  `api-token-created` / `api-token-deleted` entries the Web settings page
  records. Both now record their event and name a failed journal write in
  their output while keeping the created token secret or revoked token.
- **An unreported watchdog policy read failure is retried.** When the
  watchdog could not read its policy and the journal write for that warning
  was also refused, the failure was marked as announced anyway, so the outage
  went unrecorded until the policy could be read again. The entry is now
  retried on each tick until the journal accepts it, logging each attempt.
- **A rejected verified replica names an unrecorded rejection.** When a
  replica build failed and the `replica-rejected` journal write was refused,
  the refusal was discarded and the operator saw only the build error. The
  error now keeps that reason and states that the rejection was not recorded,
  while the replica stays unpublished either way.
- **A stopped row whose dead pid could not be cleared is retried and named.**
  When a process exited after a stop request and the write clearing its
  recorded pid failed, it was dropped: the row named a dead process and could
  block launches of nodes sharing its signer key. A warning entry names the
  failure, and each sweep retries until the row settles or another moves it on.
- **The agent configuration answer says whether the bound signer backend is
  loaded.** `get_node_config` showed the leased backend id and key but not
  whether that backend exists in this workbench or what it can sign. The lease
  now carries `backend_loaded`, label, kind and Neo N3/Neo X capabilities, and
  follows a live registry reload.
- **An unrecorded startup recovery summary is retried.** When settling stale
  runtime rows succeeded but the journal refused the `runtime-recovered`
  summary as the engine started, the entry was dropped and the recovery went
  unrecorded. The summary is now kept and written on a later supervision tick
  until the journal accepts it, with no duplicate.
- **Agent status and diagnosis name a bound signer backend that is not loaded.**
  The status line showed only backend and key ids, and diagnosis carried only
  whether a signer was bound. The status line now says whether the backend is
  loaded, diagnosis reports `signer_backend_loaded` and adds a next check when
  it is missing, and both follow a live registry reload.
- **A NeoFS shutdown whose event could not be written is reported.** Stopping a
  hosted NeoFS service during shutdown dropped the failed ledger write, so the
  shutdown could answer success with no entry saying the service had stopped.
  The refusal is now part of the error shutdown returns, naming the service
  and the write error while the process is still stopped.
- **A private lab creation whose event could not be written says so.** Creating
  a private lab dropped the failed `private-network-materialized` write, so a
  green flash claimed success with no journal entry. The database helper now
  answers the warning and the lab page appends it to its success or failure
  message while the lab and its members stay created.
- **A refused block-cache backfill names a missing critical entry.** When two
  live nodes agreed on a conflicting height and the `block-cache-reviewed`
  write was refused, the critical entry was dropped and the operator saw only
  the refusal. The error now keeps the refusal text and states the audit entry
  was not recorded, while the batch stays refused.
- **Fleet runtime upgrade events refused by the journal are retried.** The
  automatic upgrade worker dropped failed `runtime-upgrade-policy-run` and
  `runtime-fleet-upgrade-run` writes, losing the only record that a pass was
  triggered or completed. Refused events are now kept and written on a later
  pass, once each, while the pass itself still runs.
- **A stopped transaction cross-check names a missing journal entry.** N3
  witness and Neo X estimate cross-checks dropped failed
  `chain-comparison-changed` writes and returned only the failure. The error
  now keeps its reason and states the audit entry was not recorded, while the
  transaction still fails the check.
- **A refused assistant signature says why it failed.** The signing endpoint
  answered every refusal with one generic page, so a mistyped fee, changed node
  or signer refusal read the same. The page now shows the redacted reason in a
  danger notice while keeping the single-use warning and receipt advice.
- **A signer registry reload reaches the background engine.** The supervision,
  observation and upgrade loops kept the registry snapshot taken at startup,
  so a backend registered in the console was invisible to a watchdog restart
  until NeoNexus restarted. The console now shares its reloadable registry with
  every engine snapshot, and each check reads the current one.
- **A mistyped assistant fee no longer spends the reviewed plan.** The signing
  endpoint consumed its single-use confirmation before checking the approval
  and fee, so one typo forced a fresh preview. Validation now runs before any
  signer is asked; a refused plan is put back with the reason on the page,
  while an actual sign or submit failure still spends it.
- **A kept assistant confirmation no longer reads as spent.** After a mistyped
  fee or approval the plan is put back, but the refusal page still said the
  confirmation had expired and the restore check could not tell whether it was
  kept. The page now states the confirmation stays valid only when the flow was
  actually restored, and names why when it could not be.
- **The fleet API says whether a bound signer backend is loaded.** Each node
  carried only the `backend/key` binding, so a monitor could not tell a usable
  binding from one whose backend was removed or replaced until signing failed.
  Fleet nodes now also carry `signer_backend_loaded`, label and kind from the
  live registry, and both OpenAPI and agent API docs describe them.
- **Two console edits of the signer registry can no longer lose one of them.**
  Adding, removing, reloading or rerouting a backend read the document and then
  swapped the opened registry without holding the registry lock across the file
  edit, so two simultaneous changes could both start from the same text and the
  second silently overwrite the first. Each edit now holds the write lock from
  the read through the swap, so concurrent changes queue instead of racing.
- **Console registry edits keep the comments they leave behind.** Removing a
  signer backend cut from its `[[backends]]` header to the next table, so a
  trailing note at the end of the document or a comment between tables was
  deleted with it, and changing a route dropped the inline comment on the route
  line. Removal now stops at the last key of the table and route replacement
  keeps its inline comment.
- **An agent can read the loaded signer backends and routes.** A copilot could
  see only the backend bound to its own node, so it could not say which backends
  are loaded, which serves the console or public relay route, or what a backend
  can sign. `get_signer_profiles` now lists each profile's id, label, kind,
  route roles, single key id and signing capabilities, with no path, endpoint
  or credential; a confined credential is refused.
- **An agent can name an installed runtime package to switch to.** The runtime
  history tool did not list the installed packages the node could switch to, so
  an agent could plan a rollback but had no package id for any other installed
  version. `get_runtime_history` now includes `compatible_installations` for the
  node's client and platform, with package id, label, version, digest, size,
  signature state, install time and whether that package is the current binding.
- **A mistyped submission confirmation no longer spends a reviewed plan.** The
  assistant signing step took its single-use confirmation before checking the
  transaction ID, signing digest or a stray `broadcast_txid` on a download
  request, so a typo cost the reviewed preview without signing anything. Those
  values are now checked before any signer is asked; on refusal the flow is
  restored and the page says the confirmation stays valid.
- **A mistyped preview field no longer discards the blank form.** The assistant
  preview handler took the pending form before validating the amount, address,
  candidate or delivery choice, so one invalid field returned a failure note
  with the form gone and forced the operator to start the transfer over. A
  failed preview now keeps the same form and nonce while the request is still
  valid, says the form was kept, and accepts a corrected submission.
- **A loaded signer backend without a signing identity read as ready.** A NeoOS
  service profile with no restricted signing identity could not dispatch any
  signing request, yet status, configuration, profiles, diagnosis and the
  assistant listed it as loaded with every capability. They now report whether
  a signing identity is ready: status says the signing identity is missing,
  agent fields carry `signing_ready`, diagnosis reports `signer_backend_ready`
  with a next check, and the chat and profile outputs gate capabilities on it.
- **The fleet API and signer pages say whether a backend can sign.** A bound
  backend that was loaded but lacked its restricted signing identity still read
  as usable in `/api/fleet`, on `/signer` and on `/signer/backends`. Fleet
  nodes now carry `signer_backend_ready`, the profiles table has a Ready column
  naming a missing signing identity, and both signer pages warn which loaded
  profiles cannot sign yet; the OpenAPI schema and agent API example name it.
- **Binding a node names a backend that cannot sign.** The node signer binding
  form, the node editor signer picker and the bound-backend summary listed a
  loaded NeoOS service without its restricted signing identity like any usable
  backend. Both pickers now mark those profiles `signing identity missing`, the
  node page appends it to the bound backend, and saving such a binding keeps the
  success flash while saying the node cannot sign until one is configured.
- **A NeoFS action whose event could not be written says so, and stops record
  once.** Starting, stopping or restarting a NeoFS service dropped a failed
  `neofs-health-changed` write and still answered success, and a stop wrote its
  entry twice (once in the action and once in the finish step). A failed write
  now appends the missing-entry note to the success or error answer while the
  process still changes state, and a stop records one entry.
- **A chat proposal binding a node to an unready signer says it cannot sign.**
  The assistant proposed switching a node to a loaded NeoOS backend without its
  restricted signing identity as an ordinary binding, so the operator confirmed
  it and only later found nothing could sign. The proposal text now names the
  missing restricted signing identity and states the node cannot sign until it
  is configured, matching the binding page and save flash.
- **A signature whose usage entry could not be recorded says so.** The node
  signer route dropped a failed `neo-wallet-profile-used` write, so a signed
  transaction or refusal could reach the caller with nothing in the journal and
  no note. The route now returns the missing-entry note: the signed report
  carries `signing_usage_recorded` and `signing_usage_error`, a refusal names it
  in its error, and a submitted transaction appends it to its result; the
  journal write is still logged.
- **An operator skill write or review names a journal entry it could not
  record.** Both handlers logged a failed audit write and still showed a plain
  success flash, so a skill could be written or enabled with no entry saying
  who did it. The flash now appends the missing-entry note while the skill
  state change still stands, and the error is still logged.
- **An unreadable RPC health history no longer announces a false change.** The
  observation pass folded a failed read of the previous RPC health row into
  no previous row, so a corrupt or unreadable history made the next healthy
  sample look like a transition and write an automatic RPC health entry. The
  read error now logs, the new sample is still recorded, and the transition
  check is skipped for that round.
- **An agent can read the workspace wallet profiles.** A copilot could see
  only the wallet profile id a node referenced, not whether the profile exists,
  how many accounts are encrypted, or which node leases it. `get_wallet_profiles`
  now lists every registered profile with its address, account counts, version,
  digest, validation and last-use times and current lease, with no source path
  or secret; a confined credential is refused.
- **An agent can sample the workspace's NeoFS monitors.** NeoFS services were
  visible to the operator and chat but not to Hermes, so a copilot could not
  tell a storage node that was ready from one whose metrics failed. The new
  `get_neofs_status` tool reports each registered endpoint's kind, port,
  lifecycle state, reachability, health, epoch and placement flags, naming a
  failed sample as unreachable with its error; a confined credential is refused.
- **An agent can read the runtime inventory and binary state.** A copilot could
  see compatible packages only for its own node client and never whether a
  recorded runtime binary was still on disk. `get_runtime_inventory` now lists
  every registered installation's client, version, digest, signature state,
  install time and live binary state (`on disk`, `missing on disk`, unreadable
  or not a regular file), with no host path; a confined credential is refused.
- **A block-cache change whose audit entry could not be written says so.**
  Setting or clearing the cache witness, starting or completing a historical
  recheck, and the recheck summary dropped a failed `block-cache-policy-changed`
  or `block-cache-reviewed` write while returning plain success. The witness
  change and both recheck answers now append the missing-entry note while the
  change still stands; background follow/replay/advance writes are logged.
- **An agent can read every managed private lab and its validator quorum.**
  Private labs and their validator-process condition were visible on the labs
  page but not to Hermes, so a copilot could not tell which network a lab
  belongs to or how many validators run. The new `get_private_labs` tool
  groups every managed lab by network magic with its member count, each
  member id, name, client, version, process status, duty, RPC and P2P ports
  and the quorum overview (configured, required, running, process margin,
  condition, samples); no process is changed, extra arguments are refused,
  and a confined credential is neither offered nor allowed to call it.
- **An agent can read every node registered in the workspace.** Hermes could
  inspect only the selected node, so a copilot could not answer which
  instances exist, what duties they carry or how the fleet is split. The new
  `get_workspace_nodes` tool lists every node with its recorded duty (null
  when none), client, version, process status, network, RPC/P2P/WebSocket
  ports, lab magic, grouping labels, stored health label (null when never
  observed), restart hold and runtime version pin, with no host path; extra
  arguments are refused and a confined credential is neither offered nor
  allowed to call it.
- **An agent could query a read route but not list them.** `query_read_route`,
  `verify_route_view` and `plan_route_handoff` all required a route name that
  no tool returned, so a copilot could not discover configured routes,
  their targets or their guards. The new `get_read_routes` tool lists every
  route with target and guard node ids and names, network id, genesis,
  checkpoint height, block hash and state root, and unresolved incident
  count without touching a process or a route; extra arguments are refused
  and a confined credential is neither offered nor allowed to call it.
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

## Released versions

The 4.4.0 and earlier release entries moved verbatim to
[docs/CHANGELOG-archive-2.md](CHANGELOG-archive-2.md), whose 4.0.0 and earlier
entries are in [docs/CHANGELOG-archive-legacy.md](CHANGELOG-archive-legacy.md).
