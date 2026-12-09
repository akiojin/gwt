//! Port management utilities.
//!
//! Provides port availability checks and an allocator for finding free host
//! ports when running Docker containers.

use std::net::TcpListener;

use serde_yaml::Value;
use tracing::debug;

/// A mapping between a host port and a container port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortMapping {
    /// Port on the host machine.
    pub host_port: u16,
    /// Port inside the container.
    pub container_port: u16,
    /// Protocol (e.g. "tcp", "udp").
    pub protocol: String,
}

impl PortMapping {
    pub fn tcp(host: u16, container: u16) -> Self {
        Self {
            host_port: host,
            container_port: container,
            protocol: "tcp".to_string(),
        }
    }
}

/// Check whether a host port is free to publish.
///
/// Docker publishes on the wildcard address, and on macOS a loopback bind
/// succeeds while another process listens on the wildcard, so both must bind.
pub fn check_port_available(port: u16) -> bool {
    TcpListener::bind(("0.0.0.0", port)).is_ok() && TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// A Compose host port published as `${VARIABLE:-default}`: the only form
/// that can be moved to another host port without editing the Compose file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VariableHostPort {
    pub service: String,
    pub variable: String,
    pub default_port: u16,
    pub container_port: u16,
}

/// Collect the variable host ports that `compose up <service>` publishes:
/// those of the service and of everything it depends on, across all files.
pub(crate) fn variable_host_ports(
    compose_contents: &[String],
    service: &str,
) -> Vec<VariableHostPort> {
    let documents: Vec<Value> = compose_contents
        .iter()
        .filter_map(|content| serde_yaml::from_str(content).ok())
        .collect();
    let definitions = |name: &str| -> Vec<&Value> {
        documents
            .iter()
            .filter_map(|document| document.get("services")?.get(name))
            .collect()
    };

    let mut started = vec![service.to_string()];
    let mut index = 0;
    while index < started.len() {
        for definition in definitions(&started[index].clone()) {
            for dependency in crate::compose::extract_depends_on(definition) {
                if !started.contains(&dependency) {
                    started.push(dependency);
                }
            }
        }
        index += 1;
    }

    let mut ports = Vec::new();
    for name in &started {
        for definition in definitions(name) {
            let entries = definition.get("ports").and_then(Value::as_sequence);
            for entry in entries.into_iter().flatten() {
                let Some((variable, default_port, container_port)) = parse_variable_port(entry)
                else {
                    continue;
                };
                let port = VariableHostPort {
                    service: name.clone(),
                    variable,
                    default_port,
                    container_port,
                };
                if !ports.contains(&port) {
                    ports.push(port);
                }
            }
        }
    }
    // One value cannot satisfy several mappings that share a variable.
    let shared = |variable: &str| {
        ports
            .iter()
            .filter(|port| port.variable == variable)
            .count()
            > 1
    };
    ports
        .iter()
        .filter(|port| !shared(&port.variable))
        .cloned()
        .collect()
}

fn parse_variable_port(entry: &Value) -> Option<(String, u16, u16)> {
    let (published, target) = match entry {
        Value::String(raw) => {
            let raw = raw.split_once('/').map_or(raw.as_str(), |(ports, _)| ports);
            let mut segments = split_outside_braces(raw);
            let target = segments.pop()?;
            (segments.pop()?.to_string(), target.to_string())
        }
        Value::Mapping(_) => {
            let target = match entry.get("target")? {
                Value::Number(number) => number.to_string(),
                Value::String(raw) => raw.clone(),
                _ => return None,
            };
            (entry.get("published")?.as_str()?.to_string(), target)
        }
        _ => return None,
    };
    let expression = published.strip_prefix("${")?.strip_suffix('}')?;
    let (variable, default_port) = expression
        .split_once(":-")
        .or_else(|| expression.split_once('-'))?;
    let is_name = !variable.is_empty()
        && variable
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_');
    is_name.then_some(())?;
    Some((
        variable.to_string(),
        default_port.parse().ok()?,
        target.parse().ok()?,
    ))
}

