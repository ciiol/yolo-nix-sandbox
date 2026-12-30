use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::path::{Component, Path, PathBuf};

use anyhow::{Result, bail};
use serde::Deserialize;

use crate::definitions::{self, Definition, Definitions};

/// Ordered from most to least restricted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
pub enum BindKind {
    #[serde(rename = "ro")]
    ReadOnly,
    #[serde(rename = "rw")]
    ReadWrite,
    #[serde(rename = "dev")]
    Device,
}

impl BindKind {
    fn bwrap_flag(self) -> &'static str {
        match self {
            BindKind::ReadOnly => "--ro-bind",
            BindKind::ReadWrite => "--bind",
            BindKind::Device => "--dev-bind",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MountOp {
    Bind { kind: BindKind, src: PathBuf },
    Tmpfs,
    Proc,
    Dev,
    Dir,
    Symlink { target: PathBuf },
}

/// One bwrap filesystem operation at `dst` in the sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub dst: PathBuf,
    pub op: MountOp,
    /// How error messages refer to the mount. `None` is for built-in mounts.
    name: Option<String>,
}

impl Mount {
    pub fn new(dst: impl Into<PathBuf>, op: MountOp) -> Self {
        Self {
            dst: dst.into(),
            op,
            name: None,
        }
    }

    pub fn named(self, name: impl Into<String>) -> Self {
        Self {
            name: Some(name.into()),
            ..self
        }
    }

    pub fn bind(kind: BindKind, src: impl Into<PathBuf>, dst: impl Into<PathBuf>) -> Self {
        let src = src.into();
        Self::new(dst, MountOp::Bind { kind, src })
    }

    pub fn bind_in_place(kind: BindKind, path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        Self::bind(kind, path.clone(), path)
    }

    pub fn into_bwrap_args(self) -> Vec<OsString> {
        let dst = self.dst.into_os_string();
        match self.op {
            MountOp::Bind { kind, src } => vec![kind.bwrap_flag().into(), src.into(), dst],
            MountOp::Tmpfs => vec!["--tmpfs".into(), dst],
            MountOp::Proc => vec!["--proc".into(), dst],
            MountOp::Dev => vec!["--dev".into(), dst],
            MountOp::Dir => vec!["--dir".into(), dst],
            MountOp::Symlink { target } => vec!["--symlink".into(), target.into(), dst],
        }
    }
}

impl fmt::Display for Mount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.name {
            Some(name) => f.write_str(name),
            None => write!(f, "the built-in mount {}", self.dst.display()),
        }
    }
}

pub fn resolve(cwd: &Path, definitions: Definitions<PathBuf, BindKind>) -> Vec<Mount> {
    resolve_paths(cwd, definitions)
        .into_iter()
        .map(|(path, Definition { entry: kind, name })| {
            Mount::bind_in_place(kind, path).named(name)
        })
        .collect()
}

/// Resolves definitions whose keys are paths in the sandbox, after making those
/// paths absolute.
///
/// Symlinks are not resolved, so each path appears in the sandbox under the
/// name the user gave it.
pub fn resolve_paths<E>(
    cwd: &Path,
    definitions: Definitions<PathBuf, E>,
) -> BTreeMap<PathBuf, Definition<E>> {
    definitions::resolve(
        definitions
            .into_iter()
            .map(|(path, definition)| (normalize(&cwd.join(path)), definition)),
    )
}

/// Leaves one mount per destination and sorts the mounts so that bwrap
/// applies each one before the mounts below it.
pub fn arrange(mut mounts: Vec<Mount>) -> Result<Vec<Mount>> {
    // `Path` compares component by component, so a parent sorts before its
    // children.
    mounts.sort_by(|a, b| a.dst.cmp(&b.dst));
    let mut arranged: Vec<Mount> = Vec::with_capacity(mounts.len());
    for mount in mounts {
        let mount = match arranged.pop_if(|last| last.dst == mount.dst) {
            Some(last) => merge(last, mount)?,
            None => mount,
        };
        arranged.push(mount);
    }
    Ok(arranged)
}

fn merge(a: Mount, b: Mount) -> Result<Mount> {
    if a.op == b.op {
        return Ok(a);
    }
    match (&a.op, &b.op) {
        (MountOp::Bind { kind: ka, src: sa }, MountOp::Bind { kind: kb, src: sb }) if sa == sb => {
            Ok(if kb < ka { b } else { a })
        }
        _ => bail!("{a} conflicts with {b}"),
    }
}

