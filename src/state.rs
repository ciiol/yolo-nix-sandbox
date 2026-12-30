use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::definitions::{Definition, Definitions};
use crate::mounts::{self, BindKind, Mount};

#[derive(Debug)]
pub struct State {
    path: PathBuf,
    source: PathBuf,
    name: String,
}

impl State {
    pub fn create(&self, data_dir: &Path) -> Result<()> {
        let source = data_dir.join(&self.source);
        fs::create_dir_all(&source)
            .with_context(|| format!("{}: failed to create {}", self.name, source.display()))
    }

    pub fn into_mount(self, data_dir: &Path) -> Mount {
        Mount::bind(BindKind::ReadWrite, data_dir.join(self.source), self.path).named(self.name)
    }
}

pub fn resolve(cwd: &Path, definitions: Definitions<PathBuf, PathBuf>) -> Result<Vec<State>> {
    mounts::resolve_paths(cwd, definitions)
        .into_iter()
        .map(|(path, definition)| {
            let Definition {
                entry: source,
                name,
            } = definition;
            if !is_below_data_dir(&source) {
                bail!(
                    "{name}: {:?} must be a relative path below yolo's data directory, \
                     without `.` or `..`",
                    source.display()
                );
            }
            Ok(State { path, source, name })
        })
        .collect()
}

fn is_below_data_dir(source: &Path) -> bool {
    !source.as_os_str().is_empty()
        && source
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definitions::OrFalse;

    #[test]
    fn source_outside_the_data_dir_is_an_error() {
        for source in ["/etc", "../x", "a/../../x", ""] {
            let entry = OrFalse::Entry(source.into());
            let name = String::new();
            let definitions = vec![("/x".into(), Definition { entry, name })];
            assert!(resolve(Path::new("/"), definitions).is_err(), "{source:?}");
        }
    }
}
