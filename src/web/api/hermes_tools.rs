//! The MCP tools a node's guest agent can discover and call.
//!
//! Kept apart from the JSON-RPC envelope in `hermes_mcp.rs`: the envelope is
//! about authentication, the agent gate and error codes, while this module is
//! about what each tool does. They change for different reasons, and the
//! catalogue plus the dispatch together were most of that file.

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

use crate::agents::HermesAgentAssociation;
use crate::core::node::NodeConfig;
use crate::core::operations::{EventKind, EventSeverity, NewRuntimeEvent};
use crate::web::WebState;

use super::hermes_mcp::McpRequest;

/// How much of a node's log the agent's tail tool reads, and how many lines
/// it will return from it.
///
/// Both numbers are declared in the catalogue and enforced by the
/// dispatcher. The tool used to advertise an unbounded `lines` and clamp it
/// in silence, so a model that asked for a thousand lines was handed five
/// hundred and read them as the whole tail — while its sibling
/// `get_runtime_events` declared its bound and refused anything outside it.
const LOG_WINDOW_BYTES: usize = 64 * 1024;
pub(crate) const MAX_LOG_LINES: usize = 500;

/// The tool catalogue for one credential scope.
///
/// One list answers two questions that must not drift apart: what this
/// credential may call, and what a stored skill is allowed to name. A step
/// naming a tool the catalogue no longer offers is a procedure that cannot
/// run, so skill validation reads this and nothing else.
pub(crate) fn catalogue(confined: bool) -> Vec<Value> {
    let tools = json!([
        {
            "name":"get_alert_status",
            "description":"Read this node's alert scope, delivery attempts and pending retries. No destination or payload is returned.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        },
        {
            "name":"get_consensus_monitor",
            "description":"Read the last automatic N3 validator or public Neo X dBFT check, including stale or unavailable evidence. Omission does not imply downtime.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        },
        {
            "name":"inspect_consensus_witnesses",
            "description":"Verify N3 witnesses from the configured inspection source or public Neo X dBFT seals. N3 reports key fingerprints, Neo X ECDSA reports addresses and BLS proves only a group signature. Omission does not imply downtime.",
            "inputSchema":{"type":"object","properties":{"count":{"type":"integer","minimum":1,"maximum":16},"end_height":{"type":"integer","minimum":1,"maximum":u32::MAX}},"additionalProperties":false}
        },
        {
            "name":"inspect_node_identity",
            "description":"Check network ID, genesis and height. The configured N3 inspection source may supply public chain data without proving local progress. On Neo N3 compare the bound public key against committee, validators and role designations, including NeoFS Alphabet.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        },
        {
            "name": "diagnose_node",
            "description": "Correlate stored chain health, recent block progress, log findings, validator membership and whether the bound signer backend is loaded in this workbench. Returns evidence and next actions without changing the node.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "get_node_status",
            "description": "Inspect process status, chain health verdict, restart hold, ports, signer lease, whether its backend is loaded and whether its signing identity is ready, RPC health and the lifecycle action budget the circuit breaker enforces for this node, with the block height the RPC probe returned. Peer count and sync progress are not measured by this tool: use get_peer_health and diagnose_node.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "get_node_config",
            "description": "Inspect declarative configuration, role, ports, network, storage engine, chain data directory when resolvable, grouping labels, wallet binding, signer lease, automatic-restart hold, runtime version pin, inspection source, identity witness and identity watches for this node, with the copilot enrolment, the last heartbeat this console recorded and whether the agent still counts as alive. The signer lease says whether the bound backend is loaded in this workbench and whether it is ready to sign (a NeoOS service needs its restricted signing identity), with its label, kind and Neo N3/Neo X signing capabilities. A credential confined to one instance receives the binary's file name and no host paths, and is not told the id or name of another instance serving as an inspection source or identity witness.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "get_node_logs",
            "description": "Fetch recent log observations and tail output from this node, at most 500 lines from the last 64 KiB it wrote.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "lines": { "type": "integer", "minimum": 1, "maximum": MAX_LOG_LINES, "default": 50 }
                }
            }
        },
        {
            "name": "get_runtime_events",
            "description": "Read this node's recent journal entries, newest first, including the actions this agent took and the watchdog decisions it did not. Messages are redacted, and a credential confined to one instance does not see another instance named.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 50 }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "get_workspace_events",
            "description": "Read the workspace's own journal entries, newest first: the ones that belong to no single instance, such as a monitor that could not read what it watches. A failed read is a warning entry and the read working again is an information entry of the same kind, so both ends of an outage are here. Node history stays in get_runtime_events. Messages are redacted, and a credential confined to one instance does not see another instance named.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 20 },
                    "kind": { "type": "string", "description": "One event kind label, such as node-roles-unreadable." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "get_monitoring_health",
            "description": "Read whether the monitoring this workspace runs can read what it watches. Each row names one read, answers whether it works right now, and carries the newest journal entry that says it failed; a later entry saying the read works again is not a failure and is not shown here. An entry records a moment rather than a state, and a readable row says the read works, not that a monitor is switched on. Messages are redacted, and a credential confined to one instance does not see another instance named in them.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "restart_node",
            "description": "Perform an autonomous safe restart of the node instance. Requires the autonomous-healing grant, is refused while an operator holds automatic restarts of this node, and shares a budget of 5 lifecycle actions per hour.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "reason": { "type": "string", "default": "Hermes autonomous recovery" }
                }
            }
        },
        {
            "name": "stop_node",
            "description": "Gracefully stop this node instance (quiesce process and release ports). Requires the autonomous-healing grant, is refused while an operator holds automatic restarts of this node, and shares a budget of 5 lifecycle actions per hour.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "reason": { "type": "string", "default": "Hermes autonomous shutdown" }
                }
            }
        },
        {
            "name": "start_node",
            "description": "Start this node instance with supervised monitoring. Requires the autonomous-healing grant, is refused while an operator holds automatic restarts of this node, and shares a budget of 5 lifecycle actions per hour.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        },
        {
            "name": "smoke_test_node",
            "description": "Run bounded --version/--help probes against this node's installed binary. This does not call the node's RPC, does not check its ports and does not test the running instance — use get_node_status and diagnose_node for those. Requires the autonomous self-healing grant for this instance. Limited to 10 sweeps per hour.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        },
        {
            "name": "get_node_iac",
            "description": "Export cloud launch template and IaC manifests (AWS CloudFormation, Terraform HCL, Kubernetes Pod YAML, Docker run command, or JSON spec)",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "format": {
                        "type": "string",
                        "enum": ["cloudformation", "terraform", "k8s", "docker", "json", "cli"],
                        "default": "k8s"
                    }
                }
            }
        },
        {
            "name": "check_config_drift",
            "description": "Compare the node's on-disk managed configuration (and neo-cli sidecars) against workspace expectations",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "get_plugin_state",
            "description": "Read which launch-configuration plugins apply to this node, which are enabled for its next launch, and which the runtime decides itself. This reads the workspace record, not the running process: it does not confirm that a running node loaded what the record says. Changes nothing.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "get_role_capabilities",
            "description": "Read this node's current duty and every role with its label, description, signer requirement, whether this node client supports it (supported, unsupported or unverified) with the reason when not, and whether this build can launch it for this node with the reason when not. Read only; no duty is changed.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "get_peer_health",
            "description": "Read a running node's peer counts and connectivity over local RPC. Missing counts are unknown. Peer addresses and endpoints are omitted.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "get_mempool_status",
            "description": "Read a running node's pool depth, optional verified and unverified counts, and congestion over local RPC. Missing counts are unknown. Transaction identifiers and endpoints are omitted.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "query_node_rpc",
            "description": "Run one read-only JSON-RPC method against this node, from the same curated allowlist the node page console uses. Methods outside the allowlist are refused and nothing is signed or broadcast. Every call is journalled on this node as an agent console command, and the answer is clipped to 16 KiB with the size of the whole answer named.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "method": { "type": "string" },
                    "params": { "type": "array", "default": [] }
                },
                "required": ["method"],
                "additionalProperties": false
            }
        },
        {
            "name":"get_upgrade_review",
            "description":"Read this node's latest scheduled upgrade acceptance and witness evidence. A hold placed by another node on the same network is reported without naming that node. Read only.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        },
        {
            "name":"get_runtime_history",
            "description":"Read up to 32 recent changes of this node's installed runtime, its compatible installed packages (package id, version, digest and whether it is the current binding) and its prior package registration, so plan_runtime_change can name one. Does not execute the binary.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        },
        {
            "name":"plan_runtime_change",
            "description":"Check an installed package digest, compatibility and effects for this node. Pass package_id or rollback=true. Read only, no process start or database restore.",
            "inputSchema":{"type":"object","properties":{"package_id":{"type":"string"},"rollback":{"type":"boolean"}},"additionalProperties":false}
        }
    ]);
    let mut tools = match tools {
        Value::Array(tools) => tools,
        other => vec![other],
    };
    // Everything below reads past this instance: another node's evidence, a
    // workspace route, a network-wide checkpoint, or the workspace export
    // itself. A credential confined to one instance is not offered them and is
    // refused with the reason if it asks anyway. The node's own version,
    // upgrade and runtime history are in the list above — they were withheld
    // here too, which left the copilot unable to see whether its own node had
    // an upgrade waiting.
    if !confined {
        tools.push(json!({
            "name":"verify_route_view",
            "description":"Check an account balance, a public transaction receipt or N3 governance through a guarded route. Supply a public address for balance, a public transaction hash for receipt and no subject for governance. Never send private material.",
            "inputSchema":{"type":"object","properties":{"route":{"type":"string"},"view":{"type":"string","enum":["balance","governance","receipt"]},"subject":{"type":"string","maxLength":66}},"required":["route","view"],"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"plan_route_handoff",
            "description":"Preview a guarded read route switch from this node to another replica. No live checks, publication, process or signer changes.",
            "inputSchema":{"type":"object","properties":{"route":{"type":"string"},"target":{"type":"string"}},"required":["route","target"],"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"query_read_route",
            "description":"Read a named workspace route with public JSON-RPC parameters. Check assurance and witness before relying on results. Guarded queries may advance verified checkpoints and journal mismatches.",
            "inputSchema":{"type":"object","properties":{"route":{"type":"string"},"method":{"type":"string"},"params":{"type":"array"}},"required":["route","method"],"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"get_route_incidents",
            "description":"List up to 128 unresolved response differences for a workspace route. Excludes RPC input and response payloads.",
            "inputSchema":{"type":"object","properties":{"route":{"type":"string"}},"required":["route"],"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"get_replica_report",
            "description":"Compare the saved N3 replica creation receipt with the current cache. This does not verify live state.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"plan_verified_replica",
            "description":"Preview replay of cached N3 blocks into a fresh node. Read only. Does not launch a process, create a node or change routing.",
            "inputSchema":{"type":"object","properties":{"name":{"type":"string"},"package_id":{"type":"string"},"height":{"type":"integer","minimum":1,"maximum":u32::MAX}},"required":["name","package_id"],"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"get_inspection_source",
            "description":"List the N3 inspection source, optional identity witness, dependent nodes and candidates in the same network. Candidate chain identity is checked only when binding.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"get_identity_monitor",
            "description":"Read the last N3 membership sample, age and public key watch IDs. This is historical evidence only.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"get_block_cache_review",
            "description":"Read the last persisted N3 checkpoint review, hold status, expected and observed evidence. A clear sample does not cover every block.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"get_block_cache",
            "description":"Read the latest saved N3 checkpoint for this network. With verify=true compare this running node against the saved hash and state root at the latest or specified checkpoint. Use backfill=true to read historical verification progress. Use admission=true to inspect the cache witness and last paired batch.",
            "inputSchema":{"type":"object","properties":{"backfill":{"type":"boolean"},"admission":{"type":"boolean"},"verify":{"type":"boolean"},"height":{"type":"integer","minimum":0,"maximum":4294967295u64}},"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"get_consensus_overview",
            "description":"Read the selected managed private lab's validator processes, dBFT threshold and observed height agreement. These do not establish actual signing.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_audit_progress",
            "description": "Show persisted cross-client sampling, pending catch-up and unresolved disagreements involving this node, with the monitoring policy. A sample does not verify history before monitoring began.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "list_chain_disputes",
            "description": "Read up to 20 unresolved monitoring records involving this node, including historical evidence and the remaining height interval. Use compare_chain_state to recheck live data.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "compare_chain_state",
            "description": "Compare a workspace peer at a single height or supply from_height and height for an inclusive audit of up to 64 blocks. Set tx_offset with one height for eight transaction outputs, or trace=true for up to 64 at the requested height. Check all_transaction_outputs_agree for whole-block coverage. A range audit may consult up to two additional local peers for a mismatch.",
            "inputSchema": { "type":"object","required":["peer_id"],"properties":{
                "peer_id":{"type":"string"},"height":{"type":"integer","minimum":0},
                "from_height":{"type":"integer","minimum":0},"tx_offset":{"type":"integer","minimum":0,"maximum":9999},"trace":{"type":"boolean"}
            }, "additionalProperties": false }
        }));
        tools.push(json!({
            "name": "get_signer_profiles",
            "description": "Read the signer backends loaded in this workbench, which one serves the console or public relay route, and each backend's id, label, kind, roles, single key id when known, whether its signing identity is ready and its signing capabilities. No file path, endpoint or credential is returned. A node bound to a backend that is not loaded in this workbench cannot sign.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_wallet_profiles",
            "description": "Read the NEP-6 wallet profiles registered in this workspace with id, label, primary address, wallet version, digest, account counts (total, encrypted, default, watch-only), validation time, last use and the node leasing each profile. No file path or secret is returned. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_neofs_status",
            "description": "Sample the workspace's registered NeoFS metrics endpoints and report each service's name, kind, port, supervised lifecycle state, reachability, health, epoch and placement flags. A failed sample is reported unreachable with its error, not as a healthy value. No process is changed. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_runtime_inventory",
            "description": "Read the runtime installations registered in this workspace with package id, label, client, version, SHA-256 digest, size, signature state, install time, whether the recorded binary is present now and its binary state label. No host path is returned. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_private_labs",
            "description": "Read every managed private lab in this workspace grouped by network magic, with each lab's member count, members (id, name, client, version, process status, duty, RPC and P2P ports) and validator quorum overview (configured, required, running, process margin, condition, samples). Heights stay null when no current sample exists. No process is changed. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_workspace_nodes",
            "description": "Read every node registered in this workspace with id, name, recorded duty label and slug (null when none), wallet profile id, signer binding (backend id, key id, whether the backend is loaded and whether its signing identity is ready), Hermes copilot enrolment (enabled, autonomous healing, last heartbeat, reported version when given and whether it counts as alive, or null when unenrolled), client, version, process status, network, RPC, P2P and WebSocket ports, private lab magic when it belongs to a lab, grouping labels (environment, owner, tags), stored observation health label (null when never observed), restart hold and runtime version pin. Stored records do not prove a live process or listener. No host path is returned. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_workspace_identity",
            "description": "Read every node identity binding in this workspace: each node id and name, its inspection source and identity witness (id, name, whether that reader node is running, chain magic and genesis) when configured, and the watched duty and fingerprint list ordered by duty and fingerprint. Unconfigured bindings are null and a node with no watches reports an empty list. No host path is returned. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_workspace_skills",
            "description": "Read every stored agent skill procedure in this workspace grouped by node with node id and name: each skill reports id, name, description, origin (operator or agent), state (proposed, enabled, disabled or rejected), whether the procedure can still be followed on this build (runnable and blocked_reason judged against the instance credential catalogue), step count, the tool and note of each step, rationale, created and updated times, and self-reported use and helped counts with last use time. Skills are procedures, not grants, and reading one changes nothing. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_workspace_upgrade_reviews",
            "description": "Read every stored runtime-upgrade acceptance review in this workspace with node id and name, whether it is still pending, and the review detail (sequence, scope, baseline witness, starting height, replacement, status, progress and required heights, common tip, conflicts and summary), plus each pending review's scope hold naming the subject node and the other nodes on the same client-family, network and lab scope whose scheduled upgrades it holds. Read only; nothing is restarted or upgraded. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_read_routes",
            "description": "Read every read route configured in this workspace with its name, current target node id and name, network id, genesis, saved checkpoint (height, block hash, state root), optional guard witness and standby node ids and names, and unresolved query incident count. This does not verify the route live: use verify_route_view or query_read_route. No process or route is changed. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_fleet_readiness",
            "description": "Read the workspace readiness verdict (ready, review or blocked), score, node counts, findings across every node with each finding severity, title, detail and suggested resolution surface, and each node's checks. Returns the same payload as GET /api/readiness computed from stored workspace state without changing or starting anything. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_plugin_inventory",
            "description": "Read every node registered in this workspace with its applicable plugins (id, name, category, description, whether enabled, what decides it and whether a restart is required) and recorded plugin installation packages (plugin id, SHA-256 digest, package and expanded sizes, file count, install time, whether the files are present now and a state label). No host path is returned. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_workspace_alert_status",
            "description": "Read workspace-level alert delivery scope, minimum severity, key event kind coverage, queued, in-flight and retrying counts, next retry and cooldown times, recent delivery outcomes and a summary. Destinations, response bodies and raw messages are never returned. This differs from get_alert_status, which reports only the selected node delivery scope. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_workspace_policies",
            "description": "Read workspace operational policies: watchdog automatic restart (enabled, maximum attempts, base and maximum delay seconds, jitter), RPC health monitor (enabled, interval seconds), observation pass budget (maximum nodes per tick, probe timeout seconds) and runtime upgrade scheduling (enabled, catalog profile, interval minutes, signed catalog requirement, nodes per run, maintenance window, wave delay, last checked and applied times). A failed read is an error, not a default policy. No credential or host path is returned. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_federation_status",
            "description": "Read the federation monitor policy (enabled, interval seconds) and every configured remote server with id, name, base URL, description, enabled flag, whether its latest stored probe still describes the peer now, the not-current reason when it does not (Disabled, Monitor off, Old URL or Stale) and the latest probe status, counts and message when one exists, plus summary counts. A stored probe is historical evidence, not a live check. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_workspace_snapshots",
            "description": "Read every fast-sync snapshot registered in this workspace with id, label, network, runtime, expected and verified SHA-256, verification time, recorded size, download size cap, whether a download URL is recorded, stage (declared, downloadable, cached or verified), import mode, whether the archive can be applied, cached file state and label, and compatible nodes with whether their data directory is known. No host path or URL is returned. A stored record does not prove the cached file is usable now. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_workspace_backups",
            "description": "Read the workspace backup export directory state (directory or missing) and list completed backup archives written there with file name, byte size and modification time, newest first. Temporary files, unrelated files and directories are not listed. A missing export directory is reported as missing, while a path that is not a directory or cannot be read is an error, not an empty list. No host path is returned. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_workspace_jobs",
            "description": "Read workspace background jobs newest first with id, lane, description, status (running, done or failed), result or failure detail, progress stage, counts, percent and summary while running, and start and finish times, plus counts by status. Returns what GET /api/jobs returns; reading does not start, stop or change a job. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_workspace_logs",
            "description": "Read every node log file state in the workspace (file, missing, not_a_file or unreadable) with node id, name, client, process status, byte size and modification time when regular, and the inspection error when unreadable. Paths are not returned and log contents are not read; use get_node_logs for this node tail. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_runtime_catalog_profiles",
            "description": "Read every runtime catalog profile registered in this workspace with id, label, enabled flag, source kind (remote or local) with the remote URL or local file name only, signature source kind and detail, whether a signature public key is configured, the Ed25519 public key, size limit, last load time, last signature verification state and last loaded bytes. Full local paths are not returned. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_host_health",
            "description": "Read this host's current health snapshot: capture time, CPU and memory usage percentages, total, used and available memory bytes, host process count, and each supervised node process (node id and name, pid, status, CPU and memory) plus missing processes. Also reports the watchdog policy (enabled, maximum restart attempts) and nodes whose automatic restart budget is exhausted. A failed read is an error, not a zero reading. No host path is returned. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_workspace_access_keys",
            "description": "Read every API token registered in this workspace with id, display id, name, permission grants, creation and expiry times and whether the token has expired. Secret hashes and plaintext secrets are never returned. Reading changes nothing. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_signer_audit",
            "description": "Read the signer service's current key and caller inventory and its newest 50 audit entries with id, time, action, outcome, key and caller ids with labels, transaction id, origin, reason and detail. No private key material, token or file path is returned. Reading changes nothing. A confined credential is not offered it.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "take_snapshot",
            "description": "Create a point-in-time safety backup of the whole workspace before upgrades or dangerous operations. At most 3 per hour, counted across the whole workspace journal, so an operator's own exports count too.",
            "inputSchema": { "type": "object", "properties": {} }
        }));
    }
    // The skill tools are node-scoped: they read and write this instance's
    // own procedure list, so a confined credential is still offered them.
    tools.extend(super::hermes_skills::definitions());
    tools
}

/// `tools/list`: the catalogue, with the argument schema for each tool.
///
/// A credential confined to one instance is not offered the tools that reach
/// outside it, so the answer depends on `confined` rather than on the caller
/// filtering it out afterwards.
pub(super) fn list(req: &McpRequest, confined: bool) -> Response {
    let tools = catalogue(confined);
    Json(json!({
        "jsonrpc": "2.0",
        "id": req.id,
        "result": { "tools": Value::Array(tools) }
    }))
    .into_response()
}

/// The lock key a whole-workspace export takes.
///
/// Every other budgeted tool holds this node's lock, because its budget is
/// this node's journal. An export writes the whole workspace and is counted
/// across it, so two instances exporting together must not each read a count
/// under the limit and both act — they take this one key instead. It cannot
/// collide with a node id: those are generated and carry a `node-` prefix.
const WORKSPACE_ACTION_KEY: &str = "workspace";

/// The tools that count this node's journal before they act.
///
/// Each of them reads a count and then does something irreversible, so the
/// count and the action have to be one step — see
/// [`WebState::agent_action_guard`].
const BUDGETED_TOOLS: &[&str] = &[
    "restart_node",
    "stop_node",
    "start_node",
    "smoke_test_node",
    "take_snapshot",
    "propose_skill",
    "record_skill_outcome",
];

/// What an agent may learn about an inspection source or identity witness.
///
/// A confined credential belongs to one instance; naming the other instance a
/// check depends on would leak a node the credential may not address. It still
/// learns whether a binding exists, its chain magic and whether the source is
/// currently running, which is what the checks need to be explained.
fn identity_source_view(
    source: Option<&crate::core::inspection::Source>,
    confined: bool,
) -> serde_json::Value {
    let Some(source) = source else {
        return serde_json::Value::Null;
    };
    serde_json::json!({
        "configured": true,
        "source_id": if confined {
            serde_json::Value::Null
        } else {
            serde_json::Value::String(source.id.clone())
        },
        "source_name": if confined {
            serde_json::Value::Null
        } else {
            serde_json::Value::String(source.name.clone())
        },
        "network_magic": source.magic,
        "running": source.running,
    })
}

/// Only a local, explicitly requested status probe. No RPC payload goes
/// into the response. A version without a magic does not verify a network.
fn read_status(
    target: &NodeConfig,
    lab_magic: Option<u32>,
    current: &dyn Fn() -> bool,
) -> (&'static str, Option<u64>) {
    use crate::web::node_diagnosis::{block_index, block_index_from_count, network_compatible};
    let timeout = std::time::Duration::from_millis(500);
    if target.node_type.family() == crate::types::ChainFamily::NeoX {
        let report = crate::rpc_health::probe_while(
            target.node_type.family(),
            &crate::rpc_health::node_rpc_endpoint(target),
            timeout,
            current,
        );
        // A saturating index + 1 has two possible inputs at the limit.
        if report.block_count == Some(u64::MAX) {
            return ("Neo X block count saturated", None);
        }
        return (
            report.status.label(),
            block_index_from_count(target, report.block_count.as_ref()),
        );
    }
    let sample =
        crate::observe::probe_n3_head(target, timeout, crate::web::time::now_unix(), current);
    if !sample.head_ok {
        return ("block count request failed", None);
    }
    if !network_compatible(target, &sample, lab_magic) {
        return ("network mismatch", None);
    }
    if crate::observe::neo_n3::saturated_count(target.node_type, sample.block_height.value()) {
        return ("responding (neo-rs block count saturated)", None);
    }
    let Some(index) = block_index(target, &sample) else {
        return ("invalid block count", None);
    };
    if target.network == crate::types::Network::Private || sample.observed_magic.value().is_none() {
        ("local reading (network unverified)", Some(index))
    } else {
        ("responding (network matched)", Some(index))
    }
}

fn status_response(
    state: &WebState,
    node: &NodeConfig,
    id: Option<&Value>,
    healing_status: bool,
    lab_magic: Option<u32>,
    current: &dyn Fn() -> bool,
) -> Response {
    // Height, peers and sync are the three numbers a healing agent
    // decides on, so each is reported as measured or named as not
    // measured. An absent reading is never rendered as a zero: an
    // agent told "0 peers" restarts a node that is only catching up.
    let (health, height) = if node.rpc_port == 0 {
        ("p2p_only_hardened (RPC disabled)", None)
    } else if !node.status.is_running() {
        ("not probed (process not running)", None)
    } else {
        let reading = read_status(node, lab_magic, current);
        if !current() {
            // The live wrapper will return the original reason for cancellation.
            return LiveReadError::Changed.response(id, "");
        }
        reading
    };
    let height = height.map_or_else(
        || "unknown".to_owned(),
        |index| format!("{index} (zero-based block index)"),
    );
    let signer_binding = match state.workspace.load_node_signer_key(&node.id) {
        Ok(binding) => binding,
        Err(err) => return read_failed(id, "the signer binding", &err),
    };
    let signer_desc = signer_binding.map_or_else(
        || "unbound".to_string(),
        |k| {
            let registry = state.custody().registry();
            match registry.backend(&k.backend_id) {
                Ok(backend) if backend.signing_ready() => format!(
                    "{}/{} ({} backend loaded)",
                    k.backend_id,
                    k.key_id,
                    backend.profile().kind.slug()
                ),
                Ok(backend) => format!(
                    "{}/{} ({} backend loaded, signing identity missing)",
                    k.backend_id,
                    k.key_id,
                    backend.profile().kind.slug()
                ),
                Err(_) => format!(
                    "{}/{} (backend not loaded in this workbench)",
                    k.backend_id, k.key_id
                ),
            }
        },
    );
    let chain_health = match state.workspace.load_node_health(&node.id) {
        Ok(row) => row.map_or_else(
            || "not judged".to_string(),
            |h| match crate::web::time::now_unix().checked_sub(h.evaluated_at_unix) {
                Some(age) => format!(
                    "last saved {} ({age}s ago, current state unverified)",
                    h.state.label()
                ),
                None => "unknown (saved verdict dated in the future)".into(),
            },
        ),
        Err(err) => return read_failed(id, "the chain health verdict", &err),
    };
    let restart_held = match state.workspace.node_restart_hold(&node.id) {
        Ok(hold) => hold.is_some(),
        Err(err) => return read_failed(id, "the restart hold", &err),
    };
    let lifecycle_line = match lifecycle_budget(state, node) {
        LifecycleBudget::Counted { recent, limit } => {
            format!("{recent}/{limit} used in the last hour")
        }
        // The same answer the lifecycle tools act on: a journal that
        // cannot be read makes them refuse, so it is not a zero.
        LifecycleBudget::Unknown => {
            "unknown (the journal could not be read; lifecycle action tools refuse to act)"
                .to_string()
        }
    };
    let status_text = format!(
        "Node: {}\nStatus: {}\nChain Health: {}\nRestart Held: {}\nClient: {}\nNetwork: {}\nP2P Port: {}\nRPC Port: {}\nRPC Health: {}\nBlock Height: {}\nPeers / Sync: not measured by this tool; call get_peer_health for live peer connectivity and diagnose_node for block progress\nPID: {:?}\nSigner Lease: {}\nAutonomous Self-Healing: {}\nLifecycle Budget: {}",
        node.name,
        node.status.label(),
        chain_health,
        restart_held,
        node.node_type,
        node.network,
        node.p2p_port,
        if node.rpc_port == 0 { "disabled".to_string() } else { node.rpc_port.to_string() },
        health,
        height,
        node.pid,
        signer_desc,
        healing_status,
        lifecycle_line,
    );
    Json(json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{ "type": "text", "text": crate::redaction::hide_model_locations(&crate::redaction::redact_multiline(&status_text)) }]
        }
    }))
    .into_response()
}

fn compare_chain_tool(
    state: &WebState,
    node: &NodeConfig,
    arguments: &Value,
    request: crate::core::chain_comparison::RouteRequest<'_>,
) -> anyhow::Result<Value> {
    use crate::core::chain_comparison::{InteractivePair, Window};
    let repo = state.engine_state().repository;
    let peer_id = arguments["peer_id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("peer_id is required"))?;
    let peer = repo
        .node_by_id(peer_id)?
        .ok_or_else(|| anyhow::anyhow!("peer node not found"))?;
    let number = |key: &str| {
        arguments
            .get(key)
            .map(|value| {
                value
                    .as_u64()
                    .ok_or_else(|| anyhow::anyhow!("invalid {key}"))
            })
            .transpose()
    };
    let height = arguments
        .get("height")
        .map(|v| {
            v.as_u64()
                .ok_or_else(|| anyhow::anyhow!("expected an unsigned block height"))
        })
        .transpose()?;
    let trace = arguments
        .get("trace")
        .map(|v| {
            v.as_bool()
                .ok_or_else(|| anyhow::anyhow!("expected trace boolean"))
        })
        .transpose()?
        .unwrap_or(false);
    let pair = InteractivePair {
        repo: &repo,
        labs: &repo.lab_groups()?,
        nodes: &[],
        left: node,
        right: &peer,
        request,
    };
    if trace || arguments.get("from_height").is_some() || arguments.get("tx_offset").is_some() {
        let through = height
            .ok_or_else(|| anyhow::anyhow!("height is required for a range or transaction page"))?;
        let from = number("from_height")?.unwrap_or(through);
        let offset = number("tx_offset")?
            .map(usize::try_from)
            .transpose()
            .map_err(|_| anyhow::anyhow!("invalid tx_offset"))?;
        let window = Window::selection(from, through, offset, trace)?;
        return InteractivePair {
            nodes: &repo.list_nodes()?,
            ..pair
        }
        .audit(window)?
        .json();
    }
    Ok(serde_json::to_value(pair.compare(height)?)?)
}

fn read_route_tool(
    state: &WebState,
    arguments: Value,
    view: bool,
    request: crate::core::chain_comparison::RouteRequest<'_>,
) -> anyhow::Result<Value> {
    use crate::core::chain_comparison::{routed_read_while, RouteView};
    let repo = state.engine_state().repository;
    if view {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Input {
            route: String,
            view: String,
            subject: Option<String>,
        }
        let input: Input = serde_json::from_value(arguments)
            .map_err(|_| anyhow::anyhow!("Expected route, view and optional public subject"))?;
        let view = match (input.view.as_str(), input.subject.as_deref()) {
            ("balance", Some(s)) if !s.is_empty() && s.len() <= 42 => RouteView::Balance(s),
            ("governance", None) => RouteView::Governance,
            ("receipt", Some(hash)) => RouteView::Receipt { hash, expected:None },
            _ => anyhow::bail!("Provide the public address for balance, transaction hash for receipt, or no subject for governance"),
        };
        return view.read_while(&repo, &input.route, request);
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Request {
        route: String,
        method: String,
        #[serde(default)]
        params: Vec<Value>,
    }
    let input: Request = serde_json::from_value(arguments)
        .map_err(|_| anyhow::anyhow!("Expected route, read method and public parameter array"))?;
    Ok(serde_json::to_value(routed_read_while(
        &repo,
        &input.route,
        &input.method,
        Value::Array(input.params),
        Some(request),
    )?)?)
}

enum LiveReadError {
    Expired,
    Disabled,
    Changed,
    Unavailable,
    Failure(String),
}

impl LiveReadError {
    fn message(&self) -> &str {
        match self {
            Self::Expired => "The operator session expired.",
            Self::Disabled => "This guest agent is not enabled.",
            Self::Changed => "The node selection changed. Read its status again.",
            Self::Unavailable => "The live RPC task is unavailable.",
            Self::Failure(reason) => reason,
        }
    }

    fn response(&self, id: Option<&Value>, warning: &str) -> Response {
        let (status, code) = match self {
            Self::Expired => return crate::web::router::authentication_required(),
            Self::Disabled => (StatusCode::FORBIDDEN, -32002),
            _ => (StatusCode::OK, -32000),
        };
        (
            status,
            Json(json!({"jsonrpc":"2.0","id":id,
                "error":{"code":code,"message":format!("{}{warning}", self.message())}
            })),
        )
            .into_response()
    }
}

fn check_live_target(state: &WebState, target: &NodeConfig) -> Result<(), LiveReadError> {
    let node = state
        .workspace
        .node_by_id(&target.id)
        .map_err(|_| LiveReadError::Unavailable)?;
    if node.as_ref() != Some(target) {
        return Err(LiveReadError::Changed);
    }
    let guest = state
        .workspace
        .load_hermes_agent(&target.id)
        .map_err(|_| LiveReadError::Unavailable)?;
    if !guest.is_some_and(|a| a.enabled) {
        return Err(LiveReadError::Disabled);
    }
    Ok(())
}

async fn live_read<T: Send + 'static>(
    state: &WebState,
    node: &NodeConfig,
    session: Option<super::hermes_mcp::OperatorSession>,
    read: impl FnOnce(
            &crate::core::node_chain::TelemetryProbe<'_>,
        ) -> Result<T, crate::core::node_chain::ChainQueryError>
        + Send
        + 'static,
) -> Result<T, LiveReadError> {
    use crate::core::node_chain::{rpc_failure, TelemetryProbe};
    with_live_target(state, node, session, move |_, target, current, _, _| {
        let endpoint = crate::rpc_health::node_rpc_endpoint(target);
        let probe = TelemetryProbe::new(&endpoint, target.node_type.family(), current);
        read(&probe).map_err(|error| LiveReadError::Failure(rpc_failure(error)))
    })
    .await?
}

/// The worker owns one short-lived verifier. Check the request on dequeue,
/// before each subsequent RPC and again before publishing the result.
async fn with_live_target<T: Send + 'static>(
    state: &WebState,
    node: &NodeConfig,
    session: Option<super::hermes_mcp::OperatorSession>,
    read: impl FnOnce(&WebState, &NodeConfig, &dyn Fn() -> bool, &dyn Fn() -> bool, Option<u32>) -> T
        + Send
        + 'static,
) -> Result<T, LiveReadError> {
    let (state, target) = (state.clone(), node.clone());
    let (request, _lifetime) = tokio::sync::oneshot::channel::<()>();
    tokio::task::spawn_blocking(move || {
        let active = || {
            !request.is_closed()
                && session
                    .as_ref()
                    .is_none_or(|s| state.auth.session_is_current(Some(&s.0)))
        };
        if !active() {
            return Err(LiveReadError::Expired);
        }
        let verify = state
            .workspace
            .agent_verifier(&target)
            .map_err(|_| LiveReadError::Unavailable)?;
        use crate::repository::AgentCheck;
        let check = || {
            if !active() {
                return Err(LiveReadError::Expired);
            }
            let result = verify();
            if !active() {
                return Err(LiveReadError::Expired);
            }
            match result {
                Ok(AgentCheck::Granted { lab_magic }) => Ok(lab_magic),
                Ok(AgentCheck::Disabled) => Err(LiveReadError::Disabled),
                Ok(AgentCheck::Changed) => Err(LiveReadError::Changed),
                Err(_) => Err(LiveReadError::Unavailable),
            }
        };
        let lab_magic = check()?;
        // A failed check is final, even if a grant is later restored.
        let stopped = std::cell::RefCell::new(None);
        let current = || {
            let mut failure = stopped.borrow_mut();
            if failure.is_none() {
                *failure = check().err();
            }
            failure.is_none()
        };
        let live = || stopped.borrow().is_none() && active();
        let result = read(&state, &target, &current, &live, lab_magic);
        if let Some(failure) = stopped.into_inner() {
            return Err(failure);
        }
        check()?;
        Ok(result)
    })
    .await
    .map_err(|_| LiveReadError::Unavailable)?
}

/// Only typed counts and fixed classifications may leave the local probe.
/// A peer's address or the RPC server's error text can be arbitrary data.
async fn live_telemetry(
    state: &WebState,
    node: &NodeConfig,
    id: Option<&Value>,
    peers: bool,
    session: Option<super::hermes_mcp::OperatorSession>,
) -> Response {
    let fail = |reason: &str| LiveReadError::Failure(reason.into()).response(id, "");
    if node.rpc_port == 0 {
        return fail("JSON-RPC is disabled for this node (rpc_port = 0)");
    }
    if !node.status.is_running() {
        return fail("This node is not running. No live probe was sent.");
    }
    match live_read(state, node, session, move |probe| {
        let timeout = std::time::Duration::from_secs(3);
        if peers {
            probe.peers(timeout).map(|v| {
                json!({
                    "family":v.family,"connected_count":v.connected_count,
                    "unconnected_count":v.unconnected_count,"bad_count":v.bad_count,
                    "connectivity":v.connectivity
                })
            })
        } else {
            probe.mempool(timeout).map(|v| {
                json!({
                    "family":v.family,"total_count":v.total_count,
                    "verified_count":v.verified_count,"unverified_count":v.unverified_count,
                    "congestion":v.congestion
                })
            })
        }
    })
    .await
    {
        Ok(report) => Json(json!({"jsonrpc":"2.0","id":id,
            "result":{"content":[{"type":"text","text":report.to_string()}]}}))
        .into_response(),
        Err(error) => error.response(id, ""),
    }
}

/// `tools/call`: run one tool by name.
///
/// The name is matched here rather than in the envelope, because an unknown
/// tool is a tool error (`-32601`) carrying the name, not a protocol error.
///
/// `association` is the enrolment the envelope already read to decide this
/// request may proceed at all. It is passed rather than read again so that the
/// admission check and the per-tool grants inside one request are answered from
/// the same reading — re-reading could let an operator's revocation land between
/// the two and produce a call admitted under one policy and executed under
/// another.
pub(super) async fn call(
    state: &WebState,
    node: &NodeConfig,
    req: &McpRequest,
    confined: bool,
    association: Option<&HermesAgentAssociation>,
    session: Option<super::hermes_mcp::OperatorSession>,
    mut recheck: Option<crate::repository::AgentReadCheck>,
) -> Response {
    let tool_name = req.params.get("name").and_then(Value::as_str).unwrap_or("");
    // A budgeted tool counts this node's journal and then acts. Two calls
    // arriving together both read a count under the limit and both act, so
    // the check and the action are held as one step for this node. A refusal
    // is journalled inside the same step, so the next caller sees it.
    let _action_guard = if BUDGETED_TOOLS.contains(&tool_name) {
        // A whole-workspace export is budgeted across the workspace, so it
        // takes the workspace lock rather than this node's.
        let key = if tool_name == "take_snapshot" {
            WORKSPACE_ACTION_KEY
        } else {
            node.id.as_str()
        };
        Some(state.agent_action_guard(key).await)
    } else {
        None
    };
    // Early refusals below keep their original scope/argument errors. Only
    // completed read replies are eligible for the final grant lookup.
    let read_session =
        if recheck.is_some() || matches!(tool_name, "get_signer_audit" | "get_neofs_status") {
            session.clone()
        } else {
            None
        };
    let reply = match tool_name {
        "diagnose_node"
        | "inspect_consensus_witnesses"
        | "get_alert_status"
        | "get_consensus_monitor"
        | "get_consensus_overview"
        | "get_block_cache"
        | "get_replica_report"
        | "get_upgrade_review"
        | "get_runtime_history"
        | "plan_runtime_change"
        | "get_route_incidents"
        | "query_read_route"
        | "verify_route_view"
        | "plan_route_handoff"
        | "plan_verified_replica"
        | "get_identity_monitor"
        | "get_inspection_source"
        | "get_block_cache_review"
        | "compare_chain_state"
        | "inspect_node_identity"
        | "get_audit_progress"
        | "list_chain_disputes" => {
            let identity = tool_name == "inspect_node_identity";
            let witnesses = tool_name == "inspect_consensus_witnesses";
            let alert_status = tool_name == "get_alert_status";
            let witness_monitor = tool_name == "get_consensus_monitor";
            let pair = tool_name == "compare_chain_state";
            let disputes = tool_name == "list_chain_disputes";
            let progress = tool_name == "get_audit_progress";
            let overview = tool_name == "get_consensus_overview";
            let cache = tool_name == "get_block_cache";
            let source = tool_name == "get_inspection_source";
            let monitor = tool_name == "get_identity_monitor";
            let review = tool_name == "get_block_cache_review";
            let replica = tool_name == "plan_verified_replica" || tool_name == "get_replica_report";
            let receipt = tool_name == "get_replica_report";
            let acceptance = tool_name == "get_upgrade_review";
            let versions = tool_name == "get_runtime_history" || acceptance;
            let change = tool_name == "plan_runtime_change";
            let route_query = tool_name == "query_read_route";
            let route_view = tool_name == "verify_route_view";
            let handoff = tool_name == "plan_route_handoff";
            let incidents = tool_name == "get_route_incidents";
            if confined {
                if let Some(reason) = workspace_only_reason(tool_name) {
                    return (StatusCode::FORBIDDEN, Json(json!({"jsonrpc":"2.0","id":req.id,
                        "error":{"code":-32003,"message":format!("This tool {reason}, so a credential confined to one instance cannot call it.")}}))).into_response();
                }
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if tool_name == "diagnose_node" || route_query || route_view || pair || identity {
                let id = req.id.clone();
                return with_live_target(state, node, session, move |state, node, authorized, active, _| {
                    let request = crate::core::chain_comparison::RouteRequest { active, authorized };
                    let report = if pair {
                        compare_chain_tool(state, node, &arguments, request)
                    } else if identity {
                        super::diagnosis::inspect_identity(state, node, request).map(|report| inspection_view(report, confined))
                    } else if route_query || route_view {
                        read_route_tool(state, arguments, route_view, request)
                    } else {
                        super::diagnosis::diagnose_evidence(state, node, request)
                    };
                    let response = match report {
                        Ok(report) => json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":report.to_string()}],"structuredContent":report}}),
                        Err(err) if route_query || route_view || pair || identity => json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":crate::redaction::redact_sensitive_text(&err.to_string())}}),
                        Err(_) => json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":"Diagnostic evidence unavailable. Check the selected node and retry."}}),
                    };
                    Json(response).into_response()
                })
                .await
                .unwrap_or_else(|failure| failure.response(req.id.as_ref(), ""));
            }
            let state = state.clone();
            let node = node.clone();
            let task = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                if alert_status {
                    anyhow::ensure!(arguments.as_object().is_some_and(|v|v.is_empty()),"This tool accepts no arguments");
                    return crate::web::alert_status::report(&state.engine_state().repository,Some(&node.id));
                }
                if versions || change {
                    use crate::core::runtime_change::{history,Plan};
                    let repo=state.engine_state().repository;
                    if versions {
                        anyhow::ensure!(arguments.as_object().is_some_and(|v|v.is_empty()),"This tool accepts no arguments");
                        if acceptance{return crate::core::chain_comparison::upgrade::report(&repo,&node,confined)}
                        return history(&repo,&node,confined);
                    }
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct Params {package_id:Option<String>,#[serde(default)]rollback:bool}
                    let p:Params=serde_json::from_value(arguments)?;
                    anyhow::ensure!(p.package_id.is_some()!=p.rollback,"Choose package_id or rollback=true");
                    return Plan::prepare(&repo,&node,p.package_id.as_deref())?.preview();
                }
                if source {
                    anyhow::ensure!(arguments.as_object().is_some_and(|o|o.is_empty()),"This tool accepts no arguments");
                    return crate::core::inspection::overview(&state.engine_state().repository,&node);
                }
                if witness_monitor {
                    anyhow::ensure!(arguments.as_object().is_some_and(|o|o.is_empty()),"This tool accepts no arguments");
                    return crate::core::consensus::monitor::status_for(&state.engine_state().repository,&node,crate::web::time::now_unix(),!confined);
                }
                if handoff{
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct Input{route:String,target:String}
                    let a:Input=serde_json::from_value(arguments).map_err(|_|anyhow::anyhow!("Expected route and target"))?;
                    let repo=state.engine_state().repository;
                    return Ok(crate::core::chain_comparison::ProtectedPlan::handoff(&repo,&a.route,&node,&repo.node_by_name_or_id(&a.target)?)?.preview());
                }
                if incidents{
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct Request{route:String}
                    let a:Request=serde_json::from_value(arguments).map_err(|_|anyhow::anyhow!("Expected a route name"))?;
                    return Ok(serde_json::to_value(state.engine_state().repository.route_incidents(&a.route)?)?);
                }
                if receipt{return crate::core::block_cache::replica::report(&state.engine_state().repository,&node);}
                if replica{
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct Args{name:String,package_id:String,height:Option<u32>}
                    let a:Args=serde_json::from_value(arguments)?;
                    return Ok(crate::core::block_cache::replica::Replica::prepare(&state.engine_state().repository,&node,&a.name,&a.package_id,a.height)?.preview());
                }
                if monitor{return crate::core::identity::status(&state.engine_state().repository,&node);}
                if review {
                    return Ok(serde_json::to_value(crate::core::block_cache::review::saved(&state.engine_state().repository,&node)?)?);
                }
                if cache {
                    use crate::core::block_cache;
                    let repo = state.engine_state().repository;
                    #[derive(Default,serde::Deserialize)]
                    #[serde(default,deny_unknown_fields)]
                    struct Params { backfill:bool,admission:bool, verify: bool, height: Option<u32> }
                    let args:Params=serde_json::from_value(arguments)?;
                    if args.backfill { anyhow::ensure!(!args.admission && !args.verify && args.height.is_none(),"backfill takes no other options"); return block_cache::backfill::overview(&repo,&node); }
                    if args.admission { anyhow::ensure!(!args.verify && args.height.is_none(),"admission takes no other options"); return block_cache::admission::overview(&repo,&node); }
                    if args.verify {
                        return Ok(serde_json::to_value(block_cache::verify(&repo,&node,args.height)?)?);
                    }
                    anyhow::ensure!(args.height.is_none(), "height requires verify=true");
                    return Ok(serde_json::to_value(block_cache::status(&repo,&node)?)?);
                }
                if overview {
                    let repo=state.engine_state().repository;
                    let report=crate::core::consensus::quorum::for_node(&repo,&node.id,crate::web::time::now_unix())?;
                    return Ok(serde_json::to_value(report.ok_or_else(||anyhow::anyhow!("Select a managed private lab member"))?)?);
                }
                if witnesses {
                    let arg=|key:&str| arguments.get(key).map(|v|v.as_u64().and_then(|x|u32::try_from(x).ok())
                        .ok_or_else(||anyhow::anyhow!("Expected a positive integer for {key}"))).transpose();
                    let count=arg("count")?.unwrap_or(8);
                    anyhow::ensure!((1..=16).contains(&count),"count must be between 1 and 16");
                    let report=super::diagnosis::consensus_witnesses(&state,&node,count,arg("end_height")?)?;
                    return Ok(inspection_view(serde_json::to_value(report)?,confined));
                }
                if progress {
                    let repo=state.engine_state().repository;
                    let monitor=repo.load_rpc_health_monitor_policy()?;
                    let budget=repo.load_observation_budget()?;
                    return Ok(json!({"enabled":monitor.enabled,"interval_seconds":monitor.interval_seconds,
                        "max_nodes_per_tick":budget.max_nodes_per_tick,
                        "probe_timeout_seconds":budget.probe_timeout_seconds,
                        "pairs":repo.chain_progress(Some(&node.id))?}));
                }
                if disputes {
                    let records = state
                        .engine_state()
                        .repository
                        .open_chain_disputes(Some(&node.id))?;
                    return Ok(json!({"disputes":records}));
                }
                anyhow::bail!("Unexpected diagnostic request")
            })
            .await;
            let response = match task {
                Ok(Ok(report)) => {
                    json!({"jsonrpc":"2.0","id":req.id,"result":{"content":[{"type":"text","text":report.to_string()}],"structuredContent":report}})
                }
                Ok(Err(err)) => {
                    json!({"jsonrpc":"2.0","id":req.id,"error":{"code":-32000,"message":crate::redaction::redact_sensitive_text(&err.to_string())}})
                }
                Err(_) => {
                    json!({"jsonrpc":"2.0","id":req.id,"error":{"code":-32000,"message":"diagnostic task unavailable"}})
                }
            };
            if response.get("error").is_some() {
                return Json(response).into_response();
            }
            Json(response).into_response()
        }
        "get_node_status" => {
            let healing = association.is_some_and(|a| a.autonomous_healing);
            let id = req.id.clone();
            with_live_target(
                state,
                node,
                session,
                move |state, node, current, _, lab_magic| {
                    status_response(state, node, id.as_ref(), healing, lab_magic, current)
                },
            )
            .await
            .unwrap_or_else(|failure| failure.response(req.id.as_ref(), ""))
        }
        "get_node_config" => {
            let Some(mut guard) = recheck.take() else {
                return read_failed(
                    req.id.as_ref(),
                    "the node configuration",
                    &anyhow::anyhow!("Missing read grant"),
                );
            };
            let target = node.clone();
            let reader = state.clone();
            let read = crate::web::control::read_task(move || {
                if session
                    .as_ref()
                    .is_some_and(|s| !reader.auth.session_is_current(Some(&s.0)))
                {
                    return None;
                }
                let result = guard.node_settings(&target);
                Some((guard, result))
            })
            .await;
            let (guard, settings) = match read {
                Ok(Some(result)) => result,
                Ok(None) => return crate::web::router::authentication_required(),
                Err(response) => return response,
            };
            recheck = Some(guard);
            let crate::repository::AgentNodeSettings {
                role,
                signer,
                wallet_binding,
                assoc,
                labels,
                peers,
                restart_hold,
                version_pin,
                inspection_source,
                identity_witness,
                identity_watches,
            } = match settings {
                Ok(settings) => settings,
                Err((subject, err)) => return read_failed(req.id.as_ref(), subject, &err),
            };
            let (data_directory_known, data_directory_path) =
                match crate::types::node_workspace_path(
                    state.workspace_child_dir("nodes"),
                    &node.id,
                ) {
                    Ok(workspace) if crate::snapshots::node_data_dir_is_known(node) => (
                        true,
                        Some(
                            crate::snapshots::resolve_node_data_dir(node, &workspace)
                                .display()
                                .to_string(),
                        ),
                    ),
                    _ => (false, None),
                };
            let registry = state.custody().registry();
            let mut config_json = serde_json::json!({
                "id": node.id,
                "name": node.name,
                "client": node.node_type.to_string(),
                "network": node.network.to_string(),
                // Null, not "observer". A consumer with restart
                // authority must be able to tell "this node has no duty"
                // from "this node is an Observer" — the second is a real
                // duty that enables real plugins.
                "role": role.map(|role| role.slug().to_string()),
                "role_label": role.map(|role| role.label().to_string()),
                "runtime_version": node.runtime_version,
                "storage_engine": node.storage_engine.to_string(),
                "labels": {
                    "environment": (!labels.environment.is_empty()).then_some(labels.environment.as_str()),
                    "owner": (!labels.owner.is_empty()).then_some(labels.owner.as_str()),
                    "tags": labels.tags.clone(),
                },
                "peers": peers,
                // Where the chain actually lives matters before a snapshot or
                // backup action. A confined credential learns whether the path
                // is resolvable without receiving a host path.
                "data_directory": if confined { None } else { data_directory_path },
                "data_directory_known": data_directory_known,
                "ports": {
                    "p2p": node.p2p_port,
                    "rpc": if node.rpc_port == 0 { None } else { Some(node.rpc_port) },
                    "ws": node.ws_port,
                },
                "wallet_binding": wallet_binding,
                "signer_lease": signer.map(|k| {
                    let backend = registry.backend(&k.backend_id).ok();
                    let signing_capabilities = backend.map(|backend| {
                        let capabilities = backend.capabilities();
                        serde_json::json!({
                            "neo_n3_transaction": capabilities.neo_n3_transaction,
                            "neo_n3_consensus": capabilities.neo_n3_consensus,
                            "neo_n3_raw": capabilities.neo_n3_raw,
                            "neox_transaction": capabilities.neox_transaction,
                            "neox_eip191": capabilities.neox_eip191,
                        })
                    });
                    serde_json::json!({
                        "backend_id": k.backend_id,
                        "key_id": k.key_id,
                        "backend_loaded": backend.is_some(),
                        "signing_ready": backend.map(|backend| backend.signing_ready()),
                        "backend_label": backend.map(|backend| backend.profile().label.clone()),
                        "backend_kind": backend.map(|backend| backend.profile().kind.slug()),
                        "signing_capabilities": signing_capabilities,
                    })
                }),
                "restart_hold": restart_hold.as_ref().map(|(held_at_unix, reason)| {
                    serde_json::json!({
                        "held_at_unix": held_at_unix,
                        "reason": reason,
                    })
                }),
                "version_pin": version_pin.as_ref().map(|pin| {
                    serde_json::json!({
                        "reason": pin.reason,
                        "at_unix": pin.at_unix,
                    })
                }),
                "inspection_source": identity_source_view(inspection_source.as_ref(), confined),
                "identity_witness": identity_source_view(identity_witness.as_ref(), confined),
                "identity_watches": identity_watches
                    .iter()
                    .map(|watch| {
                        serde_json::json!({
                            "duty": watch.duty.slug(),
                            "fingerprint": watch.fingerprint,
                        })
                    })
                    .collect::<Vec<_>>(),
                "hermes_copilot": assoc.map(|a| {
                    // One summary shape shared with /api/fleet and the agent
                    // status endpoint. Null agent_version means no heartbeat
                    // ever reported a version, never one this console made up.
                    serde_json::json!(a.summary(crate::web::time::now_unix() as i64))
                }),
                // A credential confined to one instance is the one handed
                // to a third-party model, and the host path of a binary
                // names the console's user, install layout and directory
                // structure. It gets the file name; an operator session or
                // admin_all token still sees where the file lives.
                "binary_path": if confined {
                    node.binary_path
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_else(|| "unknown".to_string())
                } else {
                    node.binary_path.display().to_string()
                },
                // A copilot needs to know how the node is launched, not
                // what secret is on its command line.
                "args": crate::redaction::redact_sensitive_args(&node.args),
            });
            crate::redaction::redact_agent_settings(&mut config_json, confined);
            let text =
                serde_json::to_string_pretty(&config_json).unwrap_or_else(|_| "{}".to_string());
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "result": {
                    "content": [{ "type": "text", "text": text }]
                }
            }))
            .into_response()
        }
        "get_node_logs" => {
            // The bound is declared in the catalogue and enforced here, so a
            // client that asked for more than this window holds is told so
            // rather than handed a shorter tail it would read as the whole
            // story. `get_runtime_events` has always answered this way.
            let max_lines = match req.params.get("arguments").and_then(|a| a.get("lines")) {
                None => 50usize,
                Some(value) => match value
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .filter(|n| (1..=MAX_LOG_LINES).contains(n))
                {
                    Some(n) => n,
                    None => {
                        return Json(json!({
                            "jsonrpc": "2.0",
                            "id": req.id,
                            "error": {
                                "code": -32602,
                                "message": format!(
                                    "lines must be an integer between 1 and {MAX_LOG_LINES}"
                                )
                            }
                        }))
                        .into_response();
                    }
                },
            };
            let log_dir = state.workspace_child_dir("logs");
            let log_path = crate::core::runtime::log_path_for(log_dir, node);
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<String> {
                let snapshot = crate::logs::LogReader::redacted_snapshot(&log_path, LOG_WINDOW_BYTES)
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                Ok(if snapshot.lines.is_empty() {
                    // A window that ends inside a line is not a node that
                    // wrote nothing. The CLI, the page and the diagnosis all
                    // separate the two; this tool did not, and `diagnose()`
                    // offers it as the next step — so a model could restart a
                    // node that is printing one very long line.
                    if snapshot.holds_no_complete_line() {
                        format!(
                            "No complete line in the last {} bytes of this node's log: the window ends inside a line that has no newline yet. The node is writing; this window cannot show it.",
                            LOG_WINDOW_BYTES
                        )
                    } else {
                        "No log output recorded for this node.".to_string()
                    }
                } else {
                    let lines = snapshot.lines;
                    crate::redaction::hide_model_locations(&lines[lines.len().saturating_sub(max_lines)..].join("\n"))
                })
            })
            .await;
            match outcome {
                Ok(Ok(text)) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "result": {
                        "content": [{ "type": "text", "text": text }]
                    }
                }))
                .into_response(),
                // A log file that could not be read used to come back as
                // ordinary output, so an agent read "Could not read logs" as
                // something the node had printed.
                Ok(Err(err)) => read_failed(req.id.as_ref(), "this node's log file", &err),
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "log read task unavailable" }
                }))
                .into_response(),
            }
        }
        "restart_node" => {
            if let Some(refused) = require_autonomous_healing(
                state,
                node,
                "restart_node",
                req.id.as_ref(),
                association,
            ) {
                return refused;
            }
            if let Some(held) = check_restart_hold(state, node, "restart_node", req.id.as_ref()) {
                return held;
            }
            if let Some(tripped) = check_action_budget(
                state,
                node,
                req.id.as_ref(),
                LIFECYCLE_KINDS,
                LIFECYCLE_LIMIT,
                "restarts, starts and stops",
            ) {
                return tripped;
            }

            let reason = req
                .params
                .get("arguments")
                .and_then(|a| a.get("reason"))
                .and_then(Value::as_str)
                .unwrap_or("Hermes autonomous self-healing restart");
            let engine_state = state.engine_state();
            let node_for_task = node.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                crate::supervision::launch_node(
                    &engine_state,
                    &node_for_task,
                    crate::core::lifecycle::LaunchAction::Restart,
                )
            })
            .await
            .map_err(|e| anyhow::anyhow!("restart task failed: {e}"))
            .and_then(|res| res);
            let (is_ok, msg) = match outcome {
                Ok(m) => (true, m),
                Err(e) => (false, e.to_string()),
            };
            // The supervision layer has already journalled the transition
            // itself. This entry records who asked and why, so it must not
            // borrow the counted kind: one restart would spend two of the
            // five an agent is held to, and the refusal it then read would
            // name a number twice the actions taken.
            let warning = state
                .commands
                .record_event(NewRuntimeEvent {
                    node_id: Some(node.id.clone()),
                    node_name: Some(node.name.clone()),
                    kind: if is_ok {
                        EventKind::AgentActionExecuted
                    } else {
                        EventKind::NodeStartFailed
                    },
                    severity: if is_ok {
                        EventSeverity::Info
                    } else {
                        EventSeverity::Critical
                    },
                    message: format!("Hermes Agent executed restart: {reason} — {msg}"),
                })
                .err()
                .map(|error| journal_failure_note(&error))
                .unwrap_or_default();
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "result": {
                    "content": [{ "type": "text", "text": format!("Autonomous restart outcome: {msg} ({reason}){warning}") }],
                    // A failed action used to come back as an ordinary
                    // result, so a model reading the text as success planned
                    // its next step on a restart that never happened.
                    "isError": !is_ok
                }
            }))
            .into_response()
        }
        "stop_node" => {
            if let Some(refused) =
                require_autonomous_healing(state, node, "stop_node", req.id.as_ref(), association)
            {
                return refused;
            }
            if let Some(held) = check_restart_hold(state, node, "stop_node", req.id.as_ref()) {
                return held;
            }
            if let Some(tripped) = check_action_budget(
                state,
                node,
                req.id.as_ref(),
                LIFECYCLE_KINDS,
                LIFECYCLE_LIMIT,
                "restarts, starts and stops",
            ) {
                return tripped;
            }
            let reason = req
                .params
                .get("arguments")
                .and_then(|a| a.get("reason"))
                .and_then(Value::as_str)
                .unwrap_or("Hermes autonomous stop");
            let engine_state = state.engine_state();
            let node_for_task = node.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                crate::supervision::stop_node(&engine_state, &node_for_task)
            })
            .await
            .map_err(|e| anyhow::anyhow!("stop task failed: {e}"))
            .and_then(|res| res);
            let (is_ok, msg) = match outcome {
                Ok(m) => {
                    // Attribution only: `stop_node` has already journalled
                    // the transition under the counted kind.
                    let warning = state
                        .commands
                        .record_event(NewRuntimeEvent {
                            node_id: Some(node.id.clone()),
                            node_name: Some(node.name.clone()),
                            kind: EventKind::AgentActionExecuted,
                            severity: EventSeverity::Info,
                            message: format!("Hermes Agent executed stop: {reason} — {m}"),
                        })
                        .err()
                        .map(|error| journal_failure_note(&error))
                        .unwrap_or_default();
                    (true, format!("{m}{warning}"))
                }
                Err(e) => {
                    // Journalled as itself. It used to be reported to the
                    // caller and logged and nothing else, so an operator
                    // auditing what this credential did to the node saw its
                    // restarts and starts but not a stop that failed.
                    // `NodeExited` would claim an exit that did not happen,
                    // so this is its own kind. It leaves the node as it was,
                    // so it spends no lifecycle budget.
                    let warning = state
                        .commands
                        .record_event(NewRuntimeEvent {
                            node_id: Some(node.id.clone()),
                            node_name: Some(node.name.clone()),
                            kind: EventKind::AgentActionFailed,
                            severity: EventSeverity::Critical,
                            message: format!("Hermes Agent stop failed: {reason} — {e}"),
                        })
                        .err()
                        .map(|error| journal_failure_note(&error))
                        .unwrap_or_default();
                    log::warn!("Hermes Agent stop_node failed for {}: {e:#}", node.id);
                    (false, format!("{e}{warning}"))
                }
            };
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "result": {
                    "content": [{ "type": "text", "text": format!("Autonomous stop outcome: {msg} ({reason})") }],
                    "isError": !is_ok
                }
            }))
            .into_response()
        }
        "start_node" => {
            if let Some(refused) =
                require_autonomous_healing(state, node, "start_node", req.id.as_ref(), association)
            {
                return refused;
            }
            if let Some(held) = check_restart_hold(state, node, "start_node", req.id.as_ref()) {
                return held;
            }
            if let Some(tripped) = check_action_budget(
                state,
                node,
                req.id.as_ref(),
                LIFECYCLE_KINDS,
                LIFECYCLE_LIMIT,
                "restarts, starts and stops",
            ) {
                return tripped;
            }
            let engine_state = state.engine_state();
            let node_for_task = node.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                crate::supervision::launch_node(
                    &engine_state,
                    &node_for_task,
                    crate::core::lifecycle::LaunchAction::Start,
                )
            })
            .await
            .map_err(|e| anyhow::anyhow!("start task failed: {e}"))
            .and_then(|res| res);
            let (is_ok, msg) = match outcome {
                Ok(m) => (true, m),
                Err(e) => (false, e.to_string()),
            };
            // Attribution only, for the same reason as the restart above:
            // `launch_node` has already journalled the counted transition.
            let warning = state
                .commands
                .record_event(NewRuntimeEvent {
                    node_id: Some(node.id.clone()),
                    node_name: Some(node.name.clone()),
                    kind: if is_ok {
                        EventKind::AgentActionExecuted
                    } else {
                        EventKind::NodeStartFailed
                    },
                    severity: if is_ok {
                        EventSeverity::Info
                    } else {
                        EventSeverity::Critical
                    },
                    message: format!("Hermes Agent executed start — {msg}"),
                })
                .err()
                .map(|error| journal_failure_note(&error))
                .unwrap_or_default();
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "result": {
                    "content": [{ "type": "text", "text": format!("Autonomous start outcome: {msg}{warning}") }],
                    "isError": !is_ok
                }
            }))
            .into_response()
        }
        "take_snapshot" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": "take_snapshot exports the whole workspace, including every other instance. A credential scoped to one instance cannot request it."
                        }
                    })),
                )
                    .into_response();
            }
            // Every other mutating tool here sits under a journal-counted
            // breaker. This one writes a full plaintext workspace export —
            // every node's configuration, API-token digests and signer
            // bindings — takes no arguments and needs no confirmation, so a
            // retry loop on an operator credential could fill the disk.
            if let Some(tripped) = check_workspace_export_budget(state, node, req.id.as_ref()) {
                return tripped;
            }
            let backup_dir = state.workspace_child_dir("export").join("backup");
            let workspace = state.workspace.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                workspace.export_backup(&backup_dir, env!("CARGO_PKG_VERSION"))
            })
            .await
            .map_err(|e| anyhow::anyhow!("snapshot task failed: {e}"))
            .and_then(|res| res);
            let (is_ok, mut msg) = match outcome {
                Ok(export) => (
                    true,
                    format!(
                        "Safety snapshot created successfully: {} ({} bytes, {} nodes)",
                        export.path.display(),
                        export.bytes_written,
                        export.node_count
                    ),
                ),
                Err(e) => (false, format!("Failed to create safety snapshot: {e}")),
            };
            // The failure is journalled too. Recording only the success left
            // a run of failed exports with no trace at all, in a journal whose
            // whole purpose is to say what this credential did.
            if let Err(error) = state.commands.record_event(NewRuntimeEvent {
                node_id: Some(node.id.clone()),
                node_name: Some(node.name.clone()),
                kind: if is_ok {
                    EventKind::BackupExported
                } else {
                    EventKind::AgentActionFailed
                },
                severity: if is_ok {
                    EventSeverity::Info
                } else {
                    EventSeverity::Critical
                },
                message: format!("Hermes Agent executed safety snapshot: {msg}"),
            }) {
                msg.push_str(&journal_failure_note(&error));
            }
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "result": {
                    "content": [{ "type": "text", "text": msg }],
                    // A failed export used to come back as an ordinary
                    // result, so a model reading the text as success went
                    // on to the irreversible step the snapshot was taken
                    // for. Every sibling tool sets this.
                    "isError": !is_ok
                }
            }))
            .into_response()
        }
        "smoke_test_node" => {
            // A sweep executes this node's installed binary. The agent
            // configuration the console hands out lists it among the tools
            // that need the autonomous-healing grant, so the endpoint has to
            // hold it to that: an operator who paused healing to work on the
            // node has not consented to the agent running its binary.
            if let Some(refused) = require_autonomous_healing(
                state,
                node,
                "smoke_test_node",
                req.id.as_ref(),
                association,
            ) {
                return refused;
            }
            if let Some(tripped) = check_action_budget(
                state,
                node,
                req.id.as_ref(),
                SMOKE_KINDS,
                SMOKE_LIMIT,
                "smoke sweeps",
            ) {
                return tripped;
            }
            let node_config = node.clone();
            let report = tokio::task::spawn_blocking(move || {
                crate::runtime_smoke::smoke_node_binary(
                    &node_config,
                    std::time::Duration::from_secs(3),
                )
            })
            .await
            .map_err(|e| anyhow::anyhow!("smoke task failed: {e}"));

            let task_failed = report.is_err();
            let (status, msg) = match report {
                Ok(r) => (r.status, r.message),
                Err(e) => (
                    crate::runtime_smoke::RuntimeSmokeStatus::Failed,
                    e.to_string(),
                ),
            };
            let label = status.label().to_ascii_uppercase();

            let mut text = format!(
                "SRE Smoke Test Result: {}\nNode: {}\nClient: {}\nDetails: {}",
                label, node.name, node.node_type, msg
            );
            if let Err(error) = state.commands.record_event(NewRuntimeEvent {
                node_id: Some(node.id.clone()),
                node_name: Some(node.name.clone()),
                kind: EventKind::RuntimeSmokeTested,
                severity: status.journal_severity(),
                message: format!("Hermes autonomous smoke sweep: {} — {}", label, msg),
            }) {
                text.push_str(&journal_failure_note(&error));
            }
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "result": {
                    "content": [{ "type": "text", "text": text }],
                    // A sweep that ran and reported a failing binary is a
                    // result; a sweep that could not run at all is an error.
                    "isError": task_failed
                }
            }))
            .into_response()
        }
        "get_node_iac" => {
            let role = match state.workspace.load_node_role(&node.id) {
                Ok(role) => role,
                Err(err) => return read_failed(req.id.as_ref(), "the node duty", &err),
            };
            let signer = match state.workspace.load_node_signer_key(&node.id) {
                Ok(signer) => signer,
                Err(err) => return read_failed(req.id.as_ref(), "the signer binding", &err),
            };
            let assoc = match state.workspace.load_hermes_agent(&node.id) {
                Ok(assoc) => assoc,
                Err(err) => return read_failed(req.id.as_ref(), "the agent enrolment", &err),
            };
            let format_arg = req
                .params
                .get("arguments")
                .and_then(|a| a.get("format"))
                .and_then(Value::as_str)
                .unwrap_or("k8s");
            let format = match format_arg.parse::<crate::web::pages::nodes::IacFormat>() {
                Ok(parsed) => parsed,
                Err(()) => {
                    return Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32602,
                            "message": format!("unsupported IaC format '{format_arg}'; expected cloudformation, terraform, k8s, docker, json, or cli")
                        }
                    }))
                    .into_response();
                }
            };
            // The JSON spec prints the binary's host path, which names the
            // console's user and install layout. A credential confined to one
            // instance is the one handed to a third-party model, so it receives
            // the file name — the same boundary get_node_config draws.
            let node_for_spec = if confined {
                let mut copy = node.clone();
                if let Some(name) = copy.binary_path.file_name().map(std::path::PathBuf::from) {
                    copy.binary_path = name;
                }
                copy
            } else {
                node.clone()
            };
            let (spec, _, _) = crate::web::pages::nodes::generate_node_iac(
                &node_for_spec,
                role,
                signer.as_ref(),
                assoc.as_ref(),
                format,
            );
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "result": {
                    "content": [{ "type": "text", "text": spec }]
                }
            }))
            .into_response()
        }
        "check_config_drift" => {
            let state_for_task = state.clone();
            let node_for_task = node.clone();
            let result = tokio::task::spawn_blocking(move || -> anyhow::Result<String> {
                let plugins = state_for_task
                    .workspace
                    .list_plugin_states(&node_for_task.id)?;
                let work_dir = crate::types::node_workspace_path(
                    state_for_task.workspace_child_dir("nodes"),
                    &node_for_task.id,
                )?;
                let target = crate::core::workspace::ConfigExporter::managed_target_path(
                    &work_dir,
                    &node_for_task,
                );
                let engine = state_for_task.engine_state();
                let signer_registry = engine.signer_registry();
                let context = crate::core::node_signer::expected_config_context(
                    &engine.repository,
                    Some(&signer_registry),
                    &node_for_task,
                    &target,
                )?;
                let report = crate::config::ConfigDriftDetector::check_with_context(
                    &node_for_task,
                    &plugins,
                    &context,
                    &target,
                )?;
                let mut view = serde_json::to_value(&report)?;
                if confined {
                    // The managed config's host path names the console's user
                    // and directory layout; a credential confined to one
                    // instance receives the file name.
                    if let Some(name) = report.config_path.file_name() {
                        view["config_path"] = json!(name.to_string_lossy());
                    }
                }
                Ok(serde_json::to_string_pretty(&view)?)
            })
            .await;
            match result {
                Ok(Ok(text)) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "result": { "content": [{ "type": "text", "text": text }] }
                }))
                .into_response(),
                // The chain names the managed config's absolute path and the
                // account that owns it, and this tool trims that path out of a
                // successful answer for a confined credential. The caller of an
                // MCP tool may be a third-party model, so the detail is logged
                // and the answer says only what could not be read.
                Ok(Err(err)) => {
                    read_failed(req.id.as_ref(), "this node's configuration drift", &err)
                }
                Err(err) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": format!("Drift check task failed: {err}") }
                }))
                .into_response(),
            }
        }
        "get_plugin_state" => {
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            // Answered before the read, so the one refusal that is safe and
            // actionable to hand back is not swallowed by the generic read
            // failure below.
            if !arguments.as_object().is_some_and(|v| v.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let state = state.clone();
            let node = node.clone();
            let result = tokio::task::spawn_blocking(move || -> anyhow::Result<String> {
                let states = state.workspace.list_plugin_states(&node.id)?;
                let entries: Vec<Value> = crate::catalog::PluginCatalog
                    .for_node_type(node.node_type)
                    .into_iter()
                    .map(|definition| {
                        // An entry the runtime decides itself is answered by the
                        // setting that decides it, not by a stored row nothing
                        // reads — the same rule the Plugins page applies, so the
                        // copilot and the console cannot disagree about a neo-go
                        // node's JSON-RPC entry.
                        let decided_by_runtime = !crate::plugins::plugin_toggle_changes_launch(
                            node.node_type,
                            definition.id,
                        );
                        let enabled = if decided_by_runtime {
                            node.rpc_port > 0
                        } else {
                            states
                                .iter()
                                .any(|state| state.plugin_id == definition.id && state.enabled)
                        };
                        json!({
                            "id": definition.id.to_string(),
                            "name": definition.name,
                            "category": definition.category.to_string(),
                            "description": definition.description,
                            "enabled": enabled,
                            "decided_by": if decided_by_runtime {
                                "the runtime, from this node's RPC port"
                            } else {
                                "this node's launch configuration"
                            },
                            "requires_restart": definition.requires_restart,
                        })
                    })
                    .collect();
                Ok(serde_json::to_string_pretty(&json!({
                    "node_id": node.id,
                    "node_type": node.node_type.to_string(),
                    "rpc_port": node.rpc_port,
                    "guidance": crate::plugins::plugin_support_guidance(node.node_type),
                    "plugins": entries,
                }))?)
            })
            .await;
            match result {
                Ok(Ok(text)) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "result": { "content": [{ "type": "text", "text": text }] }
                }))
                .into_response(),
                // The database error names workspace tables and why the read
                // failed. The caller of an MCP tool may be a third-party model,
                // so the detail is logged and the answer says only what could
                // not be read.
                Ok(Err(err)) => read_failed(req.id.as_ref(), "this node's plugin state", &err),
                Err(err) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": format!("Plugin state task failed: {err}") }
                }))
                .into_response(),
            }
        }
        "get_role_capabilities" => {
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let state_for_task = state.clone();
            let node_for_task = node.clone();
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let current = state_for_task.workspace.load_node_role(&node_for_task.id)?;
                let mut roles = Vec::new();
                for role in crate::roles::NodeRole::ALL {
                    let availability =
                        crate::roles::role_availability(node_for_task.node_type, role);
                    let support = crate::roles::node_launch_support(&node_for_task, role);
                    let availability_kind = match availability {
                        crate::roles::RoleAvailability::Supported => "supported",
                        crate::roles::RoleAvailability::Unsupported(_) => "unsupported",
                        crate::roles::RoleAvailability::Unverified(_) => "unverified",
                    };
                    roles.push(json!({
                        "slug": role.slug(),
                        "label": role.label(),
                        "description": role.description(),
                        "requires_signer": role.requires_signer(),
                        "availability": availability_kind,
                        "availability_reason": availability.reason(),
                        "launchable": support.is_launchable(),
                        "launch_reason": support.reason(),
                    }));
                }
                Ok(json!({
                    "node_id": node_for_task.id,
                    "node_name": node_for_task.name,
                    "client": node_for_task.node_type.to_string(),
                    "current_role": current.map(|role| {
                        json!({"slug": role.slug(), "label": role.label()})
                    }),
                    "roles": roles,
                }))
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text =
                        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => read_failed(req.id.as_ref(), "this node's duty capabilities", &err),
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "duty capability task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_peer_health" | "get_mempool_status" => {
            live_telemetry(
                state,
                node,
                req.id.as_ref(),
                tool_name == "get_peer_health",
                session,
            )
            .await
        }
        "query_node_rpc" => {
            // The node page has a read-only JSON-RPC console, and an agent
            // credentialed for this instance had no way to ask its own node
            // the same question. The allowlist is the console's, so this adds
            // no method an operator could not already run — and every call is
            // journalled as an agent console command rather than arriving in
            // this node's console history looking like the operator's own.
            use crate::core::node_chain;
            let arguments = req.params.get("arguments");
            let method = arguments
                .and_then(|a| a.get("method"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let empty = json!([]);
            let params = arguments.and_then(|a| a.get("params")).unwrap_or(&empty);
            let allowed = match node.node_type.family() {
                crate::types::ChainFamily::NeoN3 => {
                    crate::core::node_chain::NEO_N3_READ_ONLY_RPC_METHODS
                }
                crate::types::ChainFamily::NeoX => {
                    crate::core::node_chain::NEOX_READ_ONLY_RPC_METHODS
                }
            };
            // Refused before a request is spent, so a model that asked for a
            // method this node does not accept is told which method rather
            // than told the node is not running.
            let refusal = if method.is_empty() {
                Some(
                    "query_node_rpc needs a method; the node page console lists the ones this node accepts"
                        .to_string(),
                )
            } else if !allowed.contains(&method) {
                Some(node_chain::console_refusal(method))
            } else if !params.is_array() {
                Some("JSON-RPC params must be a JSON array (e.g. [])".to_string())
            } else if node.rpc_port == 0 {
                Some("JSON-RPC is disabled for this node (rpc_port = 0)".to_string())
            } else if !node.status.is_running() {
                Some("Start this node before sending a read-only JSON-RPC query.".to_string())
            } else {
                None
            };
            let outcome = match refusal {
                Some(reason) => Err(LiveReadError::Failure(reason)),
                None => {
                    let task_method = method.to_owned();
                    let task_params = params.clone();
                    live_read(state, node, session.clone(), move |probe| {
                        let value = probe.console(
                            &task_method,
                            task_params,
                            std::time::Duration::from_secs(3),
                        )?;
                        node_chain::ConsoleReply::render_tool(&task_method, value)
                    })
                    .await
                }
            };
            let event = node_chain::console_audit(
                node,
                "the Hermes agent",
                method,
                node_chain::ConsoleParams::Parsed(params),
                outcome
                    .as_ref()
                    .map(node_chain::ConsoleReply::bytes)
                    .map_err(LiveReadError::message),
            );
            // SQLite may wait for a writer. Recheck a successful answer after
            // that wait too, without blocking an async request worker.
            let journal = state.clone();
            let target = outcome.is_ok().then(|| node.clone());
            let (recorded, current) = tokio::task::spawn_blocking(move || {
                let recorded = journal.commands.record_event(event).is_ok();
                let current = target.map_or(Ok(()), |node| check_live_target(&journal, &node));
                (recorded, current)
            })
            .await
            .unwrap_or((false, Err(LiveReadError::Unavailable)));
            let warning = if recorded {
                ""
            } else {
                log::warn!("The Hermes RPC console query was not journalled.");
                " Warning: the journal entry could not be recorded."
            };
            if session
                .as_ref()
                .is_some_and(|s| !state.auth.session_is_current(Some(&s.0)))
            {
                return crate::web::router::authentication_required();
            }
            match outcome.and_then(|body| current.map(|()| body)) {
                Ok(body) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "result": {"content": [{
                        "type": "text",
                        "text": body.finish(warning)
                    }]}
                }))
                .into_response(),
                Err(error) => error.response(req.id.as_ref(), warning),
            }
        }
        "get_runtime_events" => {
            let limit = match req.params.get("arguments").and_then(|a| a.get("limit")) {
                None => 50usize,
                Some(value) => match value
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .filter(|n| (1..=100).contains(n))
                {
                    Some(n) => n,
                    None => {
                        return Json(json!({
                            "jsonrpc": "2.0",
                            "id": req.id,
                            "error": { "code": -32602, "message": "limit must be an integer between 1 and 100" }
                        }))
                        .into_response();
                    }
                },
            };
            let workspace = state.workspace.clone();
            let node_id = node.id.clone();
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<Value>> {
                let events = workspace.list_events(
                    crate::core::operations::RuntimeEventFilter::new(None, "", limit)
                        .for_node(&node_id),
                )?;
                let others: Vec<NodeConfig> = if confined {
                    workspace
                        .list_nodes()?
                        .into_iter()
                        .filter(|n| n.id != node_id)
                        .collect()
                } else {
                    Vec::new()
                };
                Ok(events
                    .into_iter()
                    .map(|e| {
                        json!({
                            "occurred_at_unix": e.occurred_at_unix,
                            "kind": e.kind.label(),
                            "severity": e.severity.label(),
                            "message": confine_message(&e.message, &others),
                        })
                    })
                    .collect())
            })
            .await;
            match outcome {
                Ok(Ok(rows)) => {
                    let text =
                        serde_json::to_string_pretty(&rows).unwrap_or_else(|_| "[]".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": { "events": rows }
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => read_failed(req.id.as_ref(), "this node's journal", &err),
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "journal read task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_workspace_events" => {
            let limit = match req.params.get("arguments").and_then(|a| a.get("limit")) {
                None => 20usize,
                Some(value) => match value
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .filter(|n| (1..=100).contains(n))
                {
                    Some(n) => n,
                    None => {
                        return Json(json!({
                            "jsonrpc": "2.0",
                            "id": req.id,
                            "error": { "code": -32602, "message": "limit must be an integer between 1 and 100" }
                        }))
                        .into_response();
                    }
                },
            };
            let kind = match req.params.get("arguments").and_then(|a| a.get("kind")) {
                None => None,
                Some(value) => match value.as_str() {
                    None => {
                        return Json(json!({
                            "jsonrpc": "2.0",
                            "id": req.id,
                            "error": { "code": -32602, "message": "kind must be an event kind label" }
                        }))
                        .into_response();
                    }
                    Some(label) => match label.parse::<EventKind>() {
                        Ok(kind) => Some(kind),
                        Err(_) => {
                            return Json(json!({
                                "jsonrpc": "2.0",
                                "id": req.id,
                                "error": { "code": -32602, "message": "kind is not an event kind this build knows" }
                            }))
                            .into_response();
                        }
                    },
                },
            };
            let workspace = state.workspace.clone();
            let node_id = node.id.clone();
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<Value>> {
                // Workspace entries only: a node-scoped filter answers "no
                // history" to every one of them, which is what the agent
                // used to receive when it asked about a failed read.
                let events = workspace.list_events(
                    crate::core::operations::RuntimeEventFilter::new(None, "", limit)
                        .of(kind)
                        .workspace_level_only(),
                )?;
                let others: Vec<NodeConfig> = if confined {
                    workspace
                        .list_nodes()?
                        .into_iter()
                        .filter(|n| n.id != node_id)
                        .collect()
                } else {
                    Vec::new()
                };
                Ok(events
                    .into_iter()
                    .map(|e| {
                        json!({
                            "occurred_at_unix": e.occurred_at_unix,
                            "kind": e.kind.label(),
                            "severity": e.severity.label(),
                            "message": confine_message(&e.message, &others),
                        })
                    })
                    .collect())
            })
            .await;
            match outcome {
                Ok(Ok(rows)) => {
                    let text =
                        serde_json::to_string_pretty(&rows).unwrap_or_else(|_| "[]".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": { "events": rows }
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => read_failed(req.id.as_ref(), "the workspace journal", &err),
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "journal read task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_signer_profiles" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_signer_profiles")
                                    .unwrap_or("lists every signer backend in the workspace")
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let registry = state.custody().registry();
            let console_backend = registry.console_backend_id().map(str::to_string);
            let relay_backend = registry.relay_backend_id().map(str::to_string);
            let profiles = registry
                .profiles()
                .map(|profile| {
                    let mut roles = Vec::new();
                    if console_backend.as_deref() == Some(profile.id.as_str()) {
                        roles.push("console");
                    }
                    if relay_backend.as_deref() == Some(profile.id.as_str()) {
                        roles.push("public_relay");
                    }
                    let backend = registry.backend(&profile.id).ok();
                    let sole_key_id = backend.and_then(|backend| backend.sole_key_id());
                    let signing_ready = backend.map(|backend| backend.signing_ready());
                    let capabilities = backend.map(|backend| backend.capabilities());
                    json!({
                        "id": profile.id,
                        "label": profile.label,
                        "kind": profile.kind.slug(),
                        "roles": roles,
                        "sole_key_id": sole_key_id,
                        "signing_ready": signing_ready,
                        "capabilities": capabilities.map(|capabilities| json!({
                            "neo_n3_transaction": capabilities.neo_n3_transaction,
                            "neo_n3_consensus": capabilities.neo_n3_consensus,
                            "neo_n3_raw": capabilities.neo_n3_raw,
                            "neox_transaction": capabilities.neox_transaction,
                            "neox_eip191": capabilities.neox_eip191,
                            "key_administration": capabilities.key_administration,
                            "policy_administration": capabilities.policy_administration,
                            "caller_administration": capabilities.caller_administration,
                            "durable_audit": capabilities.durable_audit,
                            "public_relay": capabilities.public_relay,
                        })),
                    })
                })
                .collect::<Vec<_>>();
            let payload = json!({
                "profile_count": profiles.len(),
                "profiles": profiles,
                "console_backend": console_backend,
                "relay_backend": relay_backend,
                "document_managed": state.custody().profiles_file().is_some(),
            });
            let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "result": {
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": payload
                }
            }))
            .into_response()
        }
        "get_wallet_profiles" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_wallet_profiles")
                                    .unwrap_or("lists every wallet profile in the workspace")
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let workspace = state.workspace.clone();
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let profiles = workspace.list_neo_wallet_profiles()?;
                let leases = workspace.list_all_node_wallets()?;
                let nodes = workspace.list_nodes()?;
                let rows = profiles
                    .into_iter()
                    .map(|profile| {
                        let bound_node = leases
                            .iter()
                            .find(|(_, wallet)| wallet == &profile.id)
                            .map(|(node_id, _)| {
                                let name = nodes
                                    .iter()
                                    .find(|node| &node.id == node_id)
                                    .map(|node| node.name.clone());
                                json!({"id": node_id, "name": name})
                            });
                        json!({
                            "id": profile.id,
                            "label": profile.label,
                            "primary_address": profile.primary_address,
                            "wallet_version": profile.wallet_version,
                            "wallet_sha256": profile.wallet_sha256,
                            "account_count": profile.account_count,
                            "encrypted_account_count": profile.encrypted_account_count,
                            "default_account_count": profile.default_account_count,
                            "watch_only_account_count": profile.watch_only_account_count,
                            "validated_at_unix": profile.validated_at_unix,
                            "last_used_at_unix": profile.last_used_at_unix,
                            "bound_node": bound_node,
                        })
                    })
                    .collect::<Vec<_>>();
                Ok(json!({
                    "profile_count": rows.len(),
                    "profiles": rows,
                }))
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text =
                        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => read_failed(req.id.as_ref(), "the wallet profile catalogue", &err),
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "wallet profile read task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_neofs_status" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_neofs_status")
                                    .unwrap_or("samples every NeoFS monitor in the workspace")
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let engine = state.engine_state();
            let outcome =
                tokio::task::spawn_blocking(move || crate::neofs::status_report(&engine)).await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text =
                        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => read_failed(req.id.as_ref(), "the NeoFS monitor list", &err),
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "NeoFS status task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_runtime_inventory" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_runtime_inventory")
                                    .unwrap_or("lists every runtime installation in the workspace")
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let workspace = state.workspace.clone();
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let installations = workspace.list_runtime_installations()?;
                let rows = installations
                    .into_iter()
                    .map(|installation| {
                        let binary = installation.binary_state();
                        json!({
                            "package_id": installation.package_id,
                            "label": installation.label,
                            "client": installation.node_type.to_string(),
                            "version": installation.version,
                            "sha256": installation.sha256,
                            "size_bytes": installation.bytes,
                            "signature_verified": installation.signature_verified,
                            "signer_public_key": installation.signer_public_key,
                            "installed_at_unix": installation.installed_at_unix,
                            "binary_present": binary.is_present(),
                            "binary_state": binary.label(),
                        })
                    })
                    .collect::<Vec<_>>();
                Ok(json!({
                    "installation_count": rows.len(),
                    "installations": rows,
                }))
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text = serde_json::to_string_pretty(&payload)
                        .unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => read_failed(req.id.as_ref(), "the runtime inventory", &err),
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "runtime inventory read task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_private_labs" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_private_labs")
                                    .unwrap_or("reads every managed private lab in the workspace")
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let workspace = state.workspace.clone();
            let repository = state.engine_state().repository;
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let labs = repository.lab_groups()?;
                let roles = workspace.list_node_roles()?;
                let mut grouped = std::collections::BTreeMap::<u32, Vec<NodeConfig>>::new();
                for node in workspace.list_nodes()? {
                    if let Some(magic) = labs.get(&node.id) {
                        grouped.entry(*magic).or_default().push(node);
                    }
                }
                let members = grouped.values().flatten().cloned().collect::<Vec<_>>();
                let now = crate::web::time::now_unix();
                let reports =
                    crate::core::consensus::quorum::overview(&repository, &members, now)?;
                let groups = grouped
                    .into_iter()
                    .map(|(magic, nodes)| {
                        let members = nodes
                            .iter()
                            .map(|node| {
                                json!({
                                    "id": node.id,
                                    "name": node.name,
                                    "client": node.node_type.to_string(),
                                    "version": node.runtime_version,
                                    "status": node.status.label(),
                                    "role": roles.get(&node.id).map_or("Unknown", |role| role.label()),
                                    "rpc_port": node.rpc_port,
                                    "p2p_port": node.p2p_port,
                                })
                            })
                            .collect::<Vec<_>>();
                        let quorum = reports
                            .get(&magic)
                            .map(serde_json::to_value)
                            .transpose()?
                            .unwrap_or(Value::Null);
                        Ok(json!({
                            "magic": magic,
                            "member_count": members.len(),
                            "members": members,
                            "quorum": quorum,
                        }))
                    })
                    .collect::<anyhow::Result<Vec<_>>>()?;
                Ok(json!({
                    "group_count": groups.len(),
                    "groups": groups,
                }))
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text = serde_json::to_string_pretty(&payload)
                        .unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => read_failed(req.id.as_ref(), "the private lab overview", &err),
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "private lab overview read task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_workspace_nodes" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_workspace_nodes")
                                    .unwrap_or("lists every node in the workspace")
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let workspace = state.workspace.clone();
            let registry = state.custody().registry();
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let details = workspace.agent_node_inventory()?;
                let inventory = details.instances;
                let labs = details.lab_groups;
                let roles = inventory.roles;
                let labels = inventory.labels;
                let wallets = details.node_wallets;
                let signers = inventory.signer_bindings;
                let hermes = inventory.hermes_agents;
                let health = details.health;
                let holds = inventory.restart_holds;
                let pins = details.runtime_pins;
                let now = crate::web::time::now_unix() as i64;
                let mut running = 0usize;
                let mut starting = 0usize;
                let mut stopped = 0usize;
                let mut error = 0usize;
                let mut rows = Vec::new();
                for node in inventory.nodes {
                    match node.status {
                        crate::types::NodeStatus::Running => running += 1,
                        crate::types::NodeStatus::Starting => starting += 1,
                        crate::types::NodeStatus::Stopped => stopped += 1,
                        crate::types::NodeStatus::Error => error += 1,
                    }
                    let node_labels = labels.get(&node.id).cloned().unwrap_or_default();
                    let environment =
                        (!node_labels.environment.is_empty()).then_some(node_labels.environment);
                    let owner = (!node_labels.owner.is_empty()).then_some(node_labels.owner);
                    let restart_hold = holds.get(&node.id).map(|(held_at_unix, reason)| {
                        json!({"held_at_unix": held_at_unix, "reason": reason})
                    });
                    let version_pin = pins
                        .get(&node.id)
                        .map(|(reason, at_unix)| json!({"reason": reason, "at_unix": at_unix}));
                    let role = roles.get(&node.id);
                    let signer_binding = signers.get(&node.id).map(|binding| {
                        let backend = registry.backend(&binding.backend_id).ok();
                        json!({
                            "backend_id": binding.backend_id,
                            "key_id": binding.key_id,
                            "backend_loaded": backend.is_some(),
                            "signing_ready": backend.map(|backend| backend.signing_ready()),
                        })
                    });
                    let hermes_agent = hermes.get(&node.id).map(|agent| json!(agent.summary(now)));
                    let mut row = json!({
                        "id": node.id,
                        "name": node.name,
                        "role": role.map(|role| role.label()),
                        "role_slug": role.map(|role| role.slug()),
                        "wallet_profile_id": wallets.get(&node.id),
                        "signer_binding": signer_binding,
                        "hermes_agent": hermes_agent,
                        "client": node.node_type.to_string(),
                        "version": node.runtime_version,
                        "status": node.status.label(),
                        "network": node.network.to_string(),
                        "rpc_port": node.rpc_port,
                        "p2p_port": node.p2p_port,
                        "ws_port": node.ws_port,
                        "lab_magic": labs.get(&node.id),
                        "labels": {
                            "environment": environment,
                            "owner": owner,
                            "tags": node_labels.tags,
                        },
                        "health": health.get(&node.id).map(|row| row.state.label()),
                        "restart_hold": restart_hold,
                        "version_pin": version_pin,
                    });
                    crate::redaction::redact_agent_settings(&mut row, false);
                    rows.push(row);
                }
                Ok(json!({
                    "node_count": rows.len(),
                    "summary": {
                        "running": running,
                        "starting": starting,
                        "stopped": stopped,
                        "error": error,
                    },
                    "nodes": rows,
                }))
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text = serde_json::to_string_pretty(&payload)
                        .unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => read_failed(req.id.as_ref(), "the workspace node inventory", &err),
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "workspace node inventory read task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_workspace_identity" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_workspace_identity").unwrap_or(
                                    "reads every node identity binding and watch in the workspace"
                                )
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let workspace = state.workspace.clone();
            let repository = state.engine_state().repository;
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let nodes = workspace.list_nodes()?;
                let sources = repository.workspace_inspection_sources()?;
                let witnesses = repository.workspace_identity_witnesses()?;
                let watches = repository.workspace_identity_watches()?;
                let describe = |binding: Option<&(String, u32, String)>| {
                    binding.map(|(source_id, magic, genesis)| {
                        let reader = nodes.iter().find(|node| &node.id == source_id);
                        json!({
                            "id": source_id,
                            "name": reader.map(|node| node.name.clone()),
                            "running": reader.is_some_and(|node| node.status.is_running()),
                            "magic": magic,
                            "genesis": genesis,
                        })
                    })
                };
                let rows = nodes
                    .iter()
                    .map(|node| {
                        let node_watches = watches
                            .get(&node.id)
                            .map(|list| {
                                list.iter()
                                    .map(|(duty, fingerprint)| {
                                        json!({"duty": duty, "fingerprint": fingerprint})
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default();
                        json!({
                            "node_id": node.id.clone(),
                            "node_name": node.name.clone(),
                            "inspection_source": describe(sources.get(&node.id)),
                            "identity_witness": describe(witnesses.get(&node.id)),
                            "watches": node_watches,
                        })
                    })
                    .collect::<Vec<_>>();
                Ok(json!({
                    "node_count": rows.len(),
                    "nodes": rows,
                }))
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text =
                        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => {
                    read_failed(req.id.as_ref(), "the workspace identity bindings", &err)
                }
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "workspace identity task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_workspace_skills" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_workspace_skills")
                                    .unwrap_or("reads every node's stored agent skills")
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let workspace = state.workspace.clone();
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let nodes = workspace.list_nodes()?;
                let mut stored = workspace.list_all_hermes_skills()?;
                let catalogue = catalogue(true);
                let mut proposed = 0usize;
                let mut enabled = 0usize;
                let mut disabled = 0usize;
                let mut rejected = 0usize;
                let mut runnable = 0usize;
                let mut blocked = 0usize;
                let mut skill_count = 0usize;
                let mut rows = Vec::new();
                for node in nodes {
                    let mut entries = Vec::new();
                    for skill in stored.remove(&node.id).unwrap_or_default() {
                        skill_count += 1;
                        match skill.state {
                            crate::agents::HermesSkillState::Proposed => proposed += 1,
                            crate::agents::HermesSkillState::Enabled => enabled += 1,
                            crate::agents::HermesSkillState::Disabled => disabled += 1,
                            crate::agents::HermesSkillState::Rejected => rejected += 1,
                        }
                        let blocked_reason =
                            super::hermes_skills::blocked_reason(&catalogue, &skill);
                        if blocked_reason.is_none() {
                            runnable += 1;
                        } else {
                            blocked += 1;
                        }
                        entries.push(json!({
                            "id": skill.id,
                            "name": skill.name,
                            "description": skill.description,
                            "origin": skill.origin.as_str(),
                            "state": skill.state.as_str(),
                            "runnable": blocked_reason.is_none(),
                            "blocked_reason": blocked_reason,
                            "step_count": skill.steps.len(),
                            "steps": skill.steps.iter().map(|step| json!({
                                "tool": step.tool,
                                "note": step.note,
                            })).collect::<Vec<_>>(),
                            "rationale": skill.rationale,
                            "created_at_unix": skill.created_at_unix,
                            "updated_at_unix": skill.updated_at_unix,
                            "use_count": skill.use_count,
                            "helped_count": skill.helped_count,
                            "last_used_at_unix": skill.last_used_at_unix,
                        }));
                    }
                    rows.push(json!({
                        "node_id": node.id,
                        "node_name": node.name,
                        "skill_count": entries.len(),
                        "skills": entries,
                    }));
                }
                Ok(json!({
                    "node_count": rows.len(),
                    "skill_count": skill_count,
                    "summary": {
                        "proposed": proposed,
                        "enabled": enabled,
                        "disabled": disabled,
                        "rejected": rejected,
                        "runnable": runnable,
                        "blocked": blocked,
                    },
                    "nodes": rows,
                }))
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text = serde_json::to_string_pretty(&payload)
                        .unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => {
                    read_failed(req.id.as_ref(), "the workspace agent skills", &err)
                }
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "workspace agent skills read task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_workspace_upgrade_reviews" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_workspace_upgrade_reviews")
                                    .unwrap_or("reads every node's runtime upgrade acceptance review in the workspace")
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let workspace = state.workspace.clone();
            let repository = state.engine_state().repository;
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let nodes = workspace.list_nodes()?;
                crate::core::chain_comparison::upgrade::workspace_reviews(&repository, &nodes)
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text = serde_json::to_string_pretty(&payload)
                        .unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => {
                    read_failed(req.id.as_ref(), "the workspace runtime upgrade reviews", &err)
                }
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "workspace runtime upgrade reviews read task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_read_routes" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_read_routes")
                                    .unwrap_or("lists every read route in the workspace")
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let workspace = state.workspace.clone();
            let repository = state.engine_state().repository;
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let nodes = workspace.list_nodes()?;
                let routes = repository.read_routes()?;
                let incidents = repository.route_incident_counts()?;
                let name_of = |id: &str| {
                    nodes
                        .iter()
                        .find(|node| node.id == id)
                        .map(|node| node.name.clone())
                };
                let rows = routes
                    .iter()
                    .map(|route| {
                        let guard = route.guard.as_ref().map(|guard| {
                            let witness = json!({
                                "id": guard.witness_id.clone(),
                                "name": name_of(&guard.witness_id),
                            });
                            let standby = guard.standby_id.as_ref().map(|id| {
                                json!({"id": id.clone(), "name": name_of(id)})
                            });
                            json!({"witness": witness, "standby": standby})
                        });
                        json!({
                            "name": route.name.clone(),
                            "target": {
                                "id": route.node_id.clone(),
                                "name": name_of(&route.node_id),
                            },
                            "network_id": route.network_id,
                            "genesis": route.genesis.clone(),
                            "checkpoint": {
                                "height": route.height,
                                "block_hash": route.block_hash.clone(),
                                "state_root": route.state_root.clone(),
                            },
                            "guard": guard,
                            "incident_count": incidents.get(&route.name).copied().unwrap_or_default(),
                        })
                    })
                    .collect::<Vec<_>>();
                Ok(json!({
                    "route_count": rows.len(),
                    "routes": rows,
                }))
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text =
                        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => read_failed(req.id.as_ref(), "the workspace read routes", &err),
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "workspace read route task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_fleet_readiness" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_fleet_readiness")
                                    .unwrap_or("reads the readiness verdict of every node in the workspace")
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let state_for_task = state.clone();
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let diagnostics = super::fleet_diagnostics(&state_for_task)?;
                let payload = super::readiness::payload(&diagnostics);
                Ok(serde_json::to_value(&payload)?)
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text =
                        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => {
                    read_failed(req.id.as_ref(), "the workspace readiness report", &err)
                }
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "workspace readiness task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_plugin_inventory" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_plugin_inventory").unwrap_or(
                                    "lists every node plugin state and installed package in the workspace"
                                )
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let workspace = state.workspace.clone();
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let nodes = workspace.list_nodes()?;
                let states_by_node = workspace.list_all_plugin_states()?;
                let installations_by_node = workspace.list_all_plugin_installations()?;
                let mut rows = Vec::with_capacity(nodes.len());
                for node in nodes {
                    let states = states_by_node.get(&node.id).map_or(&[][..], Vec::as_slice);
                    let plugins = crate::catalog::PluginCatalog
                        .for_node_type(node.node_type)
                        .into_iter()
                        .map(|definition| {
                            let decided_by_runtime = !crate::plugins::plugin_toggle_changes_launch(
                                node.node_type,
                                definition.id,
                            );
                            let enabled = if decided_by_runtime {
                                node.rpc_port > 0
                            } else {
                                states
                                    .iter()
                                    .any(|state| state.plugin_id == definition.id && state.enabled)
                            };
                            json!({
                                "id": definition.id.to_string(),
                                "name": definition.name,
                                "category": definition.category.to_string(),
                                "description": definition.description,
                                "enabled": enabled,
                                "decided_by": if decided_by_runtime {
                                    "the runtime, from this node's RPC port"
                                } else {
                                    "this node's launch configuration"
                                },
                                "requires_restart": definition.requires_restart,
                            })
                        })
                        .collect::<Vec<_>>();
                    let packages = installations_by_node
                        .get(&node.id)
                        .map_or(&[][..], Vec::as_slice)
                        .iter()
                        .map(|installation| {
                            let files = installation.files_state();
                            json!({
                                "plugin_id": installation.plugin_id.to_string(),
                                "sha256": installation.sha256.clone(),
                                "package_bytes": installation.package_bytes,
                                "installed_files": installation.installed_files,
                                "expanded_bytes": installation.expanded_bytes,
                                "installed_at_unix": installation.installed_at_unix,
                                "files_present": files.is_installed(),
                                "files_state": files.label(),
                            })
                        })
                        .collect::<Vec<_>>();
                    rows.push(json!({
                        "id": node.id,
                        "name": node.name,
                        "client": node.node_type.to_string(),
                        "plugins": plugins,
                        "installations": packages,
                    }));
                }
                Ok(json!({
                    "node_count": rows.len(),
                    "nodes": rows,
                }))
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text = serde_json::to_string_pretty(&payload)
                        .unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => read_failed(req.id.as_ref(), "the workspace plugin inventory", &err),
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "workspace plugin inventory task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_workspace_alert_status" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_workspace_alert_status").unwrap_or(
                                    "reads alert delivery evidence across the workspace"
                                )
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let repository = state.engine_state().repository;
            let outcome = tokio::task::spawn_blocking(move || {
                crate::web::alert_status::report(&repository, None)
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text = serde_json::to_string_pretty(&payload)
                        .unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => read_failed(
                    req.id.as_ref(),
                    "the workspace alert delivery status",
                    &err,
                ),
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "workspace alert status task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_workspace_policies" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_workspace_policies").unwrap_or(
                                    "reads the workspace operational policies"
                                )
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let workspace = state.workspace.clone();
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let watchdog = workspace.load_watchdog_policy()?;
                let rpc = workspace.load_rpc_health_monitor_policy()?;
                let budget = workspace.load_observation_budget()?;
                let upgrade = workspace.load_runtime_upgrade_policy()?;
                Ok(json!({
                    "watchdog": {
                        "enabled": watchdog.enabled,
                        "max_restart_attempts": watchdog.max_restart_attempts,
                        "base_delay_seconds": watchdog.base_delay.as_secs(),
                        "max_delay_seconds": watchdog.max_delay.as_secs(),
                        "jitter_enabled": watchdog.jitter_enabled,
                    },
                    "rpc_health_monitor": {
                        "enabled": rpc.enabled,
                        "interval_seconds": rpc.interval_seconds,
                    },
                    "observation_budget": {
                        "max_nodes_per_tick": budget.max_nodes_per_tick,
                        "probe_timeout_seconds": budget.probe_timeout_seconds,
                    },
                    "runtime_upgrade": {
                        "enabled": upgrade.enabled,
                        "catalog_profile_id": upgrade.catalog_profile_id,
                        "interval_minutes": upgrade.interval_minutes,
                        "require_signed_catalog": upgrade.require_signed_catalog,
                        "max_nodes_per_run": upgrade.max_nodes_per_run,
                        "maintenance_window_enabled": upgrade.maintenance_window_enabled,
                        "maintenance_window_start_minute_utc": upgrade.maintenance_window_start_minute_utc,
                        "maintenance_window_end_minute_utc": upgrade.maintenance_window_end_minute_utc,
                        "wave_delay_minutes": upgrade.wave_delay_minutes,
                        "last_checked_at_unix": upgrade.last_checked_at_unix,
                        "last_applied_at_unix": upgrade.last_applied_at_unix,
                    },
                }))
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text =
                        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => read_failed(req.id.as_ref(), "the workspace policies", &err),
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "workspace policy task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_federation_status" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_federation_status").unwrap_or(
                                    "reads the federation monitor policy and server probes in the workspace"
                                )
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let workspace = state.workspace.clone();
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let policy = workspace
                    .load_remote_federation_monitor_policy()?
                    .normalized();
                let now = crate::web::time::now_unix();
                let profiles = workspace.list_remote_servers()?;
                let latest = workspace.latest_remote_server_probes_by_id()?;
                let mut enabled_count = 0usize;
                let mut healthy = 0usize;
                let mut unreachable = 0usize;
                let mut not_current = 0usize;
                let mut never_probed = 0usize;
                let mut rows = Vec::new();
                for profile in &profiles {
                    if profile.enabled {
                        enabled_count += 1;
                    }
                    let record = latest.get(&profile.id).cloned();
                    let reason = record
                        .as_ref()
                        .and_then(|record| policy.probe_freshness_reason(profile, record, now));
                    let current = record.is_some() && reason.is_none();
                    if record.is_none() {
                        never_probed += 1;
                    }
                    if reason.is_some() {
                        not_current += 1;
                    }
                    if current {
                        if let Some(record) = &record {
                            match record.status {
                                crate::federation::RemoteProbeStatus::Healthy => healthy += 1,
                                crate::federation::RemoteProbeStatus::Unreachable => {
                                    unreachable += 1
                                }
                                _ => {}
                            }
                        }
                    }
                    let probe = record.map(|record| {
                        json!({
                            "status": record.status.label(),
                            "checked_at_unix": record.checked_at_unix,
                            "total_nodes": record.total_nodes,
                            "running_nodes": record.running_nodes,
                            "syncing_nodes": record.syncing_nodes,
                            "error_nodes": record.error_nodes,
                            "total_blocks": record.total_blocks,
                            "total_peers": record.total_peers,
                            "public_node_count": record.public_node_count,
                            "message": record.message,
                        })
                    });
                    rows.push(json!({
                        "id": profile.id.clone(),
                        "name": profile.name.clone(),
                        "base_url": profile.base_url.clone(),
                        "description": profile.description.clone(),
                        "enabled": profile.enabled,
                        "current": current,
                        "not_current_reason": reason,
                        "probe": probe,
                    }));
                }
                Ok(json!({
                    "monitor": {
                        "enabled": policy.enabled,
                        "interval_seconds": policy.interval_seconds,
                    },
                    "server_count": rows.len(),
                    "summary": {
                        "enabled": enabled_count,
                        "healthy": healthy,
                        "unreachable": unreachable,
                        "not_current": not_current,
                        "never_probed": never_probed,
                    },
                    "servers": rows,
                }))
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text =
                        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => read_failed(req.id.as_ref(), "the federated server status", &err),
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "federation status task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_workspace_snapshots" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_workspace_snapshots").unwrap_or(
                                    "lists every fast-sync snapshot and cached file state in the workspace"
                                )
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let workspace = state.workspace.clone();
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let nodes = workspace.list_nodes()?;
                let snapshots = workspace.list_fast_sync_snapshots()?;
                let mut rows = Vec::new();
                for snapshot in &snapshots {
                    let cached_state = snapshot.cached_file_state();
                    let mode = crate::snapshots::snapshot_apply_mode(snapshot);
                    let compatible_nodes = nodes
                        .iter()
                        .filter(|node| {
                            node.node_type == snapshot.node_type && node.network == snapshot.network
                        })
                        .map(|node| {
                            json!({
                                "id": node.id,
                                "name": node.name,
                                "status": node.status.label(),
                                "data_dir_known": crate::snapshots::node_data_dir_is_known(node),
                            })
                        })
                        .collect::<Vec<_>>();
                    rows.push(json!({
                        "id": snapshot.id.clone(),
                        "label": snapshot.label.clone(),
                        "network": snapshot.network.to_string(),
                        "runtime": snapshot.node_type.to_string(),
                        "expected_sha256": snapshot.expected_sha256.clone(),
                        "verified_sha256": snapshot.verified_sha256.clone(),
                        "verified_at_unix": snapshot.verified_at_unix,
                        "bytes": snapshot.bytes,
                        "download_max_bytes": snapshot.download_max_bytes,
                        "has_download_url": snapshot.source_url.is_some(),
                        "stage": snapshot.stage_label(),
                        "import_mode": mode.label(),
                        "applicable": mode != crate::snapshots::SnapshotImportMode::RawFile,
                        "cached_file_state": cached_state.code(),
                        "cached_file_label": cached_state.label(),
                        "cached_file_present": cached_state.is_regular_file(),
                        "compatible_nodes": compatible_nodes,
                    }));
                }
                Ok(json!({
                    "snapshot_count": rows.len(),
                    "snapshots": rows,
                }))
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text =
                        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => read_failed(req.id.as_ref(), "the snapshot inventory", &err),
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "snapshot inventory task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_workspace_backups" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_workspace_backups").unwrap_or(
                                    "lists workspace backup archives written on this host"
                                )
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let state_for_task = state.clone();
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let dir = state_for_task.workspace_child_dir("export").join("backup");
                let directory_state = match std::fs::metadata(&dir) {
                    Ok(metadata) if metadata.is_dir() => "directory",
                    Ok(_) => anyhow::bail!("the workspace backup export path is not a directory"),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => "missing",
                    Err(error) => {
                        anyhow::bail!(
                            "the workspace backup export path could not be inspected ({error})"
                        );
                    }
                };
                let archives = if directory_state == "directory" {
                    crate::backup::list_backup_archives(&dir)?
                } else {
                    Vec::new()
                };
                let rows = archives
                    .iter()
                    .map(|archive| {
                        json!({
                            "file_name": archive.file_name,
                            "bytes": archive.bytes,
                            "modified_at_unix": archive.modified_at_unix,
                        })
                    })
                    .collect::<Vec<_>>();
                Ok(json!({
                    "directory_state": directory_state,
                    "archive_count": rows.len(),
                    "archives": rows,
                }))
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text = serde_json::to_string_pretty(&payload)
                        .unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => read_failed(req.id.as_ref(), "the workspace backup archives", &err),
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "workspace backup archive task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_workspace_jobs" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_workspace_jobs").unwrap_or(
                                    "reads the workspace background jobs and progress"
                                )
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let state_for_task = state.clone();
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let jobs = state_for_task.jobs.recent();
                let payload = super::jobs::JobListPayload::from_jobs(&jobs);
                let mut running = 0usize;
                let mut succeeded = 0usize;
                let mut failed = 0usize;
                for job in &payload.jobs {
                    match job.status.as_str() {
                        "running" => running += 1,
                        "done" => succeeded += 1,
                        "failed" => failed += 1,
                        _ => {}
                    }
                }
                Ok(json!({
                    "job_count": payload.jobs.len(),
                    "running": running,
                    "succeeded": succeeded,
                    "failed": failed,
                    "jobs": serde_json::to_value(&payload.jobs)?,
                }))
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text =
                        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => read_failed(req.id.as_ref(), "the workspace background jobs", &err),
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "workspace jobs task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_workspace_logs" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_workspace_logs").unwrap_or(
                                    "lists every node log file state in the workspace"
                                )
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let workspace = state.workspace.clone();
            let logs_dir = state.workspace_child_dir("logs");
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let mut rows = Vec::new();
                for node in workspace.list_nodes()? {
                    let path = crate::supervisor::log_path_for(&logs_dir, &node);
                    let (log_state, size_bytes, modified_at_unix, error) =
                        match std::fs::metadata(&path) {
                            Ok(metadata) if metadata.is_file() => {
                                let modified_at_unix = metadata
                                    .modified()
                                    .ok()
                                    .and_then(|time| {
                                        time.duration_since(std::time::UNIX_EPOCH).ok()
                                    })
                                    .map(|duration| duration.as_secs());
                                ("file", Some(metadata.len()), modified_at_unix, None)
                            }
                            Ok(_) => ("not_a_file", None, None, None),
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                                ("missing", None, None, None)
                            }
                            Err(error) => ("unreadable", None, None, Some(error.to_string())),
                        };
                    rows.push(json!({
                        "node_id": node.id,
                        "node_name": node.name,
                        "client": node.node_type.to_string(),
                        "status": node.status.label(),
                        "log_state": log_state,
                        "size_bytes": size_bytes,
                        "modified_at_unix": modified_at_unix,
                        "error": error,
                    }));
                }
                Ok(json!({
                    "node_count": rows.len(),
                    "logs": rows,
                }))
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text =
                        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => read_failed(req.id.as_ref(), "the workspace log states", &err),
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "workspace log state task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_runtime_catalog_profiles" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_runtime_catalog_profiles").unwrap_or(
                                    "lists every runtime catalog profile in the workspace"
                                )
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let workspace = state.workspace.clone();
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let describe = |source: &str| {
                    let trimmed = source.trim();
                    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                        ("remote", Some(trimmed.to_string()), None)
                    } else {
                        (
                            "local",
                            None,
                            std::path::Path::new(trimmed)
                                .file_name()
                                .and_then(|name| name.to_str())
                                .map(str::to_string),
                        )
                    }
                };
                let mut profiles = Vec::new();
                for profile in workspace.list_runtime_catalog_profiles()? {
                    let (source_kind, source, source_file_name) = describe(&profile.source);
                    let (signature_source_kind, signature_source, signature_source_file_name) =
                        match profile.signature_source.as_deref() {
                            None => (None, None, None),
                            Some(signature) => {
                                let (kind, remote, file_name) = describe(signature);
                                (Some(kind), remote, file_name)
                            }
                        };
                    profiles.push(json!({
                        "id": profile.id,
                        "label": profile.label,
                        "enabled": profile.enabled,
                        "source_kind": source_kind,
                        "source": source,
                        "source_file_name": source_file_name,
                        "signature_source_kind": signature_source_kind,
                        "signature_source": signature_source,
                        "signature_source_file_name": signature_source_file_name,
                        "signed": profile.ed25519_public_key.is_some() || profile.signature_source.is_some(),
                        "ed25519_public_key": profile.ed25519_public_key,
                        "max_bytes": profile.max_bytes,
                        "last_loaded_at_unix": profile.last_loaded_at_unix,
                        "last_signature_verified": profile.last_signature_verified,
                        "last_bytes": profile.last_bytes,
                    }));
                }
                Ok(json!({
                    "profile_count": profiles.len(),
                    "profiles": profiles,
                }))
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text = serde_json::to_string_pretty(&payload)
                        .unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => {
                    read_failed(req.id.as_ref(), "the runtime catalog profiles", &err)
                }
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "runtime catalog profile task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_host_health" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_host_health").unwrap_or(
                                    "reads this host's CPU, memory, process and watchdog state"
                                )
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let state = state.clone();
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let (_, snapshot) = crate::web::pages::metrics_page::workspace_snapshot(&state)?;
                let watchdog = state.workspace.load_watchdog_policy()?;
                let exhausted = state.workspace.nodes_the_watchdog_gave_up_on()?;
                Ok(json!({
                    "captured_at_unix": snapshot.captured_at_unix,
                    "system": snapshot.system,
                    "node_processes": snapshot.node_processes,
                    "missing_processes": snapshot.missing_processes,
                    "watchdog": {
                        "enabled": watchdog.enabled,
                        "max_restart_attempts": watchdog.max_restart_attempts,
                        "exhausted_nodes": exhausted
                            .iter()
                            .map(|node| json!({"id": node.id, "name": node.name}))
                            .collect::<Vec<_>>(),
                    },
                }))
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text =
                        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => read_failed(req.id.as_ref(), "the host health snapshot", &err),
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "host health task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_workspace_access_keys" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_workspace_access_keys").unwrap_or(
                                    "lists every API token in the workspace"
                                )
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let workspace = state.workspace.clone();
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                let keys: Vec<Value> = workspace
                    .list_api_tokens()?
                    .into_iter()
                    .map(|token| {
                        json!({
                            "id": token.id.to_string(),
                            "display_id": token.display_id(),
                            "name": token.name,
                            "permissions": token
                                .permissions
                                .iter()
                                .map(ToString::to_string)
                                .collect::<Vec<_>>(),
                            "created_at_unix": token.created_at_unix,
                            "expires_at_unix": token.expires_at_unix,
                            "expired": token.is_expired(),
                        })
                    })
                    .collect();
                Ok(json!({
                    "key_count": keys.len(),
                    "keys": keys,
                }))
            })
            .await;
            match outcome {
                Ok(Ok(payload)) => {
                    let text =
                        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => read_failed(req.id.as_ref(), "the workspace API tokens", &err),
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "API token task unavailable" }
                }))
                .into_response(),
            }
        }
        "get_signer_audit" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": format!(
                                "This tool {}, so a credential confined to one instance cannot call it.",
                                workspace_only_reason("get_signer_audit").unwrap_or(
                                    "reads the signer service's keys, callers and audit record across the workspace"
                                )
                            )
                        }
                    })),
                )
                    .into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if !arguments.as_object().is_some_and(|value| value.is_empty()) {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32602, "message": "This tool accepts no arguments" }
                }))
                .into_response();
            }
            let outcome = state
                .custody()
                .ask(crate::web::pages::signer::signer_inventory)
                .await;
            match outcome {
                Ok(inventory) => {
                    let keys: Vec<Value> = inventory
                        .keys
                        .iter()
                        .map(|key| {
                            json!({
                                "key_id": key.key_id.clone(),
                                "label": key.label.clone(),
                                "network": key.network.clone(),
                                "address": key.address.clone(),
                                "signing_enabled": key.signing_enabled,
                            })
                        })
                        .collect();
                    let callers: Vec<Value> = inventory
                        .callers
                        .iter()
                        .map(|caller| {
                            json!({
                                "id": caller.id.clone(),
                                "label": caller.label.clone(),
                                "auth_mode": caller.auth_mode.clone(),
                                "disabled": caller.disabled,
                            })
                        })
                        .collect();
                    let audit: Vec<Value> = inventory
                        .audit
                        .iter()
                        .map(|row| {
                            let key_label = row
                                .key_id
                                .as_deref()
                                .and_then(|id| inventory.keys.iter().find(|key| key.key_id == id))
                                .map(|key| key.label.clone());
                            let caller_label = row
                                .caller_id
                                .as_deref()
                                .and_then(|id| {
                                    inventory.callers.iter().find(|caller| caller.id == id)
                                })
                                .map(|caller| caller.label.clone());
                            json!({
                                "id": row.id,
                                "recorded_at_unix": row.recorded_at_unix,
                                "action": row.action.clone(),
                                "outcome": row.outcome.clone(),
                                "key_id": row.key_id.clone(),
                                "key_label": key_label,
                                "caller_id": row.caller_id.clone(),
                                "caller_label": caller_label,
                                "tx_id": row.tx_id.clone(),
                                "origin": row.origin.clone(),
                                "reason": row.reason.clone(),
                                "detail": row.detail.clone(),
                            })
                        })
                        .collect();
                    let payload = json!({
                        "row_limit": crate::web::pages::signer::SIGNER_AUDIT_ROWS,
                        "key_count": keys.len(),
                        "keys": keys,
                        "caller_count": callers.len(),
                        "callers": callers,
                        "audit_count": audit.len(),
                        "audit": audit,
                    });
                    let text =
                        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": payload
                        }
                    }))
                    .into_response()
                }
                Err(err) => read_failed(req.id.as_ref(), "the signer audit and inventory", &err),
            }
        }
        "get_monitoring_health" => {
            let workspace = state.workspace.clone();
            let repository = state.engine_state().repository;
            let node_id = node.id.clone();
            let outcome = tokio::task::spawn_blocking(move || -> anyhow::Result<Vec<Value>> {
                let others: Vec<NodeConfig> = if confined {
                    workspace
                        .list_nodes()?
                        .into_iter()
                        .filter(|n| n.id != node_id)
                        .collect()
                } else {
                    Vec::new()
                };
                // One row per read a monitor hangs off. The read is the
                // current answer and the entry is the last time this
                // workspace said it failed; the two are kept apart because an
                // entry records a moment rather than a state, and a monitor
                // that has been failing for a week holds one entry from the
                // start of it.
                let watches = vec![
                    (
                        "the watchdog restart policy",
                        EventKind::WatchdogPolicyUnreadable,
                        workspace.load_watchdog_policy().is_ok(),
                    ),
                    (
                        "the RPC health monitor policy",
                        EventKind::RpcHealthMonitorPolicyUnreadable,
                        workspace.load_rpc_health_monitor_policy().is_ok(),
                    ),
                    (
                        "the stored node health",
                        EventKind::NodeHealthUnreadable,
                        workspace.list_node_health().is_ok(),
                    ),
                    (
                        "the sample history of each node",
                        EventKind::NodeHistoryUnreadable,
                        workspace
                            .list_nodes()
                            .and_then(|nodes| repository.fleet_sample_histories(&nodes, 1))
                            .is_ok(),
                    ),
                    (
                        "the recorded node duties",
                        EventKind::NodeRolesUnreadable,
                        workspace.list_node_roles().is_ok(),
                    ),
                    (
                        "the N3 identity targets",
                        EventKind::IdentityTargetsUnreadable,
                        repository.identity_targets().is_ok(),
                    ),
                    (
                        "the runtime upgrade policy",
                        EventKind::RuntimeUpgradePolicyUnreadable,
                        workspace.load_runtime_upgrade_policy().is_ok(),
                    ),
                    (
                        "the registered NeoFS services",
                        EventKind::NeoFsMonitorsUnreadable,
                        repository.neofs_monitors().is_ok(),
                    ),
                    (
                        "the historical recheck jobs",
                        EventKind::BackfillJobsUnreadable,
                        repository.backfill_jobs().is_ok(),
                    ),
                    (
                        "the private lab membership",
                        EventKind::LabGroupsUnreadable,
                        repository.lab_groups().is_ok(),
                    ),
                ];
                let warnings =
                    repository.latest_event_warnings(watches.iter().map(|(_, kind, _)| *kind))?;
                let mut rows = Vec::with_capacity(watches.len());
                for ((watch, kind, readable), last) in watches.into_iter().zip(warnings) {
                    rows.push(json!({
                        "watch": watch,
                        "kind": kind.label(),
                        "readable_now": readable,
                        "last_failure": last.map(|event| json!({
                            "occurred_at_unix": event.occurred_at_unix,
                            "severity": event.severity.label(),
                            "message": confine_message(&event.message, &others),
                        })),
                    }));
                }
                Ok(rows)
            })
            .await;
            match outcome {
                Ok(Ok(rows)) => {
                    let text =
                        serde_json::to_string_pretty(&rows).unwrap_or_else(|_| "[]".to_string());
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": { "watches": rows }
                        }
                    }))
                    .into_response()
                }
                Ok(Err(err)) => {
                    read_failed(req.id.as_ref(), "this workspace monitoring reads", &err)
                }
                Err(_) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "monitoring read task unavailable" }
                }))
                .into_response(),
            }
        }
        "list_skills" | "propose_skill" | "record_skill_outcome" => {
            super::hermes_skills::call(state, node, req, confined, tool_name)
        }
        other => {
            return Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "error": { "code": -32601, "message": format!("Unknown tool '{other}'") }
            }))
            .into_response()
        }
    };
    if recheck.is_none() && read_session.is_none() {
        return reply;
    }
    super::hermes_mcp::publish_read(
        state,
        read_session.as_ref(),
        recheck,
        req.id.as_ref(),
        reply,
    )
    .await
}

