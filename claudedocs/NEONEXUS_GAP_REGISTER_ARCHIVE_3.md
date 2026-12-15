# NeoNexus Gap Register — archive, third volume

The round-by-round closure entries from the hundred and twenty-fourth round
onwards, moved here verbatim from
[`NEONEXUS_GAP_REGISTER.md`](NEONEXUS_GAP_REGISTER.md) so that file stays inside
the maintenance-file line limit the source-quality gate enforces. Nothing in
this archive is open work: the live register keeps the status table, the
entries that are still open, and newer closures. Earlier closures are in
[`NEONEXUS_GAP_REGISTER_ARCHIVE.md`](NEONEXUS_GAP_REGISTER_ARCHIVE.md) and
[`NEONEXUS_GAP_REGISTER_ARCHIVE_2.md`](NEONEXUS_GAP_REGISTER_ARCHIVE_2.md).

### Closed in the hundred and thirty-second round

* **Release package files and a backup location of the wrong kind were called
  missing.** The release verifier and sidecar lookup asked `is_file()`, and
  backup discovery asked `is_dir()`, which are false for an absent path and
  equally for a path of the wrong kind or a failed metadata read.
  `require_regular_file` in `src/release_pack/validation/resolve.rs` now
  distinguishes absence, a path that is not a regular file and a failed
  inspection for sidecar manifests, release archives, checksums and detached
  signatures, and `latest_backup_path` refuses a backup location that is not a
  directory.
* **Five tests pin it**: a domain test passes a file as the backup directory,
  and four release tests pass a directory as the sidecar manifest, the archive,
  the checksum and the detached signature and require each message to name the
  wrong kind and never call the path missing. Reverted, each fails.

### Closed in the hundred and thirty-third round

* **A plugin, runtime or snapshot source that cannot be inspected was called
  missing.** `verified_plugin_source`, the runtime and snapshot
  `verified_source_path` helpers and both cached-snapshot checks asked
  `canonicalize()` and folded every error into not found or no longer on disk.
  Only NotFound keeps that wording now; any other failure says the path could
  not be inspected and carries the reason.
* **Five tests pin it**: domain tests pass a NUL-containing path to plugin
  install, runtime verify, snapshot source verify, cached snapshot verify and
  snapshot apply and require the refusal to name the failed inspection and
  never call the path missing. Reverted, each fails.

### Closed in the hundred and thirty-fourth round

* **A sidecar binary that cannot be inspected was called missing.** The
  private-network launch-pack validator asked `Path::exists()` and `is_file()`
  about each committee signer's binary, folding an unreadable or malformed
  path into a missing sidecar. `executable_file_status` now reads the metadata
  once and separates absence, a path that is not a file, a failed inspection
  with its reason and executable permissions from that same metadata.
* **One test pins it**: a domain test rewrites a ready pack's manifest so the
  signer plan binary carries a NUL path and requires the sidecar binary check
  to say it could not be inspected and never that it is missing. Reverted, it
  fails.

### Closed in the hundred and thirty-fifth round

* **A configuration path that could not be inspected was called missing.** The
  drift detector asked `Path::exists()` about the node config and every
  neo-cli sidecar, so an unreadable or malformed path became a missing
  configuration file or a missing plugin sidecar. It now reads metadata once:
  only NotFound reports absence, and any other failure is returned with the
  path and reason before reconciliation writes anything.
* **One test pins it**: a unit test passes a NUL-containing config path to the
  drift detector and requires an error naming the failed inspection and never
  a missing configuration. Reverted, it fails.

### Closed in the hundred and thirty-sixth round

* **A binary path that could not be inspected was called missing in preflight.**
  The runtime preflight asked `Path::exists()` after `resolve_command_path`
  returned nothing, so an unreadable or malformed path read as not found or
  not found on PATH. `unresolved_binary_path_detail` now reads the metadata
  once: only NotFound says not found, a path that exists but is not a file
  keeps its wording, and any other failure names the reason.
* **One test pins it**: a unit test inspects a node whose binary path carries a
  NUL byte and requires the Binary path check to say it could not be inspected
  and never that it was not found. Reverted, it fails.

### Closed in the hundred and thirty-seventh round

* **A failed launch-pack file or directory check said only the path.** Node
  configs, scripts, signer wallets and wallet provisioning documents answered a
  failure with the bare path, whether the path was absent, was a directory where
  a file belonged or could not be inspected. `add_file_check` and
  `add_dir_check` now read the metadata once and report absence, the wrong kind
  or the reason inspection failed.
* **One test pins it**: a domain test points a ready pack signer wallet at a
  directory and then at a NUL path and requires the signer-wallet check to name
  the wrong kind and the failed inspection instead of printing the bare path.
  Reverted, it fails.

### Closed in the hundred and thirty-eighth round

* **Runtime smoke evidence vouched for the wrapper when the wrapped path could
  not be inspected.** `wrapped_runtime_target` asked `Path::is_file()` about
  each wrapper argument, skipped a malformed or unreadable one and returned
  none, so `runtime_binary_evidence` hashed the wrapper executable and reported
  it as the verified runtime binary. A failed inspection is now remembered; a
  later readable argument still wins, and with none the evidence is Unavailable
  and names the path that could not be inspected.
* **One test pins it**: a unit test runs a wrapper with a NUL path as its
  runtime argument and requires the evidence status to be Unavailable and the
  message to say the path could not be inspected. Reverted, it is Verified.

### Closed in the hundred and thirty-ninth round

* **NeoFS configuration, wallet and binary checks folded every stat failure
  into missing or not a regular file.** `neofs::profile::regular` asked
  `symlink_metadata(...).is_ok_and(|m| m.is_file())`, so a path the OS refused
  to inspect (a NUL path, a permission refusal) was reported as absent or of
  the wrong kind. It now matches the metadata once: NotFound says missing,
  another non-file says not a regular file, any other error says the path
  could not be inspected and names the reason, and every message names the
  path.
* **One test pins it**: a unit test loads a deployment whose `service.toml`
  names a binary with an escaped NUL, then a missing path, then a directory,
  and requires the three distinct messages. Reverted, the NUL case reports
  missing or not regular.

### Closed in the hundred and fortieth round

