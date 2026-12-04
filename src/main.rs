//! ferrite: a compiler for a small subset of Rust, targeting x86-64 Linux.
//!
//! Pipeline:
//!   source -> lexer -> parser -> typeck -> codegen -> `as` -> `ld`
//!
//! At `-O1`, constant folding (`fold`) runs on the typed tree before
//! codegen. At `-O2`, the typed tree is folded, lowered to three-address
//! code (`lower`), cleaned up and folded again on its control-flow graph
//! (`cfg`), simplified using liveness (`simplify`), given registers
//! (`regalloc`), and turned into assembly by `tac_codegen`.

mod asm;
mod ast;
mod ast_printer;
mod cfg;
mod codegen;
mod driver;
mod error;
mod fold;
mod hir;
mod hir_printer;
mod layout;
mod lexer;
mod liveness;
mod lower;
mod parser;
mod peephole;
mod regalloc;
mod simplify;
mod span;
mod tac;
mod tac_codegen;
mod token;
mod typeck;
mod types;

use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::driver::TempDir;
use crate::span::LineIndex;

const USAGE: &str = "\
ferrite: a compiler for a subset of Rust, to x86-64 Linux executables
with no libc

usage: ferrite <file.rs> [options]

With no option, ferrite type-checks the file and reports whether it
succeeded.

Compile:
  -o <path>           compile to an executable at <path>
  -S                  write assembly instead, to <file>.s or -o's path
  --run               compile to a temporary executable, run it, and exit
                      with its exit status

Inspect (each prints its phase's output and stops there):
  --tokens            the token stream
  --ast               the syntax tree
  --hir               the type-checked tree
  --layout            the memory layout of every struct
  --tac               the three-address code, after the -O2 passes
  --liveness          the three-address code with the vregs live into and
                      out of each block and after each instruction
  --regalloc          each function's live intervals, and the register or
                      stack slot each vreg was given
  --cfg-dot           each function's control-flow graph after the -O2
                      passes, as Graphviz (render with `dot -Tsvg`)

Optimize:
  -O0                 don't optimize (the default)
  -O, -O1             fold constants on the typed tree; use immediate and
                      memory operands; fuse compares into branches; clean
                      up with a peephole pass
  -O2                 fold constants; lower to three-address code; clean up
                      its control-flow graph and fold again; remove dead
                      code and coalesce copies; allocate registers by
                      linear scan; lay blocks out for fall-through

Debug:
  --debug-checks      check at run time that %rsp is aligned on every
                      call, fill each frame with garbage before it
                      returns, and panic if a callee-saved register is
                      clobbered (alias: --check-stack-alignment)
  --no-regalloc       at -O2, keep every vreg in the frame instead of
                      allocating registers: a baseline for testing the
                      allocator
  -h, --help          print this message

Examples:
  ferrite examples/collatz.rs --run -O2
  ferrite examples/fib.rs -S -O2 -o fib.s
  ferrite examples/fib.rs --regalloc";

/// What to do after type checking.
#[derive(PartialEq, Eq)]
enum Mode {
    /// Stop after type checking.
    Check,
    /// `-S`: write assembly.
    Assembly,
    /// `-o` without `-S`: write an executable.
    Executable,
    /// `--run`: build an executable and run it.
    Run,
}

struct Args {
    path: String,
    print_tokens: bool,
    print_ast: bool,
    print_hir: bool,
    print_layout: bool,
    print_tac: bool,
    print_cfg_dot: bool,
    print_liveness: bool,
    print_regalloc: bool,
    mode: Mode,
    output: Option<PathBuf>,
    codegen: codegen::Options,
}

// From the C library, which std links anyway: sets the action for a
// signal. `handler` 0 is SIG_DFL.
unsafe extern "C" {
    fn signal(signum: i32, handler: usize) -> usize;
}

/// SIGPIPE, on Linux.
const SIGPIPE: i32 = 13;

fn main() -> ExitCode {
    // Rust ignores SIGPIPE, so printing to a closed pipe is an error, and
    // `println!` panics on it: `ferrite f.rs --tokens | head` would end in
    // a panic message. With the default action restored, ferrite exits
    // quietly when the reader goes away, like other command-line tools.
    // SAFETY: setting a signal's action to SIG_DFL, before any thread
    // starts, has no preconditions.
    unsafe {
        signal(SIGPIPE, 0);
    }
    let args = match parse_args() {
        Ok(args) => args,
        Err(code) => return code,
    };
    compile(&args)
}

/// Parses the command line. On `--help` or a usage error, prints the
/// message and returns the exit code to use.
fn parse_args() -> Result<Args, ExitCode> {
    let mut path: Option<String> = None;
    let mut print_tokens = false;
    let mut print_ast = false;
    let mut print_hir = false;
    let mut print_layout = false;
    let mut print_tac = false;
    let mut print_cfg_dot = false;
    let mut print_liveness = false;
    let mut print_regalloc = false;
    let mut emit_assembly = false;
    let mut run = false;
    let mut output = None;
    let mut codegen = codegen::Options::default();

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--tokens" => print_tokens = true,
            "--ast" => print_ast = true,
            "--hir" => print_hir = true,
            "--layout" => print_layout = true,
            "--tac" => print_tac = true,
            "--cfg-dot" => print_cfg_dot = true,
            "--liveness" => print_liveness = true,
            "--regalloc" => print_regalloc = true,
            "-S" => emit_assembly = true,
            "--run" => run = true,
            "--debug-checks" | "--check-stack-alignment" => codegen.debug_checks = true,
            "-O" | "-O1" => codegen.opt_level = 1,
            "-O2" => codegen.opt_level = 2,
            "--no-regalloc" => codegen.no_regalloc = true,
            "-O0" => codegen.opt_level = 0,
            "-o" => match args.next() {
                Some(value) => output = Some(PathBuf::from(value)),
                None => return Err(usage_error("`-o` needs a path")),
            },
            "-h" | "--help" => {
                println!("{USAGE}");
                return Err(ExitCode::SUCCESS);
            }
            flag if flag.starts_with('-') => {
                return Err(usage_error(&format!("unknown option `{flag}`")));
            }
            file => {
                if path.is_some() {
                    return Err(usage_error("more than one input file given"));
                }
                path = Some(file.to_string());
            }
        }
    }

    let Some(path) = path else {
        return Err(usage_error("no input file"));
    };
    if emit_assembly && run {
        return Err(usage_error("`-S` and `--run` cannot be combined"));
    }
    let mode = if emit_assembly {
        Mode::Assembly
    } else if run {
        Mode::Run
    } else if output.is_some() {
        Mode::Executable
    } else {
        Mode::Check
    };

    Ok(Args {
        path,
        print_tokens,
        print_ast,
        print_hir,
        print_layout,
        print_tac,
        print_cfg_dot,
        print_liveness,
        print_regalloc,
        mode,
        output,
        codegen,
    })
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!(
        "error: {message}\n\nusage: ferrite <file.rs> [options]\nrun `ferrite --help` for the options"
    );
    ExitCode::from(2)
}

