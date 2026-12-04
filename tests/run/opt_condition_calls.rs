// expect: 42
// Conditions that compare against a call on the right side. At -O1 the
// left side is pushed while the call runs, so the stack must stay 16-byte
// aligned at that call (checked by --debug-checks), also inside && and ||
// chains and in loop conditions.

fn double(n: i64) -> i64 {
    n * 2
}

fn add(a: i64, b: i64, c: i64, d: i64, e: i64, f: i64, g: i64) -> i64 {
    a + b + c + d + e + f + g
}

fn main() -> i64 {
    let mut steps = 0;
    let mut i = 0;
    // The right side is a call. i < 2 * (i + 1) always holds, so the loop
    // stops through the `&&` when i reaches 6.
    while i < double(i + 1) && i < 6 {
        steps = steps + 1;
        i = i + 1;
    }
    if steps != 6 {
        return 1;
    }
    // A call with stack arguments on the right of a comparison in an `||`.
    if i > 100 || i * 7 == add(1, 2, 3, 4, 5, 6, 21) {
        steps = steps + 30;
    }
    if !(steps == double(18)) {
        return 2;
    }
    // Nested: a call on the right inside the call's own argument.
    if double(steps) - 30 >= double(double(steps) - 69) {
        steps + 6
    } else {
        3
    }
}
