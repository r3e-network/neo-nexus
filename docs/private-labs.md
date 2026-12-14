# Private labs and verified reads

Install a neo-go package for this host in **Runtimes**. Open **Private labs**, pick an installed version and choose a topology. NeoNexus checks the binary's size and SHA-256 against the installation record before creating any nodes. Confirm the package source separately.

| Nodes | Validators | Additional duties |
| --- | --- | --- |
| 1 | 1 | A single validator produces blocks without peers |
| 4 | 4 | Local consensus and recovery tests |
| 7 | 4 | RPC, state and indexer nodes using neo-go's built-in services |

**Stop lab** takes every member out of service at once, so the first click only shows a review page naming the members and how many are running; nothing is signalled until that page is confirmed, and the confirmation is checked against the members that page listed — a lab that has changed since is refused rather than stopped. **Start stopped nodes** runs in one step.

Each creation uses new committee keys, network magic and available loopback ports. The manager registers the topology in one SQLite transaction before launching. A partial launch leaves the lab available for inspection. Check **Logs**, resolve the reported cause, then select **Start stopped nodes**. Starting processes alone does not prove consensus. Confirm increasing heights and compare multiple peers.

Validator wallets are encrypted NEP-6 files. **Treat the entire lab as disposable.** neo-go needs a local password in its managed configuration for unattended restart. Wallets and unlock files are owner-restricted, stored under each node directory and excluded from the management database. Never fund these accounts. Protect the whole workspace on disk. Retain the original workspace for restart. A portable inventory backup alone cannot reconstruct the private chain, validator wallets or read routes.

## Check consensus

The lab page shows distinct running validator identities, the dBFT threshold and the largest group of usable samples within one block of each other. The seven-node template needs three of its four validators. Extra services and observers cannot replace them. With monitoring enabled, a drop to three running validators generates a warning. A drop below three generates a critical event. A fully stopped lab remains quiet. Check peer connectivity, recent block production and signer availability before maintenance.

```text
neo-nexus --consensus-overview-json neonexus.db
neo-nexus --consensus-witnesses-json neonexus.db NODE_ID 3 500
```

The second command checks block signatures at heights 498 through 500 on one Neo N3 endpoint. Omit the end height for the latest tip. The default window is eight blocks, with a limit of 16. The command checks header links, indexed hashes, the previous header's NextConsensus contract and ordered P-256 signatures. It uses the standard N3 signature or multisignature scripts with up to 32 keys. Compare the same range on another node for independent evidence. A missing signature does not establish downtime. A verified signature identifies a key but cannot identify the machine that signed.

Use `consensus overview` or `consensus witnesses 3 500` in chat. Hermes exposes `inspect_consensus_witnesses` for a single node. The selected lab's `get_consensus_overview` requires workspace access.

### Check an election or a role change

Select a validator and ask for `identity` to read its live membership. In a seven-node lab, check that the committee and the next validator set each contain four keys and include the selected key. Ask for `governance` to see the sampled height and candidate votes. Candidate rank alone does not establish membership.

Use `run identity check` to refresh the saved report. Confirm the proposed check, then use `identity monitor` to see when it ran. With RPC monitoring enabled, the background worker checks running lab validators automatically. A stopped validator can remain elected. Compare the membership report with `consensus overview` for running processes and `consensus witnesses` for signatures.

To check a key independently, select a synchronized observer in the same lab. Use `watch identity validator PUBLIC_KEY` with the public compressed P-256 key from the committee list. The confirmation shows a fingerprint. Compare its first 16 hexadecimal characters with the witness report. Use `unwatch identity WATCH_ID` to remove the watch. The observer needs no validator wallet.

| Observation | What to check next |
| --- | --- |
| Unknown | Check RPC availability and the sample age. The last confirmed result survives incomplete replies. |
| Missing on the first check | Verify the expected network, role and public key. A first observation cannot establish a removal. |
| Previously present, now missing | Compare the same election or designation on a second synchronized node. Review recent governance changes before taking action. |
| Still present, no recent witness | Check block production, peers and dBFT logs. A block may reach its quorum without this key. |

