// expect: 54
// Comparisons combined with nested `&&`, `||` and `!` in `if`
// conditions, which -O1 compiles to chains of jumps. Every combination
// of three inputs is tried, and the results are folded into one number.

fn bits(a: i64, b: i64, c: i64) -> i64 {
    let mut bits = 0;
    if a < 1 && b < 1 {
        bits = bits + 1;
    }
    if a < 1 || b < 1 {
        bits = bits + 2;
    }
    if !(a < 1) && (b < 1 || c < 1) {
        bits = bits + 4;
    }
    if (a < 1 && b < 1) || (!(c < 1) && a == b) {
        bits = bits + 8;
    }
    if !((a < 1 || b < 1) && !(c > 0)) {
        bits = bits + 16;
    }
    if (a < 1) == (b < 1) {
        bits = bits + 32;
    }
    bits
}

fn main() -> i64 {
    let mut sum = 0;
    let mut i = 0;
    while i < 8 {
        sum = sum * 3 + bits(i % 2, i / 2 % 2, i / 4);
        sum = sum % 1000003;
        i = i + 1;
    }
    sum % 256
}
