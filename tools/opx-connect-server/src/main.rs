use clap::{Parser, Subcommand};
use opx_connect_server::{
    class_list, config::ServerConfig, grant_namespace, initialize, namespace_list, register_volume,
    serve, server_status, ssh_bridge, volume_classes_set, volume_inspect, volume_list,
    volume_remove, volume_set,
};
use serde_json::json;
use std::path::PathBuf;

const DEFAULT_CONFIG: &str = "/etc/opx-connect-server/server.toml";
const DEFAULT_SOCKET: &str = "/run/opx-connect-server/storage.sock";

#[derive(Parser)]
#[command(
    version,
    about = "Linux OPX Connect managed-storage service and administration CLI"
)]
struct Cli {
    #[arg(long, global = true, default_value = DEFAULT_CONFIG)]
    config: PathBuf,
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    Init,
    Serve,
    SshBridge {
        #[arg(long, default_value = DEFAULT_SOCKET)]
        socket: PathBuf,
    },
    Status,
    Volume {
        #[command(subcommand)]
        action: VolumeAction,
    },
    Namespace {
        #[command(subcommand)]
        action: NamespaceAction,
    },
    StorageClass {
        #[command(subcommand)]
        action: StorageClassAction,
    },
}

#[derive(Subcommand)]
enum VolumeAction {
    Register {
        #[arg(long)]
        path: PathBuf,
        #[arg(long, default_value_t = 100)]
        priority: i32,
        #[arg(long, value_delimiter = ',')]
        classes: Vec<String>,
        #[arg(long, default_value_t = 0)]
        min_free_bytes: u64,
    },
    List,
    Inspect {
        id: String,
    },
    Set {
        id: String,
        #[arg(long, conflicts_with = "disable")]
        enable: bool,
        #[arg(long)]
        disable: bool,
        #[arg(long)]
        priority: Option<i32>,
        #[arg(long)]
        min_free_bytes: Option<u64>,
        #[arg(long, value_delimiter = ',')]
        classes: Option<Vec<String>>,
    },
    Remove {
        id: String,
    },
}
#[derive(Subcommand)]
enum NamespaceAction {
    Grant {
        #[arg(long)]
        app_id: String,
        #[arg(long)]
        uid: u32,
        #[arg(long, default_value = "read_write")]
        permissions: String,
    },
    List,
}
#[derive(Subcommand)]
enum StorageClassAction {
    List,
}

fn main() {
    let cli = Cli::parse();
    if let Action::SshBridge { socket } = &cli.action {
        if let Err(error) = ssh_bridge(socket) {
            eprintln!("{}: {}", error.code, error.message);
            std::process::exit(1);
        }
        return;
    }
    let result = run(cli);
    match result {
        Ok(value) => println!(
            "{}",
            serde_json::to_string(&json!({"schema_version":1,"ok":true,"data":value}))
                .unwrap_or_else(|_| "{\"schema_version\":1,\"ok\":true,\"data\":null}".into())
        ),
        Err(error) => {
            eprintln!("{}",serde_json::to_string(&json!({"schema_version":1,"ok":false,"error":{"code":error.code,"message":error.message}})).unwrap_or_else(|_|"{\"schema_version\":1,\"ok\":false}".into()));
            std::process::exit(1);
        }
    }
}

fn run(cli: Cli) -> Result<serde_json::Value, opx_connect_server::ServerError> {
    match cli.action {
        Action::Init => {
            let config = if cli.config.exists() {
                ServerConfig::load(&cli.config).map_err(|_| opx_connect_server::ServerError {
                    code: "OPX_STORAGE_CONFIG_ERROR",
                    message: "Could not load a valid server configuration.".into(),
                })?
            } else {
                let config = ServerConfig::default();
                ServerConfig::save_new(&cli.config,&config).map_err(|_|opx_connect_server::ServerError{code:"OPX_STORAGE_CONFIG_ERROR",message:"Could not create the server configuration; existing files are never overwritten.".into()})?;
                config
            };
            initialize(&config)?;
            Ok(
                json!({"initialized":true,"config_path":cli.config,"database_path":config.database_path,"socket_path":config.socket_path}),
            )
        }
        Action::Serve => {
            serve(
                ServerConfig::load(&cli.config).map_err(|_| opx_connect_server::ServerError {
                    code: "OPX_STORAGE_CONFIG_ERROR",
                    message: "Could not load a valid server configuration.".into(),
                })?,
            )
        }
        Action::SshBridge { socket } => {
            ssh_bridge(&socket)?;
            Ok(json!({"bridge_closed":true}))
        }
        Action::Status => {
            let config =
                ServerConfig::load(&cli.config).map_err(|_| opx_connect_server::ServerError {
                    code: "OPX_STORAGE_CONFIG_ERROR",
                    message: "Could not load a valid server configuration.".into(),
                })?;
            server_status(&config)
        }
        Action::Volume { action } => {
            let config =
                ServerConfig::load(&cli.config).map_err(|_| opx_connect_server::ServerError {
                    code: "OPX_STORAGE_CONFIG_ERROR",
                    message: "Could not load a valid server configuration.".into(),
                })?;
            match action {
                VolumeAction::Register {
                    path,
                    priority,
                    classes,
                    min_free_bytes,
                } => register_volume(&config, &path, priority, &classes, min_free_bytes),
                VolumeAction::List => volume_list(&config),
                VolumeAction::Inspect { id } => volume_inspect(&config, &id),
                VolumeAction::Set {
                    id,
                    enable,
                    disable,
                    priority,
                    min_free_bytes,
                    classes,
                } => {
                    volume_set(
                        &config,
                        &id,
                        if enable {
                            Some(true)
                        } else if disable {
                            Some(false)
                        } else {
                            None
                        },
                        priority,
                        min_free_bytes,
                    )?;
                    if let Some(classes) = classes {
                        volume_classes_set(&config, &id, &classes)
                    } else {
                        volume_inspect(&config, &id)
                    }
                }
                VolumeAction::Remove { id } => volume_remove(&config, &id),
            }
        }
        Action::Namespace { action } => {
            let config =
                ServerConfig::load(&cli.config).map_err(|_| opx_connect_server::ServerError {
                    code: "OPX_STORAGE_CONFIG_ERROR",
                    message: "Could not load a valid server configuration.".into(),
                })?;
            match action {
                NamespaceAction::Grant {
                    app_id,
                    uid,
                    permissions,
                } => grant_namespace(&config, &app_id, uid, &permissions),
                NamespaceAction::List => namespace_list(&config),
            }
        }
        Action::StorageClass { action } => {
            let config =
                ServerConfig::load(&cli.config).map_err(|_| opx_connect_server::ServerError {
                    code: "OPX_STORAGE_CONFIG_ERROR",
                    message: "Could not load a valid server configuration.".into(),
                })?;
            match action {
                StorageClassAction::List => class_list(&config),
            }
        }
    }
}
