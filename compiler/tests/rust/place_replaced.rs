// Порча «место займа заменено другим»: заём падает на поле, которое потом забирают. У записи из
// простых полей эквивалента нет — простое поле в Rust копируется, поэтому здесь поле непростое.
// rustc: E0505

pub struct Named {
    pub id: i64,
    pub name: String,
}

pub fn named(n: Named) -> usize {
    let r = &n.name;
    let s = n.name;
    r.len() + s.len()
}
