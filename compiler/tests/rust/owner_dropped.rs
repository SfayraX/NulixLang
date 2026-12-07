// Порча «владельца уничтожают при живом займе» на функции 1, sum_pair.
// rustc: E0505

pub struct Pair {
    pub a: i64,
    pub b: i64,
}

pub fn sum_pair(p: Pair) -> i64 {
    let r = &p.a;
    drop(p);
    *r
}
