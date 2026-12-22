//! The harness's candidate protocol for this group (devryan_route_common::server):
//!
//!   devryan-route-image-assets --listen 127.0.0.1:0 --control 127.0.0.1:0 --data-root <dir> --home <dir>
//!       --stub opencode=URL --stub native=URL [--plant <id>]
//!
//! It publishes hub events (`GET /events` on the control port): the client's diagnostics on channel `diagnostic`.

use devryan_route_common::body::{Body, Plan, Refusal};
use devryan_route_common::http::{Headers, Response};
use devryan_route_common::order::Ticket;
use devryan_route_common::server::{Exchange, Group};
use devryan_route_plans::client::Stubs;
use devryan_route_plans::routes::{JsonValue, PlanBody};

/// The group as the shared server serves it.
pub struct ImageAssets(crate::group::ImageAssets);

impl Group for ImageAssets {
    type Reader = PlanBody;
    const COMMAND: &'static str = "devryan-route-image-assets";
    const EVENTS: bool = true;

    fn plant_ids() -> Vec<&'static str> {
        crate::plant::ids()
    }

    fn new(_data_root: &str) -> Self {
        ImageAssets(crate::group::ImageAssets::new(Stubs::default()))
    }

    fn with_stubs(_data_root: &str, stubs: &[(String, String)]) -> Self {
        ImageAssets(crate::group::ImageAssets::new(Stubs::from_pairs(stubs)))
    }

    fn plan(method: &str, headers: &Headers, pathname: &str) -> Plan {
        crate::group::plan(method, headers, pathname)
    }

    fn handle(&self, exchange: &Exchange, body: Result<Body<JsonValue>, Refusal>, envelope: Result<(), String>, ticket: &Ticket) -> Response {
        self.0.handle(exchange, body, envelope, ticket)
    }
}
