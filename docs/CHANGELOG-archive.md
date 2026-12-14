# NeoNexus changelog archive

Released versions, moved out of [CHANGELOG.md](../CHANGELOG.md) so that file
stays within the maintenance-file size limit. CHANGELOG.md keeps each release's
highlights and upgrade notes.

## Unreleased — earlier fixes

These entries were written for the unreleased line and moved here verbatim
so [CHANGELOG.md](../CHANGELOG.md) stays within the maintenance-file size
limit; the newest unreleased entries stay in that file.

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

## [4.4.0] - 2026-12-13

### Added

- **A refused snapshot manifest comes back with what you typed.** Registering a
  fast-sync archive is nine fields — an id, a label, a network, a runtime, a
  source path, an URL, a download file name, a size limit and a 64-character
  digest — and a rejected save used to answer with a redirect, so one wrong
  character in the digest cost all nine. The page now comes back with every field
  as posted and the complaint beside the one that caused it; the fields whose
  answer this console can be sure of are attributed one by one, and a manifest
  the workspace refuses for a reason that belongs to no single field is quoted
  above the form in its own words.
- **A refused signer policy comes back with what you typed.** The key page's
  policy boundary is twenty-nine fields wide, and it used to answer a rejected save
  with a redirect and a flash line — leaving the operator to retype a boundary
  they had just copied from a design document. A boundary this console cannot
  read is now refused *before* the request is sent, and the page comes back with
  the posted text still in the form and the sentence beside the field that
  caused it: a rolling window with a ceiling and no length names the length, not
  the ceiling. A refusal from the custody service itself keeps its own words and
  is shown above the form, because it belongs to no single field. The one case
  that still redirects is a page that cannot be drawn at all — if the service
  stops answering between the save and the redraw, the redirect says so instead
  of pretending the form came back.
- **`GET /ready` — a readiness probe an orchestrator can act on.** `/healthz`
  answers "is this process alive"; `/ready` answers "should traffic come
  here". It is public, like `/healthz` and `/api/public/status`, and it
  answers `503` while the workspace is blocked or cannot be judged, so a load
  balancer or a Kubernetes service stops sending traffic to an instance that
  cannot serve it, and starts again once the operator has cleared what was
  blocking. Which node is blocked, and where its configuration lives, stay
  behind the operator session and `/api/readiness`.
- **`GET /api/jobs` — the background job list as JSON.** The pages already
  render long installs, but a deployment pipeline waiting for a runtime to
  land needs the list in a form it can poll. Every job carries its lane, its
  status, the result text, and — while it runs — a progress report with the
  stage, the completed and total counts and the percentage.
- **A federation server can be edited again.** The route that updates a peer
  existed from the start, but nothing on the page pointed at it — a peer could
  be added and never changed. The list now links to an edit form that arrives
  pre-filled, and a rejected save comes back on the same page with what you
  typed still in place and the reason beside the field, instead of a redirect
  to a blank form.
- **Form fields now carry the constraints the domain already enforces.**
  Ports, byte counts, hashes, and names are bounded in the browser as well as
  on the server. The bounds follow what each field *means*: a field that is
  allowed to be empty (leaving a port blank asks the workspace to pick one)
  gets a range but is not marked required, and an amount is still typed as
  text — `"1e6"` has to reach the custody service so that *it* can refuse it
  in its own words, which a numeric input would silently prevent.
- **Empty lists now say what to do next.** Nineteen pages showed a plain note
  where nothing had been configured yet, and a list with no way forward is a
  dead end rather than a state. Each one now carries the action that would
  fill it.
- **A failed form keeps what you typed.** The runtime upgrade policy form
  returned a redirect on failure, so a single out-of-range value threw away
  nine fields of work. It now redraws the form with the error next to the
  field that caused it and the rest of the input intact.
- **Long operations say they are running.** Exporting a support bundle,
  writing a readiness report, checking integrity, and moving a backup all take
  long enough that the page looks frozen. Each now shows a spinner when it is
  submitted. The form still submits if the script cannot run — the marker is
  a hint, never a gate.

