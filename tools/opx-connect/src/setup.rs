use crate::{
    config, connection,
    connectivity::{self, ConnectionError, ServerDetails},
    doctor,
    error::{Error, Result},
    input, keys,
    ssh::HostKey,
    style,
};
use std::{
    io::{self, IsTerminal, Write},
    time::{Duration, Instant},
};

fn read_value(label: &str, help: Option<&str>, default: Option<&str>) -> Option<String> {
    let safe_default = default.map(|value| value.escape_default().to_string());
    match (help, safe_default.as_deref()) {
        (Some(help), Some(value)) => print!(
            "{} [{}]:\n{}\n\n> ",
            style::primary(label),
            style::secondary(value),
            style::secondary(help)
        ),
        (Some(help), None) => print!(
            "{}\n{}\n\n> ",
            style::primary(label),
            style::secondary(help)
        ),
        (None, Some(value)) => print!(
            "{} [{}]:\n> ",
            style::primary(label),
            style::secondary(value)
        ),
        (None, None) => print!("{}\n> ", style::primary(label)),
    }
    let _ = io::stdout().flush();
    let line = input::read_line()?;
    let value = line.trim().to_owned();
    if value.eq_ignore_ascii_case("q") || value.eq_ignore_ascii_case("cancel") {
        return None;
    }
    Some(if value.is_empty() {
        default.unwrap_or("").to_owned()
    } else {
        value
    })
}

pub fn collect_details(previous: Option<&ServerDetails>) -> Option<ServerDetails> {
    println!(
        "\n{}\n\n{}",
        style::brand("OPX CONNECT — SERVER SETUP"),
        style::primary("Let's connect your server.")
    );
    let name = loop {
        let value = read_value(
            "Give your server a name:",
            Some(
                "You can choose any name to identify this server.\nIt does not need to match the remote hostname.\nExample: My Private Cloud",
            ),
            previous.map(|details| details.name.as_str()),
        )?;
        let candidate = ServerDetails {
            name: value.clone(),
            host: previous
                .map_or("example.local", |details| details.host.as_str())
                .into(),
            username: previous
                .map_or("root", |details| details.username.as_str())
                .into(),
            port: previous.map_or(22, |details| details.port),
        };
        if connectivity::validate(&candidate).is_ok() {
            break value;
        }
        println!(
            "{}",
            style::warning(
                "Enter a nonempty name without control characters, or type q to cancel."
            )
        );
    };
    let host = loop {
        let value = read_value(
            "Enter your server's IP address or hostname:",
            Some("You can usually find this in your VPS provider dashboard."),
            previous.map(|details| details.host.as_str()),
        )?;
        let candidate = ServerDetails {
            name: name.clone(),
            host: value.clone(),
            username: previous
                .map_or("root", |details| details.username.as_str())
                .into(),
            port: previous.map_or(22, |details| details.port),
        };
        if connectivity::validate(&candidate).is_ok() {
            break value;
        }
        println!(
            "{}",
            style::warning("Enter a valid IPv4/IPv6 address or hostname, or type q to cancel.")
        );
    };
    let username = loop {
        let value = read_value(
            "Enter your SSH username",
            Some("Your VPS provider dashboard usually shows which username to use."),
            Some(previous.map_or("root", |details| details.username.as_str())),
        )?;
        let candidate = ServerDetails {
            name: name.clone(),
            host: host.clone(),
            username: value.clone(),
            port: previous.map_or(22, |details| details.port),
        };
        if connectivity::validate(&candidate).is_ok() {
            break value;
        }
        println!(
            "{}",
            style::warning(
                "Enter a username using only letters, digits, underscore, dot or hyphen; it cannot begin with a hyphen."
            )
        );
    };
    if username == "root" {
        println!(
            "{}",
            style::warning(
                "[WARN] Root access provides full administrative\n       privileges. A non-root user is recommended\n       when available."
            )
        );
    }
    let port = loop {
        let value = read_value(
            "Enter your SSH port",
            Some(
                "Most servers use port 22. Your provider or server administrator can confirm this.",
            ),
            Some(&previous.map_or(22, |details| details.port).to_string()),
        )?;
        match value.parse::<u16>() {
            Ok(port) if port != 0 => break port,
            _ => println!(
                "{}",
                style::warning("Enter a port between 1 and 65535, or type q to cancel.")
            ),
        }
    };
    let details = ServerDetails {
        name,
        host,
        username,
        port,
    };
    connectivity::validate(&details).ok()?;
    Some(details)
}

