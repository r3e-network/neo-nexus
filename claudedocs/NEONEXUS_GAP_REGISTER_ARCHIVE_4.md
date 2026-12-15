# NeoNexus Gap Register — archive, fourth volume

Round-by-round closure entries moved verbatim from
[`NEONEXUS_GAP_REGISTER.md`](NEONEXUS_GAP_REGISTER.md) after the third volume
reached the maintenance-file line limit the source-quality gate enforces.
Nothing in this archive is open work; earlier closures stay in
[`NEONEXUS_GAP_REGISTER_ARCHIVE.md`](NEONEXUS_GAP_REGISTER_ARCHIVE.md),
[`NEONEXUS_GAP_REGISTER_ARCHIVE_2.md`](NEONEXUS_GAP_REGISTER_ARCHIVE_2.md) and
[`NEONEXUS_GAP_REGISTER_ARCHIVE_3.md`](NEONEXUS_GAP_REGISTER_ARCHIVE_3.md).

### Closed in the hundred and thirty-first round

* **A transaction intent path of the wrong kind was called missing.** The CLI
  transaction commands asked `is_file()` on the intent file, which is false for
  an absent file, a directory and an unreadable path alike, so pointing one at
  a folder asked for an existing file. `node_transaction_action` now calls the
  shared `ensure_existing_file`, which names absence, a path that is not a
  regular file and a failed inspection separately.
* **One test pins it**: a CLI test binds a signer to a node, passes a directory
  as the intent file to `--node-tx-preview-json` and requires the refusal to
  say it is not a regular file and never that it does not exist. Reverted, it
  fails.

### Closed in the hundred and thirtieth round

* **The backup page called an export path of the wrong kind no export yet.**
  The page asked `is_dir()` on `export/backup`, which is false both for an
  absent directory and for a file sitting there or a path whose metadata
  cannot be read, so a blocked export path read as a workspace never backed
  up. `ExportDirectoryState` in `src/web/pages/backup.rs` now separates
  missing, directory, not a directory and unreadable; only absence shows the
  no-export empty state, the other two name the wrong kind or the read error
  beside the path, and the restore panel stays available.
* **Two tests pin it**: a unit test injects a missing path, a directory, a file
  and a permission error into the classifier, and a web test writes a file at
  the export path and requires the page to name the wrong kind and never say
  no archive was generated. Reverted, that test fails.

### Closed in the hundred and twenty-ninth round

* **A workspace command called a directory or unreadable path a missing
  database.** Every workspace action asked `db_path.is_file()`, which is false
  for an absent path and equally for a directory, another kind or a failed
  metadata read; `ensure_workspace_database` and `ensure_existing_file` in
  `src/cli/actions.rs` now report absence, wrong kind and unreadable
  separately, and backup, reports, config export, api tokens, wallet import,
  drift, reconcile and `--validate-node-config` use them.
* **Two tests pin it**: a unit test injects a normal file, absence, a directory
  and a permission error into the shared check, and a CLI test passes a
  directory as the database to 13 commands and requires each to say it is not
  a regular file and never that it does not exist. Reverted, that test fails.

### Closed in the hundred and twenty-eighth round

* **A runtime record called a directory or unreadable path missing on disk.**
  The table badge, the two tile counts and the removal confirmation used
  `binary_path.is_file()`, which is false for an absent path and equally for a
  path of the wrong kind or a failed metadata read. `RuntimeBinaryState` and
  `RuntimeInstallation::binary_state` now separate present, missing, not a
  regular file (directory or other) and unreadable; the badge names the state,
  only present binaries count as installed, and the page adds a notice for
  records it could not confirm instead of calling them gone. The removal page
  says which case it found before the record is dropped.
* **Two tests pin it**: a unit test checks all four states including an injected
  permission error, and a web test records a runtime whose path is a directory
  and requires the page to say `path is a directory` and never missing on disk,
  and the confirmation page to explain the wrong kind. Reverted, the web test
  fails.

### Closed in the hundred and twenty-seventh round

* **A failed installation record left the published package on disk.** The
  upload job ran `install` and only then `upsert_plugin_installation`, so a
  failed write reported failure while the new tree stayed at `Plugins/<id>`
  and, over an existing plugin, the previous version was already gone.
  `publish_plugin_directory` now returns a `PublishedPlugin` that keeps the
  backup until `commit` succeeds; a failed `commit` removes the new tree,
  restores the previous package (or reports it is still at the backup path
  when it cannot) and `install_guarded` takes that commit callback. The upload
  job writes the row there.
* **Two tests pin it**: a domain test requires a failed commit with no
  previous package to leave nothing installed and one over an existing package
  to restore version one with no backup left, and a web test drops
  `plugin_installations`, uploads a second version and requires the job detail
  to name the failed record and the restored package while the file on disk is
  still version one. Reverted to the old implementation, the web test fails.

### Closed in the hundred and twenty-sixth round

* **A node started while a plugin package unpacked still received it.** The
  browser upload job re-read the node before hashing and unpacking the archive,
  and nothing checked it again until the staged tree replaced `Plugins/<id>`,
  so a node started in that window was written to. `PluginPackageManager`
  now exposes `install_guarded`, which runs a caller-supplied check once the
  package is staged and before the publish replaces anything, removes the
  staging tree and leaves the installed directory untouched when the check
  fails; the upload job re-reads the node there and refuses when it is no
  longer stopped and settled. `install` delegates with an always-ok guard.
* **Two tests pin it**: a domain test drives `install_guarded` over an existing
  package and requires a refused publish to keep version one, remove staging
  and allow a later guarded publish; a web test uploads an 801-file package,
  marks the node running once staging appears and requires the job to fail with
  `nothing was published`, no installation row and no `Plugins/RpcServer`.
  Reverted to the old implementation, the web test fails.

### Closed in the two hundredth round

* **The agent configuration tool did not report identity bindings or watches.**
  `get_node_config` showed labels, signer lease, hold and pin but not the
  node's inspection source, identity witness or identity watch list, so a
  copilot could not explain who verifies identity for this node. All three are
  now returned: the source and witness report configured state, chain magic and
  liveness, with the other instance's id and name hidden from a confined
  credential, and identity watches list duty and fingerprint; a failed read is
  an error and the tool description and agent API docs name the fields.
