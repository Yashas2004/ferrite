//! End-to-end tests that run the `ferrite` binary.

use std::process::{Command, Output};

fn ferrite(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ferrite"))
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("failed to run ferrite")
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("stdout is UTF-8")
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).expect("stderr is UTF-8")
}

#[test]
fn examples_type_check() {
    let examples = [
        ("examples/fib.rs", "type-checked 2 items OK\n"),
        ("examples/factorial.rs", "type-checked 2 items OK\n"),
        ("examples/point.rs", "type-checked 3 items OK\n"),
        ("examples/gcd.rs", "type-checked 2 items OK\n"),
        ("examples/primes.rs", "type-checked 2 items OK\n"),
        ("examples/rect.rs", "type-checked 7 items OK\n"),
    ];
    for (path, expected) in examples {
        let output = ferrite(&[path]);
        assert!(output.status.success(), "{path}: {}", stderr(&output));
        assert_eq!(stdout(&output), expected, "{path}");
    }
}

#[test]
fn fib_ast_snapshot() {
    let output = ferrite(&["examples/fib.rs", "--ast"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let expected = "\
Program [1:1]
  Fn fib [4:1]
    Param n: i64 [4:8]
    ReturnType i64 [4:19]
    body: Block [4:23]
      tail: If [5:5]
        cond: Binary < [5:8]
          Ident n [5:8]
          Int 2 [5:12]
        then: Block [5:14]
          tail: Ident n [6:9]
        else: Block [7:12]
          tail: Binary + [8:9]
            Call fib [8:9]
              Binary - [8:13]
                Ident n [8:13]
                Int 1 [8:17]
            Call fib [8:22]
              Binary - [8:26]
                Ident n [8:26]
                Int 2 [8:30]
  Fn main [12:1]
    ReturnType i64 [12:14]
    body: Block [12:18]
      tail: Call fib [13:5]
        Int 10 [13:9]
";
    assert_eq!(stdout(&output), expected);
}

#[test]
fn parse_error_is_rendered_and_fails() {
    let output = ferrite(&["tests/fixtures/missing_semicolon.rs"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout(&output), "");
    let expected = "\
error: expected `;`, found `let`
 --> tests/fixtures/missing_semicolon.rs:2:14
  |
2 |     let x = 1
  |              ^
";
    assert_eq!(stderr(&output), expected);
}

#[test]
fn tokens_flag_alone_does_not_parse() {
    // `--tokens` is a lexer debugging aid and works on files that the
    // parser rejects.
    let output = ferrite(&["tests/fixtures/missing_semicolon.rs", "--tokens"]);
    assert!(output.status.success());
    assert!(stdout(&output).starts_with("1:1      Fn\n"));
}

#[test]
fn missing_input_is_a_usage_error() {
    let output = ferrite(&[]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("usage: ferrite"));
}

/// Runs ferrite on a fixture that must fail, and returns its stderr.
fn expect_failure(fixture: &str) -> String {
    let path = format!("tests/fixtures/{fixture}");
    let output = ferrite(&[&path]);
    assert_eq!(output.status.code(), Some(1), "{fixture} should fail");
    assert_eq!(stdout(&output), "", "{fixture}");
    stderr(&output)
}

#[test]
fn type_error_fixtures() {
    // (fixture, first line of the error, location line)
    let cases = [
        (
            "type_mismatch.rs",
            "error: mismatched types: expected `i64`, found `bool`",
            "7:12",
        ),
        (
            "immutable_assign.rs",
            "error: cannot assign twice to immutable variable `count`",
            "3:5",
        ),
        (
            "missing_field.rs",
            "error: missing field `y` in initializer of `Point`",
            "7:13",
        ),
        (
            "break_outside_loop.rs",
            "error: `break` outside of a loop",
            "3:9",
        ),
        (
            "recursive_struct.rs",
            "error: recursive type `Node` has infinite size",
            "3:5",
        ),
        (
            "wrong_arity.rs",
            "error: this function takes 2 arguments but 1 argument was supplied",
            "6:5",
        ),
        ("no_main.rs", "error: `main` function not found", "3:2"),
        (
            "loop_with_break.rs",
            "error: mismatched types: expected `i64`, found `()`",
            "2:5",
        ),
    ];
    for (fixture, message, location) in cases {
        let rendered = expect_failure(fixture);
        let mut lines = rendered.lines();
        assert_eq!(lines.next(), Some(message), "{fixture}");
        let expected_location = format!(" --> tests/fixtures/{fixture}:{location}");
        assert_eq!(lines.next(), Some(expected_location.as_str()), "{fixture}");
    }
}

#[test]
fn type_mismatch_snapshot() {
    let expected = "\
error: mismatched types: expected `i64`, found `bool`
 --> tests/fixtures/type_mismatch.rs:7:12
  |
7 |     double(ready)
  |            ^^^^^
  |
note: parameter declared here
 --> tests/fixtures/type_mismatch.rs:1:11
  |
1 | fn double(n: i64) -> i64 {
  |           ------
";
    assert_eq!(expect_failure("type_mismatch.rs"), expected);
}

#[test]
fn immutable_assign_snapshot() {
    let expected = "\
error: cannot assign twice to immutable variable `count`
 --> tests/fixtures/immutable_assign.rs:3:5
  |
3 |     count = count + 1;
  |     ^^^^^^^^^^^^^^^^^
  |
help: consider making this binding mutable: `mut count`
 --> tests/fixtures/immutable_assign.rs:2:9
  |
2 |     let count = 0;
  |         -----
";
    assert_eq!(expect_failure("immutable_assign.rs"), expected);
}

#[test]
fn ast_flag_alone_does_not_type_check() {
    let output = ferrite(&["tests/fixtures/type_mismatch.rs", "--ast"]);
    assert!(output.status.success());
    assert!(stdout(&output).starts_with("Program [1:1]\n"));
}

#[test]
fn fib_hir_snapshot() {
    let output = ferrite(&["examples/fib.rs", "--hir"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let expected = include_str!("fixtures/fib.hir");
    assert_eq!(stdout(&output), expected);
}
