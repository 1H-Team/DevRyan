//! Against small servers on loopback that answer as the DevRyans of different versions do.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread;

use super::*;

const SOON: [Duration; 2] = [Duration::from_millis(500); 2];

/// A server that gives `answers` in turn, and what each request was: its head and its body.
fn server(answers: Vec<String>) -> (Address, Receiver<(String, String)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = Address::read(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let (tell, asked) = channel();
    thread::spawn(move || {
        for answer in answers {
            let (stream, _) = listener.accept().unwrap();
            let _ = tell.send(request(&stream));
            (&stream).write_all(answer.as_bytes()).unwrap();
        }
    });
    (address, asked)
}

fn request(stream: &TcpStream) -> (String, String) {
    let mut reader = BufReader::new(stream);
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut head).unwrap(), 0, "half a request: {head}");
    }
    let head = head.to_lowercase();
    let length = head
        .split_once("content-length: ")
        .map_or(0, |(_, rest)| rest.lines().next().unwrap().parse().unwrap());
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    (head, String::from_utf8(body).unwrap())
}

fn answer(status: u16, headers: &str, body: &Value) -> String {
    let body = body.to_string();
    format!(
        "HTTP/1.1 {status} X\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n{body}",
        body.len()
    )
}

fn now() -> Value {
    json!({ "status": "ok", "devryanVersion": "2.0.15", "openchamberVersion": "2.0.15" })
}

fn reached(address: &Address) -> Result<Connection, Refusal> {
    reach(address, vec![], &SOON)
}

#[test]
fn an_address_is_a_server_and_nothing_more() {
    for (text, address) in [
        ("https://dev.example.com:4096", "https://dev.example.com:4096"),
        (" http://127.0.0.1:3000/?token=x#top ", "http://127.0.0.1:3000"),
        ("https://example.com/devryan/", "https://example.com/devryan"),
        ("http://[::1]:80", "http://[::1]:80"),
    ] {
        assert_eq!(Address::read(text).unwrap().to_string(), address);
    }
    for text in [
        "",
        "dev.example.com",
        "ftp://example.com",
        "file:///etc",
        "https://",
        "https://me:word@example.com",
        "/x",
    ] {
        assert_eq!(Address::read(text), None, "{text}");
    }
}

#[test]
fn a_person_signs_in_and_the_session_goes_with_every_request_after() {
    let locked = json!({ "authenticated": false, "locked": true, "mode": "multi-user" });
    let (address, asked) = server(vec![
        answer(200, "", &now()),
        answer(401, "Set-Cookie: old=; Path=/; Max-Age=0\r\n", &locked),
        answer(401, "", &json!({ "error": "Invalid credentials" })),
        answer(
            200,
            "Set-Cookie: one=a%2F1; Path=/; HttpOnly\r\nSet-Cookie: two=b; Path=/\r\n",
            &json!({ "authenticated": true, "principal": { "id": "one" } }),
        ),
        answer(200, "Set-Cookie: two=; Max-Age=0\r\n", &json!([])),
        answer(200, "", &json!([])),
    ]);
    let connection = reached(&address).unwrap();
    let gate = Gate {
        accounts: true,
        ..Gate::default()
    };
    assert_eq!(connection.access(), Access::Asked(gate));
    let person = |password: &str| Person::Password {
        email: "one@example.com".into(),
        password: password.into(),
    };
    assert_eq!(connection.sign_in(person("not this")), Access::Asked(Gate::default()));
    assert_eq!(connection.sign_in(person("made up")), Access::Granted("one".into()));
    connection.get("/api/devryan/x").unwrap();
    // A page's clone of it has the session as it is now.
    connection.clone().get("/api/devryan/x").unwrap();

    let asked: Vec<_> = asked.iter().collect();
    assert!(asked[0].0.starts_with("get /health "));
    assert!(
        asked[3].0.starts_with("post /auth/session ") && asked[3].0.contains("x-devryan-csrf: 1\r\n"),
        "{}",
        asked[3].0
    );
    let sent: Value = serde_json::from_str(&asked[3].1).unwrap();
    assert_eq!(sent, json!({ "email": "one@example.com", "password": "made up", "trustDevice": false }));
    assert!(asked[..4].iter().all(|(head, _)| !head.contains("cookie:")));
    assert!(asked[4].0.contains("cookie: one=a%2f1; two=b\r\n"), "{}", asked[4].0);
    assert!(asked[5].0.contains("cookie: one=a%2f1\r\n"), "{}", asked[5].0);
}

