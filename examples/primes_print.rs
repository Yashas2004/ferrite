// Prints the primes below 50, one per line, by trial division, and
// returns how many there are.
// Expected output: 2, 3, 5, ..., 47; exit status 15.

fn is_prime(n: i64) -> bool {
    if n < 2 {
        return false;
    }
    let mut d = 2;
    while d * d <= n {
        if n % d == 0 {
            return false;
        }
        d = d + 1;
    }
    true
}

fn main() -> i64 {
    let mut count = 0;
    let mut n = 2;
    while n < 50 {
        if is_prime(n) {
            print(n);
            count = count + 1;
        }
        n = n + 1;
    }
    count
}