* **One web test pins it**: a node with both bindings and a watch is read
  through confined and operator callers; the confined answer hides the other
  instances' ids and names while the operator answer carries them. Reverted to
  hiding the fields, the test fails.

### Closed in the two hundred and first round

* **A held node whose crash could not be recorded kept its running row.** When
  the watchdog found an operator-held node crashed, it dropped a failed Error
  status write with `let _ =`: the row kept claiming to run and the journal
  mentioned only the hold. The skip entry now names the refused write and its
  reason, and a failed journal write is logged like other check failures.
* **One unit test pins it**: with a trigger refusing the Error transition, a
  held running node's skip entry carries both the hold reason and the refused
  write, and the row stays as it was. Reverted to ignoring the write, the test
  fails.

### Closed in the two hundred and second round

* **The fleet API omitted each node's runtime version and storage engine.**
  `/api/fleet` listed client, ports and guards but not the recorded runtime
  version or storage engine, so version dashboards could not read them from the
  inventory endpoint. Fleet nodes now carry `runtime_version` and
  `storage_engine`, and the OpenAPI schema describes both fields.
* **One web test pins it**: the fleet answer's runtime version and storage
  engine match the stored node record. Reverted to empty strings, the test
  fails.

### Closed in the two hundred and third round

* **Neither the agent configuration tool nor the fleet API reported a node's
  wallet binding.** Both showed the signer lease while the bound Neo N3 wallet
  profile id was invisible, so a copilot or script could not tell which wallet
  a node would load. `get_node_config` and `/api/fleet` nodes now carry
  `wallet_binding` (null when unbound), a failed read is an error or 500 rather
  than null, and the OpenAPI schema and agent API docs describe it.
* **Two web tests pin it**: confined and operator config answers carry the
  binding, fleet guarded and free nodes carry it or null, and dropping the
  wallet table fails the fleet answer with 500. Reverted to null, both fail.

### Closed in the two hundred and fourth round

* **The node monitoring panel reported an unreadable sample history as not
  enough history.** Its sample query used `unwrap_or_default()`, so a failed
  read rendered the "not enough sampled history yet" message as though no
  rounds existed. The panel now shows a warning naming the read failure and
  stating that it does not mean no samples were recorded.
* **One unit test pins it**: the chart helper renders the warning for an error
  and never the no-history message. Reverted to the old wording, the test
  fails.

### Closed in the two hundred and fifth round

* **A fleet health verdict that could not be stored vanished silently.** The
  observation loop discarded failed writes of a node's health verdict and of
  its timeline entry, so every page kept showing the previous verdict and
  judgement time as current. A write failure is now journalled once per node as
  `node-health-unrecorded` with the cause and what the console is still
  showing; a change whose timeline entry was refused says so on its change
  entry; the next successful write clears the flag. A failed transition prune
  is logged rather than dropped.
* **Three unit tests pin it**: a blocked verdict insert and a blocked refresh
  each journal one entry naming the cause (not once per round, and again after
  recovery), and a blocked timeline insert is named on the state change.
  Reverted to the swallowed writes, all three fail.

### Closed in the two hundred and sixth round

* **An unreadable sample history was judged as a node with no samples.** When
  the fleet history snapshot failed, the per-node fallback filtered failed
  reads out with `.ok()` and then judged those nodes from an empty window,
  replacing their stored verdict with one derived from missing rows. A node
  whose history cannot be read is now skipped for that round, its stored
  verdict is left alone, and the failure is journalled once per node as
  `node-history-unreadable` with its cause; it is judged again once readable.
* **One unit test pins it**: a corrupt sample row on one node while another
  node still loads leaves the first node's verdict and judgement time
  unchanged, the second judged, and one entry recorded. Reverted to the empty
  window, the test fails.

### Closed in the two hundred and seventh round

* **A failed launch whose status write was refused still looked like it was
  still starting.** The launch pipeline dropped failed `transition_node_status`
  writes when recording `Error`, restoring the prior status after an early
  refusal, or cleaning up a failed child. The returned failure message named
  only the original error while the row kept a lease nothing would release.
  Every such path now appends that the status write failed, its cause, and that
  the row may still show its old status.
* **Three unit tests pin it**: a missing runtime, a runtime that dies during
  startup and a launch refused before spawning each refuse the status write
  and require the message to name it while the row still says starting.
  Reverted to the ignored writes, all three fail.

### Closed in the two hundred and eighth round

* **The agent could not see the lifecycle budget the breaker enforces until it
  hit the refusal.** The instance page showed the counted actions of the last
  hour, but `get_node_status` omitted it. The status tool now reports
  `Lifecycle Budget: N/5`, matching the tool description and agent API
  reference, and says unknown with the journal read failure when the journal
  cannot be read instead of showing zero.
* **One web test pins it**: after five recorded lifecycle events the status
  reports `5/5`, and dropping the journal table reports unknown rather than
  `0/5`. Reverted to no budget line, the test fails.

### Closed in the two hundred and ninth round

* **The console journal command was fixed at twenty entries.** The assistant
  read twenty events with no count argument while the agent tool accepted 1 to
  100, so the newest entry an operator needed could be cut off. The command
  and its journal and English spellings now take the same 1 to 100 bound,
  refuse anything outside it with the range named, and the command help lists
  the counted form.
* **One web test pins it**: with 25 events the default shows the newest twenty,
  an explicit `事件记录 100` reaches the oldest, and `事件记录 101` is refused
  with the range. Reverted to a fixed twenty, the test fails.

### Closed in the two hundred and tenth round

* **The console log command stopped at two hundred lines.** The assistant
  refused more than 200 lines while the agent log tool accepted 1 to 500, so
  the same request succeeded or failed depending which entry asked. Both now
  read one shared constant and the console names 1 to 500 when asked for more.
* **One web test pins it**: asking for 500 lines returns log output and asking
  for 501 is refused with the 1 to 500 range. Reverted to the 200 bound, the
  test fails.

### Closed in the two hundred and eleventh round

