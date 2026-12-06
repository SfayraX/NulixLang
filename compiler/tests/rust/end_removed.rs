// Порча «убран end перед доступом к месту под займом» на функции 1, sum_pair: владельца
// перемещают, а ссылкой пользуются после этого.
// rustc: E0505

pub struct Pair {
    pub a: i64,
    pub b: i64,
}

fn consume(p: Pair) -> i64 {
    p.a - p.b
}

pub fn sum_pair(p: Pair) -> i64 {
    let r = &p.a;
    let t5 = consume(p);
    *r + t5
}
