use crate::{
    connectivity::ConnectionError,
    server_info::{self, ServerInfo},
    ssh::HostKey,
    style,
};
use std::{
    io::{self, Write},
    thread,
    time::{Duration, Instant},
};

const MIN_CHECK_DISPLAY_MS: u64 = 120;

pub enum CheckState {
    Pass,
    Warning,
    Fail,
}

pub fn connection_header(name: &str, host: &str, port: u16, username: &str) {
    println!(
        "{}\n{} {}\n{} {}:{}\n{} {}",
        style::brand("OPX CONNECT — CONNECTION VERIFICATION"),
        style::secondary("Server:"),
        style::primary(name),
        style::secondary("Address:"),
        style::primary(host),
        port,
        style::secondary("Username:"),
        style::primary(username),
    );
}

pub fn begin_check(name: &str, progressive: bool, human: bool) -> Instant {
    if human && progressive {
        print!("\r{} {}", style::progress("[...]"), style::primary(name));
        let _ = io::stdout().flush();
    }
    Instant::now()
}

pub fn finish_check(
    name: &str,
    result: CheckState,
    started: Instant,
    progressive: bool,
    human: bool,
) {
    if progressive
        && let Some(remaining) =
            Duration::from_millis(MIN_CHECK_DISPLAY_MS).checked_sub(started.elapsed())
    {
        thread::sleep(remaining);
    }
    if !human {
        return;
    }
    let (indicator, label) = match result {
        CheckState::Pass => (style::success("[PASS]"), name),
        CheckState::Warning => (
            style::warning("[WARN]"),
            "Server identity is not trusted yet",
        ),
        CheckState::Fail => (style::error("[FAIL]"), name),
    };
    if progressive {
        println!("\r{indicator} {}", style::primary(label));
    } else {
        println!("{indicator} {}", style::primary(label));
    }
}

pub fn finish_authentication(
    authenticated: bool,
    identity_verified: bool,
    started: Instant,
    progressive: bool,
    human: bool,
) {
    if progressive
        && let Some(remaining) =
            Duration::from_millis(MIN_CHECK_DISPLAY_MS).checked_sub(started.elapsed())
    {
        thread::sleep(remaining);
    }
    if !human {
        return;
    }
    let carriage_return = if progressive { "\r" } else { "" };
    if !identity_verified {
        println!(
            "{carriage_return}{} {}",
            style::error("[FAIL]"),
            style::primary("SSH host identity could not be verified")
        );
        return;
    }
    println!(
        "{carriage_return}{} {}",
        style::success("[PASS]"),
        style::primary("Server identity verified")
    );
    println!(
        "{} {}",
        if authenticated {
            style::success("[PASS]")
        } else {
            style::error("[FAIL]")
        },
        style::primary(if authenticated {
            "SSH authentication successful"
        } else {
            "SSH authentication unsuccessful"
        })
    );
}

pub fn run_stage<T>(
    name: &str,
    operation: impl FnOnce() -> Result<T, ConnectionError>,
    progressive: bool,
    human: bool,
) -> Result<T, ConnectionError> {
    let started = begin_check(name, progressive, human);
    let result = operation();
    finish_check(
        name,
        if result.is_ok() {
            CheckState::Pass
        } else {
            CheckState::Fail
        },
        started,
        progressive,
        human,
    );
    result
}

pub fn approval_accepted(human: bool) {
    if human {
        println!(
            "{} {}",
            style::success("[PASS]"),
            style::primary("Host fingerprint approved for this setup session")
        );
    }
}

pub fn approval_cancelled(human: bool) {
    if human {
        println!(
            "{} {}",
            style::warning("[WARN]"),
            style::primary("Host identity was not trusted")
        );
    }
}

pub fn display_verified(name: &str, host: &str, port: u16, key: &HostKey, info: &ServerInfo) {
    use server_info::{display, format_bytes};
    println!("\n{}", style::brand("OPX CONNECT — SERVER VERIFIED"));
    for text in [
        "SSH authentication successful",
        "Remote command execution verified",
        "Server information retrieved",
    ] {
        println!("{} {}", style::success("[PASS]"), style::primary(text));
    }
    println!(
        "{}",
        style::separator("----------------------------------------")
    );
    println!("{}", style::primary(&format!("Server name:       {name}")));
    println!(
        "{}",
        style::primary(&format!("Address:           {host}:{port}"))
    );
    println!(
        "{}",
        style::primary(&format!(
            "Username:          {}",
            display(&info.authenticated_username)
        ))
    );
    println!(
        "{}",
        style::primary(&format!("Hostname:          {}", display(&info.hostname)))
    );
    println!(
        "{}",
        style::primary(&format!(
            "Operating system:  {} {}",
            display(&info.os_name),
            display(&info.os_version)
        ))
    );
    println!(
        "{}",
        style::primary(&format!(
            "Architecture:      {}",
            display(&info.architecture)
        ))
    );
    println!(
        "{}",
        style::primary(&format!(
            "CPU cores:         {}",
            info.logical_cpu_cores
                .map_or_else(|| "Unavailable".into(), |n| n.to_string())
        ))
    );
    println!(
        "{}",
        style::primary(&format!(
            "Total memory:      {}",
            format_bytes(info.memory_total_bytes)
        ))
    );
    println!(
        "{}",
        style::primary(&format!(
            "Root filesystem:   {}",
            format_bytes(info.root_filesystem_total_bytes)
        ))
    );
    println!(
        "{}",
        style::primary(&format!(
            "Available storage: {}",
            format_bytes(info.root_filesystem_available_bytes)
        ))
    );
    println!("{}", style::primary("Authentication:    SSH public key"));
    println!(
        "{}",
        style::separator("----------------------------------------")
    );
    println!(
        "{}",
        style::success("Your server connection has been verified.")
    );
    println!(
        "{}",
        style::secondary(&format!(
            "Host key fingerprint: {} ({})",
            key.fingerprint, key.key_type
        ))
    );
}

pub fn authentication_failure() {
    println!(
        "\n{}",
        style::error("[FAIL] SSH authentication unsuccessful")
    );
    println!(
        "\n{}",
        style::primary("Your computer could not authenticate using\nits existing SSH credentials.")
    );
    println!("\n{}", style::primary("Possible reasons:"));
    println!(
        "{}",
        style::secondary(
            "- Your SSH public key is not authorized.\n- Your SSH username is incorrect.\n- Your SSH key is unavailable or locked.\n- The server does not permit this login method."
        )
    );
    println!(
        "{}",
        style::secondary(
            "Automatic SSH key setup will be introduced in a later development phase."
        )
    );
}