* **A full or unavailable assistant conversation was reported as busy.** The
  submit handler mapped every failure to a 409 busy sentence, so a full
  64-session table or a failed store told the operator to refresh and retry a
  request that could not succeed. Only a busy conversation is now a conflict;
  other failures keep their status and message, and a missing session answers
  401 instead of busy.
* **Two tests pin it**: a unit test checks the busy, full and unavailable
  mappings, and a web test fills 64 sessions and requires the 503 full-table
  sentence instead of busy. Reverted to the conflict-only mapping, the web
  test fails.

### Closed in the two hundred and twelfth round

* **Agent action budgets counted by reading thousands of rows.** The lifecycle
  breaker and workspace export budget pulled up to 2,000 full event rows per
  kind and filtered the last hour in memory. A SQLite count over the kind and
  node indexes now returns the exact hourly total in one query without the row
  cap, exposed through the workspace query wrapper.
* **One repository test pins it**: kind, node and cutoff scoping match the
  replaced in-memory filter, including an exclusive cutoff and workspace-wide
  counting. Existing web budget tests cover the callers.

### Closed in the two hundred and thirteenth round

* **The watchdog tile reported old retries as still exhausted.** The lookup
  read the newest 200 `watchdog-exhausted` events, so a busier journal could
  push a node out, and a marker never cleared after the node was started or
  stopped. A SQL query now returns node ids whose exhaustion has no later
  start, restart or stop event, and only nodes still in Error are reported.
* **One repository test pins it**: a later start clears the marker, a new
  exhaustion reports it again, a manual stop drops it, and a later stop event
  clears it; breaking the clearing clause makes the test fail.

### Closed in the two hundred and fourteenth round

* **The journal filter forgot kinds older than the newest five hundred events.**
  Its kind dropdown was derived from the newest 500 rows, so after enough
  newer entries arrived an older event kind disappeared from the filter and
  looked as though it had never happened. The list now reads every distinct
  stored kind through SQLite and still fails the page when one cannot be
  decoded.
* **Two web tests pin it**: an older exhausted kind survives 501 newer events
  in the filter, and a corrupt stored kind still fails the filter instead of
  showing an empty list. Reverted to the 500-row query, the first test fails.

### Closed in the two hundred and fifteenth round

* **Node detail panels hid why a check could not be read.** The health tab
  identity patrol and consensus witness notes and the runtime switch panel
  fleet schedule note dropped the error, so a failed store looked like a
  missing feature. They now carry the cause, and the identity and witness
  notes state that a failed read does not mean no record exists.
* **One web test pins it**: with workspace_settings dropped, the page names the
  failed table in the schedule, identity and witness notes. Reverted to the
  bare messages, the test fails.

### Closed in the two hundred and sixteenth round

* **The CLI log command silently clamped its line count.** `--node-logs`
  turned a request for 99999 lines or 0 lines into 2000 or 1 without saying
  so, so a script read the result as the window it asked for. Out-of-range
  values are now refused with the accepted 1 to 2000 range, matching the agent
  and console surfaces.
* **One CLI unit test pins it**: zero, 2001 and 99999 lines are refused with
  the range in the message, while 10 still returns the redacted tail.

### Closed in the two hundred and seventeenth round

* **Nine agent tools were missing from the protocol reference.** The catalogue
  offered guarded route, replica, consensus and chain-dispute tools that
  `docs/AGENT_API.md` did not name, so an operator reading the contract could
  not know they exist. All nine are now documented in the inspection table.
* **One parity test pins it**: every tool in the offered catalogue must be
  named in the reference; dropping one row fails the test.

### Closed in the two hundred and eighteenth round

* **A minted or rotated caller token disappeared when the inventory read failed.**
  `closed_page` replaced the whole signer page on an inventory failure and
  dropped the one-time token, while the success flash still announced the
  change; after a rotation the previous token was already dead. The failure
  page now renders the token and its shown-once notice beside the read error.
* **One web test pins it**: with every inventory route refused, create and rotate
  still return the new token with `no-store`; reverting the call fails the test.

### Closed in the two hundred and nineteenth round

* **A local wallet password changed after startup was accepted for native
  node configuration.** `native_service_wallet` re-read the password file and
  returned it without proving it still unlocked the pinned NEP-6 account, so a
  wrong or stale password was written into a node's config and only failed
  when the node started; the neo-rs path already re-decrypted and compared the
  key. Both paths now decrypt the pinned account and require the same key,
  and the password must not contain a character a node config cannot carry.
* **One unit test pins it**: after the password file is changed the handoff is
  refused with the reason; restoring the password makes it succeed again.

### Closed in the two hundred and twentieth round

* **A Neo X mempool probe failed instead of asking txpool_status.** When
  eth_getBlockTransactionCountByNumber answered null or a value that was not a
  count, the probe returned Unexpected and never tried txpool_status, while the
  Neo N3 path already fell back for an unreadable detailed reply. Both a failed
  call and an unreadable reply now reach the fallback.
* **One unit test pins it**: a stub node answering the pending count with null
  and txpool_status with 500 pending and 200 queued reports 700 and elevated;
  reverting the fallback fails the probe.

### Closed in the two hundred and twenty-first round

* **Wallet verification ignored warnings and never refreshed its timestamp.**
  `verify_wallet_profile` stored nothing after a successful re-validation, so
  the profile kept its import time as the verified time, and a file with only
  warnings was answered as all checks passed while import listed them. A
  successful verify now stores the fresh validation time (keeping the last-used
  time) and names each warning; a failed store is reported instead of success.
* **One web test pins it**: a wallet with an uncommon version imported and
  verified reports the warning, does not claim all checks passed, refreshes the
  verified time and keeps the stored last-used time; reverting the handler fails.

### Closed in the two hundred and twenty-second round

* **The CLI wallet import bypassed the console path rule.**
  `--import-wallet-profile` called the profile loader with the raw argument,
  accepting a wallet outside the workspace database directory and storing a
  relative or external path, which the console's verify then refused. Both
  surfaces now resolve through one shared function requiring the file under
  the workspace and storing the canonical path.
