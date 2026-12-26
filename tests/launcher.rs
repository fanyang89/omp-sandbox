use std::{
    env, fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::Command,
};

fn project() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for args in [
        vec!["init", "-q"],
        vec![
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.org",
            "commit",
            "-qm",
            "initial",
            "--allow-empty",
            "--no-gpg-sign",
        ],
    ] {
        assert!(
            Command::new("git")
                .env("HOME", root)
                .current_dir(root)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    let backend = root.join("agent-sandbox");
    fs::write(
        &backend,
        r#"#!/bin/sh
set -eu
[ "$PWD" = "$HOME" ]
[ "$AGENT_SANDBOX_DATA_DIR" = "$HOME/.local/share/omp-sandbox/data" ]
d=$AGENT_SANDBOX_CONFIG_DIR
[ "$(cat "$d/base/fedora/Containerfile")" = 'FROM docker.io/library/golang:1' ]
grep -Fxq 'network = "allowlist"' "$d/config.toml"
grep -Fq 'dst="/usr/local/bin/omp", ro=true' "$d/config.toml"
if [ "${7-}" = /opt/omp-relay ]; then
    grep -Fq 'dst="/opt/omp-relay", ro=true' "$d/config.toml"
    model=${8-}
    if [ "$model" = --mcp-config ]; then
        grep -Fq 'dst="/opt/omp-mcp", ro=true' "$d/config.toml"
        for f in "$HOME"/.local/share/omp-sandbox/mcp/*/"${9#/opt/omp-mcp/}"; do
            grep -Fq 'default_github' "$f"
            grep -Fq -- '--mcp-relay' "$f"
            ! grep -Eq 'private-value|host-only-command|anyssh|example.invalid' "$f" || exit 1
            test -S "${f%/*}/0"
        done
        model=${10}
    else
        ! grep -q '/opt/omp-mcp' "$d/config.toml" || exit 1
    fi
    if [ "$model" != /usr/local/bin/omp ]; then
        grep -Fq 'dst="/opt/omp-bridge", ro=true' "$d/config.toml"
        for socket in "$HOME"/.local/share/omp-sandbox/bridges/*/"${model##*/}"; do
            test -S "$socket"
            echo "$socket" > socket
        done
    else
        ! grep -q '/opt/omp-bridge' "$d/config.toml" || exit 1
    fi
else
    ! grep -Eq '/opt/omp-(relay|bridge|mcp)' "$d/config.toml" || exit 1
fi
if [ -f "$HOME/worktree-list" ] && [ "$1" = worktree ]; then
    case "$2" in
        list) cat "$HOME/worktree-list"; exit 0 ;;
        rm) test "$#" = 3; exec git worktree remove -- "$HOME/work trees/$3" ;;
    esac
fi
echo "$d" > config
printf '%s\n' "$@"
exit 17
"#,
    )
    .unwrap();
    fs::set_permissions(backend, fs::Permissions::from_mode(0o700)).unwrap();
    symlink("/bin/false", root.join("omp")).unwrap();
    temp
}

fn command(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_omp-sandbox"));
    cmd.current_dir(root).env("HOME", root).env(
        "PATH",
        env::join_paths([root, Path::new("/usr/bin"), Path::new("/bin")]).unwrap(),
    );
    cmd
}

