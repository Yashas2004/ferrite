//! End-to-end tests: compile programs with ferrite, run them, and check
//! their exit status.
//!
//! Every program in `tests/run/` starts with a line stating what it must
//! do:
//!
//! ```text
//! // expect: 55
//! // expect-panic: attempt to divide by zero
//! ```
//!
//! `expect: N` means exit status N. `expect-panic: MSG` means exit status
//! 101 with `thread 'main' panicked: MSG` on stderr.
//!
//! Every program is compiled and run in four configurations, `-O0`,
//! `-O1`, `-O2`, and `-O2 --no-regalloc` (every vreg in the frame), and
//! must meet its expectation in each, with identical exit statuses and
//! panic messages: a differential test of the optimizers and the register
//! allocator. Programs are compiled with `--debug-checks`, so a misaligned
//! call, a read from a dead frame or a clobbered callee-saved register
//! fails loudly.
//!
//! The next lines may state warnings that every configuration but `-O0`
//! must print, one per line:
//!
//! ```text
//! // expect-warning: this operation will panic at runtime
//! ```
//!
//! A program without such lines must compile without any warning.
//!
//! They may also state what the program prints to stdout, one line each,
//! in order:
//!
//! ```text
//! // expect-stdout: 42
//! // expect-stdout: true
//! ```
//!
//! Every configuration must print exactly those lines, and a program
//! without such lines must print nothing. Warning and stdout lines may
//! come in any order; the first other line ends them.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// How long a compiled program may run before it is killed.
const TIMEOUT: Duration = Duration::from_secs(10);

/// The configurations every program is tested in: the options passed
/// besides `--debug-checks`.
const CONFIGS: [&[&str]; 4] = [&["-O0"], &["-O1"], &["-O2"], &["-O2", "--no-regalloc"]];

enum Expectation {
    Status(i32),
    Panic(String),
}

/// Everything a program's header comments state.
struct Spec {
    expectation: Expectation,
    /// The warnings every level but `-O0` must print.
    warnings: Vec<String>,
    /// The lines the program must print to stdout.
    stdout: Vec<String>,
}

/// What running a program did.
#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    /// `None` if killed by a signal.
    status: Option<i32>,
    stdout: String,
    stderr: String,
}

#[test]
fn run_programs() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/run");
    let mut paths = Vec::new();
    for entry in fs::read_dir(&dir).expect("tests/run exists") {
        let path = entry.expect("readable directory entry").path();
        if path.extension().is_some_and(|ext| ext == "rs") {
            paths.push(path);
        }
    }
    paths.sort();
    assert!(!paths.is_empty(), "no programs in {}", dir.display());

    // Check every program, then report all failures together.
    let mut failures = Vec::new();
    for path in &paths {
        if let Err(message) = check_program(path) {
            failures.push(format!("{}: {message}", file_name(path)));
        }
    }
    if !failures.is_empty() {
        panic!(
            "{} of {} programs failed:\n\n{}\n",
            failures.len(),
            paths.len(),
            failures.join("\n\n")
        );
    }
}