* **A neo-cli plugin assembly whose stat failed was reported as not
  installed.** `check_neo_cli_signing_runtime_root` matched the metadata with
  `Err(_)` and `ensure_neo_cli_runtime_root` wrapped every error with the same
  context, so a permission refusal or malformed path read as a missing plugin.
  A shared classifier now keeps the installed wording for NotFound alone,
  reports a non-file or link as before, and names the reason for any other
  stat failure in both the check and the launch preparation.
* **One test pins it**: a unit test passes a PermissionDenied stat and a
  NotFound stat to the classifier and requires the inspected wording with its
  reason in the first case and the installed wording in the second. Reverted,
  the first case says not installed.

### Closed in the hundred and forty-first round

* **A backup name that could not be checked for occupancy was treated as
  free.** `unique_backup_path` asked `Path::exists()` about the first candidate
  and each sequence number, so a metadata failure other than NotFound read as
  an empty slot: the name could be handed out over an unseen backup or fail at
  write time with no hint the check never ran. It now reads `symlink_metadata`
  once: Ok means taken (including a link), NotFound means free, and any other
  error stops the allocation with the path and reason. The same helper serves
  drift reconciliation and the headless generator.
* **One test pins it**: a unit test calls the allocator with a config path in a
  directory that cannot be inspected and requires an error that names the path
  and says it could not be inspected. Reverted, the allocator returns the first
  candidate.

### Closed in the hundred and forty-second round

* **A CI workflow path whose check failed was reported as missing.**
  `CiPolicyChecker::check_at` asked `Path::is_file()` about the workflow path,
  so a permission refusal or malformed path printed the same does not exist
  message as a typo, and a directory was called absent too. It now reads the
  metadata once: a file proceeds, another kind says it is not a regular file,
  NotFound keeps the does-not-exist wording, and any other failure names the
  inspection error.
* **One test pins it**: an acceptance test checks a NUL path, a directory and a
  missing path and requires the three distinct messages. Reverted, the NUL
  path says does not exist.

### Closed in the hundred and forty-third round

* **A support bundle name whose occupancy could not be checked was treated as
  free.** `next_bundle_paths` asked `Path::exists()` about the candidate
  directory and archive for the base name and every sequence number, so a
  metadata failure other than NotFound, or a dangling link, read as an empty
  slot and the export could pick a name already referenced by another bundle.
  It now reads `symlink_metadata` once per candidate: any entry counts as taken,
  NotFound as free, and any other failure stops the export with the path and
  reason.
* **One test pins it**: a unit test calls the allocator with an uninspectable
  output directory and requires an error naming the path and reason, then checks
  an occupied name still shifts to the next sequence. Reverted, the first case
  returns the base name.

### Closed in the hundred and forty-fourth round

* **A workspace backup name whose occupancy could not be checked was treated as
  free.** `next_backup_path` asked `Path::exists()` about the candidate backup
  file for the base name and every sequence number, so a metadata failure other
  than NotFound, or a dangling link, read as an empty slot and the export could
  write over a name already in use. It now reads `symlink_metadata` once per
  candidate: any entry counts as taken, NotFound as free, and any other failure
  stops the export with the path and reason.
* **One test pins it**: a unit test calls the allocator with an uninspectable
  output directory and requires an error naming the path and reason, then checks
  an occupied name still shifts to the next sequence. Reverted, the first case
  returns the base name.

### Closed in the hundred and forty-fifth round

* **A backup file whose metadata could not be read was silently skipped when
  finding the latest workspace backup.** `latest_backup_path` asked
  `Path::is_file()` about each directory entry, which returns false for a
  failed stat as well as for a directory, so an unreadable newer backup fell
  out of the scan and an older one could be offered as the latest. A shared
  classifier now keeps regular files listed, skips directories and NotFound
  entries, and returns any other failure with the path and reason.
* **One test pins it**: a unit test passes a NotFound metadata and a
  PermissionDenied metadata to the classifier and requires the skip in the
  first case and an error naming the path and reason in the second. Reverted,
  the permission failure is read as a skipped entry.

### Closed in the hundred and forty-sixth round

* **A support bundle entry whose metadata could not be read was silently left
  out of the archive.** `add_zip_entries` asked `Path::is_dir()` and
  `Path::is_file()` about each entry, both of which answer false for a failed
  stat, so the file vanished from the `.zip` with no warning and the bundle
  looked complete. One metadata read now classifies each entry: directories
  recurse, regular files are added, other kinds and NotFound entries are
  skipped, and any other failure stops the archive with the path and reason.
* **One test pins it**: a unit test passes a NotFound metadata and a
  PermissionDenied metadata to the classifier and requires the skip in the
  first case and an error naming the path and reason in the second. Reverted,
  the permission failure is read as a skipped entry.

### Closed in the hundred and forty-seventh round

* **A snapshot import treated a dangling link as a free name and followed one
  at the temporary path.** `copy_archive_file` asked `Path::exists()` about the
  temporary name and target, which returns false for a dangling link. A link at
  the temporary name was therefore passed to `File::create` and followed,
  writing the entry where the link pointed, and a link at the target was
  silently replaced after the entry was written. The temporary entry is now
  removed after `symlink_metadata` succeeds and created with `create_new`; the
  target check reads `symlink_metadata` and only NotFound proceeds, while an
  existing entry is refused as already present and any other failure names the
  target and reason.
* **Tests pin it**: two tests plant dangling links at the target and at the
  temporary name and require refusal in the first case and a regular file at
  the target with the link destination untouched in the second; a third passes
  a PermissionDenied metadata to the classifier. Reverted, all three fail.

### Closed in the hundred and forty-eighth round

* **A publish destination was checked with `Path::exists()` at publish time.**
  `publish_one` asked `exists()` before moving an existing file aside, so a
  symbolic link planted after `ensure_replaceable` — including a dangling one —
  read as nothing there and was replaced, and a metadata failure could publish
  over a name no preflight inspected. A shared classifier now reads
  `symlink_metadata` again at publish time: a regular file is moved aside,
  NotFound proceeds, a link or other non-file is refused as not a regular file,
  and any other failure stops the publish with the path and reason.
* **One test pins it**: a test stages a file, plants a dangling link at the
  published name and requires `publish_staged` to refuse while keeping the link,
  and another passes NotFound and PermissionDenied metadata to the classifier.
  Reverted to `exists()`, both fail.

