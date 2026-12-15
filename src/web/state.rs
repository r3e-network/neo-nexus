//! Server state shared by every web handler: the workspace repository, the
//! data directory (workspace children such as managed configs and logs live
//! beside the database), the authentication store, the one process supervisor
//! the whole server shares, and the explicitly routed signer registry.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard},
};

use anyhow::{anyhow, bail, Context, Result};
use tokio::sync::{Mutex as AsyncMutex, OwnedSemaphorePermit, Semaphore};

use crate::{
    metrics::MetricsStore,
    repository::Repository,
    signer_client::{
        CallerToken, SignerClient, SignerConfig, CALLER_ID_ENV, TOKEN_FILE_ENV, URL_ENV,
        WORKLOAD_KEY_FILE_ENV,
    },
    signing::{
        ConfiguredSignerBackend, LocalWalletSigner, ServiceSignerBackend, SignerBackendDocument,
        SignerBackendKind, SignerBackendProfile, SignerCapabilities, SignerRegistry,
        SignerRegistrySource, PROFILES_FILE_ENV,
    },
    supervisor::ProcessSupervisor,
};

#[cfg(test)]
use crate::signing::{LocalSignerConfig, LocalWalletConfig};

use super::auth::{AuthStore, WebSecurity};
use super::jobs::Jobs;
use crate::core::workspace_commands::WorkspaceCommands;
use crate::core::workspace_queries::WorkspaceQueries;

const SIGNER_RELAY_CONCURRENCY: usize = 32;

/// One public readiness answer, held briefly.
///
/// The probe is anonymous and its evaluation renders the expected
/// configuration of every node in the fleet, so answering each request from
/// scratch makes the cheapest thing an orchestrator does the most expensive
/// thing this process does. The sample is per server state, never global: two
/// workspaces in one process must not answer for each other.
#[derive(Clone)]
pub struct ReadinessSample {
    answered_at: std::time::Instant,
    pub(crate) status: axum::http::StatusCode,
    pub(crate) payload: serde_json::Value,
}

#[derive(Clone)]
pub struct WebState {
    repository: Repository,
    pub workspace: WorkspaceQueries,
    pub commands: WorkspaceCommands,
    pub data_dir: PathBuf,
    pub auth: AuthStore,
    web_security: WebSecurity,
    processes: Arc<Mutex<ProcessSupervisor>>,
    /// One host-metrics collector for the life of the server, shared with the
    /// supervision engine. A per-request collector samples twice inside
    /// `sysinfo`'s minimum CPU interval and therefore reports the constructor's
    /// first reading forever — which is why every CPU figure in this product
    /// used to be inert.
    metrics: Arc<MetricsStore>,
    /// Long work that outlives the request which started it.
    pub jobs: Jobs,
    pub(crate) conversations: super::pages::assistant::Conversations,
    /// Concurrent named signing backends with explicit console, relay, and
    /// internal-signing routes. There is never an automatic fallback.
    custody: Custody,
    /// Public caller traffic may wait on custody, but it may never grow an
    /// unbounded blocking-work queue in this process.
    signer_relay: Arc<Semaphore>,
    /// The last answer `/ready` gave, for the length of one polling interval.
    readiness: Arc<Mutex<Option<ReadinessSample>>>,
    /// One lock per node, so a node's budgeted agent actions cannot race each
    /// other. Created on first use and kept; a workspace holds a bounded number
    /// of nodes.
    agent_action_locks: Arc<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>>,
    /// One private-lab operation at a time, per workspace.
    ///
    /// A lab start or stop rewrites every member's configuration and process
    /// state, so two of them must not interleave. The lock belongs to this
    /// server state and not to the process, for the same reason the readiness
    /// sample does: two workspaces in one process must not answer for each
    /// other, and a process-wide permit refused a lab operation in one
    /// workspace because an unrelated one was busy.
    pub(crate) lab_operation: Arc<Semaphore>,
}

