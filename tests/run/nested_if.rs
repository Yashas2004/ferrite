// expect: 42
// Nested if-else expressions used as values.

fn classify(n: i64) -> i64 {
    if n < 0 {
        if n < -100 { 1 } else { 2 }
    } else if n == 0 {
        3
    } else {
        if n > 100 { 5 } else { 4 }
    }
}

fn main() -> i64 {
    let code = classify(-500) * 10000
        + classify(-5) * 1000
        + classify(0) * 100
        + classify(7) * 10
        + classify(1000);
    let t = true;
    let sum = 1 + if t { if !t { 100 } else { 2 } } else { 3 };
    if code == 12345 && sum == 3 {
        42
    } else {
        1
    }
}
