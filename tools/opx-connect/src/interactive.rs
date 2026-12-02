use crate::{
    cli, config, connection, connectivity, error::Result, input, keys, manager, server_info, setup,
    style,
};
use std::{
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
};

pub fn wait_for_menu() -> io::Result<bool> {
    print!("\nPress Enter to return to the main menu...");
    io::stdout().flush()?;
    Ok(input::read_line().is_some())
}

fn wait_for_server() -> io::Result<bool> {
    print!("\nPress Enter to return to server management...");
    io::stdout().flush()?;
    Ok(input::read_line().is_some())
}

fn heading() {
    println!(
        "\n{}\n{}\n{}\n{}",
        style::brand("OPX CONNECT"),
        style::secondary(&format!("v{}", env!("CARGO_PKG_VERSION"))),
        style::secondary("Private infrastructure management"),
        style::separator("----------------------------------------")
    );
}

fn safe(value: &str) -> String {
    value.escape_default().to_string()
}

struct ManagerSnapshot {
    status: Option<serde_json::Value>,
    unavailable_label: &'static str,
}

fn manager_snapshot(root: &Path) -> ManagerSnapshot {
    match manager::manager_status(root) {
        Ok(status) => ManagerSnapshot {
            status: Some(status),
            unavailable_label: "Running",
        },
        Err(error) if error.1 == "MANAGER_NOT_RUNNING" => ManagerSnapshot {
            status: None,
            unavailable_label: "Stopped",
        },
        Err(_) => ManagerSnapshot {
            status: None,
            unavailable_label: "Unavailable",
        },
    }
}

fn manager_server(
    status: Option<&serde_json::Value>,
    id: uuid::Uuid,
) -> Option<&serde_json::Value> {
    status?
        .get("servers")?
        .as_array()?
        .iter()
        .find(|server| server["id"] == id.to_string())
}

fn connection_state(
    profile: &config::Profile,
    status: Option<&serde_json::Value>,
    unavailable_label: &str,
) -> String {
    let Some(manager) = status else {
        return unavailable_label.into();
    };
    if manager
        .pointer("/manager/paused")
        .and_then(serde_json::Value::as_bool)
        == Some(true)
    {
        return "Paused".into();
    }
    manager_server(Some(manager), profile.id)
        .and_then(|server| server.pointer("/connection/state"))
        .and_then(serde_json::Value::as_str)
        .map(state_label)
        .unwrap_or_else(|| "Disconnected".into())
}

fn state_label(state: &str) -> String {
    match state {
        "connected" => style::success("Connected"),
        "connecting" => style::progress("Connecting"),
        "reconnecting" => style::warning("Reconnecting"),
        "authentication_required" => style::warning("Authentication required"),
        "security_blocked" => style::error("Security blocked"),
        "unreachable" => style::error("Unreachable"),
        "paused" => style::warning("Paused"),
        "disconnecting" => style::progress("Disconnecting"),
        "error" => style::error("Connection error"),
        _ => style::secondary("Disconnected").to_string(),
    }
}

fn print_manager_error(error: &crate::error::Error) {
    if error.1 == "IPC_REQUEST_FAILED"
        && let Some(details) = error.3.as_ref()
        && let (Some(code), Some(message)) = (
            details.get("code").and_then(serde_json::Value::as_str),
            details.get("message").and_then(serde_json::Value::as_str),
        )
    {
        println!("{}: {}", style::error(code), style::primary(message));
    } else {
        println!("{}: {}", style::error(error.1), style::primary(error.2));
    }
}

fn offer_auto_connect_for_new_profiles(root: &Path, previous: &config::Registry) -> Result<()> {
    if !cfg!(unix) {
        println!(
            "{}",
            style::secondary(
                "Persistent connection preferences are unavailable on Windows; direct SSH remains available."
            )
        );
        return Ok(());
    }
    let (_, current) = config::load(root)?;
    for profile in current
        .servers
        .iter()
        .filter(|profile| !previous.servers.iter().any(|old| old.id == profile.id))
    {
        println!(
            "\n{}\n\nWould you like OPX Connect to keep this server connected automatically?\n{}\n{}",
            style::success("Your server has been successfully added."),
            style::option("[1] Enable automatic connection"),
            style::option("[2] Keep manual connection")
        );
        print!("{} ", style::primary("Select an option:"));
        io::stdout().flush()?;
        if input::read_line()
            .as_deref()
            .is_some_and(|answer| answer.trim() == "1")
        {
            let mut replacement = profile.clone();
            replacement.connection.auto_connect = true;
            config::replace_profile(root, profile, replacement)?;
            notify_registry_reload(root);
            if manager_snapshot(root).status.is_some() {
                println!(
                    "{}",
                    style::secondary(
                        "The manager received the preference; check the server screen for its actual connection state."
                    )
                );
            } else {
                println!(
                    "{}",
                    style::secondary("The preference is saved. Start the manager to apply it.")
                );
            }
            let _ = wait_for_menu()?;
        }
    }
    Ok(())
}

fn dashboard(root: &Path, registry: &config::Registry) -> Result<Option<uuid::Uuid>> {
    let status = manager_snapshot(root);
    heading();
    match status.status.as_ref() {
        Some(value) => {
            let paused = value
                .pointer("/manager/paused")
                .and_then(serde_json::Value::as_bool)
                == Some(true);
            let servers = value
                .get("servers")
                .and_then(serde_json::Value::as_array)
                .cloned()
                .unwrap_or_default();
            let active = servers
                .iter()
                .filter(|server| {
                    server
                        .pointer("/connection/state")
                        .and_then(serde_json::Value::as_str)
                        == Some("connected")
                })
                .count();
            println!(
                "Connection manager: {}\nActive connections: {} of {}\n",
                if paused {
                    style::warning("Running — paused")
                } else {
                    style::success("Running")
                },
                active,
                servers.len()
            );
        }
        None => println!(
            "Connection manager: {}\n",
            style::secondary(status.unavailable_label)
        ),
    }
    println!(
        "{} ({})\n",
        style::primary("YOUR SERVERS"),
        style::brand(&registry.servers.len().to_string())
    );
    for (index, profile) in registry.servers.iter().enumerate() {
        let info = profile.server_info.as_ref();
        let os = info
            .and_then(|value| value.os_name.as_deref())
            .unwrap_or("Unavailable");
        let version = info
            .and_then(|value| value.os_version.as_deref())
            .unwrap_or("");
        let cores = info
            .and_then(|value| value.logical_cpu_cores)
            .map_or_else(|| "Unavailable".into(), |value| value.to_string());
        let memory = info.map_or_else(
            || "Unavailable".into(),
            |value| server_info::format_bytes(value.memory_total_bytes),
        );
        let state = connection_state(profile, status.status.as_ref(), status.unavailable_label);
        let retry = manager_server(status.status.as_ref(), profile.id)
            .and_then(|server| server.pointer("/connection/next_retry_seconds"))
            .and_then(serde_json::Value::as_u64);
        println!(
            "{} {}\n    Cached information: {} {} | {} CPU cores | {} RAM\n    Connection: {}{}\n    Automatic connection: {}\n",
            style::option(&format!("[{}]", index + 1)),
            style::primary(&safe(&profile.name)),
            style::secondary(&safe(os)),
            style::secondary(&safe(version)),
            style::secondary(&cores),
            style::secondary(&memory),
            state,
            retry.map_or(String::new(), |seconds| format!(
                " — next attempt in {seconds}s"
            )),
            match (cfg!(unix), profile.connection.auto_connect) {
                (true, true) => "Enabled",
                (true, false) => "Disabled (manual connection)",
                (false, true) => "Enabled (Unix manager only)",
                (false, false) => "Disabled (Unix manager only)",
            }
        );
    }
    let add = registry.servers.len() + 1;
    let manager_option = add + 1;
    let refresh = add + 1 + usize::from(cfg!(unix));
    let doctor = refresh + 1;
    let settings = refresh + 2;
    let exit = refresh + 3;
    println!(
        "{}\n",
        style::separator("----------------------------------------")
    );
    let mut options = vec![(add, "Add another server")];
    if cfg!(unix) {
        options.push((manager_option, "Connection manager"));
    }
    options.extend([
        (refresh, "Refresh dashboard"),
        (doctor, "System diagnostics"),
        (settings, "Settings"),
    ]);
    for (number, label) in options {
        println!(
            "{} {}",
            style::option(&format!("[{number}]")),
            style::primary(label)
        );
    }
    println!(
        "{} {}",
        style::option(&format!("[{exit}]")),
        style::primary("Exit")
    );
    print!("\n{} ", style::primary("Select an option:"));
    io::stdout().flush()?;
    let Some(choice) = input::read_line() else {
        return Ok(None);
    };
    let Ok(number) = choice.trim().parse::<usize>() else {
        println!("{}", style::warning("Choose one of the numbered options."));
        let _ = wait_for_menu()?;
        return Ok(Some(uuid::Uuid::nil()));
    };
    if (1..=registry.servers.len()).contains(&number) {
        return Ok(Some(registry.servers[number - 1].id));
    }
    if number == add {
        if let Err(error) = setup::run(root, false) {
            eprintln!(
                "{}: {}",
                style::stderr_error(error.1),
                style::stderr_primary(error.2)
            );
            let _ = wait_for_menu()?;
        } else {
            offer_auto_connect_for_new_profiles(root, registry)?;
        }
    } else if cfg!(unix) && number == manager_option {
        connection_manager_menu(root)?;
    } else if number == refresh {
        return Ok(Some(uuid::Uuid::nil()));
    } else if number == doctor {
        if let Err(error) = cli::run("doctor", root, true, true) {
            eprintln!(
                "{}: {}",
                style::stderr_error(error.1),
                style::stderr_primary(error.2)
            );
        }
        let _ = wait_for_menu()?;
    } else if number == settings {
        settings_menu(root)?;
    } else if number != exit {
        println!("{}", style::warning("That option is not available."));
        let _ = wait_for_menu()?;
    } else {
        return Ok(None);
    }
    Ok(Some(uuid::Uuid::nil()))
}

