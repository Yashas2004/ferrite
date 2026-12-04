// expect: 7
// A struct-returning function with 8 scalar arguments and a struct
// argument. The hidden return pointer takes %rdi, so a..e arrive in
// %rsi..%r9 and f, g, p, h on the stack. Every argument gets its own
// digit, so any shift or swap shows up.

struct Point {
    x: i64,
    y: i64,
}

fn build(a: i64, b: i64, c: i64, d: i64, e: i64, f: i64, g: i64, p: Point, h: i64) -> Point {
    Point {
        x: a * 1000000 + b * 100000 + c * 10000 + d * 1000 + e * 100 + f * 10 + g,
        y: p.x * 100 + p.y * 10 + h,
    }
}

fn main() -> i64 {
    let p = Point { x: 8, y: 9 };
    let r = build(1, 2, 3, 4, 5, 6, 7, p, 3);
    if r.x == 1234567 && r.y == 893 {
        7
    } else {
        1
    }
}
