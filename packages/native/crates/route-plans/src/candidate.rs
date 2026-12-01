//! The harness's candidate protocol for this group (devryan_route_common::server):
//!
//!   devryan-route-plans --listen 127.0.0.1:0 --control 127.0.0.1:0 --data-root <dir> --home <dir>
//!       --stub opencode=URL --stub native=URL [--stub name=URL ...] [--plant <id>]
//!
//! It publishes hub events (`GET /events` on the control port, `events` in `/quiescent`): the route's and the
//! reader's diagnostics on channel `diagnostic`, `session.plan.updated` on channel `event`.

use devryan_route_common::body::Refusal;
use devryan_route_common::http::Response;
use devryan_route_common::order::Ticket;
use devryan_route_common::server::{Exchange, Group};

use crate::client::Stubs;
use crate::routes::{JsonValue, PlanBody};

/// The group as the shared server serves it.
pub struct Plans(crate::routes::Plans);

impl Group for Plans {
    type Reader = PlanBody;
    const COMMAND: &'static str = "devryan-route-plans";
    const EVENTS: bool = true;

    fn plant_ids() -> Vec<&'static str> {
        crate::plant::ids()
    }

    fn new(data_root: &str) -> Self {
        Plans(crate::routes::Plans::new(data_root, Stubs::default()))
    }

    fn with_stubs(data_root: &str, stubs: &[(String, String)]) -> Self {
        Plans(crate::routes::Plans::new(data_root, Stubs::from_pairs(stubs)))
    }

    fn handle(
        &self,
        exchange: &Exchange,
        body: Result<devryan_route_common::body::Body<JsonValue>, Refusal>,
        envelope: Result<(), String>,
        ticket: &Ticket,
    ) -> Response {
        self.0.handle(exchange, body, envelope, ticket)
    }
}