fn connection_manager_menu(root: &Path) -> Result<()> {
    loop {
        let status = manager_snapshot(root);
        println!("\n{}", style::brand("OPX CONNECT — CONNECTION MANAGER"));
        if let Some(status) = &status.status {
            let servers = status
                .get("servers")
                .and_then(serde_json::Value::as_array)
                .cloned()
                .unwrap_or_default();
            let paused = status
                .pointer("/manager/paused")
                .and_then(serde_json::Value::as_bool)
                == Some(true);
            let count = |state: &str| {
                servers
                    .iter()
                    .filter(|server| {
                        server
                            .pointer("/connection/state")
                            .and_then(serde_json::Value::as_str)
                            == Some(state)
                    })
                    .count()
            };
            println!(
                "\nManager status: {}\nRegistered servers: {}\nConnected: {}\nReconnecting: {}\nDisconnected: {}\n",
                if paused {
                    "Running — paused"
                } else {
                    "Running"
                },
                servers.len(),
                count("connected"),
                count("reconnecting") + count("connecting"),
                count("disconnected")
            );
            if paused {
                println!(
                    "{}\n{}\n{}\n{}",
                    style::option("[1] Resume all managed connections"),
                    style::option("[2] Refresh connection status"),
                    style::option("[3] Recent connection events"),
                    style::option("[4] Stop manager")
                );
            } else {
                println!(
                    "{}\n{}\n{}\n{}",
                    style::option("[1] Pause all managed connections"),
                    style::option("[2] Refresh connection status"),
                    style::option("[3] Recent connection events"),
                    style::option("[4] Stop manager")
                );
            }
            println!("{}", style::option("[5] Back to dashboard"));
        } else {
            println!(
                "\nManager status: {}\n\nThe manager is not responding to local IPC.",
                style::secondary(status.unavailable_label)
            );
            println!(
                "{}\n{}",
                style::option("[1] Start background manager"),
                style::option("[2] Back to dashboard")
            );
        }
        print!("{} ", style::primary("Select an option:"));
        io::stdout().flush()?;
        let Some(choice) = input::read_line() else {
            return Ok(());
        };
        match (status.status.is_some(), choice.trim()) {
            (false, "1") => {
                match manager::start(root) {
                    Ok(_) => println!(
                        "{}",
                        style::success("The manager started and confirmed its IPC endpoint.")
                    ),
                    Err(error) => {
                        println!("{}: {}", style::error(error.1), style::primary(error.2))
                    }
                }
                let _ = wait_for_menu()?;
            }
            (false, "2") | (true, "5") => return Ok(()),
            (true, "1") => {
                let paused = status
                    .status
                    .as_ref()
                    .and_then(|value| value.pointer("/manager/paused"))
                    .and_then(serde_json::Value::as_bool)
                    == Some(true);
                if !paused
                    && status
                        .status
                        .as_ref()
                        .and_then(|value| value.get("servers"))
                        .and_then(serde_json::Value::as_array)
                        .is_some_and(|servers| {
                            servers.iter().any(|server| {
                                server
                                    .pointer("/connection/state")
                                    .and_then(serde_json::Value::as_str)
                                    == Some("connected")
                            })
                        })
                {
                    println!(
                        "{}",
                        style::warning(
                            "Pausing closes managed SSH transports and may interrupt terminals sharing them."
                        )
                    );
                    print!("{} ", style::primary("Pause all connections? [y/N]:"));
                    io::stdout().flush()?;
                    if !input::read_line()
                        .is_some_and(|answer| answer.trim().eq_ignore_ascii_case("y"))
                    {
                        continue;
                    }
                }
                manager_action(root, if paused { "resume" } else { "pause" }, None, false)?;
            }
            (true, "2") => {}
            (true, "3") => recent_events_menu(root)?,
            (true, "4") => {
                println!(
                    "{}",
                    style::warning(
                        "Stopping closes all manager-owned SSH connections and may disconnect attached terminals."
                    )
                );
                print!("{} ", style::primary("Stop the connection manager? [y/N]:"));
                io::stdout().flush()?;
                if input::read_line().is_some_and(|answer| answer.trim().eq_ignore_ascii_case("y"))
                {
                    match manager::stop(root) {
                        Ok(_) => println!(
                            "{}",
                            style::success(
                                "Manager stopped and released its IPC endpoint. Managed transports are closed."
                            )
                        ),
                        Err(error) => {
                            println!("{}: {}", style::error(error.1), style::primary(error.2))
                        }
                    }
                    let _ = wait_for_menu()?;
                }
            }
            _ => println!("{}", style::warning("Choose one of the displayed options.")),
        }
    }
}

fn manager_action(
    root: &Path,
    operation: &str,
    server_id: Option<&str>,
    return_to_server: bool,
) -> Result<()> {
    match manager::client_command(root, operation, server_id) {
        Ok(value) => println!(
            "{}",
            style::success(&format!(
                "Manager state: {}",
                value
                    .pointer("/manager/paused")
                    .and_then(serde_json::Value::as_bool)
                    .map_or_else(
                        || value
                            .pointer("/connection/state")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("request accepted")
                            .to_owned(),
                        |paused| if paused {
                            "paused".into()
                        } else {
                            "running".into()
                        }
                    )
            ))
        ),
        Err(error) => print_manager_error(&error),
    }
    if return_to_server {
        let _ = wait_for_server()?;
    } else {
        let _ = wait_for_menu()?;
    }
    Ok(())
}

