//! The group's two routes (packages/web/server/lib/opencode/global-agents-md-routes.js) as Express 5's router
//! dispatches them (case-insensitive, an optional trailing slash, the query ignored, HEAD answered by GET), over
//! the runtime (global-agents-md-runtime.js) the server composes:
//!
//! - the file is `path.join(OPENCODE_CONFIG_DIR, 'AGENTS.md')`, OPENCODE_CONFIG_DIR being
//!   `path.join(os.homedir(), '.config', 'opencode')` without a runtime bundle binding (HOME from the environment);
//! - editable unless `isExternalOpenCode() || ENV_SKIP_OPENCODE_START` (coordinator::external);
//! - `GET`: not editable: `{content:'',exists:false,editable:false,unavailableReason}`; otherwise
//!   `readFile(path, 'utf8')`: `{content, exists:true, editable:true}`, ENOENT `{content:'',exists:false,editable:true}`,
//!   another error 500 with its message;
//! - `PUT`: not editable: 409 with the reason; `req.body?.content` when a string (else ''), '' when it has no
//!   non-whitespace character, a final newline added otherwise; over 1 MiB of UTF-8: 413; the file read (ENOENT is
//!   ''), and when the text differs: `mkdir -p` and an in-place write, or `rm -f` for ''; then the coordinator's mark
//!   (`changed`), answered spread over `{success, content, exists, editable, runtimeApplied:false}`. A failed file
//!   call answers 500 with Node's text, and no mark is made.
//!
//! Saves run one at a time in their handlers' order (the request's ticket): the JavaScript takes no lock, so two
//! saves at once can both find the file as it was; the harness judges a concurrent step against the orders the
//! reference gives one at a time, which this order always is (a named limit: the interleaving is not reproduced).

use devryan_config_text::js;
use devryan_config_text::value::{Graph, Node, Val};
use devryan_route_common::answer::{self, page};
use devryan_route_common::body::{self, Body, JsonReader};
use devryan_route_common::fsjs;
use devryan_route_common::http::{Headers, Response, pathname};
use devryan_route_common::json::{self, Thrown};
use devryan_route_common::order::Ticket;
use devryan_route_common::qs::Q;
use devryan_route_common::server::{self, Exchange, Group};

use crate::coordinator::{self, Coordinator};
use crate::plant::{self, Plant};

const ROUTE: &str = "/api/behavior/agents-md";
/// MAX_GLOBAL_AGENTS_MD_BYTES.
const MAX_BYTES: usize = 1024 * 1024;
/// GLOBAL_AGENTS_MD_UNAVAILABLE_REASON.
const UNAVAILABLE: &str = "Global AGENTS.md can only be edited for a locally managed OpenCode runtime.";

/// What the handlers read of a JSON body: `req.body?.content` when it is a string.
#[derive(Debug)]
pub struct ContentReader;

fn content_of(graph: &Graph, value: &Val) -> Option<Vec<u16>> {
    let Val::Ref(id) = value else { return None };
    match graph.node(*id) {
        Node::Object(object) => match object.get(&js::units("content")) {
            Some(Val::String(text)) => Some(text.clone()),
            Some(Val::Number(number)) if plant::on(Plant::NumberAsString) => Some(js::units(&js::number_to_string(*number))),
            _ => None,
        },
        Node::Array(_) => None,
    }
}

impl JsonReader for ContentReader {
    type Value = Option<Vec<u16>>;
    fn utf8(bytes: &[u8]) -> Result<Self::Value, Thrown> {
        Self::units(&js::from_utf8(bytes))
    }
    fn units(text: &[u16]) -> Result<Self::Value, Thrown> {
        json::parse(text).map(|(graph, value)| content_of(&graph, &value))
    }
    fn empty() -> Self::Value {
        None
    }
}

/// `req.body?.content` when it is a string.
fn submitted(body: &Body<Option<Vec<u16>>>) -> Option<Vec<u16>> {
    match body {
        Body::Unparsed => None,
        Body::Json(content) => content.clone(),
        Body::Form(_) if plant::on(Plant::FormIgnored) => None,
        Body::Form(Q::Obj(props, _)) => match props.get(&js::units("content")) {
            Some(Q::Str(text)) => Some(text.clone()),
            _ => None,
        },
        Body::Form(_) => None,
    }
}

/// `^\/api\/behavior\/agents-md\/?$`, case-insensitively.
pub fn is_route(path: &str) -> bool {
    let path = path.strip_suffix('/').unwrap_or(path);
    if plant::on(Plant::CaseSensitiveRoutes) {
        return path == ROUTE;
    }
    path.len() == ROUTE.len() && path.eq_ignore_ascii_case(ROUTE)
}

