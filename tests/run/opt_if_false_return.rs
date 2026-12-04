// expect: 2
// `if false { return 1; }` is folded away, and `if true { ... }` whose
// block diverges keeps its `if` (the types differ), but must still
// behave the same.

fn first() -> i64 {
    if false {
        return 1;
    }
    2
}

fn second() -> i64 {
    if true {
        return 20;
    }
    30
}

fn main() -> i64 {
    if second() != 20 {
        return 3;
    }
    if 1 > 2 {
        return 4;
    } else if !(2 > 1) {
        return 5;
    }
    first()
}
