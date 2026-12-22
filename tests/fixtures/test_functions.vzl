// Test functions and closures

// Basic function
fn add(a: i64, b: i64) -> i64 { a + b }
let t1 = add(2, 3) == 5;

// Closure with a return type
let mul = |a: i64, b: i64| -> i64 { a * b };
let t2 = mul(4, 5) == 20;

// Closure
let sub = |a, b| a - b;
let t3 = sub(10, 3) == 7;

// Closure with a block
let div = |a, b| { a / b };
let t4 = div(20, 4) == 5;

// Nested calls (using intermediate vars due to nested call bug)
fn inc(x: i64) -> i64 { x + 1 }
let r1 = inc(0);
let r2 = inc(r1);
let r3 = inc(r2);
let t5 = r3 == 3;

// Recursion
fn fib(n: i64) -> i64 {
    if n <= 1 { return n; }
    fib(n - 1) + fib(n - 2)
}
let t6 = fib(10) == 55;

// Closure
fn makeCounter() -> fn() -> i64 {
    let mut count = 0;
    || {
        count = count + 1;
        count
    }
}
let counter = makeCounter();
let t7 = counter() == 1 && counter() == 2 && counter() == 3;

// Closure capturing multiple variables
fn makeAdder(x: i64) -> fn(i64) -> i64 {
    |y| {
        x + y
    }
}
let add5 = makeAdder(5);
let add10 = makeAdder(10);
let t8 = add5(3) == 8 && add10(3) == 13;

// Higher-order function
fn apply<T, U, effect E>(f: fn(T) -> U / E, x: T) -> U / E { f(x) }
let t9 = apply(inc, 5) == 6;

// Function returning function
fn compose<A, B, C, effect E>(f: fn(B) -> C / E, g: fn(A) -> B / E) -> fn(A) -> C / E {
    |x| { f(g(x)) }
}
let double = |x| x * 2;
let incThenDouble = compose(double, inc);
let t10 = incThenDouble(3) == 8;

// Immediate invocation
let t11 = (|x| { x * x })(5) == 25;

// Closure called where it is written
let t12 = (|x| x + 1)(10) == 11;

t1 && t2 && t3 && t4 && t5 && t6 && t7 && t8 && t9 && t10 && t11 && t12
