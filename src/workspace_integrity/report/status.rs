use super::types::WorkspaceIntegrityReport;

impl WorkspaceIntegrityReport {
    pub fn is_success(&self) -> bool {
        self.integrity_check.len() == 1
            && self.integrity_check[0] == "ok"
            && self.foreign_key_violations.is_empty()
            && self
                .required_tables
                .iter()
                .all(|table| table.present && table.missing_columns.is_empty())
            && self.required_indexes.iter().all(|index| index.present)
            // A workspace written by a newer build is refused by
            // `Repository::open`, so calling it intact answers the wrong
            // question: the operator is about to be told the application will
            // not start. Every table and index this build creates can still be
            // present, which is exactly the case this used to pass.
            && self.sqlite_user_version <= crate::repository::supported_schema_version()
    }

    pub fn status_label(&self) -> &'static str {
        if self.is_success() {
            "ok"
        } else {
            "failed"
        }
    }

    pub fn exit_code(&self) -> i32 {
        if self.is_success() {
            0
        } else {
            1
        }
    }
}