fn approve_fingerprint(key: &HostKey, host: &str) -> bool {
    println!(
        "\n{}\n\n{}\n{}\n{}\n\n{}\n{}",
        style::warning("[WARN] This server has not been trusted before."),
        style::primary(&format!("Server: {host}")),
        style::primary(&format!("Key type: {}", key.key_type)),
        style::primary(&format!("Fingerprint: {}", key.fingerprint)),
        style::secondary(
            "Verify this fingerprint through your server provider's console or another trusted source."
        ),
        style::primary("Trust this server? [y/N]: ")
    );
    let _ = io::stdout().flush();
    input::read_line().is_some_and(|answer| answer.trim().eq_ignore_ascii_case("y"))
}

fn retryable(error: &ConnectionError) -> bool {
    matches!(
        error.code,
        "CONNECTION_TIMEOUT"
            | "CONNECTION_REFUSED"
            | "NETWORK_UNREACHABLE"
            | "HOST_RESOLUTION_FAILED"
    )
}

fn retry_delay(failed_attempt: usize) -> u64 {
    if failed_attempt == 1 { 2 } else { 5 }
}

fn wait_for_retry(seconds: u64, retry_number: usize) -> bool {
    println!(
        "{} {}",
        style::progress("[...]"),
        style::secondary(&format!(
            "Retrying connection in {seconds} seconds ({retry_number}/3). Type q and press Enter to cancel."
        ))
    );
    let _ = io::stdout().flush();
    let deadline = Instant::now() + Duration::from_secs(seconds);
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return true;
        };
        match input::read_timeout(remaining) {
            Ok(Some(line))
                if line.trim().eq_ignore_ascii_case("q")
                    || line.trim().eq_ignore_ascii_case("cancel") =>
            {
                return false;
            }
            Ok(Some(_)) => continue,
            Ok(None) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return false,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return true,
        }
    }
}

const MAX_AUTOMATIC_ATTEMPTS: usize = 3;

enum RetryOutcome<T> {
    Verified(T),
    Failed(ConnectionError, usize),
    Cancelled,
}

fn verify_with_retries<T>(
    mut verify: impl FnMut() -> std::result::Result<T, ConnectionError>,
    mut wait: impl FnMut(u64, usize) -> bool,
    mut show_retry_reason: impl FnMut(&ConnectionError),
) -> RetryOutcome<T> {
    for attempt in 1..=MAX_AUTOMATIC_ATTEMPTS {
        match verify() {
            Ok(value) => return RetryOutcome::Verified(value),
            Err(error) if retryable(&error) && attempt < MAX_AUTOMATIC_ATTEMPTS => {
                show_retry_reason(&error);
                if !wait(retry_delay(attempt), attempt + 1) {
                    return RetryOutcome::Cancelled;
                }
            }
            Err(error) => return RetryOutcome::Failed(error, attempt),
        }
    }
    unreachable!("the bounded retry loop always returns")
}

fn failure_choice(error: &ConnectionError, attempts: usize) -> Option<&'static str> {
    if attempts >= MAX_AUTOMATIC_ATTEMPTS {
        println!(
            "{}",
            style::error("[FAIL] Unable to connect to your server.")
        );
    }
    println!(
        "{} {}",
        style::error("[FAIL]"),
        style::primary(error.message)
    );
    if attempts > 1 {
        println!(
            "{} {}",
            style::secondary("Connection attempts:"),
            style::primary(&attempts.to_string())
        );
        println!(
            "{} {}",
            style::secondary("Reason:"),
            style::primary(error.message)
        );
        println!(
            "\n{}",
            style::secondary(
                "Please verify that your server is running and that the SSH port is accessible."
            )
        );
    }
    println!(
        "{} {}\n{} {}\n{} {}",
        style::option("[1]"),
        style::primary("Retry connection"),
        style::option("[2]"),
        style::primary("Edit connection details"),
        style::option("[3]"),
        style::primary("Cancel setup")
    );
    print!("{} ", style::primary("Select an option:"));
    let _ = io::stdout().flush();
    match input::read_line()?.trim() {
        "1" => Some("retry"),
        "2" => Some("edit"),
        _ => None,
    }
}

