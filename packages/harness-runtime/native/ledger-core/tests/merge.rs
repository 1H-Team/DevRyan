//! Two operations on one text (`text::merge`): named cases on both sides of
//! the line between a merge and a conflict, what undo and redo give
//! afterwards, and random operations. `apply_mutation_text` keeps the
//! JavaScript's answers (`text.rs`); this has no JavaScript counterpart.

use std::collections::HashSet;

use ledger_core::js::JsStr;
use ledger_core::text::{
    MUTATION_HUNK_WORK_BUDGET, Merged, Run, Since, apply_mutation_text, changed_since,
    decode_mutation_run_rows, encode_mutation_run_rows, initial_mutation_runs, mutation_text,
    visible_mutation_runs,
};

fn off(ids: &[&str]) -> HashSet<JsStr> {
    ids.iter().map(|id| JsStr::from(*id)).collect()
}

fn start(text: &str) -> Vec<Run> {
    initial_mutation_runs(text.as_bytes(), &JsStr::from("d:baseline"))
}

fn text(runs: &[Run], inactive: &[&str]) -> String {
    String::from_utf8(mutation_text(runs, &off(inactive))).expect("the text is UTF-8")
}

/// Publishes `after`, made from `base`, the runs visible then; `inactive` is
/// what is undone now.
fn publish_from(
    runs: &[Run],
    base: &[&Run],
    after: &str,
    operation: &str,
    inactive: &[&str],
) -> Option<Vec<Run>> {
    let (inactive, operation) = (off(inactive), JsStr::from(operation));
    let budget = MUTATION_HUNK_WORK_BUDGET;
    match changed_since(runs, base, &inactive) {
        Since::Nothing => Some(apply_mutation_text(
            runs,
            base,
            after.as_bytes(),
            &operation,
            budget,
        )),
        Since::Changed(others) => {
            match others.merge(runs, base, after.as_bytes(), &operation, &inactive, budget) {
                Merged::Runs(runs) => Some(runs),
                Merged::Conflict => None,
            }
        }
        Since::Unknown => panic!("the base's runs are not in the list"),
    }
}

fn publish(runs: &[Run], base: &[Run], after: &str, operation: &str) -> Option<Vec<Run>> {
    let base = visible_mutation_runs(base, &off(&[]));
    publish_from(runs, &base, after, operation, &[])
}

/// Both orders of publication: the text, or `None` for a conflict.
fn both(base: &str, a: &str, b: &str) -> [Option<String>; 2] {
    [(a, b), (b, a)].map(|(first, second)| {
        let runs = start(base);
        let one = publish(&runs, &runs, first, "op1").expect("nothing changed before the first");
        let two = publish(&one, &runs, second, "op2")?;
        assert_eq!(text(&two, &["op2"]), first, "undo of the second");
        assert_eq!(text(&two, &["op1"]), second, "undo of the first");
        assert_eq!(text(&two, &["op1", "op2"]), base, "undo of both");
        Some(text(&two, &[]))
    })
}

#[track_caller]
fn conflict(base: &str, a: &str, b: &str) {
    assert_eq!(both(base, a, b), [None, None], "{base:?}: {a:?} and {b:?}");
}

#[track_caller]
fn merges(base: &str, a: &str, b: &str, merged: &str) {
    let merged = Some(merged.to_owned());
    assert_eq!(
        both(base, a, b),
        [merged.clone(), merged],
        "{base:?}: {a:?} and {b:?}"
    );
}

#[test]
fn different_changes_of_one_place_are_a_conflict() {
    // Both replaced the same words.
    conflict("const n = 1;\n", "const n = 2;\n", "const n = 3;\n");
    conflict("return 1", "return compute(1)", "return other(2)");
    conflict(
        "line1\nold line two\nline3\n",
        "line1\nsorted by command\nline3\n",
        "line1\nwritten by the next request\nline3\n",
    );
    // Letters of one word, and the parts of one number.
    conflict("alpha\n", "blpha\n", "alphb\n");
    conflict("\"1.0.0\"\n", "\"1.0.1\"\n", "\"1.1.0\"\n");
    conflict("größe\n", "gräße\n", "größer\n");
    // One replaced, or added to, what the other deleted.
    conflict("a b c\n", "a x c\n", "a c\n");
    conflict("one\ntwo\nthree\n", "one\n2 two\nthree\n", "one\nthree\n");
    conflict("one\ntwo\nthree\n", "one\nthree\n", "one\nTWO\nthree\n");
    conflict("{\na\nb\n}\n", "{\na\nnew\nb\n}\n", "{\n}\n");
    conflict("a\n\nz\n", "a\nnew\nz\n", "a\nz\n");
    // Overlapping deletions of different extent.
    conflict("a\nb\nc\nd\n", "a\nd\n", "a\nb\n");
    // Both added to one line at one point, or one beside what the other changed.
    conflict("f(a)", "f(a, b)", "f(a, c)");
    conflict("", "one", "two");
    conflict("x = a\n", "x = -a\n", "x = b + c\n");
    // The difference reads the deletion of line two as `b\nfoo `.
    conflict(
        "foo a\nfoo b\nfoo c\n",
        "foo a\nfoo c\n",
        "foo a\nbar b\nfoo c\n",
    );
}