fn recent_events_menu(root: &Path) -> Result<()> {
    println!("\n{}", style::brand("RECENT CONNECTION EVENTS"));
    match manager::recent_events(root) {
        Ok(value) => {
            let events = value
                .get("events")
                .and_then(serde_json::Value::as_array)
                .cloned()
                .unwrap_or_default();
            if events.is_empty() {
                println!(
                    "{}",
                    style::secondary("No events recorded during this manager session.")
                );
            }
            for event in events {
                let timestamp = event
                    .get("timestamp")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("time unavailable");
                let level = event
                    .get("level")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("INFO");
                let message = event
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("Event details unavailable");
                println!(
                    "{}  {}  {}",
                    style::secondary(timestamp),
                    if level == "WARN" {
                        style::warning(level)
                    } else {
                        style::secondary(level)
                    },
                    style::primary(&safe(message))
                );
            }
        }
        Err(error) => println!("{}: {}", style::error(error.1), style::primary(error.2)),
    }
    let _ = wait_for_menu()?;
    Ok(())
}

fn status_label(profile: &config::Profile) -> String {
    match profile.verification.status.as_str() {
        "verified" => profile.verification.last_success_at.as_ref().map_or_else(
            || "Verified".into(),
            |timestamp| format!("Verified — last successful check {timestamp}"),
        ),
        "unreachable" => "Unreachable".into(),
        "authentication_required" => "Authentication required".into(),
        "security_warning" => "Security warning".into(),
        "verification_failed" => "Verification failed".into(),
        _ => "Not tested".into(),
    }
}

fn ssh_keys_menu(root: &Path) -> Result<()> {
    loop {
        println!(
            "\n{}\n\n{}\n{}\n{}\n{}",
            style::brand("OPX CONNECT — SSH KEYS"),
            style::option("[1] View available SSH keys"),
            style::option("[2] Create a new SSH key"),
            style::option("[3] Import an existing SSH identity reference"),
            style::option("[4] Back")
        );
        print!("{} ", style::primary("Select an option:"));
        io::stdout().flush()?;
        match input::read_line().as_deref().map(str::trim) {
            Some("1") => {
                if let Err(error) = cli::run_keys(root, cli::KeysAction::List { json: false }, true)
                {
                    println!("{}: {}", style::error(error.1), style::primary(error.2));
                }
                let _ = wait_for_menu()?;
            }
            Some("2") => {
                if let Err(error) = cli::run_keys(root, cli::KeysAction::Generate, true) {
                    println!("{}: {}", style::error(error.1), style::primary(error.2));
                }
                let _ = wait_for_menu()?;
            }
            Some("3") => {
                if let Err(error) = cli::run_keys(root, cli::KeysAction::AddReference, true) {
                    println!("{}: {}", style::error(error.1), style::primary(error.2));
                }
                let _ = wait_for_menu()?;
            }
            Some("4") | None => return Ok(()),
            _ => println!("{}", style::warning("Choose 1, 2, 3 or 4.")),
        }
    }
}

fn settings_menu(root: &Path) -> Result<()> {
    loop {
        println!(
            "\n{}\n\n{}\n{}\n{}\n{}",
            style::brand("OPX CONNECT — SETTINGS"),
            style::option("[1] View configuration"),
            style::option("[2] View configuration directory"),
            style::option("[3] Manage SSH keys"),
            style::option("[4] Back to dashboard")
        );
        print!("{} ", style::primary("Select an option:"));
        io::stdout().flush()?;
        match input::read_line().as_deref().map(str::trim) {
            Some("1") => {
                if let Err(error) = cli::run("config show", root, true, false) {
                    eprintln!("{}", style::error(error.2));
                }
                let _ = wait_for_menu()?;
            }
            Some("2") => {
                println!(
                    "{}",
                    style::primary(&safe(&root.join("config").display().to_string()))
                );
                let _ = wait_for_menu()?;
            }
            Some("3") => ssh_keys_menu(root)?,
            Some("4") | None => return Ok(()),
            _ => println!("{}", style::warning("Choose 1, 2, 3 or 4.")),
        }
    }
}

pub fn display_info(profile: &config::Profile) {
    let info = profile.server_info.as_ref();
    println!(
        "\n{}\n\n{} {}\n\n{}",
        style::brand(&safe(&profile.name)),
        style::primary("Last connection:"),
        style::secondary(&safe(&status_label(profile))),
        style::separator("----------------------------------------")
    );
    let fields = [
        ("IP address:", safe(&profile.host)),
        ("SSH port:", profile.port.to_string()),
        ("Username:", safe(&profile.username)),
        (
            "Hostname:",
            safe(
                info.and_then(|value| value.hostname.as_deref())
                    .unwrap_or("Unavailable"),
            ),
        ),
        ("Operating system:", safe(&os_label(info))),
        (
            "Architecture:",
            safe(
                info.and_then(|value| value.architecture.as_deref())
                    .unwrap_or("Unavailable"),
            ),
        ),
        (
            "CPU cores:",
            info.and_then(|value| value.logical_cpu_cores)
                .map_or_else(|| "Unavailable".into(), |value| value.to_string()),
        ),
        (
            "Total memory:",
            server_info::format_bytes(info.and_then(|value| value.memory_total_bytes)),
        ),
        (
            "Root filesystem:",
            server_info::format_bytes(info.and_then(|value| value.root_filesystem_total_bytes)),
        ),
        (
            "Available storage:",
            server_info::format_bytes(info.and_then(|value| value.root_filesystem_available_bytes)),
        ),
        ("Authentication:", safe(&authentication_label(profile))),
    ];
    for (label, value) in fields {
        println!("{:<20} {}", style::primary(label), style::primary(&value));
    }
    println!(
        "\n{}\n\n{}",
        style::separator("----------------------------------------"),
        style::secondary(&format!(
            "Information: Last retrieved {}",
            info.and_then(|value| value.retrieved_at.as_deref())
                .unwrap_or("unavailable")
        ))
    );
}

fn os_label(info: Option<&server_info::ServerInfo>) -> String {
    match info {
        Some(info) => match (info.os_name.as_deref(), info.os_version.as_deref()) {
            (Some(name), Some(version)) => format!("{name} {version}"),
            (Some(name), None) => name.to_owned(),
            _ => "Unavailable".into(),
        },
        None => "Unavailable".into(),
    }
}

fn selected_profile(root: &Path, id: uuid::Uuid) -> Result<Option<config::Profile>> {
    let (_, registry) = config::load(root)?;
    Ok(registry
        .servers
        .into_iter()
        .find(|profile| profile.id == id))
}

fn update_verification(
    root: &Path,
    previous: &config::Profile,
    outcome: std::result::Result<connection::VerifiedServer, connectivity::ConnectionError>,
) -> Result<()> {
    let mut updated = previous.clone();
    updated.verification.last_attempt_at = Some(config::now_timestamp());
    match outcome {
        Ok(verified) => {
            updated.verification.status = "verified".into();
            let timestamp = config::now_timestamp();
            updated.verification.last_attempt_at = Some(timestamp.clone());
            updated.verification.last_success_at = Some(timestamp.clone());
            updated.verification.host_key_type = Some(verified.host_key.key_type);
            updated.verification.host_key_fingerprint = Some(verified.host_key.fingerprint);
            let mut info = verified.info;
            info.retrieved_at = Some(timestamp);
            updated.server_info = Some(info);
            println!(
                "{}",
                style::success("[PASS] Connection and server information verified.")
            );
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
            println!(
                "{} {}",
                style::error("[FAIL]"),
                style::primary(error.message)
            );
        }
    }
    config::replace_profile(root, previous, updated)
}