fn cancelled() {
    println!(
        "{}\n\n{}",
        style::secondary("Setup cancelled. No server profile was created."),
        style::secondary("Press Enter to return to the previous menu...")
    );
    let _ = io::stdout().flush();
    let _ = input::read_line();
}

#[derive(Clone)]
struct SelectedIdentity {
    identity: keys::Identity,
    reference: config::IdentityReference,
    identity_file: std::path::PathBuf,
    authorization_attempted: bool,
}

fn selected_identity(root: &std::path::Path, identity: keys::Identity) -> Result<SelectedIdentity> {
    let (identity_file, public_key_file) = keys::reference_paths(root, &identity)?;
    Ok(SelectedIdentity {
        reference: config::IdentityReference {
            identity_id: uuid::Uuid::new_v4(),
            identity_file: identity_file.clone(),
            public_key_file,
            public_key_fingerprint: identity.fingerprint.clone(),
            algorithm: identity.algorithm.clone(),
            key_comment: identity.comment.clone(),
            available_through_agent: identity.available_through_agent,
            managed_by_opx: identity.managed_by_opx,
        },
        identity,
        identity_file,
        authorization_attempted: false,
    })
}

fn choose_identity(root: &std::path::Path) -> Result<Option<SelectedIdentity>> {
    let discovered = keys::discover()?;
    let available: Vec<_> = discovered
        .into_iter()
        .filter(|key| key.private_key_file.is_some() || key.available_through_agent)
        .collect();
    println!("\n{}", style::brand("OPX CONNECT — SELECT SSH KEY"));
    if available.is_empty() {
        println!(
            "{}",
            style::secondary(
                "No usable SSH identities were found. You can browse to a key or create a dedicated OPX key."
            )
        );
    } else {
        println!("{}", style::primary("Available SSH identities:"));
        for (index, identity) in available.iter().enumerate() {
            let label = identity
                .private_key_file
                .as_deref()
                .and_then(std::path::Path::file_name)
                .map(|name| name.to_string_lossy().escape_default().to_string())
                .unwrap_or_else(|| "SSH agent identity".into());
            println!(
                "\n{} {}\n    {} {}\n    {} {}\n    {}",
                style::option(&format!("[{}]", index + 1)),
                style::primary(&label),
                style::secondary("Type:"),
                style::secondary(&identity.algorithm),
                style::secondary("Fingerprint:"),
                style::secondary(&identity.fingerprint),
                style::secondary(if identity.available_through_agent {
                    "Available through SSH agent"
                } else {
                    "Local identity file"
                })
            );
        }
    }
    let browse = available.len() + 1;
    let create = browse + 1;
    let back = create + 1;
    println!(
        "\n{}\n{}\n{}",
        style::option(&format!("[{browse}] Browse for another SSH key")),
        style::option(&format!("[{create}] Create a dedicated OPX key")),
        style::option(&format!("[{back}] Back"))
    );
    print!("{} ", style::primary("Select an option:"));
    io::stdout().flush()?;
    let Some(choice) = input::read_line() else {
        return Ok(None);
    };
    let choice = choice.trim().parse::<usize>().ok();
    if let Some(index) = choice.filter(|number| (1..=available.len()).contains(number)) {
        let identity = available[index - 1].clone();
        return selected_identity(root, identity).map(Some);
    }
    if choice == Some(browse) {
        print!(
            "{}\n> ",
            style::primary(
                "Enter the path to the existing private key (its .pub file must also exist):"
            )
        );
        io::stdout().flush()?;
        let Some(path) = input::read_line() else {
            return Ok(None);
        };
        if path.trim().is_empty() || path.trim().eq_ignore_ascii_case("q") {
            return Ok(None);
        }
        let identity = keys::import_reference(std::path::Path::new(path.trim()))?;
        if identity.private_key_file.is_none() {
            println!(
                "{}",
                style::warning("The matching private identity file is unavailable.")
            );
            return Ok(None);
        }
        return selected_identity(root, identity).map(Some);
    }
    if choice == Some(create) {
        return create_identity(root);
    }
    Ok(None)
}

