//! `packages/ui/src/sync/client-message-id.ts` (family `client-message-id`, package C12): time-sortable client
//! message ids. The module keeps `lastTimestamp` and `counter` in `let` bindings (the port map's module state); the
//! clock (`Date.now()`) is a clock effect and the 14 random bytes the draw `crypto.getRandomValues` (its answer, a
//! plain byte array the recording carries, `js::BytesLeaf`). `BigInt(timestamp) * 4096n + BigInt(counter)` runs on
//! `i128` for timestamps under 2^62 in magnitude; any other timestamp, or a draw that is no 14-byte array, halts the
//! case (inconclusive, never a guessed id). The `Math.random` fallback (no `crypto`) is not reproduced: every
//! recorded case has `crypto`, and the draw's source names it.

use crate::ctx::Ctx;
use crate::js::{BytesLeaf, Js, Kind, Value, add, error, s, strict_equals, string, to_string};
use crate::plant;

use super::arg;
use super::store::{Callable, Core, StoreFamily, Unit};

pub const EXPORTS: &[&str] = &["createClientMessageId"];

const RANDOM_CHARS: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
const RANDOM_LENGTH: usize = 14;

/// The module's bindings.
pub struct ClientMessageId {
    last_timestamp: Value,
    counter: Value,
}

/// The draw's bytes, if it is a plain byte array of the right length.
fn drawn_bytes(value: &Value) -> Option<Vec<u8>> {
    let Value::Object(object) = value else { return None };
    let data = object.borrow();
    let Kind::Leaf(leaf) = &data.kind else { return None };
    let bytes = leaf.downcast_ref::<BytesLeaf>()?.bytes.clone();
    (bytes.len() == RANDOM_LENGTH).then_some(bytes)
}

impl ClientMessageId {
    /// `createClientMessageId(prefix)`.
    fn create(&mut self, ctx: &mut Ctx<'_>, prefix: &Value) -> Js {
        let timestamp = ctx.date_now()?;
        if !strict_equals(&timestamp, &self.last_timestamp) {
            if !plant::on("client-message-id-timestamp-kept") {
                self.last_timestamp = timestamp.clone();
            }
            if !plant::on("client-message-id-counter-never-reset") {
                self.counter = Value::Number(0.0);
            }
        }
        self.counter = if plant::on("client-message-id-counter-frozen") {
            self.counter.clone()
        } else {
            add(&self.counter, &Value::Number(1.0))?
        };
        let (Value::Number(time), Value::Number(count)) = (&timestamp, &self.counter) else {
            return Err(ctx.refuse("BigInt of a clock reading or counter that is no number".into()));
        };
        for value in [*time, *count] {
            if value.fract() != 0.0 || !value.is_finite() {
                return Err(error("RangeError", "client-engine: a number that is no integer cannot be a BigInt"));
            }
            if value.abs() >= 2f64.powi(62) {
                return Err(ctx.refuse("BigInt of a clock reading beyond 2^62, which this engine does not compute".into()));
            }
        }
        let shift = if plant::on("client-message-id-counter-bits") { 0x100 } else { 0x1000 };
        let sortable = (*time as i128) * shift + (*count as i128);
        let mut hex = String::new();
        for index in 0..6 {
            let byte = ((sortable >> (40 - 8 * index)) & 0xff) as u8;
            if plant::on("client-message-id-hex-unpadded") {
                hex.push_str(&format!("{byte:x}"));
            } else {
                hex.push_str(&format!("{byte:02x}"));
            }
        }
        // The template literal: the prefix is made a string, then the random part drawn.
        let prefix = to_string(prefix)?;
        let drawn = ctx.draw("crypto.getRandomValues")?;
        let Some(bytes) = drawn_bytes(&drawn) else {
            return Err(ctx.refuse("a crypto.getRandomValues draw that is no 14-byte array".into()));
        };
        let alphabet: Vec<char> = RANDOM_CHARS.chars().collect();
        let modulus = if plant::on("client-message-id-alphabet-short") { 36 } else { alphabet.len() };
        let random: String = bytes.iter().map(|byte| alphabet[usize::from(*byte) % modulus]).collect();
        let separator = if plant::on("client-message-id-separator-dash") { "-" } else { "_" };
        let tail = if plant::on("client-message-id-random-first") {
            format!("{random}{hex}")
        } else {
            format!("{hex}{random}")
        };
        Ok(Value::String(string::concat(&[&prefix, &s(separator), &s(&tail)])))
    }
}

impl StoreFamily for ClientMessageId {
    const STORE: &'static str = "";
    const HAS_STORE: bool = false;
    const EXPORTS: &'static [&'static str] = EXPORTS;
    const BINDINGS: &'static [&'static str] = &["lastTimestamp", "counter"];
    const LET_BINDINGS: &'static [&'static str] = &["lastTimestamp", "counter"];

    fn load(_core: &mut Core) -> Self {
        ClientMessageId {
            last_timestamp: Value::Number(0.0),
            counter: Value::Number(0.0),
        }
    }

    fn bindings(&self) -> Vec<Value> {
        vec![self.last_timestamp.clone(), self.counter.clone()]
    }

    fn assign(&mut self, name: &str, value: Value) {
        match name {
            "lastTimestamp" => self.last_timestamp = value,
            "counter" => self.counter = value,
            _ => {}
        }
    }

    fn run(unit: &mut Unit<Self>, ctx: &mut Ctx<'_>, callable: &Callable, args: &[Value]) -> Js {
        match callable {
            Callable::Export("createClientMessageId") => unit.family.create(ctx, &arg(args, 0)),
            _ => Ok(Value::Undefined),
        }
    }
}

/// A fresh unit (the module loaded: both bindings 0).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(Unit::<ClientMessageId>::load())
}
