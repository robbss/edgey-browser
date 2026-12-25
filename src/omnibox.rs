use crate::storage::SearchKeyword;
use url::Url;

pub const NEWTAB_URL: &str = "edgey://newtab";
pub const SETTINGS_URL: &str = "edgey://settings";
pub const DOWNLOADS_URL: &str = "edgey://downloads";
pub const HISTORY_URL: &str = "edgey://history";
pub const BOOKMARKS_URL: &str = "edgey://bookmarks";
pub const READ_LATER_URL: &str = "edgey://readlater";
pub const PASSWORDS_URL: &str = "edgey://passwords";
pub const EXTENSIONS_URL: &str = "edgey://extensions";
pub const VIEWER_URL: &str = "edgey://viewer";

const INTERNAL_URLS: &[&str] = &[
    NEWTAB_URL,
    SETTINGS_URL,
    DOWNLOADS_URL,
    HISTORY_URL,
    BOOKMARKS_URL,
    READ_LATER_URL,
    PASSWORDS_URL,
    EXTENSIONS_URL,
    VIEWER_URL,
];

/// Returns true for any built-in `edgey://` internal page (ignoring `#fragment`).
pub fn is_internal_url(url: &str) -> bool {
    let base = url.split('#').next().unwrap_or(url).trim();
    match_internal_url(base).is_some()
}

fn match_internal_url(trimmed: &str) -> Option<&'static str> {
    INTERNAL_URLS
        .iter()
        .copied()
        .find(|u| trimmed.eq_ignore_ascii_case(u))
}

/// Percent-encodes a search query string for query parameters.
pub fn google_search_url(query: &str) -> String {
    let mut url = Url::parse("https://www.google.com/search").expect("valid base URL");
    url.query_pairs_mut().append_pair("q", query.trim());
    url.into()
}

fn search_url_with_param(base: &str, param: &str, query: &str) -> String {
    let mut url = Url::parse(base).expect("valid base URL");
    url.query_pairs_mut().append_pair(param, query.trim());
    url.into()
}

fn encode_query_component(query: &str) -> String {
    let mut tmp = Url::parse("https://example.com/").expect("valid base URL");
    tmp.query_pairs_mut().append_pair("q", query.trim());
    tmp.query()
        .and_then(|q| q.strip_prefix("q="))
        .unwrap_or("")
        .to_string()
}

fn apply_keyword_template(template: &str, query: &str) -> String {
    template.replace("{query}", &encode_query_component(query))
}

/// Checks whether `raw` starts with one of the configured `<keyword> ` prefixes.
/// Returns `(engine_name, query_text, resolved_url)`.
pub fn match_keyword_preview(
    raw: &str,
    keywords: &[SearchKeyword],
) -> Option<(String, String, String)> {
    let trimmed = raw.trim();
    for kw in keywords {
        if let Some(after_kw) = strip_prefix_ci(trimmed, &kw.keyword) {
            if let Some(rest) = after_kw.strip_prefix(' ') {
                let query_text = rest.trim().to_string();
                let resolved = apply_keyword_template(&kw.url_template, &query_text);
                return Some((kw.name.clone(), query_text, resolved));
            }
        }
    }
    None
}

/// Resolves raw omnibox or Speed Dial input using custom DB search keywords.
/// Defaults to Google search for plain queries.
pub fn resolve_input_with_keywords(raw: &str, keywords: &[SearchKeyword]) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return NEWTAB_URL.to_string();
    }
    if let Some(internal) = match_internal_url(trimmed) {
        return internal.to_string();
    }
    if let Some((_, _, url)) = match_keyword_preview(trimmed, keywords) {
        return url;
    }
    resolve_non_keyword(trimmed)
}

