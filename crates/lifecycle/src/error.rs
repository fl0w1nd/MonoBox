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
        #[derive(Debug, thiserror::Error)]
        #[error("system proxy settings store")]
        struct Store(#[source] std::io::Error);
        assert_eq!(super::chain(&Store(std::io::Error::other("disk full"))), "system proxy settings store: disk full");
    }
}
