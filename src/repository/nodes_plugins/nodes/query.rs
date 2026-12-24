use super::*;
use crate::types::NodeChoice;

const NODE_COLUMNS: &str = "SELECT id, name, node_type, network, binary_path, args,
          runtime_version, storage_engine, rpc_port, p2p_port, ws_port, status, pid
   FROM nodes";
const NODE_ORDER: &str = "ORDER BY name COLLATE NOCASE ASC";

fn checked_id(id: &str) -> Result<()> {
    crate::types::validate_node_id(id)
        .with_context(|| format!("workspace contains unsafe node id {id:?}"))
}

fn row_status(row: &rusqlite::Row<'_>, column: usize) -> rusqlite::Result<NodeStatus> {
    NodeStatus::from_str(&row.get::<_, String>(column)?)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))
}

fn row_chain(row: &rusqlite::Row<'_>) -> rusqlite::Result<(NodeType, Network)> {
    Ok((
        NodeType::from_str(&row.get::<_, String>(2)?)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?,
        Network::from_str(&row.get::<_, String>(3)?)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?,
    ))
}

fn node_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<NodeConfig> {
    let (node_type, network) = row_chain(row)?;
    let storage_engine_raw: String = row.get(7)?;
    let args_raw: String = row.get(5)?;

    Ok(NodeConfig {
        id: row.get(0)?,
        name: row.get(1)?,
        node_type,
        network,
        binary_path: PathBuf::from(row.get::<_, String>(4)?),
        args: decode_args(&args_raw),
        runtime_version: normalize_runtime_version(&row.get::<_, String>(6)?),
        storage_engine: StorageEngine::from_str(&storage_engine_raw)
            .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?,
        rpc_port: row.get::<_, u16>(8)?,
        p2p_port: row.get::<_, u16>(9)?,
        ws_port: row.get::<_, Option<u16>>(10)?,
        status: row_status(row, 11)?,
        pid: row.get::<_, Option<u32>>(12)?,
    })
}

pub(super) fn exact_node(connection: &Connection, id: &str) -> Result<Option<NodeConfig>> {
    connection
        .prepare_cached(&format!("{NODE_COLUMNS} WHERE id = ?1"))?
        .query_row([id], node_from_row)
        .optional()
        .context("failed to load node")
}

/// Cache only within this read-only handle. SQLite changes data_version
/// after another connection commits. Each fresh read opens a short snapshot.
/// The flag distinguishes a fresh check from an unchanged revision.
pub(super) fn revision_reader<'a, T: Copy + 'a>(
    db: Connection,
    watch_process: bool,
    read: impl Fn(&rusqlite::Transaction<'_>, &std::collections::BTreeSet<String>) -> Result<T> + 'a,
) -> impl Fn() -> Result<(T, bool)> + 'a {
    let verify = refreshable_reader(db, watch_process, None, read);
    move || verify(false)
}

pub(super) fn refreshable_reader<'a, T: Copy + 'a>(
    db: Connection,
    watch_process: bool,
    since: Option<i64>,
    read: impl Fn(&rusqlite::Transaction<'_>, &std::collections::BTreeSet<String>) -> Result<T> + 'a,
) -> impl Fn(bool) -> Result<(T, bool)> + 'a {
    let cache = std::cell::Cell::new(None);
    move |refresh| {
        let revision = db
            .prepare_cached("PRAGMA data_version")?
            .query_row([], |row| row.get::<_, i64>(0))?;
        if let Some((last, _, value)) = cache.get() {
            if !refresh && last == revision {
                return Ok((value, false));
            }
        }
        use crate::repository::events_health::observation::{event_mark, process_changes};
        let tx = db.unchecked_transaction()?;
        let (mark, changed) = match cache.get() {
            Some((_, Some(mark), _)) => (Some(mark), process_changes(&tx, mark)?),
            _ if watch_process => {
                let mark = event_mark(&tx)?;
                let changed = if let Some(start) = since {
                    anyhow::ensure!(start <= mark, "Process history changed");
                    process_changes(&tx, start)?
                } else {
                    Default::default()
                };
                (Some(mark), changed)
            }
            _ => (None, Default::default()),
        };
        let value = read(&tx, &changed)?;
        cache.set(Some((revision, mark, value)));
        Ok((value, true))
    }
}

