//! Test-only driver of the differential (tests/plans-store-differential.mjs):
//! one JSON request per line on stdin, one JSON answer per line on stdout,
//! the same protocol as tests/plans-store-js-arm.mjs. Every file-system call
//! the storage core and its lock make is recorded through `Recording`, as
//! the JavaScript arm records its `fsApi`. Never packaged, never shipped.
#![forbid(unsafe_code)]
// The storage core's `Error` is returned unboxed (see `store`).
#![allow(clippy::result_large_err)]

use std::cell::RefCell;
use std::io::{BufRead, Write};

use devryan_plans_store::atomic::{Env, FileHandle, Fs, SystemEnv};
use devryan_plans_store::fs::{self as nodefs, DirEntry, OpenFlags, Stat};
use devryan_plans_store::js::{JsObject, JsStr, Value, parse, stringify_utf8};
use devryan_plans_store::{
    Error, Input, Mark, PlanFs, ReadHandle, RealPlanFs, ResolveInput, Revision, WriteHooks, WriteKind, WriteRequest, read_plan_revision,
    resolve_session_plan_revision, write_plan_revision,
};

type Log = RefCell<Vec<Vec<String>>>;

/// `RealPlanFs` with every call written to the log as
/// `[call, arguments..., "ok" | error code]`.
struct Recording {
    log: Log,
}

impl Recording {
    fn note<T>(&self, mut entry: Vec<String>, result: nodefs::Result<T>) -> nodefs::Result<T> {
        entry.push(match &result {
            Ok(_) => "ok".to_owned(),
            Err(error) => error.code.clone(),
        });
        self.log.borrow_mut().push(entry);
        result
    }
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|part| (*part).to_owned()).collect()
}

struct RecordedHandle<'a, H: ?Sized> {
    log: &'a Recording,
    path: String,
    inner: Box<H>,
}

impl FileHandle for RecordedHandle<'_, dyn FileHandle + '_> {
    fn write_file(&mut self, data: &[u8]) -> nodefs::Result<()> {
        let result = self.inner.write_file(data);
        self.log.note(strings(&["fh.writeFile", &self.path]), result)
    }
    fn sync(&mut self) -> nodefs::Result<()> {
        let result = self.inner.sync();
        self.log.note(strings(&["fh.sync", &self.path]), result)
    }
    fn close(&mut self) -> nodefs::Result<()> {
        let result = self.inner.close();
        self.log.note(strings(&["fh.close", &self.path]), result)
    }
}

impl ReadHandle for RecordedHandle<'_, dyn ReadHandle + '_> {
    fn stat(&mut self) -> nodefs::Result<Stat> {
        let result = self.inner.stat();
        self.log.note(strings(&["fh.stat", &self.path]), result)
    }
    fn read_file(&mut self) -> nodefs::Result<Vec<u8>> {
        let result = self.inner.read_file();
        self.log.note(strings(&["fh.readFile", &self.path]), result)
    }
    fn close(&mut self) -> nodefs::Result<()> {
        let result = self.inner.close();
        self.log.note(strings(&["fh.close", &self.path]), result)
    }
}

impl Fs for Recording {
    fn mkdir_recursive(&self, path: &str, mode: u32) -> nodefs::Result<()> {
        let entry = strings(&["mkdir", path, &format!("recursive:{mode}")]);
        self.note(entry, RealPlanFs.mkdir_recursive(path, mode))
    }
    fn readdir(&self, path: &str) -> nodefs::Result<Vec<DirEntry>> {
        self.note(strings(&["readdir", path]), RealPlanFs.readdir(path))
    }
    fn stat(&self, path: &str) -> nodefs::Result<Stat> {
        self.note(strings(&["stat", path]), Fs::stat(&RealPlanFs, path))
    }
    fn rm_force(&self, path: &str) -> nodefs::Result<()> {
        self.note(strings(&["rm", path, "force"]), RealPlanFs.rm_force(path))
    }
    fn open(&self, path: &str, flags: OpenFlags, mode: u32) -> nodefs::Result<Box<dyn FileHandle + '_>> {
        let entry = strings(&["open", path, flags.as_node(), &mode.to_string()]);
        let inner = self.note(entry, Fs::open(&RealPlanFs, path, flags, mode))?;
        Ok(Box::new(RecordedHandle {
            log: self,
            path: path.to_owned(),
            inner,
        }))
    }
    fn rename(&self, from: &str, to: &str) -> nodefs::Result<()> {
        self.note(strings(&["rename", from, to]), RealPlanFs.rename(from, to))
    }
    fn chmod(&self, path: &str, mode: u32) -> nodefs::Result<()> {
        let entry = strings(&["chmod", path, &mode.to_string()]);
        self.note(entry, RealPlanFs.chmod(path, mode))
    }
    fn link(&self, from: &str, to: &str) -> nodefs::Result<()> {
        self.note(strings(&["link", from, to]), RealPlanFs.link(from, to))
    }
    fn unlink(&self, path: &str) -> nodefs::Result<()> {
        self.note(strings(&["unlink", path]), RealPlanFs.unlink(path))
    }
    fn read_file_utf8(&self, path: &str) -> nodefs::Result<JsStr> {
        self.note(strings(&["readFile", path, "utf8"]), RealPlanFs.read_file_utf8(path))
    }
}

