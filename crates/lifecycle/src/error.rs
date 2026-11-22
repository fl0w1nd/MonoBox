//! Errors as text, for status fields, RPC messages and logs.

/// `error` and its sources, joined with ": ".
pub fn chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(inner) = source {
        text = format!("{text}: {inner}");
        source = inner.source();
    }
    text
}

#[cfg(test)]
mod tests {
    #[test]
    fn joins_the_sources() {
        let io = std::io::Error::other("disk full");
        let error = crate::service_settings::Error::Store { label: "system proxy", error: Box::new(io) };
        assert_eq!(super::chain(&error), "system proxy settings store: disk full");
    }
}
