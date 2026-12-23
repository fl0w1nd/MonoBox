use std::net::IpAddr;

use reqwest::Url;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Host {
    Address(IpAddr),
    Domain(String),
}

pub(super) fn parse(text: &str) -> Option<Host> {
    let text = text.trim();
    if let Ok(address) = text.parse() {
        return Some(Host::Address(address));
    }
    let url = if text.contains("://") { Url::parse(text) } else { Url::parse(&format!("http://{text}")) }.ok()?;
    let host = url.host_str()?.trim_matches(['[', ']']);
    Some(host.parse().map_or_else(|_| Host::Domain(host.trim_end_matches('.').to_owned()), Host::Address)).filter(|host| *host != Host::Domain(String::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_is_read_from_what_people_paste() {
        let domain = |text: &str| Some(Host::Domain(text.into()));
        let address = |text: &str| Some(Host::Address(text.parse().unwrap()));
        assert_eq!(parse(" WWW.Example.com. "), domain("www.example.com"));
        assert_eq!(parse("https://user@www.example.com:8443/path?q=1"), domain("www.example.com"));
        assert_eq!(parse("例子.中国"), domain("xn--fsqu00a.xn--fiqs8s"));
        assert_eq!(parse("_dmarc.example.com"), domain("_dmarc.example.com"));
        assert_eq!(parse("1.1.1.1"), address("1.1.1.1"));
        assert_eq!(parse("https://[2606:4700::1111]/"), address("2606:4700::1111"));
        assert_eq!(parse("2606:4700::1111"), address("2606:4700::1111"));
        for text in ["", " ", "a b", "http://", "."] {
            assert_eq!(parse(text), None, "{text}");
        }
    }
}
