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

### Closed in the two hundred and sixty-ninth round

* **A live-pair refusal whose critical block-cache entry could not be written
  lost the record.** The historical backfill path wrote
  `block-cache-reviewed` with critical severity inside an error observer and
  discarded the write result, so a journal refusal left the operator seeing
  only the refusal. The refusal is now recorded through a helper that keeps
  the original refusal text and appends that the audit entry could not be
  recorded when the journal refuses it, while the batch stays refused.
* **One unit test pins it**: a live-pair refusal writes a critical event named
  for the node when the journal accepts it, keeps its typed error unchanged,
  and under a trigger refusing inserts carries the refusal text, the missing
  entry note and the trigger message; a plain failure writes nothing.
  Dropping the note, the assertion fails.

### Closed in the two hundred and seventieth round

* **Fleet runtime upgrade events were dropped when the journal refused them.**
  The upgrade worker wrote `runtime-upgrade-policy-run` and
  `runtime-fleet-upgrade-run` through a helper that discarded the write
  result, so a transient journal refusal left no record that an automatic
  pass was skipped, triggered or completed. A pending journal now keeps
  refused fleet events and retries them at the start of each later probe pass,
  writing each once without blocking the pass itself.
* **One unit test pins it**: a trigger refusing only `runtime-upgrade-policy-run`
  makes the pending journal hold the event with nothing recorded; after the
  trigger drops the next flush writes exactly one entry and a further flush
  adds none. Dropping the retained event on failure, the assertion fails.

### Closed in the two hundred and seventy-first round

* **A stopped transaction cross-check dropped its journal entry when the write
  failed.** The N3 witness cross-check and the Neo X estimate cross-check both
  wrote `chain-comparison-changed` through an error branch that discarded the
  write result, so a momentary journal refusal left only the failure with no
  audit entry. A shared helper now journals the redacted warning and, when the
  journal refuses it, returns an error that keeps the original reason and says
  the audit entry was not recorded.
* **One unit test pins it**: the helper records a warning event named for the
  node when the journal accepts it and returns the error unchanged; under a
  trigger refusing inserts the returned error carries the original reason, the
  missing-entry note and the trigger message while no event is added.
  Dropping the note, the assertion fails.

### Closed in the two hundred and seventy-second round

* **An assistant signing refusal hid its reason behind one generic page.** The
  assistant signing endpoint answered every failed or refused signature with
  the same page, so a mistyped fee, a changed node or a signer policy refusal
  were indistinguishable. The page now shows the redacted error in a danger
  notice above the single-use warning and receipt advice, covering both a
  returned failure and a join error, with no token or payload disclosure.
* **One web test pins it**: signing a reviewed vote with the wrong fee still
  answers conflict, and the page now states the signature did not complete and
  names the fee mismatch. Removing the reason notice, the assertion fails.

### Closed in the two hundred and seventy-third round

* **A signer registry hot reload did not reach the background engine.** The
  supervision, observation and upgrade workers held the signer registry
  snapshot taken at engine start, so a backend registered or removed from the
  console was invisible to a watchdog restart or identity check until NeoNexus
  restarted. The console now installs a shared `SignerRegistrySource` on the
  repository every engine snapshot clones, `EngineState::signer_registry()`
  reads the current registry, and every launch, observation and web lookup
  uses that method; directly built engines keep their fixed snapshot.
* **One unit test pins it**: a WebState started from a registry document shares
  its source with an engine snapshot, registering a second backend is seen by
  the engine without rebuilding it, and a directly constructed engine still
  reports its own empty snapshot. Ignoring the shared source, the assertion
  fails.

### Closed in the two hundred and seventy-fourth round

* **A mistyped assistant fee or approval consumed the reviewed preview.** The
  signing endpoint took and removed the single-use confirmation before
  validating the posted approval and fee, so one typo returned a generic
  refusal and forced a fresh preview. Validation now runs before any signer is
  asked; on refusal the flow is restored to the conversation and the page
  shows the redacted reason, while an actual sign or submit failure still
  spends the confirmation. Both refusal paths share one failure page.
* **One web test pins it**: signing a reviewed vote with the wrong fee answers
  conflict with the fee mismatch named, and the assistant page still offers
  the same nonce and approval for a corrected retry. Not restoring the flow,
  the page assertion fails.

### Closed in the two hundred and seventy-fifth round

