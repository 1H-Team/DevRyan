//! The app and the server agree on which variables are secrets: the same cases, asked of both.

use std::process::Command;

use devryan_app_backend::is_launch_secret;

const CASES: &[(&str, &str, bool)] = &[
    ("PATH", "/usr/bin", false),
    ("ACME_SETTING", "made-up", false),
    ("KEYBOARD", "made-up", false),
    ("KEY", "made-up", false),
    ("ACME_TOKEN", "made-up", true),
    ("acme_token", "made-up", true),
    ("DEVRYAN_UI_PASSWORD", "made-up", true),
    ("TUNNEL_CRED_CONTENTS", "made-up", true),
    ("OPENCODE_AUTH_CONTENT", "made-up", true),
    ("ACMEAPIKEY", "made-up", true),
    ("ACME_API_KEY_FILE", "made-up", true),
    ("SIGNING_KEY", "made-up", true),
    ("GIT_CONFIG_VALUE_0", "AUTHORIZATION: bearer made-up", true),
    ("GIT_CONFIG_PARAMETERS", "'http.extraHeader=Authorization : Basic made-up'", true),
    ("ACME_SETTING", "preauthorization: none", false),
    ("ACME_SETTING", "x_authorization: none", false),
    ("ACME_URL", "https://user:made-up@127.0.0.1:9/", true),
    ("ACME_URL", "postgres://:made-up@127.0.0.1/db", true),
    ("ACME_URL", "x://a:b:made-up@127.0.0.1", true),
    ("ACME_URL", "https://user@127.0.0.1:9/", false),
    ("ACME_URL", "https://user:@127.0.0.1:9/", false),
    ("ACME_URL", "https://127.0.0.1:9/a@b", false),
    ("ACME_URLS", "https://a.invalid https://user:made-up@127.0.0.1", true),
    ("HTTPS_PROXY", "http://user:made-up@127.0.0.1:9", false),
    ("ACME_SETTING", "é://é:é@é", true),
];

#[test]
fn the_app_and_the_server_know_the_same_secrets() {
    let module = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../shared-runtime/lib/launch-secret-names.js");
    let cases: Vec<_> = CASES.iter().map(|(name, value, _)| [name, value]).collect();
    let script = format!(
        "const {{ isLaunchSecret }} = await import({module:?}); console.log(JSON.stringify({}.map(([name, value]) => isLaunchSecret(name, value))));",
        serde_json::json!(cases)
    );
    let answer = Command::new("node").args(["--input-type=module", "-e", &script]).output().unwrap();
    let server: Vec<bool> = serde_json::from_slice::<serde_json::Value>(&answer.stdout)
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|known| known.as_bool().unwrap())
        .collect();
    assert_eq!(server.len(), CASES.len());
    for ((name, value, secret), server) in CASES.iter().zip(server) {
        assert_eq!((is_launch_secret(name, value), server), (*secret, *secret), "{name}={value}");
    }
}
