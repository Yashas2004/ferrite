// expect: 42
// A loop that updates eight mutable variables every iteration. All eight
// are live around the loop at once, more than the registers available,
// and each update reads others, so a spilled variable reloaded from the
// wrong slot, or a register shared by two, gives a different result.

fn main() -> i64 {
    let mut a = 1;
    let mut b = 2;
    let mut c = 3;
    let mut d = 4;
    let mut e = 5;
    let mut f = 6;
    let mut g = 7;
    let mut h = 8;
    let mut i = 0;
    while i < 100 {
        a = (a + h) % 1009;
        b = (b * 3 + a) % 1013;
        c = (c + b - a) % 1019;
        d = (d * 2 + c) % 1021;
        e = (e + d * 5) % 1031;
        f = (f - e + 100) % 1033;
        g = (g * 7 + f) % 1039;
        h = (h + g + i) % 1049;
        i = i + 1;
    }
    let sum = a + 2 * b + 3 * c + 4 * d + 5 * e + 6 * f + 7 * g + 8 * h;
    if sum == 8654 {
        42
    } else {
        1
    }
}
