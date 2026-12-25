//! Page and text translation through Google Translate's public website. Google receives the
//! address or the text, so this runs only when the user asks for it.

use url::{Host, Url};

/// Longest text that still fits in an address Google accepts.
const MAX_TEXT_CHARS: usize = 1500;

/// Google's code for `language` from the settings, or for the Windows display language when it is
/// empty.
pub fn target_language(language: &str) -> String {
    if !language.is_empty() {
        return language.to_string();
    }
    google_code(&windows_language())
}

fn windows_language() -> String {
    use windows::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName};
    let mut name = [0u16; 85];
    let len = unsafe {
        let lcid = GetUserDefaultUILanguage() as u32;
        LCIDToLocaleName(lcid, Some(&mut name), 0)
    };
    String::from_utf16_lossy(&name[..(len.max(1) - 1) as usize])
}

/// Turns a Windows locale such as `da-DK` into the code Google Translate uses.
fn google_code(locale: &str) -> String {
    let lower = locale.to_ascii_lowercase();
    let primary = lower.split('-').next().unwrap_or("");
    match primary {
        "" => "en",
        "zh" if ["tw", "hk", "mo", "hant"].iter().any(|r| lower.split('-').any(|p| p == *r)) => {
            "zh-TW"
        }
        "zh" => "zh-CN",
        "nb" | "nn" => "no",
        "fil" => "tl",
        other => other,
    }
    .to_string()
}

/// Address of Google's translated copy of `url`. Pages Google can't reach are refused, so local
/// addresses never leave this computer.
pub fn page_url(url: &str, language: &str) -> Result<String, &'static str> {
    const NOT_PUBLIC: &str = "Only public web pages can be translated";
    let mut page = Url::parse(url).map_err(|_| NOT_PUBLIC)?;
    if !matches!(page.scheme(), "http" | "https") {
        return Err(NOT_PUBLIC);
    }
    let Some(Host::Domain(host)) = page.host() else {
        return Err(NOT_PUBLIC);
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host == "translate.google.com" || host.ends_with(".translate.goog") {
        return Err("This page is already a translation");
    }
    const LOCAL_ENDINGS: &[&str] = &[
        "local", "localhost", "internal", "intranet", "lan", "home", "corp", "test", "home.arpa",
    ];
    if !host.contains('.') || LOCAL_ENDINGS.iter().any(|e| host.ends_with(&format!(".{e}"))) {
        return Err(NOT_PUBLIC);
    }
    let _ = page.set_username("");
    let _ = page.set_password(None);
    page.set_fragment(None);
    let mut out = Url::parse("https://translate.google.com/translate").expect("valid base URL");
    out.query_pairs_mut()
        .append_pair("sl", "auto")
        .append_pair("tl", language)
        .append_pair("u", page.as_str());
    Ok(out.into())
}

/// Address that shows `text` translated, and whether the text had to be shortened.
pub fn text_url(text: &str, language: &str) -> (String, bool) {
    let text = text.trim();
    let short: String = text.chars().take(MAX_TEXT_CHARS).collect();
    let cut = short.len() < text.len();
    let mut out = Url::parse("https://translate.google.com/").expect("valid base URL");
    out.query_pairs_mut()
        .append_pair("sl", "auto")
        .append_pair("tl", language)
        .append_pair("op", "translate")
        .append_pair("text", &short);
    (out.into(), cut)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_pages_are_sent() {
        let ok = page_url("https://user:pw@example.com/a?b=c&d=e#part", "da").unwrap();
        assert_eq!(
            ok,
            "https://translate.google.com/translate?sl=auto&tl=da&u=https%3A%2F%2Fexample.com%2Fa%3Fb%3Dc%26d%3De"
        );
        for url in [
            "http://localhost:3000/",
            "http://192.168.1.1/admin",
            "http://8.8.8.8/",
            "http://[::1]/",
            "http://nas/",
            "http://nas.local/",
            "https://wiki.corp/",
            "https://git.internal./x",
            "edgey://settings",
            "file:///C:/secret.html",
            "https://example-com.translate.goog/a",
            "https://translate.google.com/?text=a",
        ] {
            assert!(page_url(url, "da").is_err(), "{url}");
        }
    }

    #[test]
    fn text_is_escaped_and_shortened() {
        let (url, cut) = text_url("  a & b?\n", "en");
        assert!(url.ends_with("&text=a+%26+b%3F"), "{url}");
        assert!(!cut);
        assert!(text_url(&"å".repeat(MAX_TEXT_CHARS + 1), "en").1);
    }

    #[test]
    fn windows_languages_map_to_google_codes() {
        for (locale, code) in [
            ("da-DK", "da"),
            ("en-US", "en"),
            ("nb-NO", "no"),
            ("zh-CN", "zh-CN"),
            ("zh-Hant-TW", "zh-TW"),
            ("", "en"),
        ] {
            assert_eq!(google_code(locale), code);
        }
        assert!(!target_language("").is_empty());
        assert_eq!(target_language("fr"), "fr");
    }
}
