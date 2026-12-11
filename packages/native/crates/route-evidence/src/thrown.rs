//! A thrown JavaScript error as the routes' `sendError(res, error, fallback)` answers it:
//! `res.status(error?.statusCode || 500).json({ error: error?.message || fallback, code: error?.code || undefined })`
//! (a numeric code stays a number; an absent or falsy one is dropped).

use devryan_js_layer::js::{JsObject, JsStr, Value};

use crate::plant::{self, Plant};

/// An error's `code`.
#[derive(Clone, Debug, PartialEq)]
pub enum Code {
    /// None (or a falsy one): dropped from the answer.
    Absent,
    Text(String),
    /// An exit status (`promisify(execFile)`'s error).
    Number(f64),
}

/// A thrown error: its message, its code, and its `statusCode` (none: 500).
#[derive(Clone, Debug, PartialEq)]
pub struct Thrown {
    pub message: JsStr,
    pub code: Code,
    pub status: Option<u16>,
}

impl Thrown {
    /// An error with a message and no code (a TypeError, a SyntaxError).
    pub fn plain(message: impl Into<JsStr>) -> Self {
        Thrown {
            message: message.into(),
            code: Code::Absent,
            status: None,
        }
    }

    /// An error with a string code.
    pub fn coded(message: impl Into<JsStr>, code: &str) -> Self {
        Thrown {
            message: message.into(),
            code: if code.is_empty() { Code::Absent } else { Code::Text(code.to_owned()) },
            status: None,
        }
    }

    /// The same error with a `statusCode`.
    pub fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    /// The status `sendError` answers.
    pub fn status(&self) -> u16 {
        match self.status {
            Some(status) if !plant::on(Plant::StatusAlways500) => status,
            _ => 500,
        }
    }

    /// The body `sendError` answers, with `fallback` for an empty message.
    pub fn body(&self, fallback: &str) -> Value {
        let mut object = JsObject::new();
        let message = if self.message.is_empty() {
            JsStr::from(fallback)
        } else {
            self.message.clone()
        };
        object.set("error", Value::String(message));
        if !plant::on(Plant::ErrorCodeDropped) {
            match &self.code {
                Code::Absent => {}
                Code::Number(code) if *code == 0.0 || code.is_nan() => {}
                Code::Text(code) => {
                    object.set("code", Value::String(JsStr::from(code.as_str())));
                }
                Code::Number(code) if plant::on(Plant::NumericCodeAsString) => {
                    object.set("code", Value::String(JsStr::from(devryan_js_layer::js::number_to_string(*code))));
                }
                Code::Number(code) => {
                    object.set("code", Value::Number(*code));
                }
            }
        }
        Value::Object(object)
    }
}
