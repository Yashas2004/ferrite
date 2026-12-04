# ferrite

[![CI](https://github.com/Yashas2004/ferrite/actions/workflows/ci.yml/badge.svg)](https://github.com/Yashas2004/ferrite/actions/workflows/ci.yml)

ferrite is an optimizing compiler for a subset of Rust, written from scratch in Rust with no dependencies. It compiles to x86-64 assembly and links static Linux executables that need no libc: the runtime, from `_start` to printing integers, is assembly that ferrite emits itself. Its `-O2` pipeline lowers to three-address code on a control-flow graph, then runs constant folding, liveness analysis, dead code elimination and linear-scan register allocation. Every stage has a flag that prints its output. The tests compile every program four ways and check that all four builds print the same output and exit with the same status.

**At a glance:** about 16,000 lines of Rust, 341 unit and CLI tests, plus 65 end-to-end programs each run in 4 configurations, and clean under `cargo clippy -D warnings`.

## Quick start

You need x86-64 Linux, GNU binutils (`as` and `ld`) and Rust 1.85 or later.

```console
$ cargo install --path .
$ ferrite examples/primes_print.rs --run -O2
2
3
5
7
11
13
17
19
23
29
31
37
41
43
47
exit status: 15
```

`--run` builds, runs and passes on the exit status. `-o prog` writes the executable, and `-S` writes the assembly. Errors are reported in rustc's style:

```console
$ ferrite tests/fixtures/type_mismatch.rs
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

`ferrite --help` lists every option.

## An example

[`examples/gcd.rs`](examples/gcd.rs):

```rust
fn gcd(a: i64, b: i64) -> i64 {
    let mut x = a;
    let mut y = b;
    while y != 0 {
        let remainder = x % y;
        x = y;
        y = remainder;
    }
    x
}
```

`ferrite examples/gcd.rs -S -O2` produces the output below, verbatim. Every variable lives in a register, and each block is labelled with the TAC it came from. The checks before `idivq` raise Rust's panics for `% 0` and `i64::MIN % -1`.

```asm
# fn gcd(a: i64, b: i64) -> i64
    .globl _fe_gcd
_fe_gcd:
    # frame: 16 bytes
    #   -8    saved %rbx
    #   -16   saved %r12
    #   %r10  a, y
    #   %rbx  b, remainder
    #   %r12  x
    pushq %rbp
    movq %rsp, %rbp
    pushq %rbx
    pushq %r12
    movq %rdi, %r10            # parameter a
    movq %rsi, %rbx            # parameter b
    # x = a
    movq %r10, %r12
    # y = b
    movq %rbx, %r10
    # jump bb1
.L.gcd.bb1:
    # branch y != 0 then bb2 else bb8
    cmpq $0, %r10
    je .L.gcd.bb8
    # branch y == 0 then bb3 else bb4
    cmpq $0, %r10
    jne .L.gcd.bb4
    # panic "attempt to calculate the remainder with a divisor of zero"
    jmp .L.panic.remainder_by_zero
    # unreachable
.L.gcd.bb4:
    # branch y == -1 then bb5 else bb7
    cmpq $-1, %r10
    jne .L.gcd.bb7
    # branch x == -9223372036854775808 then bb6 else bb7
    movabsq $-9223372036854775808, %rcx
    cmpq %rcx, %r12
    jne .L.gcd.bb7
    # panic "attempt to calculate the remainder with overflow"
    jmp .L.panic.remainder_overflow
    # unreachable
.L.gcd.bb7:
    # remainder = x % y
    movq %r12, %rax
    cqo
    idivq %r10
    movq %rdx, %rbx
    # x = y
    movq %r10, %r12
    # y = remainder
    movq %rbx, %r10
    # jump bb1
    jmp .L.gcd.bb1
.L.gcd.bb8:
    # return x
    movq %r12, %rax
    movq -16(%rbp), %r12
    movq -8(%rbp), %rbx
    movq %rbp, %rsp
    popq %rbp
    ret
```

The output also leaves room to improve. The `y == 0` check is dead, because the loop condition just tested `y != 0`. Range analysis would remove it (see the [roadmap](#limitations-and-roadmap)).

## The language

| Feature | Example |
| --- | --- |
| Functions, recursion, any number of arguments | `fn add(a: i64, b: i64) -> i64 { a + b }` |
| `i64`, `bool`, `()`, and `!` for expressions that never finish | `let x: i64 = 1;` |
| Immutable and mutable variables, and shadowing | `let mut y = 2; y = y + 1;` |
| Arithmetic with Rust's semantics: wrapping `+ - *`, and `/ %` that panic on zero and overflow | `-7 / 2 == -3` |
| Comparison and short-circuit logic | `a < b && !done` |
| `if`/`else` and blocks as expressions | `let m = if a > b { a } else { b };` |
| `while`, `loop`, `break` and `return` | `loop { if n == 1 { break; } n = next(n); }` |
| Structs, nested, passed and returned by value | `Rect { top_left: Point { x: 0, y: 0 }, bottom_right: p }` |
| Field access and field assignment | `r.bottom_right.x = r.bottom_right.x + 2;` |
| The `print` builtin, for an `i64` or a `bool` | `print(n);` prints `27` and a newline |

`main` returns `i64` or `()`, which becomes the exit status. Generics, references, enums, traits, closures and the standard library are not supported. [docs/DESIGN.md](docs/DESIGN.md#supported-language-subset) has the exact type rules.

## Architecture

```mermaid
flowchart LR
    src["source"] --> lexer --> parser --> ast["AST"] --> typeck --> hir["HIR"]
    hir -->|"-O0, -O1"| sm["stack-machine codegen"] --> peep["peephole"] --> asm
    hir -->|"-O2"| lower --> tac["TAC / CFG"] --> fold["fold and cleanup"] --> live["liveness"] --> dce["DCE and coalescing"] --> ra["linear scan"] --> tcg["codegen"] --> asm
    asm["x86-64 assembly"] --> ld["as and ld"] --> exe["static executable"]
```

| Stage | What it does |
| --- | --- |
| [lexer.rs](src/lexer.rs) | A hand-written lexer. It gives every token a byte span, and nested block comments are supported. |
| [parser.rs](src/parser.rs) | Recursive descent for items and statements, and Pratt parsing for expressions. Precedence follows Rust, and non-associative comparisons reject `a < b < c`. |
| [typeck.rs](src/typeck.rs) | Resolves names and checks types in two passes, producing the HIR ([hir.rs](src/hir.rs)), a tree with resolved locals and a type on every expression. |
| [fold.rs](src/fold.rs) | At `-O1` and `-O2`, folds constants on the HIR with Rust's runtime semantics. It never folds away a call, a print or a division that would panic, and warns about the last at compile time. |
| [codegen.rs](src/codegen.rs) | At `-O0` and `-O1`, a stack machine over the HIR. At `-O1` it also uses immediate and memory operands and fuses compares into branches. It emits the runtime for every level. |
| [peephole.rs](src/peephole.rs) | Rewrites instruction patterns such as `push X; pop R` into `mov X, R`, and removes dead jumps and unreachable code. |
| [lower.rs](src/lower.rs) | At `-O2`, lowers the HIR to three-address code ([tac.rs](src/tac.rs)) in basic blocks, keeping Rust's evaluation order exactly. |
| [cfg.rs](src/cfg.rs) | Threads jumps, merges blocks, removes unreachable code, and folds constants. A validator checks the IR after every pass in debug builds. |
| [liveness.rs](src/liveness.rs) | Backward dataflow analysis, solved with a worklist. |
| [simplify.rs](src/simplify.rs) | Removes dead code and coalesces the temporaries that lowering creates for every `if` and `return`. |
| [regalloc.rs](src/regalloc.rs) | Linear-scan allocation (Poletto and Sarkar) over live intervals. It knows which intervals cross a call, and spills the interval that ends furthest away. |
| [tac_codegen.rs](src/tac_codegen.rs) | Emits code with registers in place, saves only the callee-saved registers it uses, and lays blocks out so they fall through. |
| [driver.rs](src/driver.rs) | Runs `as` and `ld`. |

## Seeing inside

Every stage can print its output. These are all real outputs, trimmed.

```console
$ ferrite examples/fib.rs --tokens
4:1      Fn
4:4      Ident("fib")
4:7      LParen
...
$ ferrite examples/fib.rs --ast
Program [1:1]
  Fn fib [4:1]
    Param n: i64 [4:8]
    ReturnType i64 [4:19]
    body: Block [4:23]
      tail: If [5:5]
        cond: Binary < [5:8]
...
$ ferrite examples/fib.rs --hir
Program entry=main [1:1]
  Fn fib -> i64 [4:1]
    Param n#0: i64 [4:8]
    body: Block : i64 [4:23]
      tail: If : i64 [5:5]
        cond: Binary < : bool [5:8]
...
$ ferrite examples/rect.rs --layout
struct Point (size 16)
  0   x: i64
  8   y: i64
struct Rect (size 32)
  0   top_left: Point
  16  bottom_right: Point
$ ferrite examples/fib.rs --tac
fn fib(n)

bb0:  # entry
  branch n < 2 then bb1 else bb2
...
bb2:  # preds: bb0
  t2 = n - 1
  t3 = call fib(t2)
  t4 = n - 2
  t5 = call fib(t4)
  t1 = t3 + t5
  jump bb3
...
$ ferrite examples/fib.rs --liveness
...
bb2:  # preds: bb0; in: {n}; out: {t1}
  t2 = n - 1                # live: {n, t2}
  t3 = call fib(t2)         # live: {n, t3}
...
$ ferrite examples/fib.rs --regalloc
...
  intervals:
    n          [0, 6]     crosses a call  -> %rbx
    t1         [2, 10]    crosses a call  -> %r12
    t2         [4, 5]                     -> %r10
    t3         [5, 8]     crosses a call  -> %r13
    t4         [6, 7]                     -> %r10
    t5         [7, 8]                     -> %rbx
  callee-saved registers used: %rbx, %r12, %r13
  spill slots: 0
$ ferrite examples/gcd.rs --cfg-dot | dot -Tsvg > gcd.svg
$ ferrite examples/gcd.rs --cfg-dot
digraph "gcd" {
  node [shape=box, fontname="monospace"];
  bb0 [label="bb0:  # entry\l  x = a\l  y = b\l  jump bb1\l"];
...
```

`-S` writes the assembly with a comment at each statement, so it can be read beside the source, as in [the example above](#an-example).

## Testing

| Kind | What it covers |
| --- | --- |
| 312 unit tests | Every module, including lexer and parser errors, type errors, the output of lowering and of each pass, liveness sets, live intervals, and allocation invariants (no two live values share a register) checked over every test program. |
| 29 CLI tests | The binary's options, error rendering, `--help`, and snapshots of the inspection output. |
| 65 end-to-end programs | [tests/run/](tests/run/) (56) and [examples/](examples/) (9), each run in 4 configurations. Each states its expected behaviour in header comments: `// expect: 55` (exit status), `// expect-panic: attempt to divide by zero`, `// expect-warning: ...` and `// expect-stdout: ...`. |

**Four-configuration differential testing.** [tests/end_to_end.rs](tests/end_to_end.rs) builds every end-to-end program at `-O0`, `-O1`, `-O2`, and `-O2 --no-regalloc` (every value in memory). Each build must meet the program's expectations, and all four must agree exactly on exit status, stdout and stderr. A bug in one optimizer shows up as a disagreement with the others.

**Runtime self-checks.** The tests build with `--debug-checks`, which adds three checks to the generated code:

- Every function checks that `%rsp` is 16-byte aligned on entry.
- Every function fills its frame with `0xDEADBEEF...` before returning, so a read from a dead frame gets garbage instead of a stale value that happens to be right.
- `_start` plants canary values in `%rbx` and `%r12`-`%r15` and panics if `main` returns with any of them changed.

**Deliberate breakage.** Each phase ends by breaking the compiler on purpose, one change at a time: off-by-one intervals, a dropped division check, a misaligned call. Each change must make at least one test fail. When a breakage slipped through, the gap got a test. Some gaps it found:

| Breakage | Why the tests missed it | Added |
| --- | --- | --- |
| A fused compare-and-branch that miscounts its pushes | Only a call on the right side of a comparison is misaligned by it. | run programs with calls in fused conditions |
| `-O1` dropping the overflow check for `x / -1` | Only a non-literal dividend divided by a literal `-1` exercises it. | a run program with that exact shape |
| Dead code elimination deleting calls whose result is unused | Every test program used its call results. | [dead_call_result.rs](tests/run/dead_call_result.rs) |
| A live interval ending one instruction early | Harmless at run time, because an interval expires only once the next one starts. | a variant that reuses the register, now caught |

All four breakages tried for `print` were caught: a signed division that breaks `i64::MIN`, dead code elimination removing `print`, and a `print` argument evaluated twice, in either backend.

## Benchmarks

[`bench/run.sh`](bench/run.sh) runs each benchmark 5 times per configuration, pinned to one core, and reports the median. The numbers below are the median of five such runs, on an Intel Core i5-13450HX under WSL2, in seconds:

| Configuration | [`fib(40)`](bench/fib40.rs) | Instructions in `fib` | [`primes`](bench/primes.rs) | Instructions in `count_primes` |
| --- | --- | --- | --- | --- |
| `-O0` | 0.88 | 44 | 0.44 | 96 |
| `-O1` | 0.72 | 29 | 0.47 | 54 |
| `-O2` | **0.65** | 30 | **0.42** | 52 |
| `-O2 --no-regalloc` | 0.72 | 30 | 0.46 | 59 |

Differences under about 10% are within run-to-run noise on this machine.

**fib(40)** makes about 331 million calls. `-O2` is 26% faster than `-O0` and 10% faster than the same code without register allocation. The gain comes from memory traffic on the call path: `n` stays in `%rbx` rather than being reloaded from the frame, and arguments go straight from a register to `%rdi` rather than through a push and a reload.

**primes** (trial division up to 200,000, repeated 20 times) was added to show the register allocator better than fib does, because its hot loop has no calls at all. It doesn't. At `-O2` the inner loop never touches memory, while at `-O0` it loads and stores a stack slot for every variable. But all four configurations run within noise of each other, because the loop is bound by `idivq`, a 64-bit division with a latency of tens of cycles. The extra loads and stores don't depend on it, so the CPU runs them in its shadow, and store-to-load forwarding makes stack slots nearly as fast as registers. I checked this with a variant that replaced `%` with a multiply and compare: there, `-O2` ran in half the time of `-O0`.

## Design decisions

- **A real `!` type.** `return`, `break` and a `loop` without `break` have type `!`, which fits any expected type. That makes `let x = if ok { 1 } else { return 0; };` type-check as it does in Rust, and lets lowering end the block, putting any code after it in an unreachable block that the CFG cleanup removes.
- **Source-order evaluation of struct literals.** `P { y: f(), x: g() }` calls `f` before `g`, as Rust does, but stores each field at its declared offset. The HIR records the evaluation order separately from the layout, and both backends follow it. The same care covers `a + { a = 5; 1 }`, which reads the old `a`.
- **A hidden return pointer for structs.** A function returning a struct takes the caller's destination address as a hidden first argument and returns it, as System V does for large structs. Every struct return works the same way, however large or nested the struct.
- **The register pool.** The allocator uses `%rbx` and `%r12`-`%r15` (callee-saved, usable across calls) and `%r10` (caller-saved, only for intervals that cross no call). `%rax`, `%rcx`, `%rdx` and `%r11` stay free as scratch. Argument registers are never allocated, which removes the parallel-move problem at every call, at the cost of six registers.
- **No libc.** The generated file contains its whole runtime: `_start`, a panic routine that prints Rust's message and exits with 101, and `print`'s integer-to-decimal conversion. Programs link with `ld` alone, and `-S` shows every instruction they will run.

## Limitations and roadmap

- **Enums and `match`:** tagged layouts and exhaustiveness checking.
- **References and a borrow checker:** today every struct is copied by value.
- **SSA form:** would make constant propagation, value numbering and better coalescing straightforward.
- **Interval splitting:** an interval holds its register through its holes, as `t1` does across both calls in `fib`.
- **Loop optimizations:** loop-invariant code motion and strength reduction.
- **Range analysis:** to remove division checks that can't fail, like the `y == 0` test in `gcd` above.

[docs/DESIGN.md](docs/DESIGN.md) holds the detailed notes: calling convention, frame layouts, struct copies, each optimization pass, the allocator, and the phase-by-phase history.

## License

MIT. See [LICENSE](LICENSE).