/// A workspace read that failed while a tool was answering.
///
/// These tools report absence as a fact — "unbound", "not judged", a null
/// duty — so a failed read has to be an error. An agent told that a signer is
/// unbound because the database could not be read acts on something nobody
/// observed, and the detail of the failure is kept out of the answer because
/// the caller may be a third-party model.
pub(super) fn read_failed(id: Option<&Value>, subject: &str, err: &anyhow::Error) -> Response {
    log::error!("Hermes tool could not read {subject}: {err:#}");
    Json(json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": -32000, "message": format!("Could not read {subject}") }
    }))
    .into_response()
}

/// Why a tool is not offered to a credential confined to one instance.
///
/// The reason travels with the refusal. One sentence — "comparing two nodes
/// requires workspace access" — used to answer fifteen tools, most of which
/// compare nothing, so an agent read a scope boundary as a missing permission
/// and asked the operator for a broader credential instead of understanding
/// what it was not allowed to see.
fn workspace_only_reason(tool: &str) -> Option<&'static str> {
    Some(match tool {
        "compare_chain_state" => "reads another node's chain state",
        "list_chain_disputes" => "reads monitoring records that involve other nodes",
        "get_audit_progress" => "reads cross-client sampling across the workspace",
        "get_consensus_overview" => "reads the other validators of a private lab",
        "get_block_cache" => "reads a network-wide checkpoint and its witnesses",
        "get_block_cache_review" => "reads a network-wide conflict review",
        "get_identity_monitor" => "reads workspace watch identifiers",
        "get_inspection_source" => "names the other nodes that supply chain evidence",
        "get_replica_report" | "plan_verified_replica" => {
            "compares this node's replica against another node's cache"
        }
        "query_read_route" | "verify_route_view" => {
            "reads a named workspace route, which may point at another node"
        }
        "plan_route_handoff" => "previews switching a workspace route to another node",
        "get_route_incidents" => "reads response differences recorded for a workspace route",
        "get_signer_profiles" => "lists every signer backend in the workspace",
        "get_wallet_profiles" => "lists every wallet profile in the workspace",
        "get_neofs_status" => "samples every NeoFS monitor in the workspace",
        "get_runtime_inventory" => "lists every runtime installation in the workspace",
        "get_private_labs" => "reads every managed private lab in the workspace",
        "get_workspace_nodes" => "lists every node in the workspace",
        "get_workspace_identity" => "reads every node identity binding and watch in the workspace",
        "get_workspace_skills" => "reads every node's stored agent skills",
        "get_workspace_upgrade_reviews" => {
            "reads every node's runtime upgrade acceptance review in the workspace"
        }
        "get_read_routes" => "lists every read route in the workspace",
        "get_fleet_readiness" => "reads the readiness verdict of every node in the workspace",
        "get_plugin_inventory" => {
            "lists every node plugin state and installed package in the workspace"
        }
        "get_workspace_alert_status" => "reads alert delivery evidence across the workspace",
        "get_workspace_policies" => "reads the workspace operational policies",
        "get_federation_status" => {
            "reads the federation monitor policy and server probes in the workspace"
        }
        "get_workspace_snapshots" => {
            "lists every fast-sync snapshot and cached file state in the workspace"
        }
        "get_workspace_backups" => "lists workspace backup archives written on this host",
        "get_workspace_jobs" => "reads the workspace background jobs and progress",
        "get_workspace_logs" => "lists every node log file state in the workspace",
        "get_runtime_catalog_profiles" => "lists every runtime catalog profile in the workspace",
        "get_workspace_access_keys" => "lists every API token in the workspace",
        "get_signer_audit" => {
            "reads the signer service's keys, callers and audit record across the workspace"
        }
        "get_host_health" => "reads this host's CPU, memory, process and watchdog state",
        _ => return None,
    })
}

