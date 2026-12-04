// expect: 42
// Constant expressions that overflow must wrap exactly as at runtime, so
// folding them gives the same answers as computing them. Each check that
// fails returns its own number.

fn main() -> i64 {
    // i64::MAX + 1 wraps to i64::MIN.
    if 9223372036854775807 + 1 != -9223372036854775808 {
        return 1;
    }
    // i64::MIN - 1 wraps to i64::MAX.
    if -9223372036854775808 - 1 != 9223372036854775807 {
        return 2;
    }
    // -i64::MIN is i64::MIN.
    if -(-9223372036854775808) != -9223372036854775808 {
        return 3;
    }
    // 2^62 * 4 = 2^64, which wraps to 0; 3 * 2^62 wraps to -2^62.
    if 4611686018427387904 * 4 != 0 || 3 * 4611686018427387904 != -4611686018427387904 {
        return 4;
    }
    // Truncating division and remainder of negative numbers.
    if -7 / 2 != -3 || -7 % 2 != -1 || 7 % -2 != 1 {
        return 5;
    }
    // A long chain that wraps in the middle and comes back.
    let x = (9223372036854775807 + 10) - 10;
    if x != 9223372036854775807 {
        return 6;
    }
    // (2^31 * 2^31) % 1000 = 2^62 % 1000 = 904; then + 38 = 942, % 900 = 42.
    (2147483648 * 2147483648 % 1000 + 38) % 900
}
