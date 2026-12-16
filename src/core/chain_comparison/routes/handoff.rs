//! Prepare a single protected route publication. The old route stays active
//! while the prospective members are checked. No process or signer moves.
use super::*;

#[derive(PartialEq, Eq)]
pub(crate) struct ProtectedPlan {
    name: String,
    prior: Option<ReadRoute>,
    source: Option<NodeConfig>,
    target: NodeConfig,
    witness: NodeConfig,
    standby: Option<NodeConfig>,
}

impl ProtectedPlan {
    pub(crate) fn matches_guard(&self, witness: &str, standby: &str) -> bool {
        self.prior
            .as_ref()
            .and_then(|p| p.guard.as_ref())
            .is_some_and(|g| {
                g.witness_id == witness && g.standby_id.as_deref().unwrap_or_default() == standby
            })
    }
    pub(crate) fn create(
        repo: &Repository,
        name: &str,
        target: &NodeConfig,
        witness: &NodeConfig,
        standby: Option<&NodeConfig>,
    ) -> Result<Self> {
        validate_name(name)?;
        ensure!(
            repo.read_route(name)?.is_none(),
            "路由已存在。请切换保护路由或编辑保护配置。"
        );
        let plan = Self {
            name: name.to_owned(),
            prior: None,
            source: None,
            target: target.clone(),
            witness: witness.clone(),
            standby: standby.cloned(),
        };
        plan.validate(repo)?;
        Ok(plan)
    }

    pub(crate) fn handoff(
        repo: &Repository,
        name: &str,
        current: &NodeConfig,
        target: &NodeConfig,
    ) -> Result<Self> {
        let prior = repo.read_route(name)?.context("未找到只读路由。")?;
        ensure!(prior.node_id == current.id, "请先选择路由的当前目标。");
        let guard = prior
            .guard
            .as_ref()
            .context("该路由尚未设置见证节点，请先启用路由保护。")?;
        ensure!(current.id != target.id, "新旧目标不能相同。");
        ensure!(
            current.status.is_running() || (!current.status.is_active() && current.pid.is_none()),
            "当前节点状态正在变化，请稍后重试。"
        );
        let nodes = repo.list_nodes()?;
        let find = |id: &str| {
            nodes
                .iter()
                .find(|n| n.id == id)
                .cloned()
                .context("保护成员缺失，请先检查路由配置。")
        };
        let witness = if guard.witness_id == target.id {
            ensure!(
                current.status.is_running(),
                "原目标已离线。请保留现有见证并选择另一台在线副本。"
            );
            current.clone()
        } else {
            find(&guard.witness_id)?
        };
        // Consuming an approved standby never implicitly authorizes the old
        // target to take over after a later failure.
        let standby = guard
            .standby_id
            .as_deref()
            .filter(|id| *id != target.id)
            .map(find)
            .transpose()?;
        let plan = Self {
            name: name.to_owned(),
            prior: Some(prior),
            source: Some(current.clone()),
            target: target.clone(),
            witness,
            standby,
        };
        plan.validate(repo)?;
        Ok(plan)
    }

    fn members(&self) -> Vec<&NodeConfig> {
        let mut nodes = vec![&self.target, &self.witness];
        nodes.extend(self.standby.iter());
        if let Some(old) = self.source.as_ref().filter(|s| s.id != self.witness.id) {
            nodes.push(old);
        }
        nodes
    }

    fn validate(&self, repo: &Repository) -> Result<()> {
        let labs = repo.lab_groups()?;
        let mut magic = self.prior.as_ref().map(|r| r.network_id);
        let nodes = self.members();
        for (pos, n) in nodes.iter().enumerate() {
            let offline = self
                .source
                .as_ref()
                .is_some_and(|old| old.id == n.id && !old.status.is_running());
            ensure!(
                offline || (n.status.is_running() && n.rpc_port > 0),
                "{} 未运行或未启用 RPC。",
                n.name
            );
            ensure!(
                n.network == self.target.network
                    && n.node_type.family() == self.target.node_type.family(),
                "必须选择同一链、同一网络的节点。"
            );
            ensure!(
                nodes[..pos]
                    .iter()
                    .all(|other| other.id != n.id && other.rpc_port != n.rpc_port),
                "每个成员都需要独立节点和 RPC 端口。"
            );
            if let Some(id) = labs.get(&n.id).copied() {
                ensure!(magic.is_none_or(|m| m == u64::from(id)), "不能跨私链切换。");
                magic = Some(u64::from(id));
            }
        }
        if self.target.node_type.family() == ChainFamily::NeoN3 {
            // A private node with no managed lab has no magic to key the cache
            // check by. Lab membership was read at the top of validate, so an
            // absence here is a known absence rather than a failed read; a
            // failed read already returned above.
            let network = match magic {
                Some(magic) => Some(u32::try_from(magic)?),
                None if self.target.network == crate::types::Network::Private => None,
                None => Some(crate::config::network_magic(self.target.network)),
            };
            if let Some(network) = network {
                repo.require_clear_cache(network)?;
            }
        }
        if self.standby.is_some() && self.prior.is_none() {
            ensure!(
                repo.load_rpc_health_monitor_policy()?.enabled,
                "设置备用节点前请先启用工作区 RPC 监控。"
            );
        }
        if let Some(prior) = &self.prior {
            repo.require_clear_route_pair(&prior.name, &self.target.id, &self.witness.id)?;
        }
        Ok(())
    }

