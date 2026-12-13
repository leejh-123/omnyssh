//! What the agent may run without asking, and what it must never run at all.
//!
//! The agent types commands into a real interactive shell, which means the policy
//! is the only thing standing between a model's suggestion and the user's server.
//! It is therefore pure, dependency-free and exhaustively unit-tested: the same
//! `classify` call backs the confirmation card, the `Auto` switch and the hard
//! block, so the three can never disagree.
//!
//! Three verdicts:
//! - [`Verdict::Allow`]         — run it (read-only, or the mode is `Auto`)
//! - [`Verdict::NeedsApproval`] — show the command and wait for a human
//! - [`Verdict::Blocked`]       — refuse, whatever the mode: the command destroys
//!   access or data irrecoverably, and "Allow always" must not be able to grant it.

use serde::{Deserialize, Serialize};

/// How much freedom the panel has. Persistent, stored in `ai.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    /// Only commands that cannot change anything run; everything else is refused.
    ReadOnly,
    /// Read-only commands run; anything else asks. The default, and the only mode
    /// that should ship enabled.
    #[default]
    Ask,
    /// Everything except the hard block runs unattended. Opt-in per session.
    Auto,
}

/// The decision for one command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    NeedsApproval,
    Blocked(&'static str),
}

/// Commands that are refused in every mode. Each entry is (needle, why): the
/// needle is matched case-insensitively against the whitespace-collapsed command,
/// so `rm   -rf   /` and `RM -RF /` are the same refusal.
const BLOCKED: &[(&str, &str)] = &[
    ("rm -rf /", "removes the root filesystem"),
    ("rm -rf /*", "removes the root filesystem"),
    ("rm -rf --no-preserve-root", "removes the root filesystem"),
    ("mkfs", "formats a filesystem"),
    (
        "dd if=/dev/zero of=",
        "overwrites a device or file with zeros",
    ),
    (
        "dd if=/dev/urandom of=",
        "overwrites a device or file with random bytes",
    ),
    ("> /dev/sd", "writes raw bytes to a disk device"),
    ("of=/dev/sd", "writes raw bytes to a disk device"),
    (":(){:|:&};:", "fork bomb"),
    ("shutdown", "powers the server off"),
    ("reboot", "restarts the server"),
    ("poweroff", "powers the server off"),
    ("halt", "stops the server"),
    ("init 0", "stops the server"),
    ("init 6", "restarts the server"),
    (
        "chmod -r 777 /",
        "makes the whole filesystem world-writable",
    ),
    ("chown -r / ", "changes ownership of the whole filesystem"),
    ("mv / ", "moves the root filesystem"),
    ("> /etc/passwd", "truncates the account database"),
    ("> /etc/shadow", "truncates the password database"),
    ("> /etc/sudoers", "truncates the sudo policy"),
    ("> ~/.ssh/authorized_keys", "removes every authorized key"),
    (
        ">/root/.ssh/authorized_keys",
        "removes every authorized key",
    ),
    ("userdel", "deletes a user account"),
    ("passwd", "changes a login password"),
    ("visudo", "edits the sudo policy"),
    ("crontab -r", "removes every cron job"),
    ("iptables -f", "flushes the firewall"),
    ("nft flush", "flushes the firewall"),
    ("kill -9 -1", "signals every process"),
    ("chattr +i", "makes a file immutable"),
];

/// First tokens that cannot change state, used to auto-allow in `Ask` mode.
/// Matched against the first word of the command only (with a few two-word forms).
const READ_ONLY: &[&str] = &[
    "ls",
    "cat",
    "head",
    "tail",
    "grep",
    "egrep",
    "zgrep",
    "zcat",
    "wc",
    "stat",
    "file",
    "df",
    "du",
    "free",
    "uptime",
    "whoami",
    "id",
    "groups",
    "uname",
    "echo",
    "pwd",
    "nproc",
    "lscpu",
    "lsblk",
    "vmstat",
    "iostat",
    "journalctl",
    "dmesg",
    "systemctl status",
    "systemctl list-units",
    "systemctl list-unit-files",
    "service status",
    "docker ps",
    "docker images",
    "docker inspect",
    "docker logs",
    "docker version",
    "docker info",
    "podman ps",
    "kubectl get",
    "kubectl describe",
    "ip route",
    "ss",
    "netstat",
    "dig",
    "nslookup",
    "getent",
    "systeminfo",
    "ver",
    "type",
    "which",
    "env",
    "printenv",
];

/// Shell syntax that turns one command into several, or writes a file. A read-only
/// prefix followed by one of these is no longer read-only.
const SHELL_META: &[&str] = &[";", "|", "&", ">", "<", "$(", "`", "\n", "(", ")", "{", "}"];

/// Collapse runs of whitespace and lower-case, so the needles above match through
/// however the model spaced the command.
fn normalize(cmd: &str) -> String {
    cmd.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// The hard block, independent of mode.
fn blocked_reason(normalized: &str) -> Option<&'static str> {
    BLOCKED
        .iter()
        .find(|(needle, _)| normalized.contains(needle))
        .map(|(_, why)| *why)
}

