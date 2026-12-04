// expect: 168
// Counts the primes below 1000: a `loop` with two `break`s nested in a `while`.

fn main() -> i64 {
    let mut count = 0;
    let mut n = 2;
    while n < 1000 {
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