impl WebState {
    /// Build server state and resolve signer configuration once.
    ///
    /// A malformed, partial, or mixed-backend signer configuration is an error
    /// here, before a listener or background engine starts. Runtime requests may
    /// see a backend fail, but they never select a fallback implicitly.
    pub fn new(
        repository: Repository,
        data_dir: PathBuf,
        auth: AuthStore,
        web_security: WebSecurity,
    ) -> Result<Self> {
        Self::with_supervisor(
            repository,
            data_dir,
            auth,
            web_security,
            Arc::new(Mutex::new(ProcessSupervisor::default())),
        )
    }

    /// Wrap a supervisor the caller already holds. The server uses this so the
    /// browser and the supervision engine act on the same handles — two
    /// supervisors would mean a node the loop started could not be stopped from
    /// the page, and the other way round too.
    pub fn with_supervisor(
        repository: Repository,
        data_dir: PathBuf,
        auth: AuthStore,
        web_security: WebSecurity,
        processes: Arc<Mutex<ProcessSupervisor>>,
    ) -> Result<Self> {
        let workspace = WorkspaceQueries::new(repository.clone());
        let commands = WorkspaceCommands::new(repository.clone());
        let custody = Custody::from_env()?;
        repository.share_signer_registry_source(custody.registry_source());
        Ok(Self {
            repository,
            workspace,
            commands,
            data_dir,
            auth,
            web_security,
            processes,
            metrics: Arc::new(MetricsStore::default()),
            jobs: Jobs::default(),
            conversations: Default::default(),
            custody,
            signer_relay: Arc::new(Semaphore::new(SIGNER_RELAY_CONCURRENCY)),
            readiness: Arc::new(Mutex::new(None)),
            agent_action_locks: Arc::new(Mutex::new(HashMap::new())),
            lab_operation: Arc::new(Semaphore::new(1)),
        })
    }

    /// The last public readiness answer, when it is younger than `window`.
    pub fn cached_readiness(&self, window: std::time::Duration) -> Option<ReadinessSample> {
        let guard = self.readiness.lock().ok()?;
        let sample = guard.as_ref()?;
        if sample.answered_at.elapsed() < window {
            Some(sample.clone())
        } else {
            None
        }
    }

    /// Remember the answer the public probe just gave.
    pub fn store_readiness(&self, status: axum::http::StatusCode, payload: serde_json::Value) {
        if let Ok(mut guard) = self.readiness.lock() {
            *guard = Some(ReadinessSample {
                answered_at: std::time::Instant::now(),
                status,
                payload,
            });
        }
    }