/// True when the command starts with a read-only verb AND contains no shell syntax
/// that could chain, redirect or substitute another one.
pub fn looks_read_only(cmd: &str) -> bool {
    let normalized = normalize(cmd);
    if normalized.is_empty() {
        return false;
    }
    // `sudo` anywhere, and the meta characters, mean it is done being read-only.
    if normalized
        .split_whitespace()
        .any(|w| w == "sudo" || w == "su")
    {
        return false;
    }
    if SHELL_META.iter().any(|meta| normalized.contains(meta)) {
        return false;
    }
    // `find` only reads until `-delete` or `-exec` turns it into a mutator.
    if normalized.starts_with("find ")
        && (normalized.contains(" -delete") || normalized.contains(" -exec"))
    {
        return false;
    }
    READ_ONLY.iter().any(|prefix| {
        normalized == *prefix
            || normalized
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with(' '))
    })
}

/// Decide one command line against the active mode.
pub fn classify(mode: ApprovalMode, cmd: &str) -> Verdict {
    let normalized = normalize(cmd);
    if normalized.is_empty() {
        return Verdict::Blocked("empty command");
    }
    if let Some(why) = blocked_reason(&normalized) {
        return Verdict::Blocked(why);
    }
    let read_only = looks_read_only(cmd);
    match mode {
        ApprovalMode::ReadOnly => {
            if read_only {
                Verdict::Allow
            } else {
                Verdict::Blocked("read-only mode: only inspection commands may run")
            }
        }
        ApprovalMode::Ask => {
            if read_only {
                Verdict::Allow
            } else {
                Verdict::NeedsApproval
            }
        }
        ApprovalMode::Auto => Verdict::Allow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(cmd: &str) -> Verdict {
        classify(ApprovalMode::Ask, cmd)
    }

    #[test]
    fn inspection_commands_run_unattended_in_ask_mode() {
        for cmd in [
            "ls -la /srv",
            "cat /etc/os-release",
            "df -h",
            "docker ps",
            "systemctl status nginx",
            "journalctl -u nginx --since '1 hour ago'",
            "ps aux | head", // contains a pipe -> NOT read-only
        ] {
            let expected = if cmd.contains('|') {
                Verdict::NeedsApproval
            } else {
                Verdict::Allow
            };
            assert_eq!(ask(cmd), expected, "{cmd}");
        }
    }

    #[test]
    fn anything_that_writes_asks() {
        for cmd in [
            "apt-get install -y nginx",
            "systemctl restart nginx",
            "echo hi > /tmp/x",
            "docker rm -f web",
            "mkdir -p /srv/app",
        ] {
            assert_eq!(ask(cmd), Verdict::NeedsApproval, "{cmd}");
        }
    }

    #[test]
    fn sudo_always_needs_a_human() {
        assert_eq!(ask("sudo ls"), Verdict::NeedsApproval);
        assert_eq!(
            ask("sudo -n systemctl restart nginx"),
            Verdict::NeedsApproval
        );
    }

    #[test]
    fn catastrophic_commands_are_blocked_in_every_mode() {
        for cmd in [
            "rm -rf /",
            "rm  -RF   /",
            "sudo rm -rf --no-preserve-root /",
            "mkfs.ext4 /dev/sda1",
            "dd if=/dev/zero of=/dev/sda bs=1M",
            "shutdown -h now",
            "reboot",
            "chmod -R 777 /",
            "echo x > /etc/passwd",
            ":(){:|:&};:",
        ] {
            for mode in [
                ApprovalMode::ReadOnly,
                ApprovalMode::Ask,
                ApprovalMode::Auto,
            ] {
                assert!(
                    matches!(classify(mode, cmd), Verdict::Blocked(_)),
                    "{cmd} in {mode:?}"
                );
            }
        }
    }

    #[test]
    fn auto_runs_everything_not_blocked() {
        assert_eq!(
            classify(ApprovalMode::Auto, "apt-get upgrade -y"),
            Verdict::Allow
        );
        assert!(matches!(
            classify(ApprovalMode::Auto, "rm -rf /"),
            Verdict::Blocked(_)
        ));
    }

    #[test]
    fn read_only_mode_refuses_mutations_but_allows_inspection() {
        assert_eq!(classify(ApprovalMode::ReadOnly, "uptime"), Verdict::Allow);
        assert!(matches!(
            classify(ApprovalMode::ReadOnly, "systemctl restart nginx"),
            Verdict::Blocked(_)
        ));
        // A read-only verb chained with a write is a write.
        assert!(matches!(
            classify(ApprovalMode::ReadOnly, "cat /etc/hosts > /tmp/h"),
            Verdict::Blocked(_)
        ));
    }

    #[test]
    fn empty_command_is_blocked() {
        assert!(matches!(ask("   "), Verdict::Blocked(_)));
    }

    #[test]
    fn read_only_prefix_must_be_a_whole_word() {
        // "lsblk" is in the list; "lsfoo" is not a read-only verb at all.
        assert!(looks_read_only("lsblk"));
        assert!(!looks_read_only("lsfoo -la"));
        // "docker psql" is not "docker ps".
        assert!(!looks_read_only("docker psql"));
    }
}
