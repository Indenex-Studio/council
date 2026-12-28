//! Open a web link from a message in the user's default browser. Models write these links, so only
//! plain http(s) addresses get through, and the address is one argument of the system's opener.

use std::process::Stdio;
use std::time::Duration;

const REFUSED: &str = "Council only opens normal http and https links";
/// `xdg-open` normally ends at once. Without a desktop it stays for as long as the browser runs.
const WAIT: Duration = Duration::from_secs(10);

/// The address as the URL parser reads it, or why it isn't opened. The parser forgives a lot
/// (`https:/x`, `https:///x`, tabs, an empty user name), so those are refused on the text itself.
pub fn web_address(raw: &str) -> Result<String, String> {
    let refuse = || REFUSED.to_string();
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(refuse());
    }
    let (scheme, rest) = raw.split_once("://").ok_or_else(refuse)?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(refuse());
    }
    let authority = rest.split(['/', '\\', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(refuse());
    }
    let url = tauri::Url::parse(raw).map_err(|_| refuse())?;
    let plain = matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(|h| !h.is_empty())
        && url.username().is_empty() && url.password().is_none();
    if plain { Ok(url.into()) } else { Err(refuse()) }
}

/// Open the link in the desktop's default browser.
pub async fn open(raw: &str) -> Result<(), String> {
    open_with("xdg-open", raw, WAIT).await
}

async fn open_with(program: &str, raw: &str, wait: Duration) -> Result<(), String> {
    let url = web_address(raw)?;
    let mut child = tokio::process::Command::new(program)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Couldn't open the link: {program} didn't start ({e})"))?;
    match tokio::time::timeout(wait, child.wait()).await {
        Ok(Ok(status)) if !status.success() => Err(format!("Couldn't open the link in your browser ({program}: {status})")),
        Ok(Err(e)) => Err(format!("Couldn't open the link in your browser ({e})")),
        // Opened, or still running as the browser itself. Dropping the handle doesn't end it.
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for xdg-open that writes down each argument it gets. Never a real browser.
    fn opener(dir: &std::path::Path, then: &str) -> String {
        let p = dir.join("opener");
        let script = format!("#!/bin/sh\nprintf '%s\\n' \"$#\" \"$@\" >> \"$0.log\"\n{then}\n");
        // Copied by another process: a test that forks while this one still has the program open for
        // writing would make starting it fail with "Text file busy".
        let text = dir.join("opener.sh");
        std::fs::write(&text, script).unwrap();
        assert!(std::process::Command::new("install").args(["-m", "700"]).arg(&text).arg(&p).status().unwrap().success());
        p.display().to_string()
    }
    fn log(program: &str) -> String {
        std::fs::read_to_string(format!("{program}.log")).unwrap_or_default()
    }

    const BAD: &[&str] = &[
        "", "example.com", "//example.com/x", "/etc/passwd", "../x", "file:///etc/passwd", "javascript:alert(1)",
        "data:text/html,x", "mailto:a@example.com", "ftp://example.com/", "council-artifact://localhost/x", "--help",
        "http://", "https://", "https:///etc/passwd", "https:/example.com", "https:example.com", "https://?q", "https://#x",
        "https://:443/", "https:\\\\example.com", "https://user@example.com/", "https://user:pw@example.com/", "https://@example.com/",
        "https://:@example.com/", "https://exa\nmple.com/", "https://example.com/\t", " https://example.com/", "https://example.com/a b",
        "https://example.com/\0", "https://example.com/\u{7f}", "https://example.com/\u{85}", "https://example.com:99999/", "https://[::1/",
    ];

    #[test]
    fn only_web_addresses_pass() {
        for bad in BAD {
            assert_eq!(web_address(bad), Err(REFUSED.to_string()), "{bad:?}");
        }
        for same in ["https://example.com/a?b=1&c=%20d#e/f?g", "http://localhost:3000/", "https://[::1]:8080/x", "https://example.com/@user?m=a@b.c",
            "https://example.com/$(id);id&x|y"] {
            assert_eq!(web_address(same).as_deref(), Ok(same));
        }
        assert_eq!(web_address("HTTPS://Example.com?q=1#top").as_deref(), Ok("https://example.com/?q=1#top"));
        // Read the way a browser reads it: the host is what is checked and opened.
        assert_eq!(web_address("https://example.com\\@evil.test").as_deref(), Ok("https://example.com/@evil.test"));
    }

    #[tokio::test]
    async fn opens_once_with_the_address_as_one_argument() {
        let dir = tempfile::tempdir().unwrap();
        let program = opener(dir.path(), "");
        open_with(&program, "https://example.com/a?b=$(id)&c='d'#e", Duration::from_secs(10)).await.unwrap();
        assert_eq!(log(&program), "1\nhttps://example.com/a?b=$(id)&c=%27d%27#e\n");
    }

    #[tokio::test]
    async fn refused_links_never_start_the_opener() {
        let dir = tempfile::tempdir().unwrap();
        let program = opener(dir.path(), "");
        for bad in BAD {
            assert!(open_with(&program, bad, Duration::from_secs(10)).await.is_err(), "{bad:?}");
        }
        assert_eq!(log(&program), "");
    }

    #[tokio::test]
    async fn says_when_the_browser_did_not_open() {
        let dir = tempfile::tempdir().unwrap();
        let program = opener(dir.path(), "exit 3");
        let e = open_with(&program, "https://example.com/", Duration::from_secs(10)).await.unwrap_err();
        assert!(e.contains("Couldn't open the link") && e.contains('3'), "{e}");
        let e = open_with("/nonexistent/opener", "https://example.com/", Duration::from_secs(10)).await.unwrap_err();
        assert!(e.contains("didn't start"), "{e}");
    }

    #[tokio::test]
    async fn an_opener_that_stays_is_not_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let program = opener(dir.path(), "exec sleep 2");
        open_with(&program, "https://example.com/", Duration::from_millis(100)).await.unwrap();
    }
}
