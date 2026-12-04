// expect: 42
// Recursion 10000 calls deep, with and without stack arguments. Run with
// --check-stack-alignment, any misaligned call panics.

fn sum_to(n: i64) -> i64 {
    if n == 0 {
        0
    } else {
        n + sum_to(n - 1)
    }
}

// Rotates its last seven arguments on every call. After 10000 calls (4
// rotations mod 7), returns a position-weighted sum of them.
fn spin(n: i64, a: i64, b: i64, c: i64, d: i64, e: i64, f: i64, g: i64) -> i64 {
    if n == 0 {
        a + 2 * b + 3 * c + 4 * d + 5 * e + 6 * f + 7 * g
    } else {
        spin(n - 1, g, a, b, c, d, e, f)
    }
}

fn main() -> i64 {
    if sum_to(10000) == 50005000 && spin(10000, 1, 2, 3, 4, 5, 6, 7) == 98 {
        42
    } else {
        1
    }
}
