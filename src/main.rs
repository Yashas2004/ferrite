//! ferrite: a compiler for a small subset of Rust, targeting x86-64 Linux.
//!
//! Pipeline:
//!   source -> lexer -> parser -> typeck -> codegen -> `as` -> `ld`

mod asm;
mod ast;
mod ast_printer;
#[allow(dead_code)]
mod cfg;
mod codegen;
mod driver;
mod error;
mod fold;
mod hir;
mod hir_printer;
mod layout;
mod lexer;
#[allow(dead_code)]
mod lower;
mod parser;
mod peephole;
mod span;
// Until the -O2 pipeline is wired up, parts of the TAC IR are unused.
#[allow(dead_code)]
mod tac;
mod token;
mod typeck;
mod types;

use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use crate::driver::TempDir;
use crate::span::LineIndex;

const USAGE: &str = "\
usage: ferrite <file.rs> [options]

Output:
  -S                  write assembly to <file>.s (or to -o's path)
  -o <path>           compile to an executable at <path>
  --run               compile to a temporary executable, run it, and exit
                      with its exit status

Optimization:
  -O, -O1             optimize: fold constants, use immediate and memory
                      operands, fuse compares into branches, and clean up
                      the instructions with a peephole pass
  -O0                 don't optimize (the default)

Inspection (each stops after its own phase):
  --tokens            print the token stream
  --ast               print the syntax tree
  --hir               print the type-checked tree
  --layout            print the memory layout of every struct

Debugging:
  --debug-checks      make every function panic if %rsp is misaligned on
                      entry, and fill its frame with garbage before it
                      returns (--check-stack-alignment is an alias)

With no option, ferrite type-checks the file and reports whether it succeeded.";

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
    mode: Mode,
    output: Option<PathBuf>,
    codegen: codegen::Options,
}

fn main() -> ExitCode {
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
            "-S" => emit_assembly = true,
            "--run" => run = true,
            "--debug-checks" | "--check-stack-alignment" => codegen.debug_checks = true,
            "-O" | "-O1" => codegen.opt_level = 1,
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
        mode,
        output,
        codegen,
    })
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("error: {message}\n\n{USAGE}");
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

    if args.mode == Mode::Check {
        let count = program.items.len();
        let noun = if count == 1 { "item" } else { "items" };
        println!("type-checked {count} {noun} OK");
        return ExitCode::SUCCESS;
    }

    if args.codegen.opt_level >= 1 {
        // Warnings don't stop compilation.
        for warning in fold::fold_program(&mut hir) {
            eprint!("{}", warning.render(path, &source));
        }
    }

    let asm = match codegen::generate(&hir, &source, args.codegen) {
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
