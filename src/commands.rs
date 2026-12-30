use std::collections::BTreeMap;
use std::ffi::OsString;

use anyhow::{Result, bail};

use crate::definitions::{self, Definition, Definitions};

pub const RUN: &str = "run";

/// `help` comes from clap.
const BUILT_IN: [&str; 2] = [RUN, "help"];

/// The argv of each configured command, without the arguments that the user
/// passes to it.
pub type Commands = BTreeMap<String, Vec<OsString>>;

pub fn resolve(definitions: Definitions<String, Vec<String>>) -> Result<Commands> {
    definitions::resolve(definitions)
        .into_iter()
        .map(|(command, Definition { entry: argv, name })| {
            if BUILT_IN.contains(&command.as_str()) {
                bail!("{name}: `{command}` is a built-in command");
            }
            if argv.is_empty() {
                bail!("{name} is empty");
            }
            Ok((command, argv.into_iter().map(OsString::from).collect()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definitions::OrFalse;

    fn resolve_one(command: &str, argv: &[&str]) -> Result<Commands> {
        let argv = argv.iter().map(ToString::to_string).collect();
        let entry = OrFalse::Entry(argv);
        let name = format!("commands.{command:?}");
        resolve(vec![(command.into(), Definition { entry, name })])
    }

    #[test]
    fn empty_argv_is_an_error() {
        assert_eq!(
            resolve_one("x", &[]).unwrap_err().to_string(),
            "commands.\"x\" is empty"
        );
    }

    #[test]
    fn built_in_commands_cannot_be_redefined() {
        for command in ["run", "help"] {
            assert!(resolve_one(command, &["x"]).is_err(), "{command}");
        }
    }
}