### Closed in the hundred and forty-ninth round

* **A configuration reconciliation could skip the pre-overwrite backup when
  the config could not be inspected.** The backup branch asked
  `Path::exists()` about the config, so a metadata failure other than absence
  read as nothing to copy and the reconcile replaced the file without saving
  it. A helper now inspects the file with `fs::metadata`: an existing file is
  backed up, NotFound means there is nothing to copy, and any other failure
  stops the reconcile with the path and reason.
* **One test pins it**: a unit test passes NotFound, PermissionDenied with
  backups disabled, and PermissionDenied with backups enabled to the helper and
  requires the skip, the skip and the error naming the path and reason.
  Reverted, the last case returns false.

### Closed in the hundred and fiftieth round

* **A release package input whose metadata could not be read was reported as a
  wrong kind of input.** `resolve_release_manifest` asked `Path::is_dir()`
  before deciding between a dist directory, a manifest path and an archive, so
  a malformed or unreadable input fell through to the generic must-be-a-dist
  message. A metadata read now classifies the input: a directory resolves as
  before, an existing non-directory keeps the manifest and archive checks,
  NotFound keeps the existing path handling, and any other failure names the
  input and reason.
* **One test pins it**: a unit test verifies a path with an embedded NUL and
  requires the could-not-be-inspected message rather than the wrong-kind one.
  Reverted, it says must be a dist directory.

### Closed in the hundred and fifty-first round

* **A plugin package source whose metadata could not be read after
  canonicalization was reported as not a file.** `verified_plugin_source` asked
  `canonical.is_file()` after resolving the path, which returns false for a
  failed stat and for a removal race as well as for a directory. A shared
  classifier now reads the metadata: a regular file proceeds, another existing
  kind says it is not a file, NotFound says the source was not found, and any
  other failure names the inspection error.
* **One test pins it**: a unit test passes PermissionDenied and NotFound
  metadata and a real regular file to the classifier and requires the
  inspection error, the not-found wording, and a successful path. Reverted,
  the permission failure says it is not a file.

### Closed in the hundred and fifty-second round

* **A runtime or snapshot source whose metadata could not be read after
  canonicalization was reported as not a file.** Both `verified_source_path`
  helpers asked `canonical.is_file()` after resolving the path, which returns
  false for a failed stat and for a removal race as well as for a directory. A
  shared classifier per module now reads the metadata: a regular file proceeds,
  another existing kind says it is not a file, NotFound says the source was not
  found, and any other failure names the inspection error.
* **Two tests pin it**: unit tests for the runtime and snapshot classifiers pass
  PermissionDenied, NotFound and a real regular file and require the inspection
  error, the not-found wording and a successful path. Reverted, the permission
  failure says it is not a file.

### Closed in the hundred and fifty-third round

* **A cached snapshot whose metadata could not be read after canonicalization
  was reported as not a file.** `FastSyncSnapshotManager::verify` asked
  `canonical.is_file()` after resolving the cached path, which returns false for
  a failed stat and for a removal race as well as for a directory. A shared
  classifier now reads the metadata: a regular file proceeds, another existing
  kind says it is not a file, NotFound says the file is no longer on disk, and
  any other failure names the inspection error.
* **One test pins it**: a unit test passes PermissionDenied, NotFound and a real
  regular file to the classifier and requires the inspection error, the
  no-longer-on-disk wording and a successful path. Reverted, the permission
  failure says it is not a file.

### Closed in the hundred and fifty-fourth round

* **A release binary whose metadata could not be read after canonicalization
  was reported as not a file.** `resolve_binary_path` asked `canonical.is_file()`
  after resolving the binary, which returns false for a failed stat and for a
  removal race as well as for a directory. A shared classifier now reads the
  metadata: a regular file proceeds, another existing kind says it is not a
  file, NotFound says the binary was not found, and any other failure names the
  inspection error.
* **One test pins it**: a unit test passes PermissionDenied, NotFound and a real
  regular file to the classifier and requires the inspection error, the
  not-found wording and a successful path. Reverted, the permission failure says
  it is not a file.

### Closed in the hundred and fifty-fifth round

* **A support bundle log entry whose path could not be inspected was reported
  as absent.** The unreadable-log entry asked `Path::exists()`, which answers
  false for a metadata failure as well as for a missing path. The diagnosis
  field is now `Option<bool>`: `Some(true)` for a path that was seen,
  `Some(false)` for NotFound, and `None` when the filesystem cannot be
  inspected, so the JSON reports `null` instead of claiming the log is gone.
* **One test pins it**: a unit test checks a real log, a missing log and a path
  with an embedded NUL and requires `Some(true)`, `Some(false)` and `None`.
  Reverted to `exists()`, the NUL case returns `Some(false)`.

### Closed in the hundred and fifty-sixth round

* **Temporary artifact cleanup left a dangling link behind.** `discard` asked
  `Path::exists()` before removing each staged temporary file, which returns
  false for a dangling link, so the link stayed under the temporary name.
  Removing the temporary name directly drops any entry there and ignores
  absence, with no pre-check to misread.
* **One test pins it**: a unit test plants a dangling link at a staged temporary
  name, calls `discard` and requires the link to be gone. Reverted to the exists
  check, it stays.

### Closed in the hundred and fifty-seventh round

* **The log collector silently treated an uninspectable log as missing.**
  `collect_single_node_logs` read `fs::metadata(log_path).ok()`, so a
  permission refusal or I/O error became `None` alongside a log that does not
  exist yet, and that node's observations stalled with no warning. A helper now
  returns `None` only for NotFound and propagates any other metadata failure
  with the log path, where the collector's existing per-node warning reports it.
* **One test pins it**: a unit test passes NotFound, a real log and a
  PermissionDenied metadata to the helper and requires `None`, its byte size
  and an error naming the path and reason. Reverted, the permission failure
  returns `None`.

### Closed in the hundred and fifty-eighth round

* **The log collector silently treated a read failure as an empty round.** The
  collector discarded `read_range` errors with `.ok()`, so a permission
  refusal or I/O failure became "nothing new" and no warning was logged. The
  range read now attaches the log path and operation to its error, and a
  helper keeps only a NotFound in the error chain as normal absence while any
  other failure reaches the collector's per-node warning.
