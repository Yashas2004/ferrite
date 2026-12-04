// Benchmark: counts the primes below 200000 by trial division: about 7.2
// million trial divisions in one loop nest with no calls. One count takes
// tens of milliseconds, too short to time reliably, so main counts 20
// times.
// There are 17984; the exit status is 17984 % 256 = 64.

fn count_primes(limit: i64) -> i64 {
    let mut count = 0;
    let mut n = 2;
    while n < limit {
        let mut d = 2;
        let mut prime = true;
        while d * d <= n {
            if n % d == 0 {
                prime = false;
                break;
            }
            d = d + 1;
        }
        if prime {
            count = count + 1;
        }
        n = n + 1;
    }
    count
}

fn main() -> i64 {
    let mut count = 0;
    let mut round = 0;
    while round < 20 {
        count = count_primes(200000);
        round = round + 1;
    }
    count % 256
}
