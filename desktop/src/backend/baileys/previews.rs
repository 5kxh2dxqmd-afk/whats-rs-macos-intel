//! Composer previews are fetched on the desktop, with live permission from the phone.

use base64::{Engine as _, engine::general_purpose::STANDARD};

use super::{Event, Ui, Value, Worker, json};
use crate::model::ComposedPreview;
use crate::safety::{first_link, preview_url};

#[derive(Default)]
pub(super) struct State {
    allowed: bool,
    fetch: Option<tokio::task::JoinHandle<()>>,
}

impl State {
    fn cancel(&mut self) {
        if let Some(fetch) = self.fetch.take() {
            fetch.abort();
        }
    }

    fn set_allowed(&mut self, ui: &Ui, allowed: bool) {
        self.allowed = allowed;
        if !allowed {
            self.cancel();
        }
        ui.emit(Event::LinkPreviewsDisabled(!allowed));
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub(super) fn reset(w: &mut Worker<'_>) {
    w.previews.set_allowed(w.ui, false);
}

pub(super) fn event(w: &mut Worker<'_>, value: &Value) {
    let allowed = w.link.is_connected() && value["disabled"].as_bool() == Some(false);
    w.previews.set_allowed(w.ui, allowed);
}

pub(super) fn fetch(w: &mut Worker<'_>, url: String) {
    w.previews.cancel();
    let Some(target) = safe_url(&url).filter(|_| {
        w.previews.allowed && w.link.is_connected() && !crate::proxy::preview_proxy_blocks_direct()
    }) else {
        w.ui.emit(Event::LinkPreview { url, preview: None });
        return;
    };

    let ui = Ui {
        events: w.ui.events.clone(),
        waker: w.ui.waker.clone(),
    };
    w.previews.fetch = Some(tokio::spawn(async move {
        let preview = if direct_route(&target) {
            super::super::worker::fetch_link_preview(url.clone()).await
        } else {
            None
        };
        ui.emit(Event::LinkPreview { url, preview });
    }));
}

fn direct_route(url: &reqwest::Url) -> bool {
    // The legacy helper checks and pins DNS only for direct requests. The
    // Baileys desktop worker refuses desktop previews whenever a proxy is set.
    !crate::proxy::preview_proxy_blocks_direct()
        && crate::proxy::from_settings().is_none()
        && url.host_str().and_then(crate::proxy::from_env).is_none()
}

fn safe_url(value: &str) -> Option<reqwest::Url> {
    let parsed = reqwest::Url::parse(&preview_url(value)?).ok()?;
    (parsed.username().is_empty()
        && parsed.password().is_none()
        && super::super::worker::link_preview_host_allowed(&parsed))
    .then_some(parsed)
}

pub(super) fn outgoing(w: &Worker<'_>, text: &str, preview: Option<ComposedPreview>) -> Value {
    if !w.link.is_connected() {
        return Value::Null;
    }
    send_preview(w.previews.allowed, text, preview).unwrap_or(Value::Null)
}

fn send_preview(allowed: bool, text: &str, preview: Option<ComposedPreview>) -> Option<Value> {
    let composed = preview.filter(|_| allowed)?;
    let matched = first_link(text)?;
    let url = safe_url(&matched)?;
    if safe_url(&composed.preview.url)? != url {
        return None;
    }
    let title = composed.preview.title.as_deref().unwrap_or(url.as_str());
    Some(json!({
        "url": url.as_str(),
        "matchedText": matched,
        "title": title,
        "description": composed.preview.description,
        "jpeg": composed.thumbnail.map(|bytes| STANDARD.encode(bytes)),
    }))
}

pub(super) fn sent(message: &mut Value, result: &Value) {
    if result["link"].is_object() {
        message["link"] = result["link"].clone();
        if result["thumb"].is_string() {
            message["thumb"] = result["thumb"].clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::LinkPreview;

    fn card(url: &str) -> ComposedPreview {
        ComposedPreview {
            preview: LinkPreview {
                url: url.into(),
                title: Some("Fixture".into()),
                description: Some("Example description".into()),
            },
            thumbnail: Some(vec![0xff, 0xd8, 0xff, 0xd9]),
        }
    }

    #[test]
    fn an_unconfirmed_or_replaced_first_link_never_carries_a_preview() {
        let link = "https://example.com/";
        assert!(!State::default().allowed);
        assert!(send_preview(false, link, Some(card(link))).is_none());
        assert!(send_preview(true, link, None).is_none());
        let edited = "https://example.org/ then https://example.com/";
        assert!(send_preview(true, edited, Some(card(link))).is_none());
        assert!(send_preview(true, link, Some(card("https://example.org/"))).is_none());
    }

    #[test]
    fn a_confirmed_preview_uses_the_exact_link_in_the_message() {
        let preview = send_preview(
            true,
            "See (https://EXAMPLE.com).",
            Some(card("https://example.com/")),
        )
        .unwrap();
        assert_eq!(preview["url"], "https://example.com/");
        assert_eq!(preview["matchedText"], "https://EXAMPLE.com");
        assert_eq!(preview["title"], "Fixture");
        assert_eq!(preview["description"], "Example description");
        assert_eq!(preview["jpeg"], "/9j/2Q==");
    }

    #[test]
    fn local_and_credentialed_urls_fail_before_a_fetch() {
        for url in [
            "http://localhost./",
            "http://0x7f000001/",
            "http://10.0.0.1/",
            "http://169.254.169.254/",
            "http://[::ffff:192.168.1.5]/",
            "http://printer.local/",
            "https://user:password@example.com/",
            "file:///secret",
        ] {
            assert!(safe_url(url).is_none(), "{url}");
            assert!(send_preview(true, url, Some(card(url))).is_none(), "{url}");
        }
    }

    #[test]
    fn fallback_only_uses_the_preview_confirmed_by_the_bridge() {
        let mut message = json!({ "text": "https://example.com/" });
        sent(&mut message, &json!({ "ts": 10, "thumb": "ignored" }));
        assert_eq!(message, json!({ "text": "https://example.com/" }));
        let link = json!({ "url": "https://example.com/", "title": "A page" });
        sent(
            &mut message,
            &json!({ "ts": 10, "link": link, "thumb": "/9j/2Q==" }),
        );
        assert_eq!(message["link"], link);
        assert_eq!(message["thumb"], "/9j/2Q==");
    }

    #[test]
    fn proxy_mode_refuses_desktop_preview_fetches() {
        let _lock = crate::proxy::PREVIEW_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        crate::proxy::configure("http://proxy.invalid:8080");
        let url = reqwest::Url::parse("https://example.com/").unwrap();
        assert!(!direct_route(&url));
        crate::proxy::block_preview_proxy();
        assert!(!direct_route(&url));
        crate::proxy::configure("");
    }
}