* **One CLI unit test pins it**: a wallet in another directory is refused with
  the rule and stores nothing; a wallet inside the workspace is stored as its
  canonical path.
* **One web unit test follows the moved helper**: the unresolved-path message is
  now tested at the shared wallet module.

### Closed in the two hundred and twenty-third round

* **Mempool capacity use counted an unread unverified depth as zero.** The
  derivation used `unwrap_or(0)` when the unverified count had never been
  sampled, so a pool whose reply carried only verified transactions showed a
  percentage computed from half the pool; the ratio now requires both counts
  and stays unknown until both are sampled.
* **One unit test pins it**: a sample with capacity and verified count but an
  unread unverified count derives no utilisation; reverting to zero fails it.

### Closed in the two hundred and twenty-fourth round

* **Role changes and private lab exports ignored a failed journal write.**
  Both wrote their audit event with `let _ =`, so a duty change or launch-pack
  export whose journal insert failed still answered with plain success and
  left no entry behind. The role change now warns in its banner and the export
  answer names the missing entry; both log the failure.
* **Two web tests pin it**: with a trigger refusing journal writes, a role
  change flashes a warning naming the journal while the duty still changes, and
  an export answer names the missing journal entry.

### Closed in the two hundred and twenty-fifth round

* **A backup carrying an unknown non-empty duty restored the node as no duty.**
  `restored_node` folded a role it could not parse into `None`, so a validator
  came back as a relay, an existing duty on the target node was cleared, and
  the summary reported zero duties. A non-empty role this build cannot name now
  fails validation with the node and value named; absent or empty roles still
  restore as no duty.
* **One domain test pins it**: an archive whose role is replaced with an
  unknown value is refused with the node id and the value, and writes nothing;
  reverting to the fold imports it with zero duties.

### Closed in the two hundred and twenty-sixth round

* **An archive replaced between review and confirmation was imported anyway.**
  The restore review page carried only the archive path and the confirmation
  handler re-read that path and imported it, so another archive written there
  after review was applied under the earlier approval. The review now embeds
  the archive SHA-256 and size, and a confirmation whose fingerprint does not
  match the file at that path (or is missing) is refused and redrawn.
* **One web test pins it**: a second workspace archive copied over the path
  after review is refused with the changed-archive message and imports nothing;
  skipping the comparison imports it instead.

### Closed in the two hundred and twenty-seventh round

* **Federation and snapshot pages misreported filtered-empty and polling state.**
  A filter that matched nothing rendered the unconfigured empty state on both
  pages; the peer removal review looked only at the peer switch and promised
  polling while the federation monitor was off; probe history showed 12 rows
  without saying older probes exist; and an out-of-range federation interval
  was clamped to 30 or 7200 while reporting success. Filtered-empty states now
  name the filters, removal reads the monitor policy, probe history notes its
  window, and the interval is validated before saving.
* **Four tests pin it**: filtered-empty table states for both pages, the
  polling description with the monitor off, and a web test refusing 5 and 99999
  seconds without changing the stored 120.

### Closed in the two hundred and twenty-eighth round

* **Backup, snapshot and log actions swallowed a failed journal write.** The
  backup export, import and validation handlers, the snapshot save, cache,
  verify and removal handlers, and both log-clearing handlers wrote their
  audit event with the result discarded, so a failed insert still answered
  with plain success. Each now logs the error and appends the missing entry
  to its web flash; `--import-backup` reports it in its text warning and the
  JSON report carries an optional `journal_warning`.
* **Two tests pin it**: with a trigger refusing journal writes, a web test
  covers backup export, snapshot save and removal and log clearing, and a CLI
  test covers both text and JSON import output.

### Closed in the two hundred and twenty-ninth round

* **Duplicate events inside one archive restored only once.** The event restore
  checked whether any matching row existed before each insert, so the first
  occurrence inserted during the same restore made the second look already
  present; the second was skipped and the restored count was short. The restore
  now counts pre-existing matches before inserting and consumes one match per
  archived occurrence, so archive duplicates restore and a re-import adds none.
* **One repository test pins it**: restoring two identical events inserts both
  and a second restore of the same pair adds nothing; checking existence per
  insert restores only one.

### Closed in the two hundred and thirtieth round

* **Integrity checks ignored an index predicate and expression columns.**
  `table_index_specs` compared only uniqueness and ordered column names, so an
  index recreated with the same name and columns but without its `WHERE`
  predicate (or with a changed expression) still satisfied the reference.
  The normalized `sqlite_master.sql` definition is now part of the index spec
  on both sides, so a rewritten partial or expression index is reported missing.
* **One unit test pins it**: dropping `active_upgrade_by_network` and recreating
  it without `WHERE pending=1` makes the integrity check report the index
  missing; comparing only the first two fields still reports it present.

### Closed in the two hundred and thirty-first round

* **The chat log command reported missing, empty and windowless logs as zero
  matches.** It rendered the 64 KiB snapshot without checking whether the file
  existed, was empty or held no complete line, and read failures lost their
  cause. Each case now has its own sentence, a truncated file states that only
  its tail was searched, and a read error names the error.
* **One web test pins it**: a node with no log, an empty log, a 70 KB line with
  no newline and a truncated log each answer distinctly; collapsing the checks
  back to the old output fails the test.

### Closed in the two hundred and thirty-second round

* **Confirmed assistant changes swallowed a failed journal write.** Creating a
  node, toggling a NeoFS monitor and applying a node-scoped change wrote their
  audit event with the result discarded, so a failed insert still read as an
  ordinary confirmed change. Each now logs the error and appends a note that
  the change took effect but the audit event could not be recorded.
* **One web test pins it**: with a trigger refusing journal writes, confirming
  a plugin change still applies the plugin state and the reply names the
  missing audit event; returning the bare message fails the test.

### Closed in the two hundred and thirty-third round

* **Version comparison dropped malformed and overflowing core components.**
  `core_numbers` split on non-digits and discarded parts that failed to parse,
  so `1.x.3` compared as `1.3` and `1.99999999999999999999.0` as `1.0`,
  reversing upgrade decisions. The core is now parsed as dotted numeric parts
  and a version with a non-numeric or overflowing part falls back to text
  comparison instead of a silently shortened number.
