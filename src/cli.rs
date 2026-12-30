use std::ffi::OsString;
use std::path::PathBuf;

use clap::{Arg, ArgAction, ArgMatches, Args, Command, FromArgMatches, value_parser};

use crate::commands::{Commands, RUN};
use crate::definitions::{Definition, Definitions, OrFalse};
use crate::mounts::BindKind;

#[derive(Debug, Args)]
pub struct MountFlags {
    /// Mount a host path read-only
    #[arg(long, value_name = "PATH")]
    pub ro: Vec<PathBuf>,

    /// Mount a host path read-write
    #[arg(long, value_name = "PATH")]
    pub rw: Vec<PathBuf>,

    /// Mount a host path read-write with device access
    #[arg(long, value_name = "PATH")]
    pub dev: Vec<PathBuf>,
}

impl MountFlags {
    /// Of several flags for one path, the most restricted has the highest
    /// priority.
    fn mounts(&self) -> Definitions<PathBuf, BindKind> {
        let definitions = |kind: BindKind, flag: &str, paths: &[PathBuf]| -> Vec<_> {
            paths
                .iter()
                .map(|path| {
                    let definition = Definition {
                        entry: OrFalse::Entry(kind),
                        name: format!("{flag} {}", path.display()),
                    };
                    (path.clone(), definition)
                })
                .collect()
        };
        [
            definitions(BindKind::Device, "--dev", &self.dev),
            definitions(BindKind::ReadWrite, "--rw", &self.rw),
            definitions(BindKind::ReadOnly, "--ro", &self.ro),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

#[derive(Debug)]
pub struct Cli {
    pub mounts: Definitions<PathBuf, BindKind>,
    pub command: Vec<OsString>,
}

impl Cli {
    /// Parses the process's arguments. Exits on an error and after `--help`
    /// or `--version`.
    pub fn parse(commands: &Commands) -> Self {
        Self::from_matches(&command(commands).get_matches(), commands)
            .unwrap_or_else(|error| error.exit())
    }

    fn from_matches(matches: &ArgMatches, commands: &Commands) -> Result<Self, clap::Error> {
        let mounts = MountFlags::from_arg_matches(matches)?.mounts();
        let (name, matches) = matches.subcommand().expect("clap requires a subcommand");
        let mut command = commands.get(name).cloned().unwrap_or_default();
        command.extend(matches.get_many(ARGS).into_iter().flatten().cloned());
        Ok(Self { mounts, command })
    }
}

const ARGS: &str = "args";

fn command(commands: &Commands) -> Command {
    let args = || {
        Arg::new(ARGS)
            .action(ArgAction::Append)
            .value_parser(value_parser!(OsString))
            .value_name("ARGS")
            .num_args(1..)
            .trailing_var_arg(true)
            .allow_hyphen_values(true)
    };
    let command = Command::new("yolo")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Run commands in a sandboxed environment")
        .subcommand_required(true)
        .arg_required_else_help(true)
        .subcommand(
            Command::new(RUN)
                .about("Run an arbitrary command in the sandbox")
                .arg(args().required(true)),
        )
        .subcommands(commands.iter().map(|(name, argv)| {
            Command::new(name.clone())
                .about(format!("Run `{}`", argv.join(" ".as_ref()).display()))
                .disable_help_flag(true)
                .arg(args())
        }));
    MountFlags::augment_args(command)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::error::ErrorKind;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    fn commands() -> Commands {
        [("tool".into(), vec!["tool-bin".into(), "--flag".into()])].into()
    }

    fn try_parse<T: Into<OsString> + Clone>(
        args: impl IntoIterator<Item = T>,
    ) -> Result<Cli, clap::Error> {
        let commands = commands();
        Cli::from_matches(&command(&commands).try_get_matches_from(args)?, &commands)
    }

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        try_parse(args)
    }

    fn mounts(args: &[&str]) -> Vec<(OrFalse<BindKind>, PathBuf)> {
        parse(args)
            .unwrap()
            .mounts
            .into_iter()
            .map(|(path, definition)| (definition.entry, path))
            .collect()
    }

    fn mount(kind: BindKind, path: &str) -> (OrFalse<BindKind>, PathBuf) {
        (OrFalse::Entry(kind), PathBuf::from(path))
    }

    #[test]
    fn no_mount_flags_gives_empty_list() {
        assert_eq!(mounts(&["yolo", "run", "ls"]), []);
    }

    #[test]
    fn mounts_list_every_value_from_the_least_restricted_flag_to_the_most() {
        let list = mounts(&[
            "yolo", "--rw", "a", "--ro", "b", "--dev", "c", "--ro", "d", "--rw", "e", "run", "ls",
        ]);
        assert_eq!(
            list,
            vec![
                mount(BindKind::Device, "c"),
                mount(BindKind::ReadWrite, "a"),
                mount(BindKind::ReadWrite, "e"),
                mount(BindKind::ReadOnly, "b"),
                mount(BindKind::ReadOnly, "d"),
            ]
        );
    }

    #[test]
    fn mounts_are_named_by_flag_and_path_as_typed() {
        let cli = parse(&[
            "yolo", "--ro", "../a", "--rw", "b", "--dev", "/c", "run", "ls",
        ])
        .unwrap();
        let names: Vec<_> = cli
            .mounts
            .into_iter()
            .map(|(_, definition)| definition.name)
            .collect();
        assert_eq!(names, ["--dev /c", "--rw b", "--ro ../a"]);
    }

    #[test]
    fn mount_flags_apply_only_before_the_subcommand() {
        for (args, command) in [
            (
                ["yolo", "--ro", "x", "tool", "--rw", "y"],
                &["tool-bin", "--flag", "--rw", "y"][..],
            ),
            (["yolo", "--ro", "x", "run", "ls", "--rw"], &["ls", "--rw"]),
        ] {
            assert_eq!(mounts(&args), [mount(BindKind::ReadOnly, "x")]);
            assert_eq!(parse(&args).unwrap().command, command);
        }
    }

    #[test]
    fn mount_flag_without_value_errors() {
        let err = parse(&["yolo", "--ro"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidValue);
    }

    #[test]
    fn mount_flag_with_empty_path_errors() {
        let err = parse(&["yolo", "--rw", "", "run", "ls"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidValue);
    }

    #[test]
    fn mount_flags_without_subcommand_error() {
        let err = parse(&["yolo", "--ro", "x"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::MissingSubcommand);
    }

    #[test]
    fn run_requires_args() {
        let err = parse(&["yolo", "run"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);
    }

    #[test]
    fn run_with_command() {
        let cli = parse(&["yolo", "run", "bash", "-c", "echo hi"]).unwrap();
        assert_eq!(cli.command, ["bash", "-c", "echo hi"]);
    }

    #[test]
    fn run_keeps_non_utf8_args() {
        let arg = OsStr::from_bytes(b"caf\xe9");
        let cli = try_parse([OsStr::new("yolo"), OsStr::new("run"), OsStr::new("ls"), arg]);
        assert_eq!(cli.unwrap().command, [OsStr::new("ls"), arg]);
    }

    #[test]
    fn configured_command_puts_its_arguments_first() {
        let cli = parse(&["yolo", "tool"]).unwrap();
        assert_eq!(cli.command, ["tool-bin", "--flag"]);
        let cli = parse(&["yolo", "tool", "--model", "x"]).unwrap();
        assert_eq!(cli.command, ["tool-bin", "--flag", "--model", "x"]);
    }

    #[test]
    fn configured_command_receives_the_help_flag() {
        let cli = parse(&["yolo", "tool", "--help"]).unwrap();
        assert_eq!(cli.command, ["tool-bin", "--flag", "--help"]);
    }

    #[test]
    fn unknown_subcommand_errors() {
        let err = parse(&["yolo", "unknown"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidSubcommand);
    }

    #[test]
    fn no_subcommand_errors() {
        let err = parse(&["yolo"]).unwrap_err();
        assert_eq!(
            err.kind(),
            ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
        );
    }

    #[test]
    fn help_lists_configured_commands() {
        let err = parse(&["yolo", "--help"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::DisplayHelp);
        let help = err.to_string();
        assert!(help.contains("Run `tool-bin --flag`"), "{help}");
    }
}