fn wait_for_edit() -> io::Result<bool> {
    print!("\nPress Enter to return to edit server...");
    io::stdout().flush()?;
    Ok(input::read_line().is_some())
}

#[derive(Clone, Copy)]
enum ProfileField {
    Name,
    Host,
    Username,
    Port,
}

impl ProfileField {
    fn label(self) -> &'static str {
        match self {
            Self::Name => "Server name",
            Self::Host => "IP address or hostname",
            Self::Username => "SSH username",
            Self::Port => "SSH port",
        }
    }

    fn heading(self) -> &'static str {
        match self {
            Self::Name => "RENAME SERVER",
            Self::Host => "CHANGE SERVER ADDRESS",
            Self::Username => "CHANGE SSH USERNAME",
            Self::Port => "CHANGE SSH PORT",
        }
    }

    fn value(self, profile: &config::Profile) -> String {
        match self {
            Self::Name => profile.name.clone(),
            Self::Host => profile.host.clone(),
            Self::Username => profile.username.clone(),
            Self::Port => profile.port.to_string(),
        }
    }

    fn set(self, profile: &mut config::Profile, value: String) {
        match self {
            Self::Name => profile.name = value,
            Self::Host => profile.host = value,
            Self::Username => profile.username = value,
            Self::Port => profile.port = value.parse().expect("validated SSH port"),
        }
    }
}

fn prompt_profile_field(field: ProfileField, profile: &config::Profile) -> Result<Option<String>> {
    loop {
        println!("\n{}", style::brand(field.heading()));
        print!(
            "{} [{}]:\n{}\n\n> ",
            style::primary(field.label()),
            style::secondary(&safe(&field.value(profile))),
            style::secondary("Press Enter to keep the current value, or type q to go back.")
        );
        io::stdout().flush()?;
        let Some(line) = input::read_line() else {
            return Ok(None);
        };
        let value = line.trim();
        if value.eq_ignore_ascii_case("q") || value.eq_ignore_ascii_case("cancel") {
            return Ok(None);
        }
        if value.is_empty() {
            return Ok(Some(field.value(profile)));
        }
        let value = value.to_owned();
        let mut candidate = profile.clone();
        field.set(&mut candidate, value.clone());
        if connectivity::validate(&candidate.details()).is_ok() {
            return Ok(Some(value));
        }
        println!(
            "{}",
            style::warning(match field {
                ProfileField::Name => "Enter a nonempty server name without control characters.",
                ProfileField::Host => "Enter a valid IPv4/IPv6 address or hostname.",
                ProfileField::Username =>
                    "Use letters, digits, underscore, dot or hyphen; the username cannot begin with a hyphen.",
                ProfileField::Port => "Enter a port between 1 and 65535.",
            })
        );
    }
}

fn edit_profile(root: &Path, mut profile: config::Profile) -> Result<()> {
    loop {
        println!(
            "\n{}\n\n{}\n\n{} {}\n{} {}\n{} {}\n{} {}\n\n{}\n{}",
            style::brand("OPX CONNECT — EDIT SERVER"),
            style::primary("Select the information you want to change."),
            style::option("[1] Server name:"),
            style::primary(&safe(&profile.name)),
            style::option("[2] IP address or hostname:"),
            style::primary(&safe(&profile.host)),
            style::option("[3] SSH username:"),
            style::primary(&safe(&profile.username)),
            style::option("[4] SSH port:"),
            style::primary(&profile.port.to_string()),
            style::option("[5] Back to server management"),
            style::primary("Select an option:")
        );
        io::stdout().flush()?;
        let Some(choice) = input::read_line() else {
            return Ok(());
        };
        let field = match choice.trim() {
            "1" => ProfileField::Name,
            "2" => ProfileField::Host,
            "3" => ProfileField::Username,
            "4" => ProfileField::Port,
            "5" | "q" | "cancel" => return Ok(()),
            _ => {
                println!("{}", style::warning("Choose an option from 1 to 5."));
                continue;
            }
        };
        let Some(value) = prompt_profile_field(field, &profile)? else {
            continue;
        };
        let mut replacement = profile.clone();
        field.set(&mut replacement, value);
        if replacement == profile {
            println!("{}", style::secondary("No changes made."));
            continue;
        }

        if matches!(field, ProfileField::Name) {
            config::replace_profile(root, &profile, replacement.clone())?;
            profile = replacement;
            println!("{}", style::success("Server name updated successfully."));
            let _ = wait_for_edit()?;
            continue;
        }

        replacement.authentication.validate_selected_identity()?;
        loop {
            match setup::verify_interactively_with_identity(
                &replacement.details(),
                replacement.authentication.selected_identity_file(),
                true,
            ) {
                Ok(verified) => {
                    let timestamp = config::now_timestamp();
                    replacement.verification.status = "verified".into();
                    replacement.verification.last_attempt_at = Some(timestamp.clone());
                    replacement.verification.last_success_at = Some(timestamp.clone());
                    replacement.verification.host_key_type = Some(verified.host_key.key_type);
                    replacement.verification.host_key_fingerprint =
                        Some(verified.host_key.fingerprint);
                    let mut info = verified.info;
                    info.retrieved_at = Some(timestamp);
                    replacement.server_info = Some(info);
                    config::replace_profile(root, &profile, replacement.clone())?;
                    profile = replacement;
                    println!("{}", style::success("Server profile updated successfully."));
                    let _ = wait_for_edit()?;
                    break;
                }
                Err(error) if error.code == "OPERATION_CANCELLED" => break,
                Err(error) => {
                    println!(
                        "\n{} {}",
                        style::error("[FAIL]"),
                        style::primary(error.message)
                    );
                    println!(
                        "{}\n{}\n{}",
                        style::option("[1] Retry verification"),
                        style::option("[2] Edit this field"),
                        style::option("[3] Cancel and keep the existing profile")
                    );
                    print!("{} ", style::primary("Select an option:"));
                    io::stdout().flush()?;
                    match input::read_line().as_deref().map(str::trim) {
                        Some("1") => continue,
                        Some("2") => {
                            let Some(value) = prompt_profile_field(field, &replacement)? else {
                                break;
                            };
                            let mut edited = profile.clone();
                            field.set(&mut edited, value);
                            if edited == profile {
                                println!("{}", style::secondary("No changes made."));
                                break;
                            }
                            replacement = edited;
                            continue;
                        }
                        _ => break,
                    }
                }
            }
        }
    }
}

fn confirm_remove(name: &str) -> bool {
    println!(
        "\n{}\n\n{}",
        style::primary(&format!("Remove \\\"{}\\\" from OPX Connect?", safe(name))),
        style::secondary(
            "This removes only the local profile. Your server, files and SSH keys will not be modified."
        )
    );
    print!("{} ", style::primary("Confirm removal? [y/N]:"));
    let _ = io::stdout().flush();
    input::read_line().is_some_and(|answer| answer.trim().eq_ignore_ascii_case("y"))
}

fn authentication_label(profile: &config::Profile) -> String {
    match &profile.authentication {
        config::Auth::SshKey {
            identity: Some(identity),
            ..
        } => format!(
            "SSH public key — {} {}",
            identity.algorithm, identity.public_key_fingerprint
        ),
        config::Auth::SshKey {
            identity: None,
            identity_file: Some(path),
        } => format!(
            "Explicit SSH identity — {} (fingerprint unknown)",
            safe(&path.display().to_string())
        ),
        config::Auth::SshKey {
            identity: None,
            identity_file: None,
        } => "OpenSSH default identities (exact authenticated key unknown)".into(),
    }
}

