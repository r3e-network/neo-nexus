# NeoNexus Gap Register — archive, third volume

The round-by-round closure entries from the hundred and twenty-fourth round
onwards, moved here verbatim from
[`NEONEXUS_GAP_REGISTER.md`](NEONEXUS_GAP_REGISTER.md) so that file stays inside
the maintenance-file line limit the source-quality gate enforces. Nothing in
this archive is open work: the live register keeps the status table, the
entries that are still open, and newer closures. Earlier closures are in
[`NEONEXUS_GAP_REGISTER_ARCHIVE.md`](NEONEXUS_GAP_REGISTER_ARCHIVE.md) and
[`NEONEXUS_GAP_REGISTER_ARCHIVE_2.md`](NEONEXUS_GAP_REGISTER_ARCHIVE_2.md).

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
