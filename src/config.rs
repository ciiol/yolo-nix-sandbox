use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

use crate::definitions::{Definition, Definitions, OrFalse};
use crate::mounts::BindKind;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[serde(default)]
    mounts: BTreeMap<String, OrFalse<BindKind>>,
    #[serde(default)]
    state: BTreeMap<String, OrFalse<PathBuf>>,
    #[serde(default)]
    commands: BTreeMap<String, OrFalse<Vec<String>>>,
    #[serde(default)]
    under: BTreeMap<String, Section>,
}

/// The tables that the top level and an `under."<dir>"` section have in common.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Section {
    #[serde(default)]
    mounts: BTreeMap<String, OrFalse<BindKind>>,
    #[serde(default)]
    state: BTreeMap<String, OrFalse<PathBuf>>,
    #[serde(default)]
    commands: BTreeMap<String, OrFalse<Vec<String>>>,
}

#[derive(Debug, Default)]
pub struct Tables {
    pub mounts: Definitions<PathBuf, BindKind>,
    pub state: Definitions<PathBuf, PathBuf>,
    pub commands: Definitions<String, Vec<String>>,
}

impl Tables {
    pub fn extend(&mut self, other: Self) {
        self.mounts.extend(other.mounts);
        self.state.extend(other.state);
        self.commands.extend(other.commands);
    }
}

#[derive(Debug)]
struct File {
    path: PathBuf,
    settings: Settings,
}

impl File {
    fn parse(path: PathBuf, text: &str) -> Result<Self> {
        let settings = toml::from_str(text).with_context(|| path.display().to_string())?;
        Ok(Self { path, settings })
    }
}

/// The settings of config files, from the lowest priority to the highest.
#[derive(Debug)]
pub struct Config {
    files: Vec<File>,
}

impl Config {
    pub fn load_file(path: PathBuf) -> Result<Self> {
        let text = fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        Ok(Self {
            files: vec![File::parse(path, &text)?],
        })
    }

    /// Reads `config.toml` and then `config.d/*.toml`, sorted by name, in
    /// `dir`. A missing file or directory holds no settings.
    pub fn load(dir: &Path) -> Result<Self> {
        let mut paths = vec![dir.join("config.toml")];
        let config_d = dir.join("config.d");
        match fs::read_dir(&config_d) {
            Ok(entries) => {
                let mut extra = Vec::new();
                for entry in entries {
                    let entry =
                        entry.with_context(|| format!("failed to read {}", config_d.display()))?;
                    let name = entry.file_name();
                    let name = name.as_bytes();
                    if name.ends_with(b".toml") {
                        extra.push(entry.path());
                    }
                }
                extra.sort();
                paths.extend(extra);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(e).with_context(|| format!("failed to read {}", config_d.display()));
            }
        }

        let mut files = Vec::new();
        for path in paths {
            let text = match fs::read_to_string(&path) {
                Ok(text) => text,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => {
                    return Err(e).with_context(|| format!("failed to read {}", path.display()));
                }
            };
            files.push(File::parse(path, &text)?);
        }
        Ok(Self { files })
    }

