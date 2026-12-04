// expect: 57
// Assigning to a field two levels down, then reading it back through
// other paths: a copy of the inner struct, and a function that takes the
// whole outer struct.

struct Point {
    x: i64,
    y: i64,
}

struct Rect {
    top_left: Point,
    bottom_right: Point,
}

fn left_edge(r: Rect) -> i64 {
    r.top_left.x
}

fn main() -> i64 {
    let mut r = Rect {
        top_left: Point { x: 1, y: 2 },
        bottom_right: Point { x: 3, y: 4 },
    };
    r.top_left.x = 5;
    r.bottom_right = Point { x: 7, y: 8 };
    let corner = r.top_left;
    // The neighbouring fields must be unchanged.
    if corner.y == 2 && r.bottom_right.y == 8 {
        left_edge(r) * 10 + corner.x + r.bottom_right.x - 5
    } else {
        0
    }
}
