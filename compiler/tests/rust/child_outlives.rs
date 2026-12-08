// Порча «перезаём пережил родителя» на функции 6, reborrow: исходную ссылку кончают — переносят
// в drop, — пока перезаём ещё нужен.
// rustc: E0505

pub struct Cell {
    pub v: i64,
}

pub fn reborrow(mut c: Cell) -> i64 {
    let m = &mut c;
    let r = &m.v;
    drop(m);
    *r + c.v
}
