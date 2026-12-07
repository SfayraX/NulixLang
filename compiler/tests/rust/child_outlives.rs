// Порча «перезаём пережил родителя» на функции 6, reborrow: через исходную ссылку пишут, пока
// перезаём ещё нужен.
// rustc: E0506

pub struct Cell {
    pub v: i64,
}

pub fn reborrow(mut c: Cell) -> i64 {
    let m = &mut c;
    let r = &m.v;
    m.v = 1;
    *r + c.v
}