* **A restored assistant confirmation still read as spent.** The refusal page
  always said the confirmation had expired even when the flow had just been put
  back for a mistyped fee or approval, and the restore closure always answered
  success even when the conversation no longer held the plan. The restore now
  answers whether the flow was kept, the page says the confirmation stays valid
  only in that case, and otherwise names the closed or expired session and the
  reason the plan was not restored.
* **One web test pins it**: a wrong fee answers conflict with the fee mismatch,
  states the confirmation remains valid and never calls it expired, and the
  assistant page still offers the same nonce and approval. Rendering the kept
  refusal as spent, the assertion fails.

### Closed in the two hundred and seventy-sixth round

* **The console could add and remove signer backends but not choose the
  console or relay route.** `/signer/backends` now shows Use as console, Use as
  relay and Clear buttons for eligible profiles, edits only the top-level
  `console_backend` / `relay_backend` key in the registry preamble while
  keeping comments, validates and opens the staged document before replacing
  it, rejects a local signer as console or a non-service as relay, swaps the
  reloaded registry in without a restart, and journals
  `signer-route-changed` or names a failed journal write in the flash.
* **A refused document edit now names why it did not validate.** The shared
  commit context used to say only that the edit did not validate; it now
  carries the underlying parser or profile error so the flash is actionable.
* **Two tests pin it**: a unit test sets, clears and refuses routes (unknown
  backend, unknown key, local signer as console) while checking the file stays
  unchanged on refusal; a web test clicks through the page buttons, the
  refused relay, the clear action and the journal count. Skipping the key
  insertion, the route assertion fails.

### Closed in the two hundred and seventy-seventh round

* **The fleet API could not tell whether a bound signer backend was loaded.**
  `/api/fleet` exposed only the `backend/key` binding, so a monitor polling
  the inventory saw a removed or replaced backend as an ordinary binding. Each
  fleet node now carries `signer_backend_loaded`, `signer_backend_label` and
  `signer_backend_kind` read from the current console registry (all null when
  unbound), and the OpenAPI schema, examples and agent API reference name
  them.
* **One web test pins it**: a node bound to a loaded local signer reports true,
  label and kind on the fleet endpoint, then reports false with null label and
  kind after the registry reloads a different backend. Hardcoding loaded true,
  the assertion fails.
### Closed in the two hundred and seventy-eighth round

* **Two console edits of the signer registry could lose one of them.** Adding,
  removing, reloading or rerouting a backend read the document and then swapped
  the opened registry without holding the registry lock across the file edit, so
  two simultaneous changes could both start from the same text and the second
  silently overwrite the first. Each edit now holds the write lock from the read
  through the swap, so concurrent changes queue.
* **The gap register records G28 as closed**: backend registration, removal,
  route selection, live reload and the fleet/agent loaded-state fields closed it.
* **One unit test pins it**: a worker registering a backend while another console
  change holds the registry lock leaves the document untouched until the lock is
  released, and the file ends holding both backends. Dropping the lock around
  the file edit, the assertion fails.
### Closed in the two hundred and seventy-ninth round

* **Console registry edits could delete comments they promised to keep.**
  Removing a backend cut to the next `[[backends]]` header or the end of the
  document, dropping a trailing note or a comment between tables; changing a
  route rewrote the line without its inline comment. Removal now stops at the
  last key of the table and route replacement carries the inline comment over.
* **One unit test pins it**: route change on a line with an inline comment and
  two removals around inter-table and end-of-file comments keep all three
  comments while dropping the removed backends. Cutting to the raw range or
  rewriting the route line without its comment, the assertion fails.
### Closed in the two hundred and eightieth round

* **An agent could not see the loaded signer profiles or routes.** It knew only
  whether its own node binding resolved, so it could not explain which backend
  serves the console or public relay route, what a backend can sign, or whether
  the registry document can be edited from the console. `get_signer_profiles`
  answers loaded profiles with roles, sole key id and capabilities, plus route
  ids and whether the document is managed; no path, endpoint or credential is
  returned, and a confined credential is neither offered it nor allowed to call
  it. A wide agent sees it in `tools/list` and reads its structured answer.
* **One web test pins it**: a wide agent lists and reads two profiles with
  console and relay roles, checks no file path or credential leaks, has extra
  arguments refused with -32602, and a confined credential sees neither the
  tool nor a permitted call. Hiding the tool from wide credentials or dropping
  the confinement guard, the assertion fails.
### Closed in the two hundred and eighty-first round