* **One test pins it**: a unit test passes a NotFound error, a PermissionDenied
  error and a real read to the helper and requires `None`, the error and the
  read result. Reverted to `result.ok()`, the permission failure returns
  `None`.

### Closed in the hundred and fifty-ninth round

* **A signer sidecar PATH candidate whose metadata failed was reported as not
  found.** `find_signer_binary_on_path` asked `candidate.is_file()`, which
  answers false for a failed stat as well as for a missing or directory entry,
  so a permission refusal or malformed PATH entry became "sidecar binary was
  not found on PATH". The lookup now returns a result and classifies each
  candidate: regular files resolve, other kinds and NotFound continue, and any
  other failure reports the candidate and reason in the validation check.
* **One test pins it**: a unit test passes NotFound, PermissionDenied and a real
  candidate file to the classifier and requires the miss, the inspection error
  and the match. Reverted, the permission failure reads as a miss.

### Closed in the hundred and sixtieth round

* **A runtime binary whose metadata could not be read was called not
  installed.** `make_executable` on Windows asked `Path::is_file()`, which
  answers false for a directory and for a failed stat, so both were reported as
  a binary that was not installed. A shared classifier now reads the metadata
  on every platform: a regular file proceeds to permission handling, another
  existing kind is not a file, NotFound keeps the not-installed wording, and
  any other failure names the inspection error.
* **One test pins it**: a unit test checks a missing binary, a directory, a
  path with an embedded NUL and a real binary and requires four distinct
  answers. Reverted to the is_file fold, the directory says not installed.

### Closed in the hundred and sixty-first round

* **A console-installed plugin recorded a `source_path` that was deleted as
  soon as the job finished.** The upload job always removed its temporary
  archive, while the installation record and installed manifest stored that
  path, so every record pointed at a file that no longer existed. A successful
  install now keeps the archive in `plugin-uploads`; failures still clean it
  up, a replacement removes the previous managed archive, and removing a
  package removes the archive its record named. Only files directly inside the
  current workspace upload directory are removed, so CLI paths and records
  restored from another host are left untouched.
* **Two tests pin it**: web integration tests require a successful install's
  recorded `source_path` to hold the uploaded bytes inside the upload
  directory, and require removing the package to delete that managed archive.
  Reverted, both fail.

### Closed in the hundred and sixty-second round

* **A workspace backup dropped the alert routing policy entirely.** The export
  whitelist omitted every `alert_routing.*` setting, so restoring a workspace
  silently lost its provider, severity floor, timeout, kind filters, node
  scope and enabled flag. Those non-secret settings now travel in the backup.
  The webhook URL remains a credential and is exported as a blank value;
  restore refuses a backup whose webhook setting carries any non-empty value
  and writes the blank value so an existing target webhook is cleared. An
  enabled route restored without a URL is reported by the policy validation so
  the operator can supply one instead of routing to the wrong place.
* **Three tests pin it**: repository tests require the non-secret routing
  fields in exported settings with no stored URL, round-trip them to a target
  that previously had a webhook (which ends blank and warns), and refuse a
  setting that carries a webhook URL. Reverted, all three fail.

### Closed in the hundred and sixty-third round

* **Private lab launch-pack export had no production path and dropped the
  lab's actual network identity.** The exporter existed but nothing called it,
  the lab template was not persisted, and the launch pack context always
  derived the network magic from the template instead of the magic stored in
  `lab_members`. `PrivateNetworkDeploymentRequest` now carries an optional
  persisted magic, lab creation stores its template beside that magic, and the
  Private labs page exports a pack from the stored members, roles, actual ports
  and committee keys into the workspace `private-networks` directory. Running
  members are refused by the existing validation.
* **Both audit events are now emitted**: lab creation journals
  `private-network-materialized`, and a successful export journals
  `private-network-launch-pack-exported` with the manifest path and node count.
* **One web test pins it**: it creates a single-validator lab, exports from the
  page and requires the manifest magic to equal the lab's stored magic, the
  member and seed to match, and both events to exist. Reverted, the export
  action fails as an unknown lab action.

### Closed in the hundred and sixty-fourth round

* **A console lab launch-pack export dropped validator duties from the managed
  configs it rewrote.** The exporter rendered each node config with the routing
  profile alone, so for a neo-go validator the Consensus service section and its
  lab wallet disappeared. `PrivateNetworkDeploymentRequest` now carries
  per-node lab wallets, and the export renders configs with the planned role
  and that wallet. The Private labs export reads each consensus node's wallet
  through `lab_wallet` (digest-checked) before rendering.
* **The web test now also pins it**: after export it parses the member's
  managed config and requires `ApplicationConfiguration.Consensus.Enabled`
  true and the `UnlockWallet.Path` pointing at `lab-wallet.json`. Reverted, the
  exported config has no enabled duty.

### Closed in the hundred and ninety-ninth round

* **The fleet API did not report a node's restart hold or runtime pin.** The
  node page and agent configuration tool exposed both guardrails, while
  `/api/fleet` returned only labels and signer binding, so external monitors
  could not tell a held or pinned node from a free one. Fleet nodes now carry
  `restart_hold` and `version_pin` (null when unset), a failed read answers 500
  instead of nulls, and the OpenAPI schema describes both fields.
* **One web test pins it**: the fleet answer carries both fields for a guarded
  node and nulls for a free one, and dropping either table fails the answer
  with 500. Reverted to returning nulls, the test fails.

### Closed in the hundred and ninety-eighth round

* **The agent configuration tool hid the node's restart hold and runtime pin.**
  `get_node_config` returned labels and the signer lease but not two own-node
  guardrails a copilot must respect before proposing restarts or upgrades, so
  it could not tell a held or pinned node from a free one. Both are now
  returned (`restart_hold` with time and reason, `version_pin` with reason and
  time) for confined and operator callers, a failed read is an error rather
  than null, and the tool description and agent API docs name them.
* **One web test pins it**: the confined and operator answers are checked for
  both fields while the confined answer still hides host paths. Reverted to
  omitting the fields, the test fails.

### Closed in the hundred and ninety-seventh round

