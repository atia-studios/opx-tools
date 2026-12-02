use crate::{
    connectivity::{self, ConnectionError, ServerDetails},
    server_info::ServerInfo,
    ssh::{self, HostIdentity, HostKey},
    style,
    terminal::{self, CheckState},
};
use std::io::{self, Write};

pub struct VerifiedServer {
    pub info: ServerInfo,
    pub host_key: HostKey,
}

fn verify_identity(
    details: &ServerDetails,
    keys: &[String],
    progressive: bool,
    human: bool,
    approve: &mut impl FnMut(&HostKey) -> Option<bool>,
) -> Result<(HostKey, ssh::TrustStore), ConnectionError> {
    let name = "Trusted host key matches known_hosts";
    let started = terminal::begin_check(name, progressive, human);
    let identity = ssh::inspect_identity(details, keys);
    match identity {
        Err(error) => {
            terminal::finish_check(name, CheckState::Fail, started, progressive, human);
            Err(error)
        }
        Ok(HostIdentity::Trusted(key)) => match ssh::trust_store(details, &key) {
            Ok(trust) => {
                terminal::finish_check(name, CheckState::Pass, started, progressive, human);
                Ok((key, trust))
            }
            Err(error) => {
                terminal::finish_check(name, CheckState::Fail, started, progressive, human);
                Err(error)
            }
        },
        Ok(HostIdentity::Unknown(key)) => {
            terminal::finish_check(name, CheckState::Warning, started, progressive, human);
            match approve(&key) {
                Some(true) => {
                    let trust = ssh::trust_approved_key(details, &key)?;
                    terminal::approval_accepted(human);
                    Ok((key, trust))
                }
                Some(false) => {
                    terminal::approval_cancelled(human);
                    Err(ConnectionError::new(
                        "OPERATION_CANCELLED",
                        "Setup was cancelled without trusting the unknown SSH host key.",
                        23,
                    ))
                }
                None => Err(ConnectionError::new(
                    "HOST_KEY_UNTRUSTED",
                    "The SSH host identity is not trusted. Verify its fingerprint through a trusted source before approving it.",
                    17,
                )),
            }
        }
    }
}

pub fn open_ssh_session_with_identity(
    details: &ServerDetails,
    identity_file: Option<&std::path::Path>,
    approve_unknown: impl FnMut(&HostKey) -> Option<bool>,
) -> Result<std::process::ExitStatus, ConnectionError> {
    open_ssh_session_with_expected_host_key(details, identity_file, None, approve_unknown)
}

pub fn open_registered_ssh_session_with_identity(
    details: &ServerDetails,
    identity_file: Option<&std::path::Path>,
    expected_host_fingerprint: Option<&str>,
) -> Result<std::process::ExitStatus, ConnectionError> {
    open_ssh_session_with_expected_host_key(
        details,
        identity_file,
        expected_host_fingerprint,
        |_| None,
    )
}

fn open_ssh_session_with_expected_host_key(
    details: &ServerDetails,
    identity_file: Option<&std::path::Path>,
    expected_host_fingerprint: Option<&str>,
    mut approve_unknown: impl FnMut(&HostKey) -> Option<bool>,
) -> Result<std::process::ExitStatus, ConnectionError> {
    ssh::validate_identity_file(identity_file)?;
    terminal::run_stage(
        "Connection details validated",
        || connectivity::validate(details),
        false,
        true,
    )?;
    let trust = if let Some(expected_fingerprint) = expected_host_fingerprint {
        let name = "Previously approved SSH host key";
        let started = terminal::begin_check(name, false, true);
        match ssh::approved_host_key(details, expected_fingerprint)
            .and_then(|key| ssh::trust_store(details, &key))
        {
            Ok(trust) => {
                terminal::finish_check(name, CheckState::Pass, started, false, true);
                trust
            }
            Err(error) => {
                terminal::finish_check(name, CheckState::Fail, started, false, true);
                return Err(error);
            }
        }
    } else {
        let addresses = terminal::run_stage(
            "Hostname resolved",
            || connectivity::resolve(&details.host, details.port),
            false,
            true,
        )?;
        terminal::run_stage(
            "Server reachable",
            || connectivity::check_tcp(&addresses),
            false,
            true,
        )?;
        let keys = terminal::run_stage(
            "SSH service responding",
            || ssh::scan_keys(details),
            false,
            true,
        )?;
        verify_identity(details, &keys, false, true, &mut approve_unknown)?.1
    };
    let safe_name = details.name.escape_default().to_string();
    let safe_username = details.username.escape_default().to_string();
    println!(
        "\n{}\n{}\n\n{} {}\n{} {}\n{} {}\n\n{}\n  {}\n  {}\n\n{}\n{}",
        style::brand("OPX CONNECT — SSH TERMINAL"),
        style::separator("----------------------------------------"),
        style::primary("Server:"),
        style::primary(&safe_name),
        style::primary("Username:"),
        style::primary(&safe_username),
        style::primary("Connection:"),
        style::secondary("Fresh direct SSH authentication"),
        style::primary("You are about to enter your server's terminal."),
        style::secondary("Type exit and press Enter, or press Ctrl+D at the shell prompt."),
        style::secondary("Emergency disconnect: press Enter, then type ~. (tilde, then period)."),
        style::separator("----------------------------------------"),
        style::progress("Opening SSH terminal..."),
    );
    io::stdout().flush().map_err(|_| {
        ConnectionError::new(
            "UNKNOWN_CONNECTION_ERROR",
            "Could not flush the SSH terminal instructions to the terminal.",
            13,
        )
    })?;
    if identity_file.is_some() {
        ssh::interactive_session_with_identity(details, &trust, identity_file)
    } else {
        ssh::interactive_session(details, &trust)
    }
}

