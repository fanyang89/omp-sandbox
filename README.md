# omp-sandbox · Cheat sheet

Run [Oh My Pi](https://github.com/can1357/oh-my-pi) in a rootless Podman
container with its own Git worktree. **Tool calls are auto-approved (YOLO)**
inside the container. The launcher never falls back to a host OMP session.

## Start here

Run these commands as a non-root user in the **primary checkout** of the
project you want OMP to work on. It must have at least one commit.
[Install first](#install) if `omp-sandbox` is not on `PATH`.

```sh
omp-sandbox --gateway -n parser -- models bridge  # Check available models
omp-sandbox --gateway -n parser                   # Start interactive OMP
# After leaving OMP:
omp-sandbox --list                               # Find the worktree path
omp-sandbox --stop parser                        # Stop the container, keep edits
```

`--gateway` uses your host OMP account. **Any process in that sandbox can
spend model quota while the launcher is running.** Omit it to run without
host model access.

## Command reference

```text
omp-sandbox [--gateway] [-n NAME] [-- OMP_ARGS...]
omp-sandbox --list
omp-sandbox --stop NAME
```

| Goal | Command |
| --- | --- |
| Check the container without calling a model | `omp-sandbox -n smoke -- --version` |
| Start with an auto-generated name | `omp-sandbox --gateway` |
| Reopen a named workspace | `omp-sandbox --gateway -n parser` |
| Run a second workspace in another terminal | `omp-sandbox --gateway -n tests` |
| Use Flash for the main session | `omp-sandbox --gateway -n parser -- --model bridge/flash` |
| Show launcher help | `omp-sandbox --help` |
| Show OMP help inside the container | `omp-sandbox -n smoke -- --help` |

- **Before `--`**: launcher flags. **After `--`**: arguments passed to OMP.
- **Names**: 1–32 lowercase letters, digits or hyphens; start with a letter or digit. `-n` is short for `--name`.
- **Reopening**: keep the same `--gateway` setting. To switch it, stop the container first so its mounts can change.
- **Stopping**: ends active sessions for that name. It does not merge changes or delete the worktree.

## Run one prompt and exit

```sh
# Read-only prompt: no tools, no session saving, no generated title.
omp-sandbox --gateway -n parser -- --no-tools --no-session --no-title \
  -p 'Explain the difference between a lexer and a parser.'

# Let OMP inspect files and delegate with its default tools.
omp-sandbox --gateway -n parser -- --no-session --no-title --wait-async \
  -p 'Ask a scout to locate the parser entry point and summarize the result.'
```

| Gateway model | Used for |
| --- | --- |
| `bridge/astra` | Main session by default, medium reasoning effort |
| `bridge/flash` | `scout`, `task` and `sonic` subagents by default |

Subagents run in the **same container and worktree** as their parent. Use
separate names for parallel work that needs separate files. Gateway sessions
use a temporary agent directory: files persist, but settings and conversation
history are discarded on normal exit.

## Review changes on the host

New worktrees start at `HEAD` on `asb/<name>`. Uncommitted changes in the
primary checkout are **not copied**. For the `parser` example:

```sh
omp-sandbox --list
# Paste the PATH shown for parser when prompted (Bash).
read -r -p 'Worktree path: ' wt
git -C "$wt" status --short                # Includes untracked files
git -C "$wt" diff                          # Unstaged edits
git -C "$wt" diff --cached                 # Staged edits
git log --oneline HEAD..asb/parser         # Commits not in your current branch
```

Review generated code before running it on the host. Only committed changes
can be merged from `asb/parser`; the launcher never merges automatically.

## Install

Requires Linux, Git, rootless Podman, a standalone Linux `omp` executable,
and [agent-sandbox v0.2.0](https://github.com/kubermatic-labs/agent-sandbox/tree/v0.2.0).
If the backend is missing, build it with Go and Make from a directory
outside your project:

```sh
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"
git clone --depth 1 --branch v0.2.0 https://github.com/kubermatic-labs/agent-sandbox.git
make -C agent-sandbox build
install -Dm755 agent-sandbox/dist/agent-sandbox "$HOME/.local/bin/agent-sandbox"
```

From the **omp-sandbox source directory**, use stable Rust and `rustup`.
The same executable runs on the host and in the guest. A static musl build
avoids container glibc compatibility issues. No Python files are needed.

```sh
target="$(uname -m)-unknown-linux-musl"
rustup target add "$target"
cargo install --locked --path . --target "$target"
command -v omp-sandbox agent-sandbox omp podman
podman info --format '{{.Host.Security.Rootless}}'  # Expect true
```

Keep both bin directories on `PATH` in new shells. When upgrading from the
Python launcher, stop existing gateway containers with the old launcher first.
For offline development checks, run `cargo test --locked` as a non-root user.

## Troubleshooting

| Symptom | What to do |
| --- | --- |
| `start in the primary Git checkout` | Run the launcher from the original clone, not a linked worktree. |
| `project .agent-sandbox overrides are unsupported` | Use a checkout without a project `.agent-sandbox` override, including dangling symlinks. |
| `bridge` models missing | Stop the named container, then reopen with `--gateway` and `-- models bridge`. Listing models checks configuration, not upstream authentication. |
| `task` or `sonic` prints DSML instead of calling `read` | In OMP 19.8.14, `--no-tools --tools=task,wait,read` left these children with no tools. Use default tools for trusted delegation. Removing `--no-tools` expands permissions; it is not an equivalent allowlist. |
| HTTP `413` / `429` / `502` | Reduce the request size / reduce concurrent calls / check host OMP model access and upstream availability. |

## Limits and trust boundary

- **Trusted projects only.** Containers in one project share a writable home volume, including credentials saved there. Git objects and `asb/*` refs are partially writable. Do not mix backend configurations in the same project or copy host credentials into the container.
- **Network and mounts.** The backend network allowlist includes built-in endpoints. OMP is mounted read-only. The base recipe uses the mutable `docker.io/library/golang:1` tag for Git and glibc.
- **Gateway off by default.** Guest loopback forwards text chat completions and function tools over a Unix socket in a read-only mount. The host runs `omp auth-gateway stdio --no-extensions` from `/` per request. No host TCP listener or credential mount is needed. Requests may contain project data.
- **Per launcher:** six simultaneous upstream requests, 8 MiB per request, 300-second upstream timeout, no spending cap. The gateway buffers the full response, including stream events.
