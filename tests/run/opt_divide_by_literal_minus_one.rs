// expect-panic: attempt to divide with overflow
// Dividing by a literal -1 can still overflow (i64::MIN / -1), so -O1
// must keep the overflow check for that divisor, unlike other literals.

fn min() -> i64 {
    -9223372036854775808
}

fn main() -> i64 {
    let x = 7;
    if x / -1 != -7 || x % -1 != 0 || x / 2 != 3 || x % 3 != 1 {
        return 1;
    }
    let m = min();
    m / -1
}
