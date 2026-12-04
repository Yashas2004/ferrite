// expect: 13
// expect-stdout: 1
// expect-stdout: 2
// expect-stdout: 3
// expect-stdout: 10
// expect-stdout: 11
// expect-stdout: true
// expect-stdout: 12
// expect-stdout: 13
// A print's argument is evaluated exactly once, before the call: each
// `next` bumps the counter once and prints once, an argument that prints
// prints before its value does, and `print(tick(x))` ticks once.

struct Counter {
    value: i64,
}

fn next(counter: Counter) -> Counter {
    print(counter.value + 1);
    Counter { value: counter.value + 1 }
}

fn tick(x: i64) -> i64 {
    print(x);
    x + 1
}

fn main() -> i64 {
    let mut counter = Counter { value: 0 };
    counter = next(counter);
    counter = next(counter);
    counter = next(counter);
    let mut x = 10;
    print({ x = tick(x); tick(x) } == 12);
    x = x + 1;
    print(tick(x));
    x + counter.value - 2
}
