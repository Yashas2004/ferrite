// expect: 42
// Factorial with a while loop and with recursion; 20! still fits in i64.

fn factorial_loop(n: i64) -> i64 {
    let mut result = 1;
    let mut i = 2;
    while i <= n {
        result = result * i;
        i = i + 1;
    }
    result
}

fn factorial_rec(n: i64) -> i64 {
    if n <= 1 {
        1
    } else {
        n * factorial_rec(n - 1)
    }
}

fn main() -> i64 {
    let twenty = 2432902008176640000;
    if factorial_loop(20) == twenty && factorial_rec(20) == twenty && factorial_loop(5) == 120 {
        42
    } else {
        1
    }
}