- **Two more regression tests for that rule, and a fixed injection case.**
  The rule reads a literal after its escapes are resolved, so
  `<button onchange=\"go()\">` is caught — but nothing proved it, because
  the injection case that should have covered it was written with quotes that
  did not survive the trip from the harness into Rust and failed to compile.
  The harness was right to report it: a compile failure is not a rule
  firing. The payload now uses a raw string, and two resident tests cover
  the raw-string and the escaped-quote forms of a `format!` argument.
- **A third CI contract rule: no inline event handlers.** The console serves
  `script-src 'sha256-<hash of the bundled script>'` with no `'unsafe-inline'`,
  so a browser never compiles an `onclick` or an `onchange` — the handler is
  skipped and the control does nothing. Three of them had shipped. One guarded
  the deletion of every log file in the workspace: the confirmation never
  appeared and the form posted straight through. The other two left the
  JSON-RPC toggle and the role-preset cards inert, with nothing on the page to
  say why. The rule reads the syntax tree, so a comment that names an
  attribute and a sentence of prose about one are not offences; only markup
  carrying an actual event attribute is.
- **`GET /logs/clear` — a confirmation page before the logs are cleared.**
  Clearing the logs truncates every file in the workspace log directory, for
  every instance. The button that started it carried its confirmation in an
  inline handler the content security policy blocks, so the operator saw no
  prompt at all. The confirmation is now a page of its own, reached by a GET
  and completed by the POST that follows: it works with scripting disabled,
  and it states what is about to be destroyed.
- **Two CI contract rules that actually hold.** `tests/ci_policy/contract.rs`
  now reads the syntax tree instead of the text, so a rule can no longer pass
  because it failed to look at the code:
  - *Platform-specific executables.* A literal handed to `Command::new` is
    rejected unless a compile-time `#[cfg]` gate keeps it away from every
    platform where the executable does not exist. `#[cfg(unix)]` around
    `Command::new("sh")` is allowed; the same call without a gate is not. The
    gate is evaluated against the CI matrix itself — ubuntu, macos and
    windows, the last with two toolchains — and a gate that says nothing
    about platforms, a feature flag for instance, never narrows the scope.
  - *Documented endpoints.* Every endpoint `docs/openapi.yaml` and
    `docs/AGENT_API.md` promise must be routed, with the method it promises.
    The comparison reads the router's syntax tree, so a comment between the
    path and the handler no longer hides a route, and a quoted string that is
    not a path no longer invents one.
- **Revoking an access key is a page, not a prompt.** The table's Revoke button
  relied on `data-confirm`, which is behaviour of the bundled script: with
  scripting disabled the key was revoked on the first click, with nothing in
  between to read. `GET /settings/api-tokens/{token_id}/delete` now names the
  key, its access key id, when it was created, when it expires, and exactly
  which grants are about to be withdrawn, and says that every program
  presenting the key starts receiving `401` immediately and that the key cannot
  be reissued — the secret is stored only as a hash, so a replacement is a new
  credential each caller has to be given.
- **Removing a federation peer is a page, not a row button.** `Remove` posted
  straight from the table and took the peer's stored probe history with it.
  `GET /federation/{id}/delete` now states that the history goes too, that the
  peer's own deployment is untouched, that readding it means entering its name
  and base URL again, and whether the peer is currently polled. The list links
  to it instead of posting; both pages are plain forms, so the destructive step
  is never one click away and works with scripting disabled.

### Fixed

- **A runtime catalogue that was refused threw away six fields.** The catalogue
  form carries an identifier, a label, a source, an optional signature source, an
  optional ed25519 key and a size limit — and it sits at the bottom of a page
  whose top half is the inventory you were reading. A rejected save answered with
  a redirect, so a mistyped number cost everything above it. The form now comes
  back as posted, with the reason beside the size limit when that is what is
  wrong, and — when the refusal is a sentence about *two* controls, such as a
  signature source without its key — the domain's own words above the form
  rather than a field count that would name a control which is not wrong.