fn ssh_access_menu(root: &Path, id: uuid::Uuid) -> Result<()> {
    loop {
        let Some(profile) = selected_profile(root, id)? else {
            return Ok(());
        };
        println!(
            "\n{}\n\n{} {}\n{} {}\n\n{}\n{}\n{}\n{}\n{}",
            style::brand("OPX CONNECT — SSH ACCESS"),
            style::primary("Server:"),
            style::primary(&safe(&profile.name)),
            style::primary("Authentication:"),
            style::secondary(&safe(&authentication_label(&profile))),
            style::option("[1] Test current SSH identity"),
            style::option("[2] Select a different SSH identity"),
            style::option("[3] Authorize another SSH key"),
            style::option("[4] View current public key"),
            style::option("[5] Back to server management")
        );
        print!("{} ", style::primary("Select an option:"));
        io::stdout().flush()?;
        match input::read_line().as_deref().map(str::trim) {
            Some("1") => {
                profile.authentication.validate_selected_identity()?;
                let result = setup::verify_interactively_with_identity(
                    &profile.details(),
                    profile.authentication.selected_identity_file(),
                    true,
                );
                if result
                    .as_ref()
                    .is_err_and(|error| error.code == "OPERATION_CANCELLED")
                {
                    println!(
                        "{}",
                        style::secondary(
                            "Verification cancelled; saved settings were not changed."
                        )
                    );
                } else if let Err(error) = update_verification(root, &profile, result) {
                    println!("{}: {}", style::error(error.1), style::primary(error.2));
                }
                let _ = wait_for_server()?;
            }
            Some("2") => {
                let Some((reference, identity_file, _identity)) =
                    setup::select_identity_for_management(root)?
                else {
                    continue;
                };
                keys::validate_reference(&reference)?;
                match setup::verify_interactively_with_identity(
                    &profile.details(),
                    Some(&identity_file),
                    true,
                ) {
                    Ok(verified) => {
                        let mut replacement = profile.clone();
                        replacement.authentication = config::Auth::SshKey {
                            identity_file: Some(identity_file),
                            identity: Some(reference),
                        };
                        let timestamp = config::now_timestamp();
                        replacement.verification.status = "verified".into();
                        replacement.verification.last_attempt_at = Some(timestamp.clone());
                        replacement.verification.last_success_at = Some(timestamp.clone());
                        replacement.verification.host_key_type = Some(verified.host_key.key_type);
                        replacement.verification.host_key_fingerprint =
                            Some(verified.host_key.fingerprint);
                        let mut info = verified.info;
                        info.retrieved_at = Some(timestamp);
                        replacement.server_info = Some(info);
                        config::replace_profile(root, &profile, replacement)?;
                        println!(
                            "{}",
                            style::success("[PASS] Selected SSH identity verified and saved.")
                        );
                    }
                    Err(error) => println!(
                        "{} {}",
                        style::error("[FAIL]"),
                        style::primary(error.message)
                    ),
                }
                let _ = wait_for_server()?;
            }
            Some("3") => {
                let Some((reference, identity_file, identity)) =
                    setup::select_identity_for_management(root)?
                else {
                    continue;
                };
                keys::validate_reference(&reference)?;
                println!(
                    "{}",
                    style::secondary(
                        "OPX will add only this public key to the selected SSH user's authorized-key list."
                    )
                );
                print!("{} ", style::warning("Continue? [y/N]:"));
                io::stdout().flush()?;
                if input::read_line().is_some_and(|line| line.trim().eq_ignore_ascii_case("y")) {
                    match connection::authorize_public_key(
                        &profile.details(),
                        &identity.public_key_line,
                        |key| Some(setup::confirm_unknown_key(key, &profile.host)),
                    ) {
                        Ok(already_present) => {
                            match setup::verify_interactively_with_identity(
                                &profile.details(),
                                Some(&identity_file),
                                true,
                            ) {
                                Ok(_) => println!(
                                    "{}",
                                    style::success(if already_present {
                                        "[PASS] This selected SSH key is authorized and successfully verified."
                                    } else {
                                        "[PASS] The selected SSH key was authorized and successfully verified."
                                    })
                                ),
                                Err(error) => println!(
                                    "{}\n{}",
                                    style::error("[FAIL] The selected key did not authenticate."),
                                    style::warning(&format!(
                                        "{} The public key may already have been installed; OPX did not remove or alter it.",
                                        error.message
                                    ))
                                ),
                            }
                        }
                        Err(error) => println!(
                            "{}\n{}",
                            style::error(&format!("[FAIL] {}", error.message)),
                            style::warning(
                                "If the connection ended during authorization, the public key may already be installed; OPX will not remove it automatically."
                            )
                        ),
                    }
                }
                let _ = wait_for_server()?;
            }
            Some("4") => {
                if let config::Auth::SshKey {
                    identity: Some(identity),
                    ..
                } = &profile.authentication
                {
                    match std::fs::read_to_string(&identity.public_key_file) {
                        Ok(public_key) => println!(
                            "{}",
                            style::primary(&public_key.trim().escape_default().to_string())
                        ),
                        Err(_) => println!(
                            "{}",
                            style::warning("The referenced public-key file is unavailable.")
                        ),
                    }
                } else {
                    println!(
                        "{}",
                        style::secondary(
                            "The exact key used by OpenSSH's default identity selection is unknown."
                        )
                    );
                }
                let _ = wait_for_server()?;
            }
            Some("5") | None => return Ok(()),
            _ => println!("{}", style::warning("Choose an option from 1 to 5.")),
        }
    }
}

fn open_profile_terminal(
    _root: &Path,
    profile: &config::Profile,
) -> crate::error::Result<std::process::ExitStatus> {
    profile.authentication.validate_selected_identity()?;
    println!(
        "\n{}\n{}",
        style::brand("Opening SSH terminal..."),
        style::success(
            "Connection: Independent direct SSH authentication (interactive reuse disabled)"
        )
    );
    if profile.verification.host_key_fingerprint.is_some() {
        connection::open_registered_ssh_session_with_identity(
            &profile.details(),
            profile.authentication.selected_identity_file(),
            profile.verification.host_key_fingerprint.as_deref(),
        )
        .map_err(Into::into)
    } else {
        connection::open_ssh_session_with_identity(
            &profile.details(),
            profile.authentication.selected_identity_file(),
            |key| Some(setup::confirm_unknown_key(key, &profile.host)),
        )
        .map_err(Into::into)
    }
}