#[cfg(unix)]
pub fn open_ssh_session_reusing(
    details: &ServerDetails,
    control_path: &std::path::Path,
    trusted_hosts_path: &std::path::Path,
    identity_file: Option<&std::path::Path>,
) -> Result<std::process::ExitStatus, ConnectionError> {
    terminal::run_stage(
        "Connection details validated",
        || connectivity::validate(details),
        false,
        true,
    )?;
    let safe_name = details.name.escape_default().to_string();
    let safe_username = details.username.escape_default().to_string();
    println!(
        "\n{}\n{}\n\n{} {}\n{} {}\n{} {}\n\n{}\n  {}\n  {}\n\n{}\n{}",
        style::brand("OPX CONNECT — SSH TERMINAL"),
        style::separator("----------------------------------------"),
        style::primary("Server:"),
        style::primary(&safe_name),
        style::primary("Username:"),
        style::primary(&safe_username),
        style::primary("Connection:"),
        style::success("Existing managed SSH connection"),
        style::primary("You are about to enter your server's terminal."),
        style::secondary("Type exit and press Enter, or press Ctrl+D at the shell prompt."),
        style::secondary(
            "Enter, then ~. closes this terminal channel; OpenSSH returns a nonzero status, but the manager-owned connection stays connected."
        ),
        style::separator("----------------------------------------"),
        style::progress("Opening SSH terminal..."),
    );
    io::stdout().flush().map_err(|_| {
        ConnectionError::new(
            "UNKNOWN_CONNECTION_ERROR",
            "Could not flush the SSH terminal instructions to the terminal.",
            13,
        )
    })?;
    ssh::interactive_session_reusing(details, control_path, trusted_hosts_path, identity_file)
}

pub fn authorize_public_key(
    details: &ServerDetails,
    public_key_line: &str,
    mut approve_unknown: impl FnMut(&HostKey) -> Option<bool>,
) -> Result<bool, ConnectionError> {
    terminal::run_stage(
        "Connection details validated",
        || connectivity::validate(details),
        false,
        true,
    )?;
    let addresses = terminal::run_stage(
        "Hostname resolved",
        || connectivity::resolve(&details.host, details.port),
        false,
        true,
    )?;
    terminal::run_stage(
        "Server reachable",
        || connectivity::check_tcp(&addresses),
        false,
        true,
    )?;
    let host_keys = terminal::run_stage(
        "SSH service responding",
        || ssh::scan_keys(details),
        false,
        true,
    )?;
    let (_, trust) = verify_identity(details, &host_keys, false, true, &mut approve_unknown)?;
    ssh::authorize_public_key_with_password(details, &trust, public_key_line)
}

pub fn verify(
    details: &ServerDetails,
    progressive: bool,
    human: bool,
    approve_unknown: impl FnMut(&HostKey) -> Option<bool>,
) -> Result<VerifiedServer, ConnectionError> {
    verify_with_identity(details, None, progressive, human, approve_unknown)
}

