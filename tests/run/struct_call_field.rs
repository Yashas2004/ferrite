// expect: 4
// A field of a call's result, with no variable in between.

struct Point {
    x: i64,
    y: i64,
}

fn make_point(x: i64, y: i64) -> Point {
    Point { x: x, y: y }
}

fn main() -> i64 {
    make_point(3, 4).y
}