* **Two unit tests pin it**: malformed and overflowing components compare as
  text rather than shorter numbers, while normal dotted versions, leading `v`,
  prereleases and build metadata keep SemVer ordering.

### Closed in the two hundred and thirty-fourth round

* **An empty workspace was scored 100/100 and called launch-ready.** With no
  nodes registered `evaluate_fleet` returned score 100, `readiness_status`
  returned `ready`, and the home readiness panel, operations page and text,
  CLI readiness output and exported report all claimed every node passed.
  An empty fleet now has `evaluated() == false`, score 0, CLI text/JSON and the
  report text say not evaluated / `unrated`, and pages show no verdict; the
  public `/ready` probe still answers `ready` because an empty workspace can serve.
* **Two tests pin it**: a fresh workspace home and operations pages show not
  evaluated without 100/100 or launch-ready claims, and CLI text/JSON report
  `unrated` with `score: not evaluated`; treating an empty fleet as evaluated
  with score 100 fails both.

### Closed in the two hundred and thirty-fifth round

* **An N3 receipt turned a failed application-log read into success.**
  `getapplicationlog` errors were discarded with `.ok()`; the receipt then fell
  back to the transaction's own `vmstate` without the log consistency checks
  (reporting execution success), or showed a generic missing-result line. The
  read failure is now named in the receipt and no result is inferred from
  unverified data; a present log keeps its consistency checks.
* **One web test pins it**: a stub node returns `getrawtransaction` with
  `vmstate` HALT and an error for `getapplicationlog`; the reply says the log
  could not be read and does not claim success, while the old fallback fails.

### Closed in the two hundred and thirty-sixth round

* **Plugin and runtime actions swallowed a failed journal write.** Plugin
  toggle, package removal and install, runtime catalogue save/delete and
  installation removal wrote their audit event with `let _ =`, so a failed
  insert still answered with plain success. Each now logs the error and appends
  the missing entry to its flash or answer; a failed catalog load-time mark now
  logs a warning, and runtime installation appends the note to its answer.
* **One web test pins it**: with a trigger refusing journal writes, a plugin
  toggle and a runtime catalogue save and delete still take effect and their
  flashes name the missing journal entry; ignoring the errors fails the test.

### Closed in the two hundred and thirty-seventh round

* **Distinct runtime versions could overwrite each other on disk.** The install
  directory used `safe_fragment(version)`, which lowercases and drops
  punctuation, so `1.0.0-RC1` and `1.0.0-rc1` (or differently punctuated
  package ids) resolved to one path; the second install silently replaced the
  first binary while both records stayed registered. The version directory now
  appends a 12-hex digest of the exact package id and version, keeping distinct
  releases side by side while a reinstall of the same release stays stable.
* **One domain test pins it**: installing the two case-different versions from
  different sources keeps both binaries with their own bytes; the old path
  collides and overwrites the first.

### Closed in the two hundred and thirty-eighth round

* **A failed manifest write left the new runtime binary in place.** `install`
  moved the verified binary over the previous one and then wrote
  `runtime-install.json`; when that write failed it reported a failed install
  while the new binary had already replaced the old one under a manifest naming
  the old hash or none at all. The manifest is now written to a staging file
  and moved into place, the previous binary is set aside until the manifest
  succeeds, and a failure removes the new binary, restores the old one and
  names whether the restore worked (or where the backup still is); the backup
  is discarded once the install succeeds.
* **One domain test pins it**: an install over an existing binary whose manifest
  path is a directory fails naming the manifest and the restore, keeps the
  first binary with its own bytes and leaves no staging files behind. Reverted
  to the direct write, the check on the binary bytes fails.

### Closed in the two hundred and thirty-ninth round

* **CLI node actions swallowed a failed journal write.** Starting, restarting
  and stopping a node, holding and releasing watchdog restarts, and the local
  `--node-rpc-json` query wrote their audit entry with `let _ =`, so a refused
  insert still produced a plain success answer with nothing in the journal to
  show the action happened. Each now logs the error and appends the missing
  entry to its text answer (a warning line on stderr for the JSON query) while
  keeping the action outcome and exit code.
* **Two unit tests pin it**: with a trigger refusing inserts into
  `runtime_events`, hold and release report the warning and still change the
  hold state, and a stub node starts and stops with the warning beside its
  outcome. Reverted to the discarded write, the hold test fails on the missing
  warning.

### Closed in the two hundred and fortieth round

* **Wallet and config export actions swallowed a failed journal write.**
  Importing a wallet profile, deleting one and exporting every node config
  recorded their audit event with `let _ =`, so a refused insert still showed
  a plain success flash with nothing in the journal. Each now logs the error
  and appends the missing entry to its flash while keeping the completed
  action.
* **One web test pins it**: with a trigger refusing `runtime_events` inserts,
  the import, delete and config export flashes all name the missing entry and
  the profile is still imported then deleted. Reverted to the discarded write,
  the delete flash assertion fails.

### Closed in the two hundred and forty-first round

* **Federation server changes swallowed a failed journal write.** Creating,
  updating, toggling and deleting a federation server recorded their audit
  event with `let _ =`, so a refused insert still showed a plain success flash
  with nothing in the journal. Each now logs the error and appends the missing
  entry to its flash while keeping the completed change.
* **One web test pins it**: with a trigger refusing `runtime_events` inserts,
  create, toggle, update and delete all name the missing entry and each change
  takes effect, leaving the list empty after the deletion. Reverted to
  dropping the note, the create flash assertion fails.

### Closed in the two hundred and forty-second round

* **The first monitor reading showed an unmeasured CPU percentage.** A cold
  page served before the first supervision tick built its snapshot from one
  `sysinfo` refresh; a single refresh only establishes a baseline, so the CPU
  figure was the since-boot average on Linux and zero on macOS. The store now
  takes its first reading through `MetricsCollector::refresh_settled`, two
  readings a minimum interval apart, the same settle the one-shot CLI sampler
  already used; later readings still come from the supervision tick.
