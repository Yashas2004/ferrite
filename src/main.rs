//! ferrite: a compiler for a small subset of Rust, targeting x86-64 Linux.
//!
//! Pipeline (phases marked "stub" are not implemented yet):
//!   source -> lexer -> parser -> typeck -> codegen (stub) -> gcc

mod ast;
mod ast_printer;
mod codegen;
mod error;
mod hir;
mod hir_printer;
mod lexer;
mod parser;
mod span;
mod token;
mod typeck;
mod types;

use std::process::ExitCode;

use crate::span::LineIndex;

const USAGE: &str = "\
usage: ferrite <file.rs> [--tokens] [--ast] [--hir]

  --tokens   print the token stream
  --ast      print the syntax tree
  --hir      print the type-checked tree

With no flag, ferrite type-checks the file and reports whether it succeeded.";

fn main() -> ExitCode {
    let mut path: Option<String> = None;
    let mut print_tokens = false;
    let mut print_ast = false;
    let mut print_hir = false;

    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--tokens" => print_tokens = true,
            "--ast" => print_ast = true,
            "--hir" => print_hir = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            flag if flag.starts_with('-') => {
                eprintln!("error: unknown option `{flag}`\n{USAGE}");
                return ExitCode::from(2);
            }
            file => {
                if path.is_some() {
                    eprintln!("error: more than one input file given\n{USAGE}");
                    return ExitCode::from(2);
                }
                path = Some(file.to_string());
            }
        }
    }

    let Some(path) = path else {
        eprintln!("error: no input file\n{USAGE}");
        return ExitCode::from(2);
    };

    let source = match std::fs::read_to_string(&path) {
        Ok(source) => source,
        Err(err) => {
            eprintln!("error: could not read `{path}`: {err}");
            return ExitCode::FAILURE;
        }
    };

    let tokens = match lexer::tokenize(&source) {
        Ok(tokens) => tokens,
        Err(err) => {
            eprint!("{}", err.render(&path, &source));
            return ExitCode::FAILURE;
        }
    };

    if print_tokens {
        let index = LineIndex::new(&source);
        for token in &tokens {
            let (line, column) = index.line_col(token.span.start);
            let position = format!("{line}:{column}");
            println!("{position:<8} {:?}", token.kind);
        }
        // `--tokens` on its own is a lexer debugging aid: stop before
        // parsing, so it still works on files the parser rejects.
        if !print_ast && !print_hir {
            return ExitCode::SUCCESS;
        }
    }

    let program = match parser::parse_program(&tokens) {
        Ok(program) => program,
        Err(err) => {
            eprint!("{}", err.render(&path, &source));
            return ExitCode::FAILURE;
        }
    };

    if print_ast {
        print!("{}", ast_printer::print_program(&program, &source));
        // Likewise, `--ast` alone works on files that fail type checking.
        if !print_hir {
            return ExitCode::SUCCESS;
        }
    }

    let hir = match typeck::check_program(&program) {
        Ok(hir) => hir,
        Err(err) => {
            eprint!("{}", err.render(&path, &source));
            return ExitCode::FAILURE;
        }
    };

    if print_hir {
        print!("{}", hir_printer::print_program(&hir, &source));
        return ExitCode::SUCCESS;
    }

    let count = program.items.len();
    let noun = if count == 1 { "item" } else { "items" };
    println!("type-checked {count} {noun} OK");
    ExitCode::SUCCESS
}
