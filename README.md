# ferrite

A compiler for a small subset of Rust, written in Rust with no external crates.
It compiles source to x86-64 assembly (AT&T syntax, System V ABI, Linux), then uses GNU `as` and `ld` to build a static executable. The executable doesn't use libc or a C compiler: ferrite emits its own tiny runtime.

The goal is a small, readable compiler with every stage written by hand: a lexer, a recursive-descent parser with Pratt parsing for expressions, a type checker and a code generator.

## Status

**Phases 1 to 4 are done:** the lexer, parser, type checker, and code generation for everything except structs. Programs that use structs fail with "structs are not supported by codegen yet (phase 5)".

Building programs needs x86-64 Linux and GNU binutils (`as` and `ld`).

```sh
cargo run -- examples/fib.rs --run      # build, run, print "exit status: 55", exit with 55
cargo run -- examples/fib.rs -o fib     # build the executable ./fib
cargo run -- examples/fib.rs -S         # write the assembly to examples/fib.s
cargo run -- examples/fib.rs -S -o x.s  # write the assembly to x.s
cargo run -- examples/fib.rs            # type-check only; prints "type-checked 2 items OK"
cargo run -- examples/fib.rs --tokens   # print the token stream
cargo run -- examples/fib.rs --ast      # print the syntax tree
cargo run -- examples/fib.rs --hir      # print the type-checked tree
cargo test                              # unit, CLI and end-to-end tests
```

`--tokens`, `--ast` and `--hir` stop after their own phase, so they still work on files that fail later phases. `--check-stack-alignment` is a debugging flag: it makes every function panic if `%rsp` is not 16-byte aligned on entry. The end-to-end tests use it.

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

`--hir` uses the same layout, adds each expression's type after a colon, and shows variables as resolved locals (`name#id`). Each function starts with its table of locals:

```text
Fn fib -> i64 [4:1]
  Param n#0: i64 [4:8]
  body: Block : i64 [4:23]
    tail: If : i64 [5:5]
      cond: Binary < : bool [5:8]
        Local n#0 : i64 [5:8]
      ...
```

Errors are reported in the style of rustc. Secondary notes point at where an expectation came from. The compiler stops at the first error:

```text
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

There is no I/O. `main` takes no parameters and returns `i64` or `()`. Its return value becomes the process exit status, and `()` means 0. That keeps the examples testable with `echo $?`, so results must fit in 0 to 255.

### Type rules

The type checker follows Rust's rules for this subset:

- Types are `i64`, `bool`, `()`, struct names, and `!` (never). `!` is the type of `return`, `break`, and a `loop` with no `break`. It fits wherever any type is expected.
- Arithmetic and `< <= > >=` need `i64`. `&&`, `||` and `!` need `bool`. `==` and `!=` need two `i64`s or two `bool`s.
- A block's type is its tail expression's type, or `()` without a tail. A block with a statement of type `!` (such as `return x;`) has type `!`, so `fn f() -> i64 { return 1; }` is valid.
- An `if` without `else` has type `()`. With `else`, both branches must agree, unless one has type `!`.
- Assignment needs a `let mut` binding at the root of the target (`p.x = 1` needs `let mut p`). Parameters are immutable. Assignment has type `()`, so `a = b = c` is a type error.
- Each `let` creates a new variable, so shadowing works. A variable is in scope from the statement after its `let` to the end of its block.
- Items can be used before they are declared. A struct may not contain itself by value, directly or through other structs.

### Notes and known limits

- `i64` and `bool` are lexed as ordinary identifiers. The type checker will give them meaning.
- Integer literals are decimal. `-5` is lexed as `Minus` followed by `Int(5)`. To make `i64::MIN` writable, the lexer accepts literals up to 2^63 (`9223372036854775808`). The parser folds `-9223372036854775808` into a single `i64::MIN` literal when the number is the direct operand of a unary minus. Anywhere else, 2^63 is reported as `integer literal out of range for i64`, including `-(9223372036854775808)` and `a - 9223372036854775808`.
- Only named functions can be called (`f(x)`). Method calls, struct-literal shorthand (`P { x }`), `break` with a value, compound assignment (`+=`), `mut` parameters and nested items are not supported.
- Structs are plain values: passing or assigning one copies it. There is no ownership or move checking, so `area(r)` can use `r` twice.
- `[` and `]` are lexed, but no part of the subset uses them yet.
- Spans are byte offsets. Line and column numbers (columns counted in characters) are computed only when something is printed.

## Generated code

### Calling convention

Functions follow the System V AMD64 calling convention for integer arguments:

- Arguments 1 to 6 go in `%rdi`, `%rsi`, `%rdx`, `%rcx`, `%r8` and `%r9`.
- Arguments 7 and up go on the stack. At the `call`, the 7th is at `0(%rsp)` and the 8th at `8(%rsp)`. The callee finds them at `16(%rbp)`, `24(%rbp)` and so on. The caller removes them after the call.
- The result comes back in `%rax`. A `bool` is 0 or 1. A `()` result leaves `%rax` unspecified.
- `%rsp` is 16-byte aligned at every `call`.

To make a call, the caller does this:

1. Evaluate the arguments left to right, pushing each one.
2. If needed, add 8 bytes of padding so `%rsp` will be aligned.
3. Re-push the stack arguments in reverse order, so the 7th ends up at `0(%rsp)`.
4. Load the first six arguments into registers from their pushed copies.
5. `call`, then drop everything with one `addq`.

The code generator counts its pushes, so it always knows the alignment.

Every ferrite function `f` is emitted as the symbol `_fe_f`. Runtime routines are named with a `.`, as in `_fe.panic`, and no identifier can contain a `.`, so user functions can never clash with them, or with `_start`.

### Frame layout

```text
  24(%rbp)   8th argument          \  only for functions with more
  16(%rbp)   7th argument          /  than 6 parameters
   8(%rbp)   return address
   0(%rbp)   caller's %rbp
  -8(%rbp)   local 0 (the first parameter)
 -16(%rbp)   local 1
     ...     one 8-byte slot per local, rounded up to 16 bytes
             temporaries pushed while evaluating expressions
