# omp-sandbox · Cheat sheet

Run [Oh My Pi](https://github.com/can1357/oh-my-pi) in a rootless Podman
container with its own Git worktree. **Tool calls are auto-approved (YOLO)**
inside the container. The launcher never falls back to a host OMP session.

## Start here

Run these commands as a non-root user in the **primary checkout** of the
project you want OMP to work on. It must have at least one commit.
[Install first](#install) if `omp-sandbox` is not on `PATH`.

```sh
omp-sandbox dev                         # Create or reopen dev with Astra
# After leaving OMP:
omp-sandbox --list                      # Find the worktree path
omp-sandbox --stop dev                  # Stop the container, keep edits
```

Gateway sessions open directly in the OMP editor with Astra selected.
To start with Flash instead, run `omp-sandbox dev -- --model bridge/flash`.

Each launch reads your global OMP appearance settings, including light and
dark theme names, status line style, tool activity, Markdown colors and
motion. Changes apply the next time you open the workspace, including with
`--no-gateway`. Only selected display values are shared through a temporary
read-only overlay. Custom theme files, host credentials, model routes and
tool permissions are not copied. Use a theme bundled with OMP.

**The gateway is on by default.** Any process in the sandbox can spend
host model quota while the launcher is running. Use `--no-gateway` to
disable it.

## Command reference

```text
omp-sandbox [--no-gateway] [--mcp SERVERS | --no-mcp] [NAME] [-- OMP_ARGS...]
omp-sandbox --list-mcp
omp-sandbox --list
omp-sandbox --stop NAME
omp-sandbox --clean NAME
```

| Goal | Command |
| --- | --- |
| Start with an auto-generated name | `omp-sandbox` |
| Create or reopen a named workspace | `omp-sandbox parser` |
| Check available models | `omp-sandbox parser -- models bridge` |
| Run a second workspace in another terminal | `omp-sandbox tests` |
| Use Flash for the main session | `omp-sandbox parser -- --model bridge/flash` |
| Start without the host gateway | `omp-sandbox --no-gateway smoke` |
| Check the container without host model access | `omp-sandbox --no-gateway smoke -- --version` |
| Show launcher help | `omp-sandbox --help` |
| Show OMP help inside the container | `omp-sandbox --no-gateway smoke -- --help` |

- **Before `--`**: launcher flags and optional workspace name. **After `--`**: arguments passed to OMP, even when the name is omitted (`omp-sandbox -- models bridge`).
- **Names**: 1–32 lowercase letters, digits or hyphens; start with a letter or digit.
- **Reopening**: repeat `--no-gateway` for workspaces without a gateway. Stop the container before changing modes so its mounts can change.
- **Stopping**: ends active sessions for that name. It does not merge changes or delete the worktree.
- **Pipes**: launcher messages go to stderr. Redirecting stdout preserves OMP output and the backend's plain `--list`, `--stop` and `--clean` output.

## Share host MCP tools

```sh
omp-sandbox --list-mcp                 # Eligible names and aliases, not a connectivity test
omp-sandbox dev                        # All eligible read-only tools
omp-sandbox review --mcp github,jira   # Only these two servers
omp-sandbox offline --no-mcp           # No host MCP access
omp-sandbox bare --no-mcp --no-gateway # Neither host bridge
```

The launcher reads `mcp.json` and `.mcp.json` in the active host OMP agent
directory (`omp config path`). Only enabled servers with a built-in read
policy qualify: GitHub, Jira, Gerrit, Outline, DeepWiki, grep.app and CQ.
The host's `mcp.allowedServers` restriction still applies. An unknown,
disabled or unsupported name in `--mcp` stops the launch. Use the exact
configured name if an alias is ambiguous.

**Every process in the sandbox can use these reads as you.** Results can
include private project data. Use `--no-mcp` for work that doesn't need
them. `--no-gateway` only disables model access. Stop a running workspace
before changing its server selection, then reopen with the desired flags.

The first tool discovery starts a private host OMP session using the
embedded MCP extension (tested with OMP 19.8.14). Host OMP handles
stdio, HTTP and authentication. The sandbox receives
only server names and per-launch Unix socket paths, never the host's MCP
configuration. The host checks exact tool names both when listing and when
calling. Write operations, resources, prompts, SSH and memory servers are
not shared. The switches control the host bridge, not tools installed
independently inside the container. OMP's `--no-tools` disables MCP clients.

Sharing MCP also uses a temporary guest agent directory. With
`--no-gateway`, OMP needs a separately configured model for inference.
Use `--no-mcp --no-gateway` for the container's own persistent OMP setup.

## Run one prompt and exit

```sh
# Read-only prompt: no tools, no session saving, no generated title.
omp-sandbox parser -- --no-tools --no-session --no-title \
  -p 'Explain the difference between a lexer and a parser.'

# Let OMP inspect files and delegate with its default tools.
omp-sandbox parser -- --no-session --no-title --wait-async \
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

## Clean up a worktree

```sh
omp-sandbox --list
omp-sandbox --stop dev       # Ends active sessions; keeps files
omp-sandbox --clean dev      # Removes only the dev worktree; keeps asb/dev
```

Run from the primary checkout after merging `asb/dev` into its current
`HEAD`. Cleanup refuses running, locked, detached or dirty worktrees,
including untracked and ignored files. Inspect `git status --ignored`
in the worktree before deciding what to keep. A squash merge does not
make the original commits ancestors of `HEAD`.

`omp-sandbox dev` recreates the worktree from the retained branch.
Cleanup does not delete branches, shared volumes or other worktrees.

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
| `bridge` models missing | Stop the named container, then run `omp-sandbox parser -- models bridge` with your workspace name. Listing models checks configuration, not upstream authentication. |
| `task` or `sonic` prints DSML instead of calling `read` | In OMP 19.8.14, `--no-tools --tools=task,wait,read` left these children with no tools. Use default tools for trusted delegation. Removing `--no-tools` expands permissions; it is not an equivalent allowlist. |
| HTTP `413` / `429` / `502` | Reduce the request size / reduce concurrent calls / check host OMP model access and upstream availability. |

## Limits and trust boundary

- **Trusted projects only.** Containers in one project share a writable home volume, including credentials saved there. Git objects and `asb/*` refs are partially writable. Do not mix backend configurations in the same project or copy host credentials into the container.
- **Network and mounts.** The backend network allowlist includes built-in endpoints. OMP is mounted read-only. The base recipe uses the mutable `docker.io/library/golang:1` tag for Git and glibc.
- **Gateway.** Guest loopback forwards text chat completions and function tools over a Unix socket in a read-only mount. The host runs `omp auth-gateway stdio --no-extensions` from `/` per request. No host TCP listener or credential mount is needed. Requests may contain project data. `--list` and `--stop` never start a gateway.
- **Per launcher:** six simultaneous upstream requests, 8 MiB per request, 300-second upstream timeout, no spending cap. The gateway buffers the full response, including stream events.