/// Removes `.` and `..` without consulting the filesystem.
///
/// bwrap creates every directory named in a destination, including one that
/// a following `..` leaves again.
fn normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other),
        }
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definitions::OrFalse;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    const CWD: &str = "/home/u/project";

    fn definition(kind: BindKind, name: &str) -> Definition<OrFalse<BindKind>> {
        Definition {
            entry: OrFalse::Entry(kind),
            name: name.into(),
        }
    }

    fn resolved_path(path: impl Into<PathBuf>) -> PathBuf {
        let definitions = vec![(path.into(), definition(BindKind::ReadOnly, ""))];
        let [mount] = resolve(Path::new(CWD), definitions).try_into().unwrap();
        mount.dst
    }

    fn arrange_all(mounts: &[Mount]) -> Result<Vec<Mount>> {
        arrange(mounts.to_vec())
    }

    #[test]
    fn bwrap_args_per_kind() {
        let symlink = MountOp::Symlink {
            target: "/target".into(),
        };
        for (mount, expected) in [
            (
                Mount::bind(BindKind::ReadOnly, "/src", "/dst"),
                &["--ro-bind", "/src", "/dst"][..],
            ),
            (
                Mount::bind(BindKind::ReadWrite, "/src", "/dst"),
                &["--bind", "/src", "/dst"],
            ),
            (
                Mount::bind(BindKind::Device, "/src", "/dst"),
                &["--dev-bind", "/src", "/dst"],
            ),
            (Mount::new("/dst", MountOp::Tmpfs), &["--tmpfs", "/dst"]),
            (Mount::new("/dst", MountOp::Proc), &["--proc", "/dst"]),
            (Mount::new("/dst", MountOp::Dev), &["--dev", "/dst"]),
            (Mount::new("/dst", MountOp::Dir), &["--dir", "/dst"]),
            (
                Mount::new("/dst", symlink),
                &["--symlink", "/target", "/dst"],
            ),
        ] {
            assert_eq!(mount.into_bwrap_args(), expected);
        }
    }

    #[test]
    fn bind_in_place_uses_path_as_source() {
        assert_eq!(
            Mount::bind_in_place(BindKind::ReadWrite, "/srv").into_bwrap_args(),
            ["--bind", "/srv", "/srv"]
        );
    }

    #[test]
    fn relative_path_joins_cwd() {
        assert_eq!(resolved_path("sub"), PathBuf::from("/home/u/project/sub"));
    }

    #[test]
    fn dot_and_dotdot_are_removed() {
        assert_eq!(
            resolved_path("../sibling"),
            PathBuf::from("/home/u/sibling")
        );
        assert_eq!(
            resolved_path("./x/../y"),
            PathBuf::from("/home/u/project/y")
        );
    }

    #[test]
    fn dotdot_at_root_stays_at_root() {
        assert_eq!(resolved_path("/../.."), PathBuf::from("/"));
    }

    #[test]
    fn absolute_path_ignores_cwd() {
        assert_eq!(resolved_path("/srv/data"), PathBuf::from("/srv/data"));
    }

    #[test]
    fn parents_come_before_children() {
        let [parent, sub, deep] = ["/parent", "/parent/sub", "/parent/sub/deep"]
            .map(|path| Mount::new(path, MountOp::Dir));
        assert_eq!(
            arrange_all(&[sub.clone(), deep.clone(), parent.clone()]).unwrap(),
            [parent, sub, deep]
        );
    }

    #[test]
    fn equal_mounts_are_kept_once() {
        let tmp = Mount::new("/tmp", MountOp::Tmpfs);
        assert_eq!(arrange_all(&[tmp.clone(), tmp.clone()]).unwrap(), [tmp]);
    }

    #[test]
    fn binds_from_one_source_keep_the_most_restricted() {
        use BindKind::{Device, ReadOnly, ReadWrite};
        for (a, b, kept) in [
            (ReadOnly, ReadWrite, ReadOnly),
            (ReadWrite, Device, ReadWrite),
            (ReadOnly, Device, ReadOnly),
        ] {
            for pair in [[a, b], [b, a]] {
                let mounts = pair.map(|kind| Mount::bind(kind, "/src", "/dst"));
                assert_eq!(
                    arrange_all(&mounts).unwrap(),
                    [Mount::bind(kept, "/src", "/dst")],
                    "{pair:?}"
                );
            }
        }
    }

    #[test]
    fn merged_mount_takes_part_in_the_next_merge() {
        use BindKind::{Device, ReadOnly, ReadWrite};
        let binds = [ReadOnly, ReadWrite, Device].map(|kind| Mount::bind(kind, "/src", "/dst"));
        assert_eq!(
            arrange_all(&binds).unwrap(),
            [Mount::bind(ReadOnly, "/src", "/dst")]
        );
    }

    #[test]
    fn binds_from_different_sources_conflict() {
        let err = arrange_all(&[
            Mount::bind(BindKind::ReadWrite, "/tmp/sandbox/etc", "/etc"),
            Mount::bind_in_place(BindKind::ReadWrite, "/etc").named("--rw /etc"),
        ])
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "the built-in mount /etc conflicts with --rw /etc"
        );
    }

    #[test]
    fn different_kinds_conflict() {
        let err = arrange_all(&[
            Mount::new("/tmp", MountOp::Tmpfs),
            Mount::bind_in_place(BindKind::ReadOnly, "/tmp").named("--ro /tmp"),
        ])
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "the built-in mount /tmp conflicts with --ro /tmp"
        );
    }

    #[test]
    fn non_utf8_path_is_kept() {
        let name = OsStr::from_bytes(b"caf\xe9");
        assert_eq!(resolved_path(name), Path::new(CWD).join(name));
    }

    #[test]
    fn spellings_of_one_path_are_one_path() {
        use BindKind::{ReadOnly, ReadWrite};
        let mounts = resolve(
            Path::new(CWD),
            vec![
                ("/home/u/project/x".into(), definition(ReadWrite, "low")),
                ("./x/".into(), definition(ReadOnly, "high")),
            ],
        );
        assert_eq!(
            mounts,
            [Mount::bind_in_place(ReadOnly, "/home/u/project/x").named("high")]
        );
    }
}
