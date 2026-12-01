//! Widgets: small pieces of plain HTML a script shows on a voice device (see
//! `execute_javascript`'s `device` global and `frontend::talk`). The harness knows nothing
//! about what they are for; it keeps the active ones per device, sends them to the page
//! (which sanitizes the HTML) and routes a touch on a widget's button to an exported function
//! of the module that showed it.

// Only scripts (feature `javascript`) show widgets; the page protocol is always there.
#![cfg_attr(not(feature = "javascript"), allow(dead_code))]

use rig_core::serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// Active widgets per device.
pub const MAX_WIDGETS: usize = 20;
/// The HTML of one widget; it is meant to be a few lines.
pub const MAX_HTML: usize = 8 * 1024;
const MAX_ID: usize = 64;

/// What a script that runs later (a scheduled job, a widget's button) may do: the hosts its
/// `fetch` may reach and whether it may change data there. It is what the call that created
/// the job or widget had, never more, and nobody is asked when it runs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rights {
    pub hosts: Vec<String>,
    pub writes: bool,
}

impl Rights {
    pub fn to_json(&self) -> Value {
        json!({"hosts": self.hosts, "writes": self.writes})
    }

    pub fn from_json(value: &Value) -> Self {
        Self {
            hosts: value["hosts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|h| h.as_str().map(str::to_owned))
                .collect(),
            writes: value["writes"].as_bool().unwrap_or(false),
        }
    }
}

/// One widget on a device.
#[derive(Clone, Debug, PartialEq)]
pub struct Widget {
    pub id: String,
    pub html: String,
    /// The page plays a looping beep while this widget is there.
    pub alarm: bool,
    /// The `skill:` module whose exports answer the buttons.
    pub module: Option<String>,
    /// Action name of a button (`data-action`) to the name of the exported function.
    pub on: BTreeMap<String, String>,
    /// Passed to the function as its first argument.
    pub args: Value,
    /// What the functions may do.
    pub rights: Rights,
}

impl Widget {
    /// The module and function that answer `action`, if the widget has one.
    pub fn handler(&self, action: &str) -> Option<(&str, &str)> {
        let function = self.on.get(action)?;
        Some((self.module.as_deref()?, function))
    }

    /// The message that makes the page show it. `now` (the server's clock, in milliseconds)
    /// lets the page correct its own clock for countdowns.
    pub fn event(&self, now: u64) -> Value {
        json!({"type": "widget", "id": self.id, "html": self.html, "alarm": self.alarm, "now": now})
    }

    /// What a script sees of it.
    pub fn to_script(&self) -> Value {
        let on: Map<String, Value> = self.on.iter().map(|(a, f)| (a.clone(), json!(f))).collect();
        json!({"id": self.id, "html": self.html, "alarm": self.alarm, "module": self.module, "on": on, "args": self.args})
    }
}

/// Whether `id` is something a widget may be called.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
}

/// The `data-src` of every `<video>`, `<audio>` and `<img>` in `html`. The page builds the real
/// element from it, so this is what a widget makes the device load.
pub fn media_sources(html: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let mut sources = Vec::new();
    for tag in ["<video", "<audio", "<img"] {
        let mut from = 0;
        while let Some(at) = lower[from..].find(tag) {
            let start = from + at + tag.len();
            from = start;
            // `<videos>` is not a video; the name ends at whitespace, `/` or `>`.
            if !lower[start..].starts_with(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>') {
                continue;
            }
            let end = start + lower[start..].find('>').unwrap_or(lower.len() - start);
            sources.push(attribute(&html[start..end], "data-src").unwrap_or_default());
        }
    }
    sources
}

