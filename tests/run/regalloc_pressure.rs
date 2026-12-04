// expect: 42
// Fourteen values are computed up front and all combined at the end, so
// they are live at the same time: more than the six registers the
// allocator has. Some must be spilled, and reloaded correctly. Every value
// gets a different weight, so mixing any two up changes the result.

fn pressure(x: i64) -> i64 {
    let a = x + 1;
    let b = x * 2;
    let c = x - 3;
    let d = x * x;
    let e = a + b;
    let f = c * 5;
    let g = d - a;
    let h = e * 7;
    let i = f + g;
    let j = h - 11;
    let k = i * 13;
    let l = j + d;
    let m = k - x;
    let n = l * 3;
    a + 2 * b + 3 * c + 5 * d + 7 * e + 11 * f + 13 * g + 17 * h + 19 * i + 23 * j + 29 * k
        + 31 * l + 37 * m + 41 * n
}

fn main() -> i64 {
    // pressure(10) = 166260 and pressure(-7) = -16711.
    if pressure(10) + pressure(-7) * 1000 == -16544740 {
        42
    } else {
        1
    }
}
