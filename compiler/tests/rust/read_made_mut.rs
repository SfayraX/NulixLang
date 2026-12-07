// Порча «заём для чтения заменён изменяемым» на функции 1, sum_pair: владельца читают, пока
// жив изменяемый заём.
// rustc: E0503

pub struct Pair {
    pub a: i64,
    pub b: i64,
}

pub fn sum_pair(mut p: Pair) -> i64 {
    let r = &mut p.a;
    let t2 = p.a;
    *r + t2
}
