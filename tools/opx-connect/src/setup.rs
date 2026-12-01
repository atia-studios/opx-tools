use crate::{
    config, connection,
    connectivity::{self, ConnectionError, ServerDetails},
    doctor,
    error::{Error, Result},
    input,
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

    loop {
        let outcome = verify_with_retries(
            || {
                connection::verify(&details, progressive, true, |key| {
                    Some(approve_fingerprint(key, &details.host))
                })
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
                let profile =
                    config::Profile::verified(&details, verified.info, &verified.host_key);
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

pub fn verify_interactively(
    details: &ServerDetails,
    progressive: bool,
) -> std::result::Result<connection::VerifiedServer, ConnectionError> {
    loop {
        match verify_with_retries(
            || {
                connection::verify(details, progressive, true, |key| {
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
