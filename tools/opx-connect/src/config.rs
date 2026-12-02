use crate::{connectivity::ServerDetails, server_info::ServerInfo, ssh::HostKey};
use crate::{
    error::{Error, Result},
    paths,
};
use fs2::FileExt;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    schema_version: u32,
    pub background_manager: Manager,
    connection_defaults: Defaults,
    updates: Updates,
    logging: Logging,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manager {
    pub auto_start: bool,
    pub paused: bool,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Defaults {
    auto_connect: bool,
    auto_reconnect: bool,
    keepalive_seconds: u32,
    reconnect_initial_seconds: u32,
    reconnect_max_seconds: u32,
    prolonged_failure_after_seconds: u32,
    prolonged_failure_retry_seconds: u32,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Updates {
    check_enabled: bool,
    require_approval: bool,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Logging {
    level: Level,
    max_file_size_bytes: u64,
    max_rotated_files: u32,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registry {
    schema_version: u32,
    pub servers: Vec<Profile>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub id: uuid::Uuid,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    #[serde(default = "default_auth")]
    pub authentication: Auth,
    #[serde(default)]
    pub connection: Connection,
    #[serde(default, skip_serializing_if = "Verification::is_empty")]
    pub verification: Verification,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_info: Option<ServerInfo>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Auth {
    SshKey {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        identity_file: Option<PathBuf>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        identity: Option<IdentityReference>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdentityReference {
    pub identity_id: uuid::Uuid,
    pub identity_file: PathBuf,
    pub public_key_file: PathBuf,
    pub public_key_fingerprint: String,
    pub algorithm: String,
    #[serde(default)]
    pub key_comment: String,
    #[serde(default)]
    pub available_through_agent: bool,
    #[serde(default)]
    pub managed_by_opx: bool,
}

impl Auth {
    pub fn selected_identity_file(&self) -> Option<&Path> {
        match self {
            Self::SshKey {
                identity_file,
                identity,
            } => identity
                .as_ref()
                .map(|value| value.identity_file.as_path())
                .or(identity_file.as_deref()),
        }
    }

    pub fn validate_selected_identity(&self) -> Result<()> {
        if let Self::SshKey {
            identity: Some(reference),
            ..
        } = self
        {
            crate::keys::validate_reference(reference)?;
        }
        Ok(())
    }
}

fn default_auth() -> Auth {
    Auth::SshKey {
        identity_file: None,
        identity: None,
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    #[serde(default)]
    pub auto_connect: bool,
    #[serde(default = "default_auto_reconnect")]
    pub auto_reconnect: bool,
    #[serde(default = "default_keepalive")]
    pub keepalive_seconds: u32,
}
fn default_auto_reconnect() -> bool {
    true
}
fn default_keepalive() -> u32 {
    30
}
impl Default for Connection {
    fn default() -> Self {
        Self {
            auto_connect: false,
            auto_reconnect: true,
            keepalive_seconds: 30,
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Verification {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub last_attempt_at: Option<String>,
    #[serde(default)]
    pub last_success_at: Option<String>,
    #[serde(default)]
    pub host_key_type: Option<String>,
    #[serde(default)]
    pub host_key_fingerprint: Option<String>,
}
impl Verification {
    fn is_empty(value: &Self) -> bool {
        value.status.is_empty()
            && value.last_attempt_at.is_none()
            && value.last_success_at.is_none()
            && value.host_key_type.is_none()
            && value.host_key_fingerprint.is_none()
    }
}
impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: 1,
            background_manager: Manager {
                auto_start: true,
                paused: false,
            },
            connection_defaults: Defaults {
                auto_connect: false,
                auto_reconnect: true,
                keepalive_seconds: 30,
                reconnect_initial_seconds: 1,
                reconnect_max_seconds: 60,
                prolonged_failure_after_seconds: 600,
                prolonged_failure_retry_seconds: 300,
            },
            updates: Updates {
                check_enabled: true,
                require_approval: true,
            },
            logging: Logging {
                level: Level::Info,
                max_file_size_bytes: 1048576,
                max_rotated_files: 3,
            },
        }
    }
}

fn publish(dir: &Path, name: &str, value: &impl Serialize) -> Result<()> {
    let dst = dir.join(name);
    if paths::inspect(&dst, false)? {
        return Ok(());
    }
    let mut tmp = paths::private_temp(dir)?;
    serde_json::to_writer_pretty(&mut tmp, value)
        .map_err(|_| Error(3, "CONFIG_WRITE", "Could not write configuration.", None))?;
    writeln!(tmp)?;
    tmp.as_file().sync_all()?;
    match tmp.persist_noclobber(dst) {
        Ok(_) => Ok(()),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e.error.into()),
    }
}
pub fn init(root: &Path) -> Result<()> {
    paths::directory(root)?;
    for name in ["bin", "config", "runtime", "logs"] {
        paths::directory(&root.join(name))?
    }
    let dir = root.join("config");
    publish(&dir, "connect.json", &Config::default())?;
    publish(
        &dir,
        "servers.json",
        &Registry {
            schema_version: 1,
            servers: vec![],
        },
    )?;
    load(root)?;
    Ok(())
}
fn read<T: DeserializeOwned>(dir: &Path, name: &str) -> Result<T> {
    let p = dir.join(name);
    if !paths::inspect(&p, false)? {
        return Err(Error::MISSING);
    }
    let mut buf = Vec::new();
    File::open(p)?.read_to_end(&mut buf)?;
    #[derive(Deserialize)]
    struct Header {
        schema_version: u64,
    }
    let h: Header = serde_json::from_slice(&buf).map_err(|_| Error::INVALID)?;
    if h.schema_version != 1 {
        return Err(Error::VERSION);
    }
    serde_json::from_slice(&buf).map_err(|_| Error::INVALID)
}
pub fn load(root: &Path) -> Result<(Config, Registry)> {
    let dir = paths::config_dir(root)?;
    Ok((read(&dir, "connect.json")?, read(&dir, "servers.json")?))
}

pub fn set_manager_paused(root: &Path, paused: bool) -> Result<()> {
    update_manager_config(root, |manager| manager.paused = paused)
}

pub fn set_manager_auto_start(root: &Path, auto_start: bool) -> Result<()> {
    update_manager_config(root, |manager| manager.auto_start = auto_start)
}

fn update_manager_config(root: &Path, update: impl FnOnce(&mut Manager)) -> Result<()> {
    let dir = paths::config_dir(root)?;
    let lock_path = dir.join("connect.lock");
    let lock = match paths::create_private_file(&lock_path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if !paths::inspect(&lock_path, false)? {
                return Err(Error::ACCESS);
            }
            OpenOptions::new().read(true).write(true).open(lock_path)?
        }
        Err(error) => return Err(error.into()),
    };
    FileExt::lock_exclusive(&lock).map_err(|_| {
        Error(
            3,
            "CONFIG_LOCK_FAILED",
            "Could not lock OPX Connect configuration.",
            None,
        )
    })?;
    let mut config: Config = read(&dir, "connect.json")?;
    update(&mut config.background_manager);
    let mut temporary = paths::private_temp(&dir)?;
    serde_json::to_writer_pretty(&mut temporary, &config)
        .map_err(|_| Error(3, "CONFIG_WRITE", "Could not write manager settings.", None))?;
    writeln!(temporary)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(dir.join("connect.json"))
        .map_err(|error| Error::from(error.error))?;
    Ok(())
}

impl Profile {
    pub fn details(&self) -> ServerDetails {
        ServerDetails {
            name: self.name.clone(),
            host: self.host.clone(),
            username: self.username.clone(),
            port: self.port,
        }
    }

    pub fn verified(details: &ServerDetails, mut info: ServerInfo, key: &HostKey) -> Self {
        let timestamp = now_timestamp();
        info.retrieved_at = Some(timestamp.clone());
        Self {
            id: uuid::Uuid::new_v4(),
            name: details.name.clone(),
            host: details.host.clone(),
            port: details.port,
            username: details.username.clone(),
            authentication: default_auth(),
            connection: Connection::default(),
            verification: Verification {
                status: "verified".into(),
                last_attempt_at: Some(timestamp.clone()),
                last_success_at: Some(timestamp),
                host_key_type: Some(key.key_type.clone()),
                host_key_fingerprint: Some(key.fingerprint.clone()),
            },
            server_info: Some(info),
        }
    }
}

fn lock_registry(dir: &Path) -> Result<File> {
    let path = dir.join("servers.lock");
    if !paths::inspect(&path, false)? {
        match paths::create_private_file(&path) {
            Ok(file) => file.sync_all()?,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    if !paths::inspect(&path, false)? {
        return Err(Error::ACCESS);
    }
    let file = OpenOptions::new().read(true).write(true).open(path)?;
    FileExt::lock_exclusive(&file).map_err(|_| {
        Error(
            3,
            "REGISTRY_LOCK_FAILED",
            "Could not lock the server registry.",
            None,
        )
    })?;
    Ok(file)
}

fn write_registry(dir: &Path, registry: &Registry) -> Result<()> {
    let destination = dir.join("servers.json");
    if !paths::inspect(&destination, false)? {
        return Err(Error::ACCESS);
    }
    let mut temporary = paths::private_temp(dir)?;
    serde_json::to_writer_pretty(&mut temporary, registry).map_err(|_| {
        Error(
            3,
            "CONFIG_WRITE",
            "Could not write the server registry.",
            None,
        )
    })?;
    writeln!(temporary)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(&destination)
        .map_err(|error| Error::from(error.error))?;
    if let Ok(directory) = File::open(dir) {
        directory.sync_all()?;
    }
    Ok(())
}

pub fn update_registry<T>(
    root: &Path,
    update: impl FnOnce(&mut Registry) -> Result<T>,
) -> Result<T> {
    let dir = paths::config_dir(root)?;
    let _lock = lock_registry(&dir)?;
    let mut registry = read(&dir, "servers.json")?;
    let result = update(&mut registry)?;
    write_registry(&dir, &registry)?;
    Ok(result)
}

pub fn save_profile(root: &Path, profile: Profile) -> Result<()> {
    crate::connectivity::validate(&profile.details()).map_err(Error::from)?;
    update_registry(root, |registry| {
        if let Some(existing) = registry.servers.iter().find(|saved| saved.id == profile.id) {
            if existing == &profile {
                return Ok(());
            }
            return Err(Error(
                24,
                "REGISTRY_CONFLICT",
                "A different server profile already uses this UUID.",
                None,
            ));
        }
        let endpoint = normalized_endpoint(&profile.host, profile.port, &profile.username);
        if let Some(existing) = registry
            .servers
            .iter()
            .find(|saved| normalized_endpoint(&saved.host, saved.port, &saved.username) == endpoint)
        {
            return Err(Error(
                24,
                "REGISTRY_CONFLICT",
                "This server endpoint is already registered.",
                Some(serde_json::json!({"id":existing.id,"name":existing.name})),
            ));
        }
        registry.servers.push(profile);
        Ok(())
    })
}

pub fn replace_profile(root: &Path, expected: &Profile, mut replacement: Profile) -> Result<()> {
    if replacement.id != expected.id {
        return Err(Error(
            24,
            "REGISTRY_CONFLICT",
            "A server profile UUID cannot be changed.",
            None,
        ));
    }
    crate::connectivity::validate(&replacement.details()).map_err(Error::from)?;
    update_registry(root, |registry| {
        let Some(index) = registry
            .servers
            .iter()
            .position(|profile| profile.id == expected.id)
        else {
            return Err(Error(
                24,
                "REGISTRY_CONFLICT",
                "The server profile was removed by another process.",
                None,
            ));
        };
        if registry.servers[index] != *expected {
            return Err(Error(
                24,
                "REGISTRY_CONFLICT",
                "The server profile changed in another process. Reload it before saving.",
                None,
            ));
        }
        if replacement.verification.status.is_empty() {
            replacement.verification = expected.verification.clone();
        }
        if replacement.server_info.is_none() {
            replacement.server_info = expected.server_info.clone();
        }
        if registry
            .servers
            .iter()
            .enumerate()
            .any(|(other_index, profile)| {
                other_index != index
                    && normalized_endpoint(&profile.host, profile.port, &profile.username)
                        == normalized_endpoint(
                            &replacement.host,
                            replacement.port,
                            &replacement.username,
                        )
            })
        {
            return Err(Error(
                24,
                "REGISTRY_CONFLICT",
                "Another server profile already uses this host, port and username.",
                None,
            ));
        }
        registry.servers[index] = replacement;
        Ok(())
    })
}

pub fn remove_profile(root: &Path, expected: &Profile) -> Result<()> {
    update_registry(root, |registry| {
        let Some(index) = registry
            .servers
            .iter()
            .position(|profile| profile.id == expected.id)
        else {
            return Err(Error(
                24,
                "REGISTRY_CONFLICT",
                "The server profile was already removed by another process.",
                None,
            ));
        };
        if registry.servers[index] != *expected {
            return Err(Error(
                24,
                "REGISTRY_CONFLICT",
                "The server profile changed in another process. Reload it before removing it.",
                None,
            ));
        }
        registry.servers.remove(index);
        Ok(())
    })
}

fn normalized_endpoint(host: &str, port: u16, username: &str) -> (String, u16, String) {
    let normalized_host = host.parse::<std::net::IpAddr>().map_or_else(
        |_| host.trim_end_matches('.').to_ascii_lowercase(),
        |address| address.to_string(),
    );
    (normalized_host, port, username.to_owned())
}

pub fn now_timestamp() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days = (seconds / 86_400) as i64;
    let (year, month, day) = civil_from_days(days);
    let day_seconds = seconds % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        day_seconds / 3600,
        (day_seconds / 60) % 60,
        day_seconds % 60
    )
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    (year + i64::from(month <= 2), month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_profile(name: &str, host: &str, username: &str) -> Profile {
        Profile {
            id: uuid::Uuid::new_v4(),
            name: name.into(),
            host: host.into(),
            port: 22,
            username: username.into(),
            authentication: default_auth(),
            connection: Connection::default(),
            verification: Verification {
                status: "verified".into(),
                last_attempt_at: Some(now_timestamp()),
                last_success_at: Some(now_timestamp()),
                host_key_type: Some("ssh-ed25519".into()),
                host_key_fingerprint: Some("SHA256:test".into()),
            },
            server_info: Some(ServerInfo {
                hostname: Some("node".into()),
                ..ServerInfo::default()
            }),
        }
    }

    #[test]
    fn registry_mutations_persist_and_use_optimistic_conflict_detection() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join(".opx");
        init(&root).unwrap();
        let profile = sample_profile("Lab", "Example.Test.", "root");
        save_profile(&root, profile.clone()).unwrap();
        let (_, loaded) = load(&root).unwrap();
        assert_eq!(loaded.servers, vec![profile.clone()]);
        let duplicate = sample_profile("Other label", "example.test", "root");
        assert_eq!(
            save_profile(&root, duplicate).unwrap_err().1,
            "REGISTRY_CONFLICT"
        );
        let mut renamed = profile.clone();
        renamed.name = "Renamed".into();
        replace_profile(&root, &profile, renamed.clone()).unwrap();
        assert_eq!(renamed.id, profile.id);
        assert_eq!(
            replace_profile(&root, &profile, profile.clone())
                .unwrap_err()
                .1,
            "REGISTRY_CONFLICT"
        );
        remove_profile(&root, &renamed).unwrap();
        assert!(load(&root).unwrap().1.servers.is_empty());
    }

    #[test]
    fn concurrent_registry_additions_preserve_every_profile() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join(".opx");
        init(&root).unwrap();
        let handles: Vec<_> = (0..16)
            .map(|index| {
                let root = root.clone();
                std::thread::spawn(move || {
                    save_profile(
                        &root,
                        sample_profile(
                            &format!("Server {index}"),
                            &format!("host-{index}.example"),
                            "root",
                        ),
                    )
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap().unwrap();
        }
        assert_eq!(load(&root).unwrap().1.servers.len(), 16);
    }

    #[test]
    fn timestamps_are_utc_rfc3339_shape() {
        let timestamp = now_timestamp();
        assert_eq!(timestamp.len(), 20);
        assert!(timestamp.ends_with('Z'));
        assert_eq!(&timestamp[4..5], "-");
        assert_eq!(&timestamp[10..11], "T");
    }

    #[test]
    fn failed_serialization_never_publishes() {
        struct Interrupted;
        impl Serialize for Interrupted {
            fn serialize<S: serde::Serializer>(
                &self,
                _: S,
            ) -> std::result::Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("interrupted"))
            }
        }
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("config");
        paths::directory(&dir).unwrap();
        assert!(publish(&dir, "connect.json", &Interrupted).is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        publish(&dir, "connect.json", &Config::default()).unwrap();
    }

    #[test]
    #[ignore = "manual release measurement"]
    fn measure_load() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join(".opx");
        init(&root).unwrap();
        let start = std::time::Instant::now();
        for _ in 0..1000 {
            std::hint::black_box(load(&root).unwrap());
        }
        println!(
            "Mean warm load (1000 config + registry reads): {:?}",
            start.elapsed() / 1000
        );
    }
}