/// Turn a failed audit write into the note appended to a Hermes tool answer.
/// The action or refusal keeps its outcome; the model and operator both learn
/// that the journal trail is incomplete and why.
fn journal_failure_note(error: &anyhow::Error) -> String {
    log::warn!("Hermes tool action was not journalled: {error}");
    format!(" Warning: the journal entry could not be recorded: {error}")
}

/// The autonomous-healing grant, and the audit entry its absence leaves.
///
/// A refusal that writes nothing is invisible. The rate limit already
/// journalled its refusals, so an operator reading the journal saw an agent
/// stopped by the breaker and nothing at all about an agent that spent the
/// night pushing against a healing grant the operator had withdrawn.
fn require_autonomous_healing(
    state: &WebState,
    node: &NodeConfig,
    tool: &str,
    id: Option<&Value>,
    association: Option<&HermesAgentAssociation>,
) -> Option<Response> {
    if association.is_some_and(|assoc| assoc.autonomous_healing) {
        return None;
    }
    let message = match state.commands.record_event(NewRuntimeEvent {
        node_id: Some(node.id.clone()),
        node_name: Some(node.name.clone()),
        kind: EventKind::AgentActionRefused,
        severity: EventSeverity::Warning,
        message: format!(
            "Hermes Agent {tool} refused: autonomous self-healing is disabled for this node instance"
        ),
    }) {
        Ok(_) => "Autonomous self-healing is disabled for this node instance".to_string(),
        Err(error) => format!(
            "Autonomous self-healing is disabled for this node instance.{}",
            journal_failure_note(&error)
        ),
    };
    Some(
        (
            StatusCode::FORBIDDEN,
            Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32001, "message": message }
            })),
        )
            .into_response(),
    )
}

