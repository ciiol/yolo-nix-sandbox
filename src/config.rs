use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

use crate::mounts::{BindKind, MountRequest};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    #[serde(default)]
    mounts: BTreeMap<String, BindKind>,
    #[serde(default)]
    under: BTreeMap<String, Section>,
}

/// The settings of an `under."<dir>"` section.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Section {
    #[serde(default)]
    mounts: BTreeMap<String, BindKind>,
}

#[derive(Debug)]
struct File {
    path: PathBuf,
    settings: Settings,
}

/// The settings of every file in the config directory.
#[derive(Debug)]
pub struct Config {
    files: Vec<File>,
}

impl Config {
    /// Reads `config.toml` and `config.d/*.toml` in `dir`. A missing file or
    /// directory holds no settings.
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
            let settings = toml::from_str(&text).with_context(|| path.display().to_string())?;
            files.push(File { path, settings });
        }
        Ok(Self { files })
    }

    /// The mount layers that apply in the project directory `project`, from
    /// lowest to highest: the top level, then one layer per `under` directory
    /// that contains `project`, from the shortest directory to the longest.
    ///
    /// `project` must have no symlinks in it. `var` looks up the variables
    /// that the paths refer to.
    pub fn mount_layers(
        &self,
        home: &Path,
        project: &Path,
        var: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Vec<Vec<MountRequest>>> {
        let mut top = Vec::new();
        let mut under: BTreeMap<PathBuf, Vec<MountRequest>> = BTreeMap::new();
        for file in &self.files {
            let settings = &file.settings;
            top.extend(requests(&file.path, "", &settings.mounts, home, &var)?);
            for (key, section) in &settings.under {
                let prefix = format!("under.{key:?}.");
                let requests = requests(&file.path, &prefix, &section.mounts, home, &var)?;
                let dir = expand(key, home, &var)
                    .and_then(|dir| {
                        if !dir.is_absolute() {
                            bail!("the path is not absolute");
                        }
                        real_dir(&dir)
                    })
                    .with_context(|| format!("{}: under.{key:?}", file.path.display()))?;
                if let Some(dir) = dir.filter(|dir| project.starts_with(dir)) {
                    under.entry(dir).or_default().extend(requests);
                }
            }
        }
        // Every directory in `under` contains `project`, so `Path` order,
        // which compares component by component, is shortest first.
        Ok(std::iter::once(top).chain(under.into_values()).collect())
    }
}

/// The requests of one `mounts` table, with `prefix` before `mounts` in
/// their names.
fn requests(
    file: &Path,
    prefix: &str,
    mounts: &BTreeMap<String, BindKind>,
    home: &Path,
    var: impl Fn(&str) -> Option<OsString>,
) -> Result<Vec<MountRequest>> {
    mounts
        .iter()
        .map(|(key, &kind)| {
            let name = format!("{prefix}mounts.{key:?}");
            let path =
                expand(key, home, &var).with_context(|| format!("{}: {name}", file.display()))?;
            Ok(MountRequest {
                kind,
                path,
                name: format!("{name} in {}", file.display()),
            })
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

    type Layer = Vec<(PathBuf, BindKind, String)>;

    /// The requests in each layer, sorted, since a layer has no order.
    fn layers_in(dir: &Path, project: &Path) -> Result<Vec<Layer>> {
        Ok(Config::load(dir)?
            .mount_layers(Path::new(HOME), project, var)?
            .into_iter()
            .map(|layer| {
                let mut layer: Layer = layer
                    .into_iter()
                    .map(|request| (request.path, request.kind, request.name))
                    .collect();
                layer.sort();
                layer
            })
            .collect())
    }

    fn mounts_in(dir: &Path) -> Result<Layer> {
        let [top] = layers_in(dir, Path::new("/home/u/project"))?
            .try_into()
            .unwrap();
        Ok(top)
    }

    /// The paths in each layer that applies in `project`, with `root` in the
    /// config and in `project` written as `@`.
    fn layer_paths(root: &Path, config: &str, project: &str) -> Vec<Vec<String>> {
        let root = root.to_str().unwrap();
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "config.toml", &config.replace('@', root));
        layers_in(dir.path(), Path::new(&project.replace('@', root)))
            .unwrap()
            .into_iter()
            .map(|layer| {
                layer
                    .into_iter()
                    .map(|(path, _, _)| path.to_str().unwrap().replace(root, "@"))
                    .collect()
            })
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
                    BindKind::Device,
                    format!("mounts.\"/dev/dri\" in {}", file.display())
                ),
                (
                    "/home/u/ro".into(),
                    BindKind::ReadOnly,
                    format!("mounts.\"~/ro\" in {}", file.display())
                ),
                (
                    "rw".into(),
                    BindKind::ReadWrite,
                    format!("mounts.\"rw\" in {}", file.display())
                ),
            ]
        );
    }

    #[test]
    fn mounts_from_every_toml_file_in_config_d() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "config.d/a.toml", "mounts.\"/a\" = \"ro\"");
        write(dir.path(), "config.d/b.toml", "mounts.\"/b\" = \"rw\"");
        write(dir.path(), "config.d/c.txt", "mounts.\"/c\" = \"rw\"");
        let paths: Vec<_> = mounts_in(dir.path())
            .unwrap()
            .into_iter()
            .map(|(path, kind, _)| (path, kind))
            .collect();
        assert_eq!(
            paths,
            [
                ("/a".into(), BindKind::ReadOnly),
                ("/b".into(), BindKind::ReadWrite)
            ]
        );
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
        for (project, layers) in [
            ("@/x/proj", &[&["/top"][..], &["/proj"]][..]),
            ("@/x/proj/sub", &[&["/top"], &["/proj"]]),
            ("@/x/proj-b", &[&["/top"]]),
            ("@/x", &[&["/top"]]),
        ] {
            assert_eq!(layer_paths(&root, config, project), layers, "{project}");
        }
    }

    #[test]
    fn under_sections_are_layered_from_the_shortest_directory() {
        let (_tmp, root) = tree(&["a/b/c"]);
        let config = r#"
            mounts."/top" = "ro"
            under."@/a/b".mounts."/b" = "ro"
            under."@/a".mounts."/a" = "ro"
            under."@/a/b/c/..".mounts."/b2" = "ro"
        "#;
        assert_eq!(
            layer_paths(&root, config, "@/a/b/c"),
            [&["/top"][..], &["/a"], &["/b", "/b2"]]
        );
    }

    #[test]
    fn under_section_matches_through_a_symlink() {
        let (_tmp, root) = tree(&["real/proj"]);
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();
        let config = r#"under."@/link".mounts."/link" = "ro""#;
        assert_eq!(
            layer_paths(&root, config, "@/real/proj"),
            [&[][..], &["/link"]]
        );
    }

    #[test]
    fn path_errors_name_the_file_and_key_as_written() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        for (text, expected) in [
            (
                r#"mounts."$UNSET/x" = "ro""#,
                r#"mounts."$UNSET/x": variable UNSET is not set"#,
            ),
            (
                r#"under."$UNSET".mounts."/x" = "ro""#,
                r#"under."$UNSET": variable UNSET is not set"#,
            ),
            (
                r#"under."..".mounts."/x" = "ro""#,
                r#"under."..": the path is not absolute"#,
            ),
            (
                r#"under."/home/u/other".mounts."$UNSET" = "ro""#,
                r#"under."/home/u/other".mounts."$UNSET": variable UNSET is not set"#,
            ),
        ] {
            write(dir.path(), "config.toml", text);
            assert_eq!(
                error(dir.path()),
                format!("{}: {expected}", file.display()),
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
