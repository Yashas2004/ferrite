// expect: 42
// Each `let` makes a new variable; inner blocks don't affect outer ones.

fn triple(n: i64) -> i64 {
    let n = n * 3;
    n
}

fn main() -> i64 {
    let x = 5;
    let x = x * 2;
    let y = {
        let x = x + 100;
        x
    };
    let x = x + 1;
    let flag = x;
    let flag = flag == 11;
    if flag && y == 110 && x == 11 && triple(4) == 12 {
        42
    } else {
        1
    }
}
