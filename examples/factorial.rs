// Iterative factorial using a while loop.
// Expected result: factorial(5) = 120 (returned as the process exit status).

fn factorial(n: i64) -> i64 {
    let mut result: i64 = 1;
    let mut i = 1;
    while i <= n {
        result = result * i;
        i = i + 1;
    }
    result
}

fn main() -> i64 {
    /* Exit statuses only go up to 255, so keep n small. */
    factorial(5)
}
