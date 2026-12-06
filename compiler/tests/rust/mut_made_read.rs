// Порча «изменяемый заём заменён заёмом для чтения» на функции 2, bump: запись через ссылку
// для чтения.
// rustc: E0594

pub struct Pair {
    pub a: i64,
    pub b: i64,
}

pub fn bump(p: Pair, k: i64) -> i64 {
    let m = &p.a;
    *m += k;
    p.a + p.b
}
