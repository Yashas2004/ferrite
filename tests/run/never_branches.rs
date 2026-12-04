// expect: 42
// Branches of type `!` (return) inside expressions, and a `loop` left only
// by `return`.

fn pick(c: bool) -> i64 {
    let v = if c {
        return 7;
    } else {
        3
    };
    v * 2
}

fn spin(n: i64) -> i64 {
    let mut i = 0;
    loop {
        if i == n {
            return i * 2;
        }
        i = i + 1;
    }
}

fn main() -> i64 {
    if pick(true) == 7 && pick(false) == 6 && spin(5) == 10 {
        42
    } else {
        1
    }
}