fn create_identity(root: &std::path::Path) -> Result<Option<SelectedIdentity>> {
    println!(
        "\n{}\n\n{}\n{}\n{}",
        style::brand("OPX CONNECT — SSH KEY SECURITY"),
        style::primary("A passphrase protects your private key if someone obtains the file."),
        style::option("[1] Protect my key with a passphrase (Recommended)"),
        style::option("[2] Create a key without a passphrase")
    );
    print!("{} ", style::primary("Select 1 or 2, or q to cancel:"));
    io::stdout().flush()?;
    let Some(choice) = input::read_line() else {
        return Ok(None);
    };
    let protected = match choice.trim() {
        "1" => true,
        "2" => {
            println!(
                "{}",
                style::warning("[WARN] This private key will not be protected by a passphrase.")
            );
            print!(
                "{} ",
                style::warning("Continue without a passphrase? [y/N]:")
            );
            io::stdout().flush()?;
            if !input::read_line().is_some_and(|answer| answer.trim().eq_ignore_ascii_case("y")) {
                return Ok(None);
            }
            false
        }
        _ => return Ok(None),
    };
    let identity = keys::generate(protected)?;
    println!(
        "{} {}",
        style::success("SSH key generated and validated:"),
        style::primary(&identity.fingerprint)
    );
    if protected {
        println!(
            "{}",
            style::secondary("Unlock it in your OpenSSH agent with ssh-add before testing access.")
        );
    }
    selected_identity(root, identity).map(Some)
}

enum ManualOutcome {
    Verify,
    Back,
    Cancel,
}

fn manual_authorization(
    details: &ServerDetails,
    identity: &keys::Identity,
) -> Result<ManualOutcome> {
    let public_key = keys::canonical_public_key(&identity.public_key_line)?;
    let command = keys::manual_install_command(&identity.public_key_line)?;
    let clipboard = keys::clipboard_available();
    loop {
        println!(
            "\n{}\n\n{}\n\n{}\n{}\n{}\n\n{}\n{}",
            style::brand("OPX CONNECT — MANUAL AUTHORIZATION"),
            style::primary("1. Open your VPS provider's website and open this server's console."),
            style::primary(&format!(
                "2. Sign in as the SSH user: {}",
                details.username.escape_default()
            )),
            style::primary(
                "3. Run the installation command in the REMOTE server console, not on this computer:"
            ),
            style::secondary(&command),
            style::primary(
                "This adds only the public key. Keep your private key on this computer."
            ),
            style::secondary("Wait here as long as you need; OPX will not time out this step.")
        );
        if clipboard {
            println!(
                "{}\n{}\n{}\n{}\n{}\n{}",
                style::option("[1] Copy public SSH key"),
                style::option("[2] Copy installation command"),
                style::option("[3] Show instructions again"),
                style::option("[4] Verify connection"),
                style::option("[5] Choose another authorization method"),
                style::option("[6] Cancel setup")
            );
        } else {
            println!(
                "{}\n{}\n{}\n{}\n{}\n{}",
                style::option("[1] Show public SSH key"),
                style::option("[2] Show installation command"),
                style::option("[3] Show instructions again"),
                style::option("[4] Verify connection"),
                style::option("[5] Choose another authorization method"),
                style::option("[6] Cancel setup")
            );
        }
        print!("{} ", style::primary("Select an option:"));
        io::stdout().flush()?;
        match input::read_line().as_deref().map(str::trim) {
            Some("1") if clipboard => println!(
                "{}",
                style::success(if keys::copy_to_clipboard(&public_key) {
                    "Public key copied to clipboard."
                } else {
                    "Clipboard could not be accessed; copy the public key shown below."
                })
            ),
            Some("1") => println!("{}", style::primary(&public_key)),
            Some("2") if clipboard => println!(
                "{}",
                style::success(if keys::copy_to_clipboard(&command) {
                    "Installation command copied to clipboard."
                } else {
                    "Clipboard could not be accessed; copy the command shown above."
                })
            ),
            Some("2") => println!("{}", style::primary(&command)),
            Some("3") => continue,
            Some("4") => return Ok(ManualOutcome::Verify),
            Some("5") => return Ok(ManualOutcome::Back),
            _ => return Ok(ManualOutcome::Cancel),
        }
    }
}