    /// Serialise one node's budgeted agent actions.
    ///
    /// The breaker counts a node's journal and then lets the tool act. Two
    /// calls arriving together both read a count under the limit and both act,
    /// so a model firing parallel tool calls could spend more than the budget it
    /// was held to. Holding this from the check to the end of the action makes
    /// the two one step. Nodes do not wait on each other, and the read-only
    /// tools never take it.
    pub(crate) async fn agent_action_guard(
        &self,
        node_id: &str,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self
                .agent_action_locks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            locks
                .entry(node_id.to_string())
                .or_insert_with(|| Arc::new(AsyncMutex::new(())))
                .clone()
        };
        lock.lock_owned().await
    }

    /// Install a signing backend the caller already resolved.
    #[must_use]
    pub fn with_custody(mut self, custody: Custody) -> Self {
        self.repository
            .share_signer_registry_source(custody.registry_source());
        self.custody = custody;
        self
    }

    /// Override the public relay bound. This is primarily a deterministic test
    /// seam; production uses [`SIGNER_RELAY_CONCURRENCY`].
    #[doc(hidden)]
    #[must_use]
    pub fn with_signer_relay_limit(mut self, limit: usize) -> Self {
        self.signer_relay = Arc::new(Semaphore::new(limit.max(1)));
        self
    }

    pub fn web_security(&self) -> &WebSecurity {
        &self.web_security
    }

    pub fn session_cookie(&self, session_id: &str) -> String {
        self.auth
            .session_cookie(session_id, self.web_security.secure_cookies())
    }

    pub fn clear_session_cookie(&self) -> String {
        self.auth.clear_cookie(self.web_security.secure_cookies())
    }

    pub(crate) fn try_signer_relay_permit(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.signer_relay).try_acquire_owned().ok()
    }

    /// A subdirectory beside the database, mirroring the GUI and CLI
    /// conventions: managed configs under `nodes/`, supervised logs under
    /// `logs/`.
    pub fn workspace_child_dir(&self, child: &str) -> PathBuf {
        self.data_dir.join(child)
    }

    /// The shared host-metrics store, for handing to the supervision engine and
    /// for reading on a page render.
    pub fn metrics(&self) -> &Arc<MetricsStore> {
        &self.metrics
    }

    /// The shared supervisor handle, for handing to the supervision engine.
    ///
    /// One supervisor for the life of the server, shared as an `Arc` so every
    /// handler and the background loop reach the same handles. A per-request
    /// supervisor could not stop what another request started, and its `Drop`
    /// would terminate the node the request had just launched.
    pub fn shared_supervisor(&self) -> Arc<Mutex<ProcessSupervisor>> {
        Arc::clone(&self.processes)
    }

    /// The same workspace as the supervision engine sees it. Handlers go through
    /// this so a browser start and a watchdog restart run the identical
    /// pipeline against the identical supervisor, rather than each keeping its
    /// own copy of the steps.
    pub fn engine_state(&self) -> crate::supervision::EngineState {
        crate::supervision::EngineState {
            repository: self.repository.clone(),
            data_dir: self.data_dir.clone(),
            supervisor: self.shared_supervisor(),
            signer_registry: self.custody.registry(),
            metrics: Arc::clone(&self.metrics),
        }
    }

    /// The shared supervisor, locked for one short operation.
    ///
    /// A poisoned lock is recovered rather than propagated: the map it guards
    /// holds process handles, and refusing every future start because one
    /// handler panicked somewhere else would turn a single fault into an
    /// unmanageable fleet.
    pub fn supervisor(&self) -> MutexGuard<'_, ProcessSupervisor> {
        self.processes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Whether the workbench itself is supervising this node — i.e. whether a
    /// stop can reach the process rather than only the row.
    pub fn is_supervised(&self, node_id: &str) -> bool {
        self.supervisor().is_managing(node_id)
    }

    /// The selected service-backed signer client, ready to be asked.
    ///
    /// A borrowed client: a handler that crosses into
    /// [`tokio::task::spawn_blocking`] clones it, which is an `Arc` copy of a
    /// configuration and a connection agent rather than a second path anywhere.
    /// A local-wallet backend returns an explicit error because it is never
    /// exposed through the public relay or remote administration handlers.
    pub fn signer(&self) -> Result<SignerClient> {
        self.custody.relay_client()
    }

    /// Custody as the page sees it, including the deliberately unconfigured
    /// state.
    pub fn custody(&self) -> &Custody {
        &self.custody
    }
}

/// Concurrent, named signing backends used by the workbench.
///
/// A profile registry can contain all three backend families at once. The
/// console and public relay each name one backend explicitly, while internal
/// signing always uses a backend-qualified key reference. A failure never
/// changes any of those routes.
#[derive(Clone)]
pub struct Custody {
    registry: Arc<RwLock<SignerRegistry>>,
    profiles_file: Option<PathBuf>,
}

impl Custody {
    fn from_env() -> Result<Self> {
        let (registry, profiles_file) = SignerRegistry::from_process_environment_with_file()?;
        Ok(Self::shared(registry, profiles_file))
    }

    fn shared(registry: SignerRegistry, profiles_file: Option<PathBuf>) -> Self {
        Self {
            registry: Arc::new(RwLock::new(registry)),
            profiles_file,
        }
    }

