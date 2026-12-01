use crate::{
    config::IdentityReference,
    error::{Error, Result},
    paths,
};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const TOOL_TIMEOUT: Duration = Duration::from_secs(5);
const OUTPUT_LIMIT: usize = 1_048_576;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    pub fingerprint: String,
    pub algorithm: String,
    pub comment: String,
    pub public_key_file: Option<PathBuf>,
    pub private_key_file: Option<PathBuf>,
    pub available_through_agent: bool,
    pub managed_by_opx: bool,
    pub public_key_line: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct IdentityStore {
    schema_version: u32,
    identities: Vec<Identity>,
}

fn home() -> Result<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or(Error::ACCESS)
}

fn ssh_dir() -> Result<PathBuf> {
    let directory = home()?.join(".ssh");
    if !directory.exists() {
        paths::directory(&directory)?;
    }
    if !paths::inspect(&directory, true)? {
        return Err(Error::ACCESS);
    }
    Ok(directory)
}

fn capture_bounded(
    program: &str,
    args: &[String],
) -> io::Result<(std::process::ExitStatus, Vec<u8>)> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing stdout"))?;
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut buffer = [0u8; 4096];
        while let Ok(count) = stdout.read(&mut buffer) {
            if count == 0 {
                break;
            }
            let remaining = OUTPUT_LIMIT.saturating_sub(bytes.len());
            bytes.extend_from_slice(&buffer[..count.min(remaining)]);
        }
        bytes
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < TOOL_TIMEOUT => {
                thread::sleep(Duration::from_millis(10))
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "OpenSSH utility timed out",
                ));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err(error);
            }
        }
    };
    let output = reader
        .join()
        .map_err(|_| io::Error::other("OpenSSH utility output reader failed"))?;
    Ok((status, output))
}

pub fn parse_public_key(line: &str) -> Option<(String, String, String)> {
    let line = line.trim();
    let mut fields = line.split_whitespace();
    let algorithm = fields.next()?;
    let encoded = fields.next()?;
    if (!algorithm.starts_with("ssh-")
        && !algorithm.starts_with("ecdsa-")
        && !algorithm.starts_with("sk-"))
        || !algorithm
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'@' | b'.'))
    {
        return None;
    }
    if encoded.is_empty()
        || !encoded
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'='))
    {
        return None;
    }
    let comment = fields.collect::<Vec<_>>().join(" ");
    Some((algorithm.to_owned(), encoded.to_owned(), comment))
}

pub fn fingerprint_file(path: &Path) -> Option<String> {
    let args = vec![
        "-lf".into(),
        path.as_os_str().to_string_lossy().into_owned(),
        "-E".into(),
        "sha256".into(),
    ];
    let (status, output) = capture_bounded("ssh-keygen", &args).ok()?;
    if !status.success() {
        return None;
    }
    String::from_utf8_lossy(&output)
        .split_whitespace()
        .find(|field| field.starts_with("SHA256:"))
        .map(str::to_owned)
}

fn fingerprint_identity_file(path: &Path) -> Option<String> {
    if path.extension().is_some_and(|extension| extension == "pub") {
        return fingerprint_file(path);
    }
    let parent = path.parent()?;
    let directory = tempfile::Builder::new()
        .prefix("opx-key-check-")
        .tempdir_in(parent)
        .ok()?;
    let isolated = directory.path().join("identity");
    fs::hard_link(path, &isolated).ok()?;
    fingerprint_file(&isolated)
}

fn fingerprint_public_line(line: &str) -> Option<String> {
    let directory = tempfile::tempdir().ok()?;
    let path = directory.path().join("selected.pub");
    fs::write(&path, format!("{}\n", line.trim())).ok()?;
    fingerprint_file(&path)
}