/// `normalizeContent(content)`.
fn normalize(content: Option<Vec<u16>>) -> Vec<u16> {
    let value = content.unwrap_or_default();
    let blank = if plant::on(Plant::TrimAsciiOnly) {
        value.iter().all(|unit| matches!(unit, 0x09 | 0x0a | 0x0d | 0x20))
    } else {
        js::trim(&value).is_empty()
    };
    if blank {
        return Vec::new();
    }
    if value.last() == Some(&0x0a) || plant::on(Plant::NoFinalNewline) {
        return value;
    }
    let mut value = value;
    value.push(0x0a);
    value
}

/// The JSON text of a string.
fn json_string(text: &[u16]) -> Vec<u8> {
    let mut out = Vec::new();
    js::push_json_string(&mut out, text);
    js::to_utf8(&out)
}

/// `fsPromises.readFile(path, 'utf8')` decoded as Node decodes it.
fn decode(bytes: &[u8]) -> Vec<u16> {
    let bytes = if plant::on(Plant::BomStripped) {
        bytes.strip_prefix(&[0xef, 0xbb, 0xbf][..]).unwrap_or(bytes)
    } else {
        bytes
    };
    if plant::on(Plant::InvalidBytesDropped) {
        return String::from_utf8_lossy(bytes).replace('\u{fffd}', "").encode_utf16().collect();
    }
    js::from_utf8(bytes)
}

/// `fsPromises.rm(path, { force: true })` of a file: Node removes it with unlink, and a refusal names that call
/// (`EACCES: permission denied, unlink '<path>'`); a missing file is no error.
fn rm_force(path: &str) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(devryan_route_common::uv::fs_message(
            &error,
            if plant::on(Plant::RmText) { "rm" } else { "unlink" },
            Some(path),
        )),
    }
}

/// A failed file call's answer: `getErrorStatus` (no statusCode: 500) and its message.
fn failed(method: &str, headers: &Headers, message: &str) -> Response {
    let status = if plant::on(Plant::ErrorStatus400) { 400 } else { 500 };
    let message = if plant::on(Plant::ErrorTextWithoutPath) {
        message.rsplit_once(" '").map_or(message, |(head, _)| head)
    } else {
        message
    };
    answer::json(method, headers, status, answer::error_body(message.trim()))
}

pub struct GlobalAgentsMd {
    file: String,
    coordinator: Coordinator,
}

impl Group for GlobalAgentsMd {
    type Reader = ContentReader;
    const COMMAND: &'static str = "devryan-route-global-agents-md";

    fn plant_ids() -> Vec<&'static str> {
        plant::ids()
    }

    /// The data root is not the group's: its file lives under HOME.
    fn new(_data_root: &str) -> Self {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/".to_owned());
        // path.join(path.join(os.homedir(), '.config', 'opencode'), 'AGENTS.md')
        let config = fsjs::join(&home, ".config/opencode");
        GlobalAgentsMd {
            file: fsjs::join(&config, "AGENTS.md"),
            coordinator: Coordinator::new(),
        }
    }

    fn handle(&self, exchange: &Exchange, body: Result<Body<Option<Vec<u16>>>, body::Refusal>, envelope: Result<(), String>, ticket: &Ticket) -> Response {
        let response = self.route(exchange, body, envelope, ticket);
        ticket.release();
        response
    }
}

impl GlobalAgentsMd {
    fn route(&self, exchange: &Exchange, body: Result<Body<Option<Vec<u16>>>, body::Refusal>, envelope: Result<(), String>, ticket: &Ticket) -> Response {
        let Exchange { method, target, headers } = *exchange;
        let path = pathname(target);
        let decoded = match body {
            Ok(decoded) => decoded,
            Err(refusal) => return page(method, refusal.status, &refusal.message),
        };
        if let Err(message) = envelope {
            return answer::json(method, headers, 400, answer::error_body(&message));
        }
        if !is_route(path) {
            return page(method, 404, &format!("Cannot {method} {path}"));
        }
        match method {
            "GET" | "HEAD" => {
                let response = self.read(method, headers);
                ticket.release();
                response
            }
            "PUT" => {
                if !plant::on(Plant::NoSaveOrder) {
                    ticket.wait();
                }
                self.save(method, headers, submitted(&decoded))
            }
            _ => page(method, 404, &format!("Cannot {method} {path}")),
        }
    }

    fn read(&self, method: &str, headers: &Headers) -> Response {
        if coordinator::external() {
            let mut out = b"{\"content\":\"\",\"exists\":false,\"editable\":false,\"unavailableReason\":".to_vec();
            out.extend(json_string(&js::units(UNAVAILABLE)));
            out.push(b'}');
            return answer::json(method, headers, 200, out);
        }
        match fsjs::read_file(&self.file) {
            Ok(Some(bytes)) => {
                let content = json_string(&decode(&bytes));
                let out = if plant::on(Plant::KeyOrder) {
                    [&b"{\"exists\":true,\"content\":"[..], &content, b",\"editable\":true}"].concat()
                } else {
                    [&b"{\"content\":"[..], &content, b",\"exists\":true,\"editable\":true}"].concat()
                };
                answer::json(method, headers, 200, out)
            }
            Ok(None) if plant::on(Plant::MissingIs404) => answer::json(method, headers, 404, answer::error_body("AGENTS.md not found")),
            Ok(None) => {
                let exists = plant::on(Plant::ExistsWhenMissing);
                answer::json(
                    method,
                    headers,
                    200,
                    format!("{{\"content\":\"\",\"exists\":{exists},\"editable\":true}}").into_bytes(),
                )
            }
            Err((_, message)) => failed(method, headers, &message),
        }
    }

