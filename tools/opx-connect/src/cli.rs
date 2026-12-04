use crate::{
    config, connection,
    connectivity::ServerDetails,
    doctor,
    error::{Error, Result},
    keys, manager, paths, setup, ssh, style,
};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use std::{
    io::{self, IsTerminal, Write},
    path::Path,
};
#[derive(Parser)]
#[command(
    version,
    about = "Local OPX Connect installation and diagnostics",
    disable_help_subcommand = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub action: Option<Action>,
}
#[derive(Subcommand)]
pub enum Action {
    /// Initialize local directories and missing configuration files.
    Init,
    /// Show installation and background manager availability.
    Status {
        #[arg(long)]
        json: bool,
    },
    List {
        #[arg(long)]
        json: bool,
    },
    Doctor {
        #[arg(long)]
        json: bool,
        #[arg(long)]
        no_animation: bool,
    },
    /// Add and verify a server through guided setup.
    Add {
        #[arg(long)]
        no_animation: bool,
    },
    /// Start the interactive server setup.
    Setup {
        #[arg(long)]
        no_animation: bool,
    },
    /// Verify a registered server or explicit SSH endpoint.
    Test {
        server_id: Option<String>,
        #[arg(long, conflicts_with = "server_id")]
        host: Option<String>,
        #[arg(long, default_value = "root")]
        username: String,
        #[arg(long, default_value = "22")]
        port: String,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        no_animation: bool,
        /// Force independent SSH authentication instead of testing a managed transport.
        #[arg(long)]
        fresh: bool,
    },
    Info {
        server_id: String,
        #[arg(long)]
        json: bool,
    },
    Refresh {
        server_id: String,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        no_animation: bool,
    },
    Edit {
        server_id: String,
    },
    Remove {
        server_id: String,
    },
    Ssh {
        server_id: String,
    },
    /// Access registered remote files through native OpenSSH SFTP.
    Files {
        #[command(subcommand)]
        action: crate::files::FileAction,
    },
    /// Access optional OPX-managed storage through the restricted SSH subsystem.
    ManagedStorage {
        #[command(subcommand)]
        action: crate::managed_storage::ManagedAction,
    },
    /// Manage persistent synchronization profiles.
    Sync {
        #[command(subcommand)]
        action: crate::sync::SyncAction,
    },
    Keys {
        #[command(subcommand)]
        action: KeysAction,
    },
    Auth {
        #[command(subcommand)]
        action: AuthAction,
    },
    Daemon {
        #[command(subcommand)]
        action: DaemonAction,
    },
    Connect {
        server_id: String,
        #[arg(long)]
        json: bool,
    },
    Disconnect {
        server_id: String,
        #[arg(long)]
        json: bool,
    },
    Reconnect {
        server_id: String,
        #[arg(long)]
        json: bool,
    },
    Pause,
    Resume,
    Capabilities {
        #[arg(long)]
        json: bool,
    },

    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
}
#[derive(Subcommand)]
pub enum DaemonAction {
    /// Run the manager in the foreground under an OS supervisor.
    Run,
    Start {
        #[arg(long)]
        json: bool,
    },
    Stop {
        #[arg(long)]
        json: bool,
    },
    Restart {
        #[arg(long)]
        json: bool,
    },
    Status {
        #[arg(long)]
        json: bool,
    },
    Install,
    Uninstall,
    Enable,
    Disable,
}

#[derive(Subcommand)]
pub enum AuthAction {
    Status {
        server_id: String,
        #[arg(long)]
        json: bool,
    },
    Test {
        server_id: String,
        #[arg(long)]
        json: bool,
    },
    Configure {
        server_id: String,
    },
}
#[derive(Subcommand)]
pub enum KeysAction {
    List {
        #[arg(long)]
        json: bool,
    },
    Generate,
    AddReference,
    Info {
        key_id: String,
        #[arg(long)]
        json: bool,
    },
    Public {
        key_id: String,
    },
}
#[derive(Subcommand)]
pub enum ConfigAction {
    Path,
    Show {
        #[arg(long)]
        json: bool,
    },
}
impl Action {
    pub fn no_animation(&self) -> bool {
        matches!(
            self,
            Self::Doctor {
                no_animation: true,
                ..
            } | Self::Setup { no_animation: true }
                | Self::Add { no_animation: true }
                | Self::Refresh {
                    no_animation: true,
                    ..
                }
                | Self::Test {
                    no_animation: true,
                    ..
                }
        )
    }