* **An agent could not list the installed runtime packages it was allowed to
  switch to.** `get_runtime_history` returned the current registration, undo
  candidate and change rows, while `plan_runtime_change` requires a package id,
  so without operator-supplied ids the only reachable plan was rollback. The
  history now carries `compatible_installations` filtered to the node's client,
  platform and supported network versions, with package id, label, version,
  digest, size, signature state, install time and current-binding flag, and the
  summary names them; no host path is returned.
* **One web test pins it**: a Neo Rs node with two eligible packages and one
  NeoGo package sees both eligible entries with digest and binding state,
  excludes the other client, leaks no path, and can then pass the listed id to
  `plan_runtime_change`. Dropping the list or the client filter, the assertion
  fails.
### Closed in the two hundred and eighty-second round

* **A mistyped submission confirmation consumed a reviewed transaction plan.**
  The assistant checked only the approval and fee before taking the single-use
  confirmation: a wrong transaction ID, a wrong Neo X signing digest or a stray
  `broadcast_txid` on a download form failed inside the signing worker after the
  plan had been taken, forcing a fresh preview for a request that never signed.
  Those values are now validated before any signer is asked; on refusal the
  flow is restored and the page reports the confirmation still valid.
* **Two tests pin it**: the N3 test retries a wrong transaction ID, checks the
  refusal says the confirmation remains valid and the same nonce and approval
  are offered, then refuses a download carrying a stray `broadcast_txid` and
  completes the download; the Neo X test checks a wrong signing digest keeps
  the reviewed plan the same way. Validating after taking the flow, the
  assertions fail.
### Closed in the two hundred and eighty-third round

* **A mistyped preview field discarded the assistant transaction form.** The
  preview handler removed the pending blank flow before validating the amount,
  recipient, candidate or delivery choice, so one invalid field returned only a
  failure note and the operator had to issue the transaction command again and
  retype every field. A failed preview now keeps the same form and nonce while
  the request is still valid, states that the form was kept, and accepts the
  corrected submission; a plan that changed or expired is still dropped.
* **One web test pins it**: a transfer preview with a non-numeric amount keeps
  the same nonce, shows the failure beside the blank form, and accepts a
  corrected preview with that nonce; a successful preview still refuses a
  repeated old body while a failed one fails again. Dropping the restored flow,
  the assertion fails.
### Closed in the two hundred and eighty-fourth round

* **A loaded signer backend without a signing identity was reported as ready.**
  A NeoOS service profile holding only its admin credential could not dispatch
  any signing request, yet the status line, agent configuration, signer
  profiles, diagnosis and assistant signer list read it as loaded with every
  capability. `ConfiguredSignerBackend::signing_ready()` now checks the
  restricted signing identity, and status, `get_node_config`,
  `get_signer_profiles`, diagnosis (`signer_backend_ready` plus a next check)
  and the chat signer list gate capabilities on it and say signing identity
  missing or not ready; the chat line also names console and relay roles.
* **Three tests pin it**: a service profile without a signing identity reads
  not ready in status, config, diagnosis and signer profiles while a local
  signer stays ready, and the chat signer answer names role and not-ready;
  dropping the readiness field or its check fails the assertions.
### Closed in the two hundred and eighty-fifth round

* **The fleet API and signer pages did not show signing readiness.** A bound
  backend that was loaded but missing its restricted signing identity still
  read as usable in `/api/fleet`, on `/signer` and on `/signer/backends`. Fleet
  nodes now carry `signer_backend_ready` (null unbound, false when unloaded or
  not ready), the profiles table has a Ready column and a warning notice, and
  the signer overview marks unready profiles; OpenAPI and the agent API example
  name the new field.
* **Two web tests pin it**: the fleet row reports ready true for a loaded local
  signer and false once its backend is gone, and a service without a signing
  identity reads false in the fleet API while both signer pages name the missing
  identity. Dropping the field or the page warning fails the assertions.
### Closed in the two hundred and eighty-sixth round

* **Node binding forms did not mark a loaded backend that cannot sign.** The
  node signer binding form, the node editor signer picker and the bound-backend
  summary listed a NeoOS service without its restricted signing identity like a
  usable backend, and saving a binding to one answered a plain success. Both
  pickers now mark such profiles `signing identity missing`, the bound summary
  appends it, and the save answer states the node cannot sign until a restricted
  signing identity is configured.
* **One web test pins it**: binding a node to a service without a signing
  identity returns the success flash naming the missing restricted signing
  identity, the security tab shows signing identity missing for the bound
  backend, and the new-node form marks the option. Dropping the warning or the
  option marker fails the assertions.
### Closed in the two hundred and eighty-seventh round

