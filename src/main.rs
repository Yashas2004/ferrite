//! ferrite: a compiler for a small subset of Rust, targeting x86-64 Linux.
//!
//! Pipeline (phases marked "stub" are not implemented yet):
//!   source -> lexer -> parser (stub) -> typeck (stub) -> codegen (stub) -> gcc

mod ast;
mod codegen;
mod error;
mod lexer;
mod parser;
mod span;
mod token;
mod typeck;

use std::process::ExitCode;

use crate::span::LineIndex;

const USAGE: &str = "usage: ferrite <file.rs> [--tokens]";

fn main() -> ExitCode {
    let mut path: Option<String> = None;
    let mut print_tokens = false;

    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--tokens" => print_tokens = true,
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
        return ExitCode::SUCCESS;
    }

    println!("parser not implemented yet");
    ExitCode::SUCCESS
}