/// Resolves raw omnibox or Speed Dial input into a navigable URL using built-in keywords.
/// Defaults to Google search for plain queries.
pub fn resolve_input(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return NEWTAB_URL.to_string();
    }

    if let Some(internal) = match_internal_url(trimmed) {
        return internal.to_string();
    }

    // Built-in search keywords (case-insensitive prefix)
    if let Some(rest) = strip_prefix_ci(trimmed, "g ") {
        return google_search_url(rest);
    }
    if let Some(rest) = strip_prefix_ci(trimmed, "yt ") {
        return search_url_with_param("https://www.youtube.com/results", "search_query", rest);
    }
    if let Some(rest) = strip_prefix_ci(trimmed, "w ") {
        return search_url_with_param(
            "https://en.wikipedia.org/wiki/Special:Search",
            "search",
            rest,
        );
    }
    if let Some(rest) = strip_prefix_ci(trimmed, "gh ") {
        return search_url_with_param("https://github.com/search", "q", rest);
    }

    resolve_non_keyword(trimmed)
}

fn resolve_non_keyword(trimmed: &str) -> String {
    // Default: Google search
    resolve_direct(trimmed).unwrap_or_else(|| google_search_url(trimmed))
}

/// Resolves input that is itself an address (URL, magnet link, file path, domain), if it is one.
fn resolve_direct(trimmed: &str) -> Option<String> {
    // Explicit scheme
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("file://")
        || lower.starts_with("edgey://")
        || lower.starts_with("chrome-extension://")
        || lower.starts_with("magnet:")
        || lower.starts_with("data:image/")
    {
        return Some(trimmed.to_string());
    }

    // Local Windows drive or UNC file path
    let bytes = trimmed.as_bytes();
    let is_win_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    if is_win_drive || trimmed.starts_with("\\\\") {
        if let Ok(url) = Url::from_file_path(trimmed) {
            return Some(url.into());
        }
    }

    // No whitespace -> check for localhost / IP / domain
    if !trimmed.contains(char::is_whitespace) {
        if is_localhost_or_loopback(&lower) {
            return Some(format!("http://{trimmed}"));
        }
        if looks_like_domain(trimmed) {
            return Some(format!("https://{trimmed}"));
        }
    }
    None
}

/// Returns true if `raw` resolves directly as a URL/domain rather than a search query.
pub fn is_direct_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty() && resolve_direct(trimmed).is_some()
}

pub fn extract_host(url_str: &str) -> String {
    if is_internal_url(url_str) {
        return String::new();
    }
    Url::parse(url_str)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .unwrap_or_default()
}

/// Case-insensitive multi-token + subsequence fuzzy scorer for Ctrl+K ranking.
/// Returns `Some(score)` when every whitespace-separated token matches `text`.
fn is_word_sep(b: u8) -> bool {
    matches!(
        b,
        b' ' | b'/' | b'-' | b'_' | b'.' | b':' | b'(' | b')' | b'[' | b']' | b','
    )
}

fn score_contiguous_token(token: &str, t: &str) -> Option<i32> {
    let t_bytes = t.as_bytes();
    let mut search_from = 0usize;
    let mut best: Option<i32> = None;

    while let Some(rel) = t[search_from..].find(token) {
        let pos = search_from + rel;
        let end = pos + token.len();
        let mut s = 1000i32;
        if pos == 0 || is_word_sep(t_bytes[pos - 1]) {
            s += 120;
        }
        let word_end = end == t.len()
            || is_word_sep(t_bytes[end])
            || !t[end..]
                .chars()
                .next()
                .map(|c| c.is_alphanumeric())
                .unwrap_or(false);
        if word_end {
            s += 80;
        }
        if pos == 0 && end == t.len() {
            s += 150;
        }
        s -= pos.min(60) as i32;
        best = Some(best.map_or(s, |prev| prev.max(s)));

        let step = t[pos..]
            .chars()
            .next()
            .map(|c| c.len_utf8())
            .unwrap_or(1);
        search_from = pos + step;
        if search_from >= t.len() {
            break;
        }
    }

    best
}

pub fn substring_score(query: &str, text: &str) -> Option<i32> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let t = text.to_ascii_lowercase();
    let mut total = 0i32;
    for token in q.split_whitespace() {
        total += score_contiguous_token(token, &t)?;
    }
    Some(total)
}