pub fn verify_with_identity(
    details: &ServerDetails,
    identity_file: Option<&std::path::Path>,
    progressive: bool,
    human: bool,
    approve_unknown: impl FnMut(&HostKey) -> Option<bool>,
) -> Result<VerifiedServer, ConnectionError> {
    verify_with_expected_host_key(
        details,
        identity_file,
        None,
        progressive,
        human,
        approve_unknown,
    )
}

pub fn verify_registered_with_identity(
    details: &ServerDetails,
    identity_file: Option<&std::path::Path>,
    expected_host_fingerprint: Option<&str>,
    progressive: bool,
    human: bool,
) -> Result<VerifiedServer, ConnectionError> {
    verify_with_expected_host_key(
        details,
        identity_file,
        expected_host_fingerprint,
        progressive,
        human,
        |_| None,
    )
}

fn verify_with_expected_host_key(
    details: &ServerDetails,
    identity_file: Option<&std::path::Path>,
    expected_host_fingerprint: Option<&str>,
    progressive: bool,
    human: bool,
    mut approve_unknown: impl FnMut(&HostKey) -> Option<bool>,
) -> Result<VerifiedServer, ConnectionError> {
    ssh::validate_identity_file(identity_file)?;
    if human {
        terminal::connection_header(
            &details.name,
            &details.host,
            details.port,
            &details.username,
        );
    }
    terminal::run_stage(
        "Connection details validated",
        || connectivity::validate(details),
        progressive,
        human,
    )?;
    let (host_key, trust) = if let Some(expected_fingerprint) = expected_host_fingerprint {
        let name = "Previously approved SSH host key";
        let started = terminal::begin_check(name, progressive, human);
        let key = ssh::approved_host_key(details, expected_fingerprint);
        match key {
            Ok(key) => match ssh::trust_store(details, &key) {
                Ok(trust) => {
                    terminal::finish_check(name, CheckState::Pass, started, progressive, human);
                    (key, trust)
                }
                Err(error) => {
                    terminal::finish_check(name, CheckState::Fail, started, progressive, human);
                    return Err(error);
                }
            },
            Err(error) => {
                terminal::finish_check(name, CheckState::Fail, started, progressive, human);
                return Err(error);
            }
        }
    } else {
        let addresses = terminal::run_stage(
            "Hostname resolved",
            || connectivity::resolve(&details.host, details.port),
            progressive,
            human,
        )?;
        terminal::run_stage(
            "Server reachable",
            || connectivity::check_tcp(&addresses),
            progressive,
            human,
        )?;
        let keys = terminal::run_stage(
            "SSH service responding",
            || ssh::scan_keys(details),
            progressive,
            human,
        )?;
        verify_identity(details, &keys, progressive, human, &mut approve_unknown)?
    };
    let auth_name = "Authenticating with SSH";
    let auth_started = terminal::begin_check(auth_name, progressive, human);
    let authentication = if identity_file.is_some() {
        ssh::authenticate_with_identity(details, &trust, identity_file)
    } else {
        ssh::authenticate(details, &trust)
    };
    let authenticated = authentication.is_ok();
    let identity_verified = authenticated
        || authentication
            .as_ref()
            .is_err_and(|error| error.code == "AUTHENTICATION_FAILED");
    terminal::finish_authentication(
        authenticated,
        identity_verified,
        auth_started,
        progressive,
        human,
    );
    if let Err(error) = authentication {
        if human && error.code == "AUTHENTICATION_FAILED" {
            terminal::authentication_failure();
        }
        return Err(error);
    }
    terminal::run_stage(
        "Remote command execution verified",
        || {
            if identity_file.is_some() {
                ssh::verify_remote_command_with_identity(details, &trust, identity_file)
            } else {
                ssh::verify_remote_command(details, &trust)
            }
        },
        progressive,
        human,
    )?;
    let info = terminal::run_stage(
        "Server information retrieved",
        || {
            if identity_file.is_some() {
                ssh::retrieve_info_with_identity(details, &trust, identity_file)
            } else {
                ssh::retrieve_info(details, &trust)
            }
        },
        progressive,
        human,
    )?;

    if human {
        terminal::display_verified(&details.name, &details.host, details.port, &host_key, &info);
    }
    Ok(VerifiedServer { info, host_key })
}
