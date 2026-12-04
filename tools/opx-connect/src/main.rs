mod cli;
mod config;
mod connection;
mod connectivity;
mod doctor;
mod error;
mod files;
mod input;
mod interactive;
mod keys;
mod managed_storage;
mod manager;
mod output;
mod paths;
mod server_info;
mod setup;
mod ssh;
mod style;
mod sync;
mod terminal;

use clap::Parser;
use std::{io::IsTerminal, process::ExitCode};

fn main() -> ExitCode {
    let cli = match cli::Cli::try_parse() {
        Ok(v) => v,
        Err(e) => {
            if std::env::args_os().any(|a| a == "--json") {
                return output::finish(
                    "cli",
                    true,
                    Err(error::Error(
                        2,
                        "INVALID_ARGUMENT",
                        "Invalid command or arguments for JSON mode.",
                        None,
                    )),
                )
                .into();
            }
            let code = e.exit_code() as u8;
            let _ = e.print();
            return code.into();
        }
    };
    let stdout_terminal = std::io::stdout().is_terminal();
    let stdin_terminal = std::io::stdin().is_terminal();
    if let Some(action) = cli.action {
        match action {
            cli::Action::Daemon {
                action: cli::DaemonAction::Run,
            } => output::finish(
                "daemon run",
                false,
                paths::root()
                    .and_then(|root| manager::manager_run(&root).map(|_| serde_json::Value::Null)),
            )
            .into(),
            cli::Action::Daemon { action } => {
                let (operation, json) = match action {
                    cli::DaemonAction::Start { json } => ("start", json),
                    cli::DaemonAction::Stop { json } => ("stop", json),
                    cli::DaemonAction::Restart { json } => ("restart", json),
                    cli::DaemonAction::Status { json } => ("status", json),
                    cli::DaemonAction::Install => ("install", false),
                    cli::DaemonAction::Uninstall => ("uninstall", false),
                    cli::DaemonAction::Enable => ("enable", false),
                    cli::DaemonAction::Disable => ("disable", false),
                    cli::DaemonAction::Run => unreachable!(),
                };
                output::finish(
                    operation,
                    json,
                    paths::root().and_then(|root| manager::run_cli(&root, operation, None, json)),
                )
                .into()
            }
            cli::Action::Connect { server_id, json } => output::finish(
                "connect",
                json,
                paths::root()
                    .and_then(|root| manager::run_cli(&root, "connect", Some(&server_id), json)),
            )
            .into(),
            cli::Action::Disconnect { server_id, json } => output::finish(
                "disconnect",
                json,
                paths::root()
                    .and_then(|root| manager::run_cli(&root, "disconnect", Some(&server_id), json)),
            )
            .into(),
            cli::Action::Reconnect { server_id, json } => output::finish(
                "reconnect",
                json,
                paths::root()
                    .and_then(|root| manager::run_cli(&root, "reconnect", Some(&server_id), json)),
            )
            .into(),
            cli::Action::Pause => output::finish(
                "pause",
                false,
                paths::root().and_then(|root| manager::run_cli(&root, "pause", None, false)),
            )
            .into(),
            cli::Action::Resume => output::finish(
                "resume",
                false,
                paths::root().and_then(|root| manager::run_cli(&root, "resume", None, false)),
            )
            .into(),
            cli::Action::Capabilities { json } => {
                output::finish("capabilities", json, Ok(manager::capabilities())).into()
            }
            cli::Action::Setup { no_animation } | cli::Action::Add { no_animation } => {
                let name = if matches!(action, cli::Action::Add { .. }) {
                    "add"
                } else {
                    "setup"
                };
                let result = paths::root().and_then(|root| {
                    setup::run(&root, no_animation)?;
                    interactive::menu(&root)?;
                    Ok(serde_json::Value::Null)
                });
                output::finish(name, false, result).into()
            }
            cli::Action::Test {
                server_id,
                host,
                username,
                port,
                json,
                no_animation,
                fresh,
            } => {
                let progressive = !json && !no_animation && stdout_terminal && stdin_terminal;
                let result = paths::root().and_then(|root| match (server_id, host) {
                    (Some(id), None) => cli::run_profile_test_mode(&root, &id, !json && stdout_terminal, progressive, !json && stdout_terminal && stdin_terminal, fresh),
                    (None, Some(host)) => cli::run_test(host, username, port, !json, progressive, !json && stdout_terminal && stdin_terminal),
                    _ => Err(error::Error(2, "INVALID_ARGUMENT", "Provide either a registered server ID/name or --host with explicit connection details.", None)),
                });
                output::finish("test", json, result).into()
            }
            cli::Action::Info { server_id, json } => output::finish(
                "info",
                json,
                paths::root().and_then(|root| cli::run_profile_info(&root, &server_id, !json)),
            )
            .into(),
            cli::Action::Refresh {
                server_id,
                json,
                no_animation,
            } => {
                let progressive = !json && !no_animation && stdout_terminal && stdin_terminal;
                let result = paths::root().and_then(|root| {
                    cli::run_profile_test_mode(
                        &root,
                        &server_id,
                        !json && stdout_terminal,
                        progressive,
                        !json && stdout_terminal && stdin_terminal,
                        false,
                    )
                });
                output::finish("refresh", json, result).into()
            }
            cli::Action::Edit { server_id } => output::finish(
                "edit",
                false,
                paths::root().and_then(|root| {
                    interactive::edit_server_cli(&root, &server_id).map(|_| serde_json::Value::Null)
                }),
            )
            .into(),
            cli::Action::Remove { server_id } => output::finish(
                "remove",
                false,
                paths::root().and_then(|root| {
                    interactive::remove_server_cli(&root, &server_id)
                        .map(|_| serde_json::Value::Null)
                }),
            )
            .into(),
            cli::Action::Ssh { server_id } => output::finish(
                "ssh",
                false,
                paths::root().and_then(|root| {
                    interactive::ssh_server_cli(&root, &server_id).map(|_| serde_json::Value::Null)
                }),
            )
            .into(),
            cli::Action::Sync { action } => {
                let (command, json) = action.output();
                output::finish(
                    command,
                    json,
                    paths::root().and_then(|root| sync::run(&root, action)),
                )
                .into()
            }
            cli::Action::Files { action } => {
                let (command, json) = match &action {
                    files::FileAction::List { json, .. } => ("files list", *json),
                    files::FileAction::Stat { json, .. } => ("files stat", *json),
                    files::FileAction::Read { json, .. } => ("files read", *json),
                    files::FileAction::Upload { json, .. } => ("files upload", *json),
                    files::FileAction::Download { json, .. } => ("files download", *json),
                    files::FileAction::Mkdir { json, .. } => ("files mkdir", *json),
                    files::FileAction::Delete { json, .. } => ("files delete", *json),
                    files::FileAction::Rename { json, .. } => ("files rename", *json),
                };
                output::finish(
                    command,
                    json,
                    paths::root().and_then(|root| files::run(&root, action)),
                )
                .into()
            }
            cli::Action::ManagedStorage { action } => {
                let (command, json) = action.output();
                output::finish(
                    command,
                    json,
                    paths::root().and_then(|root| managed_storage::run(&root, action)),
                )
                .into()
            }
            cli::Action::Keys { action } => {
                let json = matches!(
                    &action,
                    cli::KeysAction::List { json: true } | cli::KeysAction::Info { json: true, .. }
                );
                output::finish(
                    "keys",
                    json,
                    paths::root().and_then(|root| cli::run_keys(&root, action, !json)),
                )
                .into()
            }
            cli::Action::Auth { action } => match action {
                cli::AuthAction::Status { server_id, json } => output::finish(
                    "auth status",
                    json,
                    paths::root().and_then(|root| cli::run_auth_status(&root, &server_id, !json)),
                )
                .into(),
                cli::AuthAction::Test { server_id, json } => {
                    let interactive = !json && stdin_terminal && stdout_terminal;
                    output::finish(
                        "auth test",
                        json,
                        paths::root().and_then(|root| {
                            cli::run_profile_test(
                                &root,
                                &server_id,
                                !json && stdout_terminal,
                                !json && stdin_terminal && stdout_terminal,
                                interactive,
                            )
                        }),
                    )
                    .into()
                }
                cli::AuthAction::Configure { server_id } => output::finish(
                    "auth configure",
                    false,
                    paths::root().and_then(|root| {
                        interactive::ssh_access_cli(&root, &server_id)
                            .map(|_| serde_json::Value::Null)
                    }),
                )
                .into(),
            },
            action => {
                let (name, json) = action.args();
                let progressive = name == "doctor"
                    && !json
                    && !action.no_animation()
                    && stdout_terminal
                    && stdin_terminal;
                output::finish(
                    name,
                    json,
                    paths::root().and_then(|root| cli::run(name, &root, !json, progressive)),
                )
                .into()
            }
        }
    } else {
        output::finish(
            "menu",
            false,
            paths::root()
                .and_then(|root| interactive::menu(&root).map(|_| serde_json::Value::Null)),
        )
        .into()
    }
}