impl PlanFs for Recording {
    fn realpath(&self, path: &str) -> nodefs::Result<String> {
        self.note(strings(&["realpath", path]), RealPlanFs.realpath(path))
    }
    fn lstat(&self, path: &str) -> nodefs::Result<Stat> {
        self.note(strings(&["lstat", path]), RealPlanFs.lstat(path))
    }
    fn mkdir(&self, path: &str) -> nodefs::Result<()> {
        self.note(strings(&["mkdir", path, "default"]), PlanFs::mkdir(&RealPlanFs, path))
    }
    fn open_flags(&self, path: &str, flags: i32) -> nodefs::Result<Box<dyn ReadHandle + '_>> {
        let entry = strings(&["open", path, &flags.to_string(), "default"]);
        let inner = self.note(entry, RealPlanFs.open_flags(path, flags))?;
        Ok(Box::new(RecordedHandle {
            log: self,
            path: path.to_owned(),
            inner,
        }))
    }
}

static UNDEFINED: Value = Value::Undefined;

fn get<'a>(object: &'a JsObject, key: &str) -> &'a Value {
    object.get_str(key).unwrap_or(&UNDEFINED)
}

fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.to_string_lossy(),
        _ => String::new(),
    }
}

fn js_text(value: &Value) -> JsStr {
    match value {
        Value::String(text) => text.clone(),
        _ => JsStr::from(""),
    }
}

/// A tagged input: absent is `undefined`, `["null"]`, `["b", bool]`,
/// `["n", "<String(n)>"]`, `["s", string]`.
fn input(value: &Value) -> Input {
    let Some(items) = value.as_array() else {
        return Input::Undefined;
    };
    match (items.first().map(text_of).as_deref(), items.get(1)) {
        (Some("null"), _) => Input::Null,
        (Some("b"), Some(Value::Bool(value))) => Input::Bool(*value),
        (Some("n"), Some(repr)) => Input::Number(match text_of(repr).as_str() {
            "NaN" => f64::NAN,
            "Infinity" => f64::INFINITY,
            "-Infinity" => f64::NEG_INFINITY,
            "-0" => -0.0,
            other => other.parse().unwrap_or(f64::NAN),
        }),
        (Some("s"), Some(Value::String(text))) => Input::String(text.clone()),
        _ => Input::Undefined,
    }
}

fn revision(value: &Value) -> Revision {
    let empty = JsObject::new();
    let object = value.as_object().unwrap_or(&empty);
    Revision {
        data_directory: js_text(get(object, "dataDirectory")),
        directory: js_text(get(object, "directory")),
        path: js_text(get(object, "path")),
    }
}

fn revision_value(revision: &Revision) -> Value {
    let mut object = JsObject::new();
    object.set("dataDirectory", Value::String(revision.data_directory.clone()));
    object.set("directory", Value::String(revision.directory.clone()));
    object.set("path", Value::String(revision.path.clone()));
    Value::Object(object)
}

fn error_value(error: &Error) -> Value {
    let mut object = JsObject::new();
    object.set("message", Value::string(&error.message));
    object.set("code", Value::string(&error.code));
    if let Some(status) = error.status_code {
        object.set("statusCode", Value::Number(f64::from(status)));
    }
    if let Some(version) = &error.version {
        object.set("version", Value::string(version));
    }
    if let Some(errno) = error.errno {
        object.set("errno", Value::Number(f64::from(errno)));
    }
    if let Some(syscall) = error.syscall {
        object.set("syscall", Value::string(syscall));
    }
    if let Some(path) = &error.path {
        object.set("path", Value::string(path));
    }
    if let Some(dest) = &error.dest {
        object.set("dest", Value::string(dest));
    }
    Value::Object(object)
}