/// Every lifecycle transition this node's journal recorded in the window.
///
/// Counted from the journal rather than from a tally kept beside the tool, so
/// an operator's own restarts count too: the limit is on how often the node is
/// bounced, not on who asked. A start and a stop used to be invisible here,
/// which let an agent loop stop and start forever without tripping anything.
/// One action is one entry: the agent's own attribution entry is journalled
/// under `AgentActionExecuted`, which is deliberately not in this list.
const LIFECYCLE_KINDS: &[EventKind] = &[
    EventKind::NodeRestarted,
    EventKind::NodeStarted,
    EventKind::NodeStopped,
    EventKind::NodeStartFailed,
];

/// How many lifecycle actions one node may take in an hour.
pub(crate) const LIFECYCLE_LIMIT: usize = 5;

const SMOKE_KINDS: &[EventKind] = &[EventKind::RuntimeSmokeTested];
const SMOKE_LIMIT: usize = 10;

/// How many whole-workspace exports the journal may carry in an hour,
/// counted across the workspace so an operator's own `/backup` export
/// counts against the same budget the agent's tool is held to.
const SNAPSHOT_LIMIT: usize = 3;

/// What the lifecycle breaker says about this node right now.
///
/// One rule, read by the tools that enforce it and by the page that describes
/// it. The badge used to count two kinds over the newest fifty events while
/// enforcement counted four over two thousand rows, so a tripped breaker could
/// read as armed, and a journal that could not be read rendered green.
pub(crate) enum LifecycleBudget {
    /// The journal could not be read, so the breaker state is unknown. Not
    /// "armed": the tools refuse to act in exactly this case.
    Unknown,
    Counted {
        recent: usize,
        limit: usize,
    },
}