    pub(crate) fn preview(&self) -> Value {
        let member = |n: &NodeConfig| json!({"id":n.id,"name":n.name,"client":n.node_type.to_string(),"version":n.runtime_version,"network":n.network.to_string(),"status":n.status.to_string()});
        json!({"route":self.name,"checkpoint":self.prior.as_ref().map(|r|r.height),
            "current":self.source.as_ref().map(member),"target":member(&self.target),
            "witness":member(&self.witness),"standby":self.standby.as_ref().map(member),
            "requires_live_verification":true,"moves_signer":false,"summary":self.summary()})
    }

    pub(crate) fn summary(&self) -> String {
        let label = |n: &NodeConfig| {
            format!(
                "{}（{} {}，{}）",
                n.name, n.node_type, n.runtime_version, n.id
            )
        };
        let start = match (&self.prior, &self.source) {
            (Some(pin), Some(old)) => format!(
                "切换保护路由 {}，检查点 {}，原目标 {}。",
                self.name,
                pin.height,
                label(old)
            ),
            _ => format!("创建保护路由 {}。", self.name),
        };
        let fallback = match &self.standby {
            Some(n) => format!("备用节点 {}。自动恢复需要工作区 RPC 监控。", label(n)),
            None => "无备用节点，自动切换关闭。".to_owned(),
        };
        format!("{start}\n读取目标 {}\n见证节点 {}\n{fallback}\n确认后核对历史、区块和状态根，通过后一次性发布。始终保留双节点验证。不会重启节点、移动数据库或改变签名职责。",label(&self.target),label(&self.witness))
    }

    pub(crate) fn apply(&self, repo: &Repository) -> Result<ReadRoute> {
        self.validate(repo)?;
        let members = self.members();
        let online = members
            .iter()
            .copied()
            .filter(|n| n.status.is_running())
            .collect::<Vec<_>>();
        crate::core::block_cache::replica::require_consistent(repo, &online)?;
        let prior = self.prior.as_ref();
        let rpc = bounded_rpc(Duration::from_secs(16));
        let mut audits = Vec::new();
        let pair = verified_pair(repo, prior, &self.target, &self.witness, &rpc, &mut audits)?;
        let same_pin = |other: &Comparison| -> Result<()> {
            ensure!(
                pair.network_id == other.network_id
                    && pair.height == other.height
                    && pair.left.genesis == other.left.genesis
                    && pair.left.block_hash == other.left.block_hash
                    && pair.left.state_root == other.left.state_root,
                "各成员未确认同一检查点。请等待同步后重试。"
            );
            Ok(())
        };
        if let Some(old) = self.source.as_ref().filter(|n| n.status.is_running()) {
            if old.id == self.witness.id {
                ensure!(
                    pair.left.tip == pair.right.tip,
                    "交换目标与见证前，请等待两个节点同步到相同高度。"
                );
            } else {
                let previous = verified_pair(repo, prior, old, &self.witness, &rpc, &mut audits)?;
                ensure!(pair.left.tip >= previous.left.tip, "新目标尚未追上原目标。");
                if pair.height == previous.height {
                    same_pin(&previous)?;
                } else {
                    // A faster target may have advanced while the old one
                    // was sampled. Check both pairs at the old boundary.
                    let point = evidence(&self.target, pair.left.tip, previous.height, &rpc)?;
                    ensure!(
                        point.genesis == previous.left.genesis
                            && point.block_hash == previous.left.block_hash
                            && point.state_root == previous.left.state_root,
                        "新目标与原目标的历史不一致。"
                    );
                }
                if let Some(pin) = prior {
                    require_caught_up(repo, pin, &previous, &members, &audits)?;
                }
            }
        }
        if let Some(standby) = &self.standby {
            same_pin(&verified_pair(
                repo,
                prior,
                &self.target,
                standby,
                &rpc,
                &mut audits,
            )?)?;
        }
        if let Some(pin) = prior {
            if pair.height < pair.left.tip
                && self.source.as_ref().is_some_and(|s| s.status.is_running())
            {
                let old = self.source.as_ref().context("Missing route source")?;
                let (id, tip) = identity(old, &rpc)?;
                ensure!(
                    id == pin.network_id && tip >= pair.height,
                    "新目标领先过多，请先等待原目标同步。"
                );
                let point = evidence(old, tip, pair.height, &rpc)?;
                ensure!(
                    point.genesis == pin.genesis
                        && point.block_hash == pair.left.block_hash
                        && point.state_root == pair.left.state_root,
                    "原目标无法验证本轮进度。"
                );
            }
            require_caught_up(repo, pin, &pair, &members, &audits)?;
        }
        let mut route = checkpoint(&self.name, pair)?;
        route.node_id = self.target.id.clone();
        route.guard = Some(RouteGuard {
            witness_id: self.witness.id.clone(),
            standby_id: self.standby.as_ref().map(|n| n.id.clone()),
        });
        repo.save_route(&route, prior, &members, &audits)?;
        Ok(route)
    }
}