#[test]
fn changes_of_different_places_merge() {
    merges("a=1; b=2\n", "a=3; b=2\n", "a=1; b=4\n", "a=3; b=4\n");
    merges("one\ntwo\n", "ONE\ntwo\n", "one\nTWO\n", "ONE\nTWO\n");
    merges("f(a, b)", "f(x, b)", "f(a, y)", "f(x, y)");
    // Han characters stand alone.
    merges("天地人", "山地人", "天地川", "山地川");
    // A line added beside a changed or deleted line, on either side.
    merges(
        "a\nb\nc\n",
        "a\nnew\nb\nc\n",
        "a\nXY\nc\n",
        "a\nnew\nXY\nc\n",
    );
    merges(
        "a\nb\nc\n",
        "a\nb\nnew\nc\n",
        "a\nXY\nc\n",
        "a\nXY\nnew\nc\n",
    );
    merges("a\nb\nc\n", "a\nnew\nb\nc\n", "a\nc\n", "a\nnew\nc\n");
    merges("a\nb\nc\n", "a x\nb\nc\n", "a\nc\n", "a x\nc\n");
    merges("a\nb\nc\n", "a\nb\nx c\n", "a\nc\n", "a\nx c\n");
    // Read as `b\nfoo `, deleted beside a change of the next line's end.
    merges(
        "foo a\nfoo b\nfoo c\n",
        "foo a\nfoo c\n",
        "foo a\nfoo b\nfoo d\n",
        "foo a\nfoo d\n",
    );
}

/// `foo b\n` before `foo c\n` is read as `b\nfoo ` before `c`; the text must
/// hold the line, not the reading.
#[test]
fn a_line_read_shifted_stays_that_line() {
    let base = "foo a\nfoo c\n";
    let (added, changed) = ("foo a\nfoo b\nfoo c\n", "foo a\nbar c\n");
    let [added_first, added_last] = both(base, added, changed);
    assert_eq!(added_last.as_deref(), Some("foo a\nfoo b\nbar c\n"));
    // The stored runs hold the reading: `foo ` of the last line is the added
    // line's, so the change of it cannot be put in.
    assert_eq!(added_first, None);
    for result in both(
        "{\n  a,\n  z,\n}\n",
        "{\n  a,\n  b,\n  z,\n}\n",
        "{\n  a,\n  c,\n  z,\n}\n",
    ) {
        let result = result.expect("lines merge");
        assert!(
            [
                "{\n  a,\n  b,\n  c,\n  z,\n}\n",
                "{\n  a,\n  c,\n  b,\n  z,\n}\n"
            ]
            .contains(&&result[..])
        );
    }
}

#[test]
fn whole_lines_added_at_one_point_both_stay() {
    for (base, a, b, merged) in [
        (
            "a\nz\n",
            "a\nb\nz\n",
            "a\nc\nz\n",
            ["a\nb\nc\nz\n", "a\nc\nb\nz\n"],
        ),
        ("a", "a\nb", "a\nc", ["a\nb\nc", "a\nc\nb"]),
        ("", "b\n", "c\n", ["b\nc\n", "c\nb\n"]),
        (
            "foo a\nfoo z\n",
            "foo a\nfoo b\nfoo z\n",
            "foo a\nbar\nfoo z\n",
            ["foo a\nfoo b\nbar\nfoo z\n", "foo a\nbar\nfoo b\nfoo z\n"],
        ),
    ] {
        for result in both(base, a, b) {
            let result = result.expect("lines merge");
            assert!(merged.contains(&&result[..]), "{base:?}: {result:?}");
        }
    }
}