/// Split a short-syntax port on `:` while keeping `${VAR:-default}` whole.
fn split_outside_braces(raw: &str) -> Vec<&str> {
    let mut segments = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (index, ch) in raw.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ':' if depth == 0 => {
                segments.push(&raw[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    segments.push(&raw[start..]);
    segments
}

/// Allocator that finds available host ports in a configurable range.
#[derive(Debug, Clone)]
pub struct PortAllocator {
    range_start: u16,
    range_end: u16,
}

impl Default for PortAllocator {
    fn default() -> Self {
        Self::new()
    }
}

const DEFAULT_RANGE_START: u16 = 10000;
const DEFAULT_RANGE_END: u16 = 65535;
const MAX_SEARCH_ATTEMPTS: u16 = 100;

impl PortAllocator {
    /// Create an allocator with the default range (10000-65535).
    pub fn new() -> Self {
        Self {
            range_start: DEFAULT_RANGE_START,
            range_end: DEFAULT_RANGE_END,
        }
    }

    /// Create an allocator with a custom range.
    pub fn with_range(start: u16, end: u16) -> Self {
        Self {
            range_start: start,
            range_end: end,
        }
    }

    /// Find an available port starting from `base_port`.
    ///
    /// Searches incrementally within the configured range, up to
    /// `MAX_SEARCH_ATTEMPTS` tries.
    pub fn find_available(&self, base_port: u16) -> Option<u16> {
        let start = base_port.max(self.range_start);
        for offset in 0..MAX_SEARCH_ATTEMPTS {
            let port = start.saturating_add(offset);
            if port > self.range_end {
                break;
            }
            if check_port_available(port) {
                debug!(category = "docker", port = port, "found available port");
                return Some(port);
            }
        }
        debug!(
            category = "docker",
            base_port = base_port,
            "no available port found"
        );
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_mapping_tcp() {
        let pm = PortMapping::tcp(8080, 80);
        assert_eq!(pm.host_port, 8080);
        assert_eq!(pm.container_port, 80);
        assert_eq!(pm.protocol, "tcp");
    }

    #[test]
    fn check_port_available_ephemeral() {
        // Port 0 asks the OS for any available port — should succeed.
        assert!(check_port_available(0));
    }

    #[test]
    fn check_port_in_use() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(!check_port_available(port));
        drop(listener);
    }

    #[test]
    fn check_port_in_use_on_wildcard_address() {
        let listener = TcpListener::bind("0.0.0.0:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(!check_port_available(port));
    }

    #[test]
    fn variable_host_ports_cover_the_service_and_its_dependencies() {
        let base = r#"
services:
  app:
    depends_on: [db]
    ports:
      - ${APP_PORT:-3000}:3000
      - "127.0.0.1:${DEBUG_PORT-9229}:9229/tcp"
      - 8080:80
      - ${SHARED:-7000}:7000
      - ${SHARED:-7001}:7001
  db:
    ports:
      - target: 5432
        published: "${DB_PORT:-5432}"
  unrelated:
    ports:
      - ${OTHER_PORT:-6080}:6080
"#;
        let duplicate = "services:\n  app:\n    ports:\n      - ${APP_PORT:-3000}:3000\n";

        let ports = variable_host_ports(&[base.to_string(), duplicate.to_string()], "app");

        let summary: Vec<_> = ports
            .iter()
            .map(|port| {
                (
                    port.service.as_str(),
                    port.variable.as_str(),
                    port.default_port,
                    port.container_port,
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                ("app", "APP_PORT", 3000, 3000),
                ("app", "DEBUG_PORT", 9229, 9229),
                ("db", "DB_PORT", 5432, 5432),
            ]
        );
    }

    #[test]
    fn find_available_in_default_range() {
        let alloc = PortAllocator::new();
        let port = alloc.find_available(10000);
        assert!(port.is_some());
        assert!(port.unwrap() >= 10000);
    }

    #[test]
    fn find_available_in_custom_range() {
        let alloc = PortAllocator::with_range(30000, 30100);
        let port = alloc.find_available(30000);
        assert!(port.is_some());
        let p = port.unwrap();
        assert!((30000..=30100).contains(&p));
    }

    #[test]
    fn default_allocator() {
        let alloc = PortAllocator::default();
        assert_eq!(alloc.range_start, DEFAULT_RANGE_START);
        assert_eq!(alloc.range_end, DEFAULT_RANGE_END);
    }
}
