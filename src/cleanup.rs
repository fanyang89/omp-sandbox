use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};

fn git(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    for (key, _) in env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_") {
            cmd.env_remove(key);
        }
    }
    cmd.current_dir(dir).args([
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.fsmonitor=false",
    ]);
    cmd
}

// agent-sandbox v0.2.0 has no machine-readable list. Match the complete
// registered path rather than splitting it on whitespace or guessing its ID.
fn registered(root: &Path, name: &str) -> Result<PathBuf> {
    let output = git(root)
        .args(["worktree", "list", "--porcelain", "-z"])
        .output()?;
    ensure!(output.status.success(), "cannot inspect Git worktrees");
    let branch = format!("branch refs/heads/asb/{name}");
    let records = std::str::from_utf8(&output.stdout)?;
    let mut matching = records
        .split("\0\0")
        .skip(1)
        .filter(|r| r.split('\0').any(|line| line == branch));
    let record = matching
        .next()
        .with_context(|| format!("no linked worktree on asb/{name}; check omp-sandbox --list"))?;
    ensure!(
        matching.next().is_none(),
        "multiple worktrees on asb/{name}"
    );
    let mut fields = record.split('\0');
    let path = PathBuf::from(
        fields
            .next()
            .and_then(|f| f.strip_prefix("worktree "))
            .context("missing worktree path")?,
    );
    ensure!(
        !fields.any(|f| f.starts_with("locked") || f.starts_with("prunable")),
        "worktree {name} is locked or stale"
    );
    ensure!(
        path.file_name().is_some_and(|s| s == name)
            && path.is_dir()
            && path.canonicalize()? == path
            && path != root,
        "unexpected worktree path for {name}"
    );
    Ok(path)
}

pub(super) fn check(root: &Path, name: &str, table: &str) -> Result<()> {
    // Never send a missing name to `worktree rm`: the backend would prune
    // unrelated stale registrations. Its rm command rechecks running and dirty.
    let path = registered(root, name)?;
    let mut matches = table
        .lines()
        .filter(|line| line.split_whitespace().next() == Some(name));
    let row = matches
        .next()
        .with_context(|| format!("{name} is not a sandbox worktree"))?;
    let fields = row
        .strip_suffix(path.to_str().context("invalid worktree path")?)
        .context("sandbox and Git worktree paths disagree")?
        .split_whitespace()
        .collect::<Vec<_>>();
    ensure!(
        matches.next().is_none() && fields.len() == 5 && fields[1] == format!("asb/{name}"),
        "ambiguous sandbox worktree: {name}"
    );
    ensure!(
        fields[4] == "no",
        "sandbox {name} is running; run omp-sandbox --stop {name} first"
    );
    let merged = git(root)
        .args([
            "merge-base",
            "--is-ancestor",
            &format!("refs/heads/asb/{name}"),
            "HEAD",
        ])
        .status()?;
    ensure!(
        merged.success(),
        "cannot confirm asb/{name} is merged; review git log HEAD..asb/{name}"
    );
    let admin = git(&path)
        .args(["rev-parse", "--absolute-git-dir"])
        .output()?;
    ensure!(admin.status.success(), "cannot inspect worktree {name}");
    let admin = PathBuf::from(std::str::from_utf8(&admin.stdout)?.trim_end());
    ensure!(
        admin.parent() == Some(root.join(".git/worktrees").as_path()),
        "worktree does not belong to this checkout"
    );
    for marker in [
        "MERGE_HEAD",
        "REBASE_HEAD",
        "rebase-merge",
        "rebase-apply",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "sequencer",
        "BISECT_START",
    ] {
        ensure!(
            !admin.join(marker).try_exists()?,
            "Git operation in progress in {name}: {marker}"
        );
    }
    let status = git(&path)
        .args([
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignored",
            "--ignore-submodules=none",
        ])
        .output()?;
    ensure!(
        status.status.success() && status.stderr.is_empty(),
        "cannot verify worktree status: {name}"
    );
    ensure!(
        status.stdout.is_empty(),
        "worktree {name} has local changes or ignored files; inspect git -C '{}' status --ignored",
        path.display()
    );
    Ok(())
}
