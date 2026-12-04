// expect-panic: attempt to divide by zero
// `f() * 0` is not 0 without calling `f`: the call must still happen, and
// here it panics. (`false && f()` and `true || f()` must NOT call `f`,
// which they check first.)

fn zero() -> i64 {
    0
}

fn f() -> i64 {
    1 / zero()
}

fn main() -> i64 {
    if false && f() > 0 {
        return 1;
    }
    if true || f() > 0 {
        f() * 0
    } else {
        2
    }
}