fn from_public_file(path: &Path, managed: bool) -> Option<Identity> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return None;
    }
    if metadata.len() > OUTPUT_LIMIT as u64 {
        return None;
    }
    let public_key_line = fs::read_to_string(path).ok()?;
    let (algorithm, _, comment) = parse_public_key(&public_key_line)?;
    let fingerprint = fingerprint_file(path)?;
    let private_path = path.with_extension("");
    let private_key_file = fs::symlink_metadata(&private_path)
        .ok()
        .filter(|meta| meta.is_file() && !meta.file_type().is_symlink())
        .filter(|_| {
            fingerprint_identity_file(&private_path).as_deref() == Some(fingerprint.as_str())
        })
        .map(|_| private_path);
    Some(Identity {
        fingerprint,
        algorithm,
        comment,
        public_key_file: Some(path.to_path_buf()),
        private_key_file,
        available_through_agent: false,
        managed_by_opx: managed,
        public_key_line: public_key_line.trim().to_owned(),
    })
}

fn agent_identities() -> Vec<Identity> {
    let Ok((status, output)) = capture_bounded("ssh-add", &["-L".into()]) else {
        return Vec::new();
    };
    if !status.success() {
        return Vec::new();
    }
    let Ok(directory) = tempfile::tempdir() else {
        return Vec::new();
    };
    output
        .split(|byte| *byte == b'\n')
        .filter_map(|line| {
            let line = std::str::from_utf8(line).ok()?.trim();
            let (algorithm, _, comment) = parse_public_key(line)?;
            let path = directory.path().join("agent.pub");
            fs::write(&path, format!("{line}\n")).ok()?;
            let fingerprint = fingerprint_file(&path)?;
            Some(Identity {
                fingerprint,
                algorithm,
                comment,
                public_key_file: None,
                private_key_file: None,
                available_through_agent: true,
                managed_by_opx: false,
                public_key_line: line.to_owned(),
            })
        })
        .collect()
}

pub fn discover() -> Result<Vec<Identity>> {
    let directory = ssh_dir()?;
    let mut found = discover_in(&directory, true)?;
    let root = paths::root()?;
    let config = root.join("config");
    if paths::inspect(&config, true)? {
        let registered = read_identity_store(&config)?;
        for mut identity in registered.identities {
            let Some(public_path) = identity.public_key_file.clone() else {
                continue;
            };
            let Some(current) = from_public_file(&public_path, identity.managed_by_opx) else {
                continue;
            };
            if current.fingerprint != identity.fingerprint {
                continue;
            }
            identity.public_key_line = current.public_key_line;
            identity.available_through_agent = found.iter().any(|item| {
                item.fingerprint == identity.fingerprint && item.available_through_agent
            });
            if current.private_key_file.is_some() {
                identity.private_key_file = current.private_key_file;
            }
            if let Some(existing) = found
                .iter_mut()
                .find(|item| item.fingerprint == identity.fingerprint)
            {
                existing.available_through_agent |= identity.available_through_agent;
                existing.managed_by_opx |= identity.managed_by_opx;
                if existing.public_key_file.is_none() {
                    existing.public_key_file = Some(public_path);
                }
            } else {
                found.push(identity);
            }
        }
    }
    found.sort_by(|left, right| left.fingerprint.cmp(&right.fingerprint));
    Ok(found)
}

fn read_identity_store(directory: &Path) -> Result<IdentityStore> {
    let path = directory.join("ssh-identities.json");
    if !paths::inspect(&path, false)? {
        return Ok(IdentityStore {
            schema_version: 1,
            identities: Vec::new(),
        });
    }
    let metadata = fs::metadata(&path)?;
    if metadata.len() > OUTPUT_LIMIT as u64 {
        return Err(Error::INVALID);
    }
    let mut bytes = Vec::new();
    File::open(path)?.read_to_end(&mut bytes)?;
    let store: IdentityStore = serde_json::from_slice(&bytes).map_err(|_| Error::INVALID)?;
    if store.schema_version != 1 {
        return Err(Error::VERSION);
    }
    Ok(store)
}