Back up the workspace before upgrading. Schema 14 adds an optional second reader for N3 identity checks. Remove reader and witness bindings before changing a node's network or client type. Such changes clear its watches and report.

### Cross-check membership on two nodes

In a four- or seven-node lab, select a validator and ask for `inspection source`. Pick another running member in the same lab. Confirm `set identity witness NAME` and then `run identity check`. Use `identity monitor` to inspect the accepted block and outstanding incidents. For a validator with RPC disabled, configure a separate primary with `set inspection source OTHER_NAME`. Neither reader needs a copy of the validator's wallet.

Both readers must return the same network, genesis, height, block hash and full membership sets for the queried duties. When both supply state roots, the roots must agree as well. Check `state_root_verified` for root coverage. Missing membership evidence, a stopped witness or different heights prevent a new report. The monitor preserves its last accepted report.

If both nodes return different roots for the same block, check `failure.state_conflict_height`. Recovery requires matching roots at that original block even when a later block matches. A bounded follow-up probe may supply a narrower range in `failure.dispute.trace`. Use the block audit below to examine that range. Confirming `clear identity witness` returns to a single reader. Single-reader results cannot establish that a disagreement has been resolved.

## Add another version

Select an installed neo-go version under **Observer runtime** for the desired network and click **Add read-only replica**. The new member uses the same public committee and network magic. It starts with its own database and no validator wallet. Check its height and peers before comparing execution. Protocol compatibility still depends on the versions you select.

### Change one validator offline

For an isolated exercise, set `NEONEXUS_TEST_NEO_GO_117` and `NEONEXUS_TEST_NEO_GO` to local neo-go 0.117.0 and 0.122.0 executables. Run `cargo test --locked --test integration live_private_version_switch -- --ignored --nocapture`. The test creates a temporary single-validator chain, checks that a running process blocks a switch, stops the validator and launches the new executable against the same directory. It verifies a previous block hash and continued block production, then restores the old binding while stopped. It does not launch the older build on a potentially migrated database.

With those same binaries, run `cargo test --locked --test web live_scheduled_observer_change -- --ignored --nocapture` to exercise the online workflow. It creates an isolated validator and older observer, registers a locally signed catalogue, enables the workspace schedule through chat and pauses further work after activation. It checks that the validator PID remains unchanged, the old block is preserved and the observer advances with the same block hashes and state roots as the validator. This verifies a particular pair of builds on a disposable network. It cannot establish compatibility with other clients or storage layouts.

With the same environment, run `cargo test --locked --test web live_scheduled_observer_change -- --ignored --nocapture` for a signed local catalogue and an observer joined through chat. The test uses pre-registered builds, so it does not require a release server.

Scheduled maintenance skips pinned nodes. At most one running validator per managed lab can be interrupted per wave. Local process and sampled height counts must both exceed the dBFT threshold. A single-validator chain requires manual maintenance.

## Replay cached N3 blocks

Use a running N3 source with historical blocks. Create a stopped node on the same network using a registered neo-go or neo-rs build. Choose Execution auditor (`auditor`) on Rust before replay to retain both historical state roots and application logs. This is the default for new verified Rust replicas. Allow disk space for both stores. For roots alone, choose State. The target must have no data directory, custom arguments or signing duties.

```text
neo-nexus --cache-blocks-json neonexus.db SOURCE 128
neo-nexus --block-cache-json neonexus.db TARGET
neo-nexus --replay-blocks-json neonexus.db TARGET 128
```

Repeat the first command until the cache reaches the desired height. The workspace stores raw blocks by network in `n3-blocks.sqlite3`. By default a batch records the source, indexed hash and available state root at its last height. Each client executes the blocks independently from a temporary range dump. Allow disk space for the dump and the client's own database. A successful replay leaves the target stopped.

To require independent execution evidence before each write, select the source and confirm `set cache witness NAME` in chat. Both nodes must expose historical roots on the same network. The witness cannot also supply the payload. Manual and automatic cache writes stop at the common height. One missing or conflicting root rejects the entire staged batch. Each accepted non-genesis block gets a checkpoint. A failed batch leaves earlier commits intact. Review confirmed conflicts in the dispute log. This setting does not retroactively verify old cache entries.

