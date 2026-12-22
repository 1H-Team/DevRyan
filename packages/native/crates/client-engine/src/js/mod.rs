//! JavaScript semantics the ported families depend on (design file 29 §5):
//! values with identity and V8's property order, UTF-16 strings, numbers,
//! and the operations the TypeScript performs on them.

pub mod collation;
pub mod date;
mod json_parse;
pub mod number;
mod ops;
pub mod regex;
mod sort;
pub mod string;
mod value;

pub use json_parse::json_parse;
pub use ops::*;
pub use sort::{sort_by, sort_elements};
pub use value::{
    BytesLeaf, Elements, EventLeaf, ITERATION_LIMIT, Journal, Kind, MAX_ARRAY_LENGTH, NARROW_FROM, Native, Obj, ObjectData, Props, Proto, Str, Touched, Units,
    Value, WeakLeaf, array_index, id_epoch, s,
};
