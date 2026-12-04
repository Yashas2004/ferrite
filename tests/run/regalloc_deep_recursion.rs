// expect: 42
// A deep recursion that keeps three locals live across its recursive
// call. Every level saves the callee-saved registers it uses and restores
// them on the way back up; one level that failed to would corrupt its
// caller's values.

fn walk(n: i64, seed: i64) -> i64 {
    if n == 0 {
        return seed;
    }
    let a = n * 3 + seed;
    let b = a % 97;
    let c = n - b;
    let below = walk(n - 1, b);
    // a, b and c were all computed before the call.
    (below + a - b * 2 + c) % 1000003
}

fn main() -> i64 {
    if walk(20000, 5) == 37829 {
        42
    } else {
        1
    }
}
