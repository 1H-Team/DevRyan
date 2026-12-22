//! The `devryan-route-plans` command: the harness's candidate protocol over the group (src/routes.rs).
//! See packages/native/DOCUMENTATION.md.

fn main() {
    devryan_route_common::server::main::<devryan_route_plans::candidate::Plans>();
}
