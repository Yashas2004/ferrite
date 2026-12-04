// Prints the Collatz sequence from 27: halve an even number, triple an
// odd one and add 1, until reaching 1. It takes 111 steps and climbs as
// high as 9232 on the way.
// Expected output: the 112 terms, 27 to 1; exit status 112, the number
// of terms (mod 256).

fn next(n: i64) -> i64 {
    if n % 2 == 0 {
        n / 2
    } else {
        3 * n + 1
    }
}

fn main() -> i64 {
    let mut n = 27;
    let mut length = 1;
    print(n);
    while n != 1 {
        n = next(n);
        print(n);
        length = length + 1;
    }
    length % 256
}