* **The backup page claimed every artifact was captured and the review page
  said alert routing never travels.** The page promised the archive captured
  every file and the review said alert routing was not carried, although
  non-secret routing settings have travelled since the hundred and sixty-second
  round and only the webhook URL is withheld. Both pages now say the archive
  carries database records and policies, list what is not carried — chain data
  and logs, files named by records, private lab memberships and wallets, read
  routes, and observation history — note that package files are not copied, and
  explain the blank webhook URL restored with routing settings.
* **One web test pins it**: the backup page and import review are checked for
  the records-not-files wording, the exclusion list and the restored webhook
  note, and the review must no longer claim alert routing never travels.

### Closed in the hundred and ninety-sixth round

* **Workspace backups dropped the installed runtime registry.** Runtime package
  records live in `runtime_installations`, so an archive restored a workspace
  whose runtime list was empty and whose upgrade planning and rollback baseline
  had no registered packages. The archive now carries a defaulted
  `runtime_installations` list (legacy archives still load), export records
  each package path, checksum and signature evidence, validation refuses
  malformed or duplicate records, restore upserts the records it names in the
  same transaction while other records stay, and the summaries and confirmation
  page count them and say the files themselves are not carried.
* **Three domain tests pin it**: records survive a snapshot and import round
  trip with every field intact and are counted; unrelated target records stay
  and legacy archives load without removing them; and empty ids, duplicates,
  bad checksums or unknown runtimes are refused. Reverted to skipping the
  restore write, two tests fail.

### Closed in the hundred and ninety-fifth round

* **Workspace backups dropped every node's identity watches.** Watch entries
  live in `identity_watches`, so an archive restored a workspace whose identity
  monitoring had silently stopped watching every selected identity. `NodeBackup`
  now carries a defaulted `identity_watches` list (legacy archives still load),
  export reads the stored watches, restore validates duties and fingerprints
  and replaces the overwritten node's list in the same transaction, and the
  summaries and confirmation page count the entries.
* **Three domain tests pin it**: watches survive a snapshot and import round
  trip and are counted; a legacy archive without the field validates and clears
  the overwritten watches; and an unknown duty, duplicate watch or list above
  32 entries is refused. Reverted to skipping the restore write, two tests fail.

### Closed in the hundred and ninety-fourth round

* **Workspace backups dropped every automatic cache source.** The per-network
  N3 block-cache source and size limit live in `n3_cache_sources`, so an
  archive restored a workspace whose automatic caching had silently stopped.
  The archive now carries a defaulted `n3_cache_sources` list (legacy archives
  still load); export reads the policies, validation refuses malformed,
  duplicate or non-N3 sources, restore replaces the named networks in the same
  transaction while other networks keep theirs and a node a kept network
  depends on is refused, and the summaries and confirmation page count them.
* **Three domain tests pin it**: a cache source survives a snapshot and import
  round trip and is counted; malformed, duplicate, unknown or non-N3 sources
  are refused; and a legacy archive keeps target sources while a node conflict
  with a kept network is refused before any write. Reverted to skipping the
  restore write, all three fail.

### Closed in the hundred and ninety-third round

* **Workspace backups dropped every node's inspection source and identity
  witness.** Both bindings live in their own tables, so an archive restored a
  workspace whose identity checks silently fell back to trusting the node's own
  RPC while the summary reported everything restored. `NodeBackup` now carries
  defaulted `inspection_source` and `identity_witness` blocks (legacy archives
  still load), export reads them, restore clears the old rows before node
  updates and writes or clears them after all nodes exist, and validation
  refuses unknown, self-referencing, shared or chain-mismatched sources; the
  summaries and confirmation page count both.
* **Three domain tests pin it**: both bindings survive a snapshot and import
  round trip with their chain identity and generation and are counted; a legacy
  archive without the fields validates and clears the overwritten bindings; and
  unknown, self-referencing, shared or chain-mismatched sources are refused
  with the node named. Reverted to skipping the restore write, two tests fail.

### Closed in the hundred and ninety-second round

* **Workspace backups dropped every registered NeoFS monitor.** Monitors live
  in `neofs_monitors`, so an archive restored a workspace whose NeoFS
  monitoring had silently stopped watching every registered service. The
  archive now carries a defaulted `neofs_monitors` list (legacy archives still
  load), export reads the registered endpoints, restore adds or replaces the
  monitors it names in the same transaction while monitors it does not name
  stay, refusing a port held by a kept monitor, and the summaries and
  confirmation page count them.
* **Four domain tests pin it**: monitors survive a snapshot and import round
  trip and are counted; monitors the archive does not name stay registered; a
  port held by a kept monitor is refused before any write; and malformed,
  duplicate or legacy archives are handled as documented. Reverted to skipping
  the restore write, three tests fail.

### Closed in the hundred and ninety-first round

* **Workspace backups dropped the per-node runtime pin.** The pin excluding a
  node from scheduled upgrades lives in `node_runtime_pins`, so a restore
  brought a pinned node back eligible for the next upgrade wave while the
  summary reported it fully restored. `NodeBackup` now carries a defaulted
  `runtime_pin` block (legacy archives still load), export reads the stored
  pin, restore writes or clears it in the same transaction, and export,
  validation, import and the console confirmation count pinned nodes.
* **Two domain tests pin it**: a pin survives a snapshot and import round trip
  with its reason and timestamp and is counted; and an archive without the
  field validates and clears the overwritten node's pin. Reverted to skipping
  the restore write, the round-trip test fails.

### Closed in the hundred and ninetieth round

* **Workspace backups dropped the per-node restart hold.** The hold lives in
  `node_restart_holds`, so a restore brought a held node back eligible for the
  watchdog while the summary reported the node fully restored. `NodeBackup` now
  carries a defaulted `restart_hold` block (legacy archives still load), export
  reads the stored hold, restore writes or clears it in the same transaction,
  and export, validation, import and the console confirmation count held nodes.
* **Three domain tests pin it**: a hold survives a snapshot and import round
  trip with its timestamp and reason and is counted; an archive without the
  field validates and clears the overwritten node's hold; and labels and holds
  round-trip together. Reverted to skipping the restore write, all three fail.

### Closed in the hundred and eighty-ninth round