pub(crate) fn lifecycle_budget(state: &WebState, node: &NodeConfig) -> LifecycleBudget {
    match count_recent_actions(state, node, LIFECYCLE_KINDS) {
        Ok(recent) => LifecycleBudget::Counted {
            recent,
            limit: LIFECYCLE_LIMIT,
        },
        Err(_) => LifecycleBudget::Unknown,
    }
}

/// How many of `kinds` this node's journal holds in the last hour.
///
/// Each kind is read through its own kind-filtered query rather than one
/// unfiltered screenful of this node's history. That screenful is clamped to
/// 500 rows, so a node that logged heavily — including the
/// `AgentActionRefused` entries every refused attempt writes — pushed its own
/// restarts and skill proposals out of the window and let the breaker recover
/// with no operator involved. A journal that cannot be read refuses the action
/// instead of waving it through.
fn count_recent_actions(
    state: &WebState,
    node: &NodeConfig,
    kinds: &[EventKind],
) -> anyhow::Result<usize> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let since = now.saturating_sub(3600);
    state
        .workspace
        .count_event_kinds_since(kinds, Some(&node.id), since)
}

/// The refusal once `kinds` reaches `limit` in the last hour.
///
/// The refusal is journalled as itself. It used to borrow the kind of the
/// action it was refusing — `NodeStartFailed` for a lifecycle tool, and
/// `RuntimeSmokeTested` for a sweep — so the journal stated that a start had
/// failed when nothing had been attempted, the entry was counted by the very
/// filter that produced it, and a model retrying against the refusal appended
/// another one: a routable Critical alert on every retry, and a budget that
/// could never recover on its own.
pub(super) fn check_action_budget(
    state: &WebState,
    node: &NodeConfig,
    id: Option<&Value>,
    kinds: &[EventKind],
    limit: usize,
    what: &str,
) -> Option<Response> {
    budget_refusal(
        state,
        node,
        id,
        count_recent_actions(state, node, kinds),
        limit,
        what,
        "this node",
    )
}

