// expect: 99
// An if/else or a block whose value is a struct yields an address into a
// variable or a temp. That address must be used (copied) before anything
// can overwrite what it points to. Each case is a check; the result is
// 99 if they all hold, or the number of the first failing check.

struct Point {
    x: i64,
    y: i64,
}

fn make(x: i64) -> Point {
    Point { x: x, y: x + 1 }
}

fn sum_x(a: Point, b: Point) -> i64 {
    a.x * 10 + b.x
}

fn x_plus(a: Point, n: i64) -> i64 {
    a.x * 10 + n
}

fn main() -> i64 {
    let mut p = Point { x: 1, y: 2 };
    let mut q = Point { x: 3, y: 4 };

    // 1. The first argument is `p` chosen by an if/else; the second
    //    argument then changes `p`. The callee must see the old `p`.
    let seen = x_plus(if p.x < q.x { p } else { q }, {
        p.x = 7;
        0
    });
    if seen != 10 {
        return 1;
    }

    // 2. A block whose value is a local declared inside it.
    q = {
        let tmp = Point { x: q.y, y: q.x };
        tmp
    };
    if q.x != 4 || q.y != 3 {
        return 2;
    }

    // 3. A block that changes the variable being assigned, and whose
    //    value is the old copy of it.
    p = {
        let old = p;
        p.x = 100;
        old
    };
    if p.x != 7 {
        return 3;
    }

    // 4. Two call results in one expression, each from an if/else: the
    //    first must be copied before the second call runs.
    let c = sum_x(if p.x > 0 { make(5) } else { make(0) }, if q.x > 0 { make(6) } else { make(0) });
    if c != 56 {
        return 4;
    }

    // 5. The same literal evaluated on every iteration of a loop: its temp
    //    is reused, so the value must be copied each time.
    let mut acc = Point { x: 0, y: 0 };
    let mut i = 1;
    while i <= 4 {
        let step = Point { x: i, y: i * i };
        acc = Point { x: acc.x + step.x, y: acc.y + step.y };
        i = i + 1;
    }
    if acc.x != 10 || acc.y != 30 {
        return 5;
    }

    // 6. Assigning a struct a value computed from itself through a
    //    block and an if/else.
    acc = if acc.x > 5 { Point { x: acc.y, y: acc.x } } else { acc };
    if acc.x != 30 || acc.y != 10 {
        return 6;
    }
    99
}
