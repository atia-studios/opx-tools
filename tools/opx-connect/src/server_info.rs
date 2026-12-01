use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ServerInfo {
    pub hostname: Option<String>,
    pub os_name: Option<String>,
    pub os_version: Option<String>,
    pub architecture: Option<String>,
    pub logical_cpu_cores: Option<u32>,
    pub memory_total_bytes: Option<u64>,
    pub root_filesystem_total_bytes: Option<u64>,
    pub root_filesystem_available_bytes: Option<u64>,
    pub authenticated_username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retrieved_at: Option<String>,
}

impl ServerInfo {
    pub fn value(&self) -> Value {
        json!({
            "hostname": self.hostname,
            "os_name": self.os_name,
            "os_version": self.os_version,
            "architecture": self.architecture,
            "logical_cpu_cores": self.logical_cpu_cores,
            "memory_total_bytes": self.memory_total_bytes,
            "root_filesystem_total_bytes": self.root_filesystem_total_bytes,
            "root_filesystem_available_bytes": self.root_filesystem_available_bytes,
            "authenticated_username": self.authenticated_username,
        })
    }
}

pub fn parse(output: &[u8]) -> Result<ServerInfo, ()> {
    if output.len() > 65_536 || !output.starts_with(b"OPX1\n") {
        return Err(());
    }
    let body = std::str::from_utf8(&output[5..]).map_err(|_| ())?;
    let mut info = ServerInfo::default();
    for line in body.lines().take(32) {
        let Some((key, value)) = line.split_once('\t') else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() || value.len() > 4096 || value.chars().any(char::is_control) {
            continue;
        }
        match key {
            "hostname" => info.hostname = Some(sanitize(value)),
            "os_name" => info.os_name = Some(sanitize(value)),
            "os_version" => info.os_version = Some(sanitize(value)),
            "architecture" => info.architecture = Some(sanitize(value)),
            "cpu_cores" => info.logical_cpu_cores = value.parse().ok().filter(|n: &u32| *n > 0),
            "memory_kib" => info.memory_total_bytes = kib_to_bytes(value),
            "root_total_kib" => info.root_filesystem_total_bytes = kib_to_bytes(value),
            "root_available_kib" => info.root_filesystem_available_bytes = kib_to_bytes(value),
            "username" => info.authenticated_username = Some(sanitize(value)),
            _ => {}
        }
    }
    if info.hostname.is_none() || info.authenticated_username.is_none() {
        return Err(());
    }
    Ok(info)
}

fn kib_to_bytes(value: &str) -> Option<u64> {
    value.parse::<u64>().ok()?.checked_mul(1024)
}

pub fn sanitize(value: &str) -> String {
    value
        .chars()
        .filter(|ch| !ch.is_control())
        .take(256)
        .collect()
}

pub fn display(value: &Option<String>) -> &str {
    value.as_deref().unwrap_or("Unavailable")
}

pub fn format_bytes(bytes: Option<u64>) -> String {
    let Some(bytes) = bytes else {
        return "Unavailable".into();
    };
    let gib = bytes as f64 / 1_073_741_824.0;
    if gib >= 1.0 {
        format!("{gib:.1} GB")
    } else {
        format!("{:.0} MB", bytes as f64 / 1_048_576.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_expected_values_and_bytes() {
        let info = parse(b"OPX1\nhostname\tcloud-01\nos_name\tUbuntu\nos_version\t24.04\narchitecture\tx86_64\ncpu_cores\t4\nmemory_kib\t8388608\nroot_total_kib\t78125000\nroot_available_kib\t74218750\nusername\troot\n").unwrap();
        assert_eq!(info.memory_total_bytes, Some(8_589_934_592));
        assert_eq!(info.logical_cpu_cores, Some(4));
        assert_eq!(info.hostname.as_deref(), Some("cloud-01"));
    }

    #[test]
    fn malformed_optional_data_is_unavailable_and_controls_cannot_escape() {
        let info = parse(b"OPX1\nhostname\tcloud\nusername\troot\ncpu_cores\tnot-a-number\nos_name\tbad\x1b[31m\n").unwrap();
        assert_eq!(info.logical_cpu_cores, None);
        assert_eq!(info.os_name, None);
        assert!(parse(b"OPX1\nhostname\tcloud\n").is_err());
        assert_eq!(sanitize("a\x1b[2Jb"), "a[2Jb");
    }
}
