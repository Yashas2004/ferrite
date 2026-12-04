// expect: 35
// A struct argument is copied when it is evaluated, so a later argument
// that changes the variable doesn't affect it: `first_x` sees x = 3, and
// afterwards p.x is 5.

struct Point {
    x: i64,
    y: i64,
}

fn first_x(p: Point, unused: i64) -> i64 {
    p.x + unused
}

fn main() -> i64 {
    let mut p = Point { x: 3, y: 4 };
    let seen = first_x(p, {
        p.x = 5;
        0
    });
    seen * 10 + p.x
}
