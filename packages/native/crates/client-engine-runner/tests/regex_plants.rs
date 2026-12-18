//! The regex engine's planted differences (package C10, `plants::PLANTS`
//! with family `regex`): each run of this crate's binary with one of them
//! (`client-engine-runner --regex-probe --plant=<id>`) on the requests of the
//! tracked vectors must answer at least one probe otherwise than V8, and the
//! binary without a plant must answer every probe as V8 did. So the per-push
//! vectors catch every plant (the differential is the larger net, run by hand).

use std::io::Write;
use std::process::{Command, Stdio};

use devryan_client_engine::plants::PLANTS;
use devryan_client_engine_runner::json::{Json, parse, write};

fn text_of(json: &Json) -> String {
    let mut out = Vec::new();
    write(json, &mut out);
    String::from_utf8(out).expect("UTF-8")
}

/// The binary's answers, each re-written by the same writer as the expected ones.
fn answers(requests: &str, plant: Option<&str>) -> Vec<String> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_client-engine-runner"));
    command.arg("--regex-probe");
    if let Some(plant) = plant {
        command.arg(format!("--plant={plant}"));
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("the runner starts");
    let mut stdin = child.stdin.take().expect("stdin");
    let input = requests.to_owned();
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let output = child.wait_with_output().expect("the runner answers");
    writer.join().expect("the writer").expect("the requests are written");
    assert!(output.status.success(), "the runner with {plant:?} exited {}", output.status);
    String::from_utf8(output.stdout)
        .expect("UTF-8")
        .lines()
        .map(|line| text_of(&parse(line.as_bytes()).expect("an answer is JSON")))
        .collect()
}

#[test]
fn every_regex_plant_is_caught_by_the_vectors() {
    let mut requests = String::new();
    let mut expected = Vec::new();
    for line in include_str!("regex-vectors.ndjson").lines().skip(1).filter(|line| !line.is_empty()) {
        let row = parse(line.as_bytes()).expect("a vector line is JSON");
        expected.push(text_of(row.get("answer").expect("an answer")));
        requests.push_str(line);
        requests.push('\n');
    }
    let control = answers(&requests, None);
    assert_eq!(control.len(), expected.len());
    assert!(
        control == expected,
        "without a plant the runner answers {} probes otherwise than V8",
        control.iter().zip(&expected).filter(|(a, b)| a != b).count()
    );
    let plants: Vec<&str> = PLANTS.iter().filter(|plant| plant.family == "regex").map(|plant| plant.id).collect();
    assert!(plants.len() >= 20, "{} regex plants; the package plants at least 20", plants.len());
    let escaped: Vec<&str> = plants.into_iter().filter(|plant| answers(&requests, Some(plant)) == expected).collect();
    assert!(escaped.is_empty(), "regex plants no vector catches: {}", escaped.join(", "));
}
