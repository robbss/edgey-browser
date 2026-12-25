//! Copies the article on a page so it can be read later without a connection.

use crate::webview::call_cdp_method;
use serde::Deserialize;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;

const CAPTURE_JS: &str = concat!(
    "(() => {\n",
    include_str!("../assets/article.js"),
    include_str!("../assets/read_later_capture.js"),
    "\n})()"
);
/// Limits in base64 characters.
const MAX_IMAGE: usize = 6 << 20;
const MAX_IMAGES_TOTAL: usize = 24 << 20;
const MAX_HTML: usize = 4 << 20;

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Article {
    pub url: String,
    pub title: String,
    pub site: String,
    /// Not to be trusted: it comes from a website. `readlater.html` shows it in a frame that can't
    /// run scripts or load anything.
    pub html: String,
    pub text: String,
    /// `data:` addresses for the numbered images in `html`, empty where an image is missing.
    pub images: Vec<String>,
}

type Done = Box<dyn FnOnce(Result<Article, String>)>;

/// Reads the article from the page. Images come from what the page already loaded.
pub fn capture(webview: &ICoreWebView2, done: impl FnOnce(Result<Article, String>) + 'static) {
    let done: Done = Box::new(done);
    let wv = webview.clone();
    call_cdp_method(
        webview,
        "Runtime.evaluate",
        &json!({"expression": CAPTURE_JS, "awaitPromise": true, "returnByValue": true}).to_string(),
        move |res| match res.and_then(parse_article) {
            Ok(article) if article.images.is_empty() => done(Ok(article)),
            Ok(article) => load_images(&wv, article, done),
            Err(e) => done(Err(e)),
        },
    );
}

fn parse_article(mut reply: Value) -> Result<Article, String> {
    let article: Article = serde_json::from_value(reply["result"]["value"].take())
        .map_err(|e| format!("The page could not be read: {e}"))?;
    if article.html.len() > MAX_HTML {
        return Err("The page is too long".into());
    }
    Ok(article)
}

fn load_images(webview: &ICoreWebView2, article: Article, done: Done) {
    let wv = webview.clone();
    // Reading loaded files needs the Page domain, which also tells us the frame.
    call_cdp_method(webview, "Page.enable", "{}", |_| {});
    call_cdp_method(webview, "Page.getFrameTree", "{}", move |res| {
        let frame = res
            .ok()
            .and_then(|v| v["frameTree"]["frame"]["id"].as_str().map(str::to_string))
            .unwrap_or_default();
        struct Pending {
            article: Article,
            left: usize,
            size: usize,
            done: Option<Done>,
        }
        let sources: Vec<String> = article.images.clone();
        let pending = Rc::new(RefCell::new(Pending {
            left: sources.len(),
            article,
            size: 0,
            done: Some(done),
        }));
        for (i, src) in sources.into_iter().enumerate() {
            let pending = pending.clone();
            let wv_end = wv.clone();
            let store = move |data: Option<String>| {
                let mut p = pending.borrow_mut();
                let data = data.filter(|d| {
                    d.len() <= MAX_IMAGE && p.size + d.len() <= MAX_IMAGES_TOTAL
                });
                p.size += data.as_ref().map_or(0, String::len);
                p.article.images[i] = data.unwrap_or_default();
                p.left -= 1;
                if p.left == 0 {
                    let article = std::mem::take(&mut p.article);
                    let done = p.done.take();
                    drop(p);
                    call_cdp_method(&wv_end, "Page.disable", "{}", |_| {});
                    if let Some(done) = done {
                        done(Ok(article));
                    }
                }
            };
            if src.starts_with("data:") {
                store(Some(src));
                continue;
            }
            call_cdp_method(
                &wv,
                "Page.getResourceContent",
                &json!({"frameId": frame, "url": src}).to_string(),
                move |res| store(res.ok().and_then(|v| image_data_uri(&v))),
            );
        }
    });
}

fn image_data_uri(reply: &Value) -> Option<String> {
    if reply["base64Encoded"].as_bool() != Some(true) {
        return None;
    }
    let content = reply["content"].as_str().filter(|c| !c.is_empty())?;
    // Browsers recognise photo formats from the bytes, but SVG has to be named. An SVG starts with
    // `<`, sometimes after a byte order mark.
    let svg = content.starts_with("77u/")
        || (content.starts_with('P') && matches!(content.as_bytes().get(1), Some(b'A'..=b'P')));
    let kind = if svg { "svg+xml" } else { "png" };
    Some(format!("data:image/{kind};base64,{content}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_kinds_are_recognised() {
        let uri = |c: &str| image_data_uri(&json!({"base64Encoded": true, "content": c}));
        assert!(uri("PHN2ZyB4").unwrap().starts_with("data:image/svg+xml;base64,PHN2"));
        assert!(uri("PD94bWwg").unwrap().starts_with("data:image/svg+xml;"));
        assert!(uri("iVBORw0K").unwrap().starts_with("data:image/png;"));
        assert!(uri("/9j/4AAQ").unwrap().starts_with("data:image/png;"));
        assert_eq!(uri(""), None);
        assert_eq!(image_data_uri(&json!({"base64Encoded": false, "content": "x"})), None);
    }
}
