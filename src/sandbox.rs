use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};

use anyhow::{Context, Result};
use nix::unistd::{Group, User, getgid, getuid};

use crate::bwrap;
use crate::etc;
use crate::mounts::{self, ExtraMount, MountType};
use crate::uid;

fn parse_required_env_path(name: &str, value: Option<OsString>) -> Result<PathBuf> {
    let val = value.ok_or_else(|| anyhow::anyhow!("{name} env var is not set"))?;
    if val.is_empty() {
        anyhow::bail!("{name} env var is empty");
    }
    Ok(PathBuf::from(val))
}

fn sandbox_env_path(name: &str) -> Result<PathBuf> {
    parse_required_env_path(name, env::var_os(name))
}

fn parse_optional_env_path(value: Option<OsString>) -> Option<PathBuf> {
    value.filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn sandbox_env_path_optional(name: &str) -> Option<PathBuf> {
    parse_optional_env_path(env::var_os(name))
}

/// Holds the sandbox's /etc and home. Processes in the sandbox can leave
/// directories without owner write permission, which `remove_dir_all`
/// cannot empty, so drop restores owner permissions first.
struct SandboxTempDir {
    path: PathBuf,
}

impl SandboxTempDir {
    fn new() -> Result<Self> {
        let path = tempfile::tempdir()
            .context("failed to create temp directory")?
            .keep();
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

fn chmod_recursive_writable(path: &Path) {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return;
    };
    if metadata.is_symlink() {
        return;
    }
    let _ = fs::set_permissions(
        path,
        fs::Permissions::from_mode(metadata.permissions().mode() | 0o700),
    );
    if !metadata.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        chmod_recursive_writable(&entry.path());
    }
}

impl Drop for SandboxTempDir {
    fn drop(&mut self) {
        chmod_recursive_writable(&self.path);
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Generate the sandbox's /etc/subuid or /etc/subgid: every ID that
/// `bwrap::id_map_args` maps into the sandbox except 0 and `id` itself.
/// A nested `uid_map` that maps parent-namespace UID 0 requires
/// `CAP_SETFCAP`, which the sandbox does not grant.
/// Requires id >= 2 and count > id (enforced by `is_valid_wide_uid`).
fn gen_subid_content(user: &str, id: u32, count: u32) -> String {
    debug_assert!(id >= 2, "gen_subid_content requires id >= 2, got {id}");
    debug_assert!(
        count > id,
        "gen_subid_content requires count > id, got count={count}, id={id}"
    );
    format!("{user}:1:{}\n{user}:{}:{}\n", id - 1, id + 1, count - id)
}

fn detect_direnv(pwd: &Path) -> bool {
    direnv_loaded_for(pwd, env::var_os("DIRENV_DIR").as_deref()) && envrc_allowed()
}

/// Whether direnv in the calling shell has loaded `pwd`'s own .envrc.
fn direnv_loaded_for(pwd: &Path, direnv_dir: Option<&OsStr>) -> bool {
    direnv_dir.and_then(|dir| dir.as_bytes().strip_prefix(b"-")) == Some(pwd.as_os_str().as_bytes())
        && pwd.join(".envrc").is_file()
}

fn envrc_allowed() -> bool {
    let Ok(output) = std::process::Command::new("direnv")
        .args(["status", "--json"])
        .stderr(Stdio::null())
        .output()
    else {
        return false;
    };

    if !output.status.success() {
        return false;
    }

    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&output.stdout) else {
        return false;
    };

    // direnv's AllowStatus: 0 allowed, 1 not allowed, 2 denied.
    json.pointer("/state/foundRC/allowed")
        .and_then(serde_json::Value::as_i64)
        .is_some_and(|v| v == 0)
}

fn detect_optional_mounts() -> Vec<(MountType, &'static str)> {
    let mut mounts = Vec::new();
    if Path::new("/sys/fs/cgroup").is_dir() {
        mounts.push((MountType::RoBind, "/sys/fs/cgroup"));
    }
    if Path::new("/dev/net/tun").exists() {
        mounts.push((MountType::DevBind, "/dev/net/tun"));
    }
    // Kernel binfmt handlers still apply inside the sandbox, but their
    // registered interpreters live under /run/binfmt, which is otherwise absent.
    if Path::new("/run/binfmt").is_dir() {
        mounts.push((MountType::RoBind, "/run/binfmt"));
    }
    if Path::new("/proc/sys/fs/binfmt_misc/status").exists() {
        mounts.push((MountType::RoBind, "/proc/sys/fs/binfmt_misc"));
    }
    mounts
}

fn collect_terminal_vars() -> Vec<(String, OsString)> {
    let mut vars = Vec::new();
    for key in ["TERM", "COLORTERM", "TERM_PROGRAM", "TERM_PROGRAM_VERSION"] {
        if let Some(val) = env::var(key).ok().filter(|v| !v.is_empty()) {
            vars.push((key.into(), val.into()));
        }
    }
    let host_terminfo_dirs =
        env::var_os("TERMINFO_DIRS").and_then(|raw| resolve_host_terminfo_dirs(&raw));
    if let Some(dirs) = host_terminfo_dirs {
        vars.push(("YOLO_HOST_TERMINFO_DIRS".into(), dirs));
    }
    vars
}

/// Host entries are usually profile symlinks that resolve differently or not
/// at all inside the sandbox; their canonical targets in /nix/store are
/// visible there. Returns `None` if no entry resolves.
///
/// The result is intended to be passed into the sandbox under
/// `YOLO_HOST_TERMINFO_DIRS` and merged back into `TERMINFO_DIRS` from
/// `environment.extraInit` (a raw `TERMINFO_DIRS` setenv would be clobbered
/// by `/etc/set-environment`).
fn resolve_host_terminfo_dirs(raw: &OsStr) -> Option<OsString> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for entry in env::split_paths(raw).filter(|p| !p.as_os_str().is_empty()) {
        if let Ok(canonical) = fs::canonicalize(entry)
            && seen.insert(canonical.clone())
        {
            out.push(canonical);
        }
    }
    if out.is_empty() {
        None
    } else {
        env::join_paths(out).ok()
    }
}

struct SandboxContext {
    user: String,
    uid: u32,
    home: PathBuf,
    pwd: PathBuf,
    etc_dir: PathBuf,
    home_dir: PathBuf,
    data_dir: PathBuf,
    profile: PathBuf,
    entrypoint: PathBuf,
    usrbinenv: Option<PathBuf>,
    binsh: Option<PathBuf>,
}

/// Data dir subdirectories bound read-write at these paths under the sandbox home.
const WRITABLE_STATE_DIRS: [(&str, &str); 9] = [
    ("claude", ".claude"),
    ("codex", ".codex"),
    ("pi", ".pi"),
    ("ralphex", ".config/ralphex"),
    ("gh", ".config/gh"),
    ("revdiff", ".config/revdiff"),
    ("revmux", ".config/revmux"),
    ("sops-age", ".config/sops/age"),
    ("containers", ".local/share/containers"),
];

/// Creates the persistent state that `persistent_state_mounts` binds from,
/// keeping whatever already exists.
fn prepare_data_dir(data_dir: &Path) -> Result<()> {
    let subdirs = WRITABLE_STATE_DIRS
        .iter()
        .map(|(subdir, _)| *subdir)
        .chain(["git", "ssh"]);
    for subdir in subdirs {
        fs::create_dir_all(data_dir.join(subdir))
            .with_context(|| format!("failed to create data dir: {subdir}"))?;
    }

    for file in [
        "ssh/known_hosts",
        "ssh/allowed_signers",
        "claude/.claude.json",
    ] {
        let path = data_dir.join(file);
        if !path.exists() {
            fs::write(&path, "").with_context(|| format!("failed to touch {file}"))?;
        }
    }

    Ok(())
}

fn persistent_state_mounts(home: &Path, data_dir: &Path) -> Vec<OsString> {
    let ssh = data_dir.join("ssh");
    let mut args: Vec<OsString> = Vec::new();

    for (subdir, target) in WRITABLE_STATE_DIRS {
        args.extend([
            "--bind".into(),
            data_dir.join(subdir).into(),
            home.join(target).into(),
        ]);
    }

    args.extend([
        "--ro-bind".into(),
        data_dir.join("git").into(),
        home.join(".config/git").into(),
        "--ro-bind".into(),
        ssh.clone().into(),
        home.join(".ssh").into(),
    ]);

    args.extend([
        "--bind".into(),
        ssh.join("known_hosts").into(),
        home.join(".ssh/known_hosts").into(),
        "--bind".into(),
        ssh.join("allowed_signers").into(),
        home.join(".ssh/allowed_signers").into(),
    ]);

    args
}

fn bind_in_place(kind: MountType, path: impl AsRef<OsStr>) -> [OsString; 3] {
    let path = path.as_ref();
    [kind.bwrap_flag().into(), path.into(), path.into()]
}

fn build_bwrap_args(
    ctx: &SandboxContext,
    optional_mounts: &[(MountType, &str)],
    extra_mounts: &[ExtraMount],
    terminal_vars: &[(String, OsString)],
    wide_uid: bool,
    use_direnv: bool,
    command: &[OsString],
) -> Vec<OsString> {
    let home = &ctx.home;
    let pwd = &ctx.pwd;
    let xdg_runtime_dir = format!("/run/user/{}", ctx.uid);

    let mut args: Vec<OsString> = Vec::new();

    args.extend([
        "--ro-bind".into(),
        "/nix/store".into(),
        "/nix/store".into(),
        "--ro-bind".into(),
        "/nix/var/nix/db".into(),
        "/nix/var/nix/db".into(),
        "--bind".into(),
        "/nix/var/nix/daemon-socket".into(),
        "/nix/var/nix/daemon-socket".into(),
        "--ro-bind".into(),
        ctx.profile.clone().into(),
        "/run/current-system/sw".into(),
        "--bind".into(),
        ctx.etc_dir.clone().into(),
        "/etc".into(),
        "--bind".into(),
        ctx.home_dir.clone().into(),
        home.into(),
        "--proc".into(),
        "/proc".into(),
        "--dev".into(),
        "/dev".into(),
    ]);

    for (mount_type, path) in optional_mounts {
        args.extend(bind_in_place(*mount_type, path));
    }

    args.extend([
        "--tmpfs".into(),
        "/tmp".into(),
        "--tmpfs".into(),
        "/var/tmp".into(),
    ]);

    for mount in extra_mounts {
        args.extend(bind_in_place(mount.kind, &mount.path));
    }

    args.extend(["--bind".into(), pwd.into(), pwd.into()]);

    args.extend(persistent_state_mounts(home, &ctx.data_dir));

    args.extend(["--dir".into(), xdg_runtime_dir.clone().into()]);

    args.extend([
        "--clearenv".into(),
        "--setenv".into(),
        "HOME".into(),
        home.into(),
        "--setenv".into(),
        "USER".into(),
        ctx.user.clone().into(),
        "--setenv".into(),
        "XDG_RUNTIME_DIR".into(),
        xdg_runtime_dir.into(),
    ]);

    for (key, val) in terminal_vars {
        args.extend(["--setenv".into(), key.into(), val.clone()]);
    }

    args.extend([
        "--unshare-ipc".into(),
        "--unshare-pid".into(),
        "--unshare-uts".into(),
        "--chdir".into(),
        pwd.into(),
        "--die-with-parent".into(),
    ]);

    if wide_uid {
        args.extend([
            "--unshare-user".into(),
            "--cap-add".into(),
            "CAP_SETUID".into(),
            "--cap-add".into(),
            "CAP_SETGID".into(),
        ]);
    }

    if let Some(path) = &ctx.usrbinenv {
        args.extend(["--symlink".into(), path.into(), "/usr/bin/env".into()]);
    }

    if let Some(path) = &ctx.binsh {
        args.extend(["--symlink".into(), path.into(), "/bin/sh".into()]);
    }

    args.push("--".into());
    args.push(ctx.entrypoint.clone().into());
    if use_direnv {
        args.push("--direnv".into());
    }
    args.extend(command.iter().cloned());

    args
}

fn current_account() -> Result<etc::Account> {
    let uid = getuid();
    let gid = getgid();
    let user = User::from_uid(uid)
        .context("failed to look up current user")?
        .context("current user not found")?;
    let group = Group::from_gid(gid)
        .context("failed to look up current group")?
        .context("current group not found")?;
    Ok(etc::Account {
        user: user.name,
        uid: uid.as_raw(),
        group: group.name,
        gid: gid.as_raw(),
        home: env::var_os("HOME").context("HOME not set")?.into(),
    })
}

pub fn run(requested_mounts: &[(MountType, PathBuf)], command: &[OsString]) -> Result<ExitStatus> {
    let profile = sandbox_env_path("SANDBOX_PROFILE")?;
    let etc_source = sandbox_env_path("SANDBOX_ETC")?;
    let entrypoint = sandbox_env_path("SANDBOX_ENTRYPOINT")?;

    let account = current_account()?;
    let pwd = env::current_dir().context("failed to get current directory")?;
    let extra_mounts = mounts::resolve(&pwd, requested_mounts)?;

    let tmpdir = SandboxTempDir::new()?;

    let etc_dir = tmpdir.path().join("etc");
    fs::create_dir(&etc_dir).context("failed to create etc dir")?;
    etc::build_etc(
        &etc_dir,
        &etc_source,
        &account,
        Path::new("/etc/resolv.conf"),
    )?;

    let home_dir = tmpdir.path().join("home");
    fs::create_dir(&home_dir).context("failed to create home dir")?;

    let data_home = match env::var_os("XDG_DATA_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => account.home.join(".local/share"),
    };
    let data_dir = data_home.join("yolo");
    prepare_data_dir(&data_dir)?;

    std::os::unix::fs::symlink(".claude/.claude.json", home_dir.join(".claude.json"))
        .context("failed to create .claude.json symlink")?;

    let use_direnv = detect_direnv(&pwd);
    let wide_uid_config = uid::detect_wide_uid_support();

    if let Some(ref config) = wide_uid_config {
        fs::write(
            etc_dir.join("subuid"),
            gen_subid_content(&account.user, account.uid, config.uid_range.count),
        )
        .context("failed to write subuid")?;
        fs::write(
            etc_dir.join("subgid"),
            gen_subid_content(&account.user, account.gid, config.gid_range.count),
        )
        .context("failed to write subgid")?;
    }

    let optional_mounts = detect_optional_mounts();
    let terminal_vars = collect_terminal_vars();
    let usrbinenv = sandbox_env_path_optional("SANDBOX_USRBINENV");
    let binsh = sandbox_env_path_optional("SANDBOX_BINSH");

    let ctx = SandboxContext {
        user: account.user,
        uid: account.uid,
        home: account.home,
        pwd,
        etc_dir,
        home_dir,
        data_dir,
        profile,
        entrypoint,
        usrbinenv,
        binsh,
    };

    let bwrap_args = build_bwrap_args(
        &ctx,
        &optional_mounts,
        &extra_mounts,
        &terminal_vars,
        wide_uid_config.is_some(),
        use_direnv,
        command,
    );

    if let Some(ref config) = wide_uid_config {
        bwrap::run_wide_uid(&bwrap_args, config, tmpdir.path())
    } else {
        bwrap::run_simple(&bwrap_args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_ctx() -> SandboxContext {
        SandboxContext {
            user: "testuser".into(),
            uid: 1000,
            home: "/home/testuser".into(),
            pwd: PathBuf::from("/home/testuser/project"),
            etc_dir: PathBuf::from("/tmp/sandbox/etc"),
            home_dir: PathBuf::from("/tmp/sandbox/home"),
            data_dir: PathBuf::from("/tmp/sandbox/data"),
            profile: PathBuf::from("/nix/store/fake-profile"),
            entrypoint: PathBuf::from("/nix/store/fake-entrypoint/bin/sandbox-entrypoint"),
            usrbinenv: None,
            binsh: None,
        }
    }

    fn default_args(ctx: &SandboxContext) -> Vec<OsString> {
        build_bwrap_args(ctx, &[], &[], &[], false, false, &["bash".into()])
    }

    fn has_triple(
        args: &[OsString],
        a: impl AsRef<OsStr>,
        b: impl AsRef<OsStr>,
        c: impl AsRef<OsStr>,
    ) -> bool {
        args.windows(3)
            .any(|w| w[0] == a.as_ref() && w[1] == b.as_ref() && w[2] == c.as_ref())
    }

    fn has_pair(args: &[OsString], a: impl AsRef<OsStr>, b: impl AsRef<OsStr>) -> bool {
        args.windows(2)
            .any(|w| w[0] == a.as_ref() && w[1] == b.as_ref())
    }

    #[test]
    fn bwrap_args_nix_store_mounts() {
        let ctx = test_ctx();
        let args = default_args(&ctx);
        assert!(has_triple(&args, "--ro-bind", "/nix/store", "/nix/store"));
        assert!(has_triple(
            &args,
            "--ro-bind",
            "/nix/var/nix/db",
            "/nix/var/nix/db"
        ));
        assert!(has_triple(
            &args,
            "--bind",
            "/nix/var/nix/daemon-socket",
            "/nix/var/nix/daemon-socket"
        ));
    }

    #[test]
    fn bwrap_args_profile_mount() {
        let ctx = test_ctx();
        let args = default_args(&ctx);
        assert!(has_triple(
            &args,
            "--ro-bind",
            "/nix/store/fake-profile",
            "/run/current-system/sw"
        ));
    }

    #[test]
    fn bwrap_args_entrypoint_uses_context_path() {
        let ctx = test_ctx();
        let args = default_args(&ctx);
        let sep_pos = args.iter().position(|a| a == "--").unwrap();
        assert_eq!(
            args[sep_pos + 1],
            "/nix/store/fake-entrypoint/bin/sandbox-entrypoint"
        );
    }

    #[test]
    fn bwrap_args_etc_and_home() {
        let ctx = test_ctx();
        let args = default_args(&ctx);
        assert!(has_triple(&args, "--bind", "/tmp/sandbox/etc", "/etc"));
        assert!(has_triple(
            &args,
            "--bind",
            "/tmp/sandbox/home",
            "/home/testuser"
        ));
    }

    #[test]
    fn bwrap_args_proc_dev_tmpfs() {
        let ctx = test_ctx();
        let args = default_args(&ctx);
        assert!(has_pair(&args, "--proc", "/proc"));
        assert!(has_pair(&args, "--dev", "/dev"));
        assert!(has_pair(&args, "--tmpfs", "/tmp"));
        assert!(has_pair(&args, "--tmpfs", "/var/tmp"));
    }

    #[test]
    fn bwrap_args_pwd_bind() {
        let ctx = test_ctx();
        let args = default_args(&ctx);
        assert!(has_triple(
            &args,
            "--bind",
            "/home/testuser/project",
            "/home/testuser/project"
        ));
    }

    #[test]
    fn bwrap_args_keep_non_utf8_paths() {
        let mut ctx = test_ctx();
        ctx.home = PathBuf::from(OsStr::from_bytes(b"/home/caf\xe9"));
        ctx.pwd = PathBuf::from(OsStr::from_bytes(b"/home/caf\xe9/project"));
        let args = default_args(&ctx);
        assert!(has_triple(&args, "--bind", &ctx.pwd, &ctx.pwd));
        assert!(has_pair(&args, "--chdir", &ctx.pwd));
        assert!(has_triple(&args, "--bind", "/tmp/sandbox/home", &ctx.home));
        assert!(has_triple(&args, "--setenv", "HOME", &ctx.home));
        assert!(has_triple(
            &args,
            "--bind",
            "/tmp/sandbox/data/claude",
            ctx.home.join(".claude")
        ));
    }

    #[test]
    fn bwrap_args_data_dir_mounts() {
        let ctx = test_ctx();
        let args = default_args(&ctx);
        assert!(has_triple(
            &args,
            "--bind",
            "/tmp/sandbox/data/claude",
            "/home/testuser/.claude"
        ));
        assert!(has_triple(
            &args,
            "--bind",
            "/tmp/sandbox/data/codex",
            "/home/testuser/.codex"
        ));
        assert!(has_triple(
            &args,
            "--bind",
            "/tmp/sandbox/data/pi",
            "/home/testuser/.pi"
        ));
        assert!(has_triple(
            &args,
            "--bind",
            "/tmp/sandbox/data/ralphex",
            "/home/testuser/.config/ralphex"
        ));
        assert!(has_triple(
            &args,
            "--bind",
            "/tmp/sandbox/data/gh",
            "/home/testuser/.config/gh"
        ));
        assert!(has_triple(
            &args,
            "--bind",
            "/tmp/sandbox/data/revdiff",
            "/home/testuser/.config/revdiff"
        ));
        assert!(has_triple(
            &args,
            "--bind",
            "/tmp/sandbox/data/revmux",
            "/home/testuser/.config/revmux"
        ));
        assert!(has_triple(
            &args,
            "--bind",
            "/tmp/sandbox/data/sops-age",
            "/home/testuser/.config/sops/age"
        ));
        assert!(has_triple(
            &args,
            "--bind",
            "/tmp/sandbox/data/containers",
            "/home/testuser/.local/share/containers"
        ));
    }

    #[test]
    fn prepare_data_dir_creates_every_mount_source() {
        let data_dir = tempfile::tempdir().unwrap();
        prepare_data_dir(data_dir.path()).unwrap();
        let args = persistent_state_mounts(Path::new("/home/testuser"), data_dir.path());
        for mount in args.chunks(3) {
            assert!(mount[0] == "--bind" || mount[0] == "--ro-bind");
            assert!(
                Path::new(&mount[1]).exists(),
                "missing mount source {}",
                mount[1].display()
            );
        }
    }

    #[test]
    fn prepare_data_dir_keeps_existing_state() {
        let data_dir = tempfile::tempdir().unwrap();
        prepare_data_dir(data_dir.path()).unwrap();
        let known_hosts = data_dir.path().join("ssh/known_hosts");
        fs::write(&known_hosts, "host key\n").unwrap();
        prepare_data_dir(data_dir.path()).unwrap();
        assert_eq!(fs::read_to_string(&known_hosts).unwrap(), "host key\n");
    }

    #[test]
    fn bwrap_args_readonly_config_mounts() {
        let ctx = test_ctx();
        let args = default_args(&ctx);
        assert!(has_triple(
            &args,
            "--ro-bind",
            "/tmp/sandbox/data/git",
            "/home/testuser/.config/git"
        ));
        assert!(has_triple(
            &args,
            "--ro-bind",
            "/tmp/sandbox/data/ssh",
            "/home/testuser/.ssh"
        ));
    }

    #[test]
    fn bwrap_args_ssh_writable_overlays() {
        let ctx = test_ctx();
        let args = default_args(&ctx);
        assert!(has_triple(
            &args,
            "--bind",
            "/tmp/sandbox/data/ssh/known_hosts",
            "/home/testuser/.ssh/known_hosts"
        ));
        assert!(has_triple(
            &args,
            "--bind",
            "/tmp/sandbox/data/ssh/allowed_signers",
            "/home/testuser/.ssh/allowed_signers"
        ));
    }

    #[test]
    fn bwrap_args_environment() {
        let ctx = test_ctx();
        let term_vars = vec![
            ("TERM".into(), "xterm-256color".into()),
            (
                "YOLO_HOST_TERMINFO_DIRS".into(),
                "/nix/store/aaa-share-terminfo:/nix/store/bbb-share-terminfo".into(),
            ),
        ];
        let args = build_bwrap_args(&ctx, &[], &[], &term_vars, false, false, &["bash".into()]);
        assert!(args.contains(&"--clearenv".into()));
        assert!(has_triple(&args, "--setenv", "HOME", "/home/testuser"));
        assert!(has_triple(&args, "--setenv", "USER", "testuser"));
        assert!(has_triple(
            &args,
            "--setenv",
            "XDG_RUNTIME_DIR",
            "/run/user/1000"
        ));
        assert!(has_triple(&args, "--setenv", "TERM", "xterm-256color"));
        assert!(has_triple(
            &args,
            "--setenv",
            "YOLO_HOST_TERMINFO_DIRS",
            "/nix/store/aaa-share-terminfo:/nix/store/bbb-share-terminfo"
        ));
    }

    #[test]
    fn bwrap_args_no_terminfo_dirs() {
        let ctx = test_ctx();
        let term_vars = vec![("TERM".into(), "xterm-256color".into())];
        let args = build_bwrap_args(&ctx, &[], &[], &term_vars, false, false, &["bash".into()]);
        assert!(has_triple(&args, "--setenv", "TERM", "xterm-256color"));
        assert!(!args.iter().any(|a| a == "YOLO_HOST_TERMINFO_DIRS"));
    }

    #[test]
    fn bwrap_args_namespace_flags() {
        let ctx = test_ctx();
        let args = default_args(&ctx);
        assert!(args.contains(&"--unshare-ipc".into()));
        assert!(args.contains(&"--unshare-pid".into()));
        assert!(args.contains(&"--unshare-uts".into()));
        assert!(args.contains(&"--die-with-parent".into()));
        assert!(has_pair(&args, "--chdir", "/home/testuser/project"));
    }

    #[test]
    fn bwrap_args_wide_uid_flags() {
        let ctx = test_ctx();
        let args = build_bwrap_args(&ctx, &[], &[], &[], true, false, &["bash".into()]);
        assert!(args.contains(&"--unshare-user".into()));
        assert!(has_pair(&args, "--cap-add", "CAP_SETUID"));
        assert!(has_pair(&args, "--cap-add", "CAP_SETGID"));
    }

    #[test]
    fn bwrap_args_no_wide_uid_no_unshare_user() {
        let ctx = test_ctx();
        let args = default_args(&ctx);
        assert!(!args.contains(&"--unshare-user".into()));
    }

    #[test]
    fn bwrap_args_direnv_flag() {
        let ctx = test_ctx();
        let with = build_bwrap_args(&ctx, &[], &[], &[], false, true, &["bash".into()]);
        let without = default_args(&ctx);
        assert!(with.contains(&"--direnv".into()));
        assert!(!without.contains(&"--direnv".into()));
    }

    #[test]
    fn bwrap_args_command_at_end() {
        let ctx = test_ctx();
        let args = build_bwrap_args(
            &ctx,
            &[],
            &[],
            &[],
            false,
            false,
            &["bash".into(), "-c".into(), "echo hi".into()],
        );
        let len = args.len();
        assert_eq!(args[len - 3], "bash");
        assert_eq!(args[len - 2], "-c");
        assert_eq!(args[len - 1], "echo hi");
    }

    #[test]
    fn bwrap_args_optional_mounts() {
        let ctx = test_ctx();
        let mounts = vec![
            (MountType::RoBind, "/sys/fs/cgroup"),
            (MountType::DevBind, "/dev/net/tun"),
        ];
        let args = build_bwrap_args(&ctx, &mounts, &[], &[], false, false, &["bash".into()]);
        assert!(has_triple(
            &args,
            "--ro-bind",
            "/sys/fs/cgroup",
            "/sys/fs/cgroup"
        ));
        assert!(has_triple(
            &args,
            "--dev-bind",
            "/dev/net/tun",
            "/dev/net/tun"
        ));
    }

    #[test]
    fn bwrap_args_binfmt_mounts() {
        let ctx = test_ctx();
        let mounts = vec![
            (MountType::RoBind, "/run/binfmt"),
            (MountType::RoBind, "/proc/sys/fs/binfmt_misc"),
        ];
        let args = build_bwrap_args(&ctx, &mounts, &[], &[], false, false, &["bash".into()]);
        assert!(has_triple(&args, "--ro-bind", "/run/binfmt", "/run/binfmt"));
        assert!(has_triple(
            &args,
            "--ro-bind",
            "/proc/sys/fs/binfmt_misc",
            "/proc/sys/fs/binfmt_misc"
        ));
    }

    #[test]
    fn bwrap_args_binfmt_misc_after_proc() {
        let ctx = test_ctx();
        let mounts = vec![(MountType::RoBind, "/proc/sys/fs/binfmt_misc")];
        let args = build_bwrap_args(&ctx, &mounts, &[], &[], false, false, &["bash".into()]);
        let proc_pos = args
            .windows(2)
            .position(|w| w[0] == "--proc" && w[1] == "/proc")
            .unwrap();
        let binfmt_pos = args
            .windows(3)
            .position(|w| {
                w[0] == "--ro-bind"
                    && w[1] == "/proc/sys/fs/binfmt_misc"
                    && w[2] == "/proc/sys/fs/binfmt_misc"
            })
            .unwrap();
        assert!(binfmt_pos > proc_pos);
    }

    fn args_with_extra(ctx: &SandboxContext, extra_mounts: &[ExtraMount]) -> Vec<OsString> {
        build_bwrap_args(ctx, &[], extra_mounts, &[], false, false, &["bash".into()])
    }

    fn extra(kind: MountType, path: &str) -> ExtraMount {
        ExtraMount {
            kind,
            path: PathBuf::from(path),
            typed: PathBuf::from(path),
        }
    }

    fn pair_pos(args: &[OsString], a: impl AsRef<OsStr>, b: impl AsRef<OsStr>) -> usize {
        let (a, b) = (a.as_ref(), b.as_ref());
        args.windows(2)
            .position(|w| w[0] == a && w[1] == b)
            .unwrap_or_else(|| panic!("missing {a:?} {b:?}"))
    }

    fn triple_pos(
        args: &[OsString],
        a: impl AsRef<OsStr>,
        b: impl AsRef<OsStr>,
        c: impl AsRef<OsStr>,
    ) -> usize {
        let (a, b, c) = (a.as_ref(), b.as_ref(), c.as_ref());
        args.windows(3)
            .position(|w| w[0] == a && w[1] == b && w[2] == c)
            .unwrap_or_else(|| panic!("missing {a:?} {b:?} {c:?}"))
    }

    #[test]
    fn bwrap_args_extra_mount_flag_per_kind() {
        let ctx = test_ctx();
        let args = args_with_extra(
            &ctx,
            &[
                extra(MountType::RoBind, "/srv/ro"),
                extra(MountType::Bind, "/srv/rw"),
                extra(MountType::DevBind, "/dev/dri"),
            ],
        );
        assert!(has_triple(&args, "--ro-bind", "/srv/ro", "/srv/ro"));
        assert!(has_triple(&args, "--bind", "/srv/rw", "/srv/rw"));
        assert!(has_triple(&args, "--dev-bind", "/dev/dri", "/dev/dri"));
    }

    #[test]
    fn bwrap_args_without_extra_mounts_project_follows_tmpfs() {
        let ctx = test_ctx();
        let args = default_args(&ctx);
        let var_tmp = pair_pos(&args, "--tmpfs", "/var/tmp");
        assert_eq!(
            args[var_tmp + 2..var_tmp + 5],
            ["--bind", "/home/testuser/project", "/home/testuser/project"]
        );
    }

    #[test]
    fn bwrap_args_extra_mounts_add_only_their_triples() {
        let ctx = test_ctx();
        let extra_mounts = [
            extra(MountType::RoBind, "/srv/a"),
            extra(MountType::Bind, "/srv/b"),
        ];
        let mut args = args_with_extra(&ctx, &extra_mounts);
        let start = triple_pos(&args, "--ro-bind", "/srv/a", "/srv/a");
        args.drain(start..start + 3 * extra_mounts.len());
        assert_eq!(args, default_args(&ctx));
    }

    #[test]
    fn bwrap_args_extra_mounts_position() {
        let ctx = test_ctx();
        let args = args_with_extra(
            &ctx,
            &[
                extra(MountType::Bind, "/srv/c"),
                extra(MountType::RoBind, "/srv/a"),
                extra(MountType::DevBind, "/srv/b"),
            ],
        );
        let first = triple_pos(&args, "--bind", "/srv/c", "/srv/c");
        let second = triple_pos(&args, "--ro-bind", "/srv/a", "/srv/a");
        let third = triple_pos(&args, "--dev-bind", "/srv/b", "/srv/b");
        assert_eq!(second, first + 3);
        assert_eq!(third, second + 3);

        let home = triple_pos(&args, "--bind", "/tmp/sandbox/home", "/home/testuser");
        let tmp = pair_pos(&args, "--tmpfs", "/tmp");
        let var_tmp = pair_pos(&args, "--tmpfs", "/var/tmp");
        assert!(home < first);
        assert!(tmp < first);
        assert!(var_tmp < first);

        let project = triple_pos(
            &args,
            "--bind",
            "/home/testuser/project",
            "/home/testuser/project",
        );
        let state = persistent_state_mounts(&ctx.home, &ctx.data_dir);
        let first_state = triple_pos(&args, &state[0], &state[1], &state[2]);
        assert!(third < project);
        assert!(third < first_state);
    }

    #[test]
    fn bwrap_args_optional_mounts_precede_extra_mounts() {
        let ctx = test_ctx();
        let args = build_bwrap_args(
            &ctx,
            &[(MountType::RoBind, "/sys/fs/cgroup")],
            &[extra(MountType::Bind, "/srv/a")],
            &[],
            false,
            false,
            &["true".into()],
        );
        let optional = triple_pos(&args, "--ro-bind", "/sys/fs/cgroup", "/sys/fs/cgroup");
        assert!(optional < triple_pos(&args, "--bind", "/srv/a", "/srv/a"));
    }

    #[test]
    fn gen_subid_content_typical() {
        let result = gen_subid_content("alice", 1000, 65536);
        assert_eq!(result, "alice:1:999\nalice:1001:64536\n");
    }

    #[test]
    fn gen_subid_content_minimum_id() {
        let result = gen_subid_content("bob", 2, 65536);
        assert_eq!(result, "bob:1:1\nbob:3:65534\n");
    }

    #[test]
    fn gen_subid_content_ranges_cover_expected() {
        let id = 1000u32;
        let count = 65536u32;
        let result = gen_subid_content("user", id, count);
        let lines: Vec<&str> = result.lines().collect();
        assert_eq!(lines.len(), 2);

        let parts1: Vec<&str> = lines[0].split(':').collect();
        let start1: u32 = parts1[1].parse().unwrap();
        let count1: u32 = parts1[2].parse().unwrap();
        assert_eq!(start1, 1);
        assert_eq!(count1, id - 1);

        let parts2: Vec<&str> = lines[1].split(':').collect();
        let start2: u32 = parts2[1].parse().unwrap();
        let count2: u32 = parts2[2].parse().unwrap();
        assert_eq!(start2, id + 1);
        assert_eq!(count2, count - id);

        // Total mapped IDs (excluding 0 and the real id): count - 1
        assert_eq!(count1 + count2, count - 1);
    }

    fn project_with_envrc() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join(".envrc"), "").unwrap();
        tmp
    }

    fn direnv_dir_for(path: &Path) -> OsString {
        let mut dir = OsString::from("-");
        dir.push(path);
        dir
    }

    #[test]
    fn direnv_loaded_for_project_dir() {
        let project = project_with_envrc();
        let direnv_dir = direnv_dir_for(project.path());
        assert!(direnv_loaded_for(project.path(), Some(&direnv_dir)));
    }

    #[test]
    fn direnv_loaded_for_non_utf8_project_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join(OsStr::from_bytes(b"caf\xe9"));
        fs::create_dir(&project).unwrap();
        fs::write(project.join(".envrc"), "").unwrap();
        let direnv_dir = direnv_dir_for(&project);
        assert!(direnv_loaded_for(&project, Some(&direnv_dir)));
    }

    #[test]
    fn direnv_not_loaded_without_direnv_dir() {
        let project = project_with_envrc();
        assert!(!direnv_loaded_for(project.path(), None));
    }

    #[test]
    fn direnv_not_loaded_for_other_dir() {
        let project = project_with_envrc();
        let subdir = project.path().join("sub");
        fs::create_dir(&subdir).unwrap();
        fs::write(subdir.join(".envrc"), "").unwrap();
        let direnv_dir = direnv_dir_for(project.path());
        assert!(!direnv_loaded_for(&subdir, Some(&direnv_dir)));
    }

    #[test]
    fn direnv_not_loaded_without_envrc() {
        let project = tempfile::tempdir().unwrap();
        let direnv_dir = direnv_dir_for(project.path());
        assert!(!direnv_loaded_for(project.path(), Some(&direnv_dir)));
    }

    #[test]
    fn tempdir_cleanup_on_drop() {
        let path;
        {
            let tmp = SandboxTempDir::new().unwrap();
            path = tmp.path().to_path_buf();
            assert!(path.exists());
            // Create a restricted subdirectory to test chmod behavior
            let inner = path.join("restricted");
            fs::create_dir(&inner).unwrap();
            fs::set_permissions(&inner, fs::Permissions::from_mode(0o000)).unwrap();
        }
        assert!(!path.exists());
    }

    #[test]
    fn resolve_host_terminfo_dirs_basic() {
        let tmp = tempfile::tempdir().unwrap();
        let target1 = tmp.path().join("target1");
        let target2 = tmp.path().join("target2");
        fs::create_dir(&target1).unwrap();
        fs::create_dir(&target2).unwrap();
        let link1 = tmp.path().join("link1");
        let link2 = tmp.path().join("link2");
        std::os::unix::fs::symlink(&target1, &link1).unwrap();
        std::os::unix::fs::symlink(&target2, &link2).unwrap();

        let raw = env::join_paths([&link1, &link2]).unwrap();
        let result = resolve_host_terminfo_dirs(&raw).unwrap();

        let expected = env::join_paths([
            fs::canonicalize(&target1).unwrap(),
            fs::canonicalize(&target2).unwrap(),
        ])
        .unwrap();
        assert_eq!(result, expected);
    }

    #[test]
    fn resolve_host_terminfo_dirs_skips_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let valid = tmp.path().join("valid");
        fs::create_dir(&valid).unwrap();
        let bogus = tmp.path().join("does-not-exist");

        let raw = env::join_paths([&bogus, &valid]).unwrap();
        let result = resolve_host_terminfo_dirs(&raw).unwrap();

        assert_eq!(result, fs::canonicalize(&valid).unwrap().into_os_string());
    }

    #[test]
    fn resolve_host_terminfo_dirs_dedup() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("target");
        fs::create_dir(&target).unwrap();
        let first_link = tmp.path().join("first_link");
        let second_link = tmp.path().join("second_link");
        std::os::unix::fs::symlink(&target, &first_link).unwrap();
        std::os::unix::fs::symlink(&target, &second_link).unwrap();

        let raw = env::join_paths([&first_link, &second_link]).unwrap();
        let result = resolve_host_terminfo_dirs(&raw).unwrap();

        assert_eq!(result, fs::canonicalize(&target).unwrap().into_os_string());
    }

    #[test]
    fn resolve_host_terminfo_dirs_empty() {
        assert!(resolve_host_terminfo_dirs(OsStr::new("")).is_none());
        assert!(resolve_host_terminfo_dirs(OsStr::new(":")).is_none());
    }

    #[test]
    fn bwrap_args_usrbinenv_symlink_when_set() {
        let mut ctx = test_ctx();
        ctx.usrbinenv = Some(PathBuf::from("/nix/store/fake-coreutils/bin/env"));
        let args = default_args(&ctx);
        assert!(has_triple(
            &args,
            "--symlink",
            "/nix/store/fake-coreutils/bin/env",
            "/usr/bin/env"
        ));
        let symlink_pos = args.iter().position(|a| a == "--symlink").unwrap();
        let sep_pos = args.iter().position(|a| a == "--").unwrap();
        assert!(symlink_pos < sep_pos);
    }

    #[test]
    fn bwrap_args_usrbinenv_omitted_when_none() {
        let ctx = test_ctx();
        let args = default_args(&ctx);
        assert!(
            !args
                .windows(3)
                .any(|w| w[0] == "--symlink" && w[2] == "/usr/bin/env")
        );
    }

    #[test]
    fn bwrap_args_binsh_symlink_when_set() {
        let mut ctx = test_ctx();
        ctx.binsh = Some(PathBuf::from("/nix/store/fake-bash-interactive/bin/sh"));
        let args = default_args(&ctx);
        assert!(has_triple(
            &args,
            "--symlink",
            "/nix/store/fake-bash-interactive/bin/sh",
            "/bin/sh"
        ));
        let symlink_pos = args
            .windows(3)
            .position(|w| w[0] == "--symlink" && w[2] == "/bin/sh")
            .unwrap();
        let sep_pos = args.iter().position(|a| a == "--").unwrap();
        assert!(symlink_pos < sep_pos);
    }

    #[test]
    fn bwrap_args_binsh_omitted_when_none() {
        let ctx = test_ctx();
        let args = default_args(&ctx);
        assert!(
            !args
                .windows(3)
                .any(|w| w[0] == "--symlink" && w[2] == "/bin/sh")
        );
    }

    #[test]
    fn parse_optional_env_path_treats_none_and_empty_as_absent() {
        assert!(parse_optional_env_path(None).is_none());
        assert!(parse_optional_env_path(Some(OsString::new())).is_none());
        assert_eq!(
            parse_optional_env_path(Some("/nix/store/x/bin/env".into())),
            Some(PathBuf::from("/nix/store/x/bin/env"))
        );
    }
}