fn lock_identity_store(directory: &Path) -> Result<File> {
    let path = directory.join("ssh-identities.lock");
    if !paths::inspect(&path, false)? {
        match paths::create_private_file(&path) {
            Ok(file) => file.sync_all()?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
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
            "SSH_IDENTITY_LOCK_FAILED",
            "Could not lock the SSH identity reference file.",
            None,
        )
    })?;
    Ok(file)
}

fn write_identity_store(directory: &Path, store: &IdentityStore) -> Result<()> {
    let destination = directory.join("ssh-identities.json");
    paths::inspect(&destination, false)?;
    let mut temporary = paths::private_temp(directory)?;
    serde_json::to_writer_pretty(&mut temporary, store).map_err(|_| {
        Error(
            3,
            "SSH_IDENTITY_WRITE_FAILED",
            "Could not serialize the local SSH identity references.",
            None,
        )
    })?;
    writeln!(temporary)?;
    temporary.as_file().sync_all()?;
    temporary
        .persist(&destination)
        .map_err(|error| Error::from(error.error))?;
    if let Ok(directory) = File::open(directory) {
        directory.sync_all()?;
    }
    Ok(())
}

pub fn register_reference(root: &Path, identity: &Identity) -> Result<()> {
    if identity.private_key_file.is_none() && !identity.available_through_agent {
        return Err(Error(
            29,
            "SSH_IDENTITY_UNAVAILABLE",
            "A matching private identity is unavailable. Load it into the SSH agent or select a usable private-key file.",
            None,
        ));
    }
    let directory = paths::config_dir(root)?;
    let _lock = lock_identity_store(&directory)?;
    let mut store = read_identity_store(&directory)?;
    if store
        .identities
        .iter()
        .any(|item| item.fingerprint == identity.fingerprint)
    {
        return Ok(());
    }
    let (identity_file, public_key_file) = reference_paths(root, identity)?;
    let reference = IdentityReference {
        identity_id: uuid::Uuid::new_v4(),
        identity_file,
        public_key_file,
        public_key_fingerprint: identity.fingerprint.clone(),
        algorithm: identity.algorithm.clone(),
        key_comment: identity.comment.clone(),
        available_through_agent: identity.available_through_agent,
        managed_by_opx: identity.managed_by_opx,
    };
    validate_reference(&reference)?;
    let mut saved_identity = identity.clone();
    saved_identity.public_key_file = Some(reference.public_key_file);
    store.identities.push(saved_identity);
    write_identity_store(&directory, &store)
}

fn discover_in(directory: &Path, include_agent: bool) -> Result<Vec<Identity>> {
    let managed_dir = directory.join("opx");
    let mut found = Vec::new();
    for scan_dir in [directory, managed_dir.as_path()] {
        let Ok(entries) = fs::read_dir(scan_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|extension| extension == "pub")
                && let Some(identity) = from_public_file(&path, path.starts_with(&managed_dir))
            {
                found.push(identity);
            }
        }
    }
    for agent in include_agent.then(agent_identities).unwrap_or_default() {
        if let Some(existing) = found
            .iter_mut()
            .find(|item| item.fingerprint == agent.fingerprint)
        {
            existing.available_through_agent = true;
        } else {
            found.push(agent);
        }
    }
    found.sort_by(|left, right| left.fingerprint.cmp(&right.fingerprint));
    Ok(found)
}

pub fn generate(passphrase_protected: bool) -> Result<Identity> {
    let parent = ssh_dir()?.join("opx");
    let identity = generate_in(&parent, passphrase_protected)?;
    let root = paths::root()?;
    if let Err(error) = register_reference(&root, &identity) {
        let _ = identity.private_key_file.as_deref().map(fs::remove_file);
        let _ = identity.public_key_file.as_deref().map(fs::remove_file);
        return Err(error);
    }
    Ok(identity)
}

