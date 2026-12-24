use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    thread,
    time::Duration,
};

use anyhow::Result;

use super::{probe_rpc_endpoint, RpcHealthStatus};

#[test]
fn rpc_health_reports_healthy_node() -> Result<()> {
    let endpoint = spawn_rpc_server(ServerMode::Healthy)?;

    let report = probe_rpc_endpoint(&endpoint, Duration::from_secs(1));

    assert_eq!(report.status, RpcHealthStatus::Healthy);
    assert_eq!(report.block_count, Some(42));
    assert!(matches!(report.version.as_deref(), Some("neo-rs-test")));
    Ok(())
}

#[test]
fn rpc_health_reports_degraded_node() -> Result<()> {
    let endpoint = spawn_rpc_server(ServerMode::BlockCountError)?;

    let report = probe_rpc_endpoint(&endpoint, Duration::from_secs(1));

    assert_eq!(report.status, RpcHealthStatus::Degraded);
    assert!(report.version.is_some());
    assert!(report.block_count.is_none());
    Ok(())
}

#[test]
fn rpc_health_reports_unreachable_endpoint() {
    let report = probe_rpc_endpoint("127.0.0.1:1", Duration::from_millis(80));

    assert_eq!(report.status, RpcHealthStatus::Unreachable);
    assert_eq!(report.endpoint, "http://127.0.0.1:1");
    assert!(report.methods.iter().all(|method| !method.ok));
}

#[test]
fn rpc_health_does_not_publish_partial_results() -> Result<()> {
    for status in [
        "201 Created",
        "206 Partial Content",
        "307 Temporary Redirect",
        "308 Permanent Redirect",
        "200 OK\r\nContent-Range: bytes 0-12/13",
    ] {
        let endpoint = spawn_rpc_server(ServerMode::Status(status))?;
        let report = probe_rpc_endpoint(&endpoint, Duration::from_secs(1));
        assert_eq!(report.status, RpcHealthStatus::Unreachable);
        assert!(report.version.is_none() && report.block_count.is_none());
    }
    Ok(())
}

#[test]
fn rpc_health_never_follows_an_alternate_origin() -> Result<()> {
    for status in ["301 Found", "302 Found", "303 See Other"] {
        let endpoint = spawn_rpc_server(ServerMode::Redirect(status))?;
        let report = probe_rpc_endpoint(&endpoint, Duration::from_secs(1));
        assert_eq!(report.status, RpcHealthStatus::Unreachable, "{status}");
    }
    Ok(())
}

#[test]
fn rpc_health_rejects_explicit_envelope_conflicts_but_accepts_legacy_replies() -> Result<()> {
    use serde_json::json;

    for (mut head, expected) in [
        (json!({}), RpcHealthStatus::Healthy),
        (json!({"id":"unrelated"}), RpcHealthStatus::Unreachable),
        (json!({"id":null}), RpcHealthStatus::Unreachable),
        (json!({"jsonrpc":"1.0"}), RpcHealthStatus::Unreachable),
    ] {
        let mut version = head.clone();
        version["result"] = json!({"useragent":"neo-rs/0.122"});
        head["result"] = json!(42);
        let report = probe_replies(crate::types::ChainFamily::NeoN3, version, head)?;
        assert_eq!(report.status, expected);
    }
    Ok(())
}

fn probe_replies(
    family: crate::types::ChainFamily,
    version: serde_json::Value,
    head: serde_json::Value,
) -> Result<super::RpcHealthReport> {
    let endpoint = spawn_rpc_server(ServerMode::Pair(version.to_string(), head.to_string()))?;
    Ok(super::probe_rpc_endpoint_for(
        family,
        &endpoint,
        Duration::from_secs(2),
    ))
}

#[test]
fn rpc_health_validates_each_method_before_reporting_success() -> Result<()> {
    use crate::types::ChainFamily::{NeoN3, NeoX};
    use serde_json::json;
    for (family, version, count) in [
        (NeoN3, json!({"useragent": "neo-rs/0.122"}), json!("11")),
        (NeoX, json!("Geth/v1.13/linux-amd64"), json!("0XA")),
    ] {
        for bad in [
            json!(null),
            json!(""),
            json!([]),
            json!({}),
            json!(true),
            json!(-1),
            json!(0),
            json!(u64::MAX),
            json!("  "),
        ] {
            let report = probe_replies(family, json!({"result":bad}), json!({"result":bad}))?;
            assert_eq!(
                report.status,
                RpcHealthStatus::Unreachable,
                "{family:?} {bad}"
            );
            assert!(report.methods.iter().all(|m| !m.ok));

            let report = probe_replies(family, json!({"result":version}), json!({"result":bad}))?;
            assert_eq!(report.status, RpcHealthStatus::Degraded, "{family:?} {bad}");
            assert!(report.methods[0].ok && !report.methods[1].ok);
            assert_eq!(report.block_count, None);
        }
        let no_version = probe_replies(family, json!({"result":42}), json!({"result":count}))?;
        assert_eq!(no_version.status, RpcHealthStatus::Degraded);
        assert!(!no_version.methods[0].ok && no_version.methods[1].ok);
        let report = probe_replies(family, json!({"result":version}), json!({"result":count}))?;
        assert_eq!(report.status, RpcHealthStatus::Healthy);
        assert_eq!(report.block_count, Some(11));
    }
    let protocol = probe_replies(
        NeoN3,
        json!({"result":{"protocol":{"network":894710606}}}),
        json!({"result":1}),
    )?;
    assert_eq!(protocol.status, RpcHealthStatus::Healthy);
    assert!(protocol.version.is_none());
    Ok(())
}