impl crate::repository::AgentReadCheck {
    pub(crate) fn enabled(mut self) -> Result<bool, crate::repository::AgentReadFailure> {
        use crate::repository::AgentReadFailure::{Configuration, Enrolment};
        let enrolled = |db: &Connection| {
            Repository::load_hermes_agent_on(db, &self.id)
                .map(|row| row.is_some_and(|agent| agent.enabled))
                .map_err(|_| Enrolment)
        };
        let Some(expected) = self.configuration else {
            return enrolled(&self.db);
        };
        let tx = self.db.transaction().map_err(|_| Enrolment)?;
        if !enrolled(&tx)? {
            return Ok(false);
        }
        if exact_node(&tx, &self.id)
            .map_err(|_| Configuration)?
            .as_ref()
            != Some(expected.as_ref())
        {
            return Err(Configuration);
        }
        Ok(true)
    }

    /// Use the already-authorized connection. A replacement with the same id
    /// must not inherit settings or a reply prepared for the original node.
    pub(crate) fn node_settings(
        &mut self,
        expected: &NodeConfig,
    ) -> Result<crate::repository::AgentNodeSettings, (&'static str, anyhow::Error)> {
        use crate::repository::identity;
        let id = &self.id;
        let tx = self
            .db
            .transaction()
            .map_err(|err| ("the node configuration", anyhow::Error::from(err)))?;
        let target = exact_node(&tx, id).map_err(|err| ("the node configuration", err))?;
        if target.as_ref() != Some(expected) {
            return Err((
                "the node configuration",
                anyhow::anyhow!("Node configuration changed"),
            ));
        }
        self.configuration = target.map(Box::new);
        Ok(crate::repository::AgentNodeSettings {
            role: Repository::load_node_role_on(&tx, id).map_err(|err| ("the node duty", err))?,
            signer: Repository::load_node_signer_key_on(&tx, id)
                .map_err(|err| ("the signer binding", err))?,
            wallet_binding: Repository::load_node_wallet_on(&tx, id)
                .map_err(|err| ("the wallet binding", err))?,
            assoc: Repository::load_hermes_agent_on(&tx, id)
                .map_err(|err| ("the agent enrolment", err))?,
            labels: Repository::load_node_labels_on(&tx, id)
                .map_err(|err| ("the node grouping labels", err))?,
            peers: Repository::load_node_peers_on(&tx, id)
                .map_err(|err| ("the configured node peers", err))?,
            restart_hold: Repository::node_restart_hold_on(&tx, id)
                .map_err(|err| ("the restart hold", err))?,
            version_pin: Repository::runtime_pin_on(&tx, id)
                .map_err(|err| ("the runtime pin", err))?,
            inspection_source: identity::source(&tx, id)
                .map_err(|err| ("the inspection source", err))?,
            identity_witness: identity::witness(&tx, id)
                .map_err(|err| ("the identity witness", err))?,
            identity_watches: identity::watches(&tx, id)
                .map_err(|err| ("the identity watches", err))?,
        })
    }
}

impl Repository {
    pub fn list_nodes(&self) -> Result<Vec<NodeConfig>> {
        self.query_nodes(None)
    }

    pub(crate) fn agent_snapshot(
        &self,
        id: &str,
        recheck_grant: bool,
    ) -> Result<Option<crate::repository::AgentSnapshot>> {
        if crate::types::validate_node_id(id).is_err() {
            return Ok(None);
        }
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let Some(node) = exact_node(&tx, id)? else {
            return Ok(None);
        };
        let association = Self::load_hermes_agent_on(&tx, id);
        drop(tx);
        let recheck = recheck_grant.then(|| crate::repository::AgentReadCheck {
            db,
            id: id.to_owned(),
            configuration: None,
        });
        Ok(Some(crate::repository::AgentSnapshot {
            node,
            association,
            recheck,
        }))
    }

