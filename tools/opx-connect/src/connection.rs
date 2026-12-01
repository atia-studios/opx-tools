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

pub fn open_ssh_session(
    details: &ServerDetails,
    mut approve_unknown: impl FnMut(&HostKey) -> Option<bool>,
) -> Result<std::process::ExitStatus, ConnectionError> {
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
    let keys = terminal::run_stage(
        "SSH service responding",
        || ssh::scan_keys(details),
        false,
        true,
    )?;
    let (_key, trust) = verify_identity(details, &keys, false, true, &mut approve_unknown)?;
    let safe_name = details.name.escape_default().to_string();
    let safe_username = details.username.escape_default().to_string();
    println!(
        "\n{}\n{}\n\n{} {}\n{} {}\n\n{}\n  {}\n  {}\n\n{}\n{}",
        style::brand("OPX CONNECT — SSH TERMINAL"),
        style::separator("----------------------------------------"),
        style::primary("Server:"),
        style::primary(&safe_name),
        style::primary("Username:"),
        style::primary(&safe_username),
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
    ssh::interactive_session(details, &trust)
}

pub fn verify(
    details: &ServerDetails,
    progressive: bool,
    human: bool,
    mut approve_unknown: impl FnMut(&HostKey) -> Option<bool>,
) -> Result<VerifiedServer, ConnectionError> {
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
    let (host_key, trust) =
        verify_identity(details, &keys, progressive, human, &mut approve_unknown)?;
    let auth_name = "Authenticating with SSH";
    let auth_started = terminal::begin_check(auth_name, progressive, human);
    let authentication = ssh::authenticate(details, &trust);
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
        || ssh::verify_remote_command(details, &trust),
        progressive,
        human,
    )?;
    let info = terminal::run_stage(
        "Server information retrieved",
        || ssh::retrieve_info(details, &trust),
        progressive,
        human,
    )?;

    if human {
        terminal::display_verified(&details.name, &details.host, details.port, &host_key, &info);
    }
    Ok(VerifiedServer { info, host_key })
}
