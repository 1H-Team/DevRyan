//! `packages/ui/src/stores/utils/modelContextCapacity.ts` (family `model-context-capacity`, package C20): a model's
//! context capacity from its `limit` record and its selected variant's (each positive finite number taken, the
//! variant's first). An input limit no larger than the context limit (or with none) is the capacity; else the context
//! limit; with neither, the module's one `UNAVAILABLE_MODEL_CONTEXT_CAPACITY` (by identity, which the unit keeps) when
//! no limit is known at all, or a spread copy of it carrying the output limit. `preferContext` takes the context limit
//! first. The family `context-usage` inlines this module (`resolve`).

use crate::ctx::Ctx;
use crate::js::{Js, Obj, Value, get, get_key, s, string, truthy, type_of};
use crate::plant;

pub const EXPORTS: &[&str] = &["resolveModelContextCapacity"];

/// `isRecord(value)`: an object that is not `null` and no array (`typeof` "object": a function is none).
pub(crate) fn is_record(value: &Value) -> bool {
    match value {
        Value::Object(object) => type_of(value) == "object" && (!object.is_array() || plant::on("mcc-array-is-record")),
        _ => false,
    }
}

/// `positiveLimit(value)`: a finite number above zero, else `null`.
fn positive_limit(value: &Value) -> Value {
    match value {
        Value::Number(number) if number.is_finite() && (*number > 0.0 || (plant::on("mcc-zero-limit-kept") && *number == 0.0)) => Value::Number(*number),
        _ => Value::Null,
    }
}

/// `readLimit(source)`: `source.limit` when both are records, else `null`.
fn read_limit(source: &Value) -> Js {
    if !is_record(source) {
        return Ok(Value::Null);
    }
    let limit = get(source, "limit", "source.limit")?;
    if !is_record(&limit) {
        return Ok(Value::Null);
    }
    get(source, "limit", "source.limit")
}

/// `positiveLimit(variantLimit?.[key]) ?? positiveLimit(modelLimit?.[key])`.
fn limit_of(variant_limit: &Value, model_limit: &Value, key: &str) -> Js {
    let variant = if variant_limit.is_nullish() {
        Value::Undefined
    } else {
        get(variant_limit, key, "variantLimit?.limit")?
    };
    let model = if model_limit.is_nullish() {
        Value::Undefined
    } else {
        get(model_limit, key, "modelLimit?.limit")?
    };
    if plant::on("mcc-model-before-variant") {
        let first = positive_limit(&model);
        return Ok(if first.is_nullish() { positive_limit(&variant) } else { first });
    }
    let first = positive_limit(&variant);
    Ok(if first.is_nullish() { positive_limit(&model) } else { first })
}

fn capacity(limit: Value, basis: &str, input: &Value, context: &Value, output: &Value) -> Value {
    Value::Object(Obj::object_from(vec![
        (s("capacityLimit"), limit),
        (s("capacityBasis"), Value::String(s(basis))),
        (s("inputLimit"), input.clone()),
        (s("contextLimit"), context.clone()),
        (s("outputLimit"), output.clone()),
    ]))
}

/// The module's `UNAVAILABLE_MODEL_CONTEXT_CAPACITY`.
pub fn unavailable() -> Value {
    capacity(Value::Null, "unavailable", &Value::Null, &Value::Null, &Value::Null)
}

/// `resolveModelContextCapacity(model, variant, options = {})`; `unavailable` is the module's constant.
pub fn resolve(model: &Value, variant: &Value, options: &Value, unavailable: &Value) -> Js {
    let model_limit = read_limit(model)?;
    let normalized_variant = match variant {
        Value::String(text) if plant::on("mcc-variant-untrimmed") => text.to_vec(),
        Value::String(text) => string::trim(text).to_vec(),
        _ => Vec::new(),
    };
    let variants = if is_record(model) {
        let variants = get(model, "variants", "model.variants")?;
        if is_record(&variants) {
            get(model, "variants", "model.variants")?
        } else {
            Value::Null
        }
    } else {
        Value::Null
    };
    let variant_limit = if !normalized_variant.is_empty() && truthy(&variants) {
        read_limit(&get_key(&variants, &normalized_variant, "variants[normalizedVariant]")?)?
    } else {
        Value::Null
    };

    let input = limit_of(&variant_limit, &model_limit, "input")?;
    let context = limit_of(&variant_limit, &model_limit, "context")?;
    let output = limit_of(&variant_limit, &model_limit, "output")?;

    // `options = {}`: the default only for `undefined`; `null` throws on the read.
    let prefer_context = match options {
        Value::Undefined => false,
        other => truthy(&get(other, "preferContext", "options.preferContext")?),
    };
    if prefer_context && !context.is_nullish() && !plant::on("mcc-prefer-context-ignored") {
        return Ok(capacity(context.clone(), "context", &input, &context, &output));
    }

    let input_fits = match (&input, &context) {
        (Value::Number(_), Value::Null) => true,
        (Value::Number(input), Value::Number(context)) => {
            if plant::on("mcc-input-strictly-below") {
                input < context
            } else {
                input <= context
            }
        }
        _ => false,
    };
    if input_fits {
        return Ok(capacity(input.clone(), "input", &input, &context, &output));
    }

    if !context.is_nullish() {
        return Ok(capacity(context.clone(), "context", &input, &context, &output));
    }

    if input.is_nullish() && output.is_nullish() && !plant::on("mcc-unavailable-copied") {
        return Ok(unavailable.clone());
    }

    // `{ ...UNAVAILABLE_MODEL_CONTEXT_CAPACITY, inputLimit, contextLimit, outputLimit }`: the constant's key order.
    let copy = crate::js::spread(unavailable);
    crate::js::set(&copy, s("inputLimit"), input);
    crate::js::set(&copy, s("contextLimit"), context);
    crate::js::set(&copy, s("outputLimit"), if plant::on("mcc-output-dropped") { Value::Null } else { output });
    Ok(Value::Object(copy))
}

/// The unit: the module's unavailable capacity, the same object for every call.
pub struct ModelContextCapacity {
    unavailable: Value,
}

impl super::Instance for ModelContextCapacity {
    fn call(&mut self, _ctx: &mut Ctx<'_>, export: &str, args: &[Value]) -> Option<Js> {
        Some(match export {
            "resolveModelContextCapacity" => resolve(&super::arg(args, 0), &super::arg(args, 1), &super::arg(args, 2), &self.unavailable),
            _ => return None,
        })
    }
}

/// A fresh unit (the module loaded).
pub fn instance() -> Box<dyn super::Instance> {
    Box::new(ModelContextCapacity { unavailable: unavailable() })
}