/// The value of attribute `name` in the text of a tag (quoted or not); `None` if it has none.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = lower[from..].find(name) {
        let start = from + at;
        from = start + name.len();
        let before_ok = lower[..start].ends_with(|c: char| c.is_ascii_whitespace() || c == '"' || c == '\'');
        let rest = tag[from..].trim_start();
        let Some(value) = rest.strip_prefix('=').filter(|_| before_ok) else { continue };
        let value = value.trim_start();
        return Some(match value.chars().next() {
            Some(q @ ('"' | '\'')) => value[1..].split(q).next().unwrap_or_default().to_owned(),
            _ => value.split(|c: char| c.is_ascii_whitespace()).next().unwrap_or_default().to_owned(),
        });
    }
    None
}

/// Whether `source` is an https URL on one of `hosts` (the setting `talk.media_hosts`). The
/// page applies the same rule, since it is the one that sanitizes.
pub fn media_allowed(source: &str, hosts: &[String]) -> bool {
    let Ok(url) = reqwest::Url::parse(source) else { return false };
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(|host| hosts.iter().any(|h| h.eq_ignore_ascii_case(host)))
}

/// Refuses a widget whose video, audio or image is not on an allowed host, naming the setting, so
/// that the script (and the model behind it) learns what to ask the user for.
pub fn check_media(html: &str, hosts: &[String]) -> Result<(), String> {
    for source in media_sources(html) {
        if media_allowed(&source, hosts) {
            continue;
        }
        let shown: String = source.chars().take(120).collect();
        let host = reqwest::Url::parse(&source).ok().and_then(|u| u.host_str().map(str::to_owned));
        return Err(match host {
            Some(host) if source.starts_with("https:") => format!(
                "the widget's media host {host:?} is not allowed: add it to `talk.media_hosts` (settings page, or AGENT_TALK_MEDIA_HOSTS)"
            ),
            _ => format!("the widget's media source {shown:?} must be an https URL on a host of `talk.media_hosts`"),
        });
    }
    Ok(())
}

/// The active widgets of one device, in the order they were first shown.
#[derive(Default)]
pub struct Widgets(Vec<Widget>);

impl Widgets {
    /// Shows `widget`; one with the same id is replaced in place.
    pub fn put(&mut self, widget: Widget) -> Result<(), String> {
        if !valid_id(&widget.id) {
            return Err(format!("widget id {:?} must be 1-{MAX_ID} letters, digits or - _ . :", widget.id));
        }
        if widget.html.len() > MAX_HTML {
            return Err(format!("the widget's html is longer than {MAX_HTML} bytes"));
        }
        if let Some(slot) = self.0.iter_mut().find(|w| w.id == widget.id) {
            *slot = widget;
        } else if self.0.len() >= MAX_WIDGETS {
            return Err(format!("a device shows at most {MAX_WIDGETS} widgets"));
        } else {
            self.0.push(widget);
        }
        Ok(())
    }