    fn save(&self, method: &str, headers: &Headers, content: Option<Vec<u16>>) -> Response {
        if coordinator::external() {
            return answer::json(method, headers, 409, answer::error_body(UNAVAILABLE));
        }
        let normalized = normalize(content);
        let size = if plant::on(Plant::LimitInUnits) {
            normalized.len()
        } else {
            js::to_utf8(&normalized).len()
        };
        if size > MAX_BYTES || (plant::on(Plant::LimitOffByOne) && size == MAX_BYTES) {
            let status = if plant::on(Plant::LimitStatus400) { 400 } else { 413 };
            let message = if plant::on(Plant::LimitText) {
                format!("Content exceeds maximum size of {MAX_BYTES} bytes.")
            } else {
                format!("Content exceeds maximum size of {MAX_BYTES} bytes")
            };
            return answer::json(method, headers, status, answer::error_body(&message));
        }
        let previous = match fsjs::read_file(&self.file) {
            Ok(Some(bytes)) => decode(&bytes),
            Ok(None) => Vec::new(),
            Err((_, message)) => return failed(method, headers, &message),
        };
        let changed = if plant::on(Plant::CompareBytes) {
            js::to_utf8(&previous) != js::to_utf8(&normalized)
        } else {
            previous != normalized
        };
        if changed || plant::on(Plant::AlwaysWrite) {
            let written = if !normalized.is_empty() || plant::on(Plant::ClearTruncates) {
                self.write(&normalized)
            } else {
                rm_force(&self.file)
            };
            if let Err(message) = written {
                return failed(method, headers, &message);
            }
        }
        let echoed = if plant::on(Plant::EchoSaved) {
            js::from_utf8(&js::to_utf8(&normalized))
        } else {
            normalized.clone()
        };
        let mut out = b"{\"success\":true,\"content\":".to_vec();
        out.extend(json_string(&echoed));
        out.extend_from_slice(format!(",\"exists\":{},\"editable\":true,\"runtimeApplied\":false", !normalized.is_empty()).as_bytes());
        if plant::on(Plant::NoMarkWhenUnchanged) && !changed {
            out.push(b'}');
            return answer::json(method, headers, 200, out);
        }
        let fields = self.coordinator.mark(
            changed,
            coordinator::can_force_restart(server::current_scope().as_deref()),
            fsjs::now_ms() as u64,
        );
        out.extend_from_slice(b",\"runtimeMessage\":");
        out.extend(json_string(&js::units(fields.runtime_message)));
        out.extend_from_slice(fields.rest.as_bytes());
        out.push(b'}');
        answer::json(method, headers, 200, out)
    }

    /// `mkdir(dirname, { recursive: true })`, then `writeFile(path, text, 'utf8')` in place.
    fn write(&self, text: &[u16]) -> Result<(), String> {
        if !plant::on(Plant::NoMkdir) {
            let folder = fsjs::dirname(&self.file);
            if plant::on(Plant::FolderMode700) {
                use std::os::unix::fs::DirBuilderExt;
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(folder)
                    .map_err(|error| error.to_string())?;
            } else {
                fsjs::mkdir_recursive(folder)?;
            }
        }
        let bytes = js::to_utf8(text);
        let mode = if plant::on(Plant::FileMode600) { 0o600 } else { 0o666 };
        if plant::on(Plant::ReplacedNotInPlace) {
            let temporary = format!("{}.tmp", self.file);
            fsjs::write_file(&temporary, &bytes, mode)?;
            return fsjs::rename(&temporary, &self.file);
        }
        fsjs::write_file(&self.file, &bytes, mode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_like_express() {
        assert!(is_route("/api/behavior/agents-md"));
        assert!(is_route("/API/Behavior/Agents-MD/"));
        assert!(!is_route("/api/behavior/agents-md//"));
        assert!(!is_route("/api/behavior/agents%2Dmd"));
        assert!(!is_route("//api/behavior/agents-md"));
    }

    #[test]
    fn normalizes_like_the_runtime() {
        assert_eq!(normalize(None), Vec::<u16>::new());
        assert_eq!(normalize(Some(js::units(" \u{3000}\u{feff}\n"))), Vec::<u16>::new());
        assert_eq!(normalize(Some(js::units("a"))), js::units("a\n"));
        assert_eq!(normalize(Some(js::units("a\r\n"))), js::units("a\r\n"));
        assert_eq!(normalize(Some(js::units(" a "))), js::units(" a \n"));
    }
}