    pub fn args(&self) -> (&'static str, bool) {
        match self {
            Self::Init => ("init", false),
            Self::Status { json } => ("status", *json),
            Self::List { json } => ("list", *json),
            Self::Doctor { json, .. } => ("doctor", *json),
            Self::Setup { .. } => ("setup", false),
            Self::Add { .. } => ("add", false),
            Self::Test { json, .. } => ("test", *json),
            Self::Info { json, .. } => ("info", *json),
            Self::Refresh { json, .. } => ("refresh", *json),
            Self::Edit { .. } => ("edit", false),
            Self::Remove { .. } => ("remove", false),
            Self::Ssh { .. } => ("ssh", false),
            Self::Files { .. } => ("files", false),
            Self::ManagedStorage { .. } => ("storage managed", false),
            Self::Sync { .. } => ("sync", false),
            Self::Keys { .. } => ("keys", false),
            Self::Auth { .. } => ("auth", false),
            Self::Daemon { .. } => ("daemon", false),
            Self::Connect { json, .. } => ("connect", *json),
            Self::Disconnect { json, .. } => ("disconnect", *json),
            Self::Reconnect { json, .. } => ("reconnect", *json),
            Self::Pause => ("pause", false),
            Self::Resume => ("resume", false),
            Self::Capabilities { json } => ("capabilities", *json),
            Self::Config {
                action: ConfigAction::Path,
            } => ("config path", false),
            Self::Config {
                action: ConfigAction::Show { json },
            } => ("config show", *json),
        }
    }
}
pub fn run_test(
    host: String,
    username: String,
    port: String,
    human: bool,
    progressive: bool,
    interactive: bool,
) -> Result<Value> {
    let port = port
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or(Error(
            8,
            "INVALID_SERVER_DETAILS",
            "SSH port must be a number between 1 and 65535.",
            None,
        ))?;
    let details = ServerDetails {
        name: host.clone(),
        host,
        username,
        port,
    };
    let display_host = details.host.clone();
    let verified = connection::verify(&details, progressive, human, |key| {
        interactive.then(|| setup::confirm_unknown_key(key, &display_host))
    })
    .map_err(Error::from)?;
    Ok(json!({
        "host": details.host,
        "port": details.port,
        "username": details.username,
        "connection_verified": true,
        "connection_mode": "direct",
        "authentication_verified_fresh": true,
        "authentication": "ssh_public_key",
        "server_info": verified.info.value(),
        "persisted": false
    }))
}

pub fn find_profile(root: &Path, selector: &str) -> Result<config::Profile> {
    let (_, registry) = config::load(root)?;
    if let Ok(id) = uuid::Uuid::parse_str(selector) {
        return registry
            .servers
            .into_iter()
            .find(|profile| profile.id == id)
            .ok_or(Error(
                25,
                "SERVER_NOT_FOUND",
                "No registered server matches that ID.",
                None,
            ));
    }
    let matches: Vec<_> = registry
        .servers
        .into_iter()
        .filter(|profile| profile.name == selector)
        .collect();
    match matches.as_slice() {
        [] => Err(Error(
            25,
            "SERVER_NOT_FOUND",
            "No registered server has that exact name.",
            None,
        )),
        [profile] => Ok(profile.clone()),
        _ => Err(Error(
            26,
            "SERVER_AMBIGUOUS",
            "More than one server has that name; select it by UUID.",
            Some(
                json!({"server_ids":matches.iter().map(|profile| profile.id).collect::<Vec<_>>()}),
            ),
        )),
    }
}

pub fn run_profile_test(
    root: &Path,
    selector: &str,
    human: bool,
    progressive: bool,
    interactive: bool,
) -> Result<Value> {
    run_profile_test_mode(root, selector, human, progressive, interactive, true)
}

