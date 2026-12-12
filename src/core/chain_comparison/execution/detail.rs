//! Keep the first differing position per field and only a fixed vocabulary
//! of path segments. No dynamic object keys or VM payloads are reported.
use super::{Execution, ExecutionCheck, Serialize, Value};

#[derive(Debug, Serialize)]
pub struct OutputSummary {
    pub success: bool,
    pub gas_used: u64,
    pub stack_items: Option<usize>,
    pub event_count: usize,
}
impl OutputSummary {
    fn from(e: &Execution) -> Self {
        Self {
            success: e.success,
            gas_used: e.gas,
            stack_items: e.stack.as_array().map(Vec::len),
            event_count: e.events.as_array().map_or(0, Vec::len),
        }
    }
    pub(super) fn summary(&self) -> String {
        let status = if self.success { "成功" } else { "失败" };
        let stack = self
            .stack_items
            .map(|n| format!(" · 栈项 {n}"))
            .unwrap_or_default();
        format!(
            "{status} · Gas {}{stack} · 事件 {}",
            self.gas_used, self.event_count
        )
    }
}

#[derive(Debug, Serialize)]
pub struct Location {
    pub path: String,
    pub reason: &'static str,
}

fn locate(a: &Value, b: &Value, mut path: String, depth: u8) -> Location {
    let reason = match (a, b) {
        _ if depth == 12 => "嵌套内容不同",
        (Value::Array(left), Value::Array(right)) => {
            if let Some((index, (x, y))) = left
                .iter()
                .zip(right)
                .enumerate()
                .find(|(_, (x, y))| x != y)
            {
                path.push_str(&format!("[{index}]"));
                return locate(x, y, path, depth + 1);
            }
            path.push_str(&format!("[{}]", left.len().min(right.len())));
            if left.len() < right.len() {
                "左侧缺少此项"
            } else {
                "右侧缺少此项"
            }
        }
        (Value::Object(left), Value::Object(right)) => {
            for key in [
                "contract",
                "eventname",
                "state",
                "type",
                "value",
                "key",
                "address",
                "topics",
                "data",
            ] {
                let (x, y) = (left.get(key), right.get(key));
                if x == y {
                    continue;
                }
                path.push('.');
                path.push_str(key);
                return match (x, y) {
                    (Some(x), Some(y)) => locate(x, y, path, depth + 1),
                    _ => Location {
                        path,
                        reason: if x.is_none() {
                            "左侧缺少字段"
                        } else {
                            "右侧缺少字段"
                        },
                    },
                };
            }
            "其他字段不同"
        }
        _ if std::mem::discriminant(a) != std::mem::discriminant(b) => "值类型不同",
        _ => "值不同",
    };
    Location { path, reason }
}

pub(super) fn describe(out: &mut ExecutionCheck, a: &Execution, b: &Execution) {
    out.left = Some(OutputSummary::from(a));
    out.right = Some(OutputSummary::from(b));
    for (changed, label, path, reason) in [
        (
            a.success != b.success,
            "execution status",
            "status",
            "执行状态不同",
        ),
        (a.gas != b.gas, "gas used", "gas", "消耗量不同"),
    ] {
        if changed {
            out.differences.push(label);
            out.locations.push(Location {
                path: path.into(),
                reason,
            });
        }
    }
    for (x, y, label, path) in [
        (&a.stack, &b.stack, "VM stack", "stack"),
        (
            &a.events,
            &b.events,
            "events",
            if a.stack.is_null() {
                "logs"
            } else {
                "notifications"
            },
        ),
    ] {
        if x != y {
            out.differences.push(label);
            out.locations.push(locate(x, y, path.into(), 0));
        }
    }
}
