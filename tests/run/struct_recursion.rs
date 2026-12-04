// expect: 75
// Each level of recursion builds a struct from the one returned by the
// level below, 1000 levels deep: every frame has its own result temp, and
// each hidden return pointer points into the caller's frame.
// fib(1000) mod 256 = 75. (The i64 arithmetic wraps, which doesn't change
// the value mod 256.) fib(90) still fits in an i64 and is checked exactly.

struct Pair {
    a: i64,
    b: i64,
}

// (fib(n), fib(n + 1))
fn fib_pair(n: i64) -> Pair {
    if n == 0 {
        Pair { a: 0, b: 1 }
    } else {
        let prev = fib_pair(n - 1);
        Pair { a: prev.b, b: prev.a + prev.b }
    }
}

fn main() -> i64 {
    if fib_pair(90).a != 2880067194370816120 {
        return 1;
    }
    fib_pair(1000).a
}