enum AuthRecovery {
    Retry,
    Edit,
    Cancel,
}

pub fn select_identity_for_management(
    root: &std::path::Path,
) -> Result<
    Option<(
        config::IdentityReference,
        std::path::PathBuf,
        keys::Identity,
    )>,
> {
    Ok(choose_identity(root)?.map(|selected| {
        (
            selected.reference,
            selected.identity_file,
            selected.identity,
        )
    }))
}

fn authentication_recovery(
    root: &std::path::Path,
    details: &ServerDetails,
    selected: &mut Option<SelectedIdentity>,
) -> Result<AuthRecovery> {
    loop {
        if selected.is_none() {
            println!(
                "\n{}\n\n{}\n\n{}\n{}\n\n{}",
                style::brand("OPX CONNECT — SERVER ACCESS"),
                style::success("[PASS] Server reachable and identity verified"),
                style::error("[FAIL] SSH authentication unsuccessful"),
                style::primary(
                    "Your computer could not authenticate using the SSH identities it tried. The username or server policy may also be the cause."
                ),
                style::secondary(
                    "Select an existing key, create a dedicated key, or retry the current connection."
                )
            );
            println!(
                "{}\n{}\n{}\n{}\n{}",
                style::option("[1] Use an existing SSH key"),
                style::option("[2] Create a new SSH key (Recommended for new users)"),
                style::option("[3] Retry connection"),
                style::option("[4] Edit connection details"),
                style::option("[5] Cancel setup")
            );
            print!("{} ", style::primary("Select an option:"));
            io::stdout().flush()?;
            match input::read_line().as_deref().map(str::trim) {
                Some("1") => match choose_identity(root) {
                    Ok(Some(identity)) => {
                        *selected = Some(identity);
                        return Ok(AuthRecovery::Retry);
                    }
                    Ok(None) => continue,
                    Err(error) => {
                        println!("{}: {}", style::error(error.1), style::primary(error.2));
                        continue;
                    }
                },
                Some("2") => match create_identity(root) {
                    Ok(Some(identity)) => {
                        *selected = Some(identity);
                        return Ok(AuthRecovery::Retry);
                    }
                    Ok(None) => continue,
                    Err(error) => {
                        println!("{}: {}", style::error(error.1), style::primary(error.2));
                        continue;
                    }
                },
                Some("3") => return Ok(AuthRecovery::Retry),
                Some("4") => return Ok(AuthRecovery::Edit),
                _ => return Ok(AuthRecovery::Cancel),
            }
        }
        let identity = selected.as_ref().expect("selection exists").clone();
        println!(
            "\n{}\n\n{} {}\n\n{}\n{}\n{}\n{}\n{}\n{}",
            style::brand("OPX CONNECT — AUTHORIZE THIS COMPUTER"),
            style::primary("Selected key:"),
            style::secondary(&identity.identity.fingerprint),
            style::primary(
                "The public key can be installed on your server; the private key stays on this computer."
            ),
            style::option("[1] Authorize using my server password"),
            style::option("[2] Authorize manually in the provider console"),
            style::option("[3] Choose a different SSH key"),
            style::option("[4] Unlock this key using the SSH agent"),
            style::option("[5] Retry selected key  [6] Edit details  [7] Cancel setup")
        );
        if identity.authorization_attempted {
            println!(
                "{}",
                style::warning(
                    "A prior authorization may have installed this public key. OPX will not remove it automatically."
                )
            );
        }
        print!("{} ", style::primary("Select an option:"));
        io::stdout().flush()?;
        match input::read_line().as_deref().map(str::trim) {
            Some("1") => {
                if let Err(error) = keys::validate_reference(&identity.reference) {
                    println!("{}: {}", style::error(error.1), style::primary(error.2));
                    continue;
                }
                println!(
                    "{}\n{}",
                    style::primary(
                        "OPX will use your server password once to install only this public key."
                    ),
                    style::secondary(
                        "The password is entered directly into OpenSSH, is not stored, and OPX will not change SSH server settings."
                    )
                );
                print!("{} ", style::warning("Continue? [y/N]:"));
                io::stdout().flush()?;
                if !input::read_line().is_some_and(|line| line.trim().eq_ignore_ascii_case("y")) {
                    continue;
                }
                if let Some(current) = selected.as_mut() {
                    current.authorization_attempted = true;
                }
                match connection::authorize_public_key(
                    details,
                    &identity.identity.public_key_line,
                    |key| Some(approve_fingerprint(key, &details.host)),
                ) {
                    Ok(already_present) => {
                        println!(
                            "{}",
                            style::success(if already_present {
                                "[PASS] This public key was already authorized; verifying the selected identity."
                            } else {
                                "[PASS] Public key installed; verifying the selected identity."
                            })
                        );
                        return Ok(AuthRecovery::Retry);
                    }
                    Err(error)
                        if matches!(
                            error.code,
                            "HOST_KEY_CHANGED"
                                | "HOST_KEY_UNTRUSTED"
                                | "OPERATION_CANCELLED"
                                | "SSH_PROTOCOL_ERROR"
                        ) =>
                    {
                        return Err(error.into());
                    }
                    Err(error) => println!(
                        "{} {}",
                        style::error("[FAIL]"),
                        style::primary(error.message)
                    ),
                }
            }
            Some("2") => match manual_authorization(details, &identity.identity)? {
                ManualOutcome::Verify => {
                    if let Some(current) = selected.as_mut() {
                        current.authorization_attempted = true;
                    }
                    return Ok(AuthRecovery::Retry);
                }
                ManualOutcome::Back => continue,
                ManualOutcome::Cancel => return Ok(AuthRecovery::Cancel),
            },
            Some("3") => match choose_identity(root) {
                Ok(Some(new_identity)) => {
                    *selected = Some(new_identity);
                    return Ok(AuthRecovery::Retry);
                }
                Ok(None) => continue,
                Err(error) => println!("{}: {}", style::error(error.1), style::primary(error.2)),
            },
            Some("4") => {
                if let Some(private_file) = &identity.identity.private_key_file {
                    match keys::unlock_in_agent(private_file) {
                        Ok(true) => {
                            if let Some(selected) = selected.as_mut() {
                                selected.identity.available_through_agent = true;
                                selected.reference.available_through_agent = true;
                            }
                            return Ok(AuthRecovery::Retry);
                        }
                        Ok(false) => println!(
                            "{}",
                            style::warning(
                                "The SSH agent did not accept this identity. Check that the agent is running."
                            )
                        ),
                        Err(error) => {
                            println!("{}: {}", style::error(error.1), style::primary(error.2))
                        }
                    }
                } else {
                    println!(
                        "{}",
                        style::warning(
                            "This identity has no local private-key file to add to the agent."
                        )
                    );
                }
            }
            Some("5") => return Ok(AuthRecovery::Retry),
            Some("6") => return Ok(AuthRecovery::Edit),
            _ => return Ok(AuthRecovery::Cancel),
        }
    }
}

