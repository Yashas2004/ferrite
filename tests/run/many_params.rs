// expect: 42
// Functions with 7 and 8 parameters: the 7th and 8th arguments go on the
// stack. Each result depends on every argument's position.

fn eight(a: i64, b: i64, c: i64, d: i64, e: i64, f: i64, g: i64, h: i64) -> i64 {
    a * 10000000 + b * 1000000 + c * 100000 + d * 10000 + e * 1000 + f * 100 + g * 10 + h
}

fn seven(a: i64, b: i64, c: i64, d: i64, e: i64, f: i64, g: i64) -> i64 {
    a * 1000000 + b * 100000 + c * 10000 + d * 1000 + e * 100 + f * 10 + g
}

// Passes its own stack parameters on as arguments, rotated.
fn rotate(a: i64, b: i64, c: i64, d: i64, e: i64, f: i64, g: i64, h: i64) -> i64 {
    eight(b, c, d, e, f, g, h, a)
}

fn one(x: i64) -> i64 {
    x
}

fn main() -> i64 {
    let plain = eight(1, 2, 3, 4, 5, 6, 7, 8) == 12345678;
    let odd_count = seven(1, 2, 3, 4, 5, 6, 7) == 1234567;
    // Called with a temporary already pushed (the `1 +`), and with calls
    // as arguments.
    let nested = 1 + eight(8, 7, 6, 5, 4, 3, one(2), one(1)) == 87654322;
    let nested_odd = 1 + seven(one(7), 6, 5, 4, 3, 2, one(1)) == 7654322;
    let rotated = rotate(1, 2, 3, 4, 5, 6, 7, 8) == 23456781;
    if plain && odd_count && nested && nested_odd && rotated {
        42
    } else {
        1
    }
}