```

Every local has its own slot, at `-8*(id+1)(%rbp)`. That includes parameters and each shadowing `let`. The prologue copies the parameters into their slots: from the registers for the first six, from the caller's stack for the rest.

Expressions are compiled for a stack machine. Each expression leaves its value in `%rax`. A binary operator evaluates its left side and pushes it, evaluates its right side into `%rdi`, pops the left side back into `%rax`, and then operates. `return` jumps to the function's epilogue, which restores `%rsp` from `%rbp`. `break` first drops any temporaries pushed since its loop started, then jumps to the loop's end.

### Arithmetic and panics

`+`, `-`, `*` and unary `-` wrap on overflow, as in a Rust release build. `/` and `%` truncate toward zero, so `-7 / 2 == -3` and `-7 % 2 == -1`. As in Rust, they panic even in release builds:

| Operation | Panic message |
| --- | --- |
| `x / 0` | `attempt to divide by zero` |
| `x % 0` | `attempt to calculate the remainder with a divisor of zero` |
| `i64::MIN / -1` | `attempt to divide with overflow` |
| `i64::MIN % -1` | `attempt to calculate the remainder with overflow` |

A panic prints `thread 'main' panicked: <message>` to stderr and exits with status 101, which is also what Rust uses.

### Runtime (no libc)

The generated file contains everything the program needs:

- `_start` aligns the stack and calls `_fe_main`. It then exits with system call 60, using `main`'s result `& 0xff` as the status (0 if `main` returns `()`).
- `_fe.panic` takes a message pointer in `%rdi` and its length in `%rsi`. It writes the message to file descriptor 2 with system call 1, then exits with status 101.
- Panic messages are stored in `.rodata`. Only the messages a program can actually raise are emitted.

### Reading the `-S` output

The assembly is meant to be read side by side with the source:

- Each function starts with a comment showing its ferrite signature.
- Each statement, and each block's tail expression, starts with a comment giving its `line:column` and the source line.
- Labels are local and numbered: `.L.else.3`, `.L.if_end.3`, `.L.while.5`, `.L.while_end.5`, `.L.div_ok.7`, `.L.return.fib`. Related labels share a number.

```text
# fn fib(n: i64) -> i64
    .globl _fe_fib
_fe_fib:
    pushq %rbp
    movq %rsp, %rbp
    subq $16, %rsp
    movq %rdi, -8(%rbp)        # parameter n
    # 5:5: if n < 2 {
    movq -8(%rbp), %rax
    ...
```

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
  types.rs        Ty, the semantic types
  hir.rs          the typed tree: resolved locals, functions, fields and structs
  typeck.rs       name resolution and type checking (AST -> HIR), with its unit tests
  hir_printer.rs  the tree printed by --hir
  codegen.rs      HIR -> x86-64 assembly, including the runtime
  driver.rs       runs `as` and `ld`, and runs the compiled program
tests/
  cli.rs          tests of the binary's options and output (snapshots, errors, -S, -o, --run)
  end_to_end.rs   compiles and runs every program in tests/run/ and checks its exit status
  run/            programs whose first line states their expected exit status or panic
  fixtures/       programs that must fail to compile, and the expected --hir output
examples/
  fib.rs          recursive Fibonacci
  factorial.rs    factorial with a while loop
  point.rs        struct Point and a function that adds two points
  gcd.rs          Euclid's algorithm with while and %
  primes.rs       counts primes with a loop and break nested in a while
  rect.rs         a Rect made of two Points, with a nested field assignment
```

## Roadmap

1. **Lexer** (done). Tokens, spans, rustc-style errors, the `--tokens` flag.
2. **Parser** (done). An AST with a span on every node, recursive descent for items and statements, Pratt parsing for expressions, and the `--ast` flag. Error recovery (reporting more than one error per run) is left for later.
3. **Type checker** (done). Two passes: first collect declarations, then check bodies with a scope stack. Produces the HIR, with the `--hir` flag. Error recovery is left for later, as in the parser.
4. **Code generation for scalars** (done). A stack machine over the HIR, the System V calling convention including stack arguments, runtime panics for division, a no-libc runtime, the `-S`, `-o` and `--run` options, and an end-to-end test suite.
5. **Structs.** Memory layout, struct literals, field access, and passing and returning structs. Struct literal fields must be evaluated in source order (`eval_order` in the HIR), not declaration order.
6. **Tooling.** Better diagnostics and error recovery.