/// The refusal once the workspace has taken `SNAPSHOT_LIMIT` exports in an
/// hour, whoever took them.
fn check_workspace_export_budget(
    state: &WebState,
    node: &NodeConfig,
    id: Option<&Value>,
) -> Option<Response> {
    budget_refusal(
        state,
        node,
        id,
        count_recent_workspace_exports(state),
        SNAPSHOT_LIMIT,
        "workspace exports",
        "the workspace",
    )
}

/// How many whole-workspace exports the journal holds in the last hour.
///
/// An export is a workspace action, so it is counted across the workspace
/// rather than per instance. The console's own `/backup` export is
/// journalled with no node at all, so a per-node count never saw it — the
/// tool description promised an operator's export counted against the same
/// budget and the code did the opposite — and a fleet of N instances could
/// take 3N plaintext archives of every node's configuration, API-token
/// digests and signer bindings in an hour.
///
/// Read by kind, so a busy journal cannot push the exports out of the
/// window this count looks at.
fn count_recent_workspace_exports(state: &WebState) -> anyhow::Result<usize> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    state
        .workspace
        .count_events_since(EventKind::BackupExported, None, now.saturating_sub(3600))
}

/// The refusal both budgets answer with, once a count reaches its limit.
fn budget_refusal(
    state: &WebState,
    node: &NodeConfig,
    id: Option<&Value>,
    recent: anyhow::Result<usize>,
    limit: usize,
    what: &str,
    scope: &str,
) -> Option<Response> {
    let recent = match recent {
        Ok(recent) => recent,
        Err(err) => {
            return Some(read_failed(
                id,
                &format!("the action history of {scope}"),
                &err,
            ))
        }
    };
    if recent < limit {
        return None;
    }
    let base = format!(
        "Circuit breaker active: {recent}/{limit} {what} recorded for {scope} in the last hour. Operator investigation is required before this tool will act again."
    );
    let message = match state.commands.record_event(NewRuntimeEvent {
        node_id: Some(node.id.clone()),
        node_name: Some(node.name.clone()),
        kind: EventKind::AgentActionRefused,
        severity: EventSeverity::Warning,
        message: format!(
            "Hermes autonomous action refused by its rate limit: {recent}/{limit} {what} in the last hour"
        ),
    }) {
        Ok(_) => base,
        Err(error) => format!("{base}{}", journal_failure_note(&error)),
    };
    Some(
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32000,
                "message": message
            }
        }))
        .into_response(),
    )
}

