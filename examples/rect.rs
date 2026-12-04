// Structs inside structs: a rectangle made of two corner points.
// Builds a 10 x 5 rectangle, widens it by 2 through a nested field
// assignment, and returns its area.
// Expected result: 12 * 5 = 60 (returned as the process exit status).

struct Point {
    x: i64,
    y: i64,
}

struct Rect {
    top_left: Point,
    bottom_right: Point,
}

fn make_rect(x: i64, y: i64, w: i64, h: i64) -> Rect {
    Rect {
        top_left: Point { x: x, y: y },
        bottom_right: Point { x: x + w, y: y + h },
    }
}

fn width(r: Rect) -> i64 {
    r.bottom_right.x - r.top_left.x
}

fn height(r: Rect) -> i64 {
    r.bottom_right.y - r.top_left.y
}

fn area(r: Rect) -> i64 {
    width(r) * height(r)
}

fn main() -> i64 {
    let mut r = make_rect(2, 3, 10, 5);
    r.bottom_right.x = r.bottom_right.x + 2;
    area(r)
}