/// The probe's own file operations for hooks (not recorded, as the
/// JavaScript arm runs them with `node:fs` outside `fsApi`).
fn run_action(action: &Value) -> Result<(), Error> {
    let items = action.as_array().unwrap_or(&[]);
    let arg = |at: usize| items.get(at).map(text_of).unwrap_or_default();
    let number = |at: usize| match items.get(at) {
        Some(Value::Number(n)) => *n,
        _ => 0.0,
    };
    let io = |result: std::io::Result<()>| result.map_err(|error| Error::plan(500, "ACTION_FAILED", &error.to_string()));
    match arg(0).as_str() {
        "fail" => {
            let mut error = Error::plan(0, &arg(1), &arg(2));
            error.status_code = match items.get(3) {
                Some(Value::Number(status)) => Some(*status as u16),
                _ => None,
            };
            Err(error)
        }
        "chmod" => {
            use std::os::unix::fs::PermissionsExt;
            io(std::fs::set_permissions(arg(1), std::fs::Permissions::from_mode(number(2) as u32)))
        }
        "rename" => io(std::fs::rename(arg(1), arg(2))),
        "symlink" => io(std::os::unix::fs::symlink(arg(1), arg(2))),
        "unlink" => io(std::fs::remove_file(arg(1))),
        "write" => io(std::fs::write(arg(1), arg(2))),
        "mkdir" => io(std::fs::create_dir(arg(1))),
        "sleep" => {
            std::thread::sleep(std::time::Duration::from_millis(number(1) as u64));
            Ok(())
        }
        "enter" => {
            let entered = std::fs::OpenOptions::new().write(true).create_new(true).open(arg(1));
            if entered.is_err() {
                return Err(Error::plan(500, "SERIALISATION_BROKEN", "two writers inside the lock"));
            }
            std::thread::sleep(std::time::Duration::from_millis(number(2) as u64));
            io(std::fs::remove_file(arg(1)))
        }
        "crash" => {
            let _ = nodefs::sys::kill(nodefs::getpid() as i32, libc::SIGKILL);
            Ok(())
        }
        other => Err(Error::plan(500, "ACTION_UNKNOWN", other)),
    }
}

struct Hooks {
    calls: Vec<Value>,
    next: usize,
    stages: Vec<Value>,
}

impl WriteHooks for Hooks {
    fn authorize(&mut self) -> Result<(), Error> {
        let at = self.next;
        self.next += 1;
        if let Some(actions) = self.calls.get(at).and_then(Value::as_array) {
            for action in actions {
                run_action(action)?;
            }
        }
        Ok(())
    }
    fn observe(&mut self, mark: &Mark) {
        let mut object = JsObject::new();
        object.set("stage", Value::string(mark.stage));
        object.set("hold", Value::Bool(mark.hold_ms.is_some()));
        object.set("numbers", Value::Bool(mark.elapsed_ms >= 0.0 && mark.wait_ms >= 0.0));
        self.stages.push(Value::Object(object));
    }
}

fn write_request(object: &JsObject) -> WriteRequest {
    WriteRequest {
        text: input(get(object, "text")),
        expected_version: input(get(object, "expectedVersion")),
        create: matches!(get(object, "create"), Value::Bool(true)),
    }
}

fn outcome_value(outcome: &devryan_plans_store::WriteOutcome) -> Value {
    let mut object = JsObject::new();
    object.set("path", Value::String(outcome.path.clone()));
    match outcome.kind {
        WriteKind::Existing => object.set("created", Value::Bool(false)),
        WriteKind::Created => object.set("created", Value::Bool(true)),
        WriteKind::Saved => object.set("saved", Value::Bool(true)),
    };
    object.set("version", Value::string(&outcome.version));
    Value::Object(object)
}