* **Workspace backups dropped every node's grouping labels.** Labels live in the
  separate `node_labels` table, so `NodeBackup` carried none and an archive
  restored a fleet with every environment, owner and tag gone while the report
  read the nodes as fully restored. `NodeBackup` now carries a defaulted
  `labels` block (legacy archives still read), export reads the stored labels,
  restore validates them through `NodeLabels::from_parts` and writes them in
  the same transaction (an archive with no labels clears the overwritten node's
  labels), and export, validation, import and the console confirmation count
  the labelled nodes.
* **Four domain tests pin it**: labels survive a snapshot and import round trip
  and are counted in validation and import summary; an archive without the
  field validates and restores unlabelled; an invalid tag is refused with the
  node and reason; and re-importing without labels clears an overwritten node's
  labels. Reverted to an export that writes no labels, the round-trip test
  fails.

### Closed in the hundred and eighty-eighth round

* **An unreadable token store was reported as an invalid credential.** Bearer
  authentication matched only `Ok(Some(token))` from `verify_token_secret`, so
  a database read failure fell through to 401 and told API clients a valid
  token had been rejected. The middleware now logs the error and answers 500
  `internal server error` for a verification failure, keeping 401 for an
  unknown or expired token.
* **One web test pins it**: with the `api_tokens` table dropped, a request
  presenting a Bearer token gets 500 `internal server error` rather than
  `authentication required`. Reverted to the `if let Ok`, the test gets 401.

### Closed in the hundred and eighty-seventh round

* **The database did not enforce one wallet profile per node.** The application
  path and backup validation refused duplicates, but `node_wallets` had no
  unique constraint, so an older workspace or a hand-edited database could
  hold one profile on two nodes — the same double-signing hazard the signer
  lease index prevents. Schema version 25 adds a unique index on
  `wallet_profile_id`; a conflicting workspace releases the lease from every
  claimant and journals the released profile and node ids.
* **One repository test pins it**: after dropping the index and inserting two
  claims for one profile at schema 24, opening the workspace releases both,
  journals the conflict and rejects a later duplicate insert. Reverted to no
  migration, the test fails.

### Closed in the hundred and eighty-sixth round

* **The details tab hid a configured WebSocket port whenever HTTP RPC was
  disabled.** The WebSocket row derived from `rpc_port` and printed `Disabled`
  for any node with RPC turned off, although Neo X clients open their
  WebSocket listener from `ws_port` independently. The row now reports the
  configured port or `Not configured`.
* **One web test pins it**: a Neo X Geth node with RPC disabled and a
  WebSocket port set renders that port in the details table. Reverted to the
  RPC-derived branch, the row reads Disabled and the test fails.

### Closed in the hundred and eighty-fifth round

* **The ports tab claimed RPC and WebSocket listeners a disabled neo-cli
  RpcServer plugin never opens.** With RpcServer turned off in the plugin
  state, no sidecar is written, yet the networking table said loopback
  reachable and the endpoint card offered the URLs. The detail page passes the
  RpcServer plugin state into `NetworkingFacts`; the table and card now mark
  the ports reserved-only and say the plugin is disabled, and show the
  requested listeners again once enabled.
* **One web test pins it**: a neo-cli node with RpcServer disabled, then
  enabled, is checked for both messages and endpoint text. Reverted to
  ignoring the plugin state, the disabled assertions fail.

### Closed in the hundred and eighty-fourth round

* **The health tab re-read restart hold and restored quarantine state.** Both
  panels opened SQLite again and folded a read failure into an absent panel,
  so a race could hide a held watchdog or a restored launch command the detail
  page had already loaded. The page passes the loaded facts into
  `HealthTabFacts`, and the panels render from that single read.
* **One web test pins it**: a stopped node with a held restart and a restored
  launch command renders both panels and the launch command, then shows the
  hold control after release. Reverted to passing no facts, the test fails.

### Closed in the hundred and eighty-third round

* **The agent smoke sweep journalled a failed binary below the console
  severity.** The node page and batch bar journalled a failed, timed-out or
  blocked smoke probe at Critical and a review at Warning, while the agent
  tool mapped every non-pass outcome to Warning, hiding a broken binary from
  Critical alert rules. `RuntimeSmokeStatus::journal_severity` now holds the
  single mapping and the console, batch bar and agent tool all call it.
* **One web test pins it**: an agent `smoke_test_node` call against a node
  whose binary is missing reports `BLOCKED` and requires its journal entry at
  Critical. Reverted to the agent's own Info/Warning branch, the test fails.

### Closed in the hundred and eighty-second round

* **Rotating a token permission could revoke a token carrying an unknown
  grant.** The rotation parsed stored permissions into the variants this build
  knows; a token holding `hermes_agent:<node>` plus a permission added by a
  newer build parsed as the single grant and was deleted instead of retained.
  Rotation now compares the raw stored grants, so an unrecognised grant keeps
  the token out of the revoked set.
* **One repository test pins it**: a token whose stored permissions gain an
  unknown grant is retained and still verifies after rotation. Reverted to the
  parsed comparison, rotation reports one revoked token and the test fails.

### Closed in the hundred and eighty-first round

* **A corrupt signer binding was listed as no binding.**
  `list_all_signer_bindings` dropped any stored row whose `SignerKeyRef` could
  not be constructed, so the instance list and `/api/fleet` reported the node
  as unbound while the lease row still held a key. Listing now returns the
  invalid binding error with the node id; the list page names the unreadable
  leases, `/api/fleet` fails with 500, and the editor notice includes the cause
  chain instead of only the outer read context.
* **Two tests pin it**: a repository test corrupts a bound row and requires the
  listing error to name the node and invalid binding; a web test corrupts a
  binding and requires `/api/fleet` 500 and the nodes page to name the
  unreadable leases until the row is removed. Reverted to skipping invalid
  rows, both fail.

### Closed in the hundred and eightieth round

* **Grouping labels did not reach the fleet API or the agent config.** The
  `/api/fleet` node object and `get_node_config` both omitted the environment,
  owner and tags added in the previous round, so monitors and copilots could
  not see how an instance is grouped. `/api/fleet` now returns a `labels`
  object per node (unset values null) and answers 500 when the label read
  fails instead of reporting every node unlabelled; `get_node_config` returns
  the same object, reports a failed read as an error, and its description and
  the OpenAPI schema name the field.
