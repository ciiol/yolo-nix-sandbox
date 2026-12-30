use std::ffi::OsString;
use std::path::PathBuf;

use clap::{Parser, Subcommand};

use crate::definitions::{Definition, Definitions, OrFalse};
use crate::mounts::BindKind;

#[derive(Debug, Parser)]
#[command(
    name = "yolo",
    version,
    about = "Run commands in a sandboxed environment"
)]
pub struct Cli {
    /// Mount a host path read-only
    #[arg(long, value_name = "PATH")]
    pub ro: Vec<PathBuf>,

    /// Mount a host path read-write
    #[arg(long, value_name = "PATH")]
    pub rw: Vec<PathBuf>,

    /// Mount a host path read-write with device access
    #[arg(long, value_name = "PATH")]
    pub dev: Vec<PathBuf>,

    #[command(subcommand)]
    pub command: Command,
}

impl Cli {
    /// Of several flags for one path, the most restricted has the highest
    /// priority.
    pub fn mounts(&self) -> Definitions<PathBuf, BindKind> {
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

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run an arbitrary command in the sandbox
    Run {
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    /// Run Claude with --dangerously-skip-permissions
    #[command(disable_help_flag = true)]
    Claude {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    /// Run Codex with --yolo
    #[command(disable_help_flag = true)]
    Codex {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    /// Run Ralphex
    #[command(disable_help_flag = true)]
    Ralphex {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    /// Run pi-coding-agent
    #[command(disable_help_flag = true)]
    Pi {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
}

impl Command {
    pub fn resolve(self) -> Vec<OsString> {
        match self {
            Command::Run { args } => args,
            Command::Claude { args } => {
                let mut resolved = vec!["claude".into(), "--dangerously-skip-permissions".into()];
                resolved.extend(args);
                resolved
            }
            Command::Codex { args } => {
                let mut resolved = vec!["codex".into(), "--yolo".into()];
                resolved.extend(args);
                resolved
            }
            Command::Ralphex { args } => {
                let mut resolved = vec!["ralphex".into()];
                resolved.extend(args);
                resolved
            }
            Command::Pi { args } => {
                let mut resolved = vec!["pi".into()];
                resolved.extend(args);
                resolved
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::error::ErrorKind;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(args)
    }

    type Mounts = Vec<(OrFalse<BindKind>, PathBuf)>;

    fn parse_mounts(args: &[&str]) -> Result<(Cli, Mounts), clap::Error> {
        let cli = parse(args)?;
        let mounts = cli
            .mounts()
            .into_iter()
            .map(|(path, definition)| (definition.entry, path))
            .collect();
        Ok((cli, mounts))
    }

    fn mounts(args: &[&str]) -> Mounts {
        parse_mounts(args).unwrap().1
    }

    fn mount(kind: BindKind, path: &str) -> (OrFalse<BindKind>, PathBuf) {
        (OrFalse::Entry(kind), PathBuf::from(path))
    }

    #[test]
    fn no_mount_flags_gives_empty_list() {
        assert_eq!(mounts(&["yolo", "run", "ls"]), vec![]);
        assert_eq!(mounts(&["yolo", "claude"]), vec![]);
    }

    #[test]
    fn each_mount_flag_parses_before_subcommand() {
        for (flag, kind) in [
            ("--ro", BindKind::ReadOnly),
            ("--rw", BindKind::ReadWrite),
            ("--dev", BindKind::Device),
        ] {
            let (cli, list) = parse_mounts(&["yolo", flag, "x", "run", "ls"]).unwrap();
            assert_eq!(list, vec![mount(kind, "x")], "flag {flag}");
            assert_eq!(cli.command.resolve(), vec!["ls"], "flag {flag}");

            let (cli, list) = parse_mounts(&["yolo", flag, "x", "claude"]).unwrap();
            assert_eq!(list, vec![mount(kind, "x")], "flag {flag}");
            assert_eq!(
                cli.command.resolve(),
                vec!["claude", "--dangerously-skip-permissions"],
                "flag {flag}"
            );
        }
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
            .mounts()
            .into_iter()
            .map(|(_, definition)| definition.name)
            .collect();
        assert_eq!(names, ["--dev /c", "--rw b", "--ro ../a"]);
    }

    #[test]
    fn usage_examples_parse() {
        let (cli, list) = parse_mounts(&["yolo", "--ro", "../nixpkgs", "claude"]).unwrap();
        assert_eq!(list, vec![mount(BindKind::ReadOnly, "../nixpkgs")]);
        assert_eq!(
            cli.command.resolve(),
            vec!["claude", "--dangerously-skip-permissions"]
        );

        let (cli, list) = parse_mounts(&["yolo", "--rw", "../main-repo/.git", "claude"]).unwrap();
        assert_eq!(list, vec![mount(BindKind::ReadWrite, "../main-repo/.git")]);
        assert_eq!(
            cli.command.resolve(),
            vec!["claude", "--dangerously-skip-permissions"]
        );

        let (cli, list) = parse_mounts(&[
            "yolo",
            "--rw",
            "/run/user/1000/pipewire-0",
            "run",
            "pw-play",
            "x.wav",
        ])
        .unwrap();
        assert_eq!(
            list,
            vec![mount(BindKind::ReadWrite, "/run/user/1000/pipewire-0")]
        );
        assert_eq!(cli.command.resolve(), vec!["pw-play", "x.wav"]);

        let (cli, list) = parse_mounts(&[
            "yolo",
            "--dev",
            "/dev/dri",
            "--ro",
            "/run/opengl-driver",
            "run",
            "vulkaninfo",
        ])
        .unwrap();
        assert_eq!(
            list,
            vec![
                mount(BindKind::Device, "/dev/dri"),
                mount(BindKind::ReadOnly, "/run/opengl-driver"),
            ]
        );
        assert_eq!(cli.command.resolve(), vec!["vulkaninfo"]);
    }

    #[test]
    fn mount_flags_after_subcommand_stay_in_command() {
        let (cli, list) = parse_mounts(&["yolo", "claude", "--ro", "x"]).unwrap();
        assert_eq!(list, vec![]);
        assert_eq!(
            cli.command.resolve(),
            vec!["claude", "--dangerously-skip-permissions", "--ro", "x"]
        );

        let (cli, list) = parse_mounts(&["yolo", "run", "ls", "--rw", "x"]).unwrap();
        assert_eq!(list, vec![]);
        assert_eq!(cli.command.resolve(), vec!["ls", "--rw", "x"]);
    }

    #[test]
    fn mount_flag_without_value_errors() {
        let err = parse_mounts(&["yolo", "--ro"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidValue);
    }

    #[test]
    fn mount_flag_with_empty_path_errors() {
        let err = parse_mounts(&["yolo", "--rw", "", "run", "ls"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidValue);
    }

    #[test]
    fn mount_flags_without_subcommand_error() {
        let err = parse_mounts(&["yolo", "--ro", "x"]).unwrap_err();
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
        let resolved = cli.command.resolve();
        assert_eq!(resolved, vec!["bash", "-c", "echo hi"]);
    }

    #[test]
    fn run_keeps_non_utf8_args() {
        let arg = OsStr::from_bytes(b"caf\xe9");
        let cli =
            Cli::try_parse_from([OsStr::new("yolo"), OsStr::new("run"), OsStr::new("ls"), arg])
                .unwrap();
        assert_eq!(cli.command.resolve(), [OsStr::new("ls"), arg]);
    }

    #[test]
    fn claude_no_args() {
        let cli = parse(&["yolo", "claude"]).unwrap();
        let resolved = cli.command.resolve();
        assert_eq!(resolved, vec!["claude", "--dangerously-skip-permissions"]);
    }

    #[test]
    fn claude_with_args() {
        let cli = parse(&["yolo", "claude", "--model", "opus"]).unwrap();
        let resolved = cli.command.resolve();
        assert_eq!(
            resolved,
            vec![
                "claude",
                "--dangerously-skip-permissions",
                "--model",
                "opus"
            ]
        );
    }

    #[test]
    fn codex_no_args() {
        let cli = parse(&["yolo", "codex"]).unwrap();
        let resolved = cli.command.resolve();
        assert_eq!(resolved, vec!["codex", "--yolo"]);
    }

    #[test]
    fn codex_with_args() {
        let cli = parse(&["yolo", "codex", "prompt"]).unwrap();
        let resolved = cli.command.resolve();
        assert_eq!(resolved, vec!["codex", "--yolo", "prompt"]);
    }

    #[test]
    fn ralphex_no_args() {
        let cli = parse(&["yolo", "ralphex"]).unwrap();
        let resolved = cli.command.resolve();
        assert_eq!(resolved, vec!["ralphex"]);
    }

    #[test]
    fn ralphex_with_args() {
        let cli = parse(&["yolo", "ralphex", "--plan", "foo"]).unwrap();
        let resolved = cli.command.resolve();
        assert_eq!(resolved, vec!["ralphex", "--plan", "foo"]);
    }

    #[test]
    fn pi_no_args() {
        let cli = parse(&["yolo", "pi"]).unwrap();
        let resolved = cli.command.resolve();
        assert_eq!(resolved, vec!["pi"]);
    }

    #[test]
    fn pi_with_args() {
        let cli = parse(&["yolo", "pi", "--model", "foo"]).unwrap();
        let resolved = cli.command.resolve();
        assert_eq!(resolved, vec!["pi", "--model", "foo"]);
    }

    #[test]
    fn passthrough_subcommands_forward_help_flag() {
        // `--help` must reach the wrapped tool, not be intercepted by clap's
        // generated help for the subcommand.
        for (sub, expected) in [
            (
                "claude",
                vec!["claude", "--dangerously-skip-permissions", "--help"],
            ),
            ("codex", vec!["codex", "--yolo", "--help"]),
            ("ralphex", vec!["ralphex", "--help"]),
            ("pi", vec!["pi", "--help"]),
        ] {
            let cli = parse(&["yolo", sub, "--help"]).unwrap();
            assert_eq!(cli.command.resolve(), expected, "subcommand {sub}");
        }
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
    fn help_flag() {
        let err = parse(&["yolo", "--help"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::DisplayHelp);
    }
}
