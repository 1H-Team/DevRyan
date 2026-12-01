//! Fixed values the JavaScript gives (computed with Node and written here),
//! and one write and read on a real folder. The differential
//! (tests/plans-store-differential.mjs) is the proof of equality; these keep
//! `cargo test` honest without Electron.

use devryan_plans_store::atomic::SystemEnv;
use devryan_plans_store::js::JsStr;
use devryan_plans_store::text::{
    base64url, create_project_id_from_path, relative, resolve_plan_project_storage_id, sanitize_plan_path_segment, string_to_number,
};
use devryan_plans_store::{
    Input, NoHooks, RealPlanFs, ResolveInput, WriteKind, WriteRequest, read_plan_revision, resolve_session_plan_revision, sha256, write_plan_revision,
};

fn s(text: &str) -> Input {
    Input::String(JsStr::from(text))
}

#[test]
fn sha256_matches_known_digests() {
    assert_eq!(
        sha256::hex(&sha256::digest(b"")),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256::hex(&sha256::digest(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let long = vec![b'a'; 1_000_000];
    assert_eq!(
        sha256::hex(&sha256::digest(&long)),
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
    );
}

#[test]
fn project_ids_follow_the_javascript() {
    // node -e "Buffer.from('/p/>>>').toString('base64url')"
    assert_eq!(base64url(b"/p/>>>"), "L3AvPj4-");
    assert_eq!(base64url(b"ab"), "YWI");
    assert_eq!(create_project_id_from_path(&JsStr::from("/p/>>>")), "path_L3AvPj4-");
    assert_eq!(create_project_id_from_path(&JsStr::from("///")), "path_Ly8v");
    // BH8's finding: two directories share one plans folder.
    for directory in ["/p/>>", "/p/>>>"] {
        let id = create_project_id_from_path(&JsStr::from(directory));
        assert_eq!(sanitize_plan_path_segment(JsStr::from(id.as_str()).units()), "path_L3AvPj4");
    }
    assert_eq!(sanitize_plan_path_segment(JsStr::from(" ..a//b\\\\c--d\u{1f600}e. ").units()), "a-b-c-d-e");
    let long = format!("path_{}", "a".repeat(300));
    assert_eq!(
        resolve_plan_project_storage_id(&long),
        format!("path_sha256_{}", sha256::hex(&sha256::digest(long.as_bytes())))
    );
}

#[test]
fn numbers_follow_string_to_number() {
    let n = |text: &str| string_to_number(JsStr::from(text).units());
    assert_eq!(n(" 42 "), 42.0);
    assert_eq!(n("0x1F"), 31.0);
    assert_eq!(n("0b101"), 5.0);
    assert_eq!(n("0o17"), 15.0);
    assert_eq!(n(""), 0.0);
    assert_eq!(n("1e3"), 1000.0);
    assert_eq!(n(".5e1"), 5.0);
    assert_eq!(n("-Infinity"), f64::NEG_INFINITY);
    // node -e "Number('0x20000000000001')" (a tie, rounded to even)
    assert_eq!(n("0x20000000000001"), 9007199254740992.0);
    assert_eq!(n("0x20000000000003"), 9007199254740996.0);
    for refused in ["1_000", "12px", "-0x10", "0x", "e5", "1e", ".", "\u{661}"] {
        assert!(n(refused).is_nan(), "{refused}");
    }
}

#[test]
fn relative_follows_path_posix() {
    assert_eq!(relative("/a/b", "/a/b/c/d"), "c/d");
    assert_eq!(relative("/a/b/..", "/a/x"), "x");
    assert_eq!(relative("/a/b", "/a/c"), "../c");
    assert_eq!(relative("/", "/x"), "x");
    assert_eq!(relative("/a", "/a"), "");
}

#[test]
fn resolves_writes_and_reads_a_plan() {
    let root = std::env::temp_dir().join(format!("devryan-plans-store-test-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let root = std::fs::canonicalize(&root).unwrap();
    let data = root.join("data");
    std::fs::create_dir(&data).unwrap();
    let outcome = std::panic::catch_unwind(|| {
        let revision = resolve_session_plan_revision(&ResolveInput {
            data_directory: s(data.to_str().unwrap()),
            directory: s("/Users/dev/My Project/"),
            session_created: s(" 1731000000000 "),
            session_slug: s("Brave Fox!"),
            source_message_id: s(" msg_01 "),
        })
        .unwrap();
        assert!(
            revision
                .path
                .to_string_lossy()
                .ends_with("/projects/path_L1VzZXJzL2Rldi9NeSBQcm9qZWN0/plans/1731000000000-Brave-Fox-msg_01.md")
        );
        let created = write_plan_revision(
            &revision,
            &WriteRequest {
                text: Input::String(JsStr::from_units(vec![0x61, 0xd800])),
                expected_version: Input::Undefined,
                create: true,
            },
            &RealPlanFs,
            &mut SystemEnv,
            &mut NoHooks,
        )
        .unwrap();
        assert_eq!(created.kind, WriteKind::Created);
        let read = read_plan_revision(&revision, &RealPlanFs).unwrap();
        assert_eq!(read.content, JsStr::from("a\u{fffd}"));
        assert_eq!(read.version, created.version);
        let stale = write_plan_revision(
            &revision,
            &WriteRequest {
                text: s("next"),
                expected_version: s(&"0".repeat(64)),
                create: false,
            },
            &RealPlanFs,
            &mut SystemEnv,
            &mut NoHooks,
        )
        .unwrap_err();
        assert_eq!(stale.code, "plan_version_conflict");
        assert_eq!(stale.version.as_deref(), Some(read.version.as_str()));
        assert!(!std::path::Path::new(&format!("{}.lock", revision.path.to_string_lossy())).exists());
    });
    std::fs::remove_dir_all(&root).unwrap();
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}
