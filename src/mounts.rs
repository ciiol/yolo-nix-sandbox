use std::fmt;
use std::path::{Component, Path, PathBuf};

use anyhow::{Result, bail};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountType {
    RoBind,
    Bind,
    DevBind,
}

impl MountType {
    pub fn bwrap_flag(self) -> &'static str {
        match self {
            MountType::RoBind => "--ro-bind",
            MountType::Bind => "--bind",
            MountType::DevBind => "--dev-bind",
        }
    }

    fn cli_flag(self) -> &'static str {
        match self {
            MountType::RoBind => "--ro",
            MountType::Bind => "--rw",
            MountType::DevBind => "--dev",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtraMount {
    pub kind: MountType,
    pub path: PathBuf,
    /// The flag value before resolution, for error messages.
    pub typed: PathBuf,
}

impl fmt::Display for ExtraMount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.kind.cli_flag(), self.typed.display())
    }
}

/// Turns the flag values into absolute paths, ordered so that each parent is
/// mounted before its children and does not cover them.
///
/// Symlinks are not resolved, so each path appears in the sandbox under the
/// name the user gave it.
pub fn resolve(cwd: &Path, requested: &[(MountType, PathBuf)]) -> Result<Vec<ExtraMount>> {
    let mut mounts = requested
        .iter()
        .map(|(kind, typed)| resolve_one(cwd, *kind, typed))
        .collect::<Result<Vec<_>>>()?;
    // `Path` compares component by component, so a parent sorts before its
    // children.
    mounts.sort_by(|a, b| a.path.cmp(&b.path));
    if let Some([first, second]) = mounts.windows(2).find(|w| w[0].path == w[1].path) {
        bail!("{second}: same path as {first}");
    }
    Ok(mounts)
}

fn resolve_one(cwd: &Path, kind: MountType, typed: &Path) -> Result<ExtraMount> {
    if typed.as_os_str().is_empty() {
        bail!("{}: path is empty", kind.cli_flag());
    }
    Ok(ExtraMount {
        kind,
        path: normalize(&cwd.join(typed)),
        typed: typed.to_path_buf(),
    })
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
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    const CWD: &str = "/home/u/project";

    fn resolve_all(requested: &[(MountType, &str)]) -> Result<Vec<ExtraMount>> {
        let requested: Vec<_> = requested
            .iter()
            .map(|(kind, path)| (*kind, PathBuf::from(path)))
            .collect();
        resolve(Path::new(CWD), &requested)
    }

    fn resolved_path(typed: &str) -> PathBuf {
        let mut mounts = resolve_all(&[(MountType::RoBind, typed)]).unwrap();
        assert_eq!(mounts.len(), 1);
        mounts.remove(0).path
    }

    fn extra(kind: MountType, typed: &str, path: &str) -> ExtraMount {
        ExtraMount {
            kind,
            path: PathBuf::from(path),
            typed: PathBuf::from(typed),
        }
    }

    #[test]
    fn bwrap_flag_per_kind() {
        assert_eq!(MountType::RoBind.bwrap_flag(), "--ro-bind");
        assert_eq!(MountType::Bind.bwrap_flag(), "--bind");
        assert_eq!(MountType::DevBind.bwrap_flag(), "--dev-bind");
    }

    #[test]
    fn empty_request_gives_empty_list() {
        assert_eq!(resolve_all(&[]).unwrap(), vec![]);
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
        let mounts = resolve_all(&[
            (MountType::Bind, "../parent/sub"),
            (MountType::DevBind, "../parent/sub/deep"),
            (MountType::RoBind, "../parent"),
        ])
        .unwrap();
        assert_eq!(
            mounts,
            vec![
                extra(MountType::RoBind, "../parent", "/home/u/parent"),
                extra(MountType::Bind, "../parent/sub", "/home/u/parent/sub"),
                extra(
                    MountType::DevBind,
                    "../parent/sub/deep",
                    "/home/u/parent/sub/deep"
                ),
            ]
        );
    }

    #[test]
    fn repeated_path_fails() {
        let err = resolve_all(&[
            (MountType::RoBind, "../parent"),
            (MountType::Bind, "../parent/sub/.."),
        ])
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            "--rw ../parent/sub/..: same path as --ro ../parent"
        );
    }

    #[test]
    fn non_utf8_path_is_kept() {
        let name = OsStr::from_bytes(b"caf\xe9");
        let mounts = resolve(Path::new(CWD), &[(MountType::RoBind, PathBuf::from(name))]).unwrap();
        assert_eq!(mounts[0].path, Path::new(CWD).join(name));
    }

    #[test]
    fn empty_path_fails() {
        let err = resolve_all(&[(MountType::Bind, "")]).unwrap_err();
        assert_eq!(err.to_string(), "--rw: path is empty");
    }
}
