//! Running one command inside the user's interactive shell, and knowing when it
//! finished.
//!
//! Plan A of the agent design: no second connection, no shadow session — the
//! command is typed into the terminal the user is looking at, so its output, its
//! `cd`, its exported variables and any `sudo` already unlocked all behave exactly
//! as if the user typed it. The price is that a shell prints no machine-readable
//! "done": there is only a prompt. So every command is closed out with a random
//! end marker, and the captured stream is cut at the marker, keeping the text
//! before it and the exit status after it.
//!
//! Everything here is pure text handling, unit-tested without a terminal.
//!
//! Wire format sent to the shell (one line, ended with `\r`):
//!
//! ```text
//! <command>
//! printf '\n__OMNY_END_<nonce>__%d\n' "$?"
//! ```
//!
//! The marker line is echoed back by the terminal before it runs, which is why
//! [`extract`] searches from the **end**: the last occurrence is the real one.

/// The marker token for one call. The nonce must be unique per command so a line
/// of output can never be mistaken for the end of a later command.
pub fn marker(nonce: &str) -> String {
    format!("__OMNY_END_{nonce}__")
}

/// The exact text to write to the shell, without the trailing `\r`.
///
/// POSIX `sh`/`bash`/`zsh` syntax. A `fish` login shell needs `$status` instead of
/// `$?`; that is a documented limitation of plan A, not a silent failure — the
/// marker never arrives and the call times out with a clear message.
pub fn wrap(command: &str, nonce: &str) -> String {
    format!("{command}\nprintf '\\n{}%d\\n' \"$?\"", marker(nonce))
}

/// The result of one wrapped command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Extraction {
    /// Everything the terminal printed before the marker, ANSI stripped.
    pub output: String,
    /// The shell's exit status.
    pub exit_code: i32,
}

/// Cut a captured stream at `marker`, returning what came before it and the exit
/// code printed after it. `None` means the marker has not arrived yet (or the
/// shell never ran it) — the caller keeps reading, then times out.
///
/// The search is from the end because the shell echoes the `printf` line first.
pub fn extract(marker: &str, raw: &str) -> Option<Extraction> {
    let cleaned = strip_ansi(raw);
    let at = cleaned.rfind(marker)?;
    let after = &cleaned[at + marker.len()..];
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    let exit_code = digits.parse().ok()?;
    // Drop the line the shell echoed back for the marker's own `printf`.
    let mut output = cleaned[..at]
        .lines()
        .filter(|line| !line.contains(marker))
        .collect::<Vec<_>>()
        .join("\n");
    // Drop the trailing newline the marker's own `printf '\n...'` added.
    while output.ends_with('\n') || output.ends_with('\r') {
        output.pop();
    }
    Some(Extraction { output, exit_code })
}

/// Remove ANSI/VT control sequences and normalise carriage returns, so the text
/// sent back to the model is what a person would read.
///
/// Handles CSI (`ESC [ … final`), OSC (`ESC ] … BEL|ST`), two-byte escapes and
/// stray control bytes. `\r` is dropped except as part of `\r\n` (progress bars
/// and spinners use it to redraw in place).
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                // CSI: parameters/intermediates until a final byte in @..~
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('\x40'..='\x7e').contains(&c) {
                            break;
                        }
                    }
                }
                // OSC: until BEL or ST (ESC \).
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                // Charset selection: ESC ( <byte> / ESC ) <byte>.
                Some('(') | Some(')') | Some('*') | Some('+') => {
                    chars.next();
                }
                // Any other two-byte escape.
                Some(_) | None => {}
            },
            '\r' => {
                // A carriage return either redrew the line (progress bars) or
                // terminated a CRLF one; a plain `\n` is enough once it is gone.
            }
            '\x08' => {
                // Backspace: drop the character it erased, if any.
                out.pop();
            }
            '\x07' | '\x00'..='\x06' | '\x0e'..='\x1f' | '\x7f' => {}
            other => out.push(other),
        }
    }

    out
}

/// Remove the first line of `output` when it is just the command echoed back, so
/// the model does not see its own command twice. Tolerant: only strips when the
/// trimmed first line matches the trimmed first line of `command`.
pub fn strip_echoed_command(command: &str, output: &str) -> String {
    let first = command.lines().next().unwrap_or("").trim();
    if first.is_empty() {
        return output.to_string();
    }
    let mut lines = output.lines();
    match lines.next() {
        Some(line) if line.trim() == first => lines.collect::<Vec<_>>().join("\n"),
        _ => output.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wrap_runs_the_command_then_prints_the_exit_status() {
        let wrapped = wrap("ls -la /srv", "abc123");
        assert!(wrapped.starts_with("ls -la /srv\n"));
        assert!(wrapped.contains("__OMNY_END_abc123__%d"));
        assert!(wrapped.contains("\"$?\""));
    }

    #[test]
    fn strip_ansi_removes_colour_and_keeps_text() {
        let raw = "\x1b[1;32mOK\x1b[0m done\r\n";
        assert_eq!(strip_ansi(raw), "OK done\n");
    }

    #[test]
    fn strip_ansi_drops_bare_carriage_returns() {
        // A spinner redrawing in place: only the final frame should survive.
        let raw = "10%\r50%\r100%\n";
        assert_eq!(strip_ansi(raw), "10%50%100%\n");
    }

    #[test]
    fn strip_ansi_handles_osc_titles() {
        let raw = "\x1b]0;my title\x07hello";
        assert_eq!(strip_ansi(raw), "hello");
        let raw = "\x1b]8;;http://x\x1b\\link\x1b]8;;\x1b\\";
        assert_eq!(strip_ansi(raw), "link");
    }

    #[test]
    fn strip_ansi_handles_backspace() {
        assert_eq!(strip_ansi("abc\x08\x08d"), "ad");
    }

    #[test]
    fn extract_cuts_at_the_last_marker_and_reads_the_code() {
        let marker = marker("n1");
        // The shell echoed the printf line before printing it: two occurrences.
        let raw =
            format!("ls\r\nfile.txt\r\nprintf '\\n{marker}%d\\n' \"$?\"\r\n\r\n{marker}0\r\n$ ");
        let got = extract(&marker, &raw).expect("marker found");
        assert_eq!(got.exit_code, 0);
        assert!(got.output.contains("file.txt"));
        // The echoed printf line must not be mistaken for the output.
        assert!(!got.output.contains("printf '"));
    }

    #[test]
    fn extract_reports_a_nonzero_status() {
        let marker = marker("n2");
        let raw = format!("cat /nope\r\ncat: /nope: No such file\r\n{marker}1\r\n");
        let got = extract(&marker, &raw).unwrap();
        assert_eq!(got.exit_code, 1);
        assert!(got.output.contains("No such file"));
    }

    #[test]
    fn extract_returns_none_until_the_marker_arrives() {
        let ours = marker("n3");
        assert!(extract(&ours, "still running\r\n").is_none());
        // A different marker is not ours.
        assert!(extract(&ours, &format!("{}0", marker("other"))).is_none());
    }

    #[test]
    fn strip_echoed_command_removes_only_the_echo_line() {
        assert_eq!(
            strip_echoed_command("ls -la", "ls -la\nfile.txt"),
            "file.txt"
        );
        assert_eq!(
            strip_echoed_command("ls -la", "other output\nfile.txt"),
            "other output\nfile.txt"
        );
    }
}