- **A restore that could not read the archive threw the path away.** The restore
  panel takes one value — the path to an archive on this host — and it answered a
  bad one with a redirect, so an operator pasted a long path, read one sentence,
  and pasted it again. The path now stays in the field with the reason beside it,
  and the page says the workspace is untouched. Drawing the page again turns out
  to be another read of the workspace; when that fails too, the redirect happens
  and says both things rather than landing on a blank form with no explanation.
- **A wallet that would not validate threw away all three fields.** The import
  form carries a path, an optional id and an optional label, and the path is the
  one that takes longest to type — and the one the failure is usually about. All
  three now come back as typed, with the reason beside the path. A profile that
  validated but could not be stored is a different failure: it belongs to no
  single field, so it is quoted above the form instead.
- **A settings save that failed said nothing on the page.** The restart budget
  and the two interval monitors answered a rejected save with a redirect, so the
  page came back with a flash line and an empty form — and when the failure
  belonged to the policy as a whole rather than to one field, the message was
  dropped entirely: the structure holding field errors was handed to the field
  controls only, and a control recognises its own name and nothing else, so the
  one key that belongs to no field was skipped in silence. All three forms now
  come back with what you typed, the reason beside the field that caused it, and
  — when no single field is at fault — the reason itself above the form. The
  count of failing fields and that whole-form sentence are now one shared rule
  instead of three implementations that disagreed.
- **A failure and a success looked the same.** Every control reported its
  outcome in a banner of one colour, so the only way to tell a failed start
  from a successful one was to read the sentence. The severity now travels
  with the message: a failure is rendered in red and announced assertively, a
  success in green and announced politely. Fifty-six failure paths across the
  console now say which they are.
- **Long operations held a worker thread.** Exporting a support bundle,
  writing a backup archive, clearing the logs and hashing a workspace all ran
  straight inside an `async fn`, pinning a Tokio worker thread for the whole
  operation — while the server serves every other request from a fixed pool of
  those threads. They move to the blocking pool now, as the node lifecycle
  controls already did.
- **Creating an API key could land on a blank page.** Submitting the form with
  no permission selected answered `400` with a bare sentence: the navigation,
  the page and everything typed into the form were gone. The form comes back
  with the problem stated on it and the name still in the field. The page that
  shows the new secret is a full page too, so the copy button on it works.
- **Disabling something looked like doing something.** Turning a plugin off, a
  federation peer off, a signing key off or a caller off used the ordinary
  control button. Turning them back on still uses the ordinary button, because
  putting a capability back is not the act that can go wrong.
- **The CI contract rules were green without looking.** The platform rule
  only recognised raw string literals, so an ordinary
  `Command::new("/bin/sleep")` passed the gate unnoticed; the endpoint rule
  compared paths without their methods and matched every quoted string that
  began with `/`, which both hid real drift and reported routes that were
  never missing. Both rules now read the syntax tree, and each was verified
  to fail on an injected violation and to pass on the legitimate forms.
- **A missing CI workflow step no longer aborts the test process.**
  `tests/ci_policy/workflow_shells.rs` turned a missing step into a `panic!`,
  which the source-quality gate forbids and which killed the whole test
  binary instead of failing one assertion. The step is now looked up as a
  recoverable error, and the test fails with the step name in the message.
- **Test ports no longer compete with the operating system.** The suites
  hardcoded their ports at 33332, 43332, 52332 and a dozen others — inside the
  range the operating system hands out for temporary source ports (49152 and up
  on Windows, 32768 and up on Linux). Any unrelated outbound connection could
  take one of those ports, and the readiness preflight then refused to start
  the node with "RPC port 52332 is already listening" — a failure that has
  nothing to do with the code under test, and one that struck the web suite
  six runs out of six while a proxy held the port. Every test port now lives
  below 32768, which is outside the ephemeral range of every platform the
  matrix covers.
