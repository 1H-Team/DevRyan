//! Hand-written cases, each an answer V8 gives (checked under Electron's Node
//! when written); the bulk of the proof is the V8 vectors
//! (`client-engine-runner/tests/regex_vectors.rs`) and the differential.

use super::*;

fn u(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn t(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

fn re(source: &str, flags: &str) -> RegExp {
    RegExp::new(std::sync::Arc::new(Regex::compile(source, flags).unwrap_or_else(|error| panic!("{error}"))))
}

fn exec(source: &str, flags: &str, input: &str) -> Option<Vec<Option<String>>> {
    let text = u(input);
    re(source, flags).exec(&text).map(|found| {
        let mut out = vec![Some(t(&found.text(&text)))];
        out.extend((1..=found.groups.len()).map(|number| found.group(&text, number).map(|group| t(&group))));
        out
    })
}

fn replace(source: &str, flags: &str, input: &str, template: &str) -> String {
    t(&re(source, flags).replace(&u(input), Replacement::Template(&u(template))).unwrap())
}

fn split(source: &str, input: &str, limit: Option<u32>) -> Vec<Option<String>> {
    re(source, "")
        .split(&u(input), limit)
        .into_iter()
        .map(|piece| piece.map(|piece| t(&piece)))
        .collect()
}

fn s(items: &[&str]) -> Vec<Option<String>> {
    items.iter().map(|item| Some((*item).to_owned())).collect()
}

#[test]
fn the_subset_parses_and_the_rest_is_refused() {
    for (source, flags) in [
        (r"^(?:session|draft):.+", ""),
        (r"^[a-zA-Z][a-zA-Z\d+\-.]*:\/\/", ""),
        (
            r"\bhttps?:\/\/(?:localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1\])(?::\d{2,5})?(?:\/[^\s<>`\u0000-\u001f]*)?",
            "gi",
        ),
        (r"\p{Cc}", "u"),
        ("(^|[\\r\\n])([ \\t]*`{0,3}<!--\\s*plan\\s*-->`{0,3}[ \\t]*)(?=\\r?\\n|$)", "g"),
        (r"^\s{0,3}#{1,6}\s+(.+?)\s*#*\s*$", ""),
        ("[“”]", "g"),
        (r"[]", ""),
        (r"[^]", ""),
        (r"[--a]", ""),
    ] {
        assert!(Regex::compile(source, flags).is_ok(), "/{source}/{flags} parses");
    }
    for (source, flags) in [
        (r"(?<=a)b", ""),
        (r"(?<name>a)", ""),
        (r"(a)\1", ""),
        (r"a{", ""),
        (r"]", ""),
        (r"[\d-z]", ""),
        (r"\cJ", ""),
        (r"\p{L}", "u"),
        (r"\p{Cc}", ""),
        (r".", "u"),
        (r"[^a]", "u"),
        (r"é", "i"),
        (r"(?=a)*", ""),
        (r"^*", ""),
        (r"a{2,1}", ""),
        (r"a{1001}", ""),
        (r"a", "m"),
        (r"a", "gg"),
        (r"a", "iu"),
        (r"\-", "u"),
        (r"(a", ""),
        (r"a)", ""),
    ] {
        assert!(Regex::compile(source, flags).is_err(), "/{source}/{flags} is refused");
    }
}

#[test]
fn exec_follows_irregexp_order() {
    assert_eq!(exec("a|ab", "", "abc"), Some(s(&["a"])));
    assert_eq!(exec("(a|ab)(c|bcd)(d*)", "", "abcd"), Some(s(&["abcd", "a", "bcd", ""])));
    assert_eq!(exec("a+?", "", "aaa"), Some(s(&["a"])));
    assert_eq!(
        exec(r"^\s{0,3}#{1,6}\s+(.+?)\s*#*\s*$", "", "## Title ##  "),
        Some(s(&["## Title ##  ", "Title"]))
    );
    // Captures inside a quantified atom are reset on each iteration.
    assert_eq!(
        exec("(z)((a+)?(b+)?(c))*", "", "zaacbbbcac"),
        Some(vec![
            Some("zaacbbbcac".into()),
            Some("z".into()),
            Some("ac".into()),
            Some("a".into()),
            None,
            Some("c".into())
        ])
    );
    // An iteration past the minimum that matches empty is refused.
    assert_eq!(exec("(a*)*", "", "b"), Some(vec![Some(String::new()), None]));
    assert_eq!(exec("(a*)+", "", "b"), Some(s(&["", ""])));
    assert_eq!(exec("(?:a?){2}", "", ""), Some(s(&[""])));
    // A lookahead keeps its captures (positive) and never lets them out (negative).
    assert_eq!(exec("(?=(a+))", "", "baaabac"), Some(s(&["", "aaa"])));
    assert_eq!(exec("(?!(a))b", "", "ab"), Some(vec![Some("b".into()), None]));
    assert_eq!(exec(r"\bfoo\b", "i", "a FOO."), Some(s(&["FOO"])));
    assert_eq!(exec(r"^.$", "", "\r"), None);
    assert_eq!(exec(r"\s", "", "\u{85}"), None);
    assert_eq!(exec(r"\s", "", "\u{feff}"), Some(s(&["\u{feff}"])));
    assert_eq!(exec("k", "i", "\u{212a}"), None);
    assert_eq!(exec("[a-z]+", "i", "ABC\u{17f}"), Some(s(&["ABC"])));
    assert_eq!(exec(r"\p{Cc}", "u", "a\u{9f}"), Some(s(&["\u{9f}"])));
}

#[test]
fn last_index_with_g() {
    let mut pattern = re("a", "g");
    let text = u("aba");
    assert_eq!(pattern.exec(&text).map(|found| found.index), Some(0));
    assert_eq!(pattern.last_index, 1);
    assert_eq!(pattern.exec(&text).map(|found| found.index), Some(2));
    assert_eq!(pattern.exec(&text), None);
    assert_eq!(pattern.last_index, 0);
    pattern.last_index = 9;
    assert_eq!(pattern.exec(&text), None);
    assert_eq!(pattern.last_index, 0);
    let mut plain = re("a", "");
    plain.last_index = 2;
    assert_eq!(plain.exec(&text).map(|found| found.index), Some(0));
    assert_eq!(plain.last_index, 2);
}

#[test]
fn replace_and_get_substitution() {
    assert_eq!(replace("b", "", "abc", "[$&|$`|$'|$$|$0|$1]"), "a[b|a|c|$|$0|$1]c");
    assert_eq!(replace("(b)", "", "abc", "$10|$01|$00|$2"), "ab0|b|$00|$2c");
    assert_eq!(replace("x*", "g", "abc", "-"), "-a-b-c-");
    assert_eq!(replace(r"\s+", "g", " a  b ", " "), " a b ");
    assert_eq!(replace("$", "g", "ab", "$"), "ab$");
    let mut calls = Vec::new();
    let mut function = |args: &[Value]| {
        calls.push(args.len());
        Ok(Value::Number(args.len() as f64))
    };
    let out = re("(a)|(b)", "g").replace(&u("ab"), Replacement::Function(&mut function)).unwrap();
    assert_eq!(t(&out), "55");
    assert_eq!(calls, vec![5, 5]);
    assert!(re("a", "").replace_all(&u("a"), Replacement::Template(&u(""))).is_err());
}

#[test]
fn split_match_all_and_search() {
    assert_eq!(split(r"\r?\n", "a\r\nb\nc", None), s(&["a", "b", "c"]));
    assert_eq!(split("", "abc", None), s(&["a", "b", "c"]));
    assert_eq!(
        split("(-)|(_)", "a-b_c", Some(4)),
        vec![Some("a".into()), Some("-".into()), None, Some("b".into())]
    );
    assert_eq!(split("x*", "", None), Vec::<Option<String>>::new());
    assert_eq!(split("x", "", None), s(&[""]));
    assert_eq!(split("a", "abc", Some(0)), Vec::<Option<String>>::new());
    let text = u("a1b22");
    let mut digits = re(r"\d+", "g");
    digits.last_index = 2;
    assert_eq!(digits.match_all(&text).unwrap().iter().map(|found| found.index).collect::<Vec<_>>(), vec![3]);
    assert_eq!(digits.last_index, 2);
    assert_eq!(
        digits.match_global(&text).map(|all| all.iter().map(|item| t(item)).collect::<Vec<_>>()),
        Some(vec!["1".to_owned(), "22".to_owned()])
    );
    assert_eq!(digits.last_index, 0);
    let mut search = re("b", "g");
    search.last_index = 1;
    assert_eq!(search.search(&text), 2);
    assert_eq!(search.last_index, 1);
    assert!(re("a", "").match_all(&text).is_err());
}

#[test]
fn unicode_advances_by_code_point() {
    let text = u("a😀");
    assert_eq!(re(r"\B", "u").exec(&text).map(|found| found.index), Some(3));
    assert_eq!(re(r"\B", "u").exec(&u("a😀b")), None);
    assert_eq!(re(r"\B", "").exec(&text).map(|found| found.index), Some(2));
    assert_eq!(re("(?:)", "u").split(&u("😀"), None).len(), 1);
    assert_eq!(re("(?:)", "").split(&u("😀"), None).len(), 2);
}
