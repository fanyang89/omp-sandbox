# omp-sandbox

Run the entire [Oh My Pi](https://github.com/can1357/oh-my-pi) process in a
rootless Podman container with a dedicated Git worktree and YOLO approvals.
The host launcher never falls back to running OMP on the host.

## Requirements

- Linux, Git, rootless Podman and a standalone Linux `omp` binary.
- [agent-sandbox v0.2.0](https://github.com/kubermatic-labs/agent-sandbox/tree/v0.2.0)
  on `PATH`. Build with `make build` and put `dist/agent-sandbox` on `PATH`.

## Installation

Build with stable Rust and Cargo. For `--gateway`, the same executable runs
on the host and inside the container. Use a static musl build to avoid
depending on the container's glibc version:

```sh
target="$(uname -m)-unknown-linux-musl"
rustup target add "$target"
cargo install --locked --path . --target "$target"
```

Put Cargo's bin directory (normally `~/.cargo/bin`) on `PATH`. No Python
runtime or companion files are needed. Stop existing gateway containers
with the old launcher before upgrading so the backend recreates their mounts.

## Usage

From a primary Git checkout with at least one commit:

```sh
omp-sandbox -- --version         # smoke test with an auto-generated name
omp-sandbox -n parser            # create or reopen the parser worktree
omp-sandbox --list
omp-sandbox --stop parser        # ends active sessions; keeps the worktree
```

New worktrees start at HEAD on `asb/<name>`. Local edits are not copied.
Review uncommitted edits at the path printed by `--list`. Reopening a name
reuses the workspace, not necessarily the conversation. There is no automatic
merge or deletion. Pass OMP arguments after `--`.

## Optional model access

```sh
omp-sandbox --gateway -n review -- models bridge
omp-sandbox --gateway -n review
omp-sandbox --gateway -n review -- --model bridge/flash
```

Use the same flag each time you reopen a workspace. Stop the container
before changing this option, since the mount list changes. The guest uses a
temporary OMP agent directory. Its session history and settings are discarded
on normal exit; edited files stay in the worktree.

`--gateway` lets **any process in this sandbox spend host model quota** during
the launch. It enables two aliases: `bridge/astra` (default, medium effort)
and `bridge/flash` (task, scout and sonic). The container relay listens on
container loopback. A read-only mount exposes a Unix socket to the launcher,
which accepts text chat completions with function tools and runs host
`omp auth-gateway stdio --no-extensions` from `/` per request. No host TCP
listener or host credentials are mounted. Requests can contain project data.
There is no spending cap. Up to six requests run concurrently per launcher,
with an 8 MiB request limit and a 300 second upstream timeout. The stdio
gateway buffers the entire answer, including stream events.

## Trust boundary and limitations

- The launcher mounts the OMP executable read-only and uses the backend's
  network allowlist (including its built-in endpoints). It overrides the
  default Fedora recipe with `docker.io/library/golang:1` for Git and glibc.
  The tag is mutable. Project `.agent-sandbox` overrides are refused.
- The gateway is off by default. Do not copy your host credentials into
  the container.
- The backend shares a writable Home volume across containers of one project,
  including any credentials stored there. Git objects and `asb/*` refs are
  partially writable. Use only for cooperating workers on trusted projects.
  Avoid mixing this wrapper with other agent-sandbox configurations in the
  same project. Treat generated code as untrusted before running it on the host.
- OMP subprocesses and internal fan-out stay in the same container. Separate
  named launches create separate containers. This does not change host approvals.

## Verification

Run `cargo test --locked` as an unprivileged user. The offline tests exercise
the launcher, Unix socket gateway, stdio protocol and guest relay without
using Podman or model quota. For a container smoke test, run
`omp-sandbox -- --version` and `omp-sandbox --gateway -- models bridge`.
