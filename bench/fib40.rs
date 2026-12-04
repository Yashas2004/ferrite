// Benchmark: naive recursive Fibonacci, about 331 million calls.
// fib(40) = 102334155; the exit status is fib(40) % 256 = 203.

fn fib(n: i64) -> i64 {
    if n < 2 {
        n
    } else {
        fib(n - 1) + fib(n - 2)
    }
}

fn main() -> i64 {
    fib(40) % 256
}
