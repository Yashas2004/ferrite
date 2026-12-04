// expect: 42
// Values live across several calls in a loop: they must be in registers
// the calls preserve (or spilled), never in one a call may overwrite.

fn mix(a: i64, b: i64) -> i64 {
    // Uses registers of its own, which its callers must not lose values to.
    let x = a * 31 + b;
    let y = x % 1000;
    y + a - b
}

fn main() -> i64 {
    let mut total = 0;
    let mut i = 0;
    let base = 7;
    let step = 3;
    while i < 50 {
        let before = total;
        let first = mix(i, base);
        let second = mix(first, step);
        let third = mix(second, i);
        // before, first, second, i, base and step all survive calls.
        total = before + first - second + third + base * step + i;
        i = i + 1;
    }
    if total == 47875 {
        42
    } else {
        1
    }
}
