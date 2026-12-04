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
fn examples_parse() {
    let examples = [
        ("examples/fib.rs", "type-checked 2 items OK\n"),
        ("examples/factorial.rs", "type-checked 2 items OK\n"),
        ("examples/point.rs", "type-checked 3 items OK\n"),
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