```text
neo-nexus --block-cache-witness-json neonexus.db SOURCE set WITNESS
neo-nexus --cache-blocks-json neonexus.db SOURCE 64
neo-nexus --block-cache-witness-json neonexus.db SOURCE
```

Use `clear cache witness` to return to single-source appends. Stopping automatic caching leaves the witness requirement in place.

Start the target and run `neo-nexus --verify-block-cache-json neonexus.db TARGET 128` to check a saved batch boundary, even with the source offline. Omit the height for the latest checkpoint. A missing state root or a check against the original node cannot establish independent agreement. Check `cross_client` to distinguish implementations. Chat accepts `cache blocks 128`, `block cache`, `replay blocks 128` and `verify block cache 128`. Workspace Hermes clients can query `get_block_cache` with optional `verify` and `height` arguments.

Background caching is off by default. Use `follow blocks 512` to select the current node as this network's source and limit automatic writes to 512 MiB of total raw block data. Database overhead and manual additions are separate. Keep the manager and RPC monitoring running. The worker rotates through active networks, processing at most 64 blocks per cycle. Use `unfollow blocks` to stop while retaining saved blocks. The CLI equivalent is `--block-cache-policy-json neonexus.db SOURCE 512`. Omit the number to inspect the policy or use zero to disable it.

### Create a verified replica

For an installed neo-go or neo-rs runtime, replace PACKAGE with its package ID. Managed private labs require neo-go to reproduce the custom genesis configuration. Use an existing node on the intended network as SOURCE. It can be offline.

```text
neo-nexus --plan-verified-replica-json neonexus.db SOURCE backup-a PACKAGE 128
neo-nexus --create-verified-replica-json neonexus.db SOURCE backup-a PACKAGE 128
neo-nexus --replica-report-json neonexus.db backup-a
```

Chat accepts `plan verified replica backup-a PACKAGE 128`, `create verified replica backup-a PACKAGE 128` and `replica report`. Workspace Hermes tools expose the read-only `plan_verified_replica` and `get_replica_report` operations. The creation command takes its own snapshot. Chat confirmation also checks for changes since the proposal.

Select a retained checkpoint, or omit the height for the newest one. Allow space for the temporary dump and the new native store. The candidate imports the blocks offline, briefly starts with RPC and P2P enabled, and checks every saved checkpoint hash and state root through the chosen boundary. A missing root, a disagreement or an unclean stop prevents publication. The resulting node is stopped. Start it and compare progress before changing routes. Key bindings and read routes stay with their original nodes.

Schema 9 retains the installation digest, network, sampled tip and checkpoint manifest digest for each verified replica. Later cache growth leaves this historical evidence intact. Route selection checks for rewritten checkpoint history and verifies the replay boundary again. A receipt alone makes no claim about intervening state roots or subsequent blocks.

### Verify previously cached blocks

Choose a second RPC node from the same lab as the cache witness. On the
source, ask for `cache backfill` to inspect progress. Confirm `backfill cache 64`
to check one batch, or `start cache backfill 128` for background checks with
RPC monitoring enabled. Omitting the target pins the current cache tip.
Use `stop cache backfill` to cancel and retain completed batches. Work resumes
at the next height when started again. A conflict rejects the whole batch.
New replica checks use the supplementary evidence. Existing receipts retain
their original coverage. A replica that later supplies backfill data still checks its live boundary against the independent source saved at creation.

If the readers agree with each other but contradict cached evidence, affected N3 routes, dual-node transaction checks, further appends and verified replica publication remain on hold. Ask for `cache backfill` to see the earliest retained discrepancy. Compare against an independent implementation, resolve the cause and rerun the affected heights. Cancellation preserves outstanding holds. Workspace schema 17 stores these holds outside individual jobs.

### Review retained evidence

With RPC monitoring enabled, the manager rotates through running N3 nodes and checks up to eight retained checkpoints per pass. It retries unresolved heights before cycling through earlier samples. Use `cache review` to inspect a report or confirm `run cache review` to update it. Workspace Hermes clients can read `get_block_cache_review`. The CLI commands are `--block-cache-review-json neonexus.db NODE` and `--run-cache-review-json neonexus.db NODE`.

