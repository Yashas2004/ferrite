// expect: 129
// Structs are values: `let` and argument passing copy them.
// - `let mut q = p; q.x = 9;` leaves p alone.
// - A callee that changes its own copy leaves the caller's alone.
// Result: 100 * p.x (1) + q.x (9) + 10 * r.y (2) = 129.

struct Point {
    x: i64,
    y: i64,
}

// Returns the changed copy, so we can also see the change did happen.
fn moved_right(p: Point) -> Point {
    let mut p = p;
    p.x = p.x + 100;
    p
}

fn main() -> i64 {
    let p = Point { x: 1, y: 2 };
    let mut q = p;
    q.x = 9;
    let r = moved_right(q);
    // p is untouched by q's change, q is untouched by the callee.
    if p.x == 1 && p.y == 2 && q.x == 9 && q.y == 2 && r.x == 109 && r.y == 2 {
        p.x * 100 + q.x + 10 * r.y
    } else {
        0
    }
}
