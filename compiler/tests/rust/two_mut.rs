// Порча «два изменяемых займа одного места» на функции 2, bump.
// rustc: E0499

pub struct Pair {
    pub a: i64,
    pub b: i64,
}

pub fn bump(mut p: Pair, k: i64) -> i64 {
    let m = &mut p.a;
    let m2 = &mut p.a;
    *m2 += k;
    *m *= 2;
    p.a + p.b
}
