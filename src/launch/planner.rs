use std::path::Path;

use crate::{
    argv::format_command,
    redaction::redact_sensitive_args,
    types::{NodeConfig, NodePeer, NodeType},
};

use super::{
    config_args::{has_neo_go_config_arg, has_neo_rs_config_arg},
    neox, LaunchPlan,
};

pub struct LaunchPlanner;

impl LaunchPlanner {
    pub fn plan(
        node: &NodeConfig,
        managed_config_path: impl AsRef<Path>,
        working_dir: impl AsRef<Path>,
    ) -> LaunchPlan {
        Self::plan_with_peers(node, managed_config_path, working_dir, &[])
    }

    pub fn plan_with_peers(
        node: &NodeConfig,
        managed_config_path: impl AsRef<Path>,
        working_dir: impl AsRef<Path>,
        peers: &[NodePeer],
    ) -> LaunchPlan {
        let managed_config_path = managed_config_path.as_ref().to_path_buf();
        let working_dir = working_dir.as_ref().to_path_buf();
        let mut args = node.args.clone();
        if node.node_type == NodeType::NeoCli
            && !args.iter().any(|argument| {
                argument.eq_ignore_ascii_case("--background")
                    || argument.eq_ignore_ascii_case("/background")
            })
        {
            // The supervisor has no interactive terminal by default. Stock
            // neo-cli exits when its console sees EOF unless background mode
            // is selected.
            args.push("--background".to_string());
        }
        let managed_config_path = match node.node_type {
            NodeType::NeoRs => neo_rs_managed_config_path(&mut args, managed_config_path),
            NodeType::NeoGo => neo_go_managed_config_path(&mut args, managed_config_path),
            NodeType::NeoCli => Some(managed_config_path),
            // Neither Neo X client can be launched from its config file
            // alone: see `super::neox` for what each one keeps on the command
            // line, and what it silently defaults to without these flags.
            NodeType::NeoXGeth => neox::geth_args(&mut args, &working_dir, managed_config_path),
            NodeType::NeoXReth => {
                neox::reth_args(node, &mut args, &working_dir, managed_config_path, peers)
            }
        };
        let display_command = format_command(&node.binary_path, &redact_sensitive_args(&args));

        LaunchPlan {
            binary_path: node.binary_path.clone(),
            args,
            working_dir,
            managed_config_path,
            display_command,
        }
    }
}

fn neo_rs_managed_config_path(
    args: &mut Vec<String>,
    managed_config_path: std::path::PathBuf,
) -> Option<std::path::PathBuf> {
    if has_neo_rs_config_arg(args) {
        return None;
    }
    args.push("--config".to_string());
    args.push(managed_config_path.display().to_string());
    Some(managed_config_path)
}

fn neo_go_managed_config_path(
    args: &mut Vec<String>,
    managed_config_path: std::path::PathBuf,
) -> Option<std::path::PathBuf> {
    if args.first().is_none_or(|arg| arg != "node") {
        args.insert(0, "node".to_string());
    }
    if has_neo_go_config_arg(args) {
        return None;
    }
    args.push("--config-file".to_string());
    args.push(managed_config_path.display().to_string());
    Some(managed_config_path)
}
