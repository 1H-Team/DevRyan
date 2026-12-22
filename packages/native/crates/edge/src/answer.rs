//! The answers the edge writes itself, byte for byte as the JavaScript chain
//! wrote them under the server's Node (recorded from Express 5.2.1 under
//! Node 26: status line, `X-Powered-By: Express`, Express's `res.json`
//! headers, then Node's `Date`, `Connection` and `Keep-Alive`).
#![forbid(unsafe_code)]

use std::time::{SystemTime, UNIX_EPOCH};

use crate::request::{Expect, Info};

/// Node's interim answer to `Expect: 100-continue`, written before the chain runs.
pub const CONTINUE: &[u8] = b"HTTP/1.1 100 Continue\r\n\r\n";
/// Node's `Keep-Alive` value for the server's `keepAliveTimeout` (Node's default, 5 s).
const KEEP_ALIVE: &str = "timeout=5";

/// `res.status(status).json(body)` from the chain's first layers (before the
/// indexing, no-store and compression layers), as Node writes it for `info`.
pub fn express_json(status: u16, reason: &str, body: &[u8], etag: &str, info: &Info) -> Vec<u8> {
    let length = body.len().to_string();
    let headers = [
        ("X-Powered-By", "Express"),
        ("Content-Type", "application/json; charset=utf-8"),
        ("Content-Length", length.as_str()),
        ("ETag", etag),
    ];
    express(status, reason, &headers, body, info)
}

/// The main entry's `GET /robots.txt` (formerly `registerIndexingPolicy`):
/// `res.setHeader('Cache-Control', 'no-store')`, `res.type('text/plain')` and
/// `res.send(policy)` after the `X-Robots-Tag` layer; `304` when the request
/// is fresh (`res.send` then drops the content headers and the body).
pub fn robots(info: &Info) -> Vec<u8> {
    let (etag, body) = (crate::front::ROBOTS_ETAG, crate::front::ROBOTS_BODY);
    if crate::front::robots_fresh(info) {
        let headers = [
            ("X-Powered-By", "Express"),
            ("X-Robots-Tag", "noindex, nofollow"),
            ("Cache-Control", "no-store"),
            ("ETag", etag),
        ];
        return express(304, "Not Modified", &headers, b"", info);
    }
    let length = body.len().to_string();
    let headers = [
        ("X-Powered-By", "Express"),
        ("X-Robots-Tag", "noindex, nofollow"),
        ("Cache-Control", "no-store"),
        ("Content-Type", "text/plain; charset=utf-8"),
        ("Content-Length", length.as_str()),
        ("ETag", etag),
    ];
    express(200, "OK", &headers, body, info)
}