#[test]
fn a_server_from_before_the_rename_is_asked_by_its_own_names() {
    let (address, asked) = server(vec![
        answer(200, "", &json!({ "status": "ok", "openchamberVersion": "1.2.20" })),
        answer(200, "", &json!([])),
        answer(200, "", &json!([])),
    ]);
    let connection = reached(&address).unwrap();
    connection.get("/api/devryan/scheduled-tasks/status").unwrap();
    connection.get("/api/config/settings").unwrap();
    let heads: Vec<_> = asked.iter().skip(1).map(|(head, _)| head).collect();
    assert!(heads[0].starts_with("get /api/openchamber/scheduled-tasks/status "), "{}", heads[0]);
    assert!(heads[1].starts_with("get /api/config/settings "), "{}", heads[1]);
}

#[test]
fn what_is_no_devryan_is_told_apart_from_nothing() {
    for (is, refusal) in [
        (answer(200, "", &json!({ "status": "ok" })), Refusal::NotDevRyan),
        (answer(404, "", &Value::Null), Refusal::NotDevRyan),
        (answer(302, "Location: https://example.com/\r\n", &Value::Null), Refusal::NotDevRyan),
        (
            "HTTP/1.1 200 X\r\nConnection: close\r\nContent-Length: 6\r\n\r\n<html>".into(),
            Refusal::NotDevRyan,
        ),
        (answer(502, "", &Value::Null), Refusal::Unreachable),
    ] {
        assert_eq!(reached(&server(vec![is.clone()]).0).err(), Some(refusal), "{is}");
    }
    assert_eq!(reached(&Address::read("http://127.0.0.1:1").unwrap()).err(), Some(Refusal::Unreachable));
}

#[test]
fn every_answer_of_the_session_has_a_meaning() {
    let read = |status, body| {
        super::read(&Answer {
            status,
            next_cursor: None,
            body,
        })
    };
    let gate = |mut body: Value| {
        (body["authenticated"], body["locked"]) = (false.into(), true.into());
        super::gate(&Answer {
            status: 401,
            next_cursor: None,
            body,
        })
        .unwrap()
    };
    assert!(gate(json!({ "tunnelLocked": true })).tunnel);
    assert_eq!(read(200, json!({ "authenticated": true })), Access::Granted(OWNER.into()));
    let offered = json!([{ "role": "admin", "label": "Agent admin" }, { "role": "owner", "label": "x" }, { "role": "developer", "label": " " }]);
    assert_eq!(
        gate(json!({ "agentTestIdentities": offered })).tests,
        [("admin".to_owned(), "Agent admin".to_owned())]
    );
    for (status, body, refusal) in [
        (200, json!({}), Refusal::Unexpected),
        (401, json!({ "error": "Local administrator access is loopback-only" }), Refusal::Unexpected),
        (429, json!({ "retryAfter": 61 }), Refusal::TooManyAttempts { minutes: 2 }),
        (429, json!({}), Refusal::TooManyAttempts { minutes: 1 }),
        (503, json!({ "code": "managed_account_auth_required" }), Refusal::AccountsRequired),
        (503, json!({ "code": "schema_migration_required" }), Refusal::SchemaOutdated),
        (503, json!({ "code": "identity_unavailable" }), Refusal::IdentityUnavailable),
        (503, json!({}), Refusal::Unexpected),
    ] {
        assert_eq!(read(status, body), Access::Refused(refusal));
    }
}

/// What answers 401 to everything is asked for no password; a DevRyan behind a gate says how it wants one.
#[test]
fn only_a_server_that_shows_it_is_devryan_may_ask_for_a_password() {
    let stranger = "HTTP/1.1 401 X\r\nConnection: close\r\nContent-Length: 15\r\n\r\n<h1>Router</h1>";
    for says in [
        stranger.to_owned(),
        answer(401, "", &json!({ "error": "no" })),
        answer(401, "", &json!({ "authenticated": false })),
    ] {
        let (address, asked) = server(vec![says.clone(), says.clone()]);
        assert_eq!(reached(&address).err(), Some(Refusal::NotDevRyan), "{says}");
        assert!(asked.iter().all(|(head, _)| head.starts_with("get ")));
    }
    for asks in [
        json!({ "authenticated": false, "locked": true }),
        json!({ "authenticated": false, "mode": "multi-user" }),
    ] {
        let asks = answer(401, "", &asks);
        let (address, _asked) = server(vec![asks.clone(), asks.clone(), asks]);
        assert!(matches!(reached(&address).unwrap().access(), Access::Asked(_)));
    }
}

