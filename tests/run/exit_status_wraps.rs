// expect: 44
// Only the low 8 bits of main's result reach the exit status: 300 & 0xff.

fn main() -> i64 {
    300
}