pub(crate) fn generate_in(parent: &Path, passphrase_protected: bool) -> Result<Identity> {
    paths::directory(parent)?;
    for _ in 0..8 {
        let path = parent.join(format!("opx_{}", uuid::Uuid::new_v4()));
        let public = path.with_extension("pub");
        let args = if passphrase_protected {
            vec![
                "-q".into(),
                "-t".into(),
                "ed25519".into(),
                "-f".into(),
                path.display().to_string(),
                "-C".into(),
                "OPX Connect managed key".into(),
            ]
        } else {
            vec![
                "-q".into(),
                "-t".into(),
                "ed25519".into(),
                "-N".into(),
                String::new(),
                "-f".into(),
                path.display().to_string(),
                "-C".into(),
                "OPX Connect managed key".into(),
            ]
        };
        if path.exists() || path.with_extension("pub").exists() {
            continue;
        }
        if passphrase_protected {
            println!(
                "ssh-keygen will prompt securely for a passphrase and confirmation. Do not type a passphrase into OPX prompts."
            );
            let status = Command::new("ssh-keygen")
                .args(&args)
                .stdin(Stdio::inherit())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit())
                .status()
                .map_err(|_| {
                    Error(
                        14,
                        "SSH_KEYGEN_UNAVAILABLE",
                        "OpenSSH ssh-keygen could not be started.",
                        None,
                    )
                })?;
            if !status.success() {
                let _ = fs::remove_file(&path);
                let _ = fs::remove_file(&public);
                return Err(Error(
                    28,
                    "SSH_KEY_GENERATION_FAILED",
                    "OpenSSH did not generate the requested key.",
                    None,
                ));
            }
        } else {
            let status = match capture_bounded("ssh-keygen", &args) {
                Ok((status, _)) => status,
                Err(_) => {
                    let _ = fs::remove_file(&path);
                    let _ = fs::remove_file(&public);
                    return Err(Error(
                        14,
                        "SSH_KEYGEN_UNAVAILABLE",
                        "OpenSSH ssh-keygen could not be started or timed out.",
                        None,
                    ));
                }
            };
            if !status.success() {
                let _ = fs::remove_file(&path);
                let _ = fs::remove_file(&public);
                continue;
            }
        }
        let Some(mut identity) = from_public_file(&public, true) else {
            let _ = fs::remove_file(&path);
            let _ = fs::remove_file(&public);
            return Err(Error(
                28,
                "SSH_KEY_GENERATION_FAILED",
                "The generated key files could not be validated.",
                None,
            ));
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let permissions = fs::set_permissions(&path, fs::Permissions::from_mode(0o600))
                .and_then(|()| fs::set_permissions(&public, fs::Permissions::from_mode(0o644)));
            if let Err(error) = permissions {
                let _ = fs::remove_file(&path);
                let _ = fs::remove_file(&public);
                return Err(error.into());
            }
        }
        identity.private_key_file = Some(path);
        let root = paths::root()?;
        if let Err(error) = register_reference(&root, &identity)
            && error.1 != "CONFIG_MISSING"
        {
            let _ = identity.private_key_file.as_deref().map(fs::remove_file);
            let _ = fs::remove_file(&public);
            return Err(error);
        }
        return Ok(identity);
    }
    Err(Error(
        28,
        "SSH_KEY_GENERATION_FAILED",
        "Could not find a unique filename for the new key.",
        None,
    ))
}

