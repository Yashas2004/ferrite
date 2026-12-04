// expect: 42
// All comparison operators, on negative numbers and on bools.

fn main() -> i64 {
    let a = -5;
    let b = 3;
    let lt = a < b && !(b < a) && !(a < a);
    let le = a <= b && a <= a && !(b <= a);
    let gt = b > a && !(a > b) && !(b > b);
    let ge = b >= a && b >= b && !(a >= b);
    let eq = a == -5 && !(a == b);
    let ne = a != b && !(a != a);
    let bools = (true == true) && (false != true) && !(false == true);
    if lt && le && gt && ge && eq && ne && bools {
        42
    } else {
        1
    }
}