fn server_connection_settings(root: &Path, profile: &config::Profile) -> Result<()> {
    loop {
        let Some(current) = selected_profile(root, profile.id)? else {
            return Ok(());
        };
        println!(
            "\n{}\n\nServer: {}\n\n[1] Automatic connection: {}\n    Connect automatically when the manager starts.\n[2] Automatic reconnection: {}\n    Restore an intended connection after an unexpected interruption.\n[3] Keepalive interval: {} seconds\n    Encrypted SSH liveness interval (15–300 seconds).\n[4] Back",
            style::brand("OPX CONNECT — CONNECTION SETTINGS"),
            style::primary(&safe(&current.name)),
            if current.connection.auto_connect {
                "Enabled"
            } else {
                "Disabled"
            },
            if current.connection.auto_reconnect {
                "Enabled"
            } else {
                "Disabled"
            },
            current.connection.keepalive_seconds
        );
        print!("{} ", style::primary("Select an option:"));
        io::stdout().flush()?;
        match input::read_line().as_deref().map(str::trim) {
            Some("1") => {
                let mut replacement = current.clone();
                replacement.connection.auto_connect = !current.connection.auto_connect;
                config::replace_profile(root, &current, replacement)?;
                notify_registry_reload(root);
                println!(
                    "{}",
                    style::success(if current.connection.auto_connect {
                        "Automatic connection disabled; any active connection remains open."
                    } else if manager_snapshot(root).status.is_some() {
                        "Automatic connection enabled; the running manager will connect this server and the preference applies after future manager starts."
                    } else {
                        "Automatic connection enabled for future manager starts."
                    })
                );
            }
            Some("2") => {
                let mut replacement = current.clone();
                replacement.connection.auto_reconnect = !current.connection.auto_reconnect;
                config::replace_profile(root, &current, replacement)?;
                notify_registry_reload(root);
                println!(
                    "{}",
                    style::success(if current.connection.auto_reconnect {
                        "Automatic reconnection disabled."
                    } else {
                        "Automatic reconnection enabled."
                    })
                );
            }
            Some("3") => {
                let active = manager_server(manager_snapshot(root).status.as_ref(), current.id)
                    .and_then(|server| server.pointer("/connection/state"))
                    .and_then(serde_json::Value::as_str)
                    == Some("connected");
                if active {
                    println!(
                        "{}",
                        style::warning(
                            "Changing keepalive settings replaces the active managed SSH transport."
                        )
                    );
                    print!("{} ", style::primary("Continue? [y/N]:"));
                    io::stdout().flush()?;
                    if !input::read_line()
                        .is_some_and(|answer| answer.trim().eq_ignore_ascii_case("y"))
                    {
                        continue;
                    }
                }
                print!(
                    "Keepalive seconds [{}]: ",
                    current.connection.keepalive_seconds
                );
                io::stdout().flush()?;
                let Some(value) = input::read_line() else {
                    continue;
                };
                if value.trim().is_empty() {
                    continue;
                }
                match value
                    .trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|seconds| (15..=300).contains(seconds))
                {
                    Some(seconds) => {
                        let mut replacement = current.clone();
                        replacement.connection.keepalive_seconds = seconds;
                        config::replace_profile(root, &current, replacement)?;
                        notify_registry_reload(root);
                        println!("{}", style::success("Keepalive preference saved."));
                    }
                    None => println!(
                        "{}",
                        style::warning("Enter a value from 15 to 300 seconds.")
                    ),
                }
            }
            Some("4") | None => return Ok(()),
            _ => println!("{}", style::warning("Choose 1, 2, 3 or 4.")),
        }
    }
}

fn notify_registry_reload(root: &Path) {
    if manager_snapshot(root).status.is_some() {
        if let Err(error) = manager::client_command(root, "reload", None) {
            println!(
                "{}",
                style::warning("Preference saved, but manager reload notification failed.")
            );
            print_manager_error(&error);
        }
    } else {
        println!(
            "{}",
            style::secondary("Preference saved. The manager will read it when next started.")
        );
    }
}

fn connect_server(root: &Path, profile: &config::Profile) -> Result<()> {
    if manager_snapshot(root).status.is_none() {
        println!(
            "{}",
            style::warning(
                "The connection manager is unavailable. Start it from Connection manager before requesting a persistent connection."
            )
        );
        return Ok(());
    }
    println!(
        "\n{}\n{}",
        style::brand(&format!("CONNECTING TO {}", safe(&profile.name))),
        style::secondary(
            "Connection request submitted; waiting for the manager's authenticated result."
        )
    );
    match manager::client_command(root, "connect", Some(&profile.id.to_string())) {
        Ok(value) => {
            let state = value
                .pointer("/connection/state")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("unknown");
            println!("{}", state_label(state));
            if state == "connected" {
                println!(
                    "{}",
                    style::success("Persistent authenticated connection established.")
                );
            } else {
                println!(
                    "{}",
                    style::warning(
                        "The manager accepted the request but has not established a connection. It will continue according to its retry policy."
                    )
                );
            }
        }
        Err(error) => print_manager_error(&error),
    }
    let _ = wait_for_server()?;
    Ok(())
}

fn test_connection_menu(root: &Path, profile: &config::Profile) -> Result<()> {
    let reusable = manager::reusable_connection_if_available(root, profile)
        .ok()
        .flatten()
        .is_some();
    if reusable {
        println!(
            "\n{}\n\n{}\n{}\n{}",
            style::brand("TEST CONNECTION"),
            style::option("[1] Test existing managed connection"),
            style::option("[2] Verify SSH authentication independently"),
            style::option("[3] Back")
        );
        print!("{} ", style::primary("Select an option:"));
        io::stdout().flush()?;
        match input::read_line().as_deref().map(str::trim) {
            Some("1") => run_profile_action(root, profile, false)?,
            Some("2") => run_profile_action(root, profile, true)?,
            _ => return Ok(()),
        }
    } else {
        run_profile_action(root, profile, true)?;
    }
    let _ = wait_for_server()?;
    Ok(())
}

fn run_profile_action(root: &Path, profile: &config::Profile, fresh: bool) -> Result<()> {
    match cli::run_profile_test_mode(root, &profile.id.to_string(), true, true, true, fresh) {
        Ok(_) => Ok(()),
        Err(error) if error.1 == "OPERATION_CANCELLED" => {
            println!(
                "{}",
                style::secondary("Operation cancelled; saved verification is unchanged.")
            );
            Ok(())
        }
        Err(error) => {
            println!("{}: {}", style::error(error.1), style::primary(error.2));
            Ok(())
        }
    }
}

fn sync_menu(root: &Path, server_id: uuid::Uuid) -> Result<()> {
    loop {
        let data = match crate::sync::list(root, Some(&server_id.to_string())) {
            Ok(value) => value,
            Err(error) => {
                println!("{}: {}", style::error(error.1), style::primary(error.2));
                let _ = wait_for_server()?;
                return Ok(());
            }
        };
        let profiles = data
            .get("profiles")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();
        println!("\n{}", style::brand("OPX CONNECT — SYNCHRONIZATION"));
        if profiles.is_empty() {
            println!("\nNo synchronization profiles configured.\n");
        }
        for (index, profile) in profiles.iter().enumerate() {
            println!(
                "{} {}\n    Local:  {}\n    Remote: {}\n    Mode:   {}\n    Status: {}",
                style::option(&format!("[{}]", index + 1)),
                style::primary(&safe(profile["name"].as_str().unwrap_or("Unnamed"))),
                style::secondary(&safe(
                    profile["local_path"].as_str().unwrap_or("unavailable")
                )),
                style::secondary(&safe(
                    profile["remote_path"].as_str().unwrap_or("unavailable")
                )),
                profile["direction"].as_str().unwrap_or("unknown"),
                profile["status"].as_str().unwrap_or("unknown")
            );
        }
        let add = profiles.len() + 1;
        let back = add + 1;
        println!(
            "\n{}\n{}",
            style::option(&format!("[{add}] Add synchronization")),
            style::option(&format!("[{back}] Back"))
        );
        print!("{} ", style::primary("Select an option:"));
        io::stdout().flush()?;
        let Some(choice) = input::read_line() else {
            return Ok(());
        };
        let Ok(number) = choice.trim().parse::<usize>() else {
            continue;
        };
        if (1..=profiles.len()).contains(&number) {
            let Some(id) = profiles[number - 1]["id"].as_str() else {
                continue;
            };
            sync_profile_menu(root, id)?;
        } else if number == add {
            add_sync_profile(root, server_id)?;
        } else if number == back {
            return Ok(());
        }
    }
}