* **A NeoFS action whose event could not be written answered plain success, and
  a stop recorded its event twice.** Starting, stopping or restarting a NeoFS
  service dropped a failed `neofs-health-changed` write and returned the action
  text unchanged, while stop journaled in both the stop step and the finish
  step. A failed write now appends the missing-entry note to the success or
  error answer while the process still changes state; internal restart notes
  travel in the recorded entry, and stop records one entry.
* **One web test pins it**: with the journal trigger refusing writes, starting a
  NeoFS fixture still reports the start and names the unrecorded entry and
  error, and after the trigger is dropped a stop records exactly one stop entry.
  Dropping the note or restoring the duplicate write, the assertion fails.
### Closed in the two hundred and eighty-eighth round

* **A chat proposal binding a node to an unready signer read like an ordinary
  binding.** The assistant confirmed switching a node to a loaded NeoOS backend
  without its restricted signing identity without saying it could not sign; the
  proposal text now names the missing restricted signing identity and states the
  node cannot sign until it is configured, matching the binding page and flash.
* **One web test pins it**: asking the assistant to bind a service backend
  without a signing identity shows the missing restricted signing identity and
  that the node cannot sign in the proposal. Dropping the warning, the assertion
  fails.
### Closed in the two hundred and eighty-ninth round

* **A signed transaction whose usage event could not be written did not say so.**
  `NodeSignerRoute::record_signing_usage` dropped a failed
  `neo-wallet-profile-used` write, so a signed transaction or a refusal could
  reach the caller with nothing in the journal and no note. The route now
  returns the missing-entry note: signed reports carry `signing_usage_recorded`
  and `signing_usage_error`, refusals name it in their error, and a submitted
  transaction appends it to its answer while the warning is still logged.
* **One web test pins it**: with a trigger refusing journal inserts, signing a
  reviewed transfer still succeeds and the downloaded report says the usage
  entry was not recorded with the trigger error; dropping the note, the
  assertion fails.
### Closed in the two hundred and ninetieth round

* **An operator skill write or review hid a failed audit write.** The skill
  authoring and review handlers logged a failed runtime event and still showed
  a plain success flash, so a procedure could be written or enabled with no
  entry saying who did it. Both flashes now append the missing-entry note while
  the skill change still stands, and the failure is still logged.
* **One web test pins it**: with journal inserts refused, writing a procedure
  and then enabling it both answer success and name the unrecorded entry and
  trigger error while the stored procedure reaches enabled. Dropping either
  note, the assertions fail.
### Closed in the two hundred and ninety-first round

* **An unreadable RPC health history announced a false status change.** The
  observation pass folded a failed read of the previous RPC health row into no
  previous row, so a corrupt stored status made the next healthy sample look
  like a transition and wrote an automatic RPC health entry (or missed a real
  outage baseline). The read error is now logged, the sample is still stored
  and pruned, and the automatic transition check is skipped for that round;
  prune failures are logged instead of dropped.
* **One unit test pins it**: after inserting a row with an unreadable status,
  recording a healthy sample writes the new row but journals no automatic RPC
  health entry. Folding the read error to no baseline, the assertion fails.
### Closed in the two hundred and ninety-second round

* **An agent could not see the workspace wallet profiles.** `get_node_config`
  exposed only the wallet profile id a node referenced, so a copilot could not
  tell whether the profile existed, how many accounts were encrypted or which
  node held the lease. `get_wallet_profiles` now returns every registered
  profile with id, label, address, version, digest, account counts, validation
  and last-use times and its bound node id/name, with no source path or secret;
  a confined credential is neither offered nor allowed to call it.
* **One web test pins it**: a wide agent lists two profiles, reads the bound
  node on one and null on the other, leaks no source path, has extra arguments
  refused with -32602, and a confined credential sees neither the tool nor a
  permitted call. Hiding the tool or leaking the path, the assertions fail.
### Closed in the two hundred and ninety-third round

* **An agent could not sample the workspace NeoFS monitors.** NeoFS services
  were visible on the console and to chat, but Hermes had no tool for them, so
  a copilot could not tell a ready storage node from one whose metrics failed.
  `get_neofs_status` now samples each registered endpoint and returns name,
  kind, port, lifecycle state, reachability, health, epoch and placement flags,
  with a failed sample reported unreachable plus its error; a confined
  credential is neither offered nor allowed to call it.
* **One web test pins it**: a wide agent lists and calls the tool against a
  fixture metrics endpoint, reads ready health, epoch and placement flags,
  rejects extra arguments with -32602, and a confined credential sees neither
  the tool nor a permitted call. Hiding the tool or dropping the sample fields,
  the assertions fail.