    /// Removes a widget; whether there was one.
    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.0.len();
        self.0.retain(|w| w.id != id);
        self.0.len() != before
    }

    pub fn get(&self, id: &str) -> Option<&Widget> {
        self.0.iter().find(|w| w.id == id)
    }

    pub fn list(&self) -> Vec<Widget> {
        self.0.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn widget(id: &str) -> Widget {
        Widget {
            id: id.into(),
            html: "<p>x</p>".into(),
            alarm: false,
            module: Some("skill:a/b.js".into()),
            on: BTreeMap::from([("stop".to_owned(), "stopIt".to_owned())]),
            args: json!({"n": 1}),
            rights: Rights::default(),
        }
    }

    #[test]
    fn an_action_routes_to_the_function_of_the_widgets_module() {
        let w = widget("a");
        assert_eq!(w.handler("stop"), Some(("skill:a/b.js", "stopIt")));
        assert_eq!(w.handler("other"), None);
        // Without a module nothing can be called.
        assert_eq!(Widget { module: None, ..w }.handler("stop"), None);
    }

    #[test]
    fn widgets_are_replaced_in_place_and_limited() {
        let mut widgets = Widgets::default();
        widgets.put(widget("a")).unwrap();
        widgets.put(widget("b")).unwrap();
        widgets.put(Widget { html: "<p>new</p>".into(), ..widget("a") }).unwrap();
        let ids: Vec<_> = widgets.list().into_iter().map(|w| (w.id, w.html)).collect();
        assert_eq!(ids, [("a".into(), "<p>new</p>".into()), ("b".into(), "<p>x</p>".into())]);
        assert!(widgets.remove("a") && !widgets.remove("a"));
        assert!(widgets.get("b").is_some() && widgets.get("a").is_none());

        assert!(widgets.put(widget("bad id")).is_err());
        assert!(widgets.put(Widget { html: "x".repeat(MAX_HTML + 1), ..widget("c") }).is_err());
        for n in 0..MAX_WIDGETS {
            let _ = widgets.put(widget(&format!("w{n}")));
        }
        assert!(widgets.put(widget("one-too-many")).unwrap_err().contains("at most"));
        // Replacing is fine when the device is full.
        assert!(widgets.put(widget("w0")).is_ok());
    }

    fn hosts(list: &[&str]) -> Vec<String> {
        list.iter().map(|h| h.to_string()).collect()
    }

    #[test]
    fn media_sources_are_found_in_video_and_audio_tags() {
        let html = r#"<h2>x</h2><VIDEO data-src="https://a.example/v.mp4" data-on-ended="close"></VIDEO><audio class=x data-src='https://b.example/a.mp3'/><videos data-src="https://c/">"#;
        assert_eq!(media_sources(html), ["https://a.example/v.mp4", "https://b.example/a.mp3"]);
        assert_eq!(media_sources(r#"<img data-src="https://p.example/1.jpg"><imgs data-src="x">"#), ["https://p.example/1.jpg"]);
        assert!(check_media(r#"<img data-src="https://p.example/1.jpg">"#, &[]).is_err());
        assert!(check_media(r#"<IMG data-src="https://p.example/1.jpg"/>"#, &["p.example".into()]).is_ok());
        // A media tag without a source is reported as an empty one, so that it is refused.
        assert_eq!(media_sources("<video></video>"), [""]);
        assert!(media_sources("<p data-src=\"https://a.example\">x</p><button data-action=video>x</button>").is_empty());
    }

    #[test]
    fn only_https_media_on_allowed_hosts_pass() {
        let allowed = hosts(&["cdn.example"]);
        let ok = |src: &str| check_media(&format!("<video data-src=\"{src}\"></video>"), &allowed);
        assert!(ok("https://cdn.example/a/b.mp4").is_ok());
        assert!(ok("https://CDN.example:8443/b.mp4?x=1").is_ok());
        assert!(check_media("<p>no media</p>", &[]).is_ok());
        assert!(ok("https://other.example/b.mp4").unwrap_err().contains("talk.media_hosts"));
        assert!(ok("https://other.example/b.mp4").unwrap_err().contains("other.example"));
        for bad in ["http://cdn.example/b.mp4", "//cdn.example/b.mp4", "javascript:alert(1)", "https://cdn.example@evil.example/b.mp4", "https://evil.example\\@cdn.example/", "", "cdn.example/b.mp4"] {
            assert!(ok(bad).is_err(), "{bad}");
        }
        // With no hosts configured nothing passes.
        assert!(check_media("<audio data-src=\"https://cdn.example/a.mp3\"></audio>", &[]).is_err());
    }

    #[test]
    fn rights_survive_json() {
        let rights = Rights { hosts: vec!["a.example".into()], writes: true };
        assert_eq!(Rights::from_json(&rights.to_json()), rights);
        assert_eq!(Rights::from_json(&json!({})), Rights::default());
    }

    #[test]
    fn the_page_gets_the_html_and_the_servers_clock() {
        let event = widget("a").event(1234);
        assert_eq!(event, json!({"type": "widget", "id": "a", "html": "<p>x</p>", "alarm": false, "now": 1234}));
    }
}
