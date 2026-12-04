# ferrite

A compiler for a small subset of Rust, written in Rust with no external crates.
It compiles source to x86-64 assembly (AT&T syntax, System V ABI, Linux), then uses GNU `as` and `ld` to build a static executable. The executable doesn't use libc or a C compiler: ferrite emits its own tiny runtime.

The goal is a small, readable compiler with every stage written by hand: a lexer, a recursive-descent parser with Pratt parsing for expressions, a type checker and a code generator.

The design notes, from the language rules to the register allocator, are in [docs/DESIGN.md](docs/DESIGN.md).
