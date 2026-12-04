// expect: 0
// expect-stdout: 0
// expect-stdout: 7
// expect-stdout: -1
// expect-stdout: -42
// expect-stdout: 10
// expect-stdout: -10
// expect-stdout: 9223372036854775807
// expect-stdout: -9223372036854775807
// expect-stdout: -9223372036854775808
// expect-stdout: true
// expect-stdout: false
// expect-stdout: true
// expect-stdout: false
// The edge cases of the conversion: zero (one digit, no loop exit before
// the first), a lone minus sign's neighbours, a power of ten, both ends
// of i64 (i64::MIN has no positive counterpart, so negating it gives
// itself, which must then be read as unsigned), and both bools, from
// literals and from comparisons.

fn min() -> i64 {
    -9223372036854775807 - 1
}

fn main() -> i64 {
    print(0);
    print(7);
    print(-1);
    print(-42);
    print(10);
    print(-10);
    print(9223372036854775807);
    print(-9223372036854775807);
    print(min());
    print(true);
    print(false);
    print(min() < 0);
    print(min() == 0 - 9223372036854775807);
    0
}
