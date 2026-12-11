//! The `devryan-route-pwa-static` command: the harness's candidate protocol over the group (src/group.rs).
//! See packages/native/DOCUMENTATION.md.

fn main() {
    devryan_route_common::server::main::<devryan_route_pwa_static::candidate::PwaStatic>();
}