* **Two tests pin it**: the fleet API test checks labelled and unlabelled nodes
  and requires a dropped label table to fail with 500; the confined agent test
  checks that both the confined and operator answers carry the stored labels.
  Reverted to default labels, both fail.

### Closed in the hundred and seventy-ninth round

* **A node could not express how it is grouped.** The Tags tab showed
  "Environment: Production" for every node and named a cloud control plane
  that does not exist, while the workspace had no environment, owner or tag
  storage and the instance list had no grouping columns. Each node now carries
  optional environment, owner and comma-separated tags, validated and stored in
  a new `node_labels` table (schema version 24, created for existing workspaces
  on open and removed with the node). The Tags tab edits them through
  `POST /nodes/{id}/labels` under `node-updated`; the instance list shows a
  Labels column and filters by environment, owner and tag using stored values.
* **Two tests pin it**: repository tests cover round-trip, case-insensitive
  matching, refused invalid tags leaving stored labels untouched, clearing,
  node deletion and schema upgrade from version 23; a web test edits the Tags
  tab, verifies the saved labels, filters the instance list and requires an
  invalid tag to be refused. Reverted to a no-op write, both fail.

### Closed in the hundred and seventy-eighth round

* **The agent configuration tool did not say where a node's chain data lives.**
  `get_node_config` now returns `data_directory` and `data_directory_known`
  using the same resolver as snapshot apply, including a Neo X `--datadir` and
  an external config file's unknown path. A credential confined to one instance
  receives the known flag and a null path, never a host directory.
* **The existing confined-token web test pins it**: the confined answer carries
  `data_directory: null` and `data_directory_known: true` with no
  `Data_LevelDB_` path, while the operator answer carries the resolved path.
  Reverted, the test fails.

### Closed in the hundred and seventy-seventh round

* **A historical backfill diagnostic hid why its snapshot was unavailable.**
  `diagnostic` folded `snapshot` into `None` with `.ok()`, so an uninspectable
  cache path, a missing network cache or a mismatched target all read as the
  same generic notice. It now distinguishes the snapshot error or target
  mismatch and includes that reason in the notice and action shown to the
  operator and agent.
* **One unit test pins it**: a job whose shared cache path is a directory
  reports "共享区块库路径不是普通文件" in its diagnostic. Reverted, the test fails.

### Closed in the hundred and seventy-sixth round

* **The instance details did not show which chain data directory a node uses.**
  The resolved directory from `resolve_node_data_dir` (including a Neo X
  `--datadir`) now appears in the summary attributes, and a node whose path is
  decided by an external config file says NeoNexus cannot resolve it instead of
  showing a guessed managed path.
* **One web test pins it**: a Neo X Geth node with `--datadir custom-chain`
  shows that resolved path, and a neo-go node with `--config-file custom.yml`
  shows the unresolved-config notice. Reverted, the test fails.

### Closed in the hundred and seventy-fifth round

* **A backup import target was called a new database without inspecting it.**
  `--import-backup` used `!db_path.is_file()`, folding a directory or metadata
  error into "created a new database" before SQLite failed generically. The
  target is now classified first: a directory is rejected as not a regular file
  and an inspection failure carries its OS error, while only a missing path
  keeps the new-database note.
* **One CLI unit test pins it**: a directory target and an invalid path each
  report their own error. Reverted to `is_file()`, the test fails.

### Closed in the hundred and seventy-fourth round

* **Two replica path checks reported a failed inspection as a wrong path.**
  `core/block_cache/replay.rs` and `repository/nodes_plugins/nodes/replica.rs`
  used `is_symlink()`, `is_dir()` and `try_exists()` directly, folding a
  metadata error into "Invalid node directory", "there is already chain data"
  or "Invalid replica path". Both now classify missing, directory, file,
  symlink and other entries from one metadata result and propagate the OS
  error, leaving the existing messages for genuinely wrong paths.
* **Two unit tests pin it**: a permission-denied classification reports the
  inspection failure with its path, while directories, files and missing paths
  keep their existing categories. Reverted to the old folding, both fail.

### Closed in the hundred and seventy-third round

* **A config output path that cannot be inspected was treated as a file.**
  `--generate-node-config` used `Path::is_dir()`, which returns false on a
  metadata error, so a malformed path reached the writer and failed generically.
  The generator now reports "node config output ... could not be inspected"
  with the OS error; missing paths and directories behave as before.
* **One CLI unit test pins it**: an invalid output path names the inspection
  failure before any write is attempted. Reverted to `is_dir()`, the test fails.

### Closed in the hundred and seventy-second round

* **A plugin package removal ran before its installation record could be read.**
  `src/web/pages/plugins.rs` folded a failed `list_plugin_installations` read
  into "no managed source", deleted the package directory, then failed to delete
  the record and left the managed upload archive behind. A failed read now
  refuses with "not removed: plugin installation record could not be read",
  before any file is touched.
* **One web test pins it**: dropping the installation table and posting the
  removal keeps the package file and archive and shows the read failure.
  Reverted to the old `.ok()` fold, the package directory is deleted and the
  test fails.

### Closed in the hundred and seventy-first round

* **A neo-cli runtime-root check reported a path it could not resolve as a root
  mismatch.** `check_neo_cli_signing_runtime_root` used `unwrap_or` and
  `unwrap_or_else` on `canonicalize`, so a permission or malformed-path error on
  the working directory was compared as the raw path and answered with
  "place a per-node neo-cli runtime" — advice for a mismatch nobody had
  established. Both the binary and working directory now report "could not be
  resolved" with the OS error; a genuinely missing working directory keeps the
  normal comparison.
* **One unit test pins it**: a working directory with an invalid path reports
  the resolution failure and does not contain the hard-coded mismatch advice.
  Reverted to the old fallback, the test fails.

### Closed in the hundred and seventieth round

* **The NeoFS assistant tests no longer fail at random under parallel load.**
  Their fixture took an operating-system ephemeral metrics port, released it
  before the service started, and another parallel test could claim it first;
  the resulting refusal failed unrelated start and auto-recovery assertions.
  The fixture now allocates from a process-private port range below the dynamic
  range, and the auto-recovery test asserts the initial start explicitly.
* **Verified by two consecutive full web runs** (278 passed each) after three
  full runs had each failed a different NeoFS timing test; a guard test keeps
  the fixture listeners distinct and inside the private range.