- **A log-collection test no longer depends on a thread race.**
  `engine_log_collection_bounds_reads_and_tolerates_missing_logs` wrote the
  log file after the collector had started, but never woke it: the collector
  samples first and parks for 30 seconds afterwards, so the event the test
  waited for arrived only on the next round — and only if the write had
  happened before the collector's first sample. Under load the collector won
  the race and the test failed roughly one run in six. It now wakes the
  collector explicitly, the way its sibling test does.
- **Opening a workspace no longer fights a running server.** `Repository::open`
  re-ran the full schema bootstrap on every call, including the write-locking
  `journal_mode` pragma and DDL. A second handle — a CLI inspection command, or
  a test harness — could therefore fail intermittently with `attempt to write a
  readonly database` while the web server was writing. The schema version is now
  recorded in `PRAGMA user_version`, and a current workspace answers one
  read-only query and returns.
- **The workspace journal mode is `TRUNCATE`, not WAL.** WAL removes its `-shm`
  file when the last connection closes; with a connection per operation that
  transition intermittently produced `SQLITE_READONLY` for the next writer on
  Windows. The workload is a management console, so the reader/writer exclusion
  costs nothing that matters and the attach is deterministic.
- **Transient attach failures are retried.** `ReadOnly`, `Busy` and `Locked`
  while opening a connection are retried with backoff instead of surfacing as a
  failed write, and the connection is forced to attach its journal before the
  caller starts an operation.
- **Platform-neutral runtime fixtures.** The failed-launch, watchdog-crash and
  restart tests now use compiled stand-in binaries instead of `sleep`, `/bin/sh`,
  `cmd.exe` or `timeout`. The previous Windows "late crash" fixture exited
  inside the launch settle window (`timeout` refuses redirected input), so the
  watchdog path was never exercised and the test only passed by accident.
- **`ci_policy` workflow parsing is line-ending agnostic.** The gate passed on
  Linux and failed on a Windows checkout with `core.autocrlf=true` because step
  markers were matched against LF only.

### Erratum for 1c4114c

