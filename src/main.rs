mod gateway;
mod guest;

use std::env;
use std::ffi::OsString;
use std::fs::{self, DirBuilder};
use std::os::unix::{ffi::OsStrExt, fs::DirBuilderExt, process::ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus};

use anyhow::{Context, Result, ensure};
use clap::Parser;
use rustix::fs::{Access, access};
use sha2::{Digest, Sha256};
use tokio::net::UnixListener;

const OMP: &str = "/usr/local/bin/omp";
const RELAY: &str = "/opt/omp-relay";
const BRIDGE: &str = "/opt/omp-bridge";

/// Launch the whole OMP process in a rootless agent-sandbox worktree.
#[derive(Parser)]
struct Cli {
    /// Allow Astra and Flash via host OMP
    #[arg(long, conflicts_with_all = ["list", "stop"])]
    gateway: bool,
    /// Create or reopen this sandbox
    #[arg(short, long, value_parser = parse_name, conflicts_with_all = ["list", "stop"])]
    name: Option<String>,
    /// List project worktrees
    #[arg(long, conflicts_with = "stop")]
    list: bool,
    /// Stop a container, keeping its worktree
    #[arg(long, value_name = "NAME", value_parser = parse_name)]
    stop: Option<String>,
    /// Pass arguments to OMP after --
    #[arg(trailing_var_arg = true, conflicts_with_all = ["list", "stop"])]
    args: Vec<OsString>,
}

fn parse_name(name: &str) -> Result<String, &'static str> {
    if (1..=32).contains(&name.len())
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        Ok(name.to_owned())
    } else {
        Err("use 1–32 lowercase letters, digits or hyphens, starting with a letter or digit")
    }
}

fn git(args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .args(args)
        .stderr(std::process::Stdio::inherit())
        .output()?;
    ensure!(out.status.success(), "git {} failed", args.join(" "));
    let mut text = String::from_utf8(out.stdout)?;
    text.truncate(text.trim_end_matches('\n').len());
    Ok(text)
}

fn executable(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file() && access(p, Access::EXEC_OK).is_ok())
}

fn private_dir(path: &Path) -> Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    Ok(())
}

fn mount(src: &Path, dst: &str) -> Result<String> {
    let src = serde_json::to_string(src)?;
    Ok(format!("{{src={src}, dst=\"{dst}\", ro=true}}"))
}

struct Bridge {
    socket: PathBuf,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.server.abort();
        let _ = fs::remove_file(&self.socket);
    }
}

fn bridge(
    state: &Path,
    root: &Path,
    name: &str,
    omp: PathBuf,
    mounts: &mut Vec<String>,
    command: &mut tokio::process::Command,
) -> Result<Bridge> {
    // Keep the mount stable across reopens, but isolate simultaneous launches.
    let key = Sha256::new()
        .chain_update(root.as_os_str().as_bytes())
        .chain_update([0])
        .chain_update(name)
        .finalize();
    let folder = state.join("bridges").join(&format!("{key:x}")[..20]);
    private_dir(&folder)?;
    mounts.push(mount(&folder, BRIDGE)?);
    mounts.push(mount(&env::current_exe()?, RELAY)?);
    let token = format!("{:012x}", getrandom::u64()? >> 16);
    command.arg(RELAY).arg(format!("{BRIDGE}/{token}"));
    let socket = folder.join(token);
    let listener =
        UnixListener::bind(&socket).with_context(|| format!("bind {}", socket.display()))?;
    Ok(Bridge {
        socket,
        server: tokio::spawn(gateway::serve(listener, omp)),
    })
}

async fn launch(cli: Cli) -> Result<ExitStatus> {
    let backend = executable("agent-sandbox")
        .context("agent-sandbox v0.2.0 required on PATH; see README.md")?;
    ensure!(
        !rustix::process::geteuid().is_root(),
        "run as an unprivileged user"
    );
    let root = PathBuf::from(git(&["rev-parse", "--show-toplevel"])?).canonicalize()?;
    match fs::symlink_metadata(root.join(".agent-sandbox")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
        Ok(_) => anyhow::bail!("project .agent-sandbox overrides are unsupported"),
    }
    ensure!(
        root.join(".git").is_dir(),
        "start in the primary Git checkout"
    );
    let omp = executable("omp")
        .context("install a standalone Linux omp binary on PATH")?
        .canonicalize()?;
    let state = env::home_dir()
        .context("missing home directory")?
        .join(".local/share/omp-sandbox");
    private_dir(&state)?;
    let config = tempfile::tempdir_in(&state)?;
    let base = config.path().join("base/fedora");
    fs::create_dir_all(&base)?;
    fs::write(
        base.join("Containerfile"),
        "FROM docker.io/library/golang:1\n",
    )?;
    let mut mounts = vec![mount(&omp, OMP)?];
    let mut command = tokio::process::Command::new(std::path::absolute(backend)?);
    let _bridge;
    if cli.list {
        command.args(["worktree", "list"]);
    } else if let Some(name) = cli.stop {
        command.args(["stop", "-n", &name]);
    } else {
        git(&["rev-parse", "--verify", "HEAD"])?;
        if !git(&["status", "--porcelain"])?.is_empty() {
            eprintln!("New worktrees start at HEAD; local edits are not copied.");
        }
        let name = match cli.name {
            Some(name) => name,
            None => format!("omp-{:010x}", getrandom::u64()? >> 24),
        };
        let flag = if cli.gateway { " --gateway" } else { "" };
        eprintln!("Sandbox: {name} | reopen: omp-sandbox{flag} -n {name}");
        command.args(["-n", &name, "--git", "worktree", "--profile=", "--"]);
        if cli.gateway {
            _bridge = bridge(&state, &root, &name, omp, &mut mounts, &mut command)?;
        }
        command
            .args([OMP, "--approval-mode", "yolo"])
            .args(cli.args);
    }
    fs::write(
        config.path().join("config.toml"),
        format!(
            "network = \"allowlist\"\nmounts = [{}]\n",
            mounts.join(", ")
        ),
    )?;
    Ok(command
        .current_dir(root)
        .env("AGENT_SANDBOX_CONFIG_DIR", config.path())
        .env("AGENT_SANDBOX_DATA_DIR", state.join("data"))
        .status()
        .await?)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<ExitCode> {
    // The guest entry point is selected by the mounted executable, never a CLI flag.
    let status = if env::current_exe()? == Path::new(RELAY) {
        let mut args = env::args_os().skip(1);
        let socket = args.next().context("missing bridge socket")?;
        ensure!(
            args.next().as_deref() == Some(OMP.as_ref()),
            "missing guest OMP command"
        );
        guest::run(socket.into(), args).await?
    } else {
        launch(Cli::parse()).await?
    };
    Ok(ExitCode::from(
        status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or_default()) as u8,
    ))
}
