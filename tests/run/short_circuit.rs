// expect: 42
// `&&` and `||` skip their right side when the left side decides. Skipped
// right sides would change `count`, or panic via `explode`.

fn explode() -> bool {
    let zero = 0;
    1 / zero == 0
}

fn main() -> i64 {
    let mut count = 0;
    let a = false && {
        count = count + 1;
        true
    };
    let b = true || {
        count = count + 10;
        true
    };
    let c = true && {
        count = count + 100;
        true
    };
    let d = false || {
        count = count + 1000;
        false
    };
    let e = false && explode();
    let f = true || explode();
    if count == 1100 && !a && b && c && !d && !e && f {
        42
    } else {
        1
    }
}
