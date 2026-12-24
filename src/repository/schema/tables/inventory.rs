use anyhow::Result;
use rusqlite::Connection;

pub(super) fn create_inventory_tables(connection: &Connection) -> Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS nodes (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            node_type TEXT NOT NULL,
            network TEXT NOT NULL,
            binary_path TEXT NOT NULL,
            args TEXT NOT NULL DEFAULT '',
            runtime_version TEXT NOT NULL DEFAULT 'latest',
            storage_engine TEXT NOT NULL DEFAULT 'leveldb',
            rpc_port INTEGER NOT NULL DEFAULT 10332,
            p2p_port INTEGER NOT NULL DEFAULT 10333,
            ws_port INTEGER,
            status TEXT NOT NULL,
            pid INTEGER
        );
        CREATE TABLE IF NOT EXISTS node_upgrade_reviews(
            node_id TEXT PRIMARY KEY REFERENCES nodes(id) ON DELETE CASCADE,
            scope TEXT NOT NULL,
            pending INTEGER NOT NULL CHECK(pending IN (0,1)),
            report TEXT NOT NULL
        );
        CREATE UNIQUE INDEX IF NOT EXISTS active_upgrade_by_network ON node_upgrade_reviews(scope) WHERE pending=1;
        CREATE TABLE IF NOT EXISTS node_runtime_pins(
            node_id TEXT PRIMARY KEY REFERENCES nodes(id) ON DELETE CASCADE,
            reason TEXT NOT NULL,
            at_unix INTEGER NOT NULL,
            revision TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS node_runtime_changes(
            sequence INTEGER PRIMARY KEY AUTOINCREMENT,
            node_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            current INTEGER NOT NULL CHECK(current IN (0,1)),
            record TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS runtime_changes_by_node ON node_runtime_changes(node_id,sequence DESC);
        CREATE TRIGGER IF NOT EXISTS detach_runtime_change
            AFTER UPDATE OF network,node_type,binary_path,runtime_version,storage_engine ON nodes
            WHEN OLD.network<>NEW.network OR OLD.node_type<>NEW.node_type
               OR OLD.binary_path<>NEW.binary_path OR OLD.runtime_version<>NEW.runtime_version
               OR OLD.storage_engine<>NEW.storage_engine
            BEGIN UPDATE node_runtime_changes SET current=0 WHERE node_id=OLD.id AND current=1; END;
        CREATE TABLE IF NOT EXISTS n3_cache_reviews (
            node_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            magic INTEGER NOT NULL,
            revision INTEGER NOT NULL,
            report TEXT NOT NULL,
            PRIMARY KEY(node_id,magic)
        );
        CREATE TABLE IF NOT EXISTS n3_replica_receipts (
            node_id TEXT PRIMARY KEY REFERENCES nodes(id) ON DELETE CASCADE,
            receipt TEXT NOT NULL
        );
        CREATE TRIGGER IF NOT EXISTS clear_replica_after_network_change
            AFTER UPDATE OF network,node_type ON nodes
            WHEN OLD.network <> NEW.network OR OLD.node_type <> NEW.node_type
            BEGIN DELETE FROM n3_replica_receipts WHERE node_id=OLD.id; END;
        CREATE TABLE IF NOT EXISTS n3_cache_witnesses (
            magic INTEGER PRIMARY KEY,
            node_id TEXT NOT NULL UNIQUE REFERENCES nodes(id) ON DELETE RESTRICT,
            genesis TEXT NOT NULL, generation TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS n3_cache_conflicts (
            magic INTEGER NOT NULL, height INTEGER NOT NULL CHECK(height>0), genesis TEXT NOT NULL,
            local_hash TEXT NOT NULL, local_root TEXT, live_hash TEXT NOT NULL, live_root TEXT NOT NULL,
            baseline INTEGER NOT NULL CHECK(baseline BETWEEN 0 AND 2),
            PRIMARY KEY(magic,height)
        ) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS n3_cache_backfills (
            magic INTEGER PRIMARY KEY REFERENCES n3_cache_witnesses(magic) ON DELETE RESTRICT,
            source_id TEXT NOT NULL UNIQUE REFERENCES nodes(id) ON DELETE RESTRICT,
            generation TEXT NOT NULL, target INTEGER NOT NULL CHECK(target>0),
            target_hash TEXT NOT NULL, job_id TEXT NOT NULL, failure TEXT
        );
        CREATE TRIGGER IF NOT EXISTS protect_cache_backfill
            BEFORE UPDATE OF network,node_type,rpc_port ON nodes
            WHEN (OLD.network<>NEW.network OR OLD.node_type<>NEW.node_type OR NEW.rpc_port=0)
              AND EXISTS(SELECT 1 FROM n3_cache_backfills WHERE source_id=OLD.id)
            BEGIN SELECT RAISE(ABORT,'请先停止区块库补验。'); END;
        CREATE TRIGGER IF NOT EXISTS protect_cache_witness
            BEFORE UPDATE OF network,node_type,rpc_port ON nodes
            WHEN (OLD.network<>NEW.network OR OLD.node_type<>NEW.node_type OR NEW.rpc_port=0)
              AND EXISTS(SELECT 1 FROM n3_cache_witnesses WHERE node_id=OLD.id)
            BEGIN SELECT RAISE(ABORT,'请先切换或解除区块库见证。'); END;
        CREATE TRIGGER IF NOT EXISTS protect_cache_witness_deletion
            BEFORE DELETE ON nodes WHEN EXISTS(SELECT 1 FROM n3_cache_witnesses WHERE node_id=OLD.id)
            BEGIN SELECT RAISE(ABORT,'请先切换或解除区块库见证。'); END;
        CREATE TABLE IF NOT EXISTS n3_cache_sources (
            magic INTEGER PRIMARY KEY,
            node_id TEXT NOT NULL UNIQUE REFERENCES nodes(id) ON DELETE CASCADE,
            max_mib INTEGER NOT NULL CHECK(max_mib BETWEEN 1 AND 65536)
        );
        CREATE TRIGGER IF NOT EXISTS clear_cache_source_after_network_change
            AFTER UPDATE OF network,node_type ON nodes
            WHEN OLD.network <> NEW.network OR OLD.node_type <> NEW.node_type
            BEGIN DELETE FROM n3_cache_sources WHERE node_id=OLD.id; END;
        CREATE TABLE IF NOT EXISTS node_runtime_quarantine (
            node_id TEXT PRIMARY KEY,
            imported_binary_path TEXT NOT NULL,
            imported_args TEXT NOT NULL DEFAULT '',
            FOREIGN KEY (node_id) REFERENCES nodes(id) ON DELETE CASCADE
        );
        -- One node's exemption from automatic restart.
        --
        -- There is exactly one workspace watchdog policy, read for every node,
        -- so the only way to stop the watchdog relaunching the node you are
        -- trying to edit was to disable automatic restart for the whole fleet —
        -- and then remember to turn it back on. An absent row means the node
        -- follows the workspace policy, which is what every node does until an
        -- operator says otherwise about one of them.
        CREATE TABLE IF NOT EXISTS node_restart_holds (
            node_id TEXT PRIMARY KEY,
            held_at_unix INTEGER NOT NULL,
            reason TEXT NOT NULL DEFAULT '',
            FOREIGN KEY (node_id) REFERENCES nodes(id) ON DELETE CASCADE
        );
        CREATE TABLE IF NOT EXISTS node_labels (
            node_id TEXT PRIMARY KEY REFERENCES nodes(id) ON DELETE CASCADE,
            environment TEXT NOT NULL DEFAULT '',
            owner TEXT NOT NULL DEFAULT '',
            tags TEXT NOT NULL DEFAULT ''
        );
        CREATE TABLE IF NOT EXISTS node_peers (
            node_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            kind TEXT NOT NULL CHECK(kind IN ('bootnode','static','trusted','seed','oracle')),
            address TEXT NOT NULL,
            note TEXT NOT NULL DEFAULT '',
            PRIMARY KEY (node_id, kind, address)
        );
        CREATE TABLE IF NOT EXISTS node_roles (
            node_id TEXT PRIMARY KEY,
            role TEXT NOT NULL,
            FOREIGN KEY (node_id) REFERENCES nodes(id) ON DELETE CASCADE
        );
        CREATE TABLE IF NOT EXISTS node_wallets (
            node_id TEXT PRIMARY KEY,
            wallet_profile_id TEXT NOT NULL,
            FOREIGN KEY (node_id) REFERENCES nodes(id) ON DELETE CASCADE
        );
        CREATE TABLE IF NOT EXISTS node_signer_bindings (
            node_id TEXT PRIMARY KEY,
            backend_id TEXT NOT NULL,
            key_id TEXT NOT NULL,
            FOREIGN KEY (node_id) REFERENCES nodes(id) ON DELETE CASCADE
        );
        CREATE TABLE IF NOT EXISTS identity_watches (
            node_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            duty TEXT NOT NULL, fingerprint TEXT NOT NULL,
            PRIMARY KEY(node_id,duty,fingerprint)
        );
        CREATE TABLE IF NOT EXISTS identity_reports (
            node_id TEXT PRIMARY KEY REFERENCES nodes(id) ON DELETE CASCADE,
            revision INTEGER NOT NULL, report TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS identity_failures (
            node_id TEXT PRIMARY KEY REFERENCES nodes(id) ON DELETE CASCADE,
            failure TEXT NOT NULL
        );
        CREATE TRIGGER IF NOT EXISTS clear_identity_failure_on_network_change
            AFTER UPDATE OF network,node_type ON nodes
            WHEN OLD.network <> NEW.network OR OLD.node_type <> NEW.node_type
            BEGIN
                DELETE FROM identity_failures WHERE node_id=OLD.id;
            END;
        CREATE TABLE IF NOT EXISTS consensus_samples (
            node_id TEXT PRIMARY KEY REFERENCES nodes(id) ON DELETE CASCADE,
            revision INTEGER NOT NULL, report TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS inspection_sources (
            node_id TEXT PRIMARY KEY REFERENCES nodes(id) ON DELETE CASCADE,
            source_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE RESTRICT,
            magic INTEGER NOT NULL, genesis TEXT NOT NULL, generation TEXT NOT NULL,
            CHECK(node_id<>source_id)
        );
        CREATE TABLE IF NOT EXISTS identity_witnesses (
            node_id TEXT PRIMARY KEY REFERENCES nodes(id) ON DELETE CASCADE,
            source_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE RESTRICT,
            magic INTEGER NOT NULL, genesis TEXT NOT NULL, generation TEXT NOT NULL,
            CHECK(node_id<>source_id)
        );
        CREATE INDEX IF NOT EXISTS identity_witness_node ON identity_witnesses(source_id);
        CREATE TRIGGER IF NOT EXISTS protect_identity_witness
            BEFORE UPDATE OF network,node_type,rpc_port ON nodes
            WHEN ((OLD.network<>NEW.network OR OLD.node_type<>NEW.node_type)
                AND EXISTS(SELECT 1 FROM identity_witnesses WHERE node_id=OLD.id OR source_id=OLD.id))
            OR (NEW.rpc_port=0 AND EXISTS(SELECT 1 FROM identity_witnesses WHERE source_id=OLD.id))
            BEGIN
                SELECT RAISE(ABORT,'请先解除关联节点的身份见证。');
            END;
        CREATE TRIGGER IF NOT EXISTS protect_identity_witness_deletion
            BEFORE DELETE ON nodes WHEN EXISTS(SELECT 1 FROM identity_witnesses WHERE source_id=OLD.id)
            BEGIN
                SELECT RAISE(ABORT,'该节点正在提供身份见证，请先解除身份见证。');
            END;
        CREATE INDEX IF NOT EXISTS inspection_source_node ON inspection_sources(source_id);
        CREATE TRIGGER IF NOT EXISTS protect_inspection_source
            BEFORE UPDATE OF network,node_type,rpc_port ON nodes
            WHEN ((OLD.network<>NEW.network OR OLD.node_type<>NEW.node_type)
                AND EXISTS(SELECT 1 FROM inspection_sources WHERE node_id=OLD.id OR source_id=OLD.id))
            OR (NEW.rpc_port=0 AND EXISTS(SELECT 1 FROM inspection_sources WHERE source_id=OLD.id))
            BEGIN
                SELECT RAISE(ABORT,'请先解除关联节点的巡检来源。');
            END;
        CREATE TRIGGER IF NOT EXISTS protect_inspection_deletion
            BEFORE DELETE ON nodes WHEN EXISTS(SELECT 1 FROM inspection_sources WHERE source_id=OLD.id)
            BEGIN
                SELECT RAISE(ABORT,'该节点正在提供巡检数据，请先解除巡检来源。');
            END;
        CREATE TRIGGER IF NOT EXISTS clear_consensus_on_network_change
            AFTER UPDATE OF network,node_type ON nodes
            WHEN OLD.network <> NEW.network OR OLD.node_type <> NEW.node_type
            BEGIN
                DELETE FROM consensus_samples WHERE node_id=OLD.id;
            END;
        CREATE TRIGGER IF NOT EXISTS clear_identity_on_network_change
            AFTER UPDATE OF network,node_type ON nodes
            WHEN OLD.network <> NEW.network OR OLD.node_type <> NEW.node_type
            BEGIN
                DELETE FROM identity_watches WHERE node_id=OLD.id;
                DELETE FROM identity_reports WHERE node_id=OLD.id;
            END;
        CREATE TABLE IF NOT EXISTS node_hermes_agents (
            node_id TEXT PRIMARY KEY,
            enabled INTEGER NOT NULL DEFAULT 1,
            autonomous_healing INTEGER NOT NULL DEFAULT 1,
            last_heartbeat INTEGER,
            agent_version TEXT NOT NULL DEFAULT '',
            FOREIGN KEY (node_id) REFERENCES nodes(id) ON DELETE CASCADE
        );
        CREATE TABLE IF NOT EXISTS hermes_skills (
            id TEXT PRIMARY KEY,
            node_id TEXT NOT NULL,
            name TEXT NOT NULL,
            description TEXT NOT NULL,
            steps TEXT NOT NULL,
            origin TEXT NOT NULL CHECK(origin IN ('operator','agent')),
            state TEXT NOT NULL CHECK(state IN ('proposed','enabled','disabled','rejected')),
            rationale TEXT NOT NULL DEFAULT '',
            created_at_unix INTEGER NOT NULL,
            updated_at_unix INTEGER NOT NULL,
            use_count INTEGER NOT NULL DEFAULT 0,
            helped_count INTEGER NOT NULL DEFAULT 0,
            last_used_at_unix INTEGER,
            FOREIGN KEY (node_id) REFERENCES nodes(id) ON DELETE CASCADE
        );
        CREATE TABLE IF NOT EXISTS plugin_states (
            node_id TEXT NOT NULL,
            plugin_id TEXT NOT NULL,
            enabled INTEGER NOT NULL,
            PRIMARY KEY (node_id, plugin_id),
            FOREIGN KEY (node_id) REFERENCES nodes(id) ON DELETE CASCADE
        );
        CREATE TABLE IF NOT EXISTS plugin_installations (
            node_id TEXT NOT NULL,
            plugin_id TEXT NOT NULL,
            installed_path TEXT NOT NULL,
            manifest_path TEXT NOT NULL,
            source_path TEXT NOT NULL,
            sha256 TEXT NOT NULL,
            package_bytes INTEGER NOT NULL,
            installed_files INTEGER NOT NULL,
            expanded_bytes INTEGER NOT NULL,
            installed_at_unix INTEGER NOT NULL,
            PRIMARY KEY (node_id, plugin_id),
            FOREIGN KEY (node_id) REFERENCES nodes(id) ON DELETE CASCADE
        );
        CREATE TABLE IF NOT EXISTS neofs_monitors (
            name TEXT PRIMARY KEY COLLATE NOCASE,
            service TEXT NOT NULL CHECK(service IN ('storage','ir')),
            port INTEGER NOT NULL UNIQUE CHECK(port BETWEEN 1 AND 65535)
        );
        CREATE TABLE IF NOT EXISTS chain_audits (
            first_node TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            second_node TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            network_id TEXT NOT NULL,
            genesis TEXT NOT NULL,
            last_height TEXT NOT NULL,
            disputed_span TEXT,
            evidence TEXT,
            sampled_at INTEGER NOT NULL,
            coverage TEXT,
            revision INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY(first_node, second_node, network_id, genesis),
            CHECK(first_node < second_node)
        );
        CREATE TABLE IF NOT EXISTS read_routes (
            name TEXT PRIMARY KEY,
            node_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            checkpoint TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS route_incidents (
            route TEXT NOT NULL REFERENCES read_routes(name) ON DELETE CASCADE,
            request_id BLOB NOT NULL,
            target TEXT NOT NULL,
            witness TEXT NOT NULL,
            method TEXT NOT NULL,
            height INTEGER NOT NULL,
            field TEXT NOT NULL,
            observed INTEGER NOT NULL,
            PRIMARY KEY(route, request_id)
        );
        CREATE TABLE IF NOT EXISTS lab_members (
            node_id TEXT PRIMARY KEY REFERENCES nodes(id) ON DELETE CASCADE,
            magic INTEGER NOT NULL,
            position INTEGER NOT NULL,
            profile TEXT NOT NULL,
            wallet_digest TEXT,
            UNIQUE (magic, position)
        );
        CREATE TRIGGER IF NOT EXISTS protect_lab_network BEFORE UPDATE ON nodes
        WHEN EXISTS(SELECT 1 FROM lab_members WHERE node_id=OLD.id)
            AND (NEW.network<>OLD.network OR NEW.node_type<>OLD.node_type OR NEW.args<>OLD.args
            OR NEW.p2p_port<>OLD.p2p_port OR NEW.storage_engine<>OLD.storage_engine)
        BEGIN SELECT RAISE(ABORT, 'Private lab members require their original network, peers and managed configuration'); END;
        CREATE TRIGGER IF NOT EXISTS protect_lab_signer BEFORE INSERT ON node_signer_bindings
        WHEN EXISTS(SELECT 1 FROM lab_members WHERE node_id=NEW.node_id)
        BEGIN SELECT RAISE(ABORT, 'Private labs cannot use external signer bindings'); END;
        CREATE TRIGGER IF NOT EXISTS protect_lab_wallet BEFORE INSERT ON node_wallets
        WHEN EXISTS(SELECT 1 FROM lab_members WHERE node_id=NEW.node_id)
        BEGIN SELECT RAISE(ABORT, 'Private labs cannot use external wallet profiles'); END;
        CREATE TABLE IF NOT EXISTS workspace_settings (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );",
    )?;
    Ok(())
}