pub fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let t = text.to_ascii_lowercase();
    let t_bytes = t.as_bytes();
    let mut total = 0i32;

    for token in q.split_whitespace() {
        // Tier 1: contiguous substring match (exact/whole-word/prefix always wins)
        if let Some(sub_score) = score_contiguous_token(token, &t) {
            total += sub_score;
            continue;
        }
        // Tier 2: subsequence match with gap penalty
        let mut ti = 0usize;
        let mut last_match: Option<usize> = None;
        let mut tok_score = 0i32;
        for tc in token.chars() {
            let mut found = None;
            while ti < t.len() {
                if let Some(ch) = t[ti..].chars().next() {
                    let cur = ti;
                    ti += ch.len_utf8();
                    if ch == tc {
                        found = Some(cur);
                        break;
                    }
                } else {
                    break;
                }
            }
            let pos = found?;
            tok_score += 6;
            if pos == 0 || is_word_sep(t_bytes[pos - 1]) {
                tok_score += 18;
            }
            if let Some(prev) = last_match {
                if pos == prev + 1 {
                    tok_score += 10;
                } else {
                    tok_score -= ((pos - prev - 1).min(12) as i32) * 2;
                }
            }
            last_match = Some(pos);
        }
        if token.len() >= 3 && tok_score <= 0 {
            return None;
        }
        total += tok_score.clamp(1, 500);
    }

    Some(total)
}

