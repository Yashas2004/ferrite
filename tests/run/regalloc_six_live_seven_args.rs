// expect: 42
// A function that ends by calling a 7-argument function with exactly six
// values live, as many as the allocator has registers. (x, read where v6
// is defined, overlaps v6 there, so v6 is spilled: the arguments come
// from registers and a spill slot.) The six go to the argument registers
// and the seventh (a literal) to the stack, and no argument move may
// overwrite a value another one still has to read.

fn seven(a: i64, b: i64, c: i64, d: i64, e: i64, f: i64, g: i64) -> i64 {
    a + 2 * b + 3 * c + 4 * d + 5 * e + 6 * f + 7 * g
}

fn six(x: i64) -> i64 {
    let v1 = x + 1;
    let v2 = x * 2;
    let v3 = v1 + v2;
    let v4 = v3 - 4;
    let v5 = v4 * 3;
    let v6 = v5 + x;
    // x is dead here: exactly v1..v6 are live into the call.
    seven(v6, v5, v4, v3, v2, v1, 100)
}

fn main() -> i64 {
    // x = 10: v1..v6 = 11, 20, 31, 27, 81, 91.
    // 91 + 2*81 + 3*27 + 4*31 + 5*20 + 6*11 + 7*100 = 1324.
    if six(10) == 1324 {
        42
    } else {
        1
    }
}
