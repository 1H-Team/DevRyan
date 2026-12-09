//! The harness's candidate protocol for this group (devryan_route_common::server):
//!
//!   devryan-route-evidence --listen 127.0.0.1:0 --control 127.0.0.1:0 --data-root <dir> --home <dir> [--plant <id>]
//!
//! with the arm's environment: `HOME` (the project config's root), `TZ` (the scheduled tasks' default zone), and the
//! working folder and `PATH` git runs with. The group publishes no hub events; what it logs (`console.warn` for a
//! quarantined record) the harness does not observe. A ledger that cannot load or prune stops the start (exit 70),
//! as `harnessRuntime.initialize()` rejecting would.

use devryan_route_common::body::{Body, Plan, Refusal};
use devryan_route_common::http::{Headers, Response};
use devryan_route_common::order::Ticket;
use devryan_route_common::server::{Exchange, Group};
use devryan_route_plans::routes::{JsonValue, PlanBody};

/// The group as the shared server serves it.
pub struct Evidence(crate::group::Evidence);

impl Group for Evidence {
    type Reader = PlanBody;
    const COMMAND: &'static str = "devryan-route-evidence";

    fn plant_ids() -> Vec<&'static str> {
        crate::plant::ids()
    }

    fn new(data_root: &str) -> Self {
        match crate::group::Evidence::new(data_root) {
            Ok(group) => Evidence(group),
            Err(message) => {
                eprintln!("devryan-route-evidence: the evidence ledger did not start: {message}");
                std::process::exit(70);
            }
        }
    }

    fn plan(method: &str, headers: &Headers, pathname: &str) -> Plan {
        crate::group::plan(method, headers, pathname)
    }

    fn handle(&self, exchange: &Exchange, body: Result<Body<JsonValue>, Refusal>, envelope: Result<(), String>, ticket: &Ticket) -> Response {
        self.0.handle(exchange, body, envelope, ticket)
    }
}
