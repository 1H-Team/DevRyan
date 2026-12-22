//! `desktop.notification`: what the server wants the user told by the system.

use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub body: String,
    /// The session a click opens.
    pub session: Option<String>,
    /// Only if no window of the app has the keyboard.
    pub only_unfocused: bool,
}

impl Notice {
    /// The payload with today's rules (`packages/electron/native-notifications.mjs`): it may be wrapped in
    /// `payload`, and only what is there is said.
    pub(crate) fn read(value: &Value) -> Self {
        let of = |key: &str| value["payload"].get(key).or(value.get(key)).unwrap_or(&Value::Null);
        let text = |key: &str| of(key).as_str().map(str::trim).filter(|text| !text.is_empty());
        Self {
            title: text("title").unwrap_or("DevRyan").into(),
            body: of("body").as_str().unwrap_or_default().into(),
            session: text("sessionId").map(str::to_owned),
            only_unfocused: *of("requireHidden") == true || *of("require_hidden") == true,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_payload_is_read_flat_or_wrapped() {
        let payload = json!({ "title": " Done ", "body": "It is", "sessionId": "ses_1", "requireHidden": true });
        let notice = Notice {
            title: "Done".into(),
            body: "It is".into(),
            session: Some("ses_1".into()),
            only_unfocused: true,
        };
        assert_eq!(Notice::read(&payload), notice);
        assert_eq!(Notice::read(&json!({ "payload": payload })), notice);
        let bare = Notice::read(&json!({ "title": " ", "sessionId": 7 }));
        assert_eq!((&*bare.title, &*bare.body, bare.session, bare.only_unfocused), ("DevRyan", "", None, false));
        assert_eq!(Notice::read(&Value::Null).title, "DevRyan");
    }
}