pub fn run_profile_test_mode(
    root: &Path,
    selector: &str,
    human: bool,
    progressive: bool,
    interactive: bool,
    fresh: bool,
) -> Result<Value> {
    let profile = find_profile(root, selector)?;
    profile.authentication.validate_selected_identity()?;
    let details = profile.details();
    if !fresh {
        #[cfg(unix)]
        if let Some(reuse) = manager::reusable_connection_if_available(root, &profile)? {
            let mut info = ssh::retrieve_info_reusing(
                &details,
                &reuse.control_path,
                &reuse.trusted_hosts_path,
                profile.authentication.selected_identity_file(),
            )
            .map_err(Error::from)?;
            let timestamp = config::now_timestamp();
            info.retrieved_at = Some(timestamp);
            let mut updated = profile.clone();
            updated.server_info = Some(info.clone());
            config::replace_profile(root, &profile, updated)?;
            if human {
                println!(
                    "{}",
                    style::success(
                        "The existing managed SSH transport responded. Current saved credentials were not freshly authenticated."
                    )
                );
                println!(
                    "{}",
                    serde_json::to_string_pretty(&info.value()).unwrap_or_default()
                );
            }
            return Ok(json!({
                "id": profile.id,
                "connection_verified": true,
                "connection_mode": "managed_reuse",
                "authentication_verified_fresh": false,
                "connection_generation": reuse.generation,
                "server_info": info.value(),
                "persisted": true
            }));
        }
    }
    let outcome = if profile.verification.host_key_fingerprint.is_some() {
        connection::verify_registered_with_identity(
            &details,
            profile.authentication.selected_identity_file(),
            profile.verification.host_key_fingerprint.as_deref(),
            progressive,
            human,
        )
    } else {
        connection::verify_with_identity(
            &details,
            profile.authentication.selected_identity_file(),
            progressive,
            human,
            |key| interactive.then(|| setup::confirm_unknown_key(key, &profile.host)),
        )
    };
    let mut updated = profile.clone();
    updated.verification.last_attempt_at = Some(config::now_timestamp());
    let value = match outcome {
        Ok(verified) => {
            let timestamp = config::now_timestamp();
            updated.verification.status = "verified".into();
            updated.verification.last_attempt_at = Some(timestamp.clone());
            updated.verification.last_success_at = Some(timestamp.clone());
            updated.verification.host_key_type = Some(verified.host_key.key_type);
            updated.verification.host_key_fingerprint = Some(verified.host_key.fingerprint);
            let mut info = verified.info;
            info.retrieved_at = Some(timestamp.clone());
            updated.server_info = Some(info.clone());
            json!({"id":profile.id,"connection_verified":true,"connection_mode":"direct","authentication_verified_fresh":true,"server_info":info.value(),"persisted":true})
        }
        Err(error) => {
            updated.verification.status = match error.code {
                "CONNECTION_TIMEOUT"
                | "CONNECTION_REFUSED"
                | "NETWORK_UNREACHABLE"
                | "HOST_RESOLUTION_FAILED" => "unreachable",
                "AUTHENTICATION_FAILED" | "AUTHENTICATION_TIMEOUT" => "authentication_required",
                "HOST_KEY_CHANGED" | "HOST_KEY_UNTRUSTED" => "security_warning",
                _ => "verification_failed",
            }
            .into();
            config::replace_profile(root, &profile, updated)?;
            return Err(error.into());
        }
    };
    config::replace_profile(root, &profile, updated)?;
    Ok(value)
}

pub fn run_auth_status(root: &Path, selector: &str, human: bool) -> Result<Value> {
    let profile = find_profile(root, selector)?;
    let authentication = serde_json::to_value(&profile.authentication).map_err(|_| {
        Error(
            3,
            "CONFIG_INVALID",
            "The saved SSH authentication reference is invalid.",
            None,
        )
    })?;
    if human {
        println!(
            "{}\\n{} {}",
            style::brand("OPX CONNECT — SSH ACCESS"),
            style::primary("Authentication:"),
            style::secondary(&authentication.to_string().escape_default().to_string())
        );
        if let config::Auth::SshKey {
            identity: None,
            identity_file: None,
        } = profile.authentication
        {
            println!(
                "{}",
                style::secondary(
                    "OpenSSH default identities are used; the exact authenticated key is not recorded."
                )
            );
        }
    }
    Ok(json!({"id": profile.id, "authentication": authentication}))
}

