# NeoNexus Gap Register — archive, second volume

The round-by-round closure entries from the seventy-seventh through the
ninetieth rounds, moved here verbatim from
[`NEONEXUS_GAP_REGISTER.md`](NEONEXUS_GAP_REGISTER.md) so that file stays inside
the maintenance-file line limit the source-quality gate enforces. Nothing in
this archive is open work: the live register keeps the status table, the
entries that are still open, and the closures from the ninety-first round
onwards. The earlier closures from the thirty-second through seventy-sixth
rounds are in
[`NEONEXUS_GAP_REGISTER_ARCHIVE.md`](NEONEXUS_GAP_REGISTER_ARCHIVE.md).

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