/// An operator's hold on automatic restarts of this node.
///
/// The watchdog already refuses to relaunch a held node. The agent's own
/// restart, start and stop tools did not, so `get_node_status` could tell a
/// model "Restart Held: true" and the model's next call acted on the node
/// anyway — an operator's "leave this alone while I edit it" that the tool
/// surface did not enforce. Stopping a held node is the worst of the three:
/// the watchdog will not bring it back, so the node stays down until a person
/// notices.
fn check_restart_hold(
    state: &WebState,
    node: &NodeConfig,
    tool: &str,
    id: Option<&Value>,
) -> Option<Response> {
    match state.workspace.node_restart_hold(&node.id) {
        Ok(None) => None,
        Ok(Some((until, reason))) => {
            let reason = crate::redaction::redact_sensitive_text(&reason);
            let because = if reason.trim().is_empty() {
                String::new()
            } else {
                format!(": {reason}")
            };
            // The hold is the operator's own decision, so the attempt belongs
            // in the journal beside it: an agent that keeps trying to restart a
            // node someone is editing is a fact an operator has to be able to
            // see, and the answer to the model is not evidence of it.
            let base = format!(
                "An operator is holding automatic restarts of this node, placed at unix {until}{because}. The hold has no expiry and this tool does not lift it; ask the operator to release it."
            );
            let message = match state.commands.record_event(NewRuntimeEvent {
                node_id: Some(node.id.clone()),
                node_name: Some(node.name.clone()),
                kind: EventKind::AgentActionRefused,
                severity: EventSeverity::Warning,
                message: format!(
                    "Hermes Agent {tool} refused: an operator is holding automatic restarts of this node, placed at unix {until}{because}"
                ),
            }) {
                Ok(_) => base,
                Err(error) => format!("{base}{}", journal_failure_note(&error)),
            };
            Some(
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": -32002,
                        "message": message
                    }
                }))
                .into_response(),
            )
        }
        Err(err) => Some(read_failed(id, "the restart hold", &err)),
    }
}

