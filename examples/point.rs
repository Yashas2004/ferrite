// A struct with field access, passed to and returned from a function.
// Expected result: (1 + 10) + (2 + 20) = 33 (returned as the process exit status).

struct Point {
    x: i64,
    y: i64,
}

fn add(a: Point, b: Point) -> Point {
    Point {
        x: a.x + b.x,
        y: a.y + b.y,
    }
}

fn main() -> i64 {
    let p = Point { x: 1, y: 2 };
    let q = Point { x: 10, y: 20 };
    let sum = add(p, q);
    sum.x + sum.y
}