### Closed in the two hundred and ninety-fourth round

* **An agent could not read the whole runtime inventory or binary presence.**
  `get_runtime_history` listed only packages compatible with the calling node,
  so a wide agent could not answer which runtimes were installed, which were
  signed, or whether a recorded binary was still a regular file on disk.
  `get_runtime_inventory` now lists every installation with client, version,
  digest, size, signature state, signer key, install time and live binary state
  label from `RuntimeInstallation::binary_state()`, with no host path; a
  confined credential is neither offered nor allowed to call it.
* **One web test pins it**: a wide agent lists two installations, reads on-disk
  and missing-on-disk states for present and missing binaries, checks no host
  path leaks, has extra arguments refused with -32602, and a confined credential
  sees neither the tool nor a permitted call. Dropping the binary state or the
  confinement guard, the assertions fail.
### Closed in the two hundred and ninety-fifth round

* **A block-cache change whose audit entry could not be written answered plain
  success.** Setting or clearing the cache witness, starting or completing a
  historical recheck, and the recheck result dropped a failed
  `block-cache-policy-changed` or `block-cache-reviewed` write. The witness
  change and both recheck answers now append the missing-entry note while the
  change still stands; background follow/replay/advance writes are logged.
* **One unit test pins it**: with journal inserts refused, applying a prepared
  witness change still sets the witness and its answer names the unrecorded
  entry and trigger error. Dropping the note, the assertion fails.
### Closed in the two hundred and ninety-sixth round

* **An agent could not read the managed private labs or their quorum state.**
  The labs page listed each lab, its members and validator-process condition,
  but Hermes had no tool for them, so a copilot could not tell which network
  a lab belongs to or how many validators are running. `get_private_labs`
  now returns every managed lab grouped by network magic with member count,
  members (id, name, client, version, process status, duty, RPC and P2P
  ports) and the quorum overview from `quorum::overview`, with quorum null
  when no report exists; no process is changed and a confined credential is
  neither offered nor allowed to call it.
* **One web test pins it**: a wide agent lists one neo-go lab created from a
  stub runtime, checks member identity, client and process status, checks the
  quorum magic, configured and running counts, has extra arguments refused
  with -32602, and a confined credential sees neither the tool nor a
  permitted call. Dropping the tool, the quorum or the confinement guard,
  the assertions fail.
### Closed in the two hundred and ninety-seventh round

* **An agent could not list the workspace nodes.** Hermes could inspect only
  the selected node, so a copilot could not answer which instances exist,
  what duties they carry or how the fleet is split by status. The new
  `get_workspace_nodes` tool returns every node with its recorded duty (null
  when none), client, version, process status, network, RPC, P2P and
  WebSocket ports, lab magic, grouping labels, stored observation health
  label (null when never observed), restart hold and runtime version pin,
  with no host path; a confined credential is neither offered nor allowed to
  call it.
* **One web test pins it**: two created nodes are listed with a count and
  status summary, one carries a duty, labels and ports while the other
  reports a null duty and empty labels, extra arguments are refused with
  -32602, and a confined credential sees neither the tool nor a permitted
  call. Dropping the fields, the confinement guard or the argument check,
  the assertions fail.
### Closed in the two hundred and ninety-eighth round

* **An agent could query a read route but not discover one.** `query_read_route`,
  `verify_route_view` and `plan_route_handoff` all required a route name that
  no tool returned, so a copilot could not list configured routes, their
  targets or their guards. `get_read_routes` now returns every route with
  target and guard node ids and names, network id, genesis, checkpoint height,
  block hash and state root, and unresolved incident count; a confined
  credential is neither offered nor allowed to call it.
* **One web test pins it**: a route with a guard and one recorded incident is
  stored in a workspace fixture and read by a wide agent, checking target and
  witness names, network id, genesis, checkpoint fields, null standby and the
  incident count, has extra arguments refused with -32602, and a confined
  credential sees neither the tool nor a permitted call. Dropping the fields,
  the guard or the confinement guard, the assertions fail.
### Closed in the two hundred and ninety-ninth round

* **An agent could not read the workspace readiness verdict.** Readiness
  findings and resolution hints were exposed to scripts through
  `GET /api/readiness` but not to Hermes, so a copilot could not say whether
  the fleet was ready or which check blocked it. `get_fleet_readiness` now
  returns the same payload (status, score, node counts, findings with
  resolution hints and the checks of each node) computed from stored state
  without changing anything; a confined credential is neither offered nor
  allowed to call it.