/// Prints an error that has no source location, and returns failure.
fn fail(message: &str) -> ExitCode {
    eprintln!("error: {message}");
    ExitCode::FAILURE
}

fn compile(args: &Args) -> ExitCode {
    let path = &args.path;
    let source = match std::fs::read_to_string(path) {
        Ok(source) => source,
        Err(err) => return fail(&format!("could not read `{path}`: {err}")),
    };

    let tokens = match lexer::tokenize(&source) {
        Ok(tokens) => tokens,
        Err(err) => {
            eprint!("{}", err.render(path, &source));
            return ExitCode::FAILURE;
        }
    };

    if args.print_tokens {
        let index = LineIndex::new(&source);
        for token in &tokens {
            let (line, column) = index.line_col(token.span.start);
            let position = format!("{line}:{column}");
            println!("{position:<8} {:?}", token.kind);
        }
        // `--tokens` on its own is a lexer debugging aid: stop before
        // parsing, so it still works on files the parser rejects.
        if !args.print_ast && !args.print_hir && !args.print_layout {
            return ExitCode::SUCCESS;
        }
    }

    let program = match parser::parse_program(&tokens) {
        Ok(program) => program,
        Err(err) => {
            eprint!("{}", err.render(path, &source));
            return ExitCode::FAILURE;
        }
    };

    if args.print_ast {
        print!("{}", ast_printer::print_program(&program, &source));
        // Likewise, `--ast` alone works on files that fail type checking.
        if !args.print_hir && !args.print_layout {
            return ExitCode::SUCCESS;
        }
    }

    let mut hir = match typeck::check_program(&program) {
        Ok(hir) => hir,
        Err(err) => {
            eprint!("{}", err.render(path, &source));
            return ExitCode::FAILURE;
        }
    };

    if args.print_hir || args.print_layout {
        if args.print_hir {
            print!("{}", hir_printer::print_program(&hir, &source));
        }
        if args.print_layout {
            print!("{}", layout::Layouts::compute(&hir).describe(&hir));
        }
        return ExitCode::SUCCESS;
    }

    if args.print_tac || args.print_cfg_dot || args.print_liveness || args.print_regalloc {
        // The TAC as `-O2` would use it, whatever the `-O` level.
        let functions = middle_end(&mut hir, path, &source);
        if args.print_tac {
            let mut first = true;
            for function in &functions {
                if !first {
                    println!();
                }
                first = false;
                let preds = cfg::analyze(function).preds;
                print!("{}", tac::print_function(function, &preds));
            }
        }
        if args.print_liveness {
            let mut first = true;
            for function in &functions {
                if !first {
                    println!();
                }
                first = false;
                print!("{}", liveness::print_function(function));
            }
        }
        if args.print_regalloc {
            let mut first = true;
            for function in &functions {
                if !first {
                    println!();
                }
                first = false;
                let allocation = regalloc::allocate(function, &regalloc::Pool::full());
                print!("{}", regalloc::print_allocation(function, &allocation));
            }
        }
        if args.print_cfg_dot {
            for function in &functions {
                print!("{}", cfg::to_dot(function));
            }
        }
        return ExitCode::SUCCESS;
    }

    if args.mode == Mode::Check {
        let count = program.items.len();
        let noun = if count == 1 { "item" } else { "items" };
        println!("type-checked {count} {noun} OK");
        return ExitCode::SUCCESS;
    }

    let generated = if args.codegen.opt_level >= 2 {
        let functions = middle_end(&mut hir, path, &source);
        codegen::generate_from_tac(&hir, &source, args.codegen, &functions)
    } else {
        if args.codegen.opt_level == 1 {
            // Warnings don't stop compilation.
            for warning in fold::fold_program(&mut hir) {
                eprint!("{}", warning.render(path, &source));
            }
        }
        codegen::generate(&hir, &source, args.codegen)
    };
    let asm = match generated {
        Ok(asm) => asm,
        Err(err) => {
            eprint!("{}", err.render(path, &source));
            return ExitCode::FAILURE;
        }
    };

    match args.mode {
        Mode::Check => unreachable!("handled above"),
        Mode::Assembly => write_assembly(args, &asm),
        Mode::Executable => {
            let output = args.output.as_ref().expect("-o was given");
            build_executable(&asm, output, path)
        }
        Mode::Run => build_and_run(args, &asm),
    }
}