* **One unit test pins it**: a collector reading counter shows the first store
  snapshot took two host readings rather than one. Reverted to a single
  refresh, the counter reads one and the test fails.

### Closed in the two hundred and forty-third round

* **A transaction submission outcome that could not be journaled vanished.**
  `submit_verified` required the pre-submit approval entry but discarded the
  result of the outcome entry written after the node answered, so a refused
  insert left the accepted, refused or unknown result unrecorded behind a
  plain answer. The reply now logs the failure and appends the missing entry
  while keeping the node outcome and the guidance to check the receipt.
* **One unit test pins it**: with a trigger that refuses every insert except
  the approval, the refusal reply names the missing entry and the journal
  holds only the approval. Reverted to the discarded write, the reply lacks
  the warning and the test fails.

### Closed in the two hundred and forty-fourth round

* **Hermes tool answers swallowed a failed journal write.** Restart, start,
  stop, safety snapshot, smoke test and the node RPC query recorded their
  attribution or console entry with `let _ =`, and the healing, restart-hold,
  rate-limit and export-budget refusals did the same, so a refused insert
  left the action or refusal with no audit trail while the model and operator
  saw a plain answer. Each now logs the failure and appends the missing entry
  to the tool text or JSON error message while keeping the outcome.
* **One web test pins it**: with a trigger refusing `runtime_events` inserts,
  a healing refusal still answers forbidden and a safety snapshot still
  reports success, and both answers name the missing entry. Reverted to the
  discarded writes, the refusal lacks the warning and the test fails.

### Closed in the two hundred and forty-fifth round

* **Node control actions on the web swallowed a failed journal write.** The
  single and batch smoke sweeps, the restart hold toggle, runtime rebind,
  per-node runtime preparation, grouping label saves and network updates
  recorded their audit event with `let _ =`, so a refused insert still showed
  a plain success flash with nothing in the journal. Each now logs the error
  and appends the missing entry to its flash while keeping the completed
  action.
* **One web test pins it**: with a trigger refusing `runtime_events` inserts,
  label saving, the restart hold, a network update and a smoke sweep all
  complete and name the missing entry in their flashes. Replaced by a helper
  that returns nothing, the label flash assertion fails.

### Closed in the two hundred and forty-sixth round

* **Access key, settings and operations actions swallowed a failed journal
  write.** Creating and deleting an API token, saving the watchdog, RPC health
  monitor and federation monitor policies and operations actions routed
  through the shared journal helper recorded their audit event with
  `let _ =`, so a refused insert still produced an ordinary answer. Each now
  logs the failure and names the missing entry in the page, flash or error
  banner while keeping the completed action.
* **One web test pins it**: with a trigger refusing `runtime_events` inserts,
  access key creation still shows the secret, deletion completes, the watchdog
  policy saves and the integrity check runs, and each answer names the missing
  entry. Reverted to dropping the policy note, the watchdog flash fails.

### Closed in the two hundred and forty-seventh round

* **Node binding and detail actions swallowed a failed journal write.** Signer
  and wallet binding saves, the autonomous-healing toggle, Hermes token
  provisioning and the node page RPC console recorded their audit event with
  `let _ =`, so a refused insert still produced an ordinary answer. Each now
  logs the failure and names the missing entry in its flash or a page notice
  while keeping the completed action and the one-time secret.
* **One web test pins it**: with a trigger refusing `runtime_events` inserts,
  both bindings clear, the healing grant flips, token provisioning still shows
  its page and the console still answers, and each response names the missing
  entry. Reverted to dropping the signer note, the signer flash fails.

### Closed in the two hundred and forty-eighth round

* **The node editor swallowed a failed journal write.** Creating or editing a
  node recorded its `node-created` / `node-updated` event with `let _ =`, so a
  refused insert still flashed a clean success even though the registration
  left no audit trail. Both paths now log the failure and append the missing
  entry to the flash, which still reports the saved node and any settings the
  editor could not apply.
* **One web test pins it**: with a trigger refusing `runtime_events` inserts,
  the create and edit forms still save the node and its port change and both
  flashes name the missing entry. Reverted to returning nothing from the
  journal helper, the create flash assertion fails.

### Closed in the two hundred and forty-ninth round

* **The neox-rs config header named neither the WebSocket listener nor the API
  namespaces.** The launch plan already passes `--http.api` and, when a ws
  port is configured, `--ws`, `--ws.addr`, `--ws.port` and `--ws.api`, but the
  header comment in the managed config listed only HTTP and P2P, so an operator
  reading the file could not tell what would listen. The header now names the
  API namespaces and the WebSocket flags exactly as the launch plan passes
  them, and omits them when no ws port is configured. The register note that
  G23 still lacks reth WebSocket/API flags was corrected: what remains is empty
  peer lists and no peer field on a node.
* **One unit test pins it**: a node with a ws port renders the ws flag and both
  API lists, and one without renders none. Reverted to omitting the ws lines,
  the test fails.

### Closed in the two hundred and fiftieth round

* **Event journal export and release verification swallowed a failed journal
  write.** Exporting the journal recorded its own `event-journal-exported`
  entry with `let _ =`, so a refused insert left no trace that a copy of the
  audit trail had been taken; the release package verifier did the same for
  `release-package-verified`. An export now logs the failure and, when the
  audit write fails, adds an `X-NeoNexus-Journal-Warning` response header (or
  appends the note to the failure body); a verified package page prepends a
  warning notice naming the missing entry.
* **One web test pins it**: with a trigger refusing `runtime_events` inserts,
  the export still returns the JSON archive with the warning header and the
  release verification still reports what it found beside the notice. Removed
  from the export response, the header assertion fails.

### Closed in the two hundred and fifty-first round

* **The instance list silently ignored filter values it could not decode.**
  `/nodes?status=paused`, an unknown network or an unknown client parsed to
  `None`, which the filters treated as no filter, so the page listed the
  whole fleet under a URL that claimed a filter. Each filter is now decoded
  first: an unknown value produces a warning naming the accepted choices and
  the list shows no instance until it is cleared, while a valid filter still
  narrows the fleet.
* **One web test pins it**: unknown status, client and network queries each
  warn and hide the registered node, and a valid network filter still lists
  it. With the notice removed, the warning assertion fails.

