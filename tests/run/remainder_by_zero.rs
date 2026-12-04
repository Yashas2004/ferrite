// expect-panic: attempt to calculate the remainder with a divisor of zero

fn main() -> i64 {
    let zero = 0;
    10 % zero
}
