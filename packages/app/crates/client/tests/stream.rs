//! The threads and sockets around the core: a scripted server on loopback
//! that cuts its stream, says nothing, goes away and comes back.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use devryan_app_backend::Connection;
use devryan_app_client::sessions::Sessions;
use devryan_app_client::{Client, Watching};
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(20);

#[derive(Clone)]
struct Server {
    titles: Arc<Mutex<Vec<String>>>,
    asked: Arc<Mutex<HashMap<String, usize>>>,
    /// Each stream the app opened, once its subscription is told, with the `Last-Event-ID` it came with.
    streams: Sender<(TcpStream, Option<String>)>,
}

fn session(id: usize, title: &str) -> Value {
    json!({ "id": format!("s{id}"), "title": title, "directory": "/one", "time": { "created": id + 1, "updated": 1 } })
}

impl Server {
    fn start() -> (Self, String, Receiver<(TcpStream, Option<String>)>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let (tell, streams) = channel();
        let server = Self {
            titles: Arc::new(Mutex::new(vec!["Alpha".into(), "Beta".into()])),
            asked: Arc::default(),
            streams: tell,
        };
        let serving = server.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                let server = serving.clone();
                std::thread::spawn(move || server.serve(stream));
            }
        });
        (server, address, streams)
    }

    fn serve(&self, mut stream: TcpStream) {
        let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
        while let Some(Ok(first)) = lines.next() {
            let headers: Vec<String> = lines.by_ref().map_while(Result::ok).take_while(|line| !line.is_empty()).collect();
            let path = first.split(' ').nth(1).unwrap_or_default().to_owned();
            *self.asked.lock().unwrap().entry(path.clone()).or_default() += 1;
            if path == "/api/global/event" {
                let last = headers
                    .iter()
                    .find_map(|line| line.to_lowercase().strip_prefix("last-event-id: ").map(str::to_owned));
                let ready = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\nevent: devryan.subscription-ready\ndata: {}\n\n";
                stream.write_all(ready.as_bytes()).unwrap();
                let _ = self.streams.send((stream, last));
                return;
            }
            let body = match path.split('?').next().unwrap() {
                "/api/config/settings" => json!({ "projects": [{ "id": "one", "path": "/one" }] }),
                "/api/experimental/session" => self.titles.lock().unwrap().iter().enumerate().map(|(id, title)| session(id, title)).collect(),
                "/api/session-activity" => json!({}),
                _ => json!([]),
            }
            .to_string();
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            if stream.write_all(answer.as_bytes()).is_err() {
                return;
            }
        }
    }
}

fn titles(sessions: &Sessions) -> Vec<String> {
    let Sessions::Ready(list) = sessions else { return vec![] };
    list.projects
        .iter()
        .flat_map(|project| &project.groups)
        .flat_map(|group| &group.sessions)
        .map(|node| node.session.title.clone())
        .collect()
}

/// Waits until the list has a session of this title.
fn wait_for(watching: &mut Watching<Sessions>, title: &str) {
    let since = Instant::now();
    let mut last = vec![];
    loop {
        if let Some(sessions) = watching.take() {
            last = titles(&sessions);
            if last.iter().any(|known| known == title) {
                return;
            }
        }
        assert!(since.elapsed() < WAIT, "no {title} in {last:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn update(id: usize, title: &str) -> String {
    let event = json!({ "directory": "/one", "payload": { "type": "session.updated", "properties": { "info": session(id, title) } } });
    format!("id: {title}\ndata: {event}\n\n")
}

#[test]
fn a_cut_stream_and_a_silent_end_are_made_good() {
    let (server, address, streams) = Server::start();
    let woken = Arc::new(Mutex::new(0));
    let wakes = woken.clone();
    let client = Client::start(Connection::to(&address).unwrap(), Arc::new(move || *wakes.lock().unwrap() += 1));
    let mut watching = client.sessions();
    let (mut stream, last) = streams.recv_timeout(WAIT).unwrap();
    assert_eq!(last, None);
    wait_for(&mut watching, "Alpha");
    stream.write_all(update(0, "Told").as_bytes()).unwrap();
    wait_for(&mut watching, "Told");

    // Cut in the middle of an event; what was in it happened all the same.
    let half = update(0, "Halved");
    stream.write_all(&half.as_bytes()[..half.len() / 2]).unwrap();
    server.titles.lock().unwrap()[0] = "Halved".into();
    stream.shutdown(Shutdown::Both).unwrap();
    let (stream, last) = streams.recv_timeout(WAIT).unwrap();
    assert_eq!(last.as_deref(), Some("told"));
    wait_for(&mut watching, "Halved");

    // Ended between two events, with a change nobody told.
    server.titles.lock().unwrap().push("Gamma".into());
    stream.shutdown(Shutdown::Both).unwrap();
    let (stream, _) = streams.recv_timeout(WAIT).unwrap();
    wait_for(&mut watching, "Gamma");
    assert!(*woken.lock().unwrap() > 0);

    // Whoever drops the client has its connection closed at once.
    drop(client);
    stream.set_read_timeout(Some(WAIT)).unwrap();
    let ended = std::io::Read::read(&mut &stream, &mut [0; 16]);
    assert!(matches!(ended, Ok(0)) || ended.is_err_and(|error| error.kind() == std::io::ErrorKind::ConnectionReset));
}

#[test]
fn nothing_is_made_while_nobody_looks_and_a_burst_wakes_once_a_frame() {
    let (_server, address, streams) = Server::start();
    let woken = Arc::new(Mutex::new(0_u32));
    let wakes = woken.clone();
    let client = Client::start(Connection::to(&address).unwrap(), Arc::new(move || *wakes.lock().unwrap() += 1));
    let (mut stream, _) = streams.recv_timeout(WAIT).unwrap();
    stream.write_all(update(0, "Unseen").as_bytes()).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(*woken.lock().unwrap(), 0);

    let mut watching = client.sessions();
    wait_for(&mut watching, "Unseen");
    let (before, since) = (*woken.lock().unwrap(), Instant::now());
    for index in 0..400 {
        stream.write_all(update(0, &format!("T{index}")).as_bytes()).unwrap();
        std::thread::sleep(Duration::from_millis(1));
    }
    wait_for(&mut watching, "T399");
    let frames = since.elapsed().as_millis() as u32 / 16 + 2;
    let wakes = *woken.lock().unwrap() - before;
    assert!(wakes <= frames, "{wakes} wakes in {frames} frames");
}
