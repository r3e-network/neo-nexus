use super::{EventKind, EventSeverity};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRuntimeEvent {
    pub node_id: Option<String>,
    pub node_name: Option<String>,
    pub kind: EventKind,
    pub severity: EventSeverity,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeEvent {
    pub id: i64,
    pub occurred_at_unix: u64,
    pub node_id: Option<String>,
    pub node_name: Option<String>,
    pub kind: EventKind,
    pub severity: EventSeverity,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeEventFilter {
    pub severity: Option<EventSeverity>,
    pub query: String,
    pub limit: usize,
    /// One kind of event. The journal holds 93 kinds and the page offered no
    /// way to pick one, so "show me every watchdog decision" meant scrolling
    /// or guessing a substring that happened to appear in the message.
    pub kind: Option<EventKind>,
    /// One node. Every other per-node surface accepts `?node=`; the journal did
    /// not, so the node page's "view the full journal" link dumped the whole
    /// workspace's history and left the operator to find their node in it.
    pub node_id: Option<String>,
    /// Only entries that belong to the workspace rather than to one node.
    pub workspace_only: bool,
}

impl RuntimeEventFilter {
    pub fn new(severity: Option<EventSeverity>, query: impl Into<String>, limit: usize) -> Self {
        Self {
            severity,
            query: query.into(),
            limit,
            kind: None,
            node_id: None,
            workspace_only: false,
        }
    }

    /// Every event of one kind, newest first.
    pub fn of_kind(kind: EventKind, limit: usize) -> Self {
        Self {
            kind: Some(kind),
            ..Self::new(None, "", limit)
        }
    }

    /// Only events at one severity.
    ///
    /// One kind can carry more than one severity: a read that failed is
    /// journalled as a warning and the same read working again as
    /// information. A reader asking for the last failure must not be handed
    /// the recovery that followed it.
    #[must_use]
    pub fn at_severity(mut self, severity: EventSeverity) -> Self {
        self.severity = Some(severity);
        self
    }

    /// Only entries that belong to the workspace rather than to one node.
    ///
    /// The journal carries both: a node's own history, and the entries a
    /// monitor writes about a read the whole workspace shares. A reader that
    /// knows only one of them answers "no history" to the other, which is
    /// what a node-scoped filter does to every workspace-level entry.
    #[must_use]
    pub fn workspace_level_only(mut self) -> Self {
        self.workspace_only = true;
        self
    }

    #[must_use]
    pub fn for_node(mut self, node_id: impl Into<String>) -> Self {
        self.node_id = Some(node_id.into());
        self
    }

    #[must_use]
    pub fn of(mut self, kind: Option<EventKind>) -> Self {
        self.kind = kind;
        self
    }
}

impl Default for RuntimeEventFilter {
    fn default() -> Self {
        Self {
            severity: None,
            query: String::new(),
            limit: 120,
            kind: None,
            node_id: None,
            workspace_only: false,
        }
    }
}
