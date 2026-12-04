// Builds a rectangle from a corner and a size, then prints its four
// corners clockwise from the top left, x then y, and whether a point lies
// inside it.
// Expected output: 2 3, 12 3, 12 8, 2 8, true, false (one number per
// line); exit status 50, the area.

struct Point {
    x: i64,
    y: i64,
}

struct Rect {
    top_left: Point,
    bottom_right: Point,
}

fn make_rect(corner: Point, width: i64, height: i64) -> Rect {
    Rect {
        bottom_right: Point { x: corner.x + width, y: corner.y + height },
        top_left: corner,
    }
}

fn print_point(p: Point) {
    print(p.x);
    print(p.y);
}

fn contains(r: Rect, p: Point) -> bool {
    p.x >= r.top_left.x && p.x <= r.bottom_right.x && p.y >= r.top_left.y && p.y <= r.bottom_right.y
}

fn main() -> i64 {
    let r = make_rect(Point { x: 2, y: 3 }, 10, 5);
    print_point(r.top_left);
    print_point(Point { x: r.bottom_right.x, y: r.top_left.y });
    print_point(r.bottom_right);
    print_point(Point { x: r.top_left.x, y: r.bottom_right.y });
    print(contains(r, Point { x: 5, y: 5 }));
    print(contains(r, Point { x: 13, y: 5 }));
    (r.bottom_right.x - r.top_left.x) * (r.bottom_right.y - r.top_left.y)
}