### Closed in the hundred and sixty-ninth round

* **The headless signed transaction now has a one-shot submit command.**
  `--node-tx-sign-json` printed `signed_transaction_base64` and stopped, leaving
  an operator outside the browser to submit it with another tool.
  `--node-tx-submit-json <db> <node> <intent.json> <approval-sha256>
  <confirmed-txid>` requires the reviewed approval hash and the exact preview
  transaction id, re-simulates and re-signs the intent, rechecks the expiry and
  node binding, then calls the assistant's single-submission path
  (`sendrawtransaction` once, no retry). It returns the preview fields with
  `broadcast: true` and the submission message, and journals the same
  `transaction-submission` events before and after the request.
* **One core test pins it**: the existing signed-wallet fixture now rejects a
  wrong transaction id before any node call, and then confirms a matching id,
  requiring the single submitted payload to start with the reviewed unsigned
  bytes and the acknowledgement to match. Reverted by removing the id check,
  the test fails.

### Closed in the hundred and sixty-eighth round

* **A shared block-cache path that cannot be inspected was reported as absent.**
  `Path::is_file()` and `Path::is_symlink()` fold a metadata failure into
  `false`, so `src/core/block_cache` answered a permission or I/O error on
  `n3-blocks.sqlite3` as "no cache" in replay, verify and replica creation, as
  "the shared cache is missing" in replica receipts, as unrecoverable "no local
  blocks to verify" in backfill (never retried), and as an incomplete database
  for a temp client's unreadable `CURRENT` file. `cache_database_state`,
  `require_cache_database` and `chain_database_file_exists` now tell absence,
  wrong kind, regular file and inspection failure apart; `path()` classifies
  its own symlink metadata. The checkpoint review scheduler also logs why
  availability could not be read instead of silently skipping the pass.
* **Three unit tests pin it**: missing, permission-denied, wrong kind and
  regular-file metadata are classified distinctly; a directory at the cache path
  is named instead of answered as no cache; and a `CURRENT` path that cannot be
  inspected says so. Reverted to the old folding, two of them fail.

### Closed in the hundred and sixty-seventh round

* **The unwired metrics adapters are gone.** `src/metrics/prometheus/*_adapter.rs`
  carried a second set of five node metrics and log-parser adapters that nothing
  constructed: hardcoded endpoints and sync-progress parsers that invented a
  mainnet target height and peer counts, while the live registry uses
  `src/supervisor/model/log_parsers.rs` and chain metrics come from the
  observation layer. The five files and their re-exports were removed, and the
  unused supervisor re-exports they had kept alive were dropped.
* **A guard test pins it**: it scans `src/metrics` and fails if any file defines
  a `LogParserAdapter` or `MetricsExporterAdapter` implementation. Restoring one
  old adapter file makes it fail.

### Closed in the hundred and sixty-sixth round

* **A standalone private Neo X Geth node's chain id disagreed with its own
  launch argument.** The readiness gate required `--networkid`, the client
  honored it, yet the generator and validator still used the hard-coded
  `1230000` fallback and the chain identity readout said NeoNexus wrote a
  different id into the managed config. `neox_node_chain_id` now reads the
  persisted `--networkid` value for a private Geth node in the generator and
  validator, and the readout repeats that same statement.
* **Three unit tests pin it**: the format helper reads both flag forms and
  ignores empty, zero and non-numeric values; the generator writes
  `NetworkId = 99999` for a node with `--networkid 99999`; the validator passes
  that config and a public node still writes its published id. Reverted, all
  three fail.

### Closed in the hundred and sixty-fifth round

* **The neo-cli signing runtime-root refusal had no in-console remedy.** A
  neo-cli node with a signing duty refused to launch when its binary lived in a
  shared runtime directory, because plugins load beside the binary while
  NeoNexus writes isolated plugin config under the node working directory. The
  node security tab now links to a confirmation page that previews the copy, and
  the POST copies the runtime tree beside the binary into the node directory,
  refusing symbolic links, missing role plugin assemblies and conflicting
  runtime files while leaving existing non-runtime files untouched, then points
  the node at the copy and journals `node-updated`. A running node or a node
  with a managed runtime change on record is refused. The shared runtime stays
  intact.
* **One core test and two web tests pin it**: the plan copies nested files,
  reuses identical files, preserves operator config, refuses conflicting
  plugins and missing assemblies, and rolls back only what it created; the web
  flow checks the security link, the confirmation, the copied tree, the updated
  binary path, the cleared finding, and the running-node and conflict refusals.
  Reverted, the conflict test and the security link fail.

### Closed in the hundred and twenty-fifth round

* **A failed workspace integrity check hid which check failed.** The web
  action bailed with only the counts, so a missing table, column, index,
  foreign-key violation or newer schema version never reached the operator;
  `WorkspaceIntegrityReport::to_failure_text` now lists those reasons and the
  action appends it to the flash. The checker also matched the database path
  with `is_file()` and reported a directory or failed stat as a database that
  does not exist; it now says which of absence, wrong kind and unreadable
  happened.
* **One test pins it**: a unit test checks that a directory path reports not a
  regular file rather than does not exist while an absent path still says does
  not exist, and a web test drops `node_samples` before posting the check and
  requires the redirected page to name `missing table node_samples`. Reverted,
  both fail.

### Closed in the hundred and twenty-fourth round

* **A plugin record called every failed check files missing.**
  `PluginInstallation::is_on_disk` used `is_dir() && is_file()`, which folds
  NotFound, a path of the wrong kind and a failed metadata read into the same
  `false`, and the Plugins page and node configuration tab labelled all three
  `record only — files missing`. `PluginFilesState` now separates installed,
  missing, not the expected kind (directory or manifest) and unreadable with
  the error text; both surfaces render that state through `label()` and keep
  `is_on_disk()` as the installed-only predicate.
* **One test pins it**: a unit test walks missing, directory-is-a-file,
  manifest-is-a-directory and installed with real paths plus the pure
  classifier for a refused read; a web test loads the Plugins page over a
  record whose package path is a plain file and then whose manifest path is a
  directory and requires the page to name each kind and never say files
  missing. Reverted, the page says files missing and the test fails.
