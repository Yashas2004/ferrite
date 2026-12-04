// expect: 120
// expect-stdout: 5
// expect-stdout: 4
// expect-stdout: 3
// expect-stdout: 2
// expect-stdout: 1
// expect-stdout: 1
// expect-stdout: 2
// expect-stdout: 6
// expect-stdout: 24
// expect-stdout: 120
// Prints on the way down a recursion and on the way back up: every
// frame's n and its partial product survive the prints around the call.

fn fact(n: i64) -> i64 {
    print(n);
    let result = if n <= 1 { 1 } else { n * fact(n - 1) };
    print(result);
    result
}

fn main() -> i64 {
    fact(5)
}