A live disagreement triggers a bounded cross-check with an available peer. A newer matching tip does not release a historical hold. Affected route checks, cache additions from that node and paired transaction reviews wait for the disputed evidence to pass reinspection. The CLI run exits successfully only for independent hash and root matches across the sampled points. Read `blocked` separately. A self-check or a reference without a root cannot establish independent agreement.

## Compare execution

Open **Host health → Compare nodes** or run the following commands with node IDs or unique names. Omit the height to choose the latest common height. For a managed lab, the reported network ID must also match its registered magic, even when both clients agree with each other.

```text
neo-nexus --compare-nodes-json neonexus.db FIRST SECOND
neo-nexus --compare-nodes-json neonexus.db FIRST SECOND 100
```

Only agreement on network, genesis, block hash and state root returns verified. A missing state service gives an incomplete result. When a discrepancy appears, the report walks back up to 16 contiguous blocks, stopping at agreement, missing evidence or the deadline. Earlier discrepancies can exist. Preserve both stores and compare the implicated height with an independent third client before acting. Check protocol settings, runtime versions and application logs. A pair alone cannot identify the correct implementation.

The observation loop rotates eligible pairs and records status changes in **Journal**. Enable monitoring and configure **Alert routing** for comparison and consensus changes. A node-scoped Hermes agent can request `diagnose_node`. Cross-node `compare_chain_state` requires workspace access.

## Switch a read route

Keep independently synchronized clients running in one workspace. Select two nodes at the same post-genesis height on **Compare nodes**. To create a protected route, use the first as witness and the second as the read target. The following commands create a protected route, query it, preview a switch and swap the two live nodes without disabling verification.

```text
neo-nexus --create-guarded-route-json neonexus.db team-rpc SECOND FIRST
neo-nexus --routed-rpc-json neonexus.db team-rpc getblockcount
neo-nexus --plan-route-handoff-json neonexus.db team-rpc SECOND FIRST
neo-nexus --handoff-read-route-json neonexus.db team-rpc SECOND FIRST
```

A route retains a verified checkpoint. Each routed query checks the target against that height. Later blocks can still diverge. Named routes apply to CLI, assistant and workspace Hermes queries. They leave normal RPC ports, signer assignments and consensus duties untouched. Avoid sharing a live LevelDB or RocksDB directory across processes. Independent chain stores require initial synchronization, offline replay or compatible snapshots and additional disk space.

The assistant commands are `create guarded route team-rpc FIRST`, `plan route handoff team-rpc FIRST` and `handoff route team-rpc FIRST` with SECOND selected. The preview reads configuration only. A switch rechecks live evidence before publishing the new membership in a single transaction. To replace an offline target, select another live replica while keeping the existing witness. Promoting a standby consumes its approval. Select a new standby to re-enable automatic recovery. Unresolved reply differences for the proposed pair block its promotion even if the two nodes trade roles.

## Check a block range

Use **Compare nodes** or run these checks against two running clients on the same network.

```text
neo-nexus --audit-blocks-json neonexus.db FIRST SECOND 100 120
neo-nexus --audit-blocks-json neonexus.db FIRST SECOND 107 107 8
neo-nexus --chain-disputes-json neonexus.db FIRST
```

The first command checks all 21 heights, including both endpoints. Inspect `block_mismatches`, `state_mismatches` and `incomplete` even if both tips agree. Each request covers at most 64 blocks. The second command checks up to eight transactions at block 107 starting with the ninth. Use `execution.next_offset` for another page. A successful transaction page covers only the requested page. Other clients may corroborate a mismatch. Replicas running identical code can share a bug.

The third command lists up to 20 unresolved monitoring records involving FIRST. Omit the node for workspace results. **Compare nodes** offers the same history with links to recheck the affected range. A workspace-authorized Hermes client can use `list_chain_disputes` for the selected node.

For a deeper read-only comparison, run `neo-nexus --trace-execution-json neonexus.db FIRST SECOND 107 0`. The corresponding chat request is `trace execution 107 0 SECOND`. Inspect the first output difference within up to 64 transactions, then compare each witness's transaction result separately from its block and state result. A successful page may cover only part of a block. Check `all_transaction_outputs_agree` and the total transaction count.

