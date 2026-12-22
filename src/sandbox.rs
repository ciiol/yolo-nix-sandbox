use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};

use anyhow::{Context, Result, bail};
use nix::unistd::{Group, User, getgid, getuid};

use crate::bwrap;
use crate::config::Config;
use crate::etc;
use crate::mounts::{self, BindKind, Mount, MountOp, MountRequest};
use crate::uid;

fn parse_required_env_path(name: &str, value: Option<OsString>) -> Result<PathBuf> {
    let val = value.with_context(|| format!("{name} env var is not set"))?;
    if val.is_empty() {
        bail!("{name} env var is empty");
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

/// The XDG base directory that a variable with `value` sets, or `default`
/// under `home` when the variable is unset, empty or relative. The XDG Base
/// Directory specification makes a relative value invalid.
fn xdg_base_dir(value: Option<OsString>, home: &Path, default: &str) -> PathBuf {
    parse_optional_env_path(value)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| home.join(default))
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

fn detect_optional_mounts() -> Vec<Mount> {
    let mut mounts = Vec::new();
    if Path::new("/sys/fs/cgroup").is_dir() {
        mounts.push(Mount::bind_in_place(BindKind::ReadOnly, "/sys/fs/cgroup"));
    }
    if Path::new("/dev/net/tun").exists() {
        mounts.push(Mount::bind_in_place(BindKind::Device, "/dev/net/tun"));
    }
    // Kernel binfmt handlers still apply inside the sandbox, but their
    // registered interpreters live under /run/binfmt, which is otherwise absent.
    if Path::new("/run/binfmt").is_dir() {
        mounts.push(Mount::bind_in_place(BindKind::ReadOnly, "/run/binfmt"));
    }
    if Path::new("/proc/sys/fs/binfmt_misc/status").exists() {
        mounts.push(Mount::bind_in_place(
            BindKind::ReadOnly,
            "/proc/sys/fs/binfmt_misc",
        ));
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
    terminal_vars: Vec<(String, OsString)>,
    wide_uid: bool,
    use_direnv: bool,
}

impl SandboxContext {
    fn xdg_runtime_dir(&self) -> PathBuf {
        PathBuf::from(format!("/run/user/{}", self.uid))
    }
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

fn persistent_state_mounts(home: &Path, data_dir: &Path) -> Vec<Mount> {
    let ssh = data_dir.join("ssh");
    let mut mounts: Vec<Mount> = WRITABLE_STATE_DIRS
        .iter()
        .map(|(subdir, target)| {
            Mount::bind(
                BindKind::ReadWrite,
                data_dir.join(subdir),
                home.join(target),
            )
        })
        .collect();

    mounts.extend([
        Mount::bind(
            BindKind::ReadOnly,
            data_dir.join("git"),
            home.join(".config/git"),
        ),
        Mount::bind(BindKind::ReadOnly, &ssh, home.join(".ssh")),
        Mount::bind(
            BindKind::ReadWrite,
            ssh.join("known_hosts"),
            home.join(".ssh/known_hosts"),
        ),
        Mount::bind(
            BindKind::ReadWrite,
            ssh.join("allowed_signers"),
            home.join(".ssh/allowed_signers"),
        ),
    ]);

    mounts
}

fn sandbox_mounts(
    ctx: &SandboxContext,
    optional_mounts: Vec<Mount>,
    extra_mounts: Vec<Mount>,
) -> Result<Vec<Mount>> {
    let mut mounts = vec![
        Mount::bind_in_place(BindKind::ReadOnly, "/nix/store"),
        Mount::bind_in_place(BindKind::ReadOnly, "/nix/var/nix/db"),
        Mount::bind_in_place(BindKind::ReadWrite, "/nix/var/nix/daemon-socket"),
        Mount::bind(BindKind::ReadOnly, &ctx.profile, "/run/current-system/sw"),
        Mount::bind(BindKind::ReadWrite, &ctx.etc_dir, "/etc"),
        Mount::bind(BindKind::ReadWrite, &ctx.home_dir, &ctx.home),
        Mount::new("/proc", MountOp::Proc),
        Mount::new("/dev", MountOp::Dev),
        Mount::new("/tmp", MountOp::Tmpfs),
        Mount::new("/var/tmp", MountOp::Tmpfs),
        Mount::new(ctx.xdg_runtime_dir(), MountOp::Dir),
    ];
    if let Some(target) = ctx.usrbinenv.clone() {
        mounts.push(Mount::new("/usr/bin/env", MountOp::Symlink { target }));
    }
    if let Some(target) = ctx.binsh.clone() {
        mounts.push(Mount::new("/bin/sh", MountOp::Symlink { target }));
    }
    mounts.extend(optional_mounts);
    mounts.extend(persistent_state_mounts(&ctx.home, &ctx.data_dir));
    mounts.push(
        Mount::bind_in_place(BindKind::ReadWrite, &ctx.pwd)
            .named(format!("the project directory {}", ctx.pwd.display())),
    );
    mounts.extend(extra_mounts);
    mounts::arrange(mounts)
}

fn build_bwrap_args(
    ctx: &SandboxContext,
    mounts: Vec<Mount>,
    command: Vec<OsString>,
) -> Vec<OsString> {
    let home = &ctx.home;
    let pwd = &ctx.pwd;

    let mut args: Vec<OsString> = mounts
        .into_iter()
        .flat_map(Mount::into_bwrap_args)
        .collect();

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
        ctx.xdg_runtime_dir().into(),
    ]);

    for (key, val) in &ctx.terminal_vars {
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

    if ctx.wide_uid {
        args.extend([
            "--unshare-user".into(),
            "--cap-add".into(),
            "CAP_SETUID".into(),
            "--cap-add".into(),
            "CAP_SETGID".into(),
        ]);
    }

    args.push("--".into());
    args.push(ctx.entrypoint.clone().into());
    if ctx.use_direnv {
        args.push("--direnv".into());
    }
    args.extend(command);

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

pub fn run(cli_mounts: Vec<MountRequest>, command: Vec<OsString>) -> Result<ExitStatus> {
    let profile = sandbox_env_path("SANDBOX_PROFILE")?;
    let etc_source = sandbox_env_path("SANDBOX_ETC")?;
    let entrypoint = sandbox_env_path("SANDBOX_ENTRYPOINT")?;

    let account = current_account()?;
    let pwd = env::current_dir().context("failed to get current directory")?;
    if pwd == account.home {
        bail!(
            "cannot run in the home directory {}: the sandbox has its own home; \
             run yolo in a project directory",
            pwd.display()
        );
    }
    let config = Config::load(
        &xdg_base_dir(env::var_os("XDG_CONFIG_HOME"), &account.home, ".config").join("yolo"),
    )?;
    let mut mount_layers = config.mount_layers(&account.home, &pwd, |name| env::var_os(name))?;
    mount_layers.push(cli_mounts);
    let extra_mounts = mounts::resolve(&pwd, mount_layers);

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

    let data_dir =
        xdg_base_dir(env::var_os("XDG_DATA_HOME"), &account.home, ".local/share").join("yolo");
    prepare_data_dir(&data_dir)?;

    std::os::unix::fs::symlink(".claude/.claude.json", home_dir.join(".claude.json"))
        .context("failed to create .claude.json symlink")?;

    let use_direnv = detect_direnv(&pwd);
    let wide_uid_config = uid::detect_wide_uid_support();

    if let Some(config) = &wide_uid_config {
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
        terminal_vars,
        wide_uid: wide_uid_config.is_some(),
        use_direnv,
    };

    let mounts = sandbox_mounts(&ctx, optional_mounts, extra_mounts)?;
    let bwrap_args = build_bwrap_args(&ctx, mounts, command);

    if let Some(config) = &wide_uid_config {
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
            terminal_vars: Vec::new(),
            wide_uid: false,
            use_direnv: false,
        }
    }

    fn default_mounts(ctx: &SandboxContext) -> Vec<Mount> {
        sandbox_mounts(ctx, vec![], vec![]).unwrap()
    }

    /// Compares mounts without their names, which only error messages use.
    #[track_caller]
    fn assert_has_mounts(mounts: &[Mount], expected: impl IntoIterator<Item = Mount>) {
        for mount in expected {
            assert!(
                mounts
                    .iter()
                    .any(|m| m.dst == mount.dst && m.op == mount.op),
                "missing {mount:?}"
            );
        }
    }

    fn has_mount_at(mounts: &[Mount], dst: &str) -> bool {
        mounts.iter().any(|m| m.dst == Path::new(dst))
    }

    fn default_args(ctx: &SandboxContext) -> Vec<OsString> {
        build_bwrap_args(ctx, vec![], vec!["bash".into()])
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
    fn mounts_nix_store() {
        assert_has_mounts(
            &default_mounts(&test_ctx()),
            [
                Mount::bind_in_place(BindKind::ReadOnly, "/nix/store"),
                Mount::bind_in_place(BindKind::ReadOnly, "/nix/var/nix/db"),
                Mount::bind_in_place(BindKind::ReadWrite, "/nix/var/nix/daemon-socket"),
            ],
        );
    }

    #[test]
    fn mounts_profile() {
        assert_has_mounts(
            &default_mounts(&test_ctx()),
            [Mount::bind(
                BindKind::ReadOnly,
                "/nix/store/fake-profile",
                "/run/current-system/sw",
            )],
        );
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
    fn mounts_etc_and_home() {
        assert_has_mounts(
            &default_mounts(&test_ctx()),
            [
                Mount::bind(BindKind::ReadWrite, "/tmp/sandbox/etc", "/etc"),
                Mount::bind(BindKind::ReadWrite, "/tmp/sandbox/home", "/home/testuser"),
            ],
        );
    }

    #[test]
    fn mounts_proc_dev_tmpfs() {
        assert_has_mounts(
            &default_mounts(&test_ctx()),
            [
                Mount::new("/proc", MountOp::Proc),
                Mount::new("/dev", MountOp::Dev),
                Mount::new("/tmp", MountOp::Tmpfs),
                Mount::new("/var/tmp", MountOp::Tmpfs),
            ],
        );
    }

    #[test]
    fn mounts_pwd_bind() {
        assert_has_mounts(
            &default_mounts(&test_ctx()),
            [Mount::bind_in_place(
                BindKind::ReadWrite,
                "/home/testuser/project",
            )],
        );
    }

    #[test]
    fn bwrap_args_keep_non_utf8_paths() {
        let mut ctx = test_ctx();
        ctx.home = PathBuf::from(OsStr::from_bytes(b"/home/caf\xe9"));
        ctx.pwd = PathBuf::from(OsStr::from_bytes(b"/home/caf\xe9/project"));
        let args = build_bwrap_args(&ctx, default_mounts(&ctx), vec!["bash".into()]);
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
    fn mounts_data_dir() {
        let expected = [
            ("claude", ".claude"),
            ("codex", ".codex"),
            ("pi", ".pi"),
            ("ralphex", ".config/ralphex"),
            ("gh", ".config/gh"),
            ("revdiff", ".config/revdiff"),
            ("revmux", ".config/revmux"),
            ("sops-age", ".config/sops/age"),
            ("containers", ".local/share/containers"),
        ]
        .map(|(subdir, target)| {
            Mount::bind(
                BindKind::ReadWrite,
                Path::new("/tmp/sandbox/data").join(subdir),
                Path::new("/home/testuser").join(target),
            )
        });
        assert_has_mounts(&default_mounts(&test_ctx()), expected);
    }

    #[test]
    fn prepare_data_dir_creates_every_mount_source() {
        let data_dir = tempfile::tempdir().unwrap();
        prepare_data_dir(data_dir.path()).unwrap();
        for mount in persistent_state_mounts(Path::new("/home/testuser"), data_dir.path()) {
            let MountOp::Bind { src, .. } = &mount.op else {
                panic!("{mount} is not a bind");
            };
            assert!(src.exists(), "missing mount source {}", src.display());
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
    fn mounts_readonly_config() {
        assert_has_mounts(
            &default_mounts(&test_ctx()),
            [
                Mount::bind(
                    BindKind::ReadOnly,
                    "/tmp/sandbox/data/git",
                    "/home/testuser/.config/git",
                ),
                Mount::bind(
                    BindKind::ReadOnly,
                    "/tmp/sandbox/data/ssh",
                    "/home/testuser/.ssh",
                ),
            ],
        );
    }

    #[test]
    fn mounts_ssh_writable_overlays() {
        assert_has_mounts(
            &default_mounts(&test_ctx()),
            [
                Mount::bind(
                    BindKind::ReadWrite,
                    "/tmp/sandbox/data/ssh/known_hosts",
                    "/home/testuser/.ssh/known_hosts",
                ),
                Mount::bind(
                    BindKind::ReadWrite,
                    "/tmp/sandbox/data/ssh/allowed_signers",
                    "/home/testuser/.ssh/allowed_signers",
                ),
            ],
        );
    }

    #[test]
    fn bwrap_args_environment() {
        let mut ctx = test_ctx();
        ctx.terminal_vars = vec![
            ("TERM".into(), "xterm-256color".into()),
            (
                "YOLO_HOST_TERMINFO_DIRS".into(),
                "/nix/store/aaa-share-terminfo:/nix/store/bbb-share-terminfo".into(),
            ),
        ];
        let args = default_args(&ctx);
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
        let mut ctx = test_ctx();
        ctx.terminal_vars = vec![("TERM".into(), "xterm-256color".into())];
        let args = default_args(&ctx);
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
        let mut ctx = test_ctx();
        ctx.wide_uid = true;
        let args = default_args(&ctx);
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
        let mut ctx = test_ctx();
        let without = default_args(&ctx);
        ctx.use_direnv = true;
        let with = default_args(&ctx);
        assert!(with.contains(&"--direnv".into()));
        assert!(!without.contains(&"--direnv".into()));
    }

    #[test]
    fn bwrap_args_command_at_end() {
        let ctx = test_ctx();
        let args = build_bwrap_args(
            &ctx,
            vec![],
            vec!["bash".into(), "-c".into(), "echo hi".into()],
        );
        let len = args.len();
        assert_eq!(args[len - 3], "bash");
        assert_eq!(args[len - 2], "-c");
        assert_eq!(args[len - 1], "echo hi");
    }

    #[test]
    fn bwrap_args_start_with_the_mounts() {
        let args = build_bwrap_args(
            &test_ctx(),
            vec![Mount::new("/tmp", MountOp::Tmpfs)],
            vec!["bash".into()],
        );
        assert_eq!(args[..2], ["--tmpfs", "/tmp"]);
    }

    #[test]
    fn mounts_keep_optional_mounts() {
        let optional = vec![
            Mount::bind_in_place(BindKind::ReadOnly, "/sys/fs/cgroup"),
            Mount::bind_in_place(BindKind::Device, "/dev/net/tun"),
        ];
        let mounts = sandbox_mounts(&test_ctx(), optional.clone(), vec![]).unwrap();
        assert_has_mounts(&mounts, optional);
    }

    #[test]
    fn conflict_names_the_project_directory() {
        let mut ctx = test_ctx();
        ctx.pwd = PathBuf::from("/tmp");
        let err = sandbox_mounts(&ctx, vec![], vec![])
            .unwrap_err()
            .to_string();
        assert!(err.contains("the project directory /tmp"), "{err}");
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
    fn mounts_usrbinenv_symlink_when_set() {
        let mut ctx = test_ctx();
        let target = PathBuf::from("/nix/store/fake-coreutils/bin/env");
        ctx.usrbinenv = Some(target.clone());
        assert_has_mounts(
            &default_mounts(&ctx),
            [Mount::new("/usr/bin/env", MountOp::Symlink { target })],
        );
    }

    #[test]
    fn mounts_usrbinenv_omitted_when_none() {
        assert!(!has_mount_at(&default_mounts(&test_ctx()), "/usr/bin/env"));
    }

    #[test]
    fn mounts_binsh_symlink_when_set() {
        let mut ctx = test_ctx();
        let target = PathBuf::from("/nix/store/fake-bash-interactive/bin/sh");
        ctx.binsh = Some(target.clone());
        assert_has_mounts(
            &default_mounts(&ctx),
            [Mount::new("/bin/sh", MountOp::Symlink { target })],
        );
    }

    #[test]
    fn mounts_binsh_omitted_when_none() {
        assert!(!has_mount_at(&default_mounts(&test_ctx()), "/bin/sh"));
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

    #[test]
    fn xdg_base_dir_ignores_unset_empty_and_relative_values() {
        let home = Path::new("/home/u");
        for value in [None, Some(""), Some("config")] {
            assert_eq!(
                xdg_base_dir(value.map(OsString::from), home, ".config"),
                Path::new("/home/u/.config"),
                "{value:?}"
            );
        }
        assert_eq!(
            xdg_base_dir(Some("/xdg/config".into()), home, ".config"),
            Path::new("/xdg/config")
        );
    }
}