/// An answer as Node writes Express's: the interim `100 Continue` Node sent
/// first, the status line, `headers`, then Node's `Date`, `Connection` and
/// `Keep-Alive`, and the body unless the request is a HEAD.
fn express(status: u16, reason: &str, headers: &[(&str, &str)], body: &[u8], info: &Info) -> Vec<u8> {
    let mut out = Vec::with_capacity(256 + body.len());
    if info.expect == Expect::Continue {
        out.extend_from_slice(CONTINUE);
    }
    out.extend_from_slice(format!("HTTP/1.1 {status} {reason}\r\n").as_bytes());
    for (name, value) in headers {
        out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    out.extend_from_slice(format!("Date: {}\r\n", http_date(SystemTime::now())).as_bytes());
    if info.keep_alive {
        out.extend_from_slice(format!("Connection: keep-alive\r\nKeep-Alive: {KEEP_ALIVE}\r\n\r\n").as_bytes());
    } else {
        out.extend_from_slice(b"Connection: close\r\n\r\n");
    }
    if info.method != b"HEAD" {
        out.extend_from_slice(body);
    }
    out
}

/// The year, month and day of a day counted from 1970-01-01.
fn civil(days: u64) -> (i64, i64, i64) {
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// `2026-12-17T02:26:54.120Z`, as JavaScript's `toISOString()`.
pub fn iso_date(at: SystemTime) -> String {
    let since = at.duration_since(UNIX_EPOCH).unwrap_or_default();
    let (days, rest) = (since.as_secs() / 86_400, since.as_secs() % 86_400);
    let (year, month, day) = civil(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60,
        since.subsec_millis()
    )
}

/// An IMF-fixdate (`Thu, 17 Dec 2026 02:26:54 GMT`), as Node's `utcDate()`.
pub fn http_date(at: SystemTime) -> String {
    let seconds = at.duration_since(UNIX_EPOCH).map(|elapsed| elapsed.as_secs()).unwrap_or(0);
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    let weekday = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][(days % 7) as usize];
    let (year, month, day) = civil(days);
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][(month - 1) as usize];
    format!(
        "{weekday}, {day:02} {month} {year} {:02}:{:02}:{:02} GMT",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn dates_are_imf_fixdates() {
        let at = |seconds| UNIX_EPOCH + Duration::from_secs(seconds);
        assert_eq!(http_date(at(0)), "Thu, 01 Jan 1970 00:00:00 GMT");
        assert_eq!(http_date(at(1_797_474_414)), "Thu, 17 Dec 2026 02:26:54 GMT");
        assert_eq!(http_date(at(951_782_400)), "Tue, 29 Feb 2000 00:00:00 GMT");
        assert_eq!(iso_date(at(1_797_474_414) + Duration::from_millis(7)), "2026-12-17T02:26:54.007Z");
    }

    #[test]
    fn answers_are_the_recorded_bytes() {
        let info = |method: &str, keep_alive, expect| Info {
            method: method.into(),
            target: b"/x".to_vec(),
            keep_alive,
            expect,
            host: true,
            if_none_match: None,
            if_modified_since: None,
            cache_control: None,
            version: (1, 1),
            refused: false,
        };
        let held = |info: &Info| {
            let bytes = express_json(503, "Service Unavailable", crate::gate::HELD_BODY, crate::gate::HELD_ETAG, info);
            let text = String::from_utf8(bytes).unwrap();
            // The date varies; the recording's is put in its place.
            let at = text.find("Date: ").unwrap();
            format!("{}Date: Thu, 17 Dec 2026 02:26:54 GMT{}", &text[..at], &text[at + 35..])
        };
        assert_eq!(
            held(&info("GET", false, Expect::None)),
            "HTTP/1.1 503 Service Unavailable\r\nX-Powered-By: Express\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: 40\r\nETag: W/\"28-rEgyCl1aJ15+Ik5OOQLuDP8sBng\"\r\nDate: Thu, 17 Dec 2026 02:26:54 GMT\r\nConnection: close\r\n\r\n{\"code\":\"bundle_runtime_admission_held\"}"
        );
        assert_eq!(
            held(&info("HEAD", true, Expect::None)),
            "HTTP/1.1 503 Service Unavailable\r\nX-Powered-By: Express\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: 40\r\nETag: W/\"28-rEgyCl1aJ15+Ik5OOQLuDP8sBng\"\r\nDate: Thu, 17 Dec 2026 02:26:54 GMT\r\nConnection: keep-alive\r\nKeep-Alive: timeout=5\r\n\r\n"
        );
        assert!(held(&info("POST", true, Expect::Continue)).starts_with("HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 503 "));
    }

    #[test]
    fn robots_answers_are_the_recorded_bytes() {
        // Recorded from registerIndexingPolicy under Express 5.2.1 and Node 26 (the date replaced).
        let dated = |bytes: Vec<u8>| {
            let text = String::from_utf8(bytes).unwrap();
            let at = text.find("Date: ").unwrap();
            format!("{}Date: D{}", &text[..at], &text[at + 35..])
        };
        let mut get = Info {
            method: b"GET".to_vec(),
            target: b"/robots.txt".to_vec(),
            keep_alive: false,
            expect: Expect::None,
            host: true,
            if_none_match: None,
            if_modified_since: None,
            cache_control: None,
            version: (1, 1),
            refused: false,
        };
        assert_eq!(
            dated(robots(&get)),
            "HTTP/1.1 200 OK\r\nX-Powered-By: Express\r\nX-Robots-Tag: noindex, nofollow\r\nCache-Control: no-store\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: 25\r\nETag: W/\"19-2NTlN/votVlrfMtAaltZ799LfR0\"\r\nDate: D\r\nConnection: close\r\n\r\nUser-agent: *\nDisallow: /"
        );
        let head = Info {
            method: b"HEAD".to_vec(),
            keep_alive: true,
            ..get.clone()
        };
        assert_eq!(
            dated(robots(&head)),
            "HTTP/1.1 200 OK\r\nX-Powered-By: Express\r\nX-Robots-Tag: noindex, nofollow\r\nCache-Control: no-store\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: 25\r\nETag: W/\"19-2NTlN/votVlrfMtAaltZ799LfR0\"\r\nDate: D\r\nConnection: keep-alive\r\nKeep-Alive: timeout=5\r\n\r\n"
        );
        get.if_none_match = Some(b"*".to_vec());
        assert_eq!(
            dated(robots(&get)),
            "HTTP/1.1 304 Not Modified\r\nX-Powered-By: Express\r\nX-Robots-Tag: noindex, nofollow\r\nCache-Control: no-store\r\nETag: W/\"19-2NTlN/votVlrfMtAaltZ799LfR0\"\r\nDate: D\r\nConnection: close\r\n\r\n"
        );
    }
}