    /// A resource URL identifies exactly one primary key. An identical display
    /// name on another row must never redirect this read or make it ambiguous.
    pub(crate) fn node_by_id(&self, id: &str) -> Result<Option<NodeConfig>> {
        if crate::types::validate_node_id(id).is_err() {
            return Ok(None);
        }
        exact_node(&self.connection()?, id)
    }

    /// Only a managed private network has an additional local identity.
    /// No lab query is prepared for an ordinary public chain.
    pub(in crate::repository) fn private_members<'a>(
        nodes: &[&'a NodeConfig],
    ) -> [Option<&'a str>; 2] {
        [nodes.first(), nodes.get(1)].map(|member| {
            member
                .copied()
                .filter(|n| n.network == Network::Private)
                .map(|n| n.id.as_str())
        })
    }

    pub(in crate::repository) fn member_labs(
        db: &Connection,
        members: [Option<&str>; 2],
    ) -> Result<[Option<u32>; 2]> {
        let mut labs = [None; 2];
        for (lab, id) in labs.iter_mut().zip(members) {
            if let Some(id) = id {
                *lab = db
                    .prepare_cached("SELECT magic FROM lab_members WHERE node_id=?1")?
                    .query_row([id], |r| r.get(0))
                    .optional()?;
            }
        }
        Ok(labs)
    }

