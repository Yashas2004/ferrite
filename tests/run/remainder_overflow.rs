// expect-panic: attempt to calculate the remainder with overflow

fn main() -> i64 {
    let min = -9223372036854775808;
    let minus_one = -1;
    min % minus_one
}
