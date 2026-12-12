use super::{EngineState, EventKind, EventSeverity, HashMap, JoinHandle, NodeConfig};
use crate::{
    core::chain_comparison::{recover_automatically, AuditCatchup},
    types::NodeStatus,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hold {
    CatchingUp,
    Refused,
}

#[derive(Default)]
pub(super) struct Guards {
    pending: Option<JoinHandle<(String, String, Option<Hold>)>>,
    failed: HashMap<String, (String, Hold)>,
    cursor: usize,
}

impl Guards {
    pub(super) fn tick(&mut self, state: &EngineState, nodes: &[NodeConfig]) {
        if self
            .pending
            .as_ref()
            .is_some_and(|task| !task.is_finished())
        {
            return;
        }
        if let Some(task) = self.pending.take() {
            if let Ok((name, id, failed)) = task.join() {
                if let Some(hold) = failed {
                    self.failed.insert(name, (id, hold));
                } else {
                    self.failed.remove(&name);
                }
            }
        }
        let routes = match state.repository.read_routes() {
            Ok(routes) => routes,
            Err(e) => {
                log::warn!("Unable to read route guards: {e}");
                return;
            }
        };
        let jobs = routes
            .into_iter()
            .filter_map(|r| {
                r.guard.as_ref()?.standby_id.as_ref()?;
                let node = nodes.iter().find(|n| {
                    n.id == r.node_id && n.status == NodeStatus::Error && n.pid.is_none()
                })?;
                Some((r, node))
            })
            .collect::<Vec<_>>();
        self.failed.retain(|name, (id, _)| {
            jobs.iter()
                .any(|(route, _)| route.name == *name && route.node_id == *id)
        });
        if jobs.is_empty() {
            return;
        }
        let (route, node) = jobs[self.cursor % jobs.len()].clone();
        self.cursor = self.cursor.wrapping_add(1);
        let previous = self.failed.get(&route.name).map(|(_, hold)| *hold);
        let engine = state.clone();
        let source = node.clone();
        self.pending = std::thread::Builder::new()
            .name("neonexus-route-recovery".into())
            .spawn(move || {
                let result = recover_automatically(&engine.repository, &route);
                let hold=result.as_ref().err().map(|e|if e.is::<AuditCatchup>(){Hold::CatchingUp}else{Hold::Refused});
                if hold.is_some() && hold==previous{return (route.name,route.node_id,hold);}
                let (severity, message) = match &result {
                    Ok(updated) if updated.node_id == route.node_id => (
                        EventSeverity::Info,
                        format!("Read route {} verified through block {}. Recovery is still pending. Target unchanged.", route.name, updated.height),
                    ),
                    Ok(updated) => (
                        EventSeverity::Info,
                        format!("Recovered read route {} to {} at block {}. Witness checks remain enabled. Select a new standby.", route.name, updated.node_id, updated.height),
                    ),
                    Err(error) if hold==Some(Hold::CatchingUp)=>(
                        EventSeverity::Warning,
                        format!("Automatic recovery waiting for audit of read route {}. {error} Target unchanged.",route.name)
                    ),
                    Err(error) => (
                        EventSeverity::Critical,
                        format!("Automatic recovery refused for read route {}. {error}", route.name),
                    ),
                };
                engine.journal(&source, EventKind::ChainComparisonChanged, severity, message);
                (route.name, route.node_id, hold)
            })
            .map_err(|e| log::warn!("Cannot schedule guarded recovery: {e}"))
            .ok();
    }
}
impl Drop for Guards {
    fn drop(&mut self) {
        if let Some(task) = self.pending.take() {
            let _ = task.join();
        }
    }
}