fn add_sync_profile(root: &Path, server_id: uuid::Uuid) -> Result<()> {
    println!("\n{}", style::brand("ADD SYNCHRONIZATION"));
    let ask = |label: &str| -> Result<Option<String>> {
        print!("{} ", style::primary(label));
        io::stdout().flush()?;
        Ok(input::read_line()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty()))
    };
    let Some(name) = ask("Synchronization name:")? else {
        return Ok(());
    };
    let Some(local) = ask("Local directory path (~/ is supported):")? else {
        return Ok(());
    };
    let Some(remote) = ask("Remote directory path (must already exist):")? else {
        return Ok(());
    };
    println!("\n[1] Bidirectional\n[2] Local to remote\n[3] Remote to local");
    let Some(direction) = ask("Select direction [1-3]:")? else {
        return Ok(());
    };
    let direction = match direction.as_str() {
        "1" => crate::sync::Direction::Bidirectional,
        "2" => crate::sync::Direction::LocalToRemote,
        "3" => crate::sync::Direction::RemoteToLocal,
        _ => {
            println!(
                "{}",
                style::warning("Choose a listed synchronization direction.")
            );
            let _ = wait_for_server()?;
            return Ok(());
        }
    };
    match crate::sync::add(
        root,
        &server_id.to_string(),
        name,
        PathBuf::from(local),
        remote,
        direction,
    ) {
        Ok(created) => {
            let Some(sync_id) = created["id"].as_str() else {
                return Ok(());
            };
            let plan = crate::sync::plan_profile(root, sync_id)?;
            println!(
                "\n{}\n{}",
                style::brand("INITIAL SYNCHRONIZATION PLAN"),
                style::primary(&serde_json::to_string_pretty(&plan).unwrap_or_default())
            );
            println!(
                "\nNo existing files will be deleted. Different pre-existing versions are conflicts and are left untouched."
            );
            print!(
                "{} ",
                style::primary("Run the reviewed initial plan now? [y/N]:")
            );
            io::stdout().flush()?;
            if !input::read_line().is_some_and(|answer| answer.trim().eq_ignore_ascii_case("y")) {
                println!(
                    "{}",
                    style::secondary("Profile saved disabled; no files were transferred.")
                );
                let _ = wait_for_server()?;
                return Ok(());
            }
            print!(
                "{} ",
                style::primary(
                    "Enable automatic synchronization while the manager and server connection are active? [y/N]:"
                )
            );
            io::stdout().flush()?;
            let enable =
                input::read_line().is_some_and(|answer| answer.trim().eq_ignore_ascii_case("y"));
            let result = crate::sync::initialize(root, sync_id, true, enable)?;
            println!(
                "{}\n{}",
                style::success("Initial synchronization pass completed."),
                style::primary(&serde_json::to_string_pretty(&result).unwrap_or_default())
            );
            if enable {
                println!(
                    "{}",
                    style::secondary(
                        "Automatic runs require the background manager and this server's managed connection to be active. Enable the existing automatic-connection preference for startup synchronization."
                    )
                );
            }
        }
        Err(error) => println!("{}: {}", style::error(error.1), style::primary(error.2)),
    }
    let _ = wait_for_server()?;
    Ok(())
}

fn sync_profile_menu(root: &Path, selector: &str) -> Result<()> {
    loop {
        let value = match crate::sync::status(root, selector) {
            Ok(value) => value,
            Err(error) => {
                println!("{}: {}", style::error(error.1), style::primary(error.2));
                return Ok(());
            }
        };
        let name = value["name"].as_str().unwrap_or("Synchronization");
        println!(
            "\n{}",
            style::brand(&format!("OPX CONNECT — {}", safe(name)))
        );
        println!(
            "Server: {}\nLocal:  {}\nRemote: {}\nDirection: {}\nAutomatic synchronization: {}\nStatus: {}\nTracked files: {}\nUnresolved conflicts: {}\nLast scan: {}\nLast transfer: {}",
            value["server_id"].as_str().unwrap_or("unknown"),
            value["local_path"].as_str().unwrap_or("unavailable"),
            value["remote_path"].as_str().unwrap_or("unavailable"),
            value["direction"].as_str().unwrap_or("unknown"),
            if value["enabled"].as_bool().unwrap_or(false) {
                "Enabled"
            } else {
                "Disabled"
            },
            value["status"].as_str().unwrap_or("unknown"),
            value["tracked_files"].as_u64().unwrap_or(0),
            value["conflicts"].as_array().map_or(0, Vec::len),
            value["last_successful_scan_at"].as_str().unwrap_or("never"),
            value["last_successful_transfer_at"]
                .as_str()
                .unwrap_or("never")
        );
        if let Some(conflicts) = value["conflicts"].as_array() {
            for path in conflicts
                .iter()
                .take(20)
                .filter_map(serde_json::Value::as_str)
            {
                println!("{} {}", style::warning("CONFLICT:"), safe(path));
            }
        }
        println!(
            "\n[1] Synchronize now\n[2] {}\n[3] Remove profile\n[4] Back",
            if value["paused"].as_bool().unwrap_or(false) {
                "Resume synchronization"
            } else {
                "Pause synchronization"
            }
        );
        print!("{} ", style::primary("Select an option:"));
        io::stdout().flush()?;
        match input::read_line().as_deref().map(str::trim) {
            Some("1") => match crate::sync::run_now(root, selector) {
                Ok(result) => println!(
                    "{}",
                    style::success(&serde_json::to_string_pretty(&result).unwrap_or_default())
                ),
                Err(error) => println!("{}: {}", style::error(error.1), style::primary(error.2)),
            },
            Some("2") => {
                let paused = !value["paused"].as_bool().unwrap_or(false);
                match crate::sync::pause(root, selector, paused) {
                    Ok(_) => println!(
                        "{}",
                        style::success(if paused {
                            "Synchronization paused."
                        } else {
                            "Synchronization resumed."
                        })
                    ),
                    Err(error) => {
                        println!("{}: {}", style::error(error.1), style::primary(error.2))
                    }
                }
            }
            Some("3") => {
                print!(
                    "{} ",
                    style::warning(
                        "Remove this profile? All local and remote files will be preserved. [y/N]:"
                    )
                );
                io::stdout().flush()?;
                if input::read_line().is_some_and(|answer| answer.trim().eq_ignore_ascii_case("y"))
                {
                    crate::sync::remove(root, selector, true)?;
                    return Ok(());
                }
            }
            Some("4") | None => return Ok(()),
            _ => println!("{}", style::warning("Choose a listed option.")),
        }
    }
}

