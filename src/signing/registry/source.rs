//! A signer registry a background or request path reads on demand.
//!
//! The console owns one reloadable registry lock. Sharing that lock with the
//! supervision engine lets a hot reload reach watchdog launches, identity
//! checks and upgrade work without a restart, while directly built engines keep
//! their fixed snapshot.

use std::sync::{Arc, RwLock};

use super::SignerRegistry;

#[derive(Debug, Clone, Default)]
pub struct SignerRegistrySource {
    shared: Option<Arc<RwLock<SignerRegistry>>>,
    fixed: Option<Arc<SignerRegistry>>,
}

impl SignerRegistrySource {
    pub fn shared(registry: Arc<RwLock<SignerRegistry>>) -> Self {
        Self {
            shared: Some(registry),
            fixed: None,
        }
    }

    pub fn fixed(registry: SignerRegistry) -> Self {
        Self {
            shared: None,
            fixed: Some(Arc::new(registry)),
        }
    }

    /// The registry as it stands now: the reloadable document behind the shared
    /// lock, or the fixed snapshot this source was built with.
    pub fn current(&self) -> SignerRegistry {
        if let Some(shared) = &self.shared {
            return shared
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
        }
        self.fixed
            .as_ref()
            .map_or_else(SignerRegistry::empty, |registry| (**registry).clone())
    }
}
