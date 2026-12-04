// expect: 101
// Field initializers run in the order they are written, not declaration
// order: y runs first and sees counter 0 -> 1, then x sees 1 -> 10.

struct Point {
    x: i64,
    y: i64,
}

fn main() -> i64 {
    let mut counter = 0;
    let p = Point {
        y: {
            counter = counter + 1;
            counter
        },
        x: {
            counter = counter * 10;
            counter
        },
    };
    // x = 10, y = 1
    p.x * 10 + p.y
}