pub fn run(root: &std::path::Path, no_animation: bool) -> Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(Error(
            2,
            "INTERACTIVE_TERMINAL_REQUIRED",
            "Guided setup requires an interactive terminal.",
            None,
        ));
    }
    config::init(root)?;
    println!("{}", style::brand("OPX CONNECT — LOCAL SYSTEM DIAGNOSTICS"));
    let progressive = !no_animation;
    if let Err(error) = doctor::run(root, true, progressive) {
        println!(
            "{}",
            style::error(
                "A required local prerequisite is missing or not ready. Resolve the diagnostic above; OPX Connect will not install dependencies."
            )
        );
        return Err(error);
    }

    let mut details = match collect_details(None) {
        Some(details) => details,
        None => {
            cancelled();
            return Ok(());
        }
    };
    let mut selected: Option<SelectedIdentity> = None;

    loop {
        let outcome = verify_with_retries(
            || {
                if let Some(identity) = &selected {
                    keys::validate_reference(&identity.reference)
                        .map_err(|error| ConnectionError::new(error.1, error.2, error.0))?;
                }
                connection::verify_with_identity(
                    &details,
                    selected
                        .as_ref()
                        .map(|identity| identity.identity_file.as_path()),
                    progressive,
                    true,
                    |key| Some(approve_fingerprint(key, &details.host)),
                )
            },
            wait_for_retry,
            |error| {
                println!(
                    "\n{} {}",
                    style::error("[FAIL]"),
                    style::primary(error.message)
                );
                println!(
                    "{}",
                    style::secondary("Your server may be temporarily unavailable.")
                );
            },
        );
        match outcome {
            RetryOutcome::Verified(verified) => {
                let mut profile =
                    config::Profile::verified(&details, verified.info, &verified.host_key);
                if let Some(identity) = &selected {
                    profile.authentication = config::Auth::SshKey {
                        identity_file: Some(identity.identity_file.clone()),
                        identity: Some(identity.reference.clone()),
                    };
                }
                loop {
                    match config::save_profile(root, profile.clone()) {
                        Ok(()) => {
                            println!(
                                "\n{}\n\n{}\n\n{}",
                                style::success("[PASS] Server profile saved successfully"),
                                style::primary("Your server has been successfully added!"),
                                style::secondary("Press Enter to continue to your dashboard...")
                            );
                            let _ = io::stdout().flush();
                            let _ = input::read_line();
                            return Ok(());
                        }
                        Err(error) if error.1 == "REGISTRY_CONFLICT" => {
                            let name = error
                                .3
                                .as_ref()
                                .and_then(|value| value["name"].as_str())
                                .unwrap_or("existing server");
                            println!(
                                "\n{}\n{}\n\n{}\n{}\n{}\n{}",
                                style::warning(&format!(
                                    "This server is already registered as \"{}\".",
                                    name.escape_default()
                                )),
                                style::option("[1]"),
                                style::primary("Open existing server"),
                                style::option("[2]"),
                                style::primary("Change connection details"),
                                style::option("[3] Cancel")
                            );
                            print!("{} ", style::primary("Select an option:"));
                            let _ = io::stdout().flush();
                            match input::read_line().as_deref().map(str::trim) {
                                Some("1") => {
                                    if let Some(id) = error
                                        .3
                                        .as_ref()
                                        .and_then(|value| value["id"].as_str())
                                        .and_then(|id| uuid::Uuid::parse_str(id).ok())
                                    {
                                        crate::interactive::open_server_by_id(root, id)?;
                                    }
                                    return Ok(());
                                }
                                Some("2") => match collect_details(Some(&details)) {
                                    Some(updated) => {
                                        if updated.host != details.host
                                            || updated.port != details.port
                                            || updated.username != details.username
                                        {
                                            details = updated;
                                            break;
                                        }
                                        details = updated;
                                    }
                                    None => {
                                        cancelled();
                                        return Ok(());
                                    }
                                },
                                _ => {
                                    cancelled();
                                    return Ok(());
                                }
                            }
                        }
                        Err(error) => {
                            eprintln!(
                                "{}: {}",
                                style::stderr_error(error.1),
                                style::stderr_primary(error.2)
                            );
                            println!(
                                "{}\n{}",
                                style::option("[1] Retry saving"),
                                style::option("[2] Cancel setup")
                            );
                            print!("{} ", style::primary("Select an option:"));
                            let _ = io::stdout().flush();
                            if input::read_line()
                                .as_deref()
                                .is_some_and(|line| line.trim() == "1")
                            {
                                continue;
                            }
                            cancelled();
                            return Ok(());
                        }
                    }
                }
            }
            RetryOutcome::Cancelled => {
                cancelled();
                return Ok(());
            }
            RetryOutcome::Failed(error, _attempts) if error.code == "OPERATION_CANCELLED" => {
                cancelled();
                return Ok(());
            }
            RetryOutcome::Failed(error, _) if error.code == "AUTHENTICATION_FAILED" => {
                match authentication_recovery(root, &details, &mut selected)? {
                    AuthRecovery::Retry => continue,
                    AuthRecovery::Edit => match collect_details(Some(&details)) {
                        Some(updated) => details = updated,
                        None => {
                            cancelled();
                            return Ok(());
                        }
                    },
                    AuthRecovery::Cancel => {
                        cancelled();
                        return Ok(());
                    }
                }
            }
            RetryOutcome::Failed(error, attempts) => match failure_choice(&error, attempts) {
                Some("retry") => continue,
                Some("edit") => match collect_details(Some(&details)) {
                    Some(updated) => details = updated,
                    None => {
                        cancelled();
                        return Ok(());
                    }
                },
                _ => {
                    cancelled();
                    return Ok(());
                }
            },
        }
    }
}