#[test]
fn a_password_does_not_follow_a_redirect() {
    for status in [301, 302, 303, 307, 308] {
        let elsewhere = TcpListener::bind("127.0.0.1:0").unwrap();
        elsewhere.set_nonblocking(true).unwrap();
        let to = format!("Location: http://{}/auth/session\r\n", elsewhere.local_addr().unwrap());
        let (address, asked) = server(vec![answer(200, "", &now()), answer(status, &to, &Value::Null)]);
        let person = Person::Password {
            email: String::new(),
            password: "made up".into(),
        };
        let connection = reached(&address).unwrap();
        // One who follows it may wait for an answer that nobody gives.
        let (tell, told) = channel();
        thread::spawn(move || tell.send(connection.sign_in(person)));
        let said = told.recv_timeout(Duration::from_secs(5));
        assert_eq!(
            elsewhere.accept().err().map(|error| error.kind()),
            Some(std::io::ErrorKind::WouldBlock),
            "{status}"
        );
        assert_eq!(said, Ok(Access::Refused(Refusal::Unexpected)), "{status}");
        assert!(asked.iter().nth(1).unwrap().1.contains("made up"));
    }
}

#[test]
fn plain_http_is_open_to_everyone_but_this_machine() {
    let open = |text: &str| Address::read(text).unwrap().is_open();
    for text in [
        "http://office.example.com",
        "http://10.0.0.2:3000",
        "http://[2001:db8::1]:80/devryan",
        "HTTP://192.168.1.2",
        "http://127.evil.example.com",
        "http://localhost.example.com",
    ] {
        assert!(open(text), "{text}");
    }
    for text in [
        "https://office.example.com",
        "https://10.0.0.2",
        "http://127.0.0.1:3000",
        "http://127.9.9.9",
        "http://[::1]:3000",
        "http://localhost",
        "http://LocalHost:80/devryan",
    ] {
        assert!(!open(text), "{text}");
    }
}

/// openssl's own small web server with a certificate made for this test.
struct Secure {
    home: std::path::PathBuf,
    server: Child,
    port: u16,
}

impl Secure {
    fn start() -> Self {
        let home = std::env::temp_dir().join(format!("devryan-app-tls-{}", std::process::id()));
        std::fs::create_dir(&home).unwrap();
        let openssl = |arguments: &str| {
            let mut command = Command::new("/usr/bin/openssl");
            command
                .current_dir(&home)
                .args(arguments.split(' '))
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            command
        };
        std::fs::write(
            home.join("made.cnf"),
            "[req]\ndistinguished_name=name\nx509_extensions=ext\nprompt=no\n[name]\nCN=127.0.0.1\n[ext]\nsubjectAltName=IP:127.0.0.1\nbasicConstraints=CA:FALSE\n",
        )
        .unwrap();
        let made = openssl("req -x509 -newkey rsa:2048 -nodes -days 2 -config made.cnf -keyout key.pem -out cert.pem").status();
        assert!(made.unwrap().success());
        std::fs::write(home.join("health"), format!("HTTP/1.0 200 OK\r\n\r\n{}", now())).unwrap();
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let server = openssl(&format!("s_server -accept {port} -key key.pem -cert cert.pem -HTTP -quiet"))
            .spawn()
            .unwrap();
        let secure = Self { home, server, port };
        let since = std::time::Instant::now();
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(since.elapsed() < Duration::from_secs(20), "openssl serves nothing");
            thread::sleep(Duration::from_millis(20));
        }
        secure
    }
}

impl Drop for Secure {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

#[test]
fn a_certificate_nobody_vouches_for_is_refused_and_a_trusted_one_works() {
    let secure = Secure::start();
    let address = Address::read(&format!("https://127.0.0.1:{}", secure.port)).unwrap();
    let certificate = Certificate::from_pem(&std::fs::read(secure.home.join("cert.pem")).unwrap()).unwrap();
    let trusted = reach(&address, vec![certificate], &[Duration::from_secs(10)]);
    assert_eq!(trusted.err(), None);
    assert_eq!(reached(&address).err(), Some(Refusal::Unreachable));
}