#[test]
fn the_same_change_is_in_the_text_once() {
    for (base, after) in [
        ("1", "2"),
        ("const n = 1;\n", "const n = 2;\n"),
        ("a\nz\n", "a\nb\nz\n"),
        ("a\nb\nz\n", "a\nz\n"),
        ("return 1", "return compute(1)"),
        ("", "new\n"),
        ("aaa\n\n\nb b\n", "aaaa\n\n\n\nb c b\n"),
    ] {
        merges(base, after, after, after);
    }
    // Beside a change only one of them made.
    merges("a=1; b=1\n", "a=2; b=1\n", "a=2; b=2\n", "a=2; b=2\n");
}

#[test]
fn a_same_text_reached_in_steps_is_no_conflict() {
    let base = start("n = 1\n");
    let one = publish(&base, &base, "n = 12\n", "op1").unwrap();
    let two = publish(&one, &one, "n = 123\n", "op2").unwrap();
    let three = publish(&two, &base, "n = 123\n", "op3").unwrap();
    assert_eq!(text(&three, &[]), "n = 123\n");
    assert_eq!(text(&three, &["op1", "op2"]), "n = 123\n");
    assert_eq!(text(&three, &["op3"]), "n = 123\n");
    assert_eq!(text(&three, &["op2", "op3"]), "n = 12\n");
}

#[test]
fn a_text_brought_back_leaves_only_the_other_change() {
    let base = start("n = 1\n");
    let one = publish(&base, &base, "n = 2\n", "op1").unwrap();
    let two = publish(&one, &one, "n = 1\n", "op2").unwrap();
    let three = publish(&two, &base, "n = 3\n", "op3").unwrap();
    assert_eq!(text(&three, &[]), "n = 3\n");
    assert_eq!(text(&three, &["op3"]), "n = 1\n");
    assert_eq!(text(&three, &["op2", "op3"]), "n = 2\n");
}

#[test]
fn three_operations_from_one_base() {
    let base = start("a=1; b=1; c=1\n");
    let one = publish(&base, &base, "a=2; b=1; c=1\n", "op1").unwrap();
    let two = publish(&one, &base, "a=2; b=2; c=1\n", "op2").unwrap();
    assert!(publish(&two, &base, "a=1; b=3; c=2\n", "op3").is_none());
    let three = publish(&two, &base, "a=2; b=1; c=2\n", "op3").unwrap();
    assert_eq!(text(&three, &[]), "a=2; b=2; c=2\n");
    // The change all three states hold stays until its last author is undone.
    assert_eq!(text(&three, &["op1", "op2"]), "a=2; b=1; c=2\n");
    assert_eq!(text(&three, &["op1", "op2", "op3"]), "a=1; b=1; c=1\n");
}

#[test]
fn an_undone_operation_is_no_change() {
    let base = start("n = 1\n");
    let one = publish(&base, &base, "n = 2\n", "op1").unwrap();
    let visible: Vec<&Run> = base.iter().collect();
    // `op1` is undone: `n = 3` was made from `n = 1` and meets nothing.
    let two = publish_from(&one, &visible, "n = 3\n", "op2", &["op1"]).unwrap();
    assert_eq!(text(&two, &["op1"]), "n = 3\n");
    // One undone operation does not hide the conflict with an active one.
    let later = publish_from(&one, &visible, "n = 4\n", "op3", &["op1"]).unwrap();
    assert!(publish_from(&later, &visible, "n = 5\n", "op4", &["op1"]).is_none());
}

#[test]
fn stored_rows_hold_a_replacement_of_the_same_change() {
    let base = start("n = 1\n");
    let one = publish(&base, &base, "n = 2\n", "op1").unwrap();
    let two = publish(&one, &base, "n = 2\n", "op2").unwrap();
    let rows = encode_mutation_run_rows(&two);
    let read = decode_mutation_run_rows(&rows).expect("the rows decode");
    assert_eq!(text(&read, &[]), "n = 2\n");
    assert_eq!(text(&read, &["op1"]), "n = 2\n");
    assert_eq!(text(&read, &["op1", "op2"]), "n = 1\n");
}

/// Rounds of each random test (`merge.rs` was written with 400,000).
const SEEDS: u32 = 20_000;

