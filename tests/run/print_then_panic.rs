// expect-panic: attempt to divide by zero
// expect-stdout: 3
// expect-stdout: 2
// expect-stdout: 1
// Output printed before a panic must still appear: print writes straight
// to fd 1, with no buffer for the panic's exit to lose.

fn countdown(n: i64) -> i64 {
    print(n);
    100 / (n - 1) + countdown(n - 1)
}

fn main() -> i64 {
    countdown(3)
}
