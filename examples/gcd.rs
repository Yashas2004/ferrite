// Greatest common divisor by Euclid's algorithm, using `while` and `%`.
// Expected result: gcd(1071, 462) = 21 (returned as the process exit status).

fn gcd(a: i64, b: i64) -> i64 {
    let mut x = a;
    let mut y = b;
    while y != 0 {
        let remainder = x % y;
        x = y;
        y = remainder;
    }
    x
}

fn main() -> i64 {
    gcd(1071, 462)
}
