//! The harness's candidate protocol for this group (devryan_route_common::server):
//!
//!   devryan-route-pwa-static --listen 127.0.0.1:0 --control 127.0.0.1:0 --data-root <dir> --home <dir>
//!       --stub opencode=URL --stub native=URL [--plant <id>]
//!
//! with the arm's environment: `HOME` (the settings normalization's home and the default project directory) and
//! `DEVRYAN_DIST_DIR` (the dist folder). It publishes hub events (`GET /events` on the control port): the client's
//! diagnostics on channel `diagnostic`.

use devryan_route_common::body::{Body, Plan, Refusal};
use devryan_route_common::http::{Headers, Response};
use devryan_route_common::order::Ticket;
use devryan_route_common::server::{Exchange, Group};
use devryan_route_plans::client::Stubs;
use devryan_route_plans::routes::{JsonValue, PlanBody};

/// The group as the shared server serves it.
pub struct PwaStatic(crate::group::PwaStatic);

impl Group for PwaStatic {
    type Reader = PlanBody;
    const COMMAND: &'static str = "devryan-route-pwa-static";
    const EVENTS: bool = true;

    fn plant_ids() -> Vec<&'static str> {
        crate::plant::ids()
    }

    fn new(data_root: &str) -> Self {
        PwaStatic(crate::group::PwaStatic::new(data_root, Stubs::default()))
    }

    fn with_stubs(data_root: &str, stubs: &[(String, String)]) -> Self {
        PwaStatic(crate::group::PwaStatic::new(data_root, Stubs::from_pairs(stubs)))
    }

    fn plan(method: &str, headers: &Headers, pathname: &str) -> Plan {
        crate::group::plan(method, headers, pathname)
    }

    fn handle(&self, exchange: &Exchange, body: Result<Body<JsonValue>, Refusal>, envelope: Result<(), String>, ticket: &Ticket) -> Response {
        self.0.handle(exchange, body, envelope, ticket)
    }
}