    /// Compare registered, changed and removed labs in the same short read
    /// transaction as the node check. A draft already has its initial pair.
    pub(in crate::repository) fn lab_guard<'a>(
        members: [Option<&'a str>; 2],
        initial: Option<crate::repository::ReceiptMark>,
    ) -> impl Fn(&Connection) -> Result<bool> + 'a {
        let prior = std::cell::Cell::new(initial.map(|mark| mark.labs));
        move |db| {
            let now = Self::member_labs(db, members)?;
            if let Some(original) = prior.get() {
                return Ok(original == now);
            }
            prior.set(Some(now));
            Ok(true)
        }
    }

    /// Bind an explicit account read to the observed processes, independent
    /// of the wall-clock second displayed by the operator console.
    pub(crate) fn receipt_mark(
        &self,
        nodes: &[&NodeConfig],
    ) -> Result<crate::repository::ReceiptMark> {
        let db = self.connection()?;
        let tx = db.unchecked_transaction()?;
        for node in nodes {
            anyhow::ensure!(
                exact_node(&tx, &node.id)?.as_ref() == Some(*node),
                "Receipt source changed"
            );
        }
        Self::receipt_mark_on(&tx, nodes)
    }

    pub(in crate::repository) fn receipt_mark_on(
        db: &Connection,
        nodes: &[&NodeConfig],
    ) -> Result<crate::repository::ReceiptMark> {
        Ok(crate::repository::ReceiptMark {
            event: crate::repository::events_health::observation::event_mark(db)?,
            labs: Self::member_labs(db, Self::private_members(nodes))?,
        })
    }

    /// Recheck just the nodes supplying an interactive chain read. Keep the
    /// configured lab magic and process boundary in the same short snapshot.
    pub(crate) fn chain_verifier<'a>(
        &self,
        nodes: &'a std::cell::RefCell<Vec<&'a NodeConfig>>,
        labs: &'a std::collections::HashMap<String, u32>,
    ) -> Result<impl Fn() -> Result<bool> + 'a> {
        let verify = refreshable_reader(self.connection()?, true, None, move |tx, changed| {
            let mut lab = tx.prepare_cached("SELECT magic FROM lab_members WHERE node_id=?1")?;
            for node in nodes.borrow().iter() {
                checked_id(&node.id)?;
                anyhow::ensure!(
                    !changed.contains(&node.id)
                        && exact_node(tx, &node.id)?.as_ref() == Some(*node)
                        && lab
                            .query_row([&node.id], |row| row.get::<_, u32>(0))
                            .optional()?
                            == labs.get(&node.id).copied(),
                    "Chain source changed during verification"
                );
            }
            Ok(())
        });
        // Only an actual disagreement can add witnesses. Check a new member
        // against the original process boundary even on an unchanged DB.
        let checked = std::cell::Cell::new(0);
        Ok(move || {
            let count = nodes.borrow().len();
            let ((), refreshed) = verify(count != checked.get())?;
            checked.set(count);
            Ok(refreshed)
        })
    }

    pub(crate) fn node_verifier<'a>(
        &self,
        target: &'a NodeConfig,
    ) -> Result<impl Fn() -> Result<bool> + 'a> {
        self.source_verifier(target, None, |_, _| Ok(()))
    }

    pub(crate) fn receipt_verifier<'a>(
        &self,
        target: &'a NodeConfig,
        since: crate::repository::ReceiptMark,
    ) -> Result<impl Fn() -> Result<bool> + 'a> {
        self.source_verifier(target, Some(since), |_, _| Ok(()))
    }

    pub(in crate::repository) fn source_verifier<'a>(
        &self,
        target: &'a NodeConfig,
        since: Option<crate::repository::ReceiptMark>,
        check: impl Fn(&Connection, &std::collections::BTreeSet<String>) -> Result<()> + 'a,
    ) -> Result<impl Fn() -> Result<bool> + 'a> {
        checked_id(&target.id)?;
        let labs = Self::lab_guard(Self::private_members(&[target]), since);
        let verify = refreshable_reader(
            self.connection()?,
            true,
            since.map(|m| m.event),
            move |tx, changed| {
                anyhow::ensure!(
                    !changed.contains(&target.id)
                        && exact_node(tx, &target.id)?.as_ref() == Some(target)
                        && labs(tx)?,
                    "Selected node changed"
                );
                check(tx, changed)
            },
        );
        Ok(move || verify(false).map(|((), refreshed)| refreshed))
    }

    /// Check the exact node, lab and grant together. This handle never writes,
    /// so data_version detects commits without holding a read lock across RPC.
    pub(crate) fn agent_verifier<'a>(
        &self,
        target: &'a NodeConfig,
    ) -> Result<impl Fn() -> Result<crate::repository::AgentCheck> + 'a> {
        use crate::repository::AgentCheck;
        checked_id(&target.id)?;
        let live = target.status.is_running() && target.rpc_port != 0;
        let members = Self::private_members(&[target]);
        let original = std::cell::OnceCell::new();
        let verify = revision_reader(self.connection()?, live, move |tx, changed| {
            if changed.contains(&target.id) || exact_node(tx, &target.id)?.as_ref() != Some(target)
            {
                return Ok(AgentCheck::Changed);
            }
            let lab_magic = Self::member_labs(tx, members)?[0];
            if *original.get_or_init(|| lab_magic) != lab_magic {
                return Ok(AgentCheck::Changed);
            }
            Ok(
                if Self::load_hermes_agent_on(tx, &target.id)?.is_some_and(|a| a.enabled) {
                    AgentCheck::Granted { lab_magic }
                } else {
                    AgentCheck::Disabled
                },
            )
        });
        Ok(move || verify().map(|(grant, _)| grant))
    }

    pub(crate) fn node_choices(
        &self,
        receipts: Option<(i64, bool)>,
    ) -> Result<(Vec<NodeChoice>, bool, Option<i64>)> {
        use crate::repository::events_health::observation::{event_mark, process_ids_since};
        let db = self.connection()?;
        let receipt_since = receipts.map(|(event, _)| event);
        let lab = if receipts.is_some_and(|(_, private)| private) {
            "CASE WHEN network='private' THEN (SELECT magic FROM lab_members WHERE node_id=nodes.id) END"
        } else {
            "NULL"
        };
        let snapshot = receipt_since
            .map(|_| db.unchecked_transaction())
            .transpose()?;
        let connection = snapshot.as_deref().unwrap_or(&db);
        let mark = receipt_since.map(|_| event_mark(connection)).transpose()?;
        let changes = match (receipt_since, mark) {
            (Some(start), Some(end)) if start < end => process_ids_since(connection, start)?,
            _ => Default::default(),
        };
        let mut query = connection.prepare(&format!(
            "SELECT id, name, node_type, network, runtime_version, rpc_port, status, pid,
                typeof(args)='text' AND typeof(binary_path)='text', storage_engine, p2p_port, ws_port, {lab}
             FROM nodes {NODE_ORDER}"
        ))?;
        let decode = |row: &rusqlite::Row<'_>| -> Result<NodeChoice> {
            let id: String = row.get(0)?;
            checked_id(&id)?;
            anyhow::ensure!(row.get::<_, bool>(8)?, "Invalid launch fields");
            // Match the configuration decoder without fetching launch strings.
            StorageEngine::from_str(row.get_ref(9)?.as_str()?)?;
            row.get::<_, u16>(10)?;
            row.get::<_, Option<u16>>(11)?;
            let (node_type, network) = row_chain(row)?;
            Ok(NodeChoice {
                last_process_event: changes.get(&id).copied(),
                lab_magic: row.get(12)?,
                id,
                name: row.get(1)?,
                node_type,
                network,
                runtime_version: normalize_runtime_version(&row.get::<_, String>(4)?),
                rpc_port: row.get(5)?,
                status: row_status(row, 6)?,
                pid: row.get(7)?,
            })
        };
        let mut choices = Vec::new();
        let mut incomplete = false;
        let mut rows = query.query([])?;
        // Skip only malformed records. A failure to advance the query must
        // not turn a partial result into an apparently complete inventory.
        while let Some(row) = rows.next()? {
            match decode(row) {
                Ok(node) => choices.push(node),
                Err(_) => incomplete = true,
            }
        }
        Ok((choices, incomplete, mark))
    }

    /// The five-second process poll does not need launch arguments, paths
    /// or network bindings. Keep the inventory's validation and ordering.
    pub(crate) fn node_processes(&self) -> Result<Vec<(String, NodeStatus)>> {
        let connection = self.connection()?;
        let mut statement =
            connection.prepare(&format!("SELECT id, status FROM nodes {NODE_ORDER}"))?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row_status(row, 1)?))
        })?;
        rows.map(|row| {
            let (id, status) = row?;
            checked_id(&id)?;
            Ok((id, status))
        })
        .collect()
    }

    /// A name can also be a different node's ID. Never guess which one to
    /// operate on, especially for stop, restart or configuration writes.
    pub fn node_by_name_or_id(&self, selector: &str) -> Result<NodeConfig> {
        let mut matches = self.query_nodes(Some(selector))?.into_iter();
        let node = matches
            .next()
            .with_context(|| format!("no node named {selector:?} in the workspace"))?;
        if matches.next().is_some() {
            anyhow::bail!("ambiguous node name or ID {selector:?}; use a unique name or ID");
        }
        Ok(node)
    }

    fn query_nodes(&self, selector: Option<&str>) -> Result<Vec<NodeConfig>> {
        let connection = self.connection()?;
        Self::query_nodes_on(&connection, selector)
    }

    pub(in crate::repository) fn query_nodes_on(
        connection: &Connection,
        selector: Option<&str>,
    ) -> Result<Vec<NodeConfig>> {
        let query = match selector {
            Some(_) => format!("{NODE_COLUMNS} WHERE id = ?1 OR name COLLATE BINARY = ?1 LIMIT 2"),
            None => format!("{NODE_COLUMNS} {NODE_ORDER}"),
        };
        let mut statement = connection.prepare(&query)?;

        let rows = statement.query_map(rusqlite::params_from_iter(selector), node_from_row)?;

        let nodes = rows
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to load nodes")?;
        for node in &nodes {
            checked_id(&node.id)?;
        }
        Ok(nodes)
    }
}
