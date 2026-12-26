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
    grep -Fq 'dst="/opt/omp-bridge", ro=true' "$d/config.toml"
    for socket in "$HOME"/.local/share/omp-sandbox/bridges/*/"${8##*/}"; do
        test -S "$socket"
        echo "$socket" > socket
    done
else
    ! grep -q /opt/omp "$d/config.toml" || exit 1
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
        launch(root, &["-n", "demo", "--", "-p", "two words"]),
        "-n\ndemo\n--git\nworktree\n--profile=\n--\n/usr/local/bin/omp\n--approval-mode\nyolo\n-p\ntwo words\n"
    );
    let auto = launch(root, &[]);
    let token = auto.lines().nth(1).unwrap().strip_prefix("omp-").unwrap();
    assert_eq!(token.len(), 10);
    assert!(
        token
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    );
    assert_eq!(launch(root, &["--list"]), "worktree\nlist\n");
    assert_eq!(launch(root, &["--stop", "demo"]), "stop\n-n\ndemo\n");
}

#[test]
fn gateway_lifetime() {
    let temp = project();
    let root = temp.path();
    let args = launch(root, &["--gateway", "-n", "demo", "--", "models", "bridge"]);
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
        &["--list", "--gateway"][..],
        &["--stop", "demo", "--", "-p"],
        &["-n", "Bad"],
        &["--name=-foo"],
        &["-n", "012345678901234567890123456789012"],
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
