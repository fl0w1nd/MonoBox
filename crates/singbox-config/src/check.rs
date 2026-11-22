//! What a failed `sing-box check` printed, as shown to people.

use std::process::Output;

/// Why a `sing-box check` that exited unsuccessfully failed: the error records it printed (on
/// stderr, else stdout), without their log prefix; warnings and other records are dropped. With
/// no error record, the exit status.
pub fn check_error(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let printed = if stderr.trim().is_empty() { String::from_utf8_lossy(&output.stdout) } else { stderr };
    let message = check_message(&printed);
    if message.is_empty() { output.status.to_string() } else { message }
}

/// The error records in `output`, without their log prefix (`FATAL[0000] `); warnings and other
/// records are dropped.
fn check_message(output: &str) -> String {
    let records = records(output);
    let errors: Vec<&str> = records.iter().filter(|r| r.level.is_none_or(|l| ERROR_LEVELS.contains(&l))).map(|r| r.text.as_str()).collect();
    errors.join("\n").trim().to_owned()
}

/// sing-box's level labels.
const LEVELS: [&str; 7] = ["PANIC", "FATAL", "ERROR", "WARN", "INFO", "DEBUG", "TRACE"];
const ERROR_LEVELS: [&str; 3] = ["PANIC", "FATAL", "ERROR"];

/// sing-box exits after a fatal record, so nothing after one is a record of its own.
const FINAL_LEVELS: [&str; 2] = ["PANIC", "FATAL"];

/// One log record: its level (none for text before the first prefix) and its text, which runs
/// on over the following lines that carry no prefix, and to the end after a fatal record.
struct Record<'a> {
    level: Option<&'a str>,
    text: String,
}

fn records(output: &str) -> Vec<Record<'_>> {
    let mut records: Vec<Record<'_>> = Vec::new();
    for line in output.lines() {
        let last_is_final = records.last().is_some_and(|r| r.level.is_some_and(|l| FINAL_LEVELS.contains(&l)));
        match log_prefix(line).filter(|_| !last_is_final) {
            Some((level, text)) => records.push(Record { level: Some(level), text: text.to_owned() }),
            None => match records.last_mut() {
                Some(record) => {
                    record.text.push('\n');
                    record.text.push_str(line);
                }
                None => records.push(Record { level: None, text: line.to_owned() }),
            },
        }
    }
    records
}

/// `FATAL[0000] text` → (`FATAL`, `text`).
fn log_prefix(line: &str) -> Option<(&str, &str)> {
    let (head, text) = line.split_once("] ")?;
    let (level, seconds) = head.split_once('[')?;
    let level = LEVELS.into_iter().find(|l| *l == level)?;
    (!seconds.is_empty() && seconds.bytes().all(|b| b.is_ascii_digit())).then_some((level, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_prefix_is_dropped() {
        assert_eq!(
            check_message("FATAL[0000] initialize DNS server[0]: DHCP is not included in this build, rebuild with -tags with_dhcp\n"),
            "initialize DNS server[0]: DHCP is not included in this build, rebuild with -tags with_dhcp"
        );
    }

    #[test]
    fn warnings_before_the_error_are_dropped() {
        let output = "WARN[0000] legacy tun stack option is deprecated in sing-box 1.13.0\nFATAL[0000] create service: v2ray api is not included in this build, rebuild with -tags with_v2ray_api\n";
        assert_eq!(check_message(output), "create service: v2ray api is not included in this build, rebuild with -tags with_v2ray_api");
    }

    #[test]
    fn continuation_lines_stay_whole() {
        assert_eq!(
            check_message("FATAL[0000] decode config at stdin: outbounds[0]: unknown outbound type: bogus\nDNS[1234] resolver\n"),
            "decode config at stdin: outbounds[0]: unknown outbound type: bogus\nDNS[1234] resolver"
        );
    }

    #[test]
    fn everything_after_a_fatal_record_is_its_text() {
        assert_eq!(
            check_message("FATAL[0000] decode config at stdin: outbounds[0]: unknown outbound type: bogus\nWARN[0000] keep this\nlast line\n"),
            "decode config at stdin: outbounds[0]: unknown outbound type: bogus\nWARN[0000] keep this\nlast line"
        );
    }

    #[test]
    fn an_error_record_before_the_fatal_one_is_kept() {
        assert_eq!(check_message("WARN[0000] old\nERROR[0000] removed soon\nFATAL[0000] failed\n"), "removed soon\nfailed");
    }

    #[test]
    fn text_without_a_prefix_is_kept_and_warnings_alone_leave_nothing() {
        assert_eq!(check_message("dns[0]: bad"), "dns[0]: bad");
        assert_eq!(check_message("WARN[0000] only a warning"), "");
    }

    #[cfg(unix)]
    #[test]
    fn with_no_error_record_the_exit_status_is_the_error() {
        use std::os::unix::process::ExitStatusExt;
        let output = |status, stdout: &str, stderr: &str| Output { status: std::process::ExitStatus::from_raw(status), stdout: stdout.into(), stderr: stderr.into() };
        assert_eq!(check_error(&output(1 << 8, "", "WARN[0000] old\n")), "exit status: 1");
        assert_eq!(check_error(&output(9, "", "")), "signal: 9 (SIGKILL)");
        assert_eq!(check_error(&output(1 << 8, "FATAL[0000] on stdout\n", " \n")), "on stdout");
        assert_eq!(check_error(&output(1 << 8, "ignored", "FATAL[0000] on stderr\n")), "on stderr");
    }
}
