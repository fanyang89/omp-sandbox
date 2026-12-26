mod appearance;
mod cleanup;
mod gateway;
mod guest;
mod mcp;

use std::env;
use std::ffi::OsString;
use std::fs::{self, DirBuilder};
use std::io::{self, IsTerminal};
use std::os::unix::{ffi::OsStrExt, fs::DirBuilderExt, process::ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus, Stdio};

use anyhow::{Context, Result, ensure};
use clap::Parser;
use cliclack::{intro, log, outro, outro_cancel};
use rustix::fs::{Access, access};
use sha2::{Digest, Sha256};
use tokio::net::UnixListener;

const OMP: &str = "/usr/local/bin/omp";
const RELAY: &str = "/opt/omp-relay";
const BRIDGE: &str = "/opt/omp-bridge";

/// Launch the whole OMP process in a rootless agent-sandbox worktree.
#[derive(Parser)]
struct Cli {
    /// Disable the host model gateway (enabled by default)
    #[arg(long, conflicts_with_all = ["list", "stop"])]
    no_gateway: bool,
    /// Share only these read-only host MCP servers (comma-separated)
    #[arg(long, value_name = "SERVERS", value_delimiter = ',', conflicts_with_all = ["no_mcp", "list", "stop", "list_mcp"])]
    mcp: Vec<String>,
    /// Do not share any host MCP servers
    #[arg(long, conflicts_with_all = ["list", "stop", "list_mcp"])]
    no_mcp: bool,
    /// List eligible host MCP servers without connecting to them
    #[arg(long, conflicts_with_all = ["name", "args", "list", "stop", "no_gateway"])]
    list_mcp: bool,
    /// Create or reopen this sandbox
    #[arg(value_parser = parse_name, conflicts_with_all = ["list", "stop"])]
    name: Option<String>,
    /// List project worktrees
    #[arg(long, conflicts_with = "stop")]
    list: bool,
    /// Stop a container, keeping its worktree
    #[arg(long, value_name = "NAME", value_parser = parse_name)]
    stop: Option<String>,
    /// Remove a stopped, clean worktree merged into HEAD; keep its branch
    #[arg(long, value_name = "NAME", value_parser = parse_name, conflicts_with_all = ["name", "args", "list", "stop", "list_mcp", "mcp", "no_mcp", "no_gateway"])]
    clean: Option<String>,
    /// Pass arguments to OMP after --
    #[arg(last = true, value_name = "OMP_ARGS", conflicts_with_all = ["list", "stop"])]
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

fn workspace_dir(state: &Path, root: &Path, name: &str) -> Result<PathBuf> {
    // Keep the mount stable across reopens, but isolate simultaneous launches.
    let key = Sha256::new()
        .chain_update(root.as_os_str().as_bytes())
        .chain_update([0])
        .chain_update(name)
        .finalize();
    let folder = state.join(&format!("{key:x}")[..20]);
    private_dir(&folder)?;
    Ok(folder)
}

fn bridge(folder: &Path, omp: PathBuf, command: &mut tokio::process::Command) -> Result<Bridge> {
    let token = format!("{:012x}", getrandom::u64()? >> 16);
    command.arg(format!("{BRIDGE}/{token}"));
    let socket = folder.join(token);
    let listener =
        UnixListener::bind(&socket).with_context(|| format!("bind {}", socket.display()))?;
    Ok(Bridge {
        socket,
        server: tokio::spawn(gateway::serve(listener, omp)),
    })
}

async fn manage(command: &mut tokio::process::Command, cli: &Cli) -> Result<ExitStatus> {
    if let Some(name) = &cli.clean {
        command.args(["worktree", "rm", name]);
    } else if let Some(name) = &cli.stop {
        command.args(["stop", "-n", name]);
    } else {
        command.args(["worktree", "list"]);
    }
    // Keep the backend's stdout intact for pipes and redirected output.
    if !io::stdout().is_terminal() || !io::stderr().is_terminal() {
        return Ok(command.status().await?);
    }

    if let Some(name) = &cli.clean {
        intro(format!("Remove worktree · {name}"))?;
    } else if let Some(name) = &cli.stop {
        intro(format!("Stop sandbox · {name}"))?;
    } else {
        intro("Sandbox worktrees")?;
    }
    let output = command
        .stdout(Stdio::piped())
        .spawn()?
        .wait_with_output()
        .await?;
    let text = String::from_utf8_lossy(&output.stdout);
    let text = text.trim_end();
    if !output.status.success() {
        if !text.is_empty() {
            log::error(text)?;
        }
        outro_cancel(format!("agent-sandbox: {}", output.status))?;
    } else if let Some(name) = &cli.clean {
        log::success(text)?;
        outro(format!("Kept branch asb/{name}"))?;
    } else if cli.stop.is_some() {
        outro(text)?;
    } else if text.is_empty() || text == "no worktrees" {
        outro("No worktrees. Start one with omp-sandbox <name>")?;
    } else {
        log::info(text)?;
        outro("Open: omp-sandbox <name>")?;
    }
    Ok(output.status)
}

fn omp_path() -> Result<PathBuf> {
    Ok(executable("omp")
        .context("install a standalone Linux omp binary on PATH")?
        .canonicalize()?)
}

fn list_mcp() -> Result<()> {
    let omp = omp_path()?;
    let prefs = appearance::load(&omp)?;
    let servers = mcp::discover(&omp, &prefs.allowed_servers)?;
    let interactive = io::stdout().is_terminal() && io::stderr().is_terminal();
    let mut table = if servers.is_empty() {
        "No eligible host MCP servers".to_owned()
    } else {
        format!("{:<20} {:<12} TRANSPORT", "SERVER", "ALIAS")
    };
    for server in &servers {
        use std::fmt::Write;
        write!(
            table,
            "\n{:<20} {:<12} {}",
            server.name, server.service, server.transport
        )?;
    }
    if interactive {
        intro("Read-only host MCP")?;
        if servers.is_empty() {
            outro(table)?;
        } else {
            log::info(table)?;
            outro("Select: omp-sandbox <name> --mcp <servers>")?;
        }
    } else {
        println!("{table}");
    }
    Ok(())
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
    let omp = omp_path()?;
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
    let backend = std::path::absolute(backend)?;
    let backend_command = || {
        let mut command = tokio::process::Command::new(&backend);
        command
            .current_dir(&root)
            .env("AGENT_SANDBOX_CONFIG_DIR", config.path())
            .env("AGENT_SANDBOX_DATA_DIR", state.join("data"));
        command
    };
    let mut command = backend_command();
    let write_config = |mounts: &[String]| {
        fs::write(
            config.path().join("config.toml"),
            format!(
                "network = \"allowlist\"\nmounts = [{}]\n",
                mounts.join(", ")
            ),
        )
    };
    if cli.list || cli.stop.is_some() || cli.clean.is_some() {
        write_config(&mounts)?;
        if let Some(name) = &cli.clean {
            let list = backend_command()
                .args(["worktree", "list"])
                .stdout(Stdio::piped())
                .spawn()?
                .wait_with_output()
                .await?;
            ensure!(list.status.success(), "cannot list sandbox worktrees");
            cleanup::check(&root, name, std::str::from_utf8(&list.stdout)?)?;
        }
        return manage(&mut command, &cli).await;
    }

    git(&["rev-parse", "--verify", "HEAD"])?;
    let name = match cli.name {
        Some(name) => name,
        None => format!("omp-{:010x}", getrandom::u64()? >> 24),
    };
    intro(format!("omp-sandbox · {name}"))?;
    if !git(&["status", "--porcelain"])?.is_empty() {
        log::warning("New worktrees start at HEAD. Local edits are not copied.")?;
    }
    command.args(["-n", &name, "--git", "worktree", "--profile=", "--"]);
    let prefs = appearance::load(&omp);
    let servers = if cli.no_mcp {
        Vec::new()
    } else {
        let discovered = prefs
            .as_ref()
            .map_err(|_| anyhow::anyhow!("cannot read OMP preferences"))
            .and_then(|p| mcp::discover(&omp, &p.allowed_servers));
        match discovered {
            Ok(servers) => mcp::select(servers, &cli.mcp)?,
            Err(_) if cli.mcp.is_empty() => {
                log::warning("Could not read host MCP settings. Sharing no servers.")?;
                Vec::new()
            }
            Err(error) => return Err(error),
        }
    };
    let mut overlay_config = prefs.map(|p| p.appearance).unwrap_or_else(|_| {
        let _ = log::warning("Could not read host OMP appearance. Using sandbox defaults.");
        serde_json::Value::Null
    });
    // Keep the appearance mount separate from model sockets when opting out.
    let (base, dest) = if cli.no_gateway {
        (state.join("appearance"), "/opt/omp-appearance")
    } else {
        (state.join("bridges"), BRIDGE)
    };
    let folder = workspace_dir(&base, &root, &name)?;
    mounts.push(mount(&folder, dest)?);
    let mut reopen = String::from("omp-sandbox");
    let shared;
    if !cli.no_gateway || !servers.is_empty() {
        mounts.push(mount(&env::current_exe()?, RELAY)?);
        command.arg(RELAY);
    }
    if cli.no_mcp {
        reopen.push_str(" --no-mcp");
    } else if !cli.mcp.is_empty() {
        reopen.push_str(" --mcp ");
        reopen.push_str(&cli.mcp.join(","));
    }
    if !servers.is_empty() {
        let allowed = servers.iter().map(|s| s.name.as_str()).collect::<Vec<_>>();
        overlay_config["mcp"] = serde_json::json!({
            "shared": false,
            "enableProjectConfig": false,
            "allowedServers": allowed,
            "startupTimeoutMs": 5000,
        });
        let names = allowed.join(",");
        let dir = workspace_dir(&state.join("mcp"), &root, &format!("{name}\\0{names}"))?;
        mounts.push(mount(&dir, mcp::MOUNT)?);
        shared = mcp::start(servers, &names, &omp, config.path(), &dir)?;
        command.arg("--mcp-config").arg(&shared.config);
        log::info(format!("Read-only host MCP: {names}"))?;
    }
    let _bridge;
    if cli.no_gateway {
        log::info("Host gateway off")?;
        reopen.push_str(" --no-gateway");
    } else {
        _bridge = bridge(&folder, omp, &mut command)?;
        log::warning("Gateway on. Any sandbox process can use host model quota.")?;
    }
    command.args([OMP, "--approval-mode", "yolo"]);
    let overlay;
    if overlay_config
        .as_object()
        .is_some_and(|map| !map.is_empty())
    {
        overlay = tempfile::Builder::new()
            .suffix(".yml")
            .tempfile_in(&folder)?;
        serde_json::to_writer(overlay.as_file(), &overlay_config)?;
        command
            .arg("--config")
            .arg(Path::new(dest).join(overlay.path().file_name().unwrap()));
    }
    write_config(&mounts)?;
    outro(format!("Reopen: {reopen} {name}"))?;
    Ok(command.args(cli.args).status().await?)
}

async fn run() -> Result<ExitCode> {
    // The guest entry point is selected by the mounted executable, never a CLI flag.
    let status = if env::current_exe()? == Path::new(RELAY) {
        let mut args = env::args_os().skip(1);
        let mut first = args.next().context("missing guest command")?;
        if first == "--mcp-relay" {
            let socket = args.next().context("missing MCP socket")?;
            mcp::relay(Path::new(&socket))?;
            return Ok(ExitCode::SUCCESS);
        }
        let config = if first == "--mcp-config" {
            let file = args.next().context("missing MCP configuration")?;
            first = args.next().context("missing guest command")?;
            Some(PathBuf::from(file))
        } else {
            None
        };
        let socket = if first == OMP {
            None
        } else {
            ensure!(
                args.next().as_deref() == Some(OMP.as_ref()),
                "missing guest OMP command"
            );
            Some(PathBuf::from(first))
        };
        guest::run(socket, config, args).await?
    } else {
        let cli = match Cli::try_parse() {
            Ok(cli) => cli,
            Err(err) if err.use_stderr() => {
                log::error(err.to_string().trim_end())?;
                return Ok(ExitCode::from(2));
            }
            Err(help) => {
                help.print()?;
                return Ok(ExitCode::SUCCESS);
            }
        };
        if cli.list_mcp {
            list_mcp()?;
            return Ok(ExitCode::SUCCESS);
        }
        launch(cli).await?
    };
    Ok(ExitCode::from(
        status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or_default()) as u8,
    ))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run().await {
        Ok(code) => code,
        Err(err) => {
            let _ = log::error(format!("{err:#}"));
            ExitCode::FAILURE
        }
    }
}