* **One web test pins it**: every field and the complete payload are compared
  against the readiness endpoint builder for a workspace node, extra arguments
  are refused with -32602, and a confined credential sees neither the tool nor
  a permitted call. Dropping the payload parity, the argument check or the
  confinement guard, the assertions fail.
### Closed in the three hundredth round

* **An agent could not read plugin state or installed packages across the
  workspace.** Plugin toggles were readable only for the selected node and
  package install records not at all, so a copilot could not tell which nodes
  enable Oracle or whether a recorded package was still on disk.
  `get_plugin_inventory` now returns each node with its applicable plugins
  (enabled state and what decides it) and package records (digest, sizes, file
  count, install time and live files state), with no host path; a confined
  credential is neither offered nor allowed to call it.
* **One web test pins it**: a neo-cli node with Oracle enabled and two
  installed records (one present, one missing) and a plain neo-rs node are
  listed with the expected enabled flag, deciding source, package fields and
  files states, host paths and source names are absent, extra arguments are
  refused with -32602, and a confined credential sees neither the tool nor a
  permitted call. Dropping the fields, the confinement guard or the argument
  check, the assertions fail.
### Closed in the three hundred and first round

* **An agent could not read workspace-level alert delivery.** Alert scope
  and retry evidence were available only for the selected node, so a copilot
  could not say whether workspace alert delivery was enabled, which key
  event kinds it covered or whether anything was queued, cooling down or
  failing. `get_workspace_alert_status` now returns the workspace alert
  report (scope, minimum severity, kind coverage, queue and retry counts,
  cooldown, recent outcomes and summary), still without destinations,
  response bodies or raw messages; a confined credential is neither offered
  nor allowed to call it.
* **One web test pins it**: a wide agent reads the report for a fresh
  workspace and checks the disabled scope, kind coverage and empty queue and
  outcomes, has extra arguments refused with -32602, and a confined
  credential sees neither the tool nor a permitted call. Dropping the
  report fields, the argument check or the confinement guard, the
  assertions fail.
### Closed in the three hundred and second round

* **An agent could not read the workspace operational policies.** Watchdog
  restart, RPC health monitor, observation budget and runtime upgrade
  policies were visible only on Settings, so a copilot could not explain
  restarts, probe cadence or upgrade windows. `get_workspace_policies` now
  returns all four from stored state and fails when a policy cannot be read
  instead of substituting defaults; a confined credential is neither offered
  nor allowed to call it.
* **One web test pins it**: custom watchdog, RPC monitor and observation
  budget policies are saved and echoed exactly, the runtime upgrade section
  is compared field by field with the stored policy, extra arguments are
  refused with -32602, and a confined credential sees neither the tool nor a
  permitted call. Dropping the fields, the error propagation or the
  confinement guard, the assertions fail.
### Closed in the three hundred and third round

* **A workspace alert report called a node-scoped policy enabled.** With the
  alert route narrowed to named nodes, `alert_status::report(repo, None)`
  read `enabled: true`, marked every key event kind covered and said they
  were all included even though workspace events are not routed by such a
  policy; only the scope text hinted otherwise. `selected` now treats a
  workspace event as outside a node-scoped route and the scope text is
  chosen first, so the workspace report reports disabled and uncovered while
  listed nodes stay enabled and other nodes stay out of scope.
* **One unit test pins it**: a policy narrowed to node a reports disabled,
  uncovered and the named scope message at workspace level, enabled and
  covered for a, and disabled with the out-of-scope message for b. Reverting
  the guard or the branch order fails the assertions.
### Closed in the three hundred and fourth round

* **An agent could not read the federation monitor or peer probes.** Remote
  NeoNexus servers and their latest probe records were visible only on the
  Federation page, so a copilot could not say which peers were healthy,
  stale or no longer polled, nor whether a stored reading still described a
  configured peer. `get_federation_status` now returns the monitor policy
  and every server with its probe reading, current flag, not-current reason
  and summary counts, sharing the page freshness rule in
  `RemoteFederationMonitorPolicy::probe_freshness_reason`; a confined
  credential is neither offered nor allowed to call it.
* **One web test pins it**: healthy, disabled, stale and never-probed peers
  are reported with the expected current flags, reasons, probe fields and
  summary counts, extra arguments are refused with -32602, and a confined
  credential sees neither the tool nor a permitted call. Dropping the
  freshness rule, fields or confinement guard fails the assertions.
