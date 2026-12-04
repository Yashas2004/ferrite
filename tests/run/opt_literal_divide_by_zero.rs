// expect-panic: attempt to divide by zero
// expect-warning: this operation will panic at runtime
// A division by a literal zero must not be folded away at -O1: it still
// panics at runtime, and the compiler warns about it. Folding the
// divisor `(3 - 3)` first is what exposes the zero.

fn main() -> i64 {
    let a = 2 + 3;
    a + 7 / (3 - 3)
}
