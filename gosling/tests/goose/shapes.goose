import helper;
export fn area(w: i64, h: i64) -> i64 { twice(w * h) }
export fn table(n: i64) -> i64[>..] { var r: i64[>..] = []; for i in n { r.push(twice(i + 1)); } r }