    /// The definitions that apply in the project directory `project`. Those of
    /// the top level have the lowest priority, followed by those of each
    /// `under` directory that contains `project`, from the shortest directory
    /// to the longest. The order of the files decides within each of these.
    ///
    /// `project` must be a canonical path. `var` looks up the variables
    /// that the paths refer to.
    pub fn tables(
        self,
        home: &Path,
        project: &Path,
        var: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Tables> {
        let mut top = Tables::default();
        let mut under: BTreeMap<PathBuf, Tables> = BTreeMap::new();
        for File { path, settings } in self.files {
            let read = |prefix: &str, section: Section, tables: &mut Tables| -> Result<()> {
                let mounts = definitions(&path, &format!("{prefix}mounts"), section.mounts);
                tables.mounts.extend(expand_keys(mounts, home, &var)?);
                let state = definitions(&path, &format!("{prefix}state"), section.state);
                tables.state.extend(expand_keys(state, home, &var)?);
                let commands = definitions(&path, &format!("{prefix}commands"), section.commands);
                tables.commands.extend(commands);
                Ok(())
            };
            let top_level = Section {
                mounts: settings.mounts,
                state: settings.state,
                commands: settings.commands,
            };
            read("", top_level, &mut top)?;
            for (key, section) in settings.under {
                let mut tables = Tables::default();
                read(&format!("under.{key:?}."), section, &mut tables)?;
                let dir = expand(&key, home, &var)
                    .and_then(|dir| {
                        if !dir.is_absolute() {
                            bail!("the path is not absolute");
                        }
                        real_dir(&dir)
                    })
                    .with_context(|| format!("{}: under.{key:?}", path.display()))?;
                if let Some(dir) = dir.filter(|dir| project.starts_with(dir)) {
                    under.entry(dir).or_default().extend(tables);
                }
            }
        }
        // Every directory in `under` contains `project`, so `Path` order,
        // which compares component by component, is shortest first.
        for tables in under.into_values() {
            top.extend(tables);
        }
        Ok(top)
    }
}

fn definitions<E>(
    file: &Path,
    table: &str,
    entries: BTreeMap<String, OrFalse<E>>,
) -> Definitions<String, E> {
    entries
        .into_iter()
        .map(|(key, entry)| {
            let name = format!("{table}.{key:?} in {}", file.display());
            (key, Definition { entry, name })
        })
        .collect()
}

fn expand_keys<E>(
    definitions: Definitions<String, E>,
    home: &Path,
    var: impl Fn(&str) -> Option<OsString>,
) -> Result<Definitions<PathBuf, E>> {
    definitions
        .into_iter()
        .map(|(key, definition)| {
            let path = expand(&key, home, &var).with_context(|| definition.name.clone())?;
            Ok((path, definition))
        })
        .collect()
}

/// `dir` with every symlink in it resolved, or `None` when the path does not
/// exist.
fn real_dir(dir: &Path) -> Result<Option<PathBuf>> {
    match fs::canonicalize(dir) {
        Ok(dir) => Ok(Some(dir)),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(e).with_context(|| format!("failed to resolve {}", dir.display())),
    }
}

fn expand(path: &str, home: &Path, var: impl Fn(&str) -> Option<OsString>) -> Result<PathBuf> {
    let expanded = shellexpand::path::full_with_context(
        path,
        || Some(home),
        |name| var(name).map(Some).ok_or(()),
    )
    .map_err(|e| anyhow!("variable {} is not set", e.var_name.display()))?;
    if expanded.as_os_str().is_empty() {
        bail!("the path is empty");
    }
    Ok(expanded.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    const HOME: &str = "/home/u";

    fn var(name: &str) -> Option<OsString> {
        match name {
            "RUNTIME" => Some("/run/user/1000".into()),
            "NON_UTF8" => Some(OsStr::from_bytes(b"caf\xe9").into()),
            "EMPTY" => Some("".into()),
            _ => None,
        }
    }

    fn expanded(path: &str) -> Result<PathBuf> {
        expand(path, Path::new(HOME), var)
    }

    fn write(dir: &Path, name: &str, text: &str) {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    type Mounts = Vec<(PathBuf, OrFalse<BindKind>, String)>;

    fn mounts_in_project(dir: &Path, project: &Path) -> Result<Mounts> {
        Ok(Config::load(dir)?
            .tables(Path::new(HOME), project, var)?
            .mounts
            .into_iter()
            .map(|(path, Definition { entry, name })| (path, entry, name))
            .collect())
    }

    fn mounts_in(dir: &Path) -> Result<Mounts> {
        mounts_in_project(dir, Path::new("/home/u/project"))
    }

    /// The paths of the mounts that apply in `project`. `@` stands for `root` in
    /// `config`, `project` and the result.
    fn mount_paths(root: &Path, config: &str, project: &str) -> Vec<String> {
        let root = root.to_str().unwrap();
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "config.toml", &config.replace('@', root));
        mounts_in_project(dir.path(), Path::new(&project.replace('@', root)))
            .unwrap()
            .into_iter()
            .map(|(path, _, _)| path.to_str().unwrap().replace(root, "@"))
            .collect()
    }

    /// A directory without symlinks in its path, holding `dirs`.
    fn tree(dirs: &[&str]) -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        for dir in dirs {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        (tmp, root)
    }

    fn error(dir: &Path) -> String {
        format!("{:#}", mounts_in(dir).unwrap_err())
    }

    #[test]
    fn leading_tilde_is_the_home_directory() {
        assert_eq!(expanded("~/x").unwrap(), Path::new("/home/u/x"));
    }

    #[test]
    fn variables_are_replaced_by_their_values() {
        assert_eq!(
            expanded("$RUNTIME/pipewire-0").unwrap(),
            Path::new("/run/user/1000/pipewire-0")
        );
        assert_eq!(
            expanded("${RUNTIME}x").unwrap(),
            Path::new("/run/user/1000x")
        );
        assert_eq!(
            expanded("/$NON_UTF8").unwrap(),
            Path::new(OsStr::from_bytes(b"/caf\xe9"))
        );
    }

    #[test]
    fn empty_path_is_an_error() {
        assert!(expanded("").is_err());
        assert!(expanded("$EMPTY").is_err());
    }

    #[test]
    fn missing_directory_has_no_mounts() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(mounts_in(&dir.path().join("missing")).unwrap(), []);
    }

    #[test]
    fn mounts_from_config_toml() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "config.toml",
            r#"
            [mounts]
            "~/ro" = "ro"
            "rw" = "rw"
            "/dev/dri" = "dev"
            "#,
        );
        let file = dir.path().join("config.toml");
        assert_eq!(
            mounts_in(dir.path()).unwrap(),
            [
                (
                    "/dev/dri".into(),
                    OrFalse::Entry(BindKind::Device),
                    format!("mounts.\"/dev/dri\" in {}", file.display())
                ),
                (
                    "rw".into(),
                    OrFalse::Entry(BindKind::ReadWrite),
                    format!("mounts.\"rw\" in {}", file.display())
                ),
                (
                    "/home/u/ro".into(),
                    OrFalse::Entry(BindKind::ReadOnly),
                    format!("mounts.\"~/ro\" in {}", file.display())
                ),
            ]
        );
    }

    #[test]
    fn config_toml_comes_before_the_toml_files_in_config_d() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "config.d/a.toml", "mounts.\"/2\" = \"ro\"");
        write(dir.path(), "config.d/b.toml", "mounts.\"/1\" = \"ro\"");
        write(dir.path(), "config.d/c.txt", "mounts.\"/0\" = \"ro\"");
        write(dir.path(), "config.toml", "mounts.\"/3\" = \"ro\"");
        let paths: Vec<_> = mounts_in(dir.path())
            .unwrap()
            .into_iter()
            .map(|(path, _, _)| path)
            .collect();
        assert_eq!(paths, ["/3", "/2", "/1"].map(PathBuf::from));
    }

    #[test]
    fn unknown_key_names_the_file_and_key() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "config.toml", "[mount]\n\"/x\" = \"ro\"\n");
        let message = error(dir.path());
        let file = dir.path().join("config.toml");
        assert!(
            message.starts_with(&format!("{}: ", file.display())),
            "{message}"
        );
        assert!(message.contains("unknown field `mount`"), "{message}");
    }

    #[test]
    fn under_section_applies_in_the_directory_and_inside_it() {
        let (_tmp, root) = tree(&["x/proj/sub", "x/proj-b"]);
        let config = r#"
            mounts."/top" = "ro"
            under."@/x/proj".mounts."/proj" = "ro"
            under."@/missing".mounts."/missing" = "ro"
        "#;
        for (project, paths) in [
            ("@/x/proj", &["/top", "/proj"][..]),
            ("@/x/proj/sub", &["/top", "/proj"]),
            ("@/x/proj-b", &["/top"]),
            ("@/x", &["/top"]),
        ] {
            assert_eq!(mount_paths(&root, config, project), paths, "{project}");
        }
    }

    #[test]
    fn under_sections_are_ordered_from_the_shortest_directory() {
        let (_tmp, root) = tree(&["a/b/c"]);
        let config = r#"
            mounts."/top" = "ro"
            under."@/a/b".mounts."/b" = "ro"
            under."@/a".mounts."/a" = "ro"
            under."@/a/b/c/..".mounts."/b2" = "ro"
        "#;
        assert_eq!(
            mount_paths(&root, config, "@/a/b/c"),
            ["/top", "/a", "/b", "/b2"]
        );
    }

    #[test]
    fn under_section_comes_after_the_top_level_of_every_file() {
        let (_tmp, root) = tree(&["proj"]);
        let dir = tempfile::tempdir().unwrap();
        let config = format!("under.{root:?}.mounts.\"/proj\" = \"ro\"");
        write(dir.path(), "config.toml", &config);
        write(dir.path(), "config.d/a.toml", "mounts.\"/top\" = \"ro\"");
        let paths: Vec<_> = mounts_in_project(dir.path(), &root)
            .unwrap()
            .into_iter()
            .map(|(path, _, _)| path)
            .collect();
        assert_eq!(paths, ["/top", "/proj"].map(PathBuf::from));
    }

    #[test]
    fn under_section_matches_through_a_symlink() {
        let (_tmp, root) = tree(&["real/proj"]);
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();
        let config = r#"under."@/link".mounts."/link" = "ro""#;
        assert_eq!(mount_paths(&root, config, "@/real/proj"), ["/link"]);
    }

    #[test]
    fn path_errors_name_the_file_and_key_as_written() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        for (text, expected) in [
            (
                r#"mounts."$UNSET/x" = "ro""#,
                r#"mounts."$UNSET/x" in @: variable UNSET is not set"#,
            ),
            (
                r#"under."$UNSET".mounts."/x" = "ro""#,
                r#"@: under."$UNSET": variable UNSET is not set"#,
            ),
            (
                r#"under."..".mounts."/x" = "ro""#,
                r#"@: under."..": the path is not absolute"#,
            ),
            (
                r#"under."/home/u/other".mounts."$UNSET" = "ro""#,
                r#"under."/home/u/other".mounts."$UNSET" in @: variable UNSET is not set"#,
            ),
        ] {
            write(dir.path(), "config.toml", text);
            assert_eq!(
                error(dir.path()),
                expected.replace('@', file.to_str().unwrap()),
                "{text}"
            );
        }
    }

    #[test]
    fn under_section_takes_no_under_key() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "config.toml",
            r#"under."/a".under."/b".mounts."/x" = "ro""#,
        );
        let message = error(dir.path());
        assert!(message.contains("unknown field `under`"), "{message}");
    }
}
