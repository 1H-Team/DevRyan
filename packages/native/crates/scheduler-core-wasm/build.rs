//! Link arguments for the WebAssembly module only; nothing changes for any other target.
//! - The stack: 8 MiB, as a native main thread has on macOS and Linux, so recursion the engine allows natively
//!   (`JSON.parse` to 4,096 levels, the value walks) has the same headroom here; wasm-ld's default is 1 MiB, past
//!   which the module traps.
//! - `--strip-debug`: the standard library's DWARF (about 1.7 MB) is left out; the `name` section stays, so a trap's
//!   stack still names functions. (The workspace's release profile cannot strip: the minimal toolchain has no
//!   rust-objcopy, which wasm-ld does not need.)
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        println!("cargo:rustc-link-arg=-zstack-size=8388608");
        println!("cargo:rustc-link-arg=--strip-debug");
    }
}