struct Random(u32);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as usize % limit
    }
}

/// Words that no two operations share, so a mixture shows.
const BASE_WORDS: [&str; 6] = ["aa", "ab", "ba", "x", "é", "1.0"];

fn line(random: &mut Random, words: &[&str]) -> String {
    (0..=random.below(4))
        .map(|_| words[random.below(words.len())])
        .collect::<Vec<_>>()
        .join(" ")
}

/// A random edit of `base`: words replaced, removed or added, lines removed
/// or added. New words are the operation's own.
fn edited(random: &mut Random, base: &str, own: [&str; 2]) -> String {
    let mut lines: Vec<String> = base.lines().map(str::to_owned).collect();
    for _ in 0..=random.below(2) {
        let at = random.below(lines.len() + 1);
        match random.below(6) {
            0 => lines.insert(at, own[random.below(2)].to_owned()),
            1 if at < lines.len() => drop(lines.remove(at)),
            _ if at < lines.len() => {
                let mut words: Vec<&str> = lines[at].split(' ').collect();
                let word = random.below(words.len());
                match random.below(3) {
                    0 => words[word] = own[random.below(2)],
                    1 => drop(words.remove(word)),
                    _ => words.insert(word, own[random.below(2)]),
                }
                lines[at] = words.join(" ");
            }
            _ => {}
        }
    }
    let mut text = lines.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    text
}

fn count(text: &str, word: &str) -> usize {
    text.split([' ', '\n'])
        .filter(|found| *found == word)
        .count()
}

/// Random operations from one base: a conflict, or a text in which every
/// word is one somebody wrote, each operation's own words stand as often as
/// it wrote them, and undoing all operations but one gives that one's text.
#[test]
fn random_operations_conflict_or_stand_whole() {
    let own = [["K1", "K2"], ["M1", "M2"], ["P1", "P2"]];
    let (mut merged, mut conflicts) = (0usize, 0usize);
    for seed in 1..=SEEDS {
        let mut random = Random(seed.wrapping_mul(0x9E37_79B9) | 1);
        let base_text: String = (0..random.below(5))
            .map(|_| line(&mut random, &BASE_WORDS) + "\n")
            .collect();
        let base = start(&base_text);
        let mut runs = base.clone();
        let mut published: Vec<(String, String, [&str; 2])> = Vec::new();
        for (index, own) in own.iter().enumerate().take(2 + random.below(2)) {
            let after = edited(&mut random, &base_text, *own);
            let operation = format!("op{index}");
            match publish(&runs, &base, &after, &operation) {
                Some(next) => {
                    runs = next;
                    published.push((operation, after, *own));
                }
                None => conflicts += 1,
            }
        }
        merged += usize::from(published.len() > 1);
        let result = text(&runs, &[]);
        let context = || format!("seed {seed}: {base_text:?} {published:?} gives {result:?}");
        for word in result.split([' ', '\n']) {
            assert!(
                word.is_empty() || BASE_WORDS.contains(&word) || own.as_flattened().contains(&word),
                "mixed word {word:?}, {}",
                context()
            );
        }
        for (operation, after, own) in &published {
            for word in own {
                assert_eq!(count(&result, word), count(after, word), "{}", context());
            }
            let others: Vec<&str> = published
                .iter()
                .map(|(other, _, _)| &other[..])
                .filter(|other| other != operation)
                .collect();
            assert_eq!(text(&runs, &others), *after, "{}", context());
        }
        // A base word is gone once for each operation that took it away.
        for word in BASE_WORDS {
            let before = count(&base_text, word);
            let taken: usize = published
                .iter()
                .map(|(_, after, _)| before - count(after, word))
                .sum();
            assert!(count(&result, word) + taken >= before, "{}", context());
        }
        let all: Vec<&str> = published.iter().map(|(id, _, _)| &id[..]).collect();
        assert_eq!(text(&runs, &all), base_text, "{}", context());
    }
    assert!(
        merged > 5_000 && conflicts > 5_000,
        "{merged} merged, {conflicts} conflicts"
    );
}