The monitor saves the transaction offset for an unresolved state mismatch and validates the original inputs before resuming. A previously differing output must agree again before an unchanged block can clear the incident. Check `execution_review` in the progress and dispute reports for saved locations.

Workspace schema 7 persists pending intervals separately from disagreements. Back up the complete workspace with all managers stopped before upgrading. Gaps that older versions never recorded cannot be reconstructed automatically. The first pass checks up to eight recent heights. Subsequent passes check up to 64 heights, including rotating retries for missed or incomplete blocks. An empty queue only covers known monitoring gaps.

Use `--audit-progress-json neonexus.db FIRST` or the workspace Hermes tool `get_audit_progress` to inspect saved progress. The assistant command `run audit SECOND` asks for confirmation before running one pass with the selected node. Its CLI equivalent is `--run-audit-json neonexus.db FIRST SECOND`. Both update saved observations while leaving monitoring settings unchanged. Inspect `sampled_heights` for exact coverage. The regular range query remains read-only.

Guarded reads and switches require a clear catch-up queue. They also recheck the previous checkpoint and every intervening height. When more than 64 blocks remain between the route checkpoint and tip, the verified prefix advances without changing the route target. Repeat the request until it succeeds or reports missing or conflicting evidence.

## Reproduce the compatibility check

To exercise recovery with four local validators, set `NEONEXUS_TEST_NEO_GO` to the path of a trusted neo-go executable and run `cargo test --locked --test integration live_private_route_recovery -- --ignored --nocapture`. The test creates disposable wallets in a temporary workspace, waits for block production, stops the read target and checks recovery against two other replicas. A validator outage may delay block production during a view change.

When an unguarded route target is stopped or failed with no remaining PID, use `--recover-read-route-json neonexus.db ROUTE OLD WITNESS NEW`. Both live replicas must match the stored checkpoint and each other at the witness tip. Inspect saved evidence with `--read-routes-json neonexus.db`.

Use `guard route ROUTE WITNESS` in the assistant to require agreement on both chain evidence and business replies. Append a standby ID to enable one automatic switch after an unexpected process failure with RPC monitoring enabled. Use `route rpc ROUTE getblockhash [1]` for an indexed read and `route incidents ROUTE` to inspect unresolved differences. CLI equivalents are `--route-query-json neonexus.db ROUTE getblockhash "[1]"` and `--route-incidents-json neonexus.db ROUTE`. Neo X latest reads use the verified block number. Moving tips can require retries for live queries. JSON formatting conventions can differ between clients, so investigate rejected replies before drawing conclusions about execution. See the [assistant guide](assistant.zh-CN.md) for details.

After a protected handoff, ask the assistant for `route balance ROUTE ADDRESS` or `route governance ROUTE` to check both validators at the same height. For an included transaction, use `route receipt ROUTE` and enter its public hash in the form. Check execution status separately from agreement between nodes.

Use a disposable workspace and verified builds of neo-go v0.122.0 and v0.117.0. The following sequence was exercised on Windows with locally compiled binaries. The older client is suitable for this private lab. It cannot load the public network configuration containing Huyao.

1. Start four v0.122.0 validators. Confirm that heights increase and each validator sees three peers.
2. Add one v0.117.0 observer from the lab page. Let it catch up. The observer should have four peer connections and no validator wallet.
3. Select a validator first and the observer second. Compare at the latest common block. Repeat after several blocks. Both the block and state root must agree. Use a read route in both directions and check that switching to an unrelated lab is refused.
4. Stop the observer only. Rebind its installed runtime to v0.122.0 and start it. Check the storage recovery message, the next persisted height and the comparison. In this test the existing database resumed from height 19 and verified at height 20.
5. Stop the lab when done. If you need a clean copy, create another lab and keep the old workspace separate.

The default configuration omits optional Pprof flags rejected by v0.117.0. The observed upgrade is evidence for these builds on this lab. Validate storage formats and protocol compatibility separately for other upgrades. The test did not cover downgrades, different client languages, public networks or real-asset transactions.