pub fn verify_interactively_with_identity(
    details: &ServerDetails,
    identity_file: Option<&std::path::Path>,
    progressive: bool,
) -> std::result::Result<connection::VerifiedServer, ConnectionError> {
    loop {
        match verify_with_retries(
            || {
                connection::verify_with_identity(details, identity_file, progressive, true, |key| {
                    Some(approve_fingerprint(key, &details.host))
                })
            },
            wait_for_retry,
            |error| {
                println!(
                    "{} {}",
                    style::error("[FAIL]"),
                    style::primary(error.message)
                )
            },
        ) {
            RetryOutcome::Verified(verified) => return Ok(verified),
            RetryOutcome::Cancelled => {
                return Err(ConnectionError::new(
                    "OPERATION_CANCELLED",
                    "Connection verification was cancelled.",
                    23,
                ));
            }
            RetryOutcome::Failed(error, _) if error.code == "OPERATION_CANCELLED" => {
                return Err(error);
            }
            RetryOutcome::Failed(error, _) => {
                println!("\n{}", style::error(error.message));
                println!(
                    "{}\n{}",
                    style::option("[1] Retry connection"),
                    style::option("[2] Back to server")
                );
                print!("{} ", style::primary("Select an option:"));
                let _ = io::stdout().flush();
                if !input::read_line()
                    .as_deref()
                    .is_some_and(|line| line.trim() == "1")
                {
                    return Err(error);
                }
            }
        }
    }
}