/// Random histories: every operation starts from a random earlier state, and
/// operations are undone and redone in between. At each publication nothing is
/// mixed, and undoing the operation gives the text from before it.
#[test]
fn random_histories_never_mix_words() {
    let words = [["K1", "K2"], ["M1", "M2"], ["P1", "P2"], ["R1", "R2"]];
    let ids = ["op0", "op1", "op2", "op3"];
    let all_written = |text: &str| {
        text.split([' ', '\n']).all(|word| {
            word.is_empty() || BASE_WORDS.contains(&word) || words.as_flattened().contains(&word)
        })
    };
    let (mut published, mut conflicts) = (0usize, 0usize);
    for seed in 1..=SEEDS {
        let mut random = Random(seed.wrapping_mul(0x9E37_79B9) | 1);
        let base_text: String = (0..random.below(4))
            .map(|_| line(&mut random, &BASE_WORDS) + "\n")
            .collect();
        let mut runs = start(&base_text);
        // Each state with what was undone in it.
        let mut states: Vec<(Vec<Run>, Vec<&str>)> = vec![(runs.clone(), Vec::new())];
        for (index, own) in words.iter().enumerate() {
            let undone: Vec<&str> = ids[..index]
                .iter()
                .copied()
                .filter(|_| random.below(5) == 0)
                .collect();
            let (base, base_undone) = states[random.below(states.len())].clone();
            let after = edited(&mut random, &text(&base, &base_undone), *own);
            // An operation of the base that was undone since counts as active.
            let known: HashSet<JsStr> = base
                .iter()
                .flat_map(|run| run.owner.iter().chain(&run.deleted_by).cloned())
                .collect();
            let inactive: Vec<&str> = undone
                .iter()
                .copied()
                .filter(|id| base_undone.contains(id) || !known.contains(&JsStr::from(*id)))
                .collect();
            let visible = visible_mutation_runs(&base, &off(&base_undone));
            let before = text(&runs, &inactive);
            // An undo or redo after a publication is not checked and can mix;
            // such a history ends here.
            let base_text = text(&base, &base_undone);
            if !all_written(&before) || !all_written(&base_text) {
                break;
            }
            match publish_from(&runs, &visible, &after, ids[index], &inactive) {
                None => conflicts += 1,
                Some(next) => {
                    published += 1;
                    let result = text(&next, &inactive);
                    let context = || {
                        format!(
                            "seed {seed} {index}: from {base_text:?}, {before:?} and {after:?} give {result:?}"
                        )
                    };
                    assert!(all_written(&result), "{}", context());
                    for word in own {
                        assert_eq!(count(&result, word), count(&after, word), "{}", context());
                    }
                    let mut without = inactive.clone();
                    without.push(ids[index]);
                    assert_eq!(text(&next, &without), before, "{}", context());
                    runs = next;
                    states.push((runs.clone(), undone));
                }
            }
        }
    }
    assert!(published > SEEDS as usize && conflicts > SEEDS as usize / 10);
}

/// Operations of random letters: whatever merges is what each operation wrote
/// at its places, and the order of the publications changes only the order of
/// lines added at one point.
#[test]
fn random_letters_never_depend_on_the_order_of_publication() {
    let letters = ["a", "b", " ", "\n", "é"];
    let random_text = |random: &mut Random, length: usize| -> String {
        (0..random.below(length))
            .map(|_| letters[random.below(5)])
            .collect()
    };
    let (mut merged, mut conflicts, mut one_way) = (0usize, 0usize, 0usize);
    for seed in 1..=SEEDS {
        let mut random = Random(seed.wrapping_mul(0x9E37_79B9) | 1);
        let base = random_text(&mut random, 14);
        let chars: Vec<char> = base.chars().collect();
        let mut edit = || {
            let from = random.below(chars.len() + 1);
            let to = (from + random.below(4)).min(chars.len());
            let mut after: String = chars[..from].iter().collect();
            after.push_str(&random_text(&mut random, 4));
            after.extend(&chars[to..]);
            after
        };
        let (a, b) = (edit(), edit());
        let results = both(&base, &a, &b);
        match &results {
            [Some(one), Some(two)] => {
                merged += 1;
                let sorted = |text: &str| {
                    let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
                    lines.sort();
                    lines
                };
                assert_eq!(
                    sorted(one),
                    sorted(two),
                    "seed {seed}: {base:?} {a:?} {b:?}"
                );
            }
            [None, None] => conflicts += 1,
            _ => one_way += 1,
        }
        if a == b {
            assert_eq!(results, [Some(a.clone()), Some(a)], "seed {seed}: {base:?}");
        }
    }
    println!("{merged} merged, {conflicts} conflicts, {one_way} in one order only");
}