pub fn validate_reference(reference: &IdentityReference) -> Result<()> {
    if reference
        .identity_file
        .extension()
        .is_some_and(|extension| extension == "pub")
        && reference.available_through_agent
        && !agent_identities()
            .iter()
            .any(|identity| identity.fingerprint == reference.public_key_fingerprint)
    {
        return Err(Error(
            29,
            "SSH_AGENT_IDENTITY_UNAVAILABLE",
            "The selected SSH identity is not currently available through the agent. Start the OpenSSH agent and load this public identity before connecting.",
            None,
        ));
    }
    let public_metadata = fs::symlink_metadata(&reference.public_key_file).map_err(|_| {
        Error(
            29,
            "SSH_IDENTITY_UNAVAILABLE",
            "The selected SSH public-key reference is missing. Re-select the identity.",
            None,
        )
    })?;
    if !public_metadata.is_file() || public_metadata.file_type().is_symlink() {
        return Err(Error(
            29,
            "SSH_IDENTITY_UNAVAILABLE",
            "The selected SSH public-key reference is not a safe regular file.",
            None,
        ));
    }
    let public_fingerprint = fingerprint_file(&reference.public_key_file).ok_or(Error(
        29,
        "SSH_IDENTITY_INVALID",
        "OpenSSH could not validate the saved public-key reference.",
        None,
    ))?;
    if public_fingerprint != reference.public_key_fingerprint {
        return Err(Error(
            29,
            "SSH_IDENTITY_CHANGED",
            "The saved SSH public key no longer matches its registered fingerprint. Re-select the identity before connecting.",
            None,
        ));
    }

    let identity_metadata = fs::symlink_metadata(&reference.identity_file).map_err(|_| {
        Error(
            29,
            "SSH_IDENTITY_UNAVAILABLE",
            "The selected SSH identity file is missing. Restore or re-select the identity.",
            None,
        )
    })?;
    if !identity_metadata.is_file() || identity_metadata.file_type().is_symlink() {
        return Err(Error(
            29,
            "SSH_IDENTITY_UNAVAILABLE",
            "The selected SSH identity is not a safe regular file.",
            None,
        ));
    }
    let identity_fingerprint = fingerprint_identity_file(&reference.identity_file).ok_or(Error(
        29,
        "SSH_IDENTITY_INVALID",
        "OpenSSH could not validate the saved SSH identity file.",
        None,
    ))?;
    if identity_fingerprint != reference.public_key_fingerprint {
        return Err(Error(
            29,
            "SSH_IDENTITY_CHANGED",
            "The selected SSH identity no longer matches its registered fingerprint. Re-select the identity before connecting.",
            None,
        ));
    }
    Ok(())
}

pub fn reference_paths(root: &Path, identity: &Identity) -> Result<(PathBuf, PathBuf)> {
    if identity.private_key_file.is_none() && !identity.available_through_agent {
        return Err(Error(
            29,
            "SSH_IDENTITY_UNAVAILABLE",
            "This public key has no available private identity or SSH-agent entry.",
            None,
        ));
    }
    let public_key_file = if let Some(path) = &identity.public_key_file {
        path.clone()
    } else {
        let directory = root.join("keys");
        paths::directory(&directory)?;
        let path = directory.join(format!("agent_{}.pub", uuid::Uuid::new_v4()));
        let mut file = paths::create_private_file(&path)?;
        use std::io::Write;
        writeln!(file, "{}", identity.public_key_line)?;
        file.sync_all()?;
        path
    };
    let identity_file = identity
        .private_key_file
        .clone()
        .unwrap_or_else(|| public_key_file.clone());
    Ok((identity_file, public_key_file))
}

pub fn unlock_in_agent(private_key_file: &Path) -> Result<bool> {
    let status = Command::new("ssh-add")
        .arg(private_key_file)
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit())
        .status()
        .map_err(|_| {
            Error(
                14,
                "SSH_AGENT_UNAVAILABLE",
                "Could not start ssh-add. Enable an OpenSSH-compatible agent and try again.",
                None,
            )
        })?;
    Ok(status.success())
}

fn clipboard_command() -> Option<(PathBuf, Vec<String>)> {
    let candidates: Vec<(&str, Vec<&str>)> = if cfg!(target_os = "macos") {
        vec![("pbcopy", vec![])]
    } else if cfg!(windows) {
        vec![("clip.exe", vec![]), ("clip", vec![])]
    } else {
        vec![
            ("wl-copy", vec![]),
            ("xclip", vec!["-selection", "clipboard"]),
            ("xsel", vec!["--clipboard", "--input"]),
        ]
    };
    let paths = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&paths) {
        for (name, args) in &candidates {
            let path = directory.join(name);
            if path.is_file() {
                return Some((path, args.iter().map(|item| (*item).to_owned()).collect()));
            }
        }
    }
    None
}

