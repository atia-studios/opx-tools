use crate::{
    config,
    error::{Error, Result},
    paths, style,
};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
    path::Path,
    thread,
    time::{Duration, Instant},
};

const MIN_CHECK_DISPLAY_MS: u64 = 120;

#[derive(Clone, Copy)]
enum State {
    Pass,
    Fail,
    Warn,
    Skip,
}

impl State {
    fn name(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Warn => "warning",
            Self::Skip => "skipped",
        }
    }

    fn indicator(self) -> String {
        match self {
            Self::Pass => style::success("[PASS]"),
            Self::Fail => style::error("[FAIL]"),
            Self::Warn => style::warning("[WARN]"),
            Self::Skip => style::secondary("[SKIP]"),
        }
    }
}

fn present_check<T>(check: impl FnOnce() -> T) -> T {
    let started = Instant::now();
    let result = check();
    let minimum = Duration::from_millis(MIN_CHECK_DISPLAY_MS);
    if let Some(remaining) = minimum.checked_sub(started.elapsed()) {
        thread::sleep(remaining);
    }
    result
}

fn run_check(
    name: &str,
    operation: impl FnOnce() -> Result<()>,
    optional: bool,
    progressive: bool,
    checks: &mut Vec<Value>,
    problem: &mut Option<Error>,
) {
    if progressive {
        print!("\r{} {}", style::progress("[....]"), style::primary(name));
        let _ = io::stdout().flush();
    }
    let result = if progressive {
        present_check(operation)
    } else {
        operation()
    };
    let state = match result {
        Ok(()) => State::Pass,
        Err(_) if optional => State::Warn,
        Err(err) => {
            problem.get_or_insert(err);
            State::Fail
        }
    };
    if progressive {
        println!("\r{} {}", state.indicator(), style::primary(name));
    }
    checks.push(json!({"name":name,"state":state.name()}));
}

fn executable(name: &str) -> bool {
    env::var_os("PATH").is_some_and(|p| {
        env::split_paths(&p)
            .filter(|dir| dir.is_absolute())
            .any(|dir| {
                let path = dir.join(format!("{name}{}", env::consts::EXE_SUFFIX));
                let Ok(m) = fs::metadata(&path) else {
                    return false;
                };
                #[cfg(unix)]
                {
                    m.is_file()
                        && rustix::fs::accessat(
                            rustix::fs::CWD,
                            path,
                            rustix::fs::Access::EXEC_OK,
                            rustix::fs::AtFlags::EACCESS,
                        )
                        .is_ok()
                }
                #[cfg(windows)]
                {
                    m.is_file()
                }
            })
    })
}

pub fn run(root: &Path, human: bool, progressive: bool) -> Result<Value> {
    let mut checks = vec![];
    let mut problem = None;
    if human {
        println!(
            "{}\n{} {}\n{} {}\n{} {}\n{} {}",
            style::brand("OPX CONNECT — SYSTEM DIAGNOSTICS"),
            style::secondary("OS:"),
            style::primary(&format!("{} ({})", env::consts::OS, env::consts::ARCH)),
            style::secondary("Version:"),
            style::primary(env!("CARGO_PKG_VERSION")),
            style::secondary("Executable:"),
            style::primary(&env::current_exe()?.to_string_lossy()),
            style::secondary("OPX home:"),
            style::primary(&root.display().to_string())
        );
    }

    run_check(
        "configuration directory",
        || paths::config_dir(root).map(|_| ()),
        false,
        progressive,
        &mut checks,
        &mut problem,
    );
    run_check(
        "configuration readable",
        || {
            let d = paths::config_dir(root)?;
            for n in ["connect.json", "servers.json"] {
                let p = d.join(n);
                if !paths::inspect(&p, false)? {
                    return Err(Error::MISSING);
                }
                fs::File::open(p)?;
            }
            Ok(())
        },
        false,
        progressive,
        &mut checks,
        &mut problem,
    );
    run_check(
        "configuration writable (atomic file creation)",
        || {
            let d = paths::config_dir(root)?;
            paths::private_temp(&d)?;
            for name in ["connect.json", "servers.json"] {
                let path = d.join(name);
                if !paths::inspect(&path, false)? {
                    return Err(Error::MISSING);
                }
                fs::OpenOptions::new().write(true).open(path)?;
            }
            Ok(())
        },
        false,
        progressive,
        &mut checks,
        &mut problem,
    );
    run_check(
        "configuration schema",
        || config::load(root).map(|_| ()),
        false,
        progressive,
        &mut checks,
        &mut problem,
    );
    for name in ["ssh", "ssh-keygen", "ssh-add", "ssh-keyscan", "ssh-copy-id"] {
        run_check(
            name,
            || {
                if executable(name) {
                    Ok(())
                } else {
                    Err(Error(
                        4,
                        "PREREQUISITE_MISSING",
                        "An OpenSSH utility was not found on PATH.",
                        None,
                    ))
                }
            },
            matches!(name, "ssh-copy-id" | "ssh-add"),
            progressive,
            &mut checks,
            &mut problem,
        );
    }

    let passed = checks.iter().filter(|c| c["state"] == "pass").count();
    let failed = checks.iter().filter(|c| c["state"] == "fail").count();
    let warnings = checks.iter().filter(|c| c["state"] == "warning").count();
    let skipped = checks.iter().filter(|c| c["state"] == "skipped").count();
    let ready = failed == 0;
    let data = json!({"os":env::consts::OS,"architecture":env::consts::ARCH,"version":env!("CARGO_PKG_VERSION"),"executable":env::current_exe()?.to_string_lossy(),"opx_home":root.to_string_lossy(),"checks":checks});
    if human {
        if !progressive {
            for item in data["checks"].as_array().unwrap() {
                let state = match item["state"].as_str().unwrap() {
                    "pass" => State::Pass,
                    "fail" => State::Fail,
                    "warning" => State::Warn,
                    _ => State::Skip,
                };
                println!(
                    "{} {}",
                    state.indicator(),
                    style::primary(item["name"].as_str().unwrap())
                );
            }
        }
        println!(
            "\n{} {}  {}  {}  {}  {}",
            style::secondary("Summary:"),
            style::success(&format!("{passed} passed")),
            style::error(&format!("{failed} failed")),
            style::warning(&format!("{warnings} warnings")),
            style::secondary(&format!("{skipped} skipped")),
            if ready {
                style::success("Overall readiness: READY")
            } else {
                style::error("Overall readiness: NOT READY")
            }
        );
    }
    if let Some(mut err) = problem {
        err.3 = Some(data);
        Err(err)
    } else {
        Ok(data)
    }
}
