// expect: 211
// Three levels of nesting, and a struct with ten fields. Every field gets
// a distinct value, so a wrong offset reads the wrong one.

struct Inner {
    a: i64,
    b: bool,
}

struct Middle {
    n: i64,
    inner: Inner,
    m: i64,
}

struct Outer {
    first: Middle,
    k: i64,
    second: Middle,
}

struct Ten {
    f0: i64,
    f1: i64,
    f2: i64,
    f3: i64,
    f4: i64,
    f5: i64,
    f6: i64,
    f7: i64,
    f8: i64,
    f9: i64,
}

fn make_middle(base: i64) -> Middle {
    Middle {
        n: base,
        inner: Inner { a: base + 1, b: base > 10 },
        m: base + 2,
    }
}

fn ten_sum(t: Ten) -> i64 {
    t.f0 * 1 + t.f1 * 2 + t.f2 * 3 + t.f3 * 4 + t.f4 * 5
        + t.f5 * 6 + t.f6 * 7 + t.f7 * 8 + t.f8 * 9 + t.f9 * 10
}

fn main() -> i64 {
    let mut o = Outer {
        first: make_middle(10),
        k: 7,
        second: make_middle(20),
    };
    o.second.inner.a = 50;
    let inner = o.second.inner;
    let nesting_ok = o.first.n == 10
        && o.first.inner.a == 11
        && !o.first.inner.b
        && o.first.m == 12
        && o.k == 7
        && o.second.n == 20
        && inner.a == 50
        && inner.b
        && o.second.m == 22;

    let mut t = Ten { f9: 9, f8: 8, f7: 7, f6: 6, f5: 5, f4: 4, f3: 3, f2: 2, f1: 1, f0: 0 };
    t.f5 = 50;
    // 0*1 + 1*2 + ... + 9*10 = 330; f5 = 50 instead of 5 adds 45 * 6 = 270.
    if nesting_ok && ten_sum(t) == 600 {
        o.second.inner.a * 4 + o.k * 1 + o.first.m * 0 + 4
    } else {
        0
    }
}
