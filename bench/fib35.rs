// Benchmark: naive recursive Fibonacci, about 30 million calls.
// fib(35) = 9227465; the exit status is fib(35) % 256 = 201.

fn fib(n: i64) -> i64 {
    if n < 2 {
        n
    } else {
        fib(n - 1) + fib(n - 2)
    }
}

fn main() -> i64 {
    fib(35) % 256
}
