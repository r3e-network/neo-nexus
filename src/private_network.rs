use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use url::Url;

use crate::{
    catalog::PluginState,
    config::{ConfigExporter, GenerationContext, RuntimeConfigProfile},
    launch::LaunchPlanner,
    roles::{NodeRole, PrivateNetworkPlan, PrivateNetworkTemplate},
    snapshots::{normalize_sha256, sha256_bytes, sha256_file},
    supervisor::{ManagedProcessKind, ManagedProcessSpec},
    types::{Network, NodeType},
    wallet::NeoWalletValidator,
};

mod committee;
mod constants;
mod exporter;
pub mod magic_override;
mod manifest;
mod render;
mod reports;
mod schema;
mod scripts;
mod signers;
mod validation;
mod validation_secrets;
mod validation_support;
mod verifier;

pub use self::committee::{
    CommitteeHandoffSummary, CommitteeRoster, CommitteeSidecarProcess, CommitteeSigner,
    SignerCommandPlan,
};
pub use self::exporter::{
    PrivateNetworkDeploymentExport, PrivateNetworkDeploymentExporter,
    PrivateNetworkDeploymentRequest,
};
pub use self::reports::{
    LaunchPackValidationCheck, LaunchPackValidationStatus, PrivateNetworkLaunchPackSidecarReport,
    PrivateNetworkLaunchPackValidation, PrivateNetworkLaunchPackValidationReport,
};
pub use self::verifier::PrivateNetworkLaunchPackVerifier;

use self::constants::*;
use self::manifest::*;
use self::render::*;
use self::schema::*;
use self::scripts::*;
use self::signers::*;
use self::validation::*;
use self::validation_secrets::*;
use self::validation_support::*;
