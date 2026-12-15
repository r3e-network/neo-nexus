pub(crate) mod checker;
mod report;
mod schema;

pub use checker::WorkspaceIntegrityChecker;
pub use report::{
    ForeignKeyViolation, RequiredIndexCheck, RequiredTableCheck, TableRowCount,
    WorkspaceIntegrityReport,
};

/// What defines a named index: uniqueness, ordered columns, and normalized SQL.
pub(in crate::workspace_integrity) type IndexSpec = (bool, Vec<String>, Option<String>);
