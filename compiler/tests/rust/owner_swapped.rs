// Порча «владельца меняют через swap при живом займе» на функции 6, reborrow.
// rustc: E0502

pub struct Cell {
    pub v: i64,
}

pub fn reborrow(mut c: Cell, mut d: Cell) -> i64 {
    let r = &c.v;
    std::mem::swap(&mut c, &mut d);
    *r + c.v + d.v
}
