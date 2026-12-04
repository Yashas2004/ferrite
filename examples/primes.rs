// Counts the primes below 100 by trial division, using a `loop` with
// `break` nested inside a `while`.
// Expected result: 25 (returned as the process exit status).

fn count_primes(limit: i64) -> i64 {
    let mut count = 0;
    let mut n = 2;
    while n < limit {
        let mut is_prime = true;
        let mut divisor = 2;
        loop {
            if divisor * divisor > n {
                break;
            }
            if n % divisor == 0 {
                is_prime = false;
                break;
            }
            divisor = divisor + 1;
        }
        if is_prime {
            count = count + 1;
        }
        n = n + 1;
    }
    count
}

fn main() -> i64 {
    count_primes(100)
}
