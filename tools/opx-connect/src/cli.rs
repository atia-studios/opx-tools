use crate::{
    config, connection,
    connectivity::ServerDetails,
    doctor,
    error::{Error, Result},
    paths, setup, style,
};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use std::path::Path;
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

    Config {
        #[command(subcommand)]
        action: ConfigAction,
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
    let profile = find_profile(root, selector)?;
    let details = profile.details();
    let outcome = connection::verify(&details, progressive, human, |key| {
        interactive.then(|| setup::confirm_unknown_key(key, &profile.host))
    });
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
            json!({"id":profile.id,"connection_verified":true,"server_info":info.value(),"persisted":true})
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

pub fn run_profile_info(root: &Path, selector: &str, human: bool) -> Result<Value> {
    let profile = find_profile(root, selector)?;
    if human {
        crate::interactive::display_info(&profile);
    }
    Ok(json!({"server":profile}))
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
                    style::secondary("Not implemented")
                );
            }
            Ok(
                json!({"version":env!("CARGO_PKG_VERSION"),"initialized":ready,"registered_servers":count,"background_manager":{"available":false,"state":"not_implemented","auto_start_configured":state.map(|s|s.0.background_manager.auto_start)}}),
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
