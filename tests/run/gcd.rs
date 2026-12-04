// expect: 42
// Euclid's algorithm, iterative and recursive.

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

fn gcd_rec(a: i64, b: i64) -> i64 {
    if b == 0 {
        a
    } else {
        gcd_rec(b, a % b)
    }
}

fn main() -> i64 {
    let iterative = gcd(1071, 462) == 21 && gcd(17, 5) == 1 && gcd(0, 9) == 9 && gcd(48, 18) == 6;
    let recursive = gcd_rec(1071, 462) == 21 && gcd_rec(48, 18) == 6;
    if iterative && recursive {
        42
    } else {
        1
    }
}