pub fn run_profile_info(root: &Path, selector: &str, human: bool) -> Result<Value> {
    let profile = find_profile(root, selector)?;
    if human {
        crate::interactive::display_info(&profile);
    }
    Ok(json!({"server":profile}))
}

fn identity_value(identity: &keys::Identity) -> Value {
    json!({
        "id": identity.fingerprint,
        "algorithm": identity.algorithm,
        "fingerprint": identity.fingerprint,
        "comment": identity.comment.escape_default().to_string(),
        "public_key_file": identity.public_key_file,
        "private_key_available": identity.private_key_file.is_some(),
        "agent_available": identity.available_through_agent,
        "managed_by_opx": identity.managed_by_opx
    })
}

fn interactive_terminal() -> Result<()> {
    if io::stdin().is_terminal() && io::stdout().is_terminal() {
        Ok(())
    } else {
        Err(Error(
            2,
            "INTERACTIVE_TERMINAL_REQUIRED",
            "SSH key management requires an interactive terminal.",
            None,
        ))
    }
}

pub fn run_keys(root: &Path, action: KeysAction, human: bool) -> Result<Value> {
    match action {
        KeysAction::List { .. } => {
            let identities = keys::discover()?;
            if human {
                println!("{}", style::brand("OPX CONNECT — SSH KEYS"));
                if identities.is_empty() {
                    println!(
                        "{}",
                        style::secondary("No usable public SSH identities were found.")
                    );
                }
                for identity in &identities {
                    println!(
                        "{}  {}  {}",
                        style::primary(&identity.algorithm),
                        style::secondary(&identity.fingerprint),
                        style::secondary(&identity.comment.escape_default().to_string())
                    );
                    println!(
                        "    {}",
                        style::secondary(if identity.available_through_agent {
                            "Available through SSH agent"
                        } else if identity.private_key_file.is_some() {
                            "Local identity file"
                        } else {
                            "Public key only; matching private identity unavailable"
                        })
                    );
                }
            }
            Ok(json!({"identities": identities.iter().map(identity_value).collect::<Vec<_>>()}))
        }
        KeysAction::Info { key_id, .. } => {
            let identity = keys::discover()?
                .into_iter()
                .find(|identity| identity.fingerprint == key_id)
                .ok_or(Error(
                    25,
                    "SSH_KEY_NOT_FOUND",
                    "No available SSH identity matches that fingerprint.",
                    None,
                ))?;
            if human {
                println!(
                    "{}",
                    style::primary(
                        &serde_json::to_string_pretty(&identity_value(&identity))
                            .unwrap_or_default()
                    )
                );
            }
            Ok(identity_value(&identity))
        }
        KeysAction::Public { key_id } => {
            interactive_terminal()?;
            let identity = keys::discover()?
                .into_iter()
                .find(|identity| identity.fingerprint == key_id)
                .ok_or(Error(
                    25,
                    "SSH_KEY_NOT_FOUND",
                    "No available SSH identity matches that fingerprint.",
                    None,
                ))?;
            println!("{}", identity.public_key_line.escape_default());
            Ok(Value::Null)
        }
        KeysAction::Generate => {
            interactive_terminal()?;
            println!(
                "{}\n\n{}\n{}\n{}",
                style::brand("OPX CONNECT — SSH KEY SECURITY"),
                style::primary("A passphrase protects your private key file."),
                style::option("[1] Protect my key with a passphrase (Recommended)"),
                style::option("[2] Create a key without a passphrase")
            );
            print!("{} ", style::primary("Select 1 or 2, or q to cancel:"));
            io::stdout().flush()?;
            let Some(choice) = crate::input::read_line() else {
                return Ok(Value::Null);
            };
            let protected = match choice.trim() {
                "1" => true,
                "2" => {
                    println!(
                        "{}",
                        style::warning(
                            "[WARN] This private key will not be protected by a passphrase. Anyone obtaining it may access servers that authorize it."
                        )
                    );
                    print!(
                        "{} ",
                        style::warning("Continue without a passphrase? [y/N]:")
                    );
                    io::stdout().flush()?;
                    if !crate::input::read_line()
                        .is_some_and(|line| line.trim().eq_ignore_ascii_case("y"))
                    {
                        return Ok(Value::Null);
                    }
                    false
                }
                _ => return Ok(Value::Null),
            };
            let identity = keys::generate(protected)?;
            println!(
                "{}\n{}\n{}",
                style::success("SSH key generated and validated."),
                style::primary(&identity.fingerprint),
                style::secondary("Use ssh-add to unlock a protected key before connecting.")
            );
            Ok(identity_value(&identity))
        }
        KeysAction::AddReference => {
            interactive_terminal()?;
            print!(
                "{}\n> ",
                style::primary(
                    "Enter the path to an existing SSH private-key file (the matching .pub file must exist):"
                )
            );
            io::stdout().flush()?;
            let Some(path) = crate::input::read_line() else {
                return Ok(Value::Null);
            };
            let identity = keys::import_reference(Path::new(path.trim()))?;
            keys::register_reference(root, &identity)?;
            println!(
                "{} {}",
                style::success("Identity reference validated and saved:"),
                style::primary(&identity.fingerprint)
            );
            Ok(identity_value(&identity))
        }
    }
}

