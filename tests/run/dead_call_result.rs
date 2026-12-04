// expect-panic: attempt to divide by zero
// Calls whose results are never used must still happen: dead code
// elimination may drop an unused value, but never the call computing it.
// Here the calls' only visible effect is the panic of the second one.

fn divide(a: i64, b: i64) -> i64 {
    a / b
}

fn main() -> i64 {
    let unused = divide(10, 2);
    divide(1, 2);
    let zero = divide(0, 1);
    let also_unused = divide(1, zero);
    7
}
