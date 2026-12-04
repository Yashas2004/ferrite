# ferrite

A compiler for a small subset of Rust, written in Rust with no external crates.
It compiles source to x86-64 assembly (AT&T syntax, System V ABI, Linux), then uses `gcc` to assemble and link it into an executable.

The goal is a small, readable compiler with every stage written by hand: a lexer, a recursive-descent parser, a type checker and a code generator.

## Status

**Phase 1 (lexer) is done.** The parser, type checker and code generator are still stubs.

```sh
cargo run -- examples/fib.rs --tokens   # print the token stream
cargo run -- examples/fib.rs            # prints "parser not implemented yet"
cargo test                              # run the unit tests
```

Lexer errors are reported in the style of rustc:

```text
error: unexpected character '@'
 --> examples/bad.rs:2:13
  |
2 |     let x = @;
  |             ^
```

## Supported language subset

| Feature | Example |
| --- | --- |
| Functions with typed parameters and return types | `fn add(a: i64, b: i64) -> i64 { a + b }` |
| Variables, immutable and mutable | `let x = 1;` `let mut y: i64 = 2;` |
| Types | `i64`, `bool`, user-defined structs |
| Arithmetic | `+ - * / %`, unary `-` |
| Comparison | `== != < <= > >=` |
| Logic | `&& \|\| !` |
| `if`/`else` as an expression | `let m = if a > b { a } else { b };` |
| Loops | `while cond { ... }`, `loop { ... }`, `break` |
| Early return | `return x;` |
| Function calls | `fib(n - 1)` |
| Structs with field access | `struct Point { x: i64, y: i64 }`, `Point { x: 1, y: 2 }`, `p.x` |
| Comments | `// line`, `/* block */`, nested `/* a /* b */ c */` |

There is no I/O. A program's result is the value returned by `fn main() -> i64`, which the plan is to use as the process exit status. That keeps the examples testable with `echo $?`, so results must fit in 0 to 255.

### Notes on the lexer

- `i64` and `bool` are lexed as ordinary identifiers. The type checker will give them meaning.
- Integer literals are decimal and must fit in an `i64`. `-5` is lexed as `Minus` followed by `Int(5)`, so the literal `-9223372036854775808` (`i64::MIN`) cannot be written yet. The parser will need a special case for it.
- `[` and `]` are lexed, but no part of the subset uses them yet.
- Spans are byte offsets. Line and column numbers (columns counted in characters) are computed only when an error or the token stream is printed.

## Project layout

```text
src/
  main.rs     CLI driver
  span.rs     Span (byte range) and LineIndex (offset -> line:column)
  error.rs    CompileError and rustc-style rendering
  token.rs    TokenKind and Token
  lexer.rs    hand-written lexer, with its unit tests
  parser.rs   stub (phase 2)
  typeck.rs   stub (phase 3)
  codegen.rs  stub (phase 4)
examples/
  fib.rs        recursive Fibonacci
  factorial.rs  factorial with a while loop
  point.rs      struct Point and a function that adds two points
```

## Roadmap

1. **Lexer** (done). Tokens, spans, rustc-style errors, the `--tokens` flag.
2. **Parser.** An AST with a span on every node, a recursive-descent parser that uses precedence climbing for operators, and a `--ast` flag.
3. **Type checker.** Name resolution, checking `i64`, `bool` and struct types, mutability checks, `break` allowed only inside loops, and checks that `if` branches and function bodies match their declared types.
4. **Code generation for scalars.** Functions, locals in stack frames, arithmetic, comparisons, short-circuit `&&` and `||`, `if`, `while`, `loop`, `break`, `return`, and calls that follow the System V ABI. Output is a `.s` file, assembled and linked with `gcc`.
5. **Structs.** Memory layout, struct literals, field access, and passing and returning structs.
6. **Tooling.** An end-to-end test harness that compiles each example, runs it and checks its exit status, plus better diagnostics.
