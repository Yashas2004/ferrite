# ferrite

A compiler for a small subset of Rust, written in Rust with no external crates.
It compiles source to x86-64 assembly (AT&T syntax, System V ABI, Linux), then uses `gcc` to assemble and link it into an executable.

The goal is a small, readable compiler with every stage written by hand: a lexer, a recursive-descent parser with Pratt parsing for expressions, a type checker and a code generator.

## Status

**Phases 1 (lexer) and 2 (parser) are done.** The type checker and code generator are still stubs.

```sh
cargo run -- examples/fib.rs            # parse; prints "parsed 2 items OK"
cargo run -- examples/fib.rs --tokens   # print the token stream
cargo run -- examples/fib.rs --ast      # print the syntax tree
cargo test                              # unit and end-to-end tests
```

`--ast` prints one node per line, with each node's `[line:column]`. A child that plays a specific role in its parent is labelled with it:

```text
Fn fib [4:1]
  Param n: i64 [4:8]
  ReturnType i64 [4:19]
  body: Block [4:23]
    tail: If [5:5]
      cond: Binary < [5:8]
        Ident n [5:8]
        Int 2 [5:12]
      ...
```

Errors are reported in the style of rustc. The compiler stops at the first error:

```text
error: expected `;`, found `let`
 --> examples/bad.rs:2:14
  |
2 |     let x = 1
  |              ^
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

Operator precedence follows Rust, from lowest to highest: `=` (right-associative), `||`, `&&`, comparisons, `+ -`, `* / %`, unary `- !`, then calls and `.field`. Comparisons do not chain: `a < b < c` is an error, as in Rust. As in Rust, a struct literal cannot appear directly in an `if` or `while` condition (`if x { ... }` means the condition is `x`), but it can inside parentheses: `if (P { x: 1 }).x > 0 { ... }`.

There is no I/O. A program's result is the value returned by `fn main() -> i64`, which the plan is to use as the process exit status. That keeps the examples testable with `echo $?`, so results must fit in 0 to 255.

### Notes and known limits

- `i64` and `bool` are lexed as ordinary identifiers. The type checker will give them meaning.
- Integer literals are decimal. `-5` is lexed as `Minus` followed by `Int(5)`. To make `i64::MIN` writable, the lexer accepts literals up to 2^63 (`9223372036854775808`). The parser folds `-9223372036854775808` into a single `i64::MIN` literal when the number is the direct operand of a unary minus. Anywhere else, 2^63 is reported as `integer literal out of range for i64`, including `-(9223372036854775808)` and `a - 9223372036854775808`.
- Only named functions can be called (`f(x)`). Method calls, struct-literal shorthand (`P { x }`), `break` with a value, compound assignment (`+=`) and nested items are not supported.
- `[` and `]` are lexed, but no part of the subset uses them yet.
- Spans are byte offsets. Line and column numbers (columns counted in characters) are computed only when something is printed.

## Project layout

```text
src/
  main.rs         CLI driver
  span.rs         Span (byte range) and LineIndex (offset -> line:column)
  error.rs        CompileError and rustc-style rendering
  token.rs        TokenKind and Token
  lexer.rs        hand-written lexer, with its unit tests
  ast.rs          AST types; every node carries a Span
  parser.rs       recursive descent + Pratt parser, with its unit tests
  ast_printer.rs  the indented tree printed by --ast
  typeck.rs       stub (phase 3)
  codegen.rs      stub (phase 4)
tests/
  cli.rs          end-to-end tests that run the binary (including an --ast snapshot)
  fixtures/       input files for those tests
examples/
  fib.rs          recursive Fibonacci
  factorial.rs    factorial with a while loop
  point.rs        struct Point and a function that adds two points
```

## Roadmap

1. **Lexer** (done). Tokens, spans, rustc-style errors, the `--tokens` flag.
2. **Parser** (done). An AST with a span on every node, recursive descent for items and statements, Pratt parsing for expressions, and the `--ast` flag. Error recovery (reporting more than one error per run) is left for later.
3. **Type checker.** Name resolution, checking `i64`, `bool` and struct types, mutability checks, `break` allowed only inside loops, and checks that `if` branches and function bodies match their declared types.
4. **Code generation for scalars.** Functions, locals in stack frames, arithmetic, comparisons, short-circuit `&&` and `||`, `if`, `while`, `loop`, `break`, `return`, and calls that follow the System V ABI. Output is a `.s` file, assembled and linked with `gcc`.
5. **Structs.** Memory layout, struct literals, field access, and passing and returning structs.
6. **Tooling.** An end-to-end test harness that compiles each example, runs it and checks its exit status, plus better diagnostics.
