use crate::{
    cli, config, connection, connectivity, error::Result, input, keys, manager, server_info, setup,
    style,
};
use std::{
    io::{self, IsTerminal, Write},
    path::Path,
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

fn dashboard(root: &Path, registry: &config::Registry) -> Result<Option<uuid::Uuid>> {
    heading();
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
        println!(
            "{} {}\n    {}:{}\n    Last-known information: {} {} | {} CPU cores | {} RAM\n    Last connection: {}\n",
            style::option(&format!("[{}]", index + 1)),
            style::primary(&safe(&profile.name)),
            style::secondary(&safe(&profile.host)),
            style::secondary(&profile.port.to_string()),
            style::secondary(&safe(os)),
            style::secondary(&safe(version)),
            style::secondary(&cores),
            style::secondary(&memory),
            style::secondary(&safe(&status_label(profile))),
        );
    }
    let add = registry.servers.len() + 1;
    let doctor = add + 1;
    let settings = add + 2;
    let exit = add + 3;
    println!(
        "{}\n\n{} {}\n{} {}\n{} {}\n{} {}",
        style::separator("----------------------------------------"),
        style::option(&format!("[{add}]")),
        style::primary("Add another server"),
        style::option(&format!("[{doctor}]")),
        style::primary("System diagnostics"),
        style::option(&format!("[{settings}]")),
        style::primary("Settings"),
        style::option(&format!("[{exit}]")),
        style::primary("Exit"),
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
        }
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
    root: &Path,
    profile: &config::Profile,
) -> crate::error::Result<std::process::ExitStatus> {
    profile.authentication.validate_selected_identity()?;
    #[cfg(unix)]
    if let Some(reuse) = manager::reusable_connection_if_available(root, profile)? {
        return connection::open_ssh_session_reusing(
            &profile.details(),
            &reuse.control_path,
            &reuse.trusted_hosts_path,
            profile.authentication.selected_identity_file(),
        )
        .map_err(Into::into);
    }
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

fn server_screen(root: &Path, id: uuid::Uuid) -> Result<()> {
    loop {
        let Some(profile) = selected_profile(root, id)? else {
            return Ok(());
        };
        display_info(&profile);
        println!(
            "\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            style::option("[1] Open SSH terminal"),
            style::option("[2] Test connection"),
            style::option("[3] Refresh server information"),
            style::option("[4] Edit server details"),
            style::option("[5] Manage SSH access"),
            style::option("[6] Remove server"),
            style::option("[7] Back to dashboard")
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
            "2" | "3" => {
                profile.authentication.validate_selected_identity()?;
                match cli::run_profile_test_mode(
                    root,
                    &profile.id.to_string(),
                    true,
                    true,
                    true,
                    false,
                ) {
                    Ok(_) => {}
                    Err(error) if error.1 == "OPERATION_CANCELLED" => println!(
                        "{}",
                        style::secondary(
                            "Connection test cancelled; the saved verification result is unchanged."
                        )
                    ),
                    Err(error) => eprintln!(
                        "{}: {}",
                        style::stderr_error(error.1),
                        style::stderr_primary(error.2)
                    ),
                }
                let _ = wait_for_server()?;
            }
            "4" => {
                if let Err(error) = edit_profile(root, profile) {
                    eprintln!(
                        "{}: {}",
                        style::stderr_error(error.1),
                        style::stderr_primary(error.2)
                    );
                    let _ = wait_for_menu()?;
                }
            }
            "5" => ssh_access_menu(root, id)?,
            "6" => {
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
                        let _ = wait_for_menu()?;
                        return Ok(());
                    }
                }
            }
            "7" => return Ok(()),
            _ => println!("{}", style::warning("Choose an option from 1 to 7.")),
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
                    if let Err(error) = setup::run(root, false) {
                        eprintln!(
                            "{}: {}",
                            style::stderr_error(error.1),
                            style::stderr_primary(error.2)
                        );
                        let _ = wait_for_menu()?;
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