pub fn clipboard_available() -> bool {
    clipboard_command().is_some()
}

pub fn copy_to_clipboard(text: &str) -> bool {
    let Some((program, args)) = clipboard_command() else {
        return false;
    };
    let Ok(mut child) = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.kill();
        return false;
    };
    use std::io::Write;
    if stdin.write_all(text.as_bytes()).is_err() {
        let _ = child.kill();
        return false;
    }
    drop(stdin);
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if started.elapsed() < Duration::from_secs(2) => {
                thread::sleep(Duration::from_millis(10))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

pub fn canonical_public_key(public_key_line: &str) -> Result<String> {
    let Some((algorithm, encoded, _)) = parse_public_key(public_key_line) else {
        return Err(Error(
            29,
            "SSH_IDENTITY_INVALID",
            "The selected public key is malformed.",
            None,
        ));
    };
    let line = format!("{algorithm} {encoded}");
    if fingerprint_public_line(&line).is_none() {
        return Err(Error(
            29,
            "SSH_IDENTITY_INVALID",
            "OpenSSH could not validate the selected public key.",
            None,
        ));
    }
    Ok(line)
}

pub fn manual_install_command(public_key_line: &str) -> Result<String> {
    let Some((algorithm, encoded, _)) = parse_public_key(public_key_line) else {
        return Err(Error(
            29,
            "SSH_IDENTITY_INVALID",
            "The selected public key is malformed.",
            None,
        ));
    };
    let key = format!("{algorithm} {encoded}");
    if fingerprint_public_line(&key).is_none() {
        return Err(Error(
            29,
            "SSH_IDENTITY_INVALID",
            "OpenSSH could not validate the selected public key.",
            None,
        ));
    }
    Ok(format!(
        r#"umask 077; d=$HOME/.ssh; f=$d/authorized_keys; key='{key}'; alg=${{key%% *}}; blob=${{key#* }}; if [ -L "$d" ] || [ -L "$f" ]; then echo 'Refusing a symbolic-link SSH path'; exit 1; fi; if [ ! -d "$d" ]; then mkdir -m 700 "$d" || exit 1; fi; if [ ! -e "$f" ]; then (umask 077; : > "$f") || exit 1; fi; [ -f "$f" ] || exit 1; lock=$d/.opx-connect-authorized-keys.lock; n=0; while ! mkdir "$lock" 2>/dev/null; do n=$((n+1)); [ "$n" -lt 10 ] || exit 1; sleep 1; done; trap 'status=$?; rmdir "$lock" 2>/dev/null; exit "$status"' EXIT; trap 'exit 35' HUP INT TERM; if ! awk -v a="$alg" -v k="$blob" '{{ for(i=1;i<NF;i++) if($i==a && $(i+1)==k) found=1 }} END {{ exit !found }}' "$f"; then last=$(tail -c 1 "$f" 2>/dev/null); [ -z "$last" ] || printf '\n' >> "$f"; printf '%s\n' "$key" >> "$f" || exit 1; fi"#
    ))
}

pub fn import_reference(path: &Path) -> Result<Identity> {
    let public_path = if path.extension().is_some_and(|extension| extension == "pub") {
        path.to_path_buf()
    } else {
        path.with_extension("pub")
    };
    from_public_file(&public_path, false).ok_or(Error(
        29,
        "SSH_IDENTITY_INVALID",
        "The selected identity does not have a valid OpenSSH public-key file.",
        None,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn generated_key_is_unique_private_and_discoverable() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir(home.path().join(".ssh")).unwrap();
        let identity = generate_in(&home.path().join(".ssh").join("opx"), false).unwrap();
        assert!(identity.managed_by_opx);
        assert_eq!(identity.algorithm, "ssh-ed25519");
        let private = identity.private_key_file.as_ref().unwrap();
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(private).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            discover_in(&home.path().join(".ssh"), false).unwrap().len(),
            1
        );
    }

    #[cfg(unix)]
    #[test]
    fn saved_identity_reference_rejects_replaced_key_material() {
        let home = tempfile::tempdir().unwrap();
        let ssh = home.path().join(".ssh");
        fs::create_dir(&ssh).unwrap();
        let parent = ssh.join("opx");
        let first = generate_in(&parent, false).unwrap();
        let second = generate_in(&parent, false).unwrap();
        let reference = IdentityReference {
            identity_id: uuid::Uuid::new_v4(),
            identity_file: first.private_key_file.clone().unwrap(),
            public_key_file: first.public_key_file.clone().unwrap(),
            public_key_fingerprint: first.fingerprint.clone(),
            algorithm: first.algorithm.clone(),
            key_comment: first.comment.clone(),
            available_through_agent: false,
            managed_by_opx: true,
        };

        validate_reference(&reference).unwrap();
        fs::copy(
            second.private_key_file.as_ref().unwrap(),
            reference.identity_file.as_path(),
        )
        .unwrap();
        assert_eq!(
            validate_reference(&reference).unwrap_err().1,
            "SSH_IDENTITY_CHANGED"
        );
    }

    #[cfg(unix)]
    #[test]
    fn identity_reference_registry_persists_public_metadata_only() {
        let root = tempfile::tempdir().unwrap();
        crate::config::init(root.path()).unwrap();
        let home = tempfile::tempdir().unwrap();
        let ssh = home.path().join(".ssh");
        fs::create_dir(&ssh).unwrap();
        let identity = generate_in(&ssh.join("opx"), false).unwrap();
        register_reference(root.path(), &identity).unwrap();
        register_reference(root.path(), &identity).unwrap();

        let store_path = root.path().join("config/ssh-identities.json");
        let store_text = fs::read_to_string(&store_path).unwrap();
        let store: IdentityStore = serde_json::from_str(&store_text).unwrap();
        assert_eq!(store.identities.len(), 1);
        assert!(store_text.contains(&identity.fingerprint));
        let private_contents = fs::read_to_string(identity.private_key_file.unwrap()).unwrap();
        assert!(!store_text.contains(&private_contents));
    }

    #[cfg(unix)]
    #[test]
    fn manual_install_script_preserves_entries_and_avoids_duplicate_material() {
        use std::process::Command;

        let home = tempfile::tempdir().unwrap();
        let ssh = home.path().join(".ssh");
        fs::create_dir(&ssh).unwrap();
        let key_dir = home.path().join("keys");
        fs::create_dir(&key_dir).unwrap();
        let identity = generate_in(&key_dir, false).unwrap();
        let restricted = generate_in(&key_dir, false).unwrap();
        let authorized = ssh.join("authorized_keys");
        let restricted_line = format!("from=\"10.0.0.0/8\" {}", restricted.public_key_line);
        fs::write(&authorized, format!("{restricted_line}\n")).unwrap();
        let command = manual_install_command(&identity.public_key_line).unwrap();
        let output = Command::new("sh")
            .arg("-c")
            .arg(&command)
            .env("HOME", home.path())
            .output()
            .unwrap();
        assert!(output.status.success());
        let installed = fs::read_to_string(&authorized).unwrap();
        assert_eq!(installed.lines().count(), 2);
        assert_eq!(installed.lines().next(), Some(restricted_line.as_str()));
        let repeat = Command::new("sh")
            .arg("-c")
            .arg(command)
            .env("HOME", home.path())
            .output()
            .unwrap();
        assert!(repeat.status.success());
        let repeated = fs::read_to_string(authorized).unwrap();
        assert_eq!(repeated.lines().count(), 2);
        assert_eq!(repeated.lines().next(), Some(restricted_line.as_str()));
    }

    #[test]
    fn validates_key_material_without_using_comments_as_identity() {
        let parsed = parse_public_key("ssh-ed25519 AAAAB3NzaC1yc2E= user\u{1b}[31m");
        assert_eq!(parsed.unwrap().0, "ssh-ed25519");
        assert!(parse_public_key("ssh-ed25519 not_base64! comment").is_none());
    }
}
