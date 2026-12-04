//! End-to-end tests that run the `ferrite` binary.

use std::process::{Command, Output, Stdio};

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
        ("examples/primes_print.rs", "type-checked 2 items OK\n"),
        ("examples/collatz.rs", "type-checked 2 items OK\n"),
        ("examples/structs_print.rs", "type-checked 6 items OK\n"),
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

/// A scratch directory for one test, inside Cargo's temporary directory.
fn scratch_dir(test: &str) -> std::path::PathBuf {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("cli")
        .join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn dash_s_writes_assembly_next_to_the_source() {
    let dir = scratch_dir("dash_s_default");
    let source = dir.join("fib.rs");
    std::fs::copy("examples/fib.rs", &source).unwrap();
    let output = ferrite(&[source.to_str().unwrap(), "-S"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "");
    let asm = std::fs::read_to_string(dir.join("fib.s")).unwrap();
    assert!(asm.contains("\n_start:\n"));
    assert!(asm.contains("\n_fe_main:\n"));
    assert!(asm.contains("\n_fe_fib:\n"));
    assert!(asm.contains("# fn fib(n: i64) -> i64\n"));
}

#[test]
fn dash_s_with_dash_o_writes_to_that_path() {
    let dir = scratch_dir("dash_s_output");
    let target = dir.join("out.s");
    let output = ferrite(&["examples/gcd.rs", "-S", "-o", target.to_str().unwrap()]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        std::fs::read_to_string(&target)
            .unwrap()
            .contains("\n_fe_gcd:\n")
    );
}

#[test]
fn dash_o_builds_an_executable() {
    let dir = scratch_dir("dash_o");
    let executable = dir.join("gcd");
    let output = ferrite(&["examples/gcd.rs", "-o", executable.to_str().unwrap()]);
    assert!(output.status.success(), "{}", stderr(&output));
    let status = Command::new(&executable).status().unwrap();
    assert_eq!(status.code(), Some(21));
}

#[test]
fn run_reports_and_returns_the_exit_status() {
    let output = ferrite(&["examples/fib.rs", "--run"]);
    assert_eq!(output.status.code(), Some(55));
    assert_eq!(stdout(&output), "exit status: 55\n");
}

#[test]
fn run_shows_panics() {
    let output = ferrite(&["tests/run/divide_by_zero.rs", "--run"]);
    assert_eq!(output.status.code(), Some(101));
    assert_eq!(stdout(&output), "exit status: 101\n");
    assert_eq!(
        stderr(&output),
        "thread 'main' panicked: attempt to divide by zero\n"
    );
}

#[test]
fn dash_s_and_run_cannot_be_combined() {
    let output = ferrite(&["examples/fib.rs", "-S", "--run"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).starts_with("error: `-S` and `--run` cannot be combined\n"));
}

#[test]
fn refuses_to_overwrite_the_source() {
    let dir = scratch_dir("overwrite");
    let source = dir.join("prog.rs");
    std::fs::copy("examples/fib.rs", &source).unwrap();
    let path = source.to_str().unwrap();
    let output = ferrite(&[path, "-S", "-o", path]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("refusing to overwrite the source file"));
    assert_eq!(
        std::fs::read_to_string(&source).unwrap(),
        std::fs::read_to_string("examples/fib.rs").unwrap()
    );
}

#[test]
fn struct_examples_run() {
    let output = ferrite(&["examples/point.rs", "--run"]);
    assert_eq!(stdout(&output), "exit status: 33\n");
    assert_eq!(output.status.code(), Some(33));
    let output = ferrite(&["examples/rect.rs", "--run"]);
    assert_eq!(stdout(&output), "exit status: 60\n");
    assert_eq!(output.status.code(), Some(60));
}

#[test]
fn o0_is_the_default() {
    let dir = scratch_dir("o0_is_the_default");
    let default = dir.join("default.s");
    let o0 = dir.join("o0.s");
    let o1 = dir.join("o1.s");
    for (flag, path) in [(None, &default), (Some("-O0"), &o0), (Some("-O1"), &o1)] {
        let mut args = vec!["examples/primes.rs", "-S", "-o", path.to_str().unwrap()];
        if let Some(flag) = flag {
            args.push(flag);
        }
        let output = ferrite(&args);
        assert!(output.status.success(), "{}", stderr(&output));
    }
    let read = |path: &std::path::PathBuf| std::fs::read_to_string(path).unwrap();
    assert_eq!(read(&default), read(&o0));
    assert_ne!(read(&default), read(&o1));
    // -O is the same as -O1.
    let o = dir.join("o.s");
    let output = ferrite(&["examples/primes.rs", "-S", "-o", o.to_str().unwrap(), "-O"]);
    assert!(output.status.success());
    assert_eq!(read(&o), read(&o1));
}

#[test]
fn o1_warns_about_a_division_that_always_panics() {
    let output = ferrite(&["tests/run/opt_literal_divide_by_zero.rs", "-O", "--run"]);
    let expected_start = "\
warning: this operation will panic at runtime
 --> tests/run/opt_literal_divide_by_zero.rs:9:9
  |
9 |     a + 7 / (3 - 3)
  |         ^^^^^^^^^^^
  = note: attempt to divide by zero
thread 'main' panicked: attempt to divide by zero
";
    assert_eq!(stderr(&output), expected_start);
    assert_eq!(stdout(&output), "exit status: 101\n");
    // No folding at -O0, so no warning.
    let output = ferrite(&["tests/run/opt_literal_divide_by_zero.rs", "--run"]);
    assert_eq!(
        stderr(&output),
        "thread 'main' panicked: attempt to divide by zero\n"
    );
}

#[test]
fn o2_warns_once_about_a_division_that_always_panics() {
    // Both the HIR folder and the TAC folder see the division; the warning
    // must still appear once.
    let output = ferrite(&["tests/run/opt_literal_divide_by_zero.rs", "-O2", "--run"]);
    let stderr = stderr(&output);
    assert_eq!(
        stderr.matches("warning: this operation will panic").count(),
        1,
        "{stderr}"
    );
    assert!(stderr.ends_with("thread 'main' panicked: attempt to divide by zero\n"));
    assert_eq!(stdout(&output), "exit status: 101\n");
}

#[test]
fn tac_snapshot() {
    let output = ferrite(&["examples/fib.rs", "--tac"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let expected = "\
fn fib(n)

bb0:  # entry
  branch n < 2 then bb1 else bb2

bb1:  # preds: bb0
  t1 = n
  jump bb3

bb2:  # preds: bb0
  t2 = n - 1
  t3 = call fib(t2)
  t4 = n - 2
  t5 = call fib(t4)
  t1 = t3 + t5
  jump bb3

bb3:  # preds: bb1, bb2
  return t1

fn main()

bb0:  # entry
  ret = call fib(10)
  return ret
";
    assert_eq!(stdout(&output), expected);
}

#[test]
fn o2_runs_the_examples() {
    let examples = [
        ("examples/fib.rs", 55),
        ("examples/primes.rs", 25),
        ("examples/rect.rs", 60),
    ];
    for (path, status) in examples {
        let output = ferrite(&[path, "-O2", "--debug-checks", "--run"]);
        assert_eq!(
            output.status.code(),
            Some(status),
            "{path}: {}",
            stderr(&output)
        );
    }
}

#[test]
fn cfg_dot_prints_a_digraph_per_function() {
    let output = ferrite(&["examples/fib.rs", "--cfg-dot"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let out = stdout(&output);
    assert!(out.starts_with("digraph \"fib\" {\n"), "{out}");
    assert_eq!(out.matches("digraph ").count(), 2, "{out}");
    assert!(out.contains("digraph \"main\" {\n"), "{out}");
    assert!(out.contains("  bb0 -> bb1 [label=\"then\"];\n"), "{out}");
    assert!(out.contains("  bb0 -> bb2 [label=\"else\"];\n"), "{out}");
    assert!(out.contains("  bb1 -> bb3;\n"), "{out}");
    assert!(out.contains("branch n < 2 then bb1 else bb2\\l"), "{out}");
}

#[test]
fn liveness_flag_annotates_blocks_and_instructions() {
    let output = ferrite(&["examples/fib.rs", "--liveness"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let out = stdout(&output);
    assert!(out.contains("bb0:  # entry; in: {n}; out: {n}\n"), "{out}");
    assert!(
        out.contains("bb3:  # preds: bb1, bb2; in: {t1}; out: {}\n"),
        "{out}"
    );
    assert!(
        out.contains("  t3 = call fib(t2)         # live: {n, t3}\n"),
        "{out}"
    );
}

#[test]
fn regalloc_flag_prints_intervals_and_assignments() {
    let output = ferrite(&["examples/fib.rs", "--regalloc"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let out = stdout(&output);
    assert!(
        out.starts_with("fn fib\n   0  entry: n\n      bb0:\n"),
        "{out}"
    );
    assert!(out.contains("   5    t3 = call fib(t2)\n"), "{out}");
    assert!(
        out.contains("    n          [0, 6]     crosses a call  -> %rbx\n"),
        "{out}"
    );
    assert!(
        out.contains("    t2         [4, 5]                     -> %r10\n"),
        "{out}"
    );
    assert!(out.contains("fn main\n   0  entry\n"), "{out}");
}

#[test]
fn canaries_catch_a_clobbered_callee_saved_register() {
    let dir = scratch_dir("canaries_catch_a_clobbered_callee_saved_register");
    let asm_path = dir.join("fib.s");
    let output = ferrite(&[
        "examples/fib.rs",
        "-O2",
        "--debug-checks",
        "-S",
        "-o",
        asm_path.to_str().unwrap(),
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    let asm = std::fs::read_to_string(&asm_path).unwrap();

    // Untouched, the program exits normally; with main overwriting %r14
    // and never restoring it, `_start` must notice.
    let clobbered = asm.replace("_fe_main:\n", "_fe_main:\n    movq $0, %r14\n");
    assert_ne!(clobbered, asm);
    for (name, text, status, stderr_text) in [
        ("ok", &asm, 55, ""),
        (
            "clobbered",
            &clobbered,
            101,
            "thread 'main' panicked: callee-saved register clobbered\n",
        ),
    ] {
        let source = dir.join(format!("{name}.s"));
        let object = dir.join(format!("{name}.o"));
        let executable = dir.join(name);
        std::fs::write(&source, text).unwrap();
        let assembled = Command::new("as")
            .args(["--64", "-o"])
            .arg(&object)
            .arg(&source)
            .status()
            .unwrap();
        assert!(assembled.success());
        let linked = Command::new("ld")
            .arg("-o")
            .arg(&executable)
            .arg(&object)
            .status()
            .unwrap();
        assert!(linked.success());
        let run = Command::new(&executable).output().unwrap();
        assert_eq!(run.status.code(), Some(status), "{name}");
        assert_eq!(String::from_utf8_lossy(&run.stderr), stderr_text, "{name}");
    }
}

#[test]
fn help_lists_every_option() {
    let output = ferrite(&["--help"]);
    assert!(output.status.success());
    let help = stdout(&output);
    let options = [
        "-o <path>",
        "-S",
        "--run",
        "--tokens",
        "--ast",
        "--hir",
        "--layout",
        "--tac",
        "--liveness",
        "--regalloc",
        "--cfg-dot",
        "-O0",
        "-O, -O1",
        "-O2",
        "--debug-checks",
        "--check-stack-alignment",
        "--no-regalloc",
        "-h, --help",
    ];
    for option in options {
        assert!(help.contains(option), "--help doesn't mention {option}");
    }
    for group in ["Compile:", "Inspect", "Optimize:", "Debug:"] {
        assert!(help.contains(group), "--help has no {group} group");
    }
}

#[test]
fn a_closed_pipe_ends_output_quietly() {
    // `ferrite f.rs --tokens | head -1`: the reader goes away after one
    // line, and ferrite must stop without a panic message.
    let mut child = Command::new(env!("CARGO_BIN_EXE_ferrite"))
        .args(["examples/rect.rs", "--tokens"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let output = child.wait_with_output().unwrap();
    assert_eq!(stderr(&output), "");
}