    #[cfg(test)]
    fn resolve(
        selected: Option<SignerBackendKind>,
        local_wallet: Option<LocalWalletConfig>,
        local_signer: Option<LocalSignerConfig>,
        service: Option<SignerConfig>,
    ) -> Result<Self> {
        Ok(Self::shared(
            SignerRegistry::from_legacy_components(selected, local_wallet, local_signer, service)?,
            None,
        ))
    }

    pub fn from_registry(registry: SignerRegistry) -> Self {
        Self::shared(registry, None)
    }

    /// Custody loaded from a registry document, remembering that file so the
    /// console can reload or extend the same document.
    pub fn from_profiles_file(path: PathBuf) -> Result<Self> {
        let registry = SignerRegistry::from_file(&path)?;
        Ok(Self::shared(registry, Some(path)))
    }

    pub fn unconfigured() -> Self {
        Self::shared(SignerRegistry::empty(), None)
    }

    /// Custody pointed at a service the caller resolved — the seam a test uses to
    /// talk to a stub, and the only way to install a client without an
    /// environment.
    pub fn serving(client: SignerClient) -> Result<Self> {
        if client.config().is_loopback() || client.config().uses_cleartext() {
            return Self::single_compatible_neo_os_service(client);
        }
        Self::single_neo_os_service(client.config().clone())
    }

    pub fn local_wallet(signer: LocalWalletSigner) -> Result<Self> {
        Self::single_local_wallet(signer)
    }

    fn read(&self) -> RwLockReadGuard<'_, SignerRegistry> {
        self.registry
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn write(&self) -> RwLockWriteGuard<'_, SignerRegistry> {
        self.registry
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn kind(&self) -> Option<SignerBackendKind> {
        let registry = self.read();
        if let Ok(backend) = registry.console_backend() {
            return Some(backend.profile().kind);
        }
        let mut profiles = registry.profiles();
        let only = profiles.next()?;
        profiles.next().is_none().then_some(only.kind)
    }

    pub fn capabilities(&self) -> SignerCapabilities {
        self.read()
            .console_backend()
            .map(ConfiguredSignerBackend::capabilities)
            .unwrap_or_else(|_| SignerCapabilities::local_wallet(false, false, false))
    }

    /// Run a call against the console local wallet, if that is what the
    /// console backend is. A reference cannot leave the registry lock, so the
    /// caller names what it needs from the signer instead.
    pub fn with_local_wallet_signer<T>(
        &self,
        call: impl FnOnce(&LocalWalletSigner) -> T,
    ) -> Option<T> {
        let registry = self.read();
        let backend = registry.console_backend().ok()?;
        let signer = backend.local_wallet_signer()?;
        Some(call(signer))
    }

    pub fn profiles(&self) -> Vec<SignerBackendProfile> {
        self.read().profiles().cloned().collect()
    }

    /// The loaded registry, cloned out of the lock. The configuration is small
    /// and cloned per request or per engine snapshot, so a reload never
    /// strands a caller holding a guard.
    pub fn registry(&self) -> SignerRegistry {
        self.read().clone()
    }

    /// The registry document this custody was loaded from, when it has one.
    pub fn profiles_file(&self) -> Option<&Path> {
        self.profiles_file.as_deref()
    }

    /// A handle that reads this custody registry on demand, so a background
    /// engine sharing it sees a reload without a restart.
    pub fn registry_source(&self) -> SignerRegistrySource {
        SignerRegistrySource::shared(Arc::clone(&self.registry))
    }

    /// Read the registry document again and swap it in. A document that no
    /// longer parses or opens is refused and the loaded registry stays, so a
    /// typo in the file never leaves the workbench with no backends.
    pub fn reload(&self) -> Result<()> {
        let path = self.profiles_file().with_context(|| {
            format!(
                "this workbench was not started with {PROFILES_FILE_ENV}, so there is no registry document to reload"
            )
        })?;
        // File edits and the swap happen under the write lock so two
        // console changes cannot both read the old document and let the
        // second replace the first one's edit.
        let mut guard = self.write();
        let registry = SignerRegistry::from_file(path)?;
        *guard = registry;
        Ok(())
    }