#[test]
fn rpc_health_exposes_only_software_labels_and_controlled_method_details() -> Result<()> {
    use crate::types::ChainFamily::NeoN3;
    use serde_json::json;
    for version in [
        json!({"result":{"unknown":{"message":"fixture-private"}}}),
        json!({"result":{"useragent":"token=fixture-private"}}),
        json!({"result":{"useragent":"neo-rs/1\nfixture-private"}}),
        json!({"result":{"useragent":"fixture-private.internal"}}),
        json!({"result":{"useragent":"http://fixture-private/endpoint"}}),
        json!({"result":{"useragent":"Bearer fixture-private"}}),
        json!({"result":{"useragent":"10.1.2.3:10332"}}),
        json!({"result":{"useragent":"fixture-private".repeat(350)}}),
        json!({"error":{"code":-32603,"message":"fixture-private","data":{"token":"fixture-private"}}}),
    ] {
        let report = probe_replies(
            NeoN3,
            version,
            json!({"result":{"token":"fixture-private"}}),
        )?;
        for text in [report.to_cli_text(), serde_json::to_string(&report)?] {
            assert!(!text.contains("fixture-private") && !text.contains("10.1.2.3"));
            assert!(text.len() < 1024);
        }
        assert!(report.version.is_none());
        assert_eq!(report.status, RpcHealthStatus::Unreachable);
    }
    let report = probe_replies(
        NeoN3,
        json!({"result":{"useragent":"/NEO:3.8.0/","host":"fixture-private.internal"}}),
        json!({"result":11}),
    )?;
    assert_eq!(report.version.as_deref(), Some("/NEO:3.8.0/"));
    assert!(!report.to_cli_text().contains("fixture-private"));
    Ok(())
}

#[test]
fn rpc_health_cli_omits_private_endpoint_components_even_on_failure() -> Result<()> {
    use crate::cli::{action_from_args, CliAction};

    for option in ["--rpc-health", "--rpc-health-json"] {
        for suffix in [
            "/fixture-private",
            "?label=fixture-private",
            "#fixture-private",
            "/fixture-private?key=fixture-private#fixture-private",
        ] {
            for (mode, expected) in [
                (ServerMode::Healthy, 0),
                (ServerMode::Status("503 Service Unavailable"), 1),
            ] {
                let endpoint = format!("{}{suffix}", spawn_rpc_server(mode)?);
                let action = action_from_args(["neo-nexus", option, endpoint.as_str()])?;
                let CliAction::PrintWithExitCode { text, exit_code } = action else {
                    anyhow::bail!("expected a CLI health report");
                };
                assert_eq!(exit_code, expected);
                assert!(!text.contains("fixture-private"));
                assert!(text.contains(crate::redaction::REDACTED_VALUE));
            }
        }
    }
    Ok(())
}

#[test]
fn rpc_health_limits_complete_bodies_without_losing_the_other_method() -> Result<()> {
    let limit = 2 * 1024 * 1024;
    for size in [limit, limit + 1] {
        let mut body = r#"{"result":{"useragent":"neo-rs-test"}}"#.to_owned();
        body.push_str(&" ".repeat(size - body.len()));
        let endpoint = spawn_rpc_server(ServerMode::Pair(body, r#"{"result":42}"#.into()))?;
        let report = probe_rpc_endpoint(&endpoint, Duration::from_secs(3));
        assert_eq!(report.methods[0].ok, size == limit);
        assert_eq!(report.block_count, Some(42));
    }
    Ok(())
}

#[test]
fn rpc_health_uses_one_deadline_across_slow_chunks_and_methods() -> Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let worker = thread::spawn(move || -> Result<bool> {
        let (mut first, _) = listener.accept()?;
        read_http_request(&mut first)?;
        let body = br#"{"result":{"useragent":"neo-rs-test"}}"#;
        write!(
            first,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )?;
        for chunk in body.chunks(4) {
            if first.write_all(chunk).is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(75));
        }
        let (mut next, _) = listener.accept()?;
        // An empty connection from the test lets the worker finish even if
        // the probe correctly skipped the second method.
        if read_http_request(&mut next)?.is_empty() {
            return Ok(false);
        }
        let _ = next.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Length: 13\r\nConnection: close\r\n\r\n{\"result\":42}",
        );
        Ok(true)
    });
    let report = probe_rpc_endpoint(&address.to_string(), Duration::from_millis(400));
    let _ = std::net::TcpStream::connect(address);
    assert!(!worker.join().unwrap()?);
    assert_eq!(report.status, RpcHealthStatus::Unreachable);
    Ok(())
}

