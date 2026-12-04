# ferrite: design notes

The detailed notes behind the [README](../README.md): the language rules, the code each construct compiles to, the frame layouts, both optimizing pipelines, and the benchmarks, phase by phase. Source files named here are in [`src/`](../src/).

## Contents

- [Command line](#command-line)
- [Supported language subset](#supported-language-subset)
- [Generated code](#generated-code)
- [Optimization (`-O1`)](#optimization--o1)
- [Three-address code and register allocation (`-O2`)](#three-address-code-and-register-allocation--o2)
- [Project layout](#project-layout)
- [History](#history)

## Command line

`--tokens`, `--ast`, `--hir` and `--layout` stop after their own phase, so they still work on files that fail later phases. `--debug-checks` (alias: `--check-stack-alignment`) turns on three runtime checks that make code generation bugs visible. Every function panics if `%rsp` is not 16-byte aligned on entry. Just before its epilogue, every function also overwrites its whole frame with `0xDEADBEEFDEADBEEF` (except the callee-saved registers it saved there), so code that reads from a dead frame gets garbage instead of a stale value that happens to be right. And `_start` puts a distinct canary value in each of `%rbx` and `%r12`-`%r15` before calling `main`, and panics with "callee-saved register clobbered" if any changed by the time `main` returns. The end-to-end tests use all three.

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
| Printing | `print(x)` for an `i64` or a `bool`: decimal or `true`/`false`, and a newline |
| Comments | `// line`, `/* block */`, nested `/* a /* b */ c */` |

Operator precedence follows Rust, from lowest to highest: `=` (right-associative), `||`, `&&`, comparisons, `+ -`, `* / %`, unary `- !`, then calls and `.field`. Comparisons do not chain: `a < b < c` is an error, as in Rust. As in Rust, a struct literal cannot appear directly in an `if` or `while` condition (`if x { ... }` means the condition is `x`), but it can inside parentheses: `if (P { x: 1 }).x > 0 { ... }`.

`main` takes no parameters and returns `i64` or `()`. Its return value becomes the process exit status, and `()` means 0, so results must fit in 0 to 255. The one output is the builtin `print`, which takes one `i64` or `bool`, prints it and a newline to stdout, and returns `()`. It is a builtin, not a function: a user function can't be named `print` ("the name `print` is reserved for the builtin"), and calls to it are type-checked by their own rules.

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
  24(%rbp)   8th argument word     \  only when there are more
  16(%rbp)   7th argument word     /  than 6 argument words
   8(%rbp)   return address
   0(%rbp)   caller's %rbp
  -8(%rbp)   hidden return pointer    only if the function returns a struct
     ...     the locals, in order: parameters first, then each `let`
     ...     the temps (struct literals, call results, argument copies)
             (the total is rounded up to 16 bytes)
             values pushed while evaluating expressions
```

The frame is laid out once per function, before its code is generated. Every local has its own slot, sized to its type: 8 bytes for `i64` and `bool`, the struct's size for a struct, and nothing for `()` or an empty struct. That includes parameters and each shadowing `let`. The prologue copies the parameters into their slots: from the registers for the first six argument words, from the caller's stack for the rest. Each function's `-S` output starts with a comment listing its frame:

```text
    # frame: 64 bytes
    #   -8    hidden return pointer
    #   -24   parameter a: Point (16 bytes)
    #   -40   parameter b: Point (16 bytes)
    #   -56   literal: Point (16 bytes) at 10:5
```

Expressions are compiled for a stack machine. Each expression leaves its value in `%rax`. A binary operator evaluates its left side and pushes it, evaluates its right side into `%rdi`, pops the left side back into `%rax`, and then operates. `return` jumps to the function's epilogue, which restores `%rsp` from `%rbp`. `break` first drops any temporaries pushed since its loop started, then jumps to the loop's end.

### Structs

**Layout.** `i64` and `bool` fields take 8 bytes, `()` fields take none. A struct field is stored inline, with no pointer. Fields are laid out in declaration order, each at the sum of the sizes before it. Every size is a multiple of 8, so with 8-byte alignment there is never padding. A struct with no fields, or only `()` fields, has size 0. `--layout` prints the result:

```text
struct Rect (size 32)
  0   top_left: Point
  16  bottom_right: Point
```

**Values.** A scalar expression leaves its value in `%rax`. A struct expression leaves the *address* of its value in `%rax`: a local's slot (`leaq -16(%rbp), %rax`), a field inside it (the struct's address plus the field's offset), or a temp. Whoever uses a struct value copies it right away, so an address is never held across anything that could change what it points to. That is what makes `if`/`else` and blocks whose value is a struct safe. Copies are unrolled 8-byte moves through `%r11`, and a 0-byte copy emits nothing.

**Temps.** Before generating a function, a pre-pass gives a frame slot to every struct literal, every call that returns a struct, and every struct-typed call argument. A literal's fields are stored into its temp, in the order the source writes them (`eval_order` in the HIR), not declaration order. Temps are never shared, even between expressions whose values are never live at the same time. Reusing them would shrink frames, and is left as a future optimization.

**Assignment.** `let` and `=` copy the struct into the target slot. `=` evaluates the value first, then the place. A place is a local or a chain of fields on one (`r.top_left.x`), so its address is the local's offset plus the field offsets, a constant, and computing it emits no code. Copying straight into the place, with no intermediate temp, is safe: the source is a temp (which no place can name), the same bytes as the destination (`p = p`), or a disjoint local or field. Partial overlap would need a struct that contains itself, which the type checker rejects.

**Struct arguments.** Each struct argument is copied into its own temp as soon as it is evaluated, and the temp's address is passed as the argument word. Copying at that point, not at the call, means `f(p, { p.x = 5; 0 })` passes the old `p`. The callee's prologue copies from that address into the parameter's own slot.

**Struct returns.** A function that returns a struct takes a hidden first argument: the address to write its result to. It goes in `%rdi`, so the real arguments move one register later, and the 6-register cutoff moves with them: such a function has only 5 register parameters. The caller passes the address of a temp. The callee saves the pointer in its frame, and its return label copies the result through it and returns the same address in `%rax`. This is what System V does for structs returned in memory. The end of the body and every `return` reach that label, so both copy. Here `main` calls `fn add(a: Point, b: Point) -> Point` from `examples/point.rs`:

```text
    # 19:5: let sum = add(p, q);
    leaq -128(%rbp), %rax      # hidden return pointer
    pushq %rax
    leaq -16(%rbp), %rax
    # copy 16 bytes to the argument copy
    movq 0(%rax), %r11
    movq %r11, -96(%rbp)
    movq 8(%rax), %r11
    movq %r11, -88(%rbp)
    leaq -96(%rbp), %rax       # pass the copy's address
    pushq %rax
    ...                          (q, the same way, into -112(%rbp))
    subq $8, %rsp              # align the stack for the call
    movq 24(%rsp), %rdi
    movq 16(%rsp), %rsi
    movq 8(%rsp), %rdx
    call _fe_add
    addq $32, %rsp
    # copy 16 bytes to sum
    movq 0(%rax), %r11
    movq %r11, -48(%rbp)
    ...
```

and `add` ends with:

```text
    leaq -56(%rbp), %rax       # the Point literal
.L.return.add:
    movq -8(%rbp), %rdx        # hidden return pointer
    # copy 16 bytes to the caller's result temp
    movq 0(%rax), %r11
    movq %r11, 0(%rdx)
    movq 8(%rax), %r11
    movq %r11, 8(%rdx)
    movq %rdx, %rax
    movq %rbp, %rsp
    popq %rbp
    ret
```

Small structs never go in registers, unlike real System V, which returns and passes structs of up to 16 bytes in registers. That only matters for calling C, which ferrite programs can't do.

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
- `_fe.print_i64` and `_fe.print_bool` implement `print`, each emitted only if the program uses it. `print_bool` writes `"true\n"` or `"false\n"` from `.rodata` with system call 1 (write) to fd 1. `print_i64` converts its argument into a 32-byte buffer on its own stack, last digit first, by repeated unsigned division by 10 (`divq`), then writes the buffer's used part in one system call. Negative numbers are negated first, and that is right for `i64::MIN` too: negating it gives it back, but its bits read as unsigned are 2^63, its magnitude. A signed `idivq` would get it wrong. Zero needs no special case, since the loop always writes at least one digit. Output isn't buffered, so everything printed before a panic appears.
- To the code generators, `print` is a call like any other. The stack machine calls the routine with the value in `%rdi`. At `-O2`, `print` lowers to a TAC `call` whose callee is a runtime routine (`call _fe.print_i64(t1)` in `--tac`), so dead code elimination keeps it and the register allocator sees it clobber the caller-saved registers, with no special case in either. The routines use only caller-saved registers, and with `--debug-checks` check their stack alignment like every function.

### Reading the `-S` output

The assembly is meant to be read side by side with the source:

- Each function starts with a comment showing its ferrite signature.
- Each statement, and each block's tail expression, starts with a comment giving its `line:column` and the source line.
- Each function's frame layout is listed in a comment before its prologue.
- Labels are local and numbered: `.L.else.3`, `.L.if_end.3`, `.L.while.5`, `.L.while_end.5`, `.L.div_ok.7`, `.L.return.fib`. Related labels share a number.

```text
# fn fib(n: i64) -> i64
    .globl _fe_fib
_fe_fib:
    # frame: 16 bytes
    #   -8    parameter n: i64
    pushq %rbp
    movq %rsp, %rbp
    subq $16, %rsp
    movq %rdi, -8(%rbp)        # parameter n
    # 5:5: if n < 2 {
    movq -8(%rbp), %rax
    ...
```

## Optimization (`-O1`)

`-O` (or `-O1`) runs three passes. `-O0`, the default, runs none, and its output is exactly that of the plain stack machine.

1. **Constant folding** on the HIR (`fold.rs`), bottom-up and repeated until nothing changes. Operators on literals are computed with Rust's runtime semantics: `+ - *` wrap, `/ %` truncate. `&&` and `||` with a literal on the left, `if true` and `if false`, and blocks with no statements are simplified. `x + 0`, `x - 0`, `x * 1` and `x * 0` are simplified when `x` is *pure*: no calls, assignments, `break`, `return`, loops, or divisions that might panic. So `f() * 0` still calls `f`. A replacement always has the type of what it replaces, so `if true { return 1; }` (type `()`, block type `!`) stays as it is. A division or remainder that would panic is never folded. It still panics at runtime, and the compiler warns:

   ```text
   warning: this operation will panic at runtime
    --> tests/run/opt_literal_divide_by_zero.rs:9:9
     |
   9 |     a + 7 / (3 - 3)
     |         ^^^^^^^^^^^
     = note: attempt to divide by zero
   ```

2. **Smarter code for common shapes** (`codegen.rs`):
   - When the right operand of a binary operator is a literal that fits in 32 bits, or a scalar local, it is used in place (`addq $2, %rax`, `cmpq -8(%rbp), %rax`, `imulq $3, %rax`) instead of being pushed and popped.
   - Dividing by a literal other than 0 and -1 skips the panic checks.
   - A comparison used directly as an `if` or `while` condition becomes `cmpq` and a jump on the inverted condition, with no 0/1 value made. `&&`, `||` and `!` in conditions become chains of such jumps.

3. **Peephole rewrites** on each function's instructions (`peephole.rs`), repeated until none applies:
   - `push X; pop R` becomes `mov X, R`.
   - `mov A, B; mov B, A` loses the second move.
   - `mov R, R` is dropped.
   - A `jmp` to the label right after it is dropped.
   - Code after `jmp` or `ret`, up to the next label, is dropped.
   - Local labels nothing jumps to are dropped.

   Pairs must be adjacent (only comments may sit between them), so nothing is rewritten across a label or a call.

Code generation builds instructions as data (`asm.rs`: `Inst`, `Operand`, `Cond`), one list per function, and prints them at the end. This is what lets the peephole pass inspect them.

The end-to-end tests run every program in `tests/run/` and every example in four configurations, `-O0`, `-O1`, `-O2` and `-O2 --no-regalloc`, with `--debug-checks`. The exit status and panic message must match the expectation and be identical in every configuration, and the expected warnings must be printed in all but `-O0`.

## Three-address code and register allocation (`-O2`)

`-O2` replaces the stack machine with a second pipeline: the HIR is constant-folded as at `-O1`, lowered to three-address code (TAC), cleaned up and folded again on its control-flow graph, simplified using liveness, given registers by a linear-scan allocator, and turned into assembly with its blocks laid out for fall-through.

**The IR** (`tac.rs`). A function is a list of basic blocks. Each block holds straight-line instructions and ends with exactly one terminator: `jump`, `branch a < b then bbX else bbY`, `return`, or `unreachable`. Values are *vregs*, each holding one 8-byte scalar (an `i64`, a `bool` as 0 or 1, or an address), and *slots*, frame regions that hold every struct local, parameter and temporary. The instructions are `copy`, binary and unary operations, 8-byte `load` and `store` at an address plus an offset, `&slot`, `copy N bytes`, `call` (with an optional result and an optional `sret` pointer for a struct result), and `panic`, which never falls through. The IR is not SSA: a `let mut` local is one vreg, assigned at every assignment, and an `if`'s branches each assign its result vreg. SSA would be the natural next step for dataflow optimizations.

**Lowering** (`lower.rs`) keeps every evaluation-order guarantee of the stack machine. Struct literal fields are evaluated in source order and stored at their declared offsets. A struct argument is copied as soon as it is evaluated, and a scalar read of a `let mut` local is snapshotted into a temp when a later operand assigns that local, so `a + { a = 5; 1 }` still reads the old `a`. An assignment evaluates its value before its place. `&&` and `||` are branches, so the right side runs only when needed. Division and remainder checks are explicit branches to blocks ending in `panic`, with Rust's messages; a literal divisor other than 0 and -1 needs none. `loop`, `while`, `break` and `return` are real edges; every `return` copies its value to one result vreg and jumps to the single exit block, which copies a struct result through the `sret` pointer. An expression of type `!` ends its block, and any code after it goes into a new block with no predecessors.

**CFG passes** (`cfg.rs`). Predecessors, successors and reverse postorder, then a cleanup repeated until nothing changes: unreachable blocks are removed (and the rest renumbered in reverse postorder), a branch whose two targets are the same becomes a jump, jumps through empty jump-only blocks are threaded, and a block is merged into its only predecessor when that predecessor's only successor is it. Constant folding then evaluates binary operations on two immediates and turns a branch on two immediates into a jump, followed by another cleanup. As in the HIR folder, a division that would panic is never folded, but warned about; a division both folders see is warned about once. In debug builds a validator runs after lowering and after every pass (the later ones included): exactly one terminator per block, jump targets that exist, nothing after a `panic`, and every vreg read defined somewhere.

**Liveness** (`liveness.rs`) is the classic backward dataflow analysis. A block's `use` set holds the vregs it reads before writing them, and its `def` set the ones it writes; `live_out[B]` is the union of its successors' `live_in`, and `live_in[B] = use[B] ∪ (live_out[B] − def[B])`. A worklist solves the equations, visiting blocks in postorder and revisiting a block's predecessors when its `live_in` grows. Walking a block backwards from `live_out` gives the set live after each instruction.

**Simplification** (`simplify.rs`), repeated until nothing changes:

- *Dead code elimination* removes a `copy`, binary or unary operation, `load` or `&slot` whose result is dead. Calls, stores, struct copies and panics always stay; a call whose result is dead stays but forgets it. A dead division can go, since its checks are separate branches, which stay.
- *Copy coalescing* rewrites `t = a op b; x = t` to `x = a op b` when the two are adjacent and the copy is t's only use and the operation its only definition, and `ret = t; return ret` to `return t` when the `return` is ret's only use. Lowering produces both shapes for every `if` and every `return`.

**Register allocation** (`regalloc.rs`) is linear scan, after Poletto and Sarkar. Instructions are numbered in layout order, terminators included, with 0 for the entry, where parameters arrive. Each vreg gets one interval, from the first point it is defined or live to the last point it is read or live; it has no holes, so a vreg assigned in both arms of an `if` holds its register in between too (splitting intervals at their holes is a possible future direction). An interval *crosses a call* if a call lies strictly inside it. The allocator walks the intervals by start, frees the registers of intervals that ended before the current one starts, and takes a free register; if none is free, it spills whichever of the current interval and the active ones (holding a register it may use) ends furthest away. A spilled vreg lives in its own frame slot.

The pool is `%rbx` and `%r12`-`%r15` (callee-saved: calls preserve them, so any interval may use them, and a function saves the ones it uses) and `%r10` (caller-saved: only for intervals that cross no call, and taken first by them, since it needs no saving). `%rax`, `%rcx`, `%rdx` and `%r11` stay free as scratch registers. The argument registers are never allocated either, which avoids the *parallel move* problem: setting up a call moves every argument into its register at once, and if a vreg could live in an argument register, those moves would have to be ordered so that none overwrites a value another still has to read, with a temporary to break cycles (two arguments swapping registers). With no vreg in an argument register the moves can't interfere, at the cost of six registers the allocator can't use. The same holds for parameters on entry.

**The backend** (`tac_codegen.rs`) uses operands in registers in place (`cmpq $2, %rbx`, `addq %r12, %rbx`, `movq %rbx, %rdi`), loads spilled ones into the scratch registers, and computes each result in its destination's register, or in a scratch register stored to its spill slot. The prologue pushes the callee-saved registers the function uses right after setting up `%rbp`, then reserves the rest of the frame: spill slots, struct slots, and an outgoing-argument area for arguments past the sixth, rounded so that `%rsp` stays 16-byte aligned for an odd number of saved registers too. `%rsp` doesn't move after that. Parameters are moved from their registers (or the caller's stack) to their locations. Every `return` restores the saved registers, in reverse, from their fixed slots. Blocks are laid out in reverse postorder: a jump to the next block is left out, and a branch whose `then` block comes next jumps to `else` on the inverted condition. The calling convention is the stack machine's, so the runtime and `_start` are shared. The output goes through the same peephole pass as `-O1`. The hidden option `--no-regalloc` spills every vreg to its own slot, as the naive backend of phase 7a did; the end-to-end tests compare it with the allocated code.

`--tac` prints the TAC after all passes, one block per paragraph, with each block's predecessors in a comment. `--liveness` adds the live sets: `live_in` and `live_out` on each block header and the set after each instruction. `--regalloc` prints each function's numbered instructions, its intervals and where each vreg went. `--cfg-dot` prints one Graphviz digraph per function: boxes holding the TAC, and edges labelled `then` and `else`. All of them run the `-O2` middle end whatever the `-O` level:

```text
$ ferrite examples/fib.rs --liveness
fn fib(n)

bb0:  # entry; in: {n}; out: {n}
  branch n < 2 then bb1 else bb2

bb1:  # preds: bb0; in: {n}; out: {t1}
  t1 = n                    # live: {t1}
  jump bb3

bb2:  # preds: bb0; in: {n}; out: {t1}
  t2 = n - 1                # live: {n, t2}
  t3 = call fib(t2)         # live: {n, t3}
  t4 = n - 2                # live: {t3, t4}
  t5 = call fib(t4)         # live: {t3, t5}
  t1 = t3 + t5              # live: {t1}
  jump bb3

bb3:  # preds: bb1, bb2; in: {t1}; out: {}
  return t1
...
$ ferrite examples/fib.rs --regalloc
fn fib
   0  entry: n
      bb0:
   1    branch n < 2 then bb1 else bb2
      bb1:
   2    t1 = n
   3    jump bb3
      bb2:
   4    t2 = n - 1
   5    t3 = call fib(t2)
   6    t4 = n - 2
   7    t5 = call fib(t4)
   8    t1 = t3 + t5
   9    jump bb3
      bb3:
  10    return t1
  intervals:
    n          [0, 6]     crosses a call  -> %rbx
    t1         [2, 10]    crosses a call  -> %r12
    t2         [4, 5]                     -> %r10
    t3         [5, 8]     crosses a call  -> %r13
    t4         [6, 7]                     -> %r10
    t5         [7, 8]                     -> %rbx
  callee-saved registers used: %rbx, %r12, %r13
  spill slots: 0
...
```

### Benchmark

`bench/run.sh` builds two benchmarks in four configurations, runs each 5 times pinned to one CPU (with `taskset`), and reports the median time and the instruction count of the hot function, leaving out comments, labels and directives:

- `bench/fib40.rs`: naive recursive `fib(40)`, about 331 million calls. Exit status `fib(40) % 256` = 203.
- `bench/primes.rs`: `count_primes(200000)` by trial division, about 7.2 million `%` operations in a loop nest with no calls, counted 20 times so that a run is long enough to time. Exit status `17984 % 256` = 64.

On an Intel Core i5-13450HX under WSL2, the median of five runs of the script (each itself a median of 5), in seconds:

| Configuration | `fib40` | Instructions in `_fe_fib` | `primes` | Instructions in `_fe_count_primes` |
| --- | --- | --- | --- | --- |
| `-O0` | 0.88 | 44 | 0.44 | 96 |
| `-O1` | 0.72 | 29 | 0.47 | 54 |
| `-O2` | **0.65** | 30 | **0.42** | 52 |
| `-O2 --no-regalloc` | 0.72 | 30 | 0.46 | 59 |

The script's medians still vary by 10 to 15% from one run of it to the next, so only differences larger than that mean anything.

**`primes`** was meant to show the register allocator better than `fib`, since its hot loop has no calls: at `-O2` every variable of `count_primes` lives in a register and the inner loop touches no memory at all, where `-O0` loads and stores a frame slot for every variable it reads or writes. It doesn't. All four configurations run within noise of each other, because the inner loop is bound by one instruction: `idivq`, a 64-bit division whose latency is tens of cycles. The loads and stores `-O0` adds don't depend on it, and the CPU runs them in its shadow, with store-to-load forwarding making the frame slots nearly as fast as registers. A throwaway variant with `n % d == 0` replaced by a multiplication and comparison makes the point: there, `-O2` runs in half the time of `-O0`.

**`-O1`** shrinks `fib` by a third, from 44 to 29 instructions, and runs about 18% faster than `-O0` on these medians, though single runs vary by up to 20% under WSL. What it removed is cheap for the CPU: register shuffles, `set`/`movzbq` and a `test`, which execute in parallel with the work that matters. Each call still pays for the same stack traffic: argument push and reload, frame setup, and spilling `n` to its slot and reloading it.

**`-O2`** is the fastest configuration, about 10% ahead of both `-O1` and its own code without registers, with about as many instructions as `-O1`. The speedup comes from memory traffic it no longer does, on the path every call takes:

- `n` lives in `%rbx` for the whole function. `-O1` stores it to its frame slot and reloads it three times.
- Arguments go straight from a register to `%rdi`. `-O1` pushes each argument, pads the stack, reloads it into `%rdi` and pops the stack back after the call.
- The first call's result waits for the second in `%r13`. `-O1` pushes and pops it.
- Falling through to `then` saves the `jmp` the naive layout emitted on every branch.

Those savings are partly paid back: `n`, the first result and the `if` result all live across a call, so `fib` saves and restores three callee-saved registers on every call, six memory accesses. And the allocator is simple: the `if` result `t1` has one interval with no holes, so it holds `%r12` across both calls although no value of it is live there; `t2` and `t4` are computed in `%r10` and then copied to `%rdi`, since no vreg may live in an argument register; and `bb1` moves `n` to `%r12` only to move it to `%rax`. Interval splitting, coalescing across the copies the backend emits, and moves into argument registers would each remove some of it.

`fib` at `-O1` and `-O2`, without comments:

```text
-O1                        -O2
---                        ---
_fe_fib:                   _fe_fib:
    pushq %rbp                 pushq %rbp
    movq %rsp, %rbp            movq %rsp, %rbp
    subq $16, %rsp             pushq %rbx
    movq %rdi, -8(%rbp)        pushq %r12
    movq -8(%rbp), %rax        pushq %r13
    cmpq $2, %rax              subq $8, %rsp
    jge .L.else.0              movq %rdi, %rbx
    movq -8(%rbp), %rax        cmpq $2, %rbx
    jmp .L.if_end.0            jge .L.fib.bb2
.L.else.0:                     movq %rbx, %r12
    movq -8(%rbp), %rax        jmp .L.fib.bb3
    subq $1, %rax          .L.fib.bb2:
    pushq %rax                 movq %rbx, %r10
    subq $8, %rsp              subq $1, %r10
    movq 8(%rsp), %rdi         movq %r10, %rdi
    call _fe_fib               call _fe_fib
    addq $16, %rsp             movq %rax, %r13
    pushq %rax                 movq %rbx, %r10
    movq -8(%rbp), %rax        subq $2, %r10
    subq $2, %rax              movq %r10, %rdi
    pushq %rax                 call _fe_fib
    movq 0(%rsp), %rdi         movq %rax, %rbx
    call _fe_fib               movq %r13, %r12
    addq $8, %rsp              addq %rbx, %r12
    movq %rax, %rdi        .L.fib.bb3:
    popq %rax                  movq %r12, %rax
    addq %rdi, %rax            movq -24(%rbp), %r13
.L.if_end.0:                   movq -16(%rbp), %r12
    movq %rbp, %rsp            movq -8(%rbp), %rbx
    popq %rbp                  movq %rbp, %rsp
    ret                        popq %rbp
                               ret
```

`fib` at `-O0` and `-O1`:

```text
-O0                        -O1
---                        ---
_fe_fib:                   _fe_fib:
    pushq %rbp                 pushq %rbp
    movq %rsp, %rbp            movq %rsp, %rbp
    subq $16, %rsp             subq $16, %rsp
    movq %rdi, -8(%rbp)        movq %rdi, -8(%rbp)
    movq -8(%rbp), %rax        movq -8(%rbp), %rax
    pushq %rax                 cmpq $2, %rax
    movq $2, %rax              jge .L.else.0
    movq %rax, %rdi            movq -8(%rbp), %rax
    popq %rax                  jmp .L.if_end.0
    cmpq %rdi, %rax        .L.else.0:
    setl %al                   movq -8(%rbp), %rax
    movzbq %al, %rax           subq $1, %rax
    testq %rax, %rax           pushq %rax
    je .L.else.0               subq $8, %rsp
    movq -8(%rbp), %rax        movq 8(%rsp), %rdi
    jmp .L.if_end.0            call _fe_fib
.L.else.0:                     addq $16, %rsp
    movq -8(%rbp), %rax        pushq %rax
    pushq %rax                 movq -8(%rbp), %rax
    movq $1, %rax              subq $2, %rax
    movq %rax, %rdi            pushq %rax
    popq %rax                  movq 0(%rsp), %rdi
    subq %rdi, %rax            call _fe_fib
    pushq %rax                 addq $8, %rsp
    subq $8, %rsp              movq %rax, %rdi
    movq 8(%rsp), %rdi         popq %rax
    call _fe_fib               addq %rdi, %rax
    addq $16, %rsp         .L.if_end.0:
    pushq %rax                 movq %rbp, %rsp
    movq -8(%rbp), %rax        popq %rbp
    pushq %rax                 ret
    movq $2, %rax
    movq %rax, %rdi
    popq %rax
    subq %rdi, %rax
    pushq %rax
    movq 0(%rsp), %rdi
    call _fe_fib
    addq $8, %rsp
    movq %rax, %rdi
    popq %rax
    addq %rdi, %rax
.L.if_end.0:
.L.return.fib:
    movq %rbp, %rsp
    popq %rbp
    ret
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
  fold.rs         -O1 and -O2: constant folding on the HIR
  hir_printer.rs  the tree printed by --hir
  layout.rs       struct sizes and field offsets, and the --layout output
  asm.rs          the instruction IR (Inst, Operand) and the AT&T emitter
  codegen.rs      HIR -> instructions, including the runtime
  peephole.rs     -O1 and -O2: small rewrites of each function's instructions
  tac.rs          -O2: the three-address code IR and its printer (--tac)
  lower.rs        -O2: HIR -> TAC
  cfg.rs          -O2: CFG analysis, cleanup, TAC constant folding, the validator, --cfg-dot
  liveness.rs     -O2: liveness analysis and --liveness
  simplify.rs     -O2: dead code elimination and copy coalescing
  regalloc.rs     -O2: live intervals, linear-scan register allocation, --regalloc
  tac_codegen.rs  -O2: TAC -> instructions, with registers and fall-through layout
  driver.rs       runs `as` and `ld`, and runs the compiled program
tests/
  cli.rs          tests of the binary's options and output (snapshots, errors, -S, -o, --run)
  end_to_end.rs   compiles and runs every program in tests/run/ and examples/ at -O0, -O1, -O2 and
                  -O2 --no-regalloc, and checks its exit status, stdout and panic message
  run/            programs whose first lines state their expected exit status or panic, warnings and stdout
  fixtures/       programs that must fail to compile, and the expected --hir output
bench/
  fib40.rs        fib(40): 331 million calls
  primes.rs       count_primes(200000) by trial division: a loop nest with no calls
  run.sh          builds both in the four configurations, reports median times and instruction counts
docs/
  DESIGN.md       this file
.github/workflows/
  ci.yml          fmt, clippy, tests, and every example at -O2
examples/
  fib.rs          recursive Fibonacci
  factorial.rs    factorial with a while loop
  point.rs        struct Point and a function that adds two points
  gcd.rs          Euclid's algorithm with while and %
  primes.rs       counts primes with a loop and break nested in a while
  rect.rs         a Rect made of two Points, with a nested field assignment
  primes_print.rs prints the primes below 50
  collatz.rs      prints the Collatz sequence from 27
  structs_print.rs prints the corners of a Rect
```

## History

The compiler was built in phases, each ending with every test passing:


1. **Lexer** (done). Tokens, spans, rustc-style errors, the `--tokens` flag.
2. **Parser** (done). An AST with a span on every node, recursive descent for items and statements, Pratt parsing for expressions, and the `--ast` flag. Error recovery (reporting more than one error per run) is left for later.
3. **Type checker** (done). Two passes: first collect declarations, then check bodies with a scope stack. Produces the HIR, with the `--hir` flag. Error recovery is left for later, as in the parser.
4. **Code generation for scalars** (done). A stack machine over the HIR, the System V calling convention including stack arguments, runtime panics for division, a no-libc runtime, the `-S`, `-o` and `--run` options, and an end-to-end test suite.
5. **Structs** (done). Memory layout with `--layout`, per-function frames with temps, struct literals evaluated in source order, field access, copies on `let`, assignment and argument passing, and struct returns through a hidden pointer.
6. **Optimizer** (done). An instruction IR, `-O1` with constant folding, immediate and memory operands, compare-and-branch fusion and a peephole pass, `--debug-checks` with frame poisoning, differential end-to-end tests at `-O0` and `-O1`, and a benchmark.
7. **Three-address code** (phase 7a, done). A TAC IR on basic blocks, lowering from the HIR that keeps every evaluation-order guarantee, CFG cleanup and constant folding passes with a validator, a naive backend behind `-O2`, `--tac` and `--cfg-dot`, and end-to-end tests at all three levels.
8. **Register allocation** (phase 7b, done). Liveness analysis with `--liveness`, dead code elimination and copy coalescing on TAC, linear-scan register allocation with `--regalloc`, callee-saved registers saved and checked with canaries, fall-through block layout, and end-to-end tests in four configurations. `-O2` is now the fastest level.
9. **Output and polish** (phase 8, done). The `print` builtin with its no-libc runtime routines, stdout checks in the end-to-end tests, showcase examples, a second benchmark, clippy and rustfmt clean, grouped `--help`, and CI.

The [README](../README.md#limitations-and-roadmap) lists what comes next.
