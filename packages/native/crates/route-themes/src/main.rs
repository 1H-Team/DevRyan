//! The `devryan-route-themes` command: the harness's candidate protocol over the group (src/group.rs).
//! See packages/native/DOCUMENTATION.md.

/// Big blocks straight from the kernel, so a deep theme's parse buffers are not kept resident after it (alloc.rs).
#[global_allocator]
static ALLOCATOR: devryan_route_common::alloc::BigBlocksMapped = devryan_route_common::alloc::BigBlocksMapped;

fn main() {
    devryan_route_common::server::main::<devryan_route_themes::group::Themes>();
}
