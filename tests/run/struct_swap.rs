// expect: 21
// Swapping two struct variables through a temporary, and swapping two
// fields of nested structs in place.

struct Point {
    x: i64,
    y: i64,
}

struct Line {
    from: Point,
    to: Point,
}

fn main() -> i64 {
    let mut a = Point { x: 1, y: 2 };
    let mut b = Point { x: 3, y: 4 };
    let t = a;
    a = b;
    b = t;

    let mut line = Line { from: Point { x: 5, y: 6 }, to: Point { x: 7, y: 8 } };
    let old_from = line.from;
    line.from = line.to;
    line.to = old_from;

    if a.x == 3 && a.y == 4 && b.x == 1 && b.y == 2 && line.from.y == 8 && line.to.x == 5 {
        line.from.x * 3
    } else {
        0
    }
}