Commit 1c4114c ("mount the integration suite, and stop calling plaintext
encrypted") overstated what it did, and it left CI red.

- It said 68 previously invisible tests were now running. Of those 68, 18 made
  real assertions about the product. The other 50 asserted nothing about it:
  they ran against a test-local `NodeManager` with a fixed PID 12345 (the real
  `neo_nexus::node_manager::NodeManager` never existed), exercised fixtures,
  helpers and a mock metrics server, only printed "coverage", or used asserts
  such as `result.is_ok() || result.is_err()` that cannot fail. Those 50 are
  gone. The 18 real ones are kept in `tests/integration/node_types.rs` or moved
  to library unit tests.
- It said the repository has no crypto dependency. `Cargo.toml` lists aes,
  scrypt, p256, ed25519-dalek and sha2.
- It failed CI's `Format` step and had 6 Clippy errors, all in code it added.
- The binary's own `--help` still called the backup encrypted.

`cargo test --test integration` now runs 17 tests, all through the public
`neo_nexus` API with no test-local stand-ins for product code. Nine drive the
lifecycle core shared by the web workbench and
`--node-start`/`--node-stop`/`--node-restart` (`execute_node_launch`,
`stop_node_runtime`) over a real SQLite workspace, with the real
`LaunchPlanner`, `ConfigExporter` and `ProcessSupervisor` spawning a real child
process. For each of neo-cli, neo-go, neo-rs, neox-geth and neox-rs, a start
writes a parseable managed config at the path the launch command names, records
`Running` with the pid of a live process and logs the launch; a stop ends that
process, records `Stopped` with no pid and logs the stop. Restart replaces the
process. All five run side by side under one supervisor while a node with a
missing runtime fails alone in `Error`. The other eight check node-id and port
validation, node-type round-trips, chain family, default storage engine,
plugin support and config-path extensions. The runtime is a compiled stand-in
that ignores its arguments and sleeps, so no real Neo client, sync, RPC,
readiness check, signer duty or plugin is exercised.


### Security

- **Backup is described as what it is everywhere**: `--help` now reads "Write a
  0600 plaintext JSON workspace export, NOT encrypted", and the documented-claims
  gate reads the rendered `--help` and whole statements rather than single lines,
  so reworded, wrapped or ambiguous encryption claims about the backup fail it.
  `docs/MIGRATION-v4.3.md` no longer tells operators to run a
  `make backup-export FORMAT=tar.gz` target that does not exist.
- **Dependency advisory cleanup**: upgrade `rustls` to 0.23.45 (RUSTSEC-2026-0285,
  TLS 1.3 handshake message boundary) and `anyhow` to 1.0.104 (unsound
  `Error::downcast_mut`). Both are now absent from `cargo audit`.
- **Dependency gate in CI**: add a RustSec advisory sweep (`cargo audit`) and a
  `cargo deny` license/bans/sources check (`deny.toml`) to the verification
  pipeline, and to `make verify`.

### Changed

- **Close the test-coverage gap in CI**: `tests/integration.rs`,
  `tests/ui_density_metrics.rs`, and `tests/ui_operator_walkthrough.rs` now run
  in the CI `Test` step and in `make test`/`make verify`, instead of being left
  to smoke only.

### Fixed

- **UI density walkthrough**: the comfortable-mode assertion now checks the
  node's genuine independent axes (`Process`, `Chain health`, `Height`) rather
  than the retired fused "Status Check" column, matching `tests/web.rs`.
- **4th parity gate**: every HTTP surface declared in `docs/AGENT_API.md`
  (as `### METHOD /path`) must be served by the router, with path parameters
  normalised so `{id}` and `{node_id}` match. The three earlier gates pin each
  surface the code names to its pair; this one anchors the automation protocol
  reference to the implementation, so a declared route the router does not
  serve fails the build. Verified by injecting a bogus endpoint.

### Docs

- Mark the root `NODE_MANAGER_*`, `PHASE*`, and `BENCHMARKS_STATUS.md`
  files as historical snapshots superseded by the custody/observation
  refactor, pointing to `claudedocs/NEONEXUS_GAP_REGISTER.md` as the live
  TODO/gap register.

### Refactor

- Split `src/web/node_form.rs` (760 lines) into `src/web/node_form.rs`
  (the `NodeDraft` model and its constructors/queries) plus
  `src/web/node_form/validate.rs` (the port/name/version rules that turn a
  parsed draft into a `NewNode`). The rules are a self-contained, purely
  internal concern and now read beside nothing else; the two modules keep
  their behaviour under the existing 26 node-form unit tests.
- Split `src/web/pages/nodes/iac_spec.rs` (703 lines) into
  `src/web/pages/nodes/iac_spec.rs` (the `IacFormat` dispatch and the in-page
  card) plus `src/web/pages/nodes/iac_spec/formats.rs` (the per-target IaC
  string builders). The format renderers are pure functions that produce
  Docker, K8s, CloudFormation, Terraform, CLI and JSON text; they now live
  apart from the table that dispatches to them. Behaviour is unchanged under
  the two existing iac_spec unit tests.


## [v4.3.1] - 2026-09-10

### Fixed

- **Node lifecycle event audit**: manual node launch failures in web/CLI paths are now recorded as `RuntimeLaunchedFailed` events, ensuring the Event Journal captures when an operator or automation initiates a Start that cannot complete due to workspace locks, binary mismatches, or port conflicts.

## [4.3.0] - 2026-09-10

This release expands the web workbench to reach actions that were previously
CLI/API-only, adds API token authentication for CI/automation, and resolves
findings from an Ultra CodeReview pass.

### Added

- **API token authentication for CI/automation** (P1-5): SHA-256-hashed bearer
  tokens with a `TokenPermission` enum, a two-layer `require_session` +
  `require_permission` middleware, and an `AuthIdentity` that distinguishes
  `Session` from `Token` callers, so automation can authenticate without a
  browser session while inheriting least-privilege permission scoping.
- **Prometheus metrics independent authentication route** (P0-1):
  `/api/metrics-prometheus` is now reachable with the `ReadFleet` permission
  rather than only a browser session, so an external scraper no longer has to
  authenticate as a browser does.
- **Web wallet profile import** (P0-2): `POST /wallets/import` with SHA-256
  validation and path-traversal protection.
- **Web wallet profile delete** (P2-3): `POST /wallets/{id}/delete`, recording a
  `NeoWalletProfileDeleted` event.
- **Web snapshot lifecycle events** (P1-1): save/verify/download/cache handlers
  now record `SnapshotSaved`, `SnapshotVerified`, `SnapshotDownloaded`, and
  `SnapshotCached` events.
- **Web plugin package installation** (P1-2): multipart upload processed on a
  background job with a 2GiB cap and SHA-256 verification, journaling a
  `PluginInstalled` event.
- **Web runtime smoke test trigger** (P1-3): `POST /nodes/{id}/smoke-test`
  records a `RuntimeSmokeTested` event.
- **Web log clear functionality** (P1-4): operators can clear a node's logs from
  the browser.
- **Runtime upgrade policy edit form** (P1-7): `POST /settings/runtime-upgrade`
  edits the policy from Settings, recording a `RuntimeUpgradePolicyUpdated`
  event.
- **`workspace_root` environment variable configuration** (P1-6): the workspace
  directory can now be set from the environment.
- **`ConfigApplied` and `NeoWalletProfileUsed` event producers** (P2-7).
- **Scheduled runtime upgrade execution** in the supervision engine: `LoopState::probe_runtime_upgrade()` periodically evaluates fleet-wide upgrade opportunities via `RuntimePackageManager::plan_catalog_fleet_upgrades()`, applies updates within configurable intervals and maintenance windows, automatically stopping running nodes before installation and restarting them post-upgrade. Policy configuration (`enabled`, `interval_minutes`, `max_nodes_per_run`, `maintenance_window`) takes effect without restarts; events are journaled to the Event Journal.

- **Web UI for Snapshot Apply**: POST handler `/snapshots/{snapshot_id}/apply/{node_id}` that verifies snapshot readiness, validates compatibility (network type, node type), calls `FastSyncSnapshotManager::apply_to_node()` to apply snapshots to compatible nodes, and returns flash-message feedback. Snapshots page now shows Apply buttons for verified, cached snapshots alongside compatible nodes.

- **Web UI for Backup Export**: POST handler `/backup/export` that triggers workspace backup exports using `WorkspaceBackupExporter`, displays a new `/backup` page with export status indicators and stat tiles (nodes, signer profiles, snapshots, events count), and records `BackupExported` audit events with artifact summary messages.

- **Private network magic override security fix**: Cross-replay prevention mechanism combining node identity binding, one-time token consumption, and monotonic generation counters with TTL enforcement. Magic override tokens are rejected when attempted on wrong nodes (`WrongNode`), expired (`Expired`), or replayed (`AlreadyConsumed`). Integrated into config export path to validate tokens before applying magic number changes.

- **60 unit tests for private_network module** covering scripts, verifier, exporter, validation support (wallets, sidecars), committee parsing, reports rendering, and signers endpoint handling — replacing placeholder assertions with behavioral coverage.

- **4 unit tests for supervision runtime upgrade scheduling** (`test_probe_runtime_upgrade_disabled_by_default`, `test_probe_runtime_upgrade_respects_interval`, `test_probe_runtime_upgrade_respects_maintenance_window`, `test_probe_runtime_upgrade_returns_early_without_catalog_config`) verifying policy gating logic without network dependencies.

### Changed

- **Runtime upgrade settings surface** changed from read-only facts to an
  editable form, paired with the `POST /settings/runtime-upgrade` handler.

### Fixed

- **Ultra CodeReview**: `apply_snapshot` now derives the workspace path from
  `data_dir` instead of the hardcoded `"workspaces"` directory.
- **Ultra CodeReview**: the plugin upload body limit uses `DefaultBodyLimit::max`
  as a 2GiB DoS safety net.
- **Ultra CodeReview**: failed runtime smoke-test events are raised to
  `Critical` severity for operator visibility.

## [4.2.0] — 2026-09-08

**Note:** This release was initially planned and documented; implementation completed in v4.1.x development cycle.

### Added

- Compact single-line inventory and fleet `node_row` anatomy (40pt slots)
  after geometry proof: status dot, name, type/net badges, RPC port, status pill.
- Headless operator walkthrough suite (`tests/ui_operator_walkthrough.rs`):
  Comfortable↔Compact chrome invariance, primary surface paint, density reload.
- Compact inventory page-fit unit gate and denser `list_row_frame` vertical
  margins for ≤40pt slots.
- Runtime Install `loading_callout` when package install/download work is in
  progress; disable Install/Download while busy.

### Changed

- `DensityMetrics::COMPACT` list heights: inventory/fleet **40 / 40** (was 44/56);
  journal empty slots remain **52**; chrome remains density-invariant **60 / 28 / 212**.
- Residual view spacing tokenised to `theme::XS` / `theme::SM` on several surfaces.

## [4.1.0] — 2026-09-06

### Added

- A named signer registry that can load `local-wallet`, loopback-HTTPS
  `local-signer`, and HTTPS `neo-os-service` profiles concurrently. Console,
  public-relay, and default internal-signing routes are selected independently;
  key identity is backend-qualified, selection never relies on URL guessing,
  and runtime failure never falls back across profiles.
- A process-local encrypted NEP-6 wallet signer for Neo N3/P-256. It pins and
  revalidates wallet identity, reads the passphrase only from a protected file,
  strictly parses the complete unsigned transaction, enables transaction
  signing by default, refuses consensus without durable anti-equivocation,
  keeps raw signing explicit and default-off, and is never exposed through the
  public relay or remote administration surfaces. The decrypted scalar is
  zeroizing but remains cached until the profile's last clone drops.
- The Rust signer-service integration split into configuration, secret-file,
  authentication, transport, admin/signing clients, and wire-model modules.
  It supports protected admin token files, distinct least-privilege internal
  signing identities, canonical Ed25519 workload assertions, mandatory
  authenticated TLS, and transparent relay of caller proofs and exact body
  bytes. Unix permissions and Windows owner/DACL validation fail closed.
- A dedicated Security / Signer workspace for key inventory, policy, caller and
  audit operations, with confirmation pages for destructive or credential-
  rotating actions. Key import and private-key/passphrase inputs remain outside
  the web boundary.
- A searchable Events surface and a redesigned operations-console information
  architecture: Overview, Fleet, Operations, Network, Assets, Security, and
  Workspace.
- Hash-pinned Content Security Policy and global no-store, anti-framing,
  anti-sniffing, referrer, permissions, COOP/CORP, and conditional HSTS headers.
- Main-branch build provenance through GitHub artifact attestations, alongside
  the existing explicitly pinned Ed25519 publisher-verification path.

### Changed

- Node Start, Stop, Restart, watchdog recovery, CLI control, and browser control
  now share a CAS-backed lifecycle protocol. Restart first proves and quiesces
  the recorded process; stop intent is durable before termination; PID identity,
  exit confirmation, and concurrent edits/deletes fail closed.
- Backup-restored runtime commands are quarantined until an operator explicitly
  rebinds a trusted local binary. Release ZIPs enforce entry, size, duplicate,
  path, and streaming digest limits; webhook redirects are disabled.
- Browser authentication accepts strong protected token files only in service
  mode, rate-limits login attempts, enforces exact-origin writes, scrubs control-
  plane secrets from child processes, and emits Secure cookies for HTTPS origins.
- The public federation API now exposes aggregate counts only; node identity,
  version, health, host, and process inventories require an operator session.
- Forms, tables, focus behavior, skip navigation, filter controls, labels, live
  regions, and mobile navigation were reworked for keyboard and screen-reader
  use. Background jobs no longer force a focus-destroying page refresh.

## [4.0.0] and earlier

The 4.0.0, 3.1.0 and 3.0.0 entries moved verbatim to
[docs/CHANGELOG-archive-legacy.md](CHANGELOG-archive-legacy.md), so this file
stays inside the maintenance-file line limit the source-quality gate enforces.
