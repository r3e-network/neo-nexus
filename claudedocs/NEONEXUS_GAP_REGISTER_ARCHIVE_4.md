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
