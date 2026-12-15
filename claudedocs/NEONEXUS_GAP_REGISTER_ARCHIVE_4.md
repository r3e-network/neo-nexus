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
