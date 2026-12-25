//! Welche Seiten ihre Cookies behalten. Verglichen wird der Host, nicht der Text: `example.com` behält
//! `example.com`, `.example.com` und `www.example.com`, aber nicht `notexample.com` und nicht `example.com.evil.org`.

/// Der Host einer Adresse oder Eingabe wie `https://www.Example.com:443/login`. Ohne Schema, Pfad, Port und Nutzer.
pub(crate) fn host_of(text: &str) -> String {
    let rest = text.trim().rsplit("://").next().unwrap_or_default();
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    let host = host.split(':').next().unwrap_or_default();
    host.trim_matches('.').to_ascii_lowercase()
}

/// Bleibt der Cookie-Host erhalten? Ja, wenn er auf der Liste steht, eine Subdomain davon ist, oder eine
/// Elternebene davon. Browser senden Domain-Cookies (`.example.com`) auch an `mail.example.com`, also gehören sie dazu.
pub(crate) fn kept(cookie_host: &str, keep: &[String]) -> bool {
    let host = host_of(cookie_host);
    keep.iter().map(|site| host_of(site)).filter(|site| !site.is_empty()).any(|site| {
        // Die Elternebene braucht einen Punkt, sonst behielte „com“ alle .com-Seiten.
        // Öffentliche Endungen wie „co.uk“ nehmen Browser nicht als Cookie-Domain an.
        host == site || is_below(&host, &site) || (host.contains('.') && is_below(&site, &host))
    })
}

/// Liegt `name` unter `parent`? `mail.example.com` liegt unter `example.com`, `notexample.com` nicht.
fn is_below(name: &str, parent: &str) -> bool {
    name.strip_suffix(parent).is_some_and(|rest| rest.ends_with('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn domains_and_subdomains_are_kept_but_look_alikes_are_not() {
        let keep = list(&["example.com"]);
        assert!(kept("example.com", &keep));
        assert!(kept(".example.com", &keep), "Domain-Cookies beginnen mit einem Punkt");
        assert!(kept("www.example.com", &keep));
        assert!(!kept("notexample.com", &keep), "gleiche Endung, andere Domain");
        assert!(!kept("example.com.evil.org", &keep));
        assert!(!kept("", &keep));
    }

    #[test]
    fn the_parent_domain_cookies_of_a_listed_site_are_kept() {
        let keep = list(&["mail.example.com"]);
        assert!(kept(".example.com", &keep), "Domain-Cookie auf der Elternebene wird an die Seite gesendet");
        assert!(kept("example.com", &keep));
        assert!(!kept("com", &list(&["example.com"])), "eine Elternebene ohne Punkt behält nicht alle .com-Seiten");
        assert!(!kept("notexample.com", &keep));
        assert!(!kept("evil.com", &keep));
    }

    #[test]
    fn a_full_address_in_the_list_counts_by_its_host() {
        let keep = list(&["https://Example.com:443/login?x=1"]);
        assert!(kept("sub.example.com", &keep));
        assert!(!kept("other.org", &keep));
        assert!(!kept("example.com", &list(&[""])), "ein leerer Eintrag behält nichts");
    }
}