    /// Append a backend profile to the registry document and swap the opened
    /// registry in without a restart.
    pub fn register_backend(&self, backend: SignerBackendDocument) -> Result<SignerBackendProfile> {
        let path = self
            .profiles_file()
            .with_context(|| {
                format!(
                    "this workbench was not started with {PROFILES_FILE_ENV}; set it to a signer registry document and restart before adding a backend"
                )
            })?
            .to_path_buf();
        let id = backend.id.trim().to_string();
        let mut guard = self.write();
        let registry = crate::signing::add_signer_backend(&path, backend)?;
        let profile = registry
            .profiles()
            .find(|profile| profile.id == id)
            .cloned()
            .with_context(|| format!("signer backend {id} is missing from {}", path.display()))?;
        *guard = registry;
        Ok(profile)
    }

    /// Remove a backend profile from the registry document and swap the
    /// opened registry in without a restart. Routes, node bindings and the
    /// last-backend rule are enforced by the caller and by the document edit.
    pub fn remove_backend(&self, id: &str) -> Result<SignerBackendProfile> {
        let path = self
            .profiles_file()
            .with_context(|| {
                format!(
                    "this workbench was not started with {PROFILES_FILE_ENV}; set it to a signer registry document and restart before removing a backend"
                )
            })?
            .to_path_buf();
        let mut guard = self.write();
        let profile = guard
            .profiles()
            .find(|profile| profile.id == id)
            .cloned()
            .with_context(|| format!("signer backend {id} is not loaded"))?;
        let registry = crate::signing::remove_signer_backend(&path, id)?;
        *guard = registry;
        Ok(profile)
    }

    /// Set or clear the console or public relay route in the registry document
    /// and swap the opened registry in without a restart.
    pub fn set_route(&self, route: &str, backend: Option<&str>) -> Result<()> {
        let path = self
            .profiles_file()
            .with_context(|| {
                format!(
                    "this workbench was not started with {PROFILES_FILE_ENV}; set it to a signer registry document and restart before changing a route"
                )
            })?;
        let mut guard = self.write();
        let registry = crate::signing::set_signer_route(path, route, backend)?;
        *guard = registry;
        Ok(())
    }

    /// The client, or why there is none, in words an operator can act on.
    ///
    /// Both refusals are `Err` rather than an `Option`: a handler that forgot to
    /// ask would then answer with an empty list, which reads as "no keys" and is a
    /// lie about a custody service that may be running fine three hosts away.
    pub fn client(&self) -> Result<SignerClient> {
        let registry = self.read();
        registry
            .console_backend()
            .and_then(|backend| {
                backend.service().context(
                    "the console backend is a local wallet and has no remote administration surface",
                )
            })
            .map(|service| service.admin_client().clone())
            .map_err(|error| anyhow!("{error}"))
    }

    pub fn relay_client(&self) -> Result<SignerClient> {
        let registry = self.read();
        registry
            .relay_backend()
            .and_then(|backend| {
                backend
                    .service()
                    .context("the public relay route is not service-backed")
            })
            .map(|service| service.admin_client().clone())
            .map_err(|error| anyhow!("{error}"))
    }

    /// The console's own way to ask: a client and the credential to ask with.
    ///
    /// Owned rather than borrowed because the management routes run on a blocking
    /// thread, and a credential that had to stay on the request thread would put
    /// the vault call back where it does not belong.
    ///
    /// [`SignerConfig::from_env`] guarantees production state cannot have a URL
    /// without exactly one admin identity. The `None` branch remains for tests
    /// and direct library constructors, which may build a relay-only client.
    pub fn admin(&self) -> Result<Admin> {
        let client = self.client()?;
        if client.config().admin().is_none() {
            bail!(
                "{URL_ENV} is configured without an admin identity. Set exactly one of \
                 {TOKEN_FILE_ENV}, or {CALLER_ID_ENV} with {WORKLOAD_KEY_FILE_ENV}, to an \
                 identity holding `admin` and granted every key (§5.1)"
            );
        }
        Ok(Admin { client })
    }