fn server_screen(root: &Path, id: uuid::Uuid) -> Result<()> {
    loop {
        let Some(profile) = selected_profile(root, id)? else {
            return Ok(());
        };
        display_info(&profile);
        let runtime = manager_snapshot(root);
        let state = manager_server(runtime.status.as_ref(), profile.id)
            .and_then(|server| server.pointer("/connection/state"))
            .and_then(serde_json::Value::as_str);
        println!(
            "{} {}\n{} {}\n",
            style::primary("Managed connection:"),
            state.map(state_label).unwrap_or_else(|| {
                if runtime.status.is_some() {
                    style::secondary("Disconnected")
                } else {
                    style::secondary(runtime.unavailable_label)
                }
                .to_string()
            }),
            style::primary("Automatic connection:"),
            match (cfg!(unix), profile.connection.auto_connect) {
                (true, true) => "Enabled",
                (true, false) => "Disabled",
                (false, true) => "Enabled (Unix manager only)",
                (false, false) => "Disabled (Unix manager only)",
            }
        );
        if state == Some("authentication_required") {
            println!(
                "{}\n{}",
                style::warning(
                    "Authentication required: unlock the selected key through your SSH agent or resolve access in SSH access settings."
                ),
                style::secondary("The manager never prompts for passwords or passphrases.")
            );
        } else if state == Some("security_blocked") {
            println!(
                "{}\n{}",
                style::error(
                    "SECURITY WARNING: SSH server identity verification blocked this connection."
                ),
                style::secondary(
                    "Verify the host identity through the existing SSH access workflow; no bypass is available."
                )
            );
        }
        let connection_action = if cfg!(unix) {
            match state {
                Some("connected") => "Disconnect",
                Some("connecting" | "reconnecting" | "disconnecting") => "Cancel connection",
                Some("security_blocked") => "Review server identity",
                _ => "Connect",
            }
        } else {
            "Persistent connections unavailable on Windows"
        };
        println!(
            "\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            style::option("[1] Open SSH terminal"),
            style::option(&format!("[2] {connection_action}")),
            style::option("[3] Test connection"),
            style::option("[4] Refresh server information"),
            style::option(if cfg!(unix) {
                "[5] Connection settings"
            } else {
                "[5] Connection settings unavailable"
            }),
            style::option("[6] Edit server details"),
            style::option("[7] Manage SSH access"),
            style::option("[8] Synchronization"),
            style::option("[9] Remove server"),
            style::option("[10] Back to dashboard")
        );
        print!("{} ", style::primary("Select an option:"));
        io::stdout().flush()?;
        let Some(choice) = input::read_line() else {
            return Ok(());
        };
        match choice.trim() {
            "1" => {
                match open_profile_terminal(root, &profile) {
                    Ok(status) if status.success() => {
                        println!("{}", style::success("[PASS] SSH session closed."));
                    }
                    Ok(status) if status.code() == Some(255) => println!(
                        "{} {}",
                        style::warning("[WARN]"),
                        style::primary(
                            "OpenSSH closed the terminal with status 255. The documented ~. escape can produce this while the manager-owned connection remains connected."
                        )
                    ),
                    Ok(status) => {
                        let reason = status.code().map_or_else(
                            || "the process ended without an exit code (possibly a signal)".into(),
                            |code| format!("the SSH process exited with status {code}"),
                        );
                        println!(
                            "{} {}",
                            style::error("[FAIL]"),
                            style::primary(&format!("SSH session ended unexpectedly: {reason}."))
                        );
                    }
                    Err(error) => {
                        println!("{} {}", style::error("[FAIL]"), style::primary(error.2))
                    }
                }
                let _ = wait_for_server()?;
            }
            "2" if !cfg!(unix) => {
                println!(
                    "{}",
                    style::secondary(
                        "Persistent connections are not available on Windows. Open SSH terminal and Test connection continue to use direct SSH."
                    )
                );
                let _ = wait_for_server()?;
            }
            "2" => {
                if state == Some("connected") {
                    println!(
                        "{}",
                        style::warning(if profile.connection.auto_connect {
                            "Disconnecting stops this managed connection for the current manager session. Automatic connection remains enabled and applies again when the manager restarts."
                        } else {
                            "Disconnecting stops this managed connection for the current manager session. The saved manual-connection preference is unchanged."
                        })
                    );
                    manager_action(root, "disconnect", Some(&profile.id.to_string()), true)?;
                } else if state == Some("security_blocked") {
                    println!(
                        "{}",
                        style::error(
                            "No reconnect was requested. Verify the server identity independently before connecting again."
                        )
                    );
                    ssh_access_menu(root, id)?;
                } else {
                    connect_server(root, &profile)?;
                }
            }
            "3" => test_connection_menu(root, &profile)?,
            "4" => {
                profile.authentication.validate_selected_identity()?;
                run_profile_action(root, &profile, false)?;
                let _ = wait_for_server()?;
            }
            "5" if cfg!(unix) => server_connection_settings(root, &profile)?,
            "5" => {
                println!(
                    "{}",
                    style::secondary(
                        "Persistent connection settings are not available on Windows; direct SSH remains available."
                    )
                );
                let _ = wait_for_server()?;
            }
            "6" => {
                if let Err(error) = edit_profile(root, profile) {
                    eprintln!(
                        "{}: {}",
                        style::stderr_error(error.1),
                        style::stderr_primary(error.2)
                    );
                    let _ = wait_for_menu()?;
                }
            }
            "7" => ssh_access_menu(root, id)?,
            "8" => sync_menu(root, id)?,
            "9" => {
                if confirm_remove(&profile.name) {
                    if let Err(error) = config::remove_profile(root, &profile) {
                        eprintln!(
                            "{}: {}",
                            style::stderr_error(error.1),
                            style::stderr_primary(error.2)
                        );
                        let _ = wait_for_server()?;
                    } else {
                        println!("{}", style::success("Server profile removed."));
                        notify_registry_reload(root);
                        let _ = wait_for_menu()?;
                        return Ok(());
                    }
                }
            }
            "10" => return Ok(()),
            _ => println!("{}", style::warning("Choose an option from 1 to 10.")),
        }
    }
}

pub fn open_server_by_id(root: &Path, id: uuid::Uuid) -> Result<()> {
    server_screen(root, id)
}

fn require_interactive() -> Result<()> {
    if io::stdin().is_terminal() && io::stdout().is_terminal() {
        Ok(())
    } else {
        Err(crate::error::Error(
            2,
            "INTERACTIVE_TERMINAL_REQUIRED",
            "This operation requires an interactive terminal.",
            None,
        ))
    }
}

pub fn edit_server_cli(root: &Path, selector: &str) -> Result<()> {
    require_interactive()?;
    let profile = cli::find_profile(root, selector)?;
    edit_profile(root, profile)
}

pub fn remove_server_cli(root: &Path, selector: &str) -> Result<()> {
    require_interactive()?;
    let profile = cli::find_profile(root, selector)?;
    if confirm_remove(&profile.name) {
        config::remove_profile(root, &profile)?;
        println!("{}", style::success("Server profile removed."));
    }
    Ok(())
}

pub fn ssh_access_cli(root: &Path, selector: &str) -> Result<()> {
    require_interactive()?;
    let profile = cli::find_profile(root, selector)?;
    ssh_access_menu(root, profile.id)
}

pub fn ssh_server_cli(root: &Path, selector: &str) -> Result<()> {
    require_interactive()?;
    let profile = cli::find_profile(root, selector)?;
    let status = open_profile_terminal(root, &profile)?;
    if status.success() {
        Ok(())
    } else {
        Err(crate::error::Error(
            27,
            "SSH_SESSION_FAILED",
            "The interactive SSH session ended unsuccessfully.",
            None,
        ))
    }
}

pub fn menu(root: &Path) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        println!("Usage: opx-connect <command>\nRun opx-connect --help to see commands.");
        return Ok(());
    }
    loop {
        let (_, registry) = config::load(root)?;
        if registry.servers.is_empty() {
            heading();
            println!(
                "{}\n\n{}\n{}\n\n{} {}\n{} {}\n\n{}",
                style::primary("Welcome to OPX Connect!"),
                style::primary("Connect your own server to get started"),
                style::primary("with your private infrastructure."),
                style::option("[1]"),
                style::primary("Setup"),
                style::option("[2]"),
                style::primary("Exit"),
                style::primary("Select an option: ")
            );
            io::stdout().flush()?;
            match input::read_line().as_deref().map(str::trim) {
                Some("1") => {
                    let previous = config::load(root)?.1;
                    if let Err(error) = setup::run(root, false) {
                        eprintln!(
                            "{}: {}",
                            style::stderr_error(error.1),
                            style::stderr_primary(error.2)
                        );
                        let _ = wait_for_menu()?;
                    } else {
                        offer_auto_connect_for_new_profiles(root, &previous)?;
                    }
                }
                Some("2") | None => return Ok(()),
                _ => println!("{}", style::warning("Please select 1 or 2.")),
            }
        } else {
            match dashboard(root, &registry)? {
                None => return Ok(()),
                Some(id) if id.is_nil() => continue,
                Some(id) => server_screen(root, id)?,
            }
        }
    }
}
