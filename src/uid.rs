use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use nix::unistd::{User, getgid, getuid};

#[derive(Debug, Clone)]
pub struct SubIdRange {
    pub start: u32,
    pub count: u32,
}

#[derive(Debug, Clone)]
pub struct WideUidConfig {
    pub uid_range: SubIdRange,
    pub gid_range: SubIdRange,
}

pub fn get_subid_range(path: &Path, user: &str) -> Option<SubIdRange> {
    find_subid_range(&fs::read_to_string(path).ok()?, user)
}

/// Return the range for `user` in subuid/subgid file contents.
/// Last matching entry wins.
fn find_subid_range(contents: &str, user: &str) -> Option<SubIdRange> {
    contents
        .lines()
        .rev()
        .find_map(|line| parse_subid_line(line, user))
}

fn parse_subid_line(line: &str, user: &str) -> Option<SubIdRange> {
    let parts: Vec<&str> = line.split(':').collect();
    let [name, start, count] = parts[..] else {
        return None;
    };
    if name != user {
        return None;
    }
    Some(SubIdRange {
        start: start.parse().ok()?,
        count: count.parse().ok()?,
    })
}

fn command_exists(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| {
            let candidate = dir.join(name);
            candidate.is_file()
                && candidate
                    .metadata()
                    .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
        })
    })
}

fn is_valid_wide_uid(uid: u32, gid: u32, uid_range: &SubIdRange, gid_range: &SubIdRange) -> bool {
    uid >= 2 && gid >= 2 && uid < uid_range.count && gid < gid_range.count
}

/// Check if the host supports wide UID mapping for user namespaces.
pub fn detect_wide_uid_support() -> Option<WideUidConfig> {
    let uid = getuid().as_raw();
    let gid = getgid().as_raw();
    let user = User::from_uid(nix::unistd::Uid::from_raw(uid)).ok()??;

    let subuid_path = Path::new("/etc/subuid");
    let subgid_path = Path::new("/etc/subgid");

    if !subuid_path.is_file() || !subgid_path.is_file() {
        return None;
    }

    if !command_exists("newuidmap") || !command_exists("newgidmap") {
        return None;
    }

    let uid_range = get_subid_range(subuid_path, &user.name)?;
    let gid_range = get_subid_range(subgid_path, &user.name)?;

    if !is_valid_wide_uid(uid, gid, &uid_range, &gid_range) {
        return None;
    }

    Some(WideUidConfig {
        uid_range,
        gid_range,
    })
}

pub fn remove_dir_all_command(dir: &Path, wide_uid: Option<&WideUidConfig>) -> Command {
    let map = |range: &SubIdRange| format!("1:{}:{}", range.start, range.count);
    let mut cmd = Command::new("unshare");
    cmd.arg("--map-root-user");
    if let Some(config) = wide_uid {
        cmd.args(["--map-users", &map(&config.uid_range)])
            .args(["--map-groups", &map(&config.gid_range)]);
    }
    cmd.args(["--", "rm", "-rf", "--"]).arg(dir);
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_subid_range_valid() {
        let range = find_subid_range("alice:100000:65536\n", "alice").unwrap();
        assert_eq!(range.start, 100_000);
        assert_eq!(range.count, 65536);
    }

    #[test]
    fn find_subid_range_missing_user() {
        assert!(find_subid_range("alice:100000:65536\n", "bob").is_none());
    }

    #[test]
    fn find_subid_range_malformed_lines() {
        let contents = "badline\n\
                        alice:notanumber:65536\n\
                        bob:100000:notanumber\n\
                        carol:200000:65536\n";

        assert!(find_subid_range(contents, "alice").is_none());
        assert!(find_subid_range(contents, "bob").is_none());
        let range = find_subid_range(contents, "carol").unwrap();
        assert_eq!(range.start, 200_000);
        assert_eq!(range.count, 65536);
    }

    #[test]
    fn find_subid_range_last_match_wins() {
        let contents = "alice:100000:65536\n\
                        alice:200000:32768\n";
        let range = find_subid_range(contents, "alice").unwrap();
        assert_eq!(range.start, 200_000);
        assert_eq!(range.count, 32768);
    }

    #[test]
    fn find_subid_range_empty() {
        assert!(find_subid_range("", "alice").is_none());
    }

    #[test]
    fn valid_wide_uid_typical() {
        let uid_range = SubIdRange {
            start: 100_000,
            count: 65536,
        };
        let gid_range = SubIdRange {
            start: 100_000,
            count: 65536,
        };
        assert!(is_valid_wide_uid(1000, 1000, &uid_range, &gid_range));
    }

    #[test]
    fn valid_wide_uid_boundary_uid_2() {
        let uid_range = SubIdRange {
            start: 100_000,
            count: 65536,
        };
        let gid_range = SubIdRange {
            start: 100_000,
            count: 65536,
        };
        assert!(is_valid_wide_uid(2, 2, &uid_range, &gid_range));
    }

    #[test]
    fn invalid_wide_uid_uid_below_2() {
        let uid_range = SubIdRange {
            start: 100_000,
            count: 65536,
        };
        let gid_range = SubIdRange {
            start: 100_000,
            count: 65536,
        };
        assert!(!is_valid_wide_uid(1, 1000, &uid_range, &gid_range));
        assert!(!is_valid_wide_uid(0, 1000, &uid_range, &gid_range));
    }

    #[test]
    fn invalid_wide_uid_gid_below_2() {
        let uid_range = SubIdRange {
            start: 100_000,
            count: 65536,
        };
        let gid_range = SubIdRange {
            start: 100_000,
            count: 65536,
        };
        assert!(!is_valid_wide_uid(1000, 1, &uid_range, &gid_range));
        assert!(!is_valid_wide_uid(1000, 0, &uid_range, &gid_range));
    }

    #[test]
    fn invalid_wide_uid_uid_ge_count() {
        let uid_range = SubIdRange {
            start: 100_000,
            count: 1000,
        };
        let gid_range = SubIdRange {
            start: 100_000,
            count: 65536,
        };
        // uid == count
        assert!(!is_valid_wide_uid(1000, 500, &uid_range, &gid_range));
        // uid > count
        assert!(!is_valid_wide_uid(1001, 500, &uid_range, &gid_range));
    }

    #[test]
    fn invalid_wide_uid_gid_ge_count() {
        let uid_range = SubIdRange {
            start: 100_000,
            count: 65536,
        };
        let gid_range = SubIdRange {
            start: 100_000,
            count: 500,
        };
        // gid == count
        assert!(!is_valid_wide_uid(1000, 500, &uid_range, &gid_range));
        // gid > count
        assert!(!is_valid_wide_uid(1000, 501, &uid_range, &gid_range));
    }
}
