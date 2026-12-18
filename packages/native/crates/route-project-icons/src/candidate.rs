//! The harness's candidate protocol for this group (devryan_route_common::server):
//!
//!   devryan-route-project-icons --listen 127.0.0.1:0 --control 127.0.0.1:0 --data-root <dir> --home <dir>
//!       [--plant <id>]
//!
//! with the arm's environment: `HOME` (the settings normalization's home and the default project directory). The
//! group publishes no hub events (its composition hands it no hub); what it logs (`console.warn`) the harness does
//! not observe.

use devryan_route_common::body::{Body, Plan, Refusal};
use devryan_route_common::http::{Headers, Response};
use devryan_route_common::order::Ticket;
use devryan_route_common::server::{Exchange, Group};
use devryan_route_plans::routes::{JsonValue, PlanBody};

/// The group as the shared server serves it.
pub struct ProjectIcons(crate::group::ProjectIcons);

impl Group for ProjectIcons {
    type Reader = PlanBody;
    const COMMAND: &'static str = "devryan-route-project-icons";

    fn plant_ids() -> Vec<&'static str> {
        crate::plant::ids()
    }

    fn new(data_root: &str) -> Self {
        ProjectIcons(crate::group::ProjectIcons::new(data_root))
    }

    fn plan(method: &str, headers: &Headers, pathname: &str) -> Plan {
        crate::group::plan(method, headers, pathname)
    }

    fn handle(&self, exchange: &Exchange, body: Result<Body<JsonValue>, Refusal>, envelope: Result<(), String>, ticket: &Ticket) -> Response {
        self.0.handle(exchange, body, envelope, ticket)
    }
}