/// The `-O2` middle end: folds the typed tree, lowers it to TAC, and runs
/// the CFG passes and then the liveness-based passes on each function. Prints the warnings of both folders;
/// both may warn about the same division, so each span is reported once.
fn middle_end(hir: &mut hir::Program, path: &str, source: &str) -> Vec<tac::Function> {
    let mut warnings = fold::fold_program(hir);
    let mut functions = lower::lower_program(hir);
    for function in &mut functions {
        let function_warnings = cfg::optimize(function);
        simplify::optimize(function);
        for warning in function_warnings {
            let mut seen = false;
            for earlier in &warnings {
                if earlier.span == warning.span {
                    seen = true;
                }
            }
            if !seen {
                warnings.push(warning);
            }
        }
    }
    for warning in &warnings {
        eprint!("{}", warning.render(path, source));
    }
    functions
}

fn write_assembly(args: &Args, asm: &str) -> ExitCode {
    let output = match &args.output {
        Some(output) => output.clone(),
        None => Path::new(&args.path).with_extension("s"),
    };
    if output == Path::new(&args.path) {
        return fail(&format!(
            "refusing to overwrite the source file `{}`",
            args.path
        ));
    }
    match std::fs::write(&output, asm) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => fail(&format!("could not write `{}`: {err}", output.display())),
    }
}

/// Assembles and links `asm` into `output`.
fn build_executable(asm: &str, output: &Path, source_path: &str) -> ExitCode {
    if output == Path::new(source_path) {
        return fail(&format!(
            "refusing to overwrite the source file `{source_path}`"
        ));
    }
    let work_dir = match TempDir::new() {
        Ok(dir) => dir,
        Err(err) => return fail(&format!("could not create a temporary directory: {err}")),
    };
    match driver::assemble_and_link(asm, output, work_dir.path()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => fail(&message),
    }
}

/// Builds the program (at `-o`'s path, or in a temporary directory), runs
/// it, reports its exit status, and exits with the same status.
fn build_and_run(args: &Args, asm: &str) -> ExitCode {
    let work_dir = match TempDir::new() {
        Ok(dir) => dir,
        Err(err) => return fail(&format!("could not create a temporary directory: {err}")),
    };
    let executable = match &args.output {
        Some(output) => output.clone(),
        None => work_dir.path().join("program"),
    };
    let built = build_executable(asm, &executable, &args.path);
    if built != ExitCode::SUCCESS {
        return built;
    }

    let status = match driver::run_executable(&executable) {
        Ok(status) => status,
        Err(message) => return fail(&message),
    };
    match status.code() {
        Some(code) => {
            println!("exit status: {code}");
            ExitCode::from(code as u8)
        }
        None => {
            // Killed by a signal, e.g. a segfault: report it like a shell.
            let signal = status.signal().unwrap_or(0);
            println!("terminated by signal {signal}");
            ExitCode::from((128 + signal) as u8)
        }
    }
}
