//! Per-target IaC string builders. Each function renders one node (or one
//! fleet) into the target format the operator pastes into a platform. Kept
//! apart from `IacFormat` dispatch and the in-page card so a format reads
//! beside nothing else.

use std::collections::HashMap;

use crate::{
    agents::HermesAgentAssociation, core::node::NodeConfig, roles::NodeRole, signing::SignerKeyRef,
};

use super::{
    sanitize_cfn_logical_id, sanitize_hcl_ident, sanitize_image_tag, sanitize_k8s_slug, shell_arg,
};

fn yaml_quote(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

fn hcl_quote(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

fn sanitize_comment(value: &str) -> String {
    value
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

pub(super) fn generate_cli_spec(
    node: &NodeConfig,
    role: Option<NodeRole>,
    signer: Option<&SignerKeyRef>,
    assoc: Option<&HermesAgentAssociation>,
) -> String {
    let role_slug = role
        .map(|r| r.slug().to_string())
        // "none", not "observer": a generated manifest that names a real duty
        // the node was never assigned would provision the wrong thing.
        .unwrap_or_else(|| "none".to_string());
    let mut cmd = format!(
        "neo-nexus node add --name {} --type {} --network {} --p2p-port {}",
        shell_arg(&node.name),
        shell_arg(&node.node_type.to_string()),
        shell_arg(&node.network.to_string()),
        node.p2p_port,
    );
    if node.rpc_port != 0 {
        cmd.push_str(&format!(" --rpc-port {}", node.rpc_port));
    }
    cmd.push_str(&format!(
        " --storage {} --role {}",
        shell_arg(&node.storage_engine.to_string()),
        shell_arg(&role_slug),
    ));
    if let Some(ws) = node.ws_port {
        cmd.push_str(&format!(" --ws-port {ws}"));
    }
    if let Some(s) = signer {
        cmd.push_str(&format!(
            " --signer-backend {} --signer-key {}",
            shell_arg(&s.backend_id),
            shell_arg(&s.key_id),
        ));
    }
    if assoc.is_some_and(|a| a.enabled) {
        cmd.push_str(" --hermes-enabled");
    }
    cmd
}

pub(super) fn generate_json_spec(
    node: &NodeConfig,
    role: Option<NodeRole>,
    signer: Option<&SignerKeyRef>,
    assoc: Option<&HermesAgentAssociation>,
) -> String {
    let role_slug = role
        .map(|r| r.slug().to_string())
        // "none", not "observer": a generated manifest that names a real duty
        // the node was never assigned would provision the wrong thing.
        .unwrap_or_else(|| "none".to_string());
    let role_label = role
        .map(|role| role.label().to_string())
        // Not "Node": a manifest that labels an unassigned node with a duty
        // name reads as an assignment nobody made.
        .unwrap_or_else(|| "No duty assigned".to_string());

    let signer_val = signer.map(|k| {
        serde_json::json!({
            "backend_id": k.backend_id,
            "key_id": k.key_id,
        })
    });

    let hermes_val = assoc.map(|a| {
        serde_json::json!({
            "enabled": a.enabled,
            "autonomous_healing": a.autonomous_healing,
            // Null, not a version this console made up: a manifest is read
            // as a record of the workspace, and nothing has reported one.
            "agent_version": if a.agent_version.is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::Value::String(a.agent_version.clone())
            },
        })
    });

    let json_val = serde_json::json!({
        "schema": "neonexus.io/v1alpha1",
        "kind": "NodeInstance",
        "metadata": {
            "id": node.id,
            "name": node.name,
            "role": role_slug,
            "role_label": role_label,
        },
        "spec": {
            "client": node.node_type.to_string(),
            "network": node.network.to_string(),
            "runtime_version": node.runtime_version,
            "storage_engine": node.storage_engine.to_string(),
            "ports": {
                "p2p": node.p2p_port,
                "rpc": if node.rpc_port == 0 { None } else { Some(node.rpc_port) },
                "ws": node.ws_port,
            },
            "iam_signer_lease": signer_val,
            "hermes_copilot": hermes_val,
            "binary_path": node.binary_path.display().to_string(),
            // Served to any read-fleet credential and meant to be pasted into a
            // manifest, so a secret an operator put on the command line is
            // redacted rather than re-exported. Supply it through the target
            // platform's own secret mechanism.
            "args": crate::redaction::redact_sensitive_args(&node.args),
        }
    });
    serde_json::to_string_pretty(&json_val).unwrap_or_else(|_| "{}".to_string())
}

pub(super) fn generate_docker_spec(node: &NodeConfig) -> String {
    let client = sanitize_k8s_slug(&node.node_type.to_string());
    let version = sanitize_image_tag(&node.runtime_version);
    let safe_name = sanitize_k8s_slug(&node.name);
    let rpc_flag = if node.rpc_port != 0 {
        format!(" \\\n  -p {}:{}", node.rpc_port, node.rpc_port)
    } else {
        String::new()
    };
    format!(
        "docker run -d \\\n  --name {safe_name} \\\n  --restart unless-stopped \\\n  -p {p2p}:{p2p}{rpc_flag} \\\n  -v /var/lib/neonexus/{safe_name}:/data \\\n  neonexus/{client}:{version}",
        safe_name = safe_name,
        p2p = node.p2p_port,
        rpc_flag = rpc_flag,
        client = client,
        version = version,
    )
}

pub(super) fn generate_k8s_spec(node: &NodeConfig, role: Option<NodeRole>) -> String {
    let role_slug = role
        .map(|r| r.slug().to_string())
        // "none", not "observer": a generated manifest that names a real duty
        // the node was never assigned would provision the wrong thing.
        .unwrap_or_else(|| "none".to_string());
    let client = sanitize_k8s_slug(&node.node_type.to_string());
    let version = sanitize_image_tag(&node.runtime_version);
    let safe_name = sanitize_k8s_slug(&node.name);
    let rpc_port_block = if node.rpc_port != 0 {
        format!(
            "\n        - containerPort: {}\n          name: rpc\n          protocol: TCP",
            node.rpc_port
        )
    } else {
        String::new()
    };
    format!(
        r#"apiVersion: v1
kind: Pod
metadata:
  name: {name}
  labels:
    app.kubernetes.io/name: neonexus-node
    neonexus.io/instance-id: {id}
    neonexus.io/role: {role}
    neonexus.io/network: {network}
spec:
  restartPolicy: Always
  containers:
    - name: {client}
      image: neonexus/{client}:{version}
      ports:
        - containerPort: {p2p}
          name: p2p
          protocol: TCP{rpc_port_block}
      volumeMounts:
        - mountPath: /data
          name: node-data
  volumes:
    - name: node-data
      persistentVolumeClaim:
        claimName: {name}-pvc"#,
        name = safe_name,
        id = yaml_quote(&node.id),
        role = yaml_quote(&role_slug),
        network = yaml_quote(&node.network.to_string()),
        client = client,
        version = version,
        p2p = node.p2p_port,
        rpc_port_block = rpc_port_block,
    )
}

pub(super) fn generate_cloudformation_spec(node: &NodeConfig, role: Option<NodeRole>) -> String {
    let role_slug = role
        .map(|r| r.slug().to_string())
        // "none", not "observer": a generated manifest that names a real duty
        // the node was never assigned would provision the wrong thing.
        .unwrap_or_else(|| "none".to_string());
    let client = sanitize_k8s_slug(&node.node_type.to_string());
    let version = sanitize_image_tag(&node.runtime_version);
    let safe_name = sanitize_k8s_slug(&node.name);
    let rpc_mapping = if node.rpc_port != 0 {
        format!(
            "\n            - ContainerPort: {}\n              HostPort: {}\n              Protocol: tcp",
            node.rpc_port, node.rpc_port
        )
    } else {
        String::new()
    };
    let rpc_output = if node.rpc_port != 0 {
        format!(
            "\n  RpcEndpoint:\n    Description: Node RPC Interface\n    Value: !Sub \"http://${{AWS::StackName}}:{}\"",
            node.rpc_port
        )
    } else {
        String::new()
    };
    format!(
        r#"AWSTemplateFormatVersion: '2010-09-09'
Description: CloudFormation Template for NeoNexus Instance - {desc_name}
Parameters:
  Environment:
    Type: String
    Default: production
    AllowedValues: [production, staging, testnet]
Resources:
  NodeTaskDefinition:
    Type: AWS::ECS::TaskDefinition
    Properties:
      Family: neonexus-{name}
      NetworkMode: awsvpc
      RequiresCompatibilities: [FARGATE, EC2]
      Cpu: '1024'
      Memory: '2048'
      ContainerDefinitions:
        - Name: {client}
          Image: neonexus/{client}:{version}
          Essential: true
          PortMappings:
            - ContainerPort: {p2p}
              HostPort: {p2p}
              Protocol: tcp{rpc_mapping}
          Environment:
            - Name: NEONEXUS_NODE_ID
              Value: {id}
            - Name: NEONEXUS_ROLE
              Value: {role}
            - Name: NEONEXUS_NETWORK
              Value: {network}
          MountPoints:
            - SourceVolume: node-data
              ContainerPath: /data
      Volumes:
        - Name: node-data
Outputs:
  InstanceId:
    Description: NeoNexus Instance Identifier
    Value: {id}{rpc_output}"#,
        desc_name = sanitize_comment(&safe_name),
        name = safe_name,
        id = yaml_quote(&node.id),
        role = yaml_quote(&role_slug),
        network = yaml_quote(&node.network.to_string()),
        client = client,
        version = version,
        p2p = node.p2p_port,
        rpc_mapping = rpc_mapping,
        rpc_output = rpc_output,
    )
}

pub(super) fn generate_terraform_spec(node: &NodeConfig, role: Option<NodeRole>) -> String {
    let role_slug = role
        .map(|r| r.slug().to_string())
        // "none", not "observer": a generated manifest that names a real duty
        // the node was never assigned would provision the wrong thing.
        .unwrap_or_else(|| "none".to_string());
    let client = sanitize_k8s_slug(&node.node_type.to_string());
    let version = sanitize_image_tag(&node.runtime_version);
    let safe_name = sanitize_hcl_ident(&node.name);
    let rpc_block = if node.rpc_port != 0 {
        format!(
            "\n\n  ports {{\n    internal = {}\n    external = {}\n  }}",
            node.rpc_port, node.rpc_port
        )
    } else {
        String::new()
    };
    format!(
        r#"# Terraform HCL Definition for NeoNexus Instance: {name}
terraform {{
  required_version = ">= 1.5.0"
  required_providers {{
    docker = {{
      source  = "kreuzwerker/docker"
      version = "~> 3.0"
    }}
  }}
}}

resource "docker_volume" "{name}_data" {{
  name = "neonexus_{name}_data"
}}

resource "docker_container" "{name}" {{
  name  = "neonexus_{name}"
  image = "neonexus/{client}:{version}"
  restart = "unless-stopped"

  ports {{
    internal = {p2p}
    external = {p2p}
  }}{rpc_block}

  volumes {{
    volume_name    = docker_volume.{name}_data.name
    container_path = "/data"
  }}

  env = [
    {env_id},
    {env_role},
    {env_network},
  ]

  labels = {{
    "neonexus.io/managed-by"  = "neo-nexus"
    "neonexus.io/instance-id" = {id}
    "neonexus.io/role"        = {role}
  }}
}}"#,
        name = safe_name,
        client = client,
        version = version,
        p2p = node.p2p_port,
        rpc_block = rpc_block,
        env_id = hcl_quote(&format!("NEONEXUS_NODE_ID={}", node.id)),
        env_role = hcl_quote(&format!("NEONEXUS_ROLE={role_slug}")),
        env_network = hcl_quote(&format!("NEONEXUS_NETWORK={}", node.network)),
        id = hcl_quote(&node.id),
        role = hcl_quote(&role_slug),
    )
}

pub fn generate_fleet_compose(nodes: &[NodeConfig]) -> String {
    let mut out = String::from("version: '3.8'\nservices:\n");
    for node in nodes {
        let client = sanitize_k8s_slug(&node.node_type.to_string());
        let version = sanitize_image_tag(&node.runtime_version);
        let safe_name = sanitize_k8s_slug(&node.name);
        let rpc_port_line = if node.rpc_port != 0 {
            format!("\n      - \"{0}:{0}\"", node.rpc_port)
        } else {
            String::new()
        };
        out.push_str(&format!(
            "  {name}:\n    image: neonexus/{client}:{version}\n    container_name: {name}\n    restart: unless-stopped\n    ports:\n      - \"{p2p}:{p2p}\"{rpc_port_line}\n    volumes:\n      - {name}-data:/data\n",
            name = safe_name,
            client = client,
            version = version,
            p2p = node.p2p_port,
            rpc_port_line = rpc_port_line,
        ));
    }
    out.push_str("volumes:\n");
    for node in nodes {
        let safe_name = sanitize_k8s_slug(&node.name);
        out.push_str(&format!("  {safe_name}-data:\n"));
    }
    out
}

pub fn generate_fleet_k8s(nodes: &[NodeConfig]) -> String {
    let empty_roles = HashMap::new();
    generate_fleet_k8s_with_roles(nodes, &empty_roles)
}

pub fn generate_fleet_k8s_with_roles(
    nodes: &[NodeConfig],
    roles: &HashMap<String, NodeRole>,
) -> String {
    let mut docs = Vec::new();
    for node in nodes {
        docs.push(generate_k8s_spec(node, roles.get(&node.id).copied()));
    }
    docs.join("\n---\n")
}

pub fn generate_fleet_cloudformation(nodes: &[NodeConfig]) -> String {
    let empty_roles = HashMap::new();
    generate_fleet_cloudformation_with_roles(nodes, &empty_roles)
}

pub fn generate_fleet_cloudformation_with_roles(
    nodes: &[NodeConfig],
    roles: &HashMap<String, NodeRole>,
) -> String {
    let mut out = String::from("AWSTemplateFormatVersion: '2010-09-09'\nDescription: CloudFormation Cluster Manifest for NeoNexus Fleet\nResources:\n");
    for node in nodes {
        let client = sanitize_k8s_slug(&node.node_type.to_string());
        let version = sanitize_image_tag(&node.runtime_version);
        let safe_title = sanitize_cfn_logical_id(&node.name);
        let safe_name = sanitize_k8s_slug(&node.name);
        let role_slug = roles
            .get(&node.id)
            .map(|r| r.slug().to_string())
            .unwrap_or_else(|| "none".to_string());
        let rpc_mapping = if node.rpc_port != 0 {
            format!(
                "\n            - ContainerPort: {}\n              HostPort: {}\n              Protocol: tcp",
                node.rpc_port, node.rpc_port
            )
        } else {
            String::new()
        };
        out.push_str(&format!(
            "  {safe_title}Task:\n    Type: AWS::ECS::TaskDefinition\n    Properties:\n      Family: neonexus-{safe_name}\n      NetworkMode: awsvpc\n      RequiresCompatibilities: [FARGATE, EC2]\n      Cpu: '1024'\n      Memory: '2048'\n      ContainerDefinitions:\n        - Name: {client}\n          Image: neonexus/{client}:{version}\n          Essential: true\n          PortMappings:\n            - ContainerPort: {p2p}\n              HostPort: {p2p}\n              Protocol: tcp{rpc_mapping}\n          Environment:\n            - Name: NEONEXUS_NODE_ID\n              Value: {id}\n            - Name: NEONEXUS_ROLE\n              Value: {role}\n",
            safe_title = safe_title,
            safe_name = safe_name,
            client = client,
            version = version,
            p2p = node.p2p_port,
            rpc_mapping = rpc_mapping,
            id = yaml_quote(&node.id),
            role = yaml_quote(&role_slug),
        ));
    }
    out
}

pub fn generate_fleet_terraform(nodes: &[NodeConfig]) -> String {
    let empty_roles = HashMap::new();
    generate_fleet_terraform_with_roles(nodes, &empty_roles)
}

pub fn generate_fleet_terraform_with_roles(
    nodes: &[NodeConfig],
    roles: &HashMap<String, NodeRole>,
) -> String {
    let mut out = String::from("# Terraform Fleet Cluster Manifest for NeoNexus\nterraform {\n  required_version = \">= 1.5.0\"\n  required_providers {\n    docker = {\n      source  = \"kreuzwerker/docker\"\n      version = \"~> 3.0\"\n    }\n  }\n}\n");
    for node in nodes {
        let client = sanitize_k8s_slug(&node.node_type.to_string());
        let version = sanitize_image_tag(&node.runtime_version);
        let safe_name = sanitize_hcl_ident(&node.name);
        let role_slug = roles
            .get(&node.id)
            .map(|r| r.slug().to_string())
            .unwrap_or_else(|| "none".to_string());
        let rpc_block = if node.rpc_port != 0 {
            format!(
                "\n  ports {{\n    internal = {}\n    external = {}\n  }}",
                node.rpc_port, node.rpc_port
            )
        } else {
            String::new()
        };
        out.push_str(&format!(
            "\nresource \"docker_volume\" \"{name}_data\" {{\n  name = \"neonexus_{name}_data\"\n}}\n\nresource \"docker_container\" \"{name}\" {{\n  name  = \"neonexus_{name}\"\n  image = \"neonexus/{client}:{version}\"\n  restart = \"unless-stopped\"\n  ports {{\n    internal = {p2p}\n    external = {p2p}\n  }}{rpc_block}\n  volumes {{\n    volume_name    = docker_volume.{name}_data.name\n    container_path = \"/data\"\n  }}\n  env = [\n    {env_id},\n    {env_role},\n    {env_network},\n  ]\n}}\n",
            name = safe_name,
            client = client,
            version = version,
            p2p = node.p2p_port,
            rpc_block = rpc_block,
            env_id = hcl_quote(&format!("NEONEXUS_NODE_ID={}", node.id)),
            env_role = hcl_quote(&format!("NEONEXUS_ROLE={role_slug}")),
            env_network = hcl_quote(&format!("NEONEXUS_NETWORK={}", node.network)),
        ));
    }
    out
}