    /// Resolve the console's credential and run one call with it, off the request
    /// thread.
    ///
    /// The client is blocking on purpose — it follows the federation and alert
    /// transports, and the wait is for *another process*, which can take the whole
    /// timeout. That is only safe because nothing in `src/web` calls it directly:
    /// every custody page and control runs through here, so the one place that
    /// decides "hand this to a worker thread" is one place.
    ///
    /// A policy denial arrives as `Err` too. §5 says a refusal is a completed
    /// conversation, and the relay in `signer_api` keeps it that way; the console
    /// cannot, since what it shows an operator is a sentence either way — but the
    /// text is the service's own code and message, never "the request failed".
    pub async fn ask<T, Call>(&self, call: Call) -> Result<T>
    where
        Call: FnOnce(&Admin) -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        let admin = self.admin()?;
        tokio::task::spawn_blocking(move || call(&admin))
            .await
            .map_err(|joined| anyhow!("the custody request thread did not finish: {joined}"))?
    }

    fn single_local_wallet(signer: LocalWalletSigner) -> Result<Self> {
        let id = SignerBackendKind::LocalWallet.slug().to_string();
        let profile = SignerBackendProfile::new(
            &id,
            SignerBackendKind::LocalWallet.label(),
            SignerBackendKind::LocalWallet,
        )?;
        let backend = ConfiguredSignerBackend::local_wallet(profile, signer)?;
        Ok(Self::shared(
            SignerRegistry::new([backend], Some(id), None)?,
            None,
        ))
    }

    fn single_neo_os_service(config: SignerConfig) -> Result<Self> {
        let kind = SignerBackendKind::NeoOsService;
        let id = kind.slug().to_string();
        let profile = SignerBackendProfile::new(&id, kind.label(), kind)?;
        let service = ServiceSignerBackend::new(SignerClient::new(config), None);
        let backend = ConfiguredSignerBackend::neo_os_service(profile, service)?;
        Ok(Self::shared(
            SignerRegistry::new([backend], Some(id.clone()), Some(id))?,
            None,
        ))
    }

    fn single_compatible_neo_os_service(client: SignerClient) -> Result<Self> {
        let kind = SignerBackendKind::NeoOsService;
        let id = kind.slug().to_string();
        let profile = SignerBackendProfile::new(&id, kind.label(), kind)?;
        let backend = ConfiguredSignerBackend::neo_os_service_compatible(
            profile,
            ServiceSignerBackend::new(client, None),
        )?;
        Ok(Self::shared(
            SignerRegistry::new([backend], Some(id.clone()), Some(id))?,
            None,
        ))
    }
}

#[cfg(test)]
#[path = "../../tests/unit/web/state/tests.rs"]
mod tests;

/// A custody service and the admin credential this process presents to it.
///
/// The console's half of the split §5.1 was written to make possible: this is the
/// credential that can move a boundary, and it is deliberately not the one that
/// can sign — an admin token used on a sign route is refused by name, so a
/// compromised console credential cannot become a signing oracle.
pub struct Admin {
    client: SignerClient,
}

impl Admin {
    /// The credential, borrowed for one call.
    pub fn credentials(&self) -> Result<CallerToken<'_>> {
        self.client.config().admin().with_context(|| {
            format!(
                "the signer admin identity disappeared; configure {TOKEN_FILE_ENV}, or \
                 {CALLER_ID_ENV} with {WORKLOAD_KEY_FILE_ENV}"
            )
        })
    }

    /// The handle a management call is made through.
    pub fn client(&self) -> &SignerClient {
        &self.client
    }

    /// The endpoint the console is talking to, for the page that says so.
    pub fn base_url(&self) -> String {
        self.client.config().base_url()
    }

    /// Whether this direct, caller-supplied client uses cleartext. Production
    /// registry and environment resolution reject cleartext signer profiles;
    /// this remains observable for the in-process compatibility test seam.
    pub fn uses_cleartext(&self) -> bool {
        self.client.config().uses_cleartext()
    }
}
