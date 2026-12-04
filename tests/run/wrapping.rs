// expect: 42
// + - * and unary minus wrap on overflow, as in Rust release builds.

fn main() -> i64 {
    let max = 9223372036854775807;
    let min = -9223372036854775808;
    let add = max + 1 == min;
    let sub = min - 1 == max;
    let mul = max * 2 == -2 && max * max == 1 && min * -1 == min;
    let neg = -min == min;
    if add && sub && mul && neg {
        42
    } else {
        1
    }
}