/// Safe recursive-descent inline calculator for Ctrl+K (`+ - * / % ^`, parens, `pi`, `e`, `0x`, `0b`).
/// Returns `Some((display_result, copy_value))` only when the expression has an operator or radix prefix.
pub fn eval_calculator(raw: &str) -> Option<(String, String)> {
    let s = raw.trim();
    if s.is_empty() || s.len() > 96 {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    let has_op = s
        .bytes()
        .any(|b| matches!(b, b'+' | b'-' | b'*' | b'/' | b'%' | b'^' | b'(' | b')'))
        || lower.starts_with("0x")
        || lower.starts_with("0b");
    if !has_op {
        return None;
    }

    struct Calc<'a> {
        bytes: &'a [u8],
        pos: usize,
        saw_op_or_radix: bool,
    }
    impl<'a> Calc<'a> {
        fn skip_ws(&mut self) {
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
        }
        fn peek(&mut self) -> Option<u8> {
            self.skip_ws();
            self.bytes.get(self.pos).copied()
        }
        fn parse_expr(&mut self) -> Option<f64> {
            let mut val = self.parse_term()?;
            while let Some(op @ (b'+' | b'-')) = self.peek() {
                self.pos += 1;
                self.saw_op_or_radix = true;
                let rhs = self.parse_term()?;
                val = if op == b'+' { val + rhs } else { val - rhs };
            }
            Some(val)
        }
        fn parse_term(&mut self) -> Option<f64> {
            let mut val = self.parse_power()?;
            while let Some(op @ (b'*' | b'/' | b'%')) = self.peek() {
                self.pos += 1;
                self.saw_op_or_radix = true;
                let rhs = self.parse_power()?;
                val = match op {
                    b'*' => val * rhs,
                    b'/' => {
                        if rhs == 0.0 {
                            return None;
                        }
                        val / rhs
                    }
                    _ => {
                        if rhs == 0.0 {
                            return None;
                        }
                        val % rhs
                    }
                };
            }
            Some(val)
        }
        fn parse_power(&mut self) -> Option<f64> {
            let base = self.parse_unary()?;
            if self.peek() == Some(b'^') {
                self.pos += 1;
                self.saw_op_or_radix = true;
                let exp = self.parse_power()?;
                return Some(base.powf(exp));
            }
            Some(base)
        }
        fn parse_unary(&mut self) -> Option<f64> {
            match self.peek() {
                Some(b'-') => {
                    self.pos += 1;
                    Some(-self.parse_unary()?)
                }
                Some(b'+') => {
                    self.pos += 1;
                    self.parse_unary()
                }
                _ => self.parse_primary(),
            }
        }
        fn parse_primary(&mut self) -> Option<f64> {
            let b = self.peek()?;
            if b == b'(' {
                self.pos += 1;
                let v = self.parse_expr()?;
                if self.peek() != Some(b')') {
                    return None;
                }
                self.pos += 1;
                return Some(v);
            }
            if b == b'0' && self.pos + 1 < self.bytes.len() {
                let next = self.bytes[self.pos + 1].to_ascii_lowercase();
                if next == b'x' {
                    self.pos += 2;
                    let start = self.pos;
                    while self.pos < self.bytes.len()
                        && (self.bytes[self.pos].is_ascii_hexdigit() || self.bytes[self.pos] == b'_')
                    {
                        self.pos += 1;
                    }
                    let txt = std::str::from_utf8(&self.bytes[start..self.pos])
                        .ok()?
                        .replace('_', "");
                    let n = i64::from_str_radix(&txt, 16).ok()?;
                    self.saw_op_or_radix = true;
                    return Some(n as f64);
                }
                if next == b'b' {
                    self.pos += 2;
                    let start = self.pos;
                    while self.pos < self.bytes.len()
                        && matches!(self.bytes[self.pos], b'0' | b'1' | b'_')
                    {
                        self.pos += 1;
                    }
                    let txt = std::str::from_utf8(&self.bytes[start..self.pos])
                        .ok()?
                        .replace('_', "");
                    let n = i64::from_str_radix(&txt, 2).ok()?;
                    self.saw_op_or_radix = true;
                    return Some(n as f64);
                }
            }
            if b.is_ascii_digit() || b == b'.' {
                let start = self.pos;
                let mut dot = false;
                while self.pos < self.bytes.len() {
                    let c = self.bytes[self.pos];
                    if c.is_ascii_digit() || c == b'_' {
                        self.pos += 1;
                    } else if c == b'.' && !dot {
                        dot = true;
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                let txt = std::str::from_utf8(&self.bytes[start..self.pos])
                    .ok()?
                    .replace('_', "");
                return txt.parse::<f64>().ok();
            }
            if b.is_ascii_alphabetic() {
                let start = self.pos;
                while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_alphabetic() {
                    self.pos += 1;
                }
                let ident = std::str::from_utf8(&self.bytes[start..self.pos])
                    .ok()?
                    .to_ascii_lowercase();
                return match ident.as_str() {
                    "pi" => Some(std::f64::consts::PI),
                    "e" => Some(std::f64::consts::E),
                    _ => None,
                };
            }
            None
        }
    }

    let mut calc = Calc {
        bytes: s.as_bytes(),
        pos: 0,
        saw_op_or_radix: false,
    };
    let val = calc.parse_expr()?;
    calc.skip_ws();
    if calc.pos != calc.bytes.len() || !calc.saw_op_or_radix || !val.is_finite() {
        return None;
    }

    let copy_val = if (val.fract()).abs() < 1e-12 && val.abs() < 1e15 {
        format!("{}", val.round() as i64)
    } else {
        let formatted = format!("{val:.10}");
        formatted
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    };
    let display = if (lower.starts_with("0x") || lower.starts_with("0b"))
        && val.fract().abs() < 1e-12
        && val.abs() < 1e15
    {
        let n = val.round() as i64;
        format!("= {copy_val} (0x{n:x})")
    } else {
        format!("= {copy_val}")
    };
    Some((display, copy_val))
}

/// Strips common cross-site tracking query parameters while keeping functional params & fragment.
/// Returns `Some(cleaned_url)` only if at least one parameter was removed.
pub fn strip_tracking_params(raw_url: &str) -> Option<String> {
    let mut url = Url::parse(raw_url.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let query = url.query()?.to_string();
    const EXACT_TRACKERS: &[&str] = &[
        "fbclid",
        "gclid",
        "dclid",
        "gbraid",
        "wbraid",
        "msclkid",
        "yclid",
        "mc_cid",
        "mc_eid",
        "igshid",
        "igsh",
        "_hsenc",
        "_hsmi",
        "mkt_tok",
        "vero_id",
        "oly_enc_id",
        "oly_anon_id",
    ];
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    let si_is_tracker = ["youtube.com", "youtu.be", "youtube-nocookie.com", "spotify.com"]
        .iter()
        .any(|d| host == *d || host.strip_suffix(d).is_some_and(|p| p.ends_with('.')));
    let is_tracker = |segment: &str| {
        let key = url::form_urlencoded::parse(segment.as_bytes())
            .next()
            .map(|(k, _)| k.to_ascii_lowercase())
            .unwrap_or_default();
        key.starts_with("utm_")
            || EXACT_TRACKERS.contains(&key.as_str())
            || (key == "si" && si_is_tracker)
    };
    // Work on the raw segments so the remaining parameters stay byte for byte the same.
    let segments: Vec<&str> = query.split('&').collect();
    let kept: Vec<&str> = segments.iter().copied().filter(|s| !is_tracker(s)).collect();
    if kept.len() == segments.len() {
        return None;
    }
    let kept = kept.join("&");
    url.set_query((!kept.is_empty()).then_some(kept.as_str()));
    Some(url.into())
}

/// Finds an inline omnibox completion for `typed` from known URL `candidates`.
/// Returns `(inline_display_text, full_navigable_url)` where `inline_display_text`
/// preserves the user's exact typed prefix casing.
pub fn find_inline_autocomplete(typed: &str, candidates: &[String]) -> Option<(String, String)> {
    if typed.is_empty() || typed.chars().any(char::is_whitespace) {
        return None;
    }

    let typed_lower = typed.to_ascii_lowercase();

    // Case 1: Explicit http:// or https:// scheme prefix
    if typed_lower.starts_with("http://") || typed_lower.starts_with("https://") {
        for cand in candidates {
            let cand_lower = cand.to_ascii_lowercase();
            if cand_lower.starts_with(&typed_lower)
                && cand.len() > typed.len()
                && cand.is_char_boundary(typed.len())
            {
                return Some((format!("{typed}{}", &cand[typed.len()..]), cand.clone()));
            }
        }
        return None;
    }

    // Case 2: Schemeless prefix — parse (scheme, rest, host) once per candidate
    let parsed: Vec<(&String, &str, &str, &str)> = candidates
        .iter()
        .filter_map(|cand| {
            let lower = cand.to_ascii_lowercase();
            let (scheme, offset) = if lower.starts_with("https://") {
                ("https://", 8)
            } else if lower.starts_with("http://") {
                ("http://", 7)
            } else {
                return None;
            };
            let rest = &cand[offset..];
            let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
            if host.is_empty() {
                None
            } else {
                Some((cand, scheme, rest, host))
            }
        })
        .collect();

    // Pass 1: When user has not typed '/', prefer bare host root completion
    // and avoid jumping into a deep subpage if they already typed the full host.
    if !typed.contains('/') {
        for &(_, scheme, _, host) in &parsed {
            let host_lower = host.to_ascii_lowercase();
            if let Some(stripped) = host
                .strip_prefix("www.")
                .or_else(|| host.strip_prefix("WWW."))
                .or_else(|| {
                    if host_lower.starts_with("www.") {
                        Some(&host[4..])
                    } else {
                        None
                    }
                })
            {
                let stripped_lower = stripped.to_ascii_lowercase();
                if stripped_lower.starts_with(&typed_lower)
                    && stripped.len() > typed.len()
                    && stripped.is_char_boundary(typed.len())
                {
                    return Some((
                        format!("{typed}{}", &stripped[typed.len()..]),
                        format!("{scheme}{host}/"),
                    ));
                }
            }
            if host_lower.starts_with(&typed_lower)
                && host.len() > typed.len()
                && host.is_char_boundary(typed.len())
            {
                return Some((
                    format!("{typed}{}", &host[typed.len()..]),
                    format!("{scheme}{host}/"),
                ));
            }
        }
        return None;
    }

    // Pass 2: Full host + path prefix
    for &(cand, _, rest, _) in &parsed {
        let rest_clean = rest.trim_end_matches('/');
        let rest_no_www = {
            let lower = rest_clean.to_ascii_lowercase();
            if lower.starts_with("www.") {
                &rest_clean[4..]
            } else {
                rest_clean
            }
        };
        for target in [rest_clean, rest_no_www] {
            let target_lower = target.to_ascii_lowercase();
            if target_lower.starts_with(&typed_lower)
                && target.len() > typed.len()
                && target.is_char_boundary(typed.len())
            {
                return Some((format!("{typed}{}", &target[typed.len()..]), cand.clone()));
            }
        }
    }

    None
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let bytes = s.as_bytes();
    let p = prefix.as_bytes();
    if bytes.len() >= p.len() && bytes[..p.len()].eq_ignore_ascii_case(p) {
        Some(&s[p.len()..])
    } else {
        None
    }
}

fn is_localhost_or_loopback(lower: &str) -> bool {
    for prefix in ["localhost", "127.0.0.1", "[::1]"] {
        if lower
            .strip_prefix(prefix)
            .is_some_and(|r| r.is_empty() || r.starts_with(':') || r.starts_with('/'))
        {
            return true;
        }
    }
    false
}

fn looks_like_domain(s: &str) -> bool {
    let host_part = s.split(['/', '?', '#']).next().unwrap_or(s);
    let host_no_port = host_part.split(':').next().unwrap_or(host_part);

    if host_no_port.starts_with('.') || host_no_port.ends_with('.') || !host_no_port.contains('.') {
        return false;
    }

    // Check IPv4
    if host_no_port.parse::<std::net::Ipv4Addr>().is_ok() {
        return true;
    }

    let labels: Vec<&str> = host_no_port.split('.').collect();
    if labels.iter().any(|l| l.is_empty()) {
        return false;
    }

    let valid_chars = labels.iter().all(|label| {
        !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
    });
    if !valid_chars {
        return false;
    }

    // TLD should be at least 2 ASCII alphabetic characters (or punycode xn--)
    let tld = labels.last().copied().unwrap_or("");
    (tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()))
        || (tld.len() > 4 && tld.to_ascii_lowercase().starts_with("xn--"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_newtab() {
        assert_eq!(resolve_input(""), NEWTAB_URL);
        assert_eq!(resolve_input("   "), NEWTAB_URL);
        assert_eq!(resolve_input("edgey://newtab"), NEWTAB_URL);
        assert_eq!(resolve_input("EDGEY://NEWTAB"), NEWTAB_URL);
        assert_eq!(resolve_input("edgey://downloads"), DOWNLOADS_URL);
        assert_eq!(resolve_input("EDGEY://DOWNLOADS"), DOWNLOADS_URL);
        assert_eq!(extract_host(DOWNLOADS_URL), "");
        assert_eq!(resolve_input("edgey://history"), HISTORY_URL);
        assert_eq!(resolve_input("EDGEY://HISTORY"), HISTORY_URL);
        assert_eq!(extract_host(HISTORY_URL), "");
        assert_eq!(resolve_input("edgey://bookmarks"), BOOKMARKS_URL);
        assert_eq!(resolve_input("EDGEY://BOOKMARKS"), BOOKMARKS_URL);
        assert_eq!(extract_host(BOOKMARKS_URL), "");
        assert_eq!(resolve_input("edgey://passwords"), PASSWORDS_URL);
        assert_eq!(resolve_input("EDGEY://PASSWORDS"), PASSWORDS_URL);
        assert_eq!(extract_host(PASSWORDS_URL), "");
        assert_eq!(resolve_input("edgey://extensions"), EXTENSIONS_URL);
        assert_eq!(resolve_input("EDGEY://EXTENSIONS"), EXTENSIONS_URL);
        assert_eq!(extract_host(EXTENSIONS_URL), "");
        assert!(is_internal_url("edgey://extensions"));
        assert!(is_internal_url("edgey://settings#agents"));
        assert!(!is_internal_url("https://example.com"));
    }

    #[test]
    fn google_default_search() {
        assert_eq!(
            resolve_input("rust webview2"),
            "https://www.google.com/search?q=rust+webview2"
        );
        assert_eq!(
            resolve_input("hello"),
            "https://www.google.com/search?q=hello"
        );
        assert_eq!(
            resolve_input("3.14"),
            "https://www.google.com/search?q=3.14"
        );
    }

    #[test]
    fn search_keywords() {
        assert_eq!(
            resolve_input("g opera gestures"),
            "https://www.google.com/search?q=opera+gestures"
        );
        assert_eq!(
            resolve_input("yt rust async"),
            "https://www.youtube.com/results?search_query=rust+async"
        );
        assert_eq!(
            resolve_input("W WebView2"),
            "https://en.wikipedia.org/wiki/Special:Search?search=WebView2"
        );
        assert_eq!(
            resolve_input("gh brave/adblock-rust"),
            "https://github.com/search?q=brave%2Fadblock-rust"
        );
    }

    #[test]
    fn custom_keywords_and_preview() {
        let keywords = vec![SearchKeyword {
            keyword: "cr".into(),
            name: "crates.io".into(),
            url_template: "https://crates.io/search?q={query}".into(),
        }];
        let preview = match_keyword_preview("CR rusqlite bundled", &keywords).unwrap();
        assert_eq!(preview.0, "crates.io");
        assert_eq!(preview.1, "rusqlite bundled");
        assert_eq!(preview.2, "https://crates.io/search?q=rusqlite+bundled");
        assert_eq!(
            resolve_input_with_keywords("cr adblock", &keywords),
            "https://crates.io/search?q=adblock"
        );
    }

    #[test]
    fn domains_localhost_and_schemes() {
        assert_eq!(resolve_input("github.com"), "https://github.com");
        assert_eq!(
            resolve_input("docs.rs/adblock/latest"),
            "https://docs.rs/adblock/latest"
        );
        assert_eq!(resolve_input("localhost:3000"), "http://localhost:3000");
        assert_eq!(
            resolve_input("127.0.0.1:8080/api"),
            "http://127.0.0.1:8080/api"
        );
        assert_eq!(resolve_input("http://example.com"), "http://example.com");
        assert_eq!(resolve_input("https://example.com"), "https://example.com");
        assert_eq!(resolve_input("192.168.1.1"), "https://192.168.1.1");
        assert!(is_direct_url("github.com"));
        assert!(!is_direct_url("rust webview2"));
        assert!(is_direct_url("magnet:?xt=urn:btih:deadbeef"));
        assert!(is_direct_url(r"C:\docs\my page.html"));
        assert!(is_direct_url(r"\\server\share\page.html"));
    }

    #[test]
    fn host_extraction() {
        assert_eq!(extract_host("https://www.Example.com/path"), "www.example.com");
        assert_eq!(extract_host(NEWTAB_URL), "");
    }

    #[test]
    fn inline_autocomplete_behaviors() {
        let cands = vec![
            "https://github.com/brave/adblock-rust".to_string(),
            "https://www.youtube.com/watch?v=abc".to_string(),
            "http://example.com/docs".to_string(),
        ];

        // Prefers bare host root even when candidate is a deep URL
        assert_eq!(
            find_inline_autocomplete("git", &cands),
            Some(("github.com".to_string(), "https://github.com/".to_string()))
        );

        // Preserves typed casing
        assert_eq!(
            find_inline_autocomplete("Git", &cands),
            Some(("Github.com".to_string(), "https://github.com/".to_string()))
        );

        // Strips www. for schemeless host matching
        assert_eq!(
            find_inline_autocomplete("yo", &cands),
            Some((
                "youtube.com".to_string(),
                "https://www.youtube.com/".to_string()
            ))
        );

        // Path completion when '/' is included
        assert_eq!(
            find_inline_autocomplete("github.com/bra", &cands),
            Some((
                "github.com/brave/adblock-rust".to_string(),
                "https://github.com/brave/adblock-rust".to_string()
            ))
        );

        // Explicit scheme completion
        assert_eq!(
            find_inline_autocomplete("https://git", &cands),
            Some((
                "https://github.com/brave/adblock-rust".to_string(),
                "https://github.com/brave/adblock-rust".to_string()
            ))
        );

        // Ignores whitespace/keyword queries and exact matches
        assert_eq!(find_inline_autocomplete("g foo", &cands), None);
        assert_eq!(find_inline_autocomplete("g ", &cands), None);
        assert_eq!(find_inline_autocomplete(" g", &cands), None);
        assert_eq!(find_inline_autocomplete("git ", &cands), None);
        assert_eq!(find_inline_autocomplete("rust lang", &cands), None);
        assert_eq!(find_inline_autocomplete("github.com", &cands), None);
        assert_eq!(find_inline_autocomplete("", &cands), None);
    }

    #[test]
    fn fuzzy_score_ranks_word_starts_and_subsequences() {
        let exact = fuzzy_score("github", "GitHub").unwrap();
        let multi = fuzzy_score("gh ad", "github.com/brave/adblock-rust").unwrap();
        assert!(exact > 0);
        assert!(multi > 0);
        assert!(fuzzy_score("zzz", "github.com").is_none());
    }

    #[test]
    fn palette_exact_word_beats_scattered_subtitle() {
        let ws_main = fuzzy_score("main", "Switch to Workspace: Main").unwrap();
        let domain = fuzzy_score("main", "Clear Site Data for This Domain").unwrap();
        assert!(ws_main > domain);
        assert!(substring_score("main", "Clean Carbon Matte reading overlay (Ctrl+Alt+R)").is_none());
        assert!(fuzzy_score("main", "Toggle Reader Mode").is_none());
        assert!(fuzzy_score("trm", "Toggle Reader Mode").is_some());
        assert!(
            ws_main
                > fuzzy_score("main", "Clean Carbon Matte reading overlay (Ctrl+Alt+R)")
                    .unwrap_or(0)
        );
    }

    #[test]
    fn inline_calculator_expressions() {
        assert_eq!(
            eval_calculator("1280 * 0.8"),
            Some(("= 1024".to_string(), "1024".to_string()))
        );
        assert_eq!(
            eval_calculator("(2 + 3) ^ 2"),
            Some(("= 25".to_string(), "25".to_string()))
        );
        assert_eq!(
            eval_calculator("0xff"),
            Some(("= 255 (0xff)".to_string(), "255".to_string()))
        );
        assert_eq!(eval_calculator("hello world"), None);
        assert_eq!(eval_calculator("42"), None);
        assert_eq!(eval_calculator("1 / 0"), None);
    }

    #[test]
    fn strip_tracking_params_cleans_only_trackers() {
        assert_eq!(
            strip_tracking_params("https://example.com/post?id=7&utm_source=x&fbclid=abc#sec"),
            Some("https://example.com/post?id=7#sec".to_string())
        );
        assert_eq!(
            strip_tracking_params("https://youtu.be/abc?si=12345"),
            Some("https://youtu.be/abc".to_string())
        );
        assert_eq!(
            strip_tracking_params("https://example.com/search?q=rust&page=2"),
            None
        );
        // `si` is only a tracker on some sites, and other parameters keep their exact encoding.
        assert_eq!(strip_tracking_params("https://example.com/list?si=50&page=2"), None);
        assert_eq!(
            strip_tracking_params("https://example.com/a?q=x%20y&flag&utm_source=n&sig=a%2Bb"),
            Some("https://example.com/a?q=x%20y&flag&sig=a%2Bb".to_string())
        );
    }

    #[test]
    fn resolves_magnet_and_windows_file_paths() {
        assert_eq!(
            resolve_input("magnet:?xt=urn:btih:deadbeef"),
            "magnet:?xt=urn:btih:deadbeef"
        );
        assert_eq!(
            resolve_input(r"C:\Users\test\My Page.html"),
            "file:///C:/Users/test/My%20Page.html"
        );
        assert_eq!(
            resolve_input("D:/docs/sample.pdf"),
            "file:///D:/docs/sample.pdf"
        );
    }

    #[test]
    fn resolves_embedded_images_directly() {
        // Must never fall through to a web search, which would send the image to Google.
        let img = "data:image/png;base64,iVBORw0KGgo=";
        assert_eq!(resolve_input(img), img);
        assert_eq!(resolve_input_with_keywords(img, &[]), img);
    }

    #[test]
    fn resolves_chrome_extension_urls_directly() {
        let ext_url = "chrome-extension://lfoeajgcchlidpicbabpmckkejpckcfb/src/options/index.html";
        assert_eq!(resolve_input(ext_url), ext_url);
        assert!(is_direct_url(ext_url));
    }

    #[test]
    fn viewer_url_is_internal() {
        assert!(is_internal_url(VIEWER_URL));
        assert!(is_internal_url("EDGEY://VIEWER#top"));
    }
}
