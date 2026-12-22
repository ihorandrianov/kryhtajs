// Test blocks as expressions

// Basic block
let t1 = { 42 } == 42;

// Block with statements
let t2 = {
    let a = 1;
    let b = 2;
    a + b
} == 3;

// Block with a loop
let t3 = {
    let mut sum = 0;
    let mut i = 1;
    while i <= 5 {
        sum = sum + i;
        i = i + 1;
    }
    sum
} == 15;

// Nested blocks
let t4 = {
    let inner = {
        let x = 10;
        x * 2
    };
    inner + 5
} == 25;

// Block in a function
fn compute(n: i64) -> i64 {
    {
        let mut result = 1;
        let mut i = 1;
        while i <= n {
            result = result * i;
            i = i + 1;
        }
        result
    }
}
let t5 = compute(5) == 120;

// Block as an argument
fn double(x: i64) -> i64 { x * 2 }
let t6 = double({ 3 + 4 }) == 14;

// Block with a conditional
let t7 = {
    let mut x = 10;
    if x > 5 {
        x = x * 2;
    }
    x
} == 20;

// Block that reads an object or an array
let t8 = {
    let obj = {a: 1, b: 2};
    obj.a + obj.b
} == 3;

let t9 = {
    let arr = [1, 2, 3];
    arr[0] + arr[2]
} == 4;

// Complex nesting
let t10 = {
    let mut result = 0;
    for i in 0..3 {
        result = result + {
            let inner = i * 2;
            inner + 1
        };
    }
    result
} == 9;

t1 && t2 && t3 && t4 && t5 && t6 && t7 && t8 && t9 && t10