#[test]
fn only_explicit_http_backpressure_skips_the_second_probe_method() -> Result<()> {
    for (status, paused) in [
        ("429 Too Many Requests", true),
        ("429 Too Many Requests\r\nRetry-After: 5", true),
        ("429 Too Many Requests\r\nContent-Range: bytes 0-5/20", true),
        ("503 Service Unavailable\r\nRetry-After: 5", true),
        ("503 Service Unavailable\r\nRetry-After: 0", false),
        ("503 Service Unavailable", false),
    ] {
        let endpoint = spawn_rpc_server(ServerMode::VersionStatus(status))?;
        let report = probe_rpc_endpoint(&endpoint, Duration::from_secs(1));
        assert_eq!(report.methods.len(), 2);
        assert!(!report.methods[0].ok);
        assert_eq!(report.methods[1].detail.contains("skipped"), paused);
        assert_eq!(report.block_count, (!paused).then_some(42));
        if paused {
            // Release the fixture's unused second accept.
            let _ = std::net::TcpStream::connect(endpoint.trim_start_matches("http://"));
        }
    }
    let report = probe_replies(
        crate::types::ChainFamily::NeoN3,
        serde_json::json!({"error":{"code":-32001}}),
        serde_json::json!({"result":42}),
    )?;
    assert_eq!(report.block_count, Some(42));
    Ok(())
}

enum ServerMode {
    VersionStatus(&'static str),
    Pair(String, String),
    Healthy,
    BlockCountError,
    Status(&'static str),
    Redirect(&'static str),
}

fn spawn_rpc_server(mode: ServerMode) -> Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    thread::spawn(move || {
        for _ in 0..2 {
            let Ok((mut stream, _peer)) = listener.accept() else {
                return;
            };
            let Ok(request) = read_http_request(&mut stream) else {
                return;
            };
            let body = if let ServerMode::Pair(version, head) = &mode {
                if request.contains("getversion") || request.contains("web3_clientVersion") {
                    version.clone()
                } else {
                    head.clone()
                }
            } else if request.contains("getversion") {
                r#"{"jsonrpc":"2.0","id":"neonexus-health","result":{"useragent":"neo-rs-test"}}"#
                    .to_string()
            } else if matches!(mode, ServerMode::BlockCountError) {
                r#"{"jsonrpc":"2.0","id":"neonexus-health","error":{"code":-1,"message":"not ready"}}"#
                    .to_string()
            } else {
                r#"{"jsonrpc":"2.0","id":"neonexus-health","result":42}"#.to_string()
            };
            let redirect;
            let status = match mode {
                ServerMode::Status(status) => status,
                ServerMode::VersionStatus(status) if request.contains("getversion") => status,
                ServerMode::Redirect(status) if !request.contains(" /alternate ") => {
                    redirect = format!("{status}\r\nLocation: /alternate");
                    &redirect
                }
                _ => "200 OK",
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    Ok(format!("http://{address}"))
}

fn read_http_request(stream: &mut std::net::TcpStream) -> Result<String> {
    let mut reader = BufReader::new(stream);
    let mut request = String::new();
    let mut content_length = 0_usize;
    loop {
        let mut line = String::new();
        let bytes = reader.read_line(&mut line)?;
        if bytes == 0 {
            break;
        }
        if let Some(length) = line
            .strip_prefix("Content-Length:")
            .or_else(|| line.strip_prefix("content-length:"))
            .and_then(|value| value.trim().parse::<usize>().ok())
        {
            content_length = length;
        }
        request.push_str(&line);
        if line == "\r\n" {
            break;
        }
    }

    if content_length > 0 {
        let mut body = vec![0_u8; content_length];
        std::io::Read::read_exact(&mut reader, &mut body)?;
        request.push_str(&String::from_utf8_lossy(&body));
    }

    Ok(request)
}