pub fn confirm_unknown_key(key: &HostKey, host: &str) -> bool {
    approve_fingerprint(key, host)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(code: &'static str) -> ConnectionError {
        ConnectionError::new(code, "test failure", 10)
    }

    #[test]
    fn retries_temporary_failures_at_two_and_five_seconds_then_succeeds() {
        let mut results = [Err(failure("CONNECTION_TIMEOUT")), Ok(42)].into_iter();
        let mut waits = Vec::new();
        let outcome = verify_with_retries(
            || results.next().unwrap(),
            |seconds, retry| {
                waits.push((seconds, retry));
                true
            },
            |_| {},
        );
        assert!(matches!(outcome, RetryOutcome::Verified(42)));
        assert_eq!(waits, [(2, 2)]);
        assert_eq!(retry_delay(1), 2);
        assert_eq!(retry_delay(2), 5);
    }

    #[test]
    fn automatic_retries_are_bounded_and_manual_cancel_stops_them() {
        let mut attempts = 0;
        let mut waits = Vec::new();
        let outcome = verify_with_retries(
            || -> std::result::Result<(), ConnectionError> {
                attempts += 1;
                Err(failure("CONNECTION_REFUSED"))
            },
            |seconds, retry| {
                waits.push((seconds, retry));
                true
            },
            |_| {},
        );
        assert!(
            matches!(outcome, RetryOutcome::Failed(error, 3) if error.code == "CONNECTION_REFUSED")
        );
        assert_eq!(attempts, 3);
        assert_eq!(waits, [(2, 2), (5, 3)]);

        let mut attempts = 0;
        let outcome = verify_with_retries(
            || -> std::result::Result<(), ConnectionError> {
                attempts += 1;
                Err(failure("CONNECTION_TIMEOUT"))
            },
            |_, _| false,
            |_| {},
        );
        assert!(matches!(outcome, RetryOutcome::Cancelled));
        assert_eq!(attempts, 1);
    }

    #[test]
    fn authentication_and_security_errors_are_not_retried_automatically() {
        for code in [
            "AUTHENTICATION_FAILED",
            "HOST_KEY_CHANGED",
            "SSH_PROTOCOL_ERROR",
        ] {
            let mut attempts = 0;
            let outcome = verify_with_retries(
                || -> std::result::Result<(), ConnectionError> {
                    attempts += 1;
                    Err(failure(code))
                },
                |_, _| panic!("non-retryable error must not wait"),
                |_| {},
            );
            assert!(matches!(outcome, RetryOutcome::Failed(error, 1) if error.code == code));
            assert_eq!(attempts, 1);
        }
    }
}
