//! What the panic hook left from the GUI's last run: a Unix ms timestamp line, then the panic.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastPanic {
    /// Unix ms.
    pub at: i64,
    /// The panic's first line.
    pub detail: String,
    /// All of it.
    pub log: String,
}

pub fn parse(text: &str) -> Option<LastPanic> {
    let (at, panic) = text.split_once('\n')?;
    let panic = panic.trim();
    let detail = panic.lines().next().unwrap_or_default().to_owned();
    Some(LastPanic { at: at.trim().parse().ok()?, detail, log: panic.to_owned() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_hooks_file() {
        let panic = parse("1761465600000\npanicked at src/view/mod.rs:10:5:\nboom\n").unwrap();
        assert_eq!(panic, LastPanic {
            at: 1761465600000,
            detail: "panicked at src/view/mod.rs:10:5:".into(),
            log: "panicked at src/view/mod.rs:10:5:\nboom".into(),
        });
        assert_eq!(parse("garbage"), None);
    }
}
