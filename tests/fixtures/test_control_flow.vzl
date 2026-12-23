// Test control flow statements

// if statement
let mut t1 = false;
if true {
    t1 = true;
}

// if-else
let mut t2 = false;
if false {
    t2 = false;
} else {
    t2 = true;
}

// if-else if-else
let mut t3 = false;
let val = 2;
if val == 1 {
    t3 = false;
} else if val == 2 {
    t3 = true;
} else {
    t3 = false;
}

// Nested if
let mut t4 = false;
if true {
    if true {
        t4 = true;
    }
}

// while loop
let mut sum = 0;
let mut counter = 1;
while counter <= 5 {
    sum = sum + counter;
    counter = counter + 1;
}
let t5 = sum == 15;

// while with break
let mut t6val = 0;
while true {
    t6val = t6val + 1;
    if t6val == 5 {
        break;
    }
}
let t6 = t6val == 5;

// while with continue
let mut t7sum = 0;
let mut t7i = 0;
while t7i < 10 {
    t7i = t7i + 1;
    if t7i % 2 == 0 {
        continue;
    }
    t7sum = t7sum + t7i;
}
let t7 = t7sum == 25;

// for loop
let mut t8sum = 0;
for i in 1..6 {
    t8sum = t8sum + i;
}
let t8 = t8sum == 15;

// for loop with break
let mut t9val = 0;
for i in 0..100 {
    t9val = i;
    if i == 10 {
        break;
    }
}
let t9 = t9val == 10;

// for loop with continue
let mut t10sum = 0;
for i in 1..11 {
    if i % 2 == 0 {
        continue;
    }
    t10sum = t10sum + i;
}
let t10 = t10sum == 25;

// Nested loops
let mut t11val = 0;
for i in 0..3 {
    for j in 0..3 {
        t11val = t11val + 1;
    }
}
let t11 = t11val == 9;

// Nested loops with break (inner only)
let mut t12val = 0;
for i in 0..3 {
    for j in 0..10 {
        if j == 2 {
            break;
        }
        t12val = t12val + 1;
    }
}
let t12 = t12val == 6;

// for loop over an array
let mut t13sum = 0;
for item in [1, 2, 3] {
    t13sum = t13sum + item;
}
let t13 = t13sum == 6;

t1 && t2 && t3 && t4 && t5 && t6 && t7 && t8 && t9 && t10 &&
t11 && t12 && t13
