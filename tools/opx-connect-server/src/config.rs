use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    pub state_dir: PathBuf,
    pub database_path: PathBuf,
    pub socket_path: PathBuf,
    #[serde(default = "default_connections")]
    pub max_concurrent_connections: usize,
    #[serde(default)]
    pub max_object_bytes: Option<u64>,
    #[serde(default = "default_idle_timeout")]
    pub client_idle_timeout_seconds: u64,
}

fn default_connections() -> usize {
    8
}
fn default_idle_timeout() -> u64 {
    300
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            state_dir: PathBuf::from("/var/lib/opx-connect-server"),
            database_path: PathBuf::from("/var/lib/opx-connect-server/metadata.sqlite3"),
            socket_path: PathBuf::from("/run/opx-connect-server/storage.sock"),
            max_concurrent_connections: default_connections(),
            max_object_bytes: None,
            client_idle_timeout_seconds: default_idle_timeout(),
        }
    }
}

impl ServerConfig {
    pub fn validate(&self) -> io::Result<()> {
        for path in [&self.state_dir, &self.database_path, &self.socket_path] {
            if !path.is_absolute()
                || path
                    .components()
                    .any(|part| matches!(part, Component::ParentDir))
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "server paths must be absolute and cannot contain '..'",
                ));
            }
        }
        if self.max_concurrent_connections == 0 || self.max_concurrent_connections > 128 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "max_concurrent_connections must be between 1 and 128",
            ));
        }
        if !(1..=86_400).contains(&self.client_idle_timeout_seconds) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "client_idle_timeout_seconds must be between 1 and 86400",
            ));
        }
        if !self.database_path.starts_with(&self.state_dir) || self.database_path == self.state_dir
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "database_path must be inside state_dir",
            ));
        }
        if self.socket_path.starts_with(&self.state_dir)
            || self.state_dir.starts_with(&self.socket_path)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "runtime socket and persistent state paths must not overlap",
            ));
        }
        Ok(())
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let text = fs::read_to_string(path)?;
        let config: Self = toml::from_str(&text).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "server configuration is invalid",
            )
        })?;
        config.validate()?;
        Ok(config)
    }

    pub fn save_new(path: &Path, config: &Self) -> io::Result<()> {
        config.validate()?;
        if path.exists() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "refusing to overwrite an existing configuration",
            ));
        }
        let parent = path.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "configuration path has no parent",
            )
        })?;
        fs::create_dir_all(parent)?;
        let text = toml::to_string_pretty(config).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "server configuration cannot be encoded",
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)?;
            use std::io::Write;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
        }
        #[cfg(not(unix))]
        fs::write(path, text)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::ServerConfig;

    #[test]
    fn idle_timeout_must_be_bounded_and_nonzero() {
        assert!(ServerConfig::default().validate().is_ok());

        let zero_timeout = ServerConfig {
            client_idle_timeout_seconds: 0,
            ..ServerConfig::default()
        };
        assert!(zero_timeout.validate().is_err());

        let excessive_timeout = ServerConfig {
            client_idle_timeout_seconds: 86_401,
            ..ServerConfig::default()
        };
        assert!(excessive_timeout.validate().is_err());
    }
}
