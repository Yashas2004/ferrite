// expect: 33
// Zero-sized values: a struct with a unit field (the field takes no
// space), and an empty struct passed, returned, copied and stored.

struct Empty {}

struct Tagged {
    nothing: (),
    x: i64,
    empty: Empty,
    y: i64,
}

fn make_empty() -> Empty {
    Empty {}
}

fn pass_through(e: Empty, n: i64, t: Tagged) -> Tagged {
    let copy = e;
    Tagged { nothing: (), x: t.x + n, empty: copy, y: t.y }
}

fn main() -> i64 {
    let e = make_empty();
    let mut t = Tagged { nothing: (), x: 1, empty: Empty {}, y: 2 };
    t.empty = e;
    t.nothing = ();
    let u = pass_through(make_empty(), 2, t);
    u.x * 10 + u.y + t.x
}