fn launch(root: &Path, args: &[&str]) -> String {
    let output = command(root).args(args).output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(17),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let config = fs::read_to_string(root.join("config")).unwrap();
    assert!(!Path::new(config.trim()).exists());
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn launch_and_manage() {
    let temp = project();
    let root = temp.path();
    assert_eq!(
        launch(root, &["--no-gateway", "demo", "--", "-p", "two words"]),
        "-n\ndemo\n--git\nworktree\n--profile=\n--\n/usr/local/bin/omp\n--approval-mode\nyolo\n-p\ntwo words\n"
    );
    assert!(!root.join(".local/share/omp-sandbox/bridges").exists());
    let auto = launch(root, &[]);
    assert!(auto.contains("\n/opt/omp-relay\n"));
    let token = auto.lines().nth(1).unwrap().strip_prefix("omp-").unwrap();
    assert_eq!(token.len(), 10);
    assert!(
        token
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    let named = launch(root, &["dev"]);
    assert!(named.starts_with("-n\ndev\n--git\nworktree\n"));
    let unnamed = launch(root, &["--", "models", "bridge"]);
    assert!(unnamed.starts_with("-n\nomp-"));
    assert!(unnamed.ends_with("\nyolo\nmodels\nbridge\n"));
    assert_eq!(launch(root, &["--list"]), "worktree\nlist\n");
    assert_eq!(launch(root, &["--stop", "demo"]), "stop\n-n\ndemo\n");
}

#[test]
fn cleanup_only_removes_a_stopped_merged_clean_worktree() {
    let temp = project();
    let root = temp.path();
    let wt = root.join("work trees/dev");
    let git = |dir: &Path, args: &[&str]| {
        assert!(
            Command::new("git")
                .current_dir(dir)
                .env("HOME", root)
                .args(["-c", "user.name=test", "-c", "user.email=test@example.org"])
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    };
    git(
        root,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "asb/dev",
            wt.to_str().unwrap(),
        ],
    );
    let list = |path: &Path, running: &str| {
        fs::write(
            root.join("worktree-list"),
            format!("dev  asb/dev  0  no  {running}  {}\n", path.display()),
        )
        .unwrap();
    };
    let clean = || command(root).args(["--clean", "dev"]).output().unwrap();
    let refuse = || {
        assert!(!clean().status.success());
        assert!(wt.join(".git").is_file());
    };
    list(root, "no");
    refuse();
    list(&wt, "yes");
    refuse();
    list(&wt, "no");
    git(root, &["worktree", "lock", wt.to_str().unwrap()]);
    refuse();
    git(root, &["worktree", "unlock", wt.to_str().unwrap()]);
    fs::write(wt.join(".gitignore"), "local.txt\n").unwrap();
    refuse();
    git(&wt, &["add", ".gitignore"]);
    refuse();
    git(&wt, &["commit", "-qm", "local commit", "--no-gpg-sign"]);
    refuse();
    git(root, &["merge", "-q", "--ff-only", "asb/dev"]);
    fs::write(wt.join("local.txt"), "keep me").unwrap();
    refuse();
    assert_eq!(fs::read_to_string(wt.join("local.txt")).unwrap(), "keep me");
    fs::remove_file(wt.join("local.txt")).unwrap();
    let output = clean();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!wt.exists());
    git(
        root,
        &["show-ref", "--verify", "--quiet", "refs/heads/asb/dev"],
    );
    assert!(!clean().status.success());
}

#[test]
fn gateway_lifetime() {
    let temp = project();
    let root = temp.path();
    let args = launch(root, &["demo", "--", "models", "bridge"]);
    let socket = fs::read_to_string(root.join("socket")).unwrap();
    let socket = Path::new(socket.trim());
    assert!(!socket.exists());
    assert!(args.ends_with(&format!("--\n/opt/omp-relay\n/opt/omp-bridge/{}\n/usr/local/bin/omp\n--approval-mode\nyolo\nmodels\nbridge\n", socket.file_name().unwrap().to_str().unwrap())));
}

#[test]
fn reject_invalid_options_and_project_overrides() {
    let temp = project();
    let root = temp.path();
    for args in [
        &["--list", "--no-gateway"][..],
        &["--clean", "dev", "--list"],
        &["--clean", "dev", "--stop", "dev"],
        &["--clean", "dev", "--no-mcp"],
        &["--clean", "dev", "--", "-p"],
        &["--clean", "../dev"],
        &["--list-mcp", "dev"],
        &["--list-mcp", "--list"],
        &["--mcp", "github", "--no-mcp"],
        &["--stop", "demo", "--mcp", "cq"],
        &["--stop", "demo", "--no-gateway"],
        &["--stop", "demo", "--", "-p"],
        &["--list", "dev"],
        &["dev", "--stop", "demo"],
        &["dev", "extra"],
        &["Bad"],
        &["012345678901234567890123456789012"],
    ] {
        assert_eq!(
            command(root).args(args).output().unwrap().status.code(),
            Some(2)
        );
    }
    symlink("missing", root.join(".agent-sandbox")).unwrap();
    let output = command(root).output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains(".agent-sandbox overrides"));
    assert!(!root.join("config").exists());
}

#[test]
fn discovers_only_host_servers_and_cleans_up_relay_files() {
    let temp = project();
    let root = temp.path();
    let profile = root.join("profile");
    fs::create_dir(&profile).unwrap();
    fs::write(profile.join("mcp.json"), r#"{"mcpServers":{
        "default_github":{"url":"https://example.invalid","headers":{"Authorization":"private-value"}},
        "jira-smartx":{"command":"host-only-command"},"anyssh":{"command":"never"}
    }}"#).unwrap();
    fs::write(
        root.join(".mcp.json"),
        r#"{"mcpServers":{"cq":{"command":"never"}}}"#,
    )
    .unwrap();
    let omp = root.join("omp");
    fs::remove_file(&omp).unwrap();
    fs::write(
        &omp,
        r#"#!/bin/sh
test "$PWD" = / || exit 1
case "$3" in
    path) echo "$HOME/profile" ;;
    list) echo '{}' ;;
    *) exit 1 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(omp, fs::Permissions::from_mode(0o700)).unwrap();
    let output = command(root).arg("--list-mcp").output().unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("default_github") && text.contains("jira-smartx"));
    assert!(!text.contains("anyssh") && !text.contains("cq") && !text.contains("private-value"));
    assert!(
        !command(root)
            .args(["dev", "--mcp", "anyssh"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!root.join("config").exists());
    assert!(!launch(root, &["dev", "--no-mcp"]).contains("--mcp-config"));
    assert!(launch(root, &["dev", "--mcp", "github,jira"]).contains("--mcp-config"));
    assert!(launch(root, &["dev"]).contains("--mcp-config"));
    assert!(launch(root, &["dev", "--no-gateway", "--mcp", "github"]).contains("--mcp-config"));
    for folder in fs::read_dir(root.join(".local/share/omp-sandbox/mcp")).unwrap() {
        assert_eq!(fs::read_dir(folder.unwrap().path()).unwrap().count(), 0);
    }
}