pub fn run(name: &str, root: &Path, human: bool, progressive: bool) -> Result<Value> {
    match name {
        "init" => {
            config::init(root)?;
            println!("{}", style::success("Configuration initialized."));
            Ok(Value::Null)
        }
        "config path" => {
            println!("{}", style::primary(&root.display().to_string()));
            Ok(Value::Null)
        }
        "doctor" => doctor::run(root, human, progressive),
        "status" => {
            let state = match config::load(root) {
                Ok(v) => Some(v),
                Err(e) if e.1 == "CONFIG_MISSING" => None,
                Err(e) => return Err(e),
            };
            let count = state.as_ref().map(|s| s.1.servers.len());
            let ready = state.is_some()
                && ["bin", "runtime", "logs"]
                    .iter()
                    .map(|n| paths::inspect(&root.join(n), true))
                    .collect::<Result<Vec<_>>>()?
                    .into_iter()
                    .all(|v| v);
            let manager_status = manager::manager_status(root).ok();
            let configured_auto_start = state
                .as_ref()
                .map(|s| s.0.background_manager.auto_start)
                .unwrap_or(false);
            let background_manager = manager_status.unwrap_or_else(|| json!({"available":false,"state":"stopped","auto_start_configured":configured_auto_start}));
            if human {
                println!(
                    "{} {}\n{} {}\n{} {}\n{} {}",
                    style::secondary("Version:"),
                    style::secondary(env!("CARGO_PKG_VERSION")),
                    style::primary("Installation:"),
                    if ready {
                        style::success("Ready")
                    } else {
                        style::warning("Incomplete — run opx-connect init")
                    },
                    style::primary("Registered servers:"),
                    style::brand(&count.map_or("unknown".into(), |n| n.to_string())),
                    style::secondary("Background manager:"),
                    if background_manager["manager"]["state"] == "running" {
                        style::success("Running")
                    } else {
                        style::secondary("Stopped")
                    }
                );
            }
            Ok(
                json!({"version":env!("CARGO_PKG_VERSION"),"initialized":ready,"registered_servers":count,"background_manager":background_manager}),
            )
        }
        "list" => {
            let (_, registry) = config::load(root)?;
            if human {
                if registry.servers.is_empty() {
                    println!("{}", style::secondary("No servers registered."));
                }
                for server in &registry.servers {
                    println!(
                        "{}  {}  {}:{}  {}",
                        style::brand(&server.id.to_string()),
                        style::primary(&server.name.escape_default().to_string()),
                        style::secondary(&server.host.escape_default().to_string()),
                        style::secondary(&server.port.to_string()),
                        style::secondary(&server.verification.status)
                    );
                }
            }
            Ok(json!({"servers":registry.servers}))
        }
        "config show" => {
            let (c, _) = config::load(root)?;
            if human {
                println!(
                    "{}",
                    style::primary(&serde_json::to_string_pretty(&c).unwrap())
                )
            }
            Ok(json!(c))
        }
        _ => unreachable!(),
    }
}