/// A journal message with every other instance's identifiers removed.
///
/// The journal is node-scoped but its messages are not: a watchdog or
/// upgrade-hold entry names the peer it acted with. A credential confined to
/// one instance is the one handed to a third-party model, so the peer's id and
/// name are replaced — every one of them, however short.
///
/// A name shorter than four characters used to be left alone, on the grounds
/// that it was as likely to be an ordinary word as an identifier. That is
/// exactly how a peer called `db1`, `rpc` or `n1` walked out through a tool
/// whose own description promises a confined credential will not see another
/// instance named. A short name that also happens to be a common word now
/// mangles a sentence; that costs an operator a little readability, while the
/// leak costs the confinement its meaning.
fn confine_message(message: &str, others: &[NodeConfig]) -> String {
    let mut text =
        crate::redaction::hide_model_locations(&crate::redaction::redact_sensitive_text(message));
    for other in others {
        text = text.replace(other.id.as_str(), "another node");
        text = text.replace(other.name.as_str(), "another node");
    }
    text
}

/// Node-scoped tools may report the subject's public chain evidence without
/// disclosing another workspace member's name, ID, or process metadata.
fn inspection_view(mut report: Value, confined: bool) -> Value {
    if confined
        && report
            .as_object_mut()
            .and_then(|r| r.remove("source"))
            .is_some()
    {
        report["independent_source"] = json!(true);
    }
    report
}
