//! Which sites keep their cookies. Compared is the registrable domain, not the text: whoever keeps `mail.example.co.uk`
//! keeps everything of `example.co.uk`, because the login often sits on a neighbour such as `accounts.example.co.uk`.
//! `notexample.co.uk` is another owner and goes, and so does another customer of `github.io`.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;

/// The host of an address or an input like `https://www.Example.com:443/login`, as browsers store it: lower case, and
/// umlauts as `xn--…`.
pub(crate) fn host_of(text: &str) -> String {
    let rest = text.trim();
    let rest = rest.split_once("://").map_or(rest, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    // An IPv6 address has colons of its own, with a port it is in brackets
    if let Some((address, _)) = host.strip_prefix('[').and_then(|rest| rest.split_once(']')) {
        return address.to_ascii_lowercase();
    }
    let host = if host.parse::<IpAddr>().is_ok() { host } else { host.split(':').next().unwrap_or_default() };
    let host = host.trim_matches('.');
    idna::domain_to_ascii(host).unwrap_or_else(|_| host.to_ascii_lowercase())
}

/// The part of a host that one owner registers: `example.co.uk` for `www.example.co.uk`. Addresses, `localhost` and bare
/// suffixes have none and stand for themselves.
fn owner(host: &str) -> &str {
    if host.parse::<IpAddr>().is_ok() {
        return host;
    }
    psl::domain_str(host).unwrap_or(host)
}

/// One entry of the list of kept sites as somebody types it, the way it counts: `example.com` for
/// `https://www.Example.com/login`. `None` for what is no site and would protect nothing: ask before taking it in. A
/// single word needs `http://` in front (a computer at home), otherwise it is probably a slip.
pub fn site(text: &str) -> Option<String> {
    let host = host_of(text);
    let known = host == "localhost" || text.contains("://") || host.parse::<IpAddr>().is_ok();
    (!host.is_empty() && !host.contains(char::is_whitespace) && (known || psl::domain_str(&host).is_some()))
        .then(|| owner(&host).to_owned())
}

/// Several sites in one entry count as several.
fn entries(sites: &[String]) -> impl Iterator<Item = &str> {
    let parts = sites.iter().flat_map(|entry| entry.split([',', ';']).flat_map(str::split_whitespace));
    parts.filter(|part| !part.is_empty())
}

/// The entries that protect nothing
pub(super) fn misread(sites: &[String]) -> Vec<&str> {
    entries(sites).filter(|entry| site(entry).is_none()).collect()
}

/// The list of kept sites, ready for many questions: a profile has thousands of cookies, but only hundreds of hosts.
pub(crate) struct Sites {
    owners: HashSet<String>,
    known: HashMap<String, bool>,
}

impl Sites {
    pub(crate) fn new(sites: &[String]) -> Self {
        Self { owners: entries(sites).filter_map(site).collect(), known: HashMap::new() }
    }

    /// Does the host belong to a kept site?
    fn has(&mut self, host: &str) -> bool {
        if self.owners.is_empty() {
            return false;
        }
        if let Some(known) = self.known.get(host) {
            return *known;
        }
        let kept = self.owners.contains(owner(&host_of(host)));
        self.known.insert(host.to_owned(), kept);
        kept
    }

    /// Does what this owner has stored go? Not what belongs to extensions, or to a kept site.
    pub(crate) fn goes(&mut self, owner: &str) -> bool {
        of_the_web(owner).is_some_and(|(host, partition)| !self.keep(&host, &partition))
    }

    /// Does this cookie stay? Yes when it belongs to a kept site, wherever it is embedded. Also yes when another site has
    /// set it inside of a kept one (`partition`): it exists only there, and the kept site may need it for its login.
    pub(crate) fn keep(&mut self, host: &str, partition: &str) -> bool {
        self.has(host) || partition_host(partition).is_some_and(|host| self.has(&host))
    }
}

/// Host and partition of the ways browsers write the owner of stored data. `None` for everything that is no web site.
/// - `https://chat.org/^0https://example.com`: <https://github.com/chromium/chromium/blob/main/third_party/blink/common/storage_key/storage_key.cc>
/// - `https_example.com_0`: <https://github.com/chromium/chromium/blob/main/storage/common/database/database_identifier.cc>
/// - `gro.elpmaxe.www.:https:443`: `webappsstore.sqlite` of Firefox before version 68, still the one of Pale Moon
fn of_the_web(owner: &str) -> Option<(String, String)> {
    let web = |scheme: &str| scheme == "https" || scheme == "http";
    if let Some((scheme, _)) = owner.split_once("://") {
        let mut parts = owner.split('^');
        let host = parts.next().unwrap_or_default().to_owned();
        let partition = parts.find_map(|part| part.strip_prefix('0')).unwrap_or_default().to_owned();
        return web(scheme).then_some((host, partition));
    }
    if let Some((backwards, rest)) = owner.split_once(".:") {
        return web(rest.split(':').next()?).then(|| (backwards.chars().rev().collect(), String::new()));
    }
    let (scheme, rest) = owner.split_once('_')?;
    let (host, _port) = rest.rsplit_once('_')?;
    web(scheme).then(|| (host.to_owned(), String::new()))
}

/// The site a cookie is partitioned by. Chromium writes `https://example.com` (`top_frame_site_key`), Firefox writes
/// `^userContextId=1&partitionKey=%28https%2Cexample.com%29` (`originAttributes`), old profiles `firstPartyDomain=…`.
/// <https://github.com/mozilla-firefox/firefox/blob/main/caps/OriginAttributes.cpp>
fn partition_host(partition: &str) -> Option<String> {
    let Some(attributes) = partition.strip_prefix('^') else {
        return (!partition.is_empty()).then(|| partition.to_owned());
    };
    let value = attributes
        .split('&')
        .find_map(|part| part.strip_prefix("partitionKey=").or_else(|| part.strip_prefix("firstPartyDomain=")))?;
    let value = value.replace("%28", "(").replace("%29", ")").replace("%2C", ",");
    let value = value.replace("%5B", "[").replace("%5D", "]").replace("%2B", ":").replace('+', ":");
    match value.strip_prefix('(').and_then(|rest| rest.strip_suffix(')')) {
        // (scheme,host), then perhaps the port and an "f"
        Some(parts) => parts.split(',').nth(1).map(str::to_owned),
        None => Some(value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(host: &str, partition: &str, sites: &[&str]) -> bool {
        Sites::new(&sites.iter().map(|s| s.to_string()).collect::<Vec<_>>()).keep(host, partition)
    }

    #[test]
    fn the_whole_registrable_domain_is_kept_but_no_look_alike() {
        for host in ["example.com", ".example.com", "www.example.com", "accounts.example.com"] {
            assert!(kept(host, "", &["mail.example.com"]), "{host}");
        }
        for host in ["notexample.com", "example.com.evil.org", "com", ""] {
            assert!(!kept(host, "", &["example.com"]), "{host}");
        }
    }

    #[test]
    fn a_public_suffix_is_nobodys_site() {
        assert!(kept("login.example.co.uk", "", &["www.example.co.uk"]));
        assert!(!kept("other.co.uk", "", &["www.example.co.uk"]));
        assert!(!kept("other.github.io", "", &["mine.github.io"]));
        assert!(!kept("other.co.uk", "", &["co.uk"]), "a suffix on the list keeps nothing below it");
        assert!(!kept("other.com", "", &["com"]));
    }

    #[test]
    fn addresses_and_local_names_stand_for_themselves() {
        assert!(kept("192.168.1.10", "", &["http://192.168.1.10:8080/login"]));
        assert!(!kept("10.0.1.10", "", &["192.168.1.10"]), "the last two numbers are no domain");
        assert!(kept("localhost", "", &["localhost:3000"]));
        assert!(kept("[::1]", "", &["http://[::1]:3000"]));
        assert!(kept("nas", "", &["http://nas/"]) && !kept("nas", "", &["http://router/"]));
    }

    #[test]
    fn what_people_type_is_understood() {
        assert!(kept("sub.example.com", "", &["https://user@Example.com:443/login?next=https://other.org"]));
        assert!(!kept("other.org", "", &["https://example.com/?next=https://other.org"]));
        assert!(kept(".xn--mller-kva.de", "", &["www.Müller.de"]));
        assert!(!kept("example.com", "", &["", " "]), "an empty entry keeps nothing");
        for several in ["example.com, other.org", "other.org;example.com", "example.com other.org"] {
            assert!(kept("example.com", "", &[several]) && kept("other.org", "", &[several]), "{several}");
        }
    }

    #[test]
    fn what_is_no_site_is_named() {
        let list = ["example.com, exmaple", "http:example.com", "com", "localhost", "10.0.0.1"].map(str::to_owned);
        assert_eq!(misread(&list), ["exmaple", "http:example.com", "com"]);
        assert_eq!(site("https://www.Example.com/login").as_deref(), Some("example.com"));
        assert_eq!(site("example"), None);
    }

    #[test]
    fn stored_data_goes_by_its_owner_and_never_from_extensions() {
        let mut sites = Sites::new(&["example.com".to_owned()]);
        for owner in
            ["https://other.org/", "http_localhost_3000", "gro.rehto.:http:80", "https://a.org/^0https://b.org"]
        {
            assert!(sites.goes(owner), "{owner}");
        }
        for owner in [
            "https://www.example.com",
            "https_example.com_0",
            "moc.elpmaxe.www.:https:443",
            "https://chat.org/^0https://example.com",
            "https://example.com/^0https://other.org^31",
            "chrome-extension://abc/",
            "chrome-extension_abc_0",
            "file__0",
            "devtools://devtools/",
            "",
        ] {
            assert!(!sites.goes(owner), "{owner}");
        }
    }

    #[test]
    fn cookies_of_others_inside_of_a_kept_site_stay() {
        let sites = &["example.com"];
        assert!(kept("chat.org", "https://example.com", sites), "Chromium");
        assert!(kept("chat.org", "^partitionKey=%28https%2Cexample.com%29", sites), "Firefox");
        assert!(kept("chat.org", "^userContextId=2&partitionKey=%28https%2Cexample.com%2C8443%2Cf%29", sites));
        assert!(kept("chat.org", "^firstPartyDomain=example.com", sites));
        assert!(kept("example.com", "https://other.org", sites), "the kept site embedded elsewhere");
        assert!(!kept("chat.org", "https://other.org", sites));
        assert!(!kept("chat.org", "^userContextId=2", sites));
    }
}