#[test]
fn examples_run() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let primes = [
        "2", "3", "5", "7", "11", "13", "17", "19", "23", "29", "31", "37", "41", "43", "47",
    ];
    let corners = ["2", "3", "12", "3", "12", "8", "2", "8", "true", "false"];
    // Each example's name, exit status and stdout lines.
    let examples = [
        ("fib.rs", 55, Vec::new()),
        ("factorial.rs", 120, Vec::new()),
        ("gcd.rs", 21, Vec::new()),
        ("primes.rs", 25, Vec::new()),
        ("point.rs", 33, Vec::new()),
        ("rect.rs", 60, Vec::new()),
        ("primes_print.rs", 15, lines(&primes)),
        ("collatz.rs", 112, collatz(27)),
        ("structs_print.rs", 50, lines(&corners)),
    ];
    let mut failures = Vec::new();
    for (name, status, stdout) in examples {
        let path = root.join("examples").join(name);
        let spec = Spec {
            expectation: Expectation::Status(status),
            warnings: Vec::new(),
            stdout,
        };
        if let Err(message) = check_spec(&path, &spec) {
            failures.push(format!("{name}: {message}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

fn lines(strs: &[&str]) -> Vec<String> {
    let mut lines = Vec::new();
    for line in strs {
        lines.push(line.to_string());
    }
    lines
}

/// The Collatz sequence from `n` down to 1, computed here rather than
/// typed out, as `collatz.rs` must print it.
fn collatz(mut n: i64) -> Vec<String> {
    let mut sequence = vec![n.to_string()];
    while n != 1 {
        n = if n % 2 == 0 { n / 2 } else { 3 * n + 1 };
        sequence.push(n.to_string());
    }
    sequence
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap().to_string_lossy().into_owned()
}

/// Reads the expectation from the program's first line, and expected
/// warnings and stdout from the lines after it, then checks them.
fn check_program(path: &Path) -> Result<(), String> {
    let source = fs::read_to_string(path).map_err(|err| format!("cannot read: {err}"))?;
    let first_line = source.lines().next().unwrap_or("");
    let mut spec = Spec {
        expectation: parse_expectation(first_line)?,
        warnings: Vec::new(),
        stdout: Vec::new(),
    };
    for line in source.lines().skip(1) {
        if let Some(warning) = line.strip_prefix("// expect-warning:") {
            spec.warnings.push(warning.trim().to_string());
        } else if let Some(printed) = line.strip_prefix("// expect-stdout:") {
            spec.stdout.push(printed.trim().to_string());
        } else {
            break;
        }
    }
    check_spec(path, &spec)
}

fn parse_expectation(line: &str) -> Result<Expectation, String> {
    if let Some(rest) = line.strip_prefix("// expect-panic:") {
        return Ok(Expectation::Panic(rest.trim().to_string()));
    }
    if let Some(rest) = line.strip_prefix("// expect:") {
        return match rest.trim().parse() {
            Ok(status) => Ok(Expectation::Status(status)),
            Err(_) => Err(format!("bad exit status in {line:?}")),
        };
    }
    Err(format!(
        "first line must be `// expect: N` or `// expect-panic: MSG`, found {line:?}"
    ))
}

/// Compiles and runs the program in every configuration in `CONFIGS`,
/// checking each run against `spec` and the runs against each other.
fn check_spec(path: &Path, spec: &Spec) -> Result<(), String> {
    let mut outcomes = Vec::new();
    let mut errors = Vec::new();
    for config in CONFIGS {
        let name = config.join(" ");
        match compile_and_run(path, config, &spec.warnings) {
            Ok(outcome) => {
                if let Err(message) = check_outcome(&outcome, spec) {
                    errors.push(format!("at {name}: {message}"));
                }
                outcomes.push(outcome);
            }
            Err(message) => errors.push(format!("at {name}: {message}")),
        }
    }
    if outcomes.len() == CONFIGS.len() {
        for index in 1..CONFIGS.len() {
            if outcomes[index] != outcomes[0] {
                errors.push(format!(
                    "{} and {} differ: {:?} vs {:?}",
                    CONFIGS[0].join(" "),
                    CONFIGS[index].join(" "),
                    outcomes[0],
                    outcomes[index]
                ));
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

/// Compiles the program in `config` (checking its warnings), and runs it.
fn compile_and_run(path: &Path, config: &[&str], warnings: &[String]) -> Result<Outcome, String> {
    let executable = executable_path(path, config);
    let output = compile(path, &executable, config);
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if !output.status.success() {
        return Err(format!("compilation failed:\n{stderr}"));
    }
    check_warnings(&stderr, config[0], warnings)?;
    run_with_timeout(&executable)
}

/// At -O1 and -O2, the compiler must print exactly the expected warnings;
/// at -O0, which doesn't fold, none. `level` is the `-O` option.
fn check_warnings(stderr: &str, level: &str, expected: &[String]) -> Result<(), String> {
    let mut printed = Vec::new();
    for line in stderr.lines() {
        if let Some(warning) = line.strip_prefix("warning: ") {
            printed.push(warning.to_string());
        }
    }
    let wanted: &[String] = if level == "-O0" { &[] } else { expected };
    if printed != wanted {
        return Err(format!(
            "expected warnings {wanted:?}, got {printed:?}\nstderr:\n{stderr}"
        ));
    }
    Ok(())
}

fn check_outcome(outcome: &Outcome, spec: &Spec) -> Result<(), String> {
    let status = outcome.status;
    let stderr = &outcome.stderr;
    // stdout first: output printed before a panic must still appear.
    let mut expected_stdout = String::new();
    for line in &spec.stdout {
        expected_stdout.push_str(line);
        expected_stdout.push('\n');
    }
    if outcome.stdout != expected_stdout {
        return Err(format!(
            "expected stdout {expected_stdout:?}, got {:?}",
            outcome.stdout
        ));
    }
    match &spec.expectation {
        Expectation::Status(expected) => {
            if status != Some(*expected) {
                return Err(format!(
                    "expected exit status {expected}, got {}\nstderr: {stderr}",
                    describe_status(status)
                ));
            }
        }
        Expectation::Panic(message) => {
            let expected_stderr = format!("thread 'main' panicked: {message}\n");
            if status != Some(101) || *stderr != expected_stderr {
                return Err(format!(
                    "expected a panic (status 101) with stderr {expected_stderr:?}, \
                     got {} with stderr {stderr:?}",
                    describe_status(status)
                ));
            }
        }
    }
    Ok(())
}

fn describe_status(status: Option<i32>) -> String {
    match status {
        Some(code) => format!("status {code}"),
        None => "termination by a signal".to_string(),
    }
}

/// Where to put the executable for `source` built in `config`, inside
/// Cargo's temporary directory for integration tests.
fn executable_path(source: &Path, config: &[&str]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("end_to_end");
    fs::create_dir_all(&dir).expect("can create the output directory");
    let parent = source
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_string_lossy();
    let stem = source.file_stem().unwrap().to_string_lossy();
    dir.join(format!("{parent}-{stem}{}", config.join("")))
}

fn compile(source: &Path, executable: &Path, config: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ferrite"))
        .arg(source)
        .arg("-o")
        .arg(executable)
        .args(config)
        .arg("--debug-checks")
        .output()
        .expect("failed to run ferrite")
}

/// Reads all of `pipe` on a thread of its own, so a program that fills
/// the pipe's buffer doesn't block while the test waits for it to exit.
fn read_on_thread(mut pipe: impl Read + Send + 'static) -> JoinHandle<String> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// Runs a program, killing it if it runs longer than `TIMEOUT`. Returns its
/// exit status (`None` if killed by a signal), stdout and stderr.
fn run_with_timeout(executable: &Path) -> Result<Outcome, String> {
    let mut child = Command::new(executable)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("cannot run {}: {err}", executable.display()))?;
    let stdout = read_on_thread(child.stdout.take().unwrap());
    let stderr = read_on_thread(child.stderr.take().unwrap());

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() > TIMEOUT {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("timed out after {TIMEOUT:?}"));
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(err) => return Err(format!("waiting for the program failed: {err}")),
        }
    };
    Ok(Outcome {
        status: status.code(),
        stdout: stdout.join().unwrap(),
        stderr: stderr.join().unwrap(),
    })
}
