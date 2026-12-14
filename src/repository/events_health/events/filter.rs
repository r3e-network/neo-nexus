use super::*;

pub(super) const EVENT_FILTER_WHERE_SQL: &str = "
    (?1 IS NULL OR severity = ?1)
    AND (
        ?2 = ''
        OR lower(coalesce(node_name, '') || ' ' || kind || ' ' || message) LIKE ?3 ESCAPE '\\'
    )
    AND (?4 IS NULL OR kind = ?4)
    AND (?5 IS NULL OR node_id = ?5)
    AND (?6 = 0 OR node_id IS NULL)
";

pub(super) struct EventFilterBinding {
    pub severity: Option<String>,
    pub query: String,
    pub pattern: String,
    pub kind: Option<String>,
    pub node_id: Option<String>,
    pub workspace_only: i64,
    pub limit: i64,
}

impl EventFilterBinding {
    pub fn from_filter(filter: RuntimeEventFilter) -> Self {
        Self::from_filter_ref(&filter)
    }

    pub fn from_filter_ref(filter: &RuntimeEventFilter) -> Self {
        let query = filter.query.trim().to_ascii_lowercase();
        let escaped = escape_sql_like(&query);
        Self {
            severity: filter.severity.map(|severity| severity.to_string()),
            pattern: format!("%{escaped}%"),
            query,
            kind: filter.kind.map(|kind| kind.label().to_string()),
            // An empty string is not a node. Treating one as a filter would
            // return nothing and read as "this node has no history".
            node_id: filter
                .node_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_string),
            workspace_only: i64::from(filter.workspace_only),
            limit: filter.limit.clamp(1, 500) as i64,
        }
    }
}

fn escape_sql_like(raw: &str) -> String {
    let mut escaped = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}
