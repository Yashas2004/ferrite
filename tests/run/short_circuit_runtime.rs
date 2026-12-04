// expect: 42
// Like short_circuit.rs, but every left side is known only at runtime, so
// constant folding can't decide the `&&` or `||` and the right side must
// be skipped by the generated code itself.

fn explode() -> bool {
    let zero = 0;
    1 / zero == 0
}

fn is_positive(x: i64) -> bool {
    x > 0
}

fn main() -> i64 {
    let mut count = 0;
    let no = is_positive(-1);
    let yes = is_positive(1);
    let a = no && {
        count = count + 1;
        true
    };
    let b = yes || {
        count = count + 10;
        true
    };
    let c = yes && {
        count = count + 100;
        true
    };
    let d = no || {
        count = count + 1000;
        false
    };
    let e = no && explode();
    let f = yes || explode();
    if no && explode() {
        count = count + 5;
    }
    while yes || explode() {
        if count > 1100 {
            break;
        }
        count = count + 1;
    }
    if count == 1101 && !a && b && c && !d && !e && f {
        42
    } else {
        1
    }
}
