//! Keeping credentials out of messages.
//!
//! Some RPC providers put an API key in the URL: in the path
//! (`https://rpc.example/v1/KEY`), in the query (`?apikey=KEY`) or as
//! `user:password@`. A URL is therefore never printed whole. What is shown is
//! enough to tell which node a message is about (scheme, host and port), and
//! only says *that* a path or query exists.

/// A form of `url` that is safe to print.
///
/// `https://user:pw@rpc.example:8443/v1/KEY?apikey=K#x` becomes
/// `https://rpc.example:8443/…?…`. Text that does not look like a URL is not
/// echoed at all, because it may be a mistyped key or URL.
pub fn url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return "<not a valid URL>".to_string();
    };
    if scheme.is_empty()
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    {
        return "<not a valid URL>".to_string();
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    // Everything up to the last '@' is user information.
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if host.is_empty() {
        return "<not a valid URL>".to_string();
    }
    let path = tail.split(['?', '#']).next().unwrap_or("");
    let mut out = format!("{scheme}://{host}");
    if path.len() > 1 {
        out.push_str("/…");
    }
    if tail.contains('?') {
        out.push_str("?…");
    }
    out
}

/// `text` with every `http://` or `https://` URL in it replaced by its safe
/// form. For messages that come from outside (another program's stderr, an
/// HTTP library's error text) and may repeat a URL.
pub fn in_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = ["https://", "http://"]
        .iter()
        .filter_map(|p| rest.find(p))
        .min()
    {
        out.push_str(&rest[..start]);
        let candidate = &rest[start..];
        let len = candidate
            .find(|c: char| c.is_whitespace() || "\"'<>`".contains(c))
            .unwrap_or(candidate.len());
        let token = &candidate[..len];
        // Trailing punctuation belongs to the sentence, not the URL.
        let trimmed = token.trim_end_matches(['.', ',', ';', ':', ')', ']']);
        out.push_str(&url(trimmed));
        out.push_str(&token[trimmed.len()..]);
        rest = &candidate[len..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRETS: [&str; 5] = [
        "PATHKEY123",
        "QUERYKEY456",
        "pa55word",
        "someuser",
        "FRAGKEY",
    ];

    fn clean(s: &str) {
        for secret in SECRETS {
            assert!(!s.contains(secret), "{secret} leaked in {s:?}");
        }
    }

    #[test]
    fn a_url_keeps_its_host_and_loses_everything_that_can_carry_a_key() {
        let shown = url(
            "https://someuser:pa55word@rpc.example:8443/v1/PATHKEY123?apikey=QUERYKEY456#FRAGKEY",
        );
        assert_eq!(shown, "https://rpc.example:8443/…?…");
        clean(&shown);
        assert_eq!(
            url("https://soroban-testnet.stellar.org"),
            "https://soroban-testnet.stellar.org"
        );
        assert_eq!(
            url("https://soroban-testnet.stellar.org/"),
            "https://soroban-testnet.stellar.org"
        );
        assert_eq!(url("http://localhost:8000/rpc"), "http://localhost:8000/…");
        assert_eq!(
            url("https://rpc.example?apikey=QUERYKEY456"),
            "https://rpc.example?…"
        );
        // An '@' inside the password does not leak the part after it.
        assert_eq!(url("https://u:p@ss@rpc.example/x"), "https://rpc.example/…");
    }

    #[test]
    fn things_that_are_not_urls_are_never_echoed() {
        for bad in [
            "",
            "QUERYKEY456",
            "rpc.example/v1/PATHKEY123",
            "://host",
            "https://",
            "ht tp://x",
        ] {
            let shown = url(bad);
            assert_eq!(shown, "<not a valid URL>", "{bad:?}");
            clean(&shown);
        }
    }

    #[test]
    fn urls_inside_other_text_are_replaced_and_the_rest_is_kept() {
        let text = "error: could not reach https://rpc.example/v1/PATHKEY123?apikey=QUERYKEY456. Also (http://u:pa55word@10.0.0.1:9/x), retrying";
        let shown = in_text(text);
        clean(&shown);
        assert_eq!(
            shown,
            "error: could not reach https://rpc.example/…?…. Also (http://10.0.0.1:9/…), retrying"
        );
        assert_eq!(in_text("nothing to hide here"), "nothing to hide here");
        assert_eq!(
            in_text("quoted \"https://rpc.example/PATHKEY123\" end"),
            "quoted \"https://rpc.example/…\" end"
        );
    }
}
