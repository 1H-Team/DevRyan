//! The binding on the native target, with a test host in place of the import.

use super::*;

fn deliver(message: &str) -> String {
    let ptr = sc_input(message.len());
    assert_ne!(ptr, 0);
    INPUT.with(|input| input.borrow_mut()[..message.len()].copy_from_slice(message.as_bytes()));
    assert_eq!(sc_deliver(message.len()), 0);
    OUTPUT.with(|output| String::from_utf8(output.borrow().clone()).expect("UTF-8"))
}

#[test]
fn hello_answers_the_protocol_and_version() {
    set_test_host(Rc::new(|_| panic!("no request expected")));
    let answer = deliver(r#"{"t":"hello","protocol":"devryan-scheduler-candidate","version":7,"engine":"v8","eager":true,"release":true,"context":true}"#);
    assert!(
        answer.starts_with(r#"{"r":{"protocol":"devryan-scheduler-candidate","version":7,"members":["#),
        "{answer}"
    );
    assert_eq!(sc_abi_version(), ABI_VERSION);
}

#[test]
fn sync_and_release_answer_with_nothing_crossed() {
    set_test_host(Rc::new(|_| panic!("no request expected")));
    deliver(r#"{"t":"hello","protocol":"devryan-scheduler-candidate","version":7}"#);
    assert_eq!(deliver(r#"{"t":"sync"}"#), r#"{"r":[]}"#);
    assert_eq!(deliver(r#"{"t":"release","ids":[1,2]}"#), r#"{"r":null}"#);
    assert_eq!((sc_table_len(), sc_table_live()), (0, 0));
}

#[test]
fn the_input_buffer_only_grows() {
    let first = sc_input(64);
    assert_eq!(sc_input(16), first);
}