### Closed in the two hundred and fifty-second round

* **The CLI event journal export left no mark in the audit trail.** The Web
  export recorded `event-journal-exported` for both outcomes after it was
  fixed, but `--export-event-journal` still wrote its report files and
  returned without journalling. The CLI now records the export (exported and
  matched counts with the JSON path) once the files are written, records a
  failed export with its error, and when the journal write itself fails it
  appends the missing entry to the output or names it in the returned error
  while keeping the report files.
* **Two unit tests pin it**: the existing export test requires the journal
  entry to exist after a successful run, and a new test under a trigger
  refusing `runtime_events` inserts requires both report files and the warning
  line. Reverted to the plain return, the warning assertion fails.

### Closed in the two hundred and fifty-third round

* **Supervision node start, stop and failed start swallowed a failed journal
  write.** `launch_node`, `stop_node` and `operator_launch` recorded their
  `node-started`, `node-restarted`, `node-stopped` and `node-start-failed`
  events through `EngineState::journal`, whose failed write was dropped, so a
  node page flash reported a launched, stopped or refused node with nothing in
  the journal and no hint the entry was missing. A new `journal_note` helper
  logs the failure and answers the note those callers append to their returned
  message or error, which still carries the action outcome.
* **One web test pins it**: with a trigger refusing `runtime_events` inserts,
  starting and stopping a stub node and a refused start with a missing binary
  all behave the same and their flashes name the missing entry. Reverted to
  returning nothing from the helper, the start flash assertion fails.

### Closed in the two hundred and fifty-fourth round

* **CLI workspace report commands left no audit entry.**
  `--workspace-integrity` (text and JSON), `--export-support-bundle` (text and
  JSON) and `--export-readiness-report` produced the same artifacts as the Web
  operations buttons but never recorded `workspace-integrity-checked`,
  `support-bundle-exported` or `workspace-readiness-report-exported`. Each now
  records its event once the artifact exists, and a failed journal write is
  named as a warning line in text output or on stderr for JSON output while
  the report files remain. A shared `journal_cli_event` helper keeps the
  wording consistent with the event journal export.
* **One unit test pins it**: a fresh workspace journals the three success runs,
  then a trigger refusing `runtime_events` inserts requires each command to
  keep its report files and name the missing entry. Reverted to dropping the
  write, the integrity journal assertion fails.

### Closed in the two hundred and fifty-fifth round

* **CLI config export and reconcile left no audit entry.** The Web config page
  records `config-exported` when it exports every node config and
  `config-applied` when a drifted config is reconciled, while
  `--export-node-configs` (text and JSON) and `--reconcile-node-config` (text
  and JSON) wrote the same files and recorded nothing. Both now record their
  event with the same wording as the console, and a failed journal write is
  named in text output or on stderr for JSON while the files stay written.
* **One unit test pins it**: a workspace with a node and its managed config
  checks the export and reconcile success entries, then under a trigger
  refusing `runtime_events` inserts requires both commands to keep their files
  and name the missing entry. Reverted to dropping the write, the export
  journal assertion fails.

### Closed in the two hundred and fifty-sixth round

* **CLI backup export left no audit entry.** The Web backup button recorded
  `backup-exported` after writing an archive while `--export-backup` and
  `--export-backup-json` wrote the same archive and recorded nothing. Both now
  record the export with its node count, bytes written and path, and when the
  journal write fails they name the missing entry in the text output or on
  stderr for JSON while the archive stays written.
* **Two unit tests pin it**: the existing export test requires the journal
  entry to exist, and a new test under a trigger refusing `runtime_events`
  inserts requires the archive and the warning line for text and a valid JSON
  report for JSON. Reverted to dropping the write, the warning assertion fails.

### Closed in the two hundred and fifty-seventh round

* **CLI wallet import and runtime rebind left no audit entry.** The Web wallet
  import records `neo-wallet-profile-imported` and the Web runtime rebind
  records `node-updated`, while `--import-wallet-profile` and
  `--node-rebind-runtime` applied the same workspace changes and recorded
  nothing. Both now record their event with the same wording as the console,
  and when the journal write fails they name the missing entry in their text
  output while keeping the stored profile or rebound runtime.
* **Two unit tests pin it**: the existing success tests require each journal
  entry to exist, and two new tests under a trigger refusing `runtime_events`
  inserts require the stored change and the warning line. Reverted to dropping
  the write, the wallet import warning assertion fails.

### Closed in the two hundred and fifty-eighth round

* **CLI API token management left no audit entry.** The Web settings page
  records `api-token-created` and `api-token-deleted`, while
  `--create-api-token` and `--revoke-api-token` minted or revoked the same
  credentials and recorded nothing. Both now record their event with the
  console wording, and when the journal write fails they name the missing
  entry in their output while still printing the one-time secret or reporting
  the revocation.
* **Two unit tests pin it**: the existing lifecycle test requires both journal
  entries to exist, and a new test under a trigger refusing `runtime_events`
  inserts requires the token to be created and revoked with the warning line.
  Reverted to dropping the write, the create warning assertion fails.

### Closed in the two hundred and fifty-ninth round

* **A refused journal write silenced the watchdog policy outage notice.** The
  supervision loop marked the read failure as reported before writing the
  `watchdog-policy-unreadable` entry, so when the insert itself failed the
  warning was never retried during the whole outage and the journal held no
  trace of it. The loop now keeps a separate recorded flag, logs the failed
  write, and retries the entry on later ticks until it succeeds, still writing
  only one entry per outage and resetting on recovery.
* **One unit test pins it**: a loop state under a trigger refusing
  `runtime_events` inserts records nothing, then after dropping the trigger a
  second call writes exactly one outage entry and a third write no duplicate.
  Marking the failure as recorded on the failed insert, the retry assertion
  fails.

### Closed in the two hundred and sixtieth round

* **A rejected verified replica lost the record that it was rejected.** When
  the replica build failed, the `replica-rejected` warning write was dropped
  with `let _`, so an operator whose journal refused the insert saw only the
  build error and could not tell the rejection was never recorded. The error
  returned by `Replica::execute` now keeps the original refusal and appends
  that the audit entry could not be recorded, while the replica stays
  unpublished either way.