/// `count` read-append-write rounds on one plan, each `authorize` a
/// critical-section check, retrying on a version conflict.
fn contend(object: &JsObject, env: &mut dyn Env) -> Value {
    let revision = revision(get(object, "revision"));
    let count = match get(object, "count") {
        Value::Number(n) => *n as usize,
        _ => 0,
    };
    let marker = text_of(get(object, "marker"));
    let label = text_of(get(object, "label"));
    let (mut done, mut conflicts, mut failures) = (0, 0, Vec::new());
    while done < count && failures.is_empty() {
        let current = match read_plan_revision(&revision, &RealPlanFs) {
            Ok(current) => current,
            Err(error) => {
                failures.push(error_value(&error));
                break;
            }
        };
        let mut text = current.content.clone();
        text.push_str(&format!("{label}-{done}\n"));
        let enter = Value::Array(vec![Value::string("enter"), Value::string(&marker), Value::Number(2.0)]);
        let mut hooks = Hooks {
            calls: vec![Value::Array(vec![enter.clone()]), Value::Array(vec![enter])],
            next: 0,
            stages: Vec::new(),
        };
        let request = WriteRequest {
            text: Input::String(text),
            expected_version: Input::String(JsStr::from(current.version.as_str())),
            create: false,
        };
        match write_plan_revision(&revision, &request, &RealPlanFs, env, &mut hooks) {
            Ok(_) => done += 1,
            Err(error) if error.code == "plan_version_conflict" => conflicts += 1,
            Err(error) => failures.push(error_value(&error)),
        }
    }
    let mut result = JsObject::new();
    result.set("done", Value::Number(done as f64));
    result.set("conflicts", Value::Number(f64::from(conflicts)));
    result.set("failures", Value::Array(failures));
    Value::Object(result)
}

fn answer(request: &Value, env: &mut dyn Env) -> Value {
    let empty = JsObject::new();
    let object = request.as_object().unwrap_or(&empty);
    let mut out = JsObject::new();
    out.set("id", get(object, "id").clone());
    let recording = Recording { log: RefCell::new(Vec::new()) };
    let outcome: Result<Value, Error> = match text_of(get(object, "op")).as_str() {
        "resolve" => {
            let fields = get(object, "input").as_object().unwrap_or(&empty);
            resolve_session_plan_revision(&ResolveInput {
                data_directory: input(get(fields, "dataDirectory")),
                directory: input(get(fields, "directory")),
                session_created: input(get(fields, "sessionCreated")),
                session_slug: input(get(fields, "sessionSlug")),
                source_message_id: input(get(fields, "sourceMessageID")),
            })
            .map(|revision| revision_value(&revision))
        }
        "read" => read_plan_revision(&revision(get(object, "revision")), &recording).map(|read| {
            let mut value = JsObject::new();
            value.set("path", Value::String(read.path));
            value.set("content", Value::String(read.content));
            value.set("version", Value::string(&read.version));
            Value::Object(value)
        }),
        "write" => {
            let mut hooks = Hooks {
                calls: get(object, "hooks").as_array().unwrap_or(&[]).to_vec(),
                next: 0,
                stages: Vec::new(),
            };
            let result = write_plan_revision(&revision(get(object, "revision")), &write_request(object), &recording, env, &mut hooks)
                .map(|outcome| outcome_value(&outcome));
            out.set("stages", Value::Array(hooks.stages));
            result
        }
        "contend" => Ok(contend(object, env)),
        "pid" => Ok(Value::Number(nodefs::getpid() as f64)),
        other => Err(Error::plan(500, "OP_UNKNOWN", other)),
    };
    match outcome {
        Ok(value) => out.set("result", value),
        Err(error) => out.set("error", error_value(&error)),
    };
    let trace = recording
        .log
        .into_inner()
        .into_iter()
        .map(|entry| Value::Array(entry.iter().map(|part| Value::string(part)).collect()))
        .collect();
    out.set("trace", Value::Array(trace));
    Value::Object(out)
}

fn main() {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    let mut env = SystemEnv;
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let units: Vec<u16> = line.encode_utf16().collect();
        let request = match parse(&units) {
            Ok(request) => request,
            Err(_) => {
                eprintln!("plans-store-probe: unreadable request");
                std::process::exit(2);
            }
        };
        let reply = answer(&request, &mut env);
        let mut bytes = stringify_utf8(&reply).ok().flatten().unwrap_or_default();
        bytes.push(b'\n');
        if stdout.write_all(&bytes).and_then(|()| stdout.flush()).is_err() {
            break;
        }
    }
}
