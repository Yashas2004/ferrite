// expect: 123
// Returning a struct by `return` from inside loops, and as the value of
// an if/else, both through the hidden return pointer.

struct Point {
    x: i64,
    y: i64,
}

// The first point (i, i * i) with i * i > limit.
fn first_square_above(limit: i64) -> Point {
    let mut i = 0;
    loop {
        let p = Point { x: i, y: i * i };
        if p.y > limit {
            return p;
        }
        i = i + 1;
    }
}

fn find(target: i64) -> Point {
    let mut a = 0;
    while a < 10 {
        let mut b = 0;
        while b < 10 {
            if a * 10 + b == target {
                return Point { x: a, y: b };
            }
            b = b + 1;
        }
        a = a + 1;
    }
    Point { x: -1, y: -1 }
}

fn pick(left: bool, a: Point, b: Point) -> Point {
    if left {
        a
    } else {
        b
    }
}

fn main() -> i64 {
    let s = first_square_above(50); // (8, 64)
    let f = find(23); // (2, 3)
    let missing = find(100); // (-1, -1)
    let l = pick(true, Point { x: 1, y: 0 }, Point { x: 9, y: 9 });
    let r = pick(false, Point { x: 9, y: 9 }, Point { x: 0, y: 2 });
    if s.x == 8 && s.y == 64 && missing.x == -1 && missing.y == -1 {
        l.x * 100 + (f.x + r.y - 2) * 10 + f.y
    } else {
        0
    }
}