* **One unit test pins it**: under a trigger rejecting `runtime_events`
  inserts, `execute` on an installation with a missing binary names the
  journal failure and the trigger message; after dropping the trigger the
  same call returns the baseline error and records `replica-rejected`.
  Dropping the write again, the naming assertion fails.

### Closed in the two hundred and sixty-first round

* **Signer backends could not be added from the console, and the registry was
  read only at startup.** `/signer/backends` now lists the loaded profiles,
  appends a validated local-wallet, local-signer or NeoOS service profile to the
  registry document the workbench was started with (keeping the rest of the
  file as written), reloads it in place without a restart, and journals
  `signer-backend-registered` or names a failed journal write in the flash. A
  document that no longer parses or opens is refused on reload and the loaded
  registry stays; a duplicate id or fields from another backend family are
  refused without touching the file.
* **Two tests pin it**: a state unit test registers, refuses a duplicate, keeps
  the loaded registry across a broken reload and swaps in a repaired document;
  a web test walks the page, a refused journal write, a mismatched field, a
  duplicate, a broken reload and a repaired reload, then checks the journal.

### Closed in the two hundred and sixty-second round

* **A stopped row whose dead pid could not be cleared was left that way.** When
  a process exited after a stop request and the write clearing its recorded pid
  failed, the transition result was dropped with `let _`: the row still named a
  dead process, and a peer sharing its signer binding could be refused a
  launch on that stale pid. A warning entry now names the refused clear and
  why, the row is queued, and every sweep retries the clear until it lands or
  another controller moves the row on.
* **One unit test pins it**: a real child exits after its row was marked
  stopped under a trigger refusing the pid clear; the warning names the
  trigger and the row keeps its pid, then dropping the trigger lets the next
  sweep clear it. Reverted to no retry, the final assertion fails.

### Closed in the two hundred and sixty-third round

* **A signer backend profile could be added to the registry but never removed
  from the console.** The profile list on `/signer/backends` now links each
  backend to a confirmation page that names the table being cut out, and the
  removal refuses console and relay routes, backends still bound by a node and
  the last declared backend. The matching `[[backends]]` table is removed
  while every other comment and table stays, the registry swaps in without a
  restart, and `signer-backend-removed` is journalled or a failed write is
  named in the flash.
* **Two tests pin it**: a state unit test removes one backend, checks the
  comment survives, refuses the last and an unknown id; a web test follows the
  confirmation page, a bound-node refusal, a refused journal write, the last
  backend refusal, an unknown backend and a clean removal.

### Closed in the two hundred and sixty-fourth round

* **An agent could see a signer lease without knowing whether the backend
  exists here.** `get_node_config` returned only the bound backend id and key
  id, so a copilot could not tell a usable binding from one whose backend was
  removed or superseded in the registry, nor what the backend may sign. The
  lease now carries `backend_loaded`, its label, kind and the Neo N3/Neo X
  signing capabilities, and tracks a live registry reload; the tool
  description and the agent API reference name the fields.
* **One web test pins it**: a bound local-signer lease reports loaded with its
  kind and capabilities, then reports not loaded after the document reloads a
  different backend. Hardcoding loaded true, the second assertion fails.

### Closed in the two hundred and sixty-fifth round

* **A startup recovery whose summary could not be journalled lost the record.**
  `reconcile_startup` settled stale runtime rows and then dropped the failed
  `runtime-recovered` insert with `let _`, so a workspace whose journal was
  briefly refusing writes showed no trace of the recovery. It now returns the
  refused summary, the engine hands it to the supervision loop, and each tick
  retries the entry until the journal accepts it, then stops without a
  duplicate.
* **One unit test pins it**: under a trigger refusing `runtime_events`, the
  recovery settles the stale row and returns the pending summary; while the
  trigger stands it stays pending with no entry, then dropping the trigger
  writes exactly one entry and further ticks add none. Dropping the pending
  entry on failure, the assertion fails.

### Closed in the two hundred and sixty-sixth round

* **Agent status and diagnosis did not say a bound signer backend was missing.**
  `get_node_status` printed only the backend and key ids, and `diagnose_node`
  carried only whether a signer was bound, so a copilot could see an unusable
  binding as present without noticing the backend was not loaded in this
  workbench. The status line now names the backend kind when loaded or says it
  is not loaded, diagnosis reports `signer_backend_loaded` and adds a next
  check naming the backend when it is missing, and both follow a live reload.
* **One web test pins it**: with the bound backend removed from the reloaded
  registry, status names it not loaded and diagnosis reports false with the next
  check; restoring the registry flips both to loaded and true. Hardcoding the
  diagnostic flag true, the assertion fails.

### Closed in the two hundred and sixty-seventh round

* **A hosted NeoFS shutdown whose event could not be written was silent.**
  `shutdown_owned` stopped the service, removed its slot and then dropped the
  failed `neofs-health-changed` insert with `let _`, so the shutdown could
  report success while the journal held no entry saying the service stopped.
  The refusal is now collected into the shutdown failure list, naming the
  service id and the write error while the process stays stopped.
* **One web test pins it**: a hosted NeoFS service is started, a trigger
  refuses `runtime_events` inserts, and `shutdown_owned` returns an error
  naming the service, the unrecorded event and the trigger while the service
  is no longer managed. Dropping the failure, the error assertion fails.

### Closed in the two hundred and sixty-eighth round

* **Creating a private lab dropped a failed materialized event.** The
  repository helper wrote `private-network-materialized` and discarded the
  error with `let _`, so a page whose journal refused the insert showed a
  green success flash with no trace of the new network. A journalled helper
  now answers the warning while the lab and its members stay created, and the
  lab page appends it to both its success message and its failed-operation
  message; the old helper logs the refusal.
* **One web test pins it**: with a trigger refusing only
  `private-network-materialized`, creating a one-validator lab still starts
  the member, reports success, names the unrecorded event and trigger in the
  flash and leaves no materialized event. Discarding the note, the assertion
  fails.
