//! Интерпретатор IR: смысл инструкций.
//!
//! Целая арифметика сверяется с проверяющими операциями Rust: все пары значений `i8` и `u8`,
//! для типов шире — случайные пары и крайние значения. Преобразования сверяются с независимыми
//! расчётами: целое — через `TryFrom`, дробное в целое — через десятичную запись, целое в
//! дробное — через соседние значения. Остальное — программы на IR, написанные вручную, и
//! пример из `spec/ir-core.md`. Программы лежат в `tests/ir/`: их же проверяет тест проверщика.

use nulixc::interp::{self, eval_conv, eval_op, Limits, Stop, Value};
use nulixc::ir::*;
use nulixc::ir_text::parse;

// ───────── помощники ─────────

fn module(text: &str) -> Module {
    match parse(text) {
        Ok(m) => m,
        Err(e) => panic!("строка {}: {}\n{}", e.line, e.message, text),
    }
}

fn call(m: &Module, func: &str, args: Vec<Value>) -> Result<Value, Stop> {
    interp::call(m, func, args, Limits::default())
}

fn i64v(n: i64) -> Value {
    Value::Int(Scalar::I64, n as i128)
}

fn u64v(n: u64) -> Value {
    Value::Int(Scalar::U64, n as i128)
}

#[track_caller]
fn crash_with(r: Result<Value, Stop>, fragment: &str) {
    match r {
        Err(Stop::Crash(m)) if m.contains(fragment) => {}
        other => panic!("ожидалась авария «{}», а вышло {:?}", fragment, other),
    }
}

#[track_caller]
fn invalid_with(r: Result<Value, Stop>, fragment: &str) {
    match r {
        Err(Stop::InvalidIr(m)) if m.contains(fragment) => {}
        other => panic!("ожидался неверный IR «{}», а вышло {:?}", fragment, other),
    }
}

/// Генератор splitmix64 с постоянным зерном: прогон повторяется в точности.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

// ───────── целые: сверка с Rust ─────────

/// Проверяющие операции Rust для одного целого типа.
trait Int:
    Copy
    + Ord
    + std::fmt::Debug
    + Into<i128>
    + TryFrom<i128>
    + std::ops::BitAnd<Output = Self>
    + std::ops::BitOr<Output = Self>
    + std::ops::BitXor<Output = Self>
    + std::ops::Not<Output = Self>
{
    const S: Scalar;
    const SIGNED: bool;
    fn add(self, b: Self) -> Option<Self>;
    fn sub(self, b: Self) -> Option<Self>;
    fn mul(self, b: Self) -> Option<Self>;
    fn div(self, b: Self) -> Option<Self>;
    fn rem(self, b: Self) -> Option<Self>;
    fn neg(self) -> Option<Self>;
    fn shl(self, n: u32) -> Option<Self>;
    fn shr(self, n: u32) -> Option<Self>;
}

impl Int for i8 {
    const S: Scalar = Scalar::I8;
    const SIGNED: bool = true;
    fn add(self, b: Self) -> Option<Self> {
        self.checked_add(b)
    }
    fn sub(self, b: Self) -> Option<Self> {
        self.checked_sub(b)
    }
    fn mul(self, b: Self) -> Option<Self> {
        self.checked_mul(b)
    }
    fn div(self, b: Self) -> Option<Self> {
        self.checked_div(b)
    }
    fn rem(self, b: Self) -> Option<Self> {
        self.checked_rem(b)
    }
    fn neg(self) -> Option<Self> {
        self.checked_neg()
    }
    fn shl(self, n: u32) -> Option<Self> {
        self.checked_shl(n)
    }
    fn shr(self, n: u32) -> Option<Self> {
        self.checked_shr(n)
    }
}

impl Int for i16 {
    const S: Scalar = Scalar::I16;
    const SIGNED: bool = true;
    fn add(self, b: Self) -> Option<Self> {
        self.checked_add(b)
    }
    fn sub(self, b: Self) -> Option<Self> {
        self.checked_sub(b)
    }
    fn mul(self, b: Self) -> Option<Self> {
        self.checked_mul(b)
    }
    fn div(self, b: Self) -> Option<Self> {
        self.checked_div(b)
    }
    fn rem(self, b: Self) -> Option<Self> {
        self.checked_rem(b)
    }
    fn neg(self) -> Option<Self> {
        self.checked_neg()
    }
    fn shl(self, n: u32) -> Option<Self> {
        self.checked_shl(n)
    }
    fn shr(self, n: u32) -> Option<Self> {
        self.checked_shr(n)
    }
}

impl Int for i32 {
    const S: Scalar = Scalar::I32;
    const SIGNED: bool = true;
    fn add(self, b: Self) -> Option<Self> {
        self.checked_add(b)
    }
    fn sub(self, b: Self) -> Option<Self> {
        self.checked_sub(b)
    }
    fn mul(self, b: Self) -> Option<Self> {
        self.checked_mul(b)
    }
    fn div(self, b: Self) -> Option<Self> {
        self.checked_div(b)
    }
    fn rem(self, b: Self) -> Option<Self> {
        self.checked_rem(b)
    }
    fn neg(self) -> Option<Self> {
        self.checked_neg()
    }
    fn shl(self, n: u32) -> Option<Self> {
        self.checked_shl(n)
    }
    fn shr(self, n: u32) -> Option<Self> {
        self.checked_shr(n)
    }
}

impl Int for i64 {
    const S: Scalar = Scalar::I64;
    const SIGNED: bool = true;
    fn add(self, b: Self) -> Option<Self> {
        self.checked_add(b)
    }
    fn sub(self, b: Self) -> Option<Self> {
        self.checked_sub(b)
    }
    fn mul(self, b: Self) -> Option<Self> {
        self.checked_mul(b)
    }
    fn div(self, b: Self) -> Option<Self> {
        self.checked_div(b)
    }
    fn rem(self, b: Self) -> Option<Self> {
        self.checked_rem(b)
    }
    fn neg(self) -> Option<Self> {
        self.checked_neg()
    }
    fn shl(self, n: u32) -> Option<Self> {
        self.checked_shl(n)
    }
    fn shr(self, n: u32) -> Option<Self> {
        self.checked_shr(n)
    }
}

impl Int for u8 {
    const S: Scalar = Scalar::U8;
    const SIGNED: bool = false;
    fn add(self, b: Self) -> Option<Self> {
        self.checked_add(b)
    }
    fn sub(self, b: Self) -> Option<Self> {
        self.checked_sub(b)
    }
    fn mul(self, b: Self) -> Option<Self> {
        self.checked_mul(b)
    }
    fn div(self, b: Self) -> Option<Self> {
        self.checked_div(b)
    }
    fn rem(self, b: Self) -> Option<Self> {
        self.checked_rem(b)
    }
    fn neg(self) -> Option<Self> {
        None
    }
    fn shl(self, n: u32) -> Option<Self> {
        self.checked_shl(n)
    }
    fn shr(self, n: u32) -> Option<Self> {
        self.checked_shr(n)
    }
}

impl Int for u16 {
    const S: Scalar = Scalar::U16;
    const SIGNED: bool = false;
    fn add(self, b: Self) -> Option<Self> {
        self.checked_add(b)
    }
    fn sub(self, b: Self) -> Option<Self> {
        self.checked_sub(b)
    }
    fn mul(self, b: Self) -> Option<Self> {
        self.checked_mul(b)
    }
    fn div(self, b: Self) -> Option<Self> {
        self.checked_div(b)
    }
    fn rem(self, b: Self) -> Option<Self> {
        self.checked_rem(b)
    }
    fn neg(self) -> Option<Self> {
        None
    }
    fn shl(self, n: u32) -> Option<Self> {
        self.checked_shl(n)
    }
    fn shr(self, n: u32) -> Option<Self> {
        self.checked_shr(n)
    }
}

impl Int for u32 {
    const S: Scalar = Scalar::U32;
    const SIGNED: bool = false;
    fn add(self, b: Self) -> Option<Self> {
        self.checked_add(b)
    }
    fn sub(self, b: Self) -> Option<Self> {
        self.checked_sub(b)
    }
    fn mul(self, b: Self) -> Option<Self> {
        self.checked_mul(b)
    }
    fn div(self, b: Self) -> Option<Self> {
        self.checked_div(b)
    }
    fn rem(self, b: Self) -> Option<Self> {
        self.checked_rem(b)
    }
    fn neg(self) -> Option<Self> {
        None
    }
    fn shl(self, n: u32) -> Option<Self> {
        self.checked_shl(n)
    }
    fn shr(self, n: u32) -> Option<Self> {
        self.checked_shr(n)
    }
}

impl Int for u64 {
    const S: Scalar = Scalar::U64;
    const SIGNED: bool = false;
    fn add(self, b: Self) -> Option<Self> {
        self.checked_add(b)
    }
    fn sub(self, b: Self) -> Option<Self> {
        self.checked_sub(b)
    }
    fn mul(self, b: Self) -> Option<Self> {
        self.checked_mul(b)
    }
    fn div(self, b: Self) -> Option<Self> {
        self.checked_div(b)
    }
    fn rem(self, b: Self) -> Option<Self> {
        self.checked_rem(b)
    }
    fn neg(self) -> Option<Self> {
        None
    }
    fn shl(self, n: u32) -> Option<Self> {
        self.checked_shl(n)
    }
    fn shr(self, n: u32) -> Option<Self> {
        self.checked_shr(n)
    }
}

fn val<T: Int>(x: T) -> Value {
    Value::Int(T::S, x.into())
}

/// Ожидание сходится с итогом интерпретатора: значение или авария.
#[track_caller]
fn same(expected: Option<Value>, got: Result<Value, Stop>, what: &str) {
    match (&expected, &got) {
        (Some(e), Ok(g)) if e == g => {}
        (None, Err(Stop::Crash(_))) => {}
        _ => panic!("{}: ожидалось {:?}, вышло {:?}", what, expected, got),
    }
}

const BINARY: [Op; 14] = [
    Op::Add,
    Op::Sub,
    Op::Mul,
    Op::Div,
    Op::Rem,
    Op::And,
    Op::Or,
    Op::Xor,
    Op::Eq,
    Op::Ne,
    Op::Lt,
    Op::Le,
    Op::Gt,
    Op::Ge,
];

fn check_pair<T: Int>(a: T, b: T) {
    for op in BINARY {
        let expected = match op {
            Op::Add => a.add(b).map(val),
            Op::Sub => a.sub(b).map(val),
            Op::Mul => a.mul(b).map(val),
            Op::Div => a.div(b).map(val),
            // MIN % -1 по правилу Nulix — 0, а в Rust это переполнение
            Op::Rem => match (a.rem(b), a.div(b)) {
                (None, None) if b.into() == -1 => Some(Value::Int(T::S, 0)),
                (r, _) => r.map(val),
            },
            Op::And => Some(val(a & b)),
            Op::Or => Some(val(a | b)),
            Op::Xor => Some(val(a ^ b)),
            Op::Eq => Some(Value::Bool(a == b)),
            Op::Ne => Some(Value::Bool(a != b)),
            Op::Lt => Some(Value::Bool(a < b)),
            Op::Le => Some(Value::Bool(a <= b)),
            Op::Gt => Some(Value::Bool(a > b)),
            _ => Some(Value::Bool(a >= b)),
        };
        let got = eval_op(op, T::S, &[val(a), val(b)]);
        same(
            expected,
            got,
            &format!("{}.{}({:?}, {:?})", op.name(), T::S.name(), a, b),
        );
    }
}

fn check_unary_and_shifts<T: Int>(a: T, counts: &[i128]) {
    let neg = eval_op(Op::Neg, T::S, &[val(a)]);
    if T::SIGNED {
        same(a.neg().map(val), neg, &format!("neg {:?}", a));
    } else {
        invalid_with(neg, "нет такой операции");
    }
    same(
        Some(val(!a)),
        eval_op(Op::Not, T::S, &[val(a)]),
        &format!("not {:?}", a),
    );
    for &c in counts {
        for (op, f) in [
            (Op::Shl, T::shl as fn(T, u32) -> Option<T>),
            (Op::Shr, T::shr),
        ] {
            let expected = u32::try_from(c).ok().and_then(|n| f(a, n)).map(val);
            // величина сдвига — целое любого типа: здесь i64 и u8
            let got = eval_op(op, T::S, &[val(a), Value::Int(Scalar::I64, c)]);
            same(
                expected.clone(),
                got,
                &format!("{} {:?} на {}", op.name(), a, c),
            );
            if (0..=255).contains(&c) {
                let got = eval_op(op, T::S, &[val(a), Value::Int(Scalar::U8, c)]);
                same(expected, got, &format!("{} {:?} на u8 {}", op.name(), a, c));
            }
        }
    }
}

fn counts() -> Vec<i128> {
    let mut c: Vec<i128> = (-3..=67).collect();
    c.extend([1000, i64::MIN as i128, u64::MAX as i128]);
    c
}

#[test]
fn all_pairs_of_8_bit_integers_match_rust() {
    let counts = counts();
    for a in i8::MIN..=i8::MAX {
        for b in i8::MIN..=i8::MAX {
            check_pair(a, b);
        }
        check_unary_and_shifts(a, &counts);
    }
    for a in u8::MIN..=u8::MAX {
        for b in u8::MIN..=u8::MAX {
            check_pair(a, b);
        }
        check_unary_and_shifts(a, &counts);
    }
}

/// Крайние и случайные значения типа.
fn samples<T: Int>(r: &mut Rng, n: usize) -> Vec<T> {
    let edges: [i128; 9] = [
        0,
        1,
        -1,
        2,
        i64::MIN as i128,
        i64::MAX as i128,
        u64::MAX as i128,
        i32::MIN as i128,
        u32::MAX as i128,
    ];
    let mut out: Vec<T> = edges.iter().filter_map(|&e| T::try_from(e).ok()).collect();
    let bits = std::mem::size_of::<T>() as u32 * 8;
    for _ in 0..n {
        let x = r.next();
        // треть малых чисел, остальное — во всю ширину
        let v: i128 = if x.is_multiple_of(3) {
            (r.next() % 200) as i128 - 100
        } else if T::SIGNED {
            ((x << (64 - bits)) as i64 >> (64 - bits)) as i128
        } else {
            (x >> (64 - bits)) as i128
        };
        if let Ok(t) = T::try_from(v) {
            out.push(t);
        }
    }
    // MIN и MAX самого типа
    let lo = if T::SIGNED { -(1i128 << (bits - 1)) } else { 0 };
    let hi = if T::SIGNED {
        (1i128 << (bits - 1)) - 1
    } else {
        (1i128 << bits) - 1
    };
    for e in [lo, lo + 1, hi, hi - 1] {
        if let Ok(t) = T::try_from(e) {
            out.push(t);
        }
    }
    out
}

fn check_wide<T: Int>(seed: u64) {
    let mut r = Rng(seed);
    let xs: Vec<T> = samples(&mut r, 300);
    let counts = counts();
    for &a in &xs {
        for &b in &xs {
            check_pair(a, b);
        }
        check_unary_and_shifts(a, &counts);
    }
}

#[test]
fn wider_integers_match_rust() {
    check_wide::<i16>(1);
    check_wide::<u16>(2);
    check_wide::<i32>(3);
    check_wide::<u32>(4);
    check_wide::<i64>(5);
    check_wide::<u64>(6);
}

#[test]
fn integer_rules_named_in_the_spec() {
    let i = |n: i64| Value::Int(Scalar::I64, n as i128);
    // деление к нулю, остаток со знаком делимого
    assert_eq!(eval_op(Op::Div, Scalar::I64, &[i(-7), i(2)]), Ok(i(-3)));
    assert_eq!(eval_op(Op::Rem, Scalar::I64, &[i(-7), i(2)]), Ok(i(-1)));
    assert_eq!(eval_op(Op::Rem, Scalar::I64, &[i(7), i(-2)]), Ok(i(1)));
    assert_eq!(
        eval_op(Op::Rem, Scalar::I64, &[i(i64::MIN), i(-1)]),
        Ok(i(0))
    );
    crash_with(
        eval_op(Op::Div, Scalar::I64, &[i(i64::MIN), i(-1)]),
        "переполнение",
    );
    crash_with(
        eval_op(Op::Div, Scalar::I64, &[i(1), i(0)]),
        "деление на ноль",
    );
    crash_with(
        eval_op(Op::Rem, Scalar::I64, &[i(1), i(0)]),
        "деление на ноль",
    );
    // сдвиг ровно на ширину — авария; выдвинутые биты не проверяются; >> у знаковых арифметический
    crash_with(
        eval_op(Op::Shl, Scalar::U32, &[Value::Int(Scalar::U32, 1), i(32)]),
        "сдвиг на 32 при ширине 32",
    );
    crash_with(eval_op(Op::Shr, Scalar::I64, &[i(1), i(-1)]), "сдвиг на -1");
    assert_eq!(
        eval_op(
            Op::Shl,
            Scalar::U8,
            &[Value::Int(Scalar::U8, 0b1100_0001), i(2)]
        ),
        Ok(Value::Int(Scalar::U8, 0b0000_0100))
    );
    assert_eq!(eval_op(Op::Shr, Scalar::I64, &[i(-8), i(1)]), Ok(i(-4)));
    assert_eq!(
        eval_op(Op::Shr, Scalar::U8, &[Value::Int(Scalar::U8, 0x80), i(7)]),
        Ok(Value::Int(Scalar::U8, 1))
    );
}

// ───────── преобразования ─────────

const INTS: [Scalar; 8] = [
    Scalar::I8,
    Scalar::I16,
    Scalar::I32,
    Scalar::I64,
    Scalar::U8,
    Scalar::U16,
    Scalar::U32,
    Scalar::U64,
];

/// Помещается ли целое в тип — по `TryFrom` из Rust.
fn fits(to: Scalar, n: i128) -> bool {
    match to {
        Scalar::I8 => i8::try_from(n).is_ok(),
        Scalar::I16 => i16::try_from(n).is_ok(),
        Scalar::I32 => i32::try_from(n).is_ok(),
        Scalar::I64 => i64::try_from(n).is_ok(),
        Scalar::U8 => u8::try_from(n).is_ok(),
        Scalar::U16 => u16::try_from(n).is_ok(),
        Scalar::U32 => u32::try_from(n).is_ok(),
        Scalar::U64 => u64::try_from(n).is_ok(),
        _ => panic!("не целое"),
    }
}

fn int_values(r: &mut Rng) -> Vec<i128> {
    let mut v: Vec<i128> = Vec::new();
    for s in [
        i8::MIN as i128,
        i8::MAX as i128,
        u8::MAX as i128,
        i16::MIN as i128,
        i16::MAX as i128,
        u16::MAX as i128,
        i32::MIN as i128,
        i32::MAX as i128,
        u32::MAX as i128,
        i64::MIN as i128,
        i64::MAX as i128,
        u64::MAX as i128,
    ] {
        v.extend([s - 1, s, s + 1]);
    }
    v.extend([-1, 0, 1]);
    for _ in 0..200 {
        v.push(r.next() as i64 as i128);
        v.push(r.next() as i128);
        v.push((r.next() % 1000) as i128 - 500);
    }
    v
}

#[test]
fn integer_to_integer_checks_the_range() {
    let mut r = Rng(7);
    let values = int_values(&mut r);
    for from in INTS {
        for &n in values.iter().filter(|&&n| fits(from, n)) {
            for to in INTS {
                let expected = fits(to, n).then_some(Value::Int(to, n));
                let got = eval_conv(from, to, &Value::Int(from, n));
                same(
                    expected,
                    got,
                    &format!("conv.{}.{}({})", from.name(), to.name(), n),
                );
            }
        }
    }
}

/// Дробное в целое по десятичной записи отброшенной дробной части — независимо от сравнений
/// дробных, которыми пользуется интерпретатор.
fn trunc_oracle(x: f64, to: Scalar) -> Option<i128> {
    if !x.is_finite() {
        return None;
    }
    let n: i128 = format!("{:.0}", x.trunc()).parse().ok()?;
    fits(to, n).then_some(n)
}

fn float_values(r: &mut Rng) -> Vec<f64> {
    let mut v = vec![
        0.0,
        -0.0,
        0.5,
        -0.5,
        0.9999999999999999,
        -0.9999999999999999,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::MAX,
        f64::MIN,
        f64::MIN_POSITIVE,
        1e300,
        -1e300,
    ];
    for b in [7i32, 8, 15, 16, 31, 32, 63, 64] {
        let p = 2f64.powi(b);
        for x in [p, -p, p - 1.0, -p + 1.0, p + 1.0, -p - 1.0] {
            v.extend([x, x.next_up(), x.next_down(), x + 0.5, x - 0.5]);
        }
    }
    for _ in 0..2000 {
        let bits = r.next();
        v.push(f64::from_bits(bits));
        // значения в пределах 64-битных целых
        v.push((r.next() as i64 as f64) * 0.75);
    }
    v
}

#[test]
fn float_to_integer_truncates_and_checks_the_range() {
    let mut r = Rng(8);
    for x in float_values(&mut r) {
        for to in INTS {
            let expected = trunc_oracle(x, to).map(|n| Value::Int(to, n));
            same(
                expected.clone(),
                eval_conv(Scalar::F64, to, &Value::F64(x)),
                &format!("conv.f64.{}({:?})", to.name(), x),
            );
            let y = x as f32;
            let expected = trunc_oracle(y as f64, to).map(|n| Value::Int(to, n));
            same(
                expected,
                eval_conv(Scalar::F32, to, &Value::F32(y)),
                &format!("conv.f32.{}({:?})", to.name(), y),
            );
        }
    }
}

/// `r` — ближайшее к `n` из чисел вида f64, при равенстве — с чётной мантиссой.
fn nearest_f64(n: i128, r: f64) -> bool {
    let ri = r as i128;
    if r != ri as f64 || ri == n {
        return ri == n;
    }
    let (up, down) = (r.next_up() as i128, r.next_down() as i128);
    let (d, du, dd) = ((n - ri).abs(), (n - up).abs(), (n - down).abs());
    d <= du && d <= dd && (d < du && d < dd || r.to_bits() & 1 == 0)
}

fn nearest_f32(n: i128, r: f32) -> bool {
    let ri = r as i128;
    if r != ri as f32 || ri == n {
        return ri == n;
    }
    let (up, down) = (r.next_up() as i128, r.next_down() as i128);
    let (d, du, dd) = ((n - ri).abs(), (n - up).abs(), (n - down).abs());
    d <= du && d <= dd && (d < du && d < dd || r.to_bits() & 1 == 0)
}

#[test]
fn integer_to_float_rounds_to_nearest_even() {
    let mut r = Rng(9);
    let mut values = int_values(&mut r);
    for p in [24, 25, 53, 54, 63] {
        let x = 1i128 << p;
        values.extend([x - 1, x + 1, x + 3, -x - 1, -x - 3]);
    }
    // ловушка двойного округления: через f64 вышло бы 2^60, а ближайшее f32 — 2^60 + 2^37
    let trap = (1i128 << 60) + (1i128 << 36) + 1;
    values.extend([trap, -trap]);
    for from in INTS {
        for &n in values.iter().filter(|&&n| fits(from, n)) {
            match eval_conv(from, Scalar::F64, &Value::Int(from, n)) {
                Ok(Value::F64(x)) => assert!(nearest_f64(n, x), "{} → {:?}", n, x),
                other => panic!("{} в f64: {:?}", n, other),
            }
            match eval_conv(from, Scalar::F32, &Value::Int(from, n)) {
                Ok(Value::F32(x)) => assert!(nearest_f32(n, x), "{} → {:?}", n, x),
                other => panic!("{} в f32: {:?}", n, other),
            }
        }
    }
}

#[test]
fn f64_to_f32_crashes_only_on_finite_overflow() {
    let max = f32::MAX as f64;
    // ровно посередине между f32::MAX и 2^128 округление к чётному даёт бесконечность
    let tie = max + 2f64.powi(103);
    let cases: [(f64, Option<f32>); 10] = [
        (0.1, Some(0.1f32)),
        (max, Some(f32::MAX)),
        (tie.next_down(), Some(f32::MAX)),
        (tie, None),
        (-tie, None),
        (1e39, None),
        (1e-50, Some(0.0)),
        (f64::INFINITY, Some(f32::INFINITY)),
        (f64::NEG_INFINITY, Some(f32::NEG_INFINITY)),
        (-0.0, Some(-0.0f32)),
    ];
    for (x, expected) in cases {
        let got = eval_conv(Scalar::F64, Scalar::F32, &Value::F64(x));
        match (expected, &got) {
            (Some(e), Ok(Value::F32(g))) if e.to_bits() == g.to_bits() => {}
            (None, Err(Stop::Crash(m))) if m.contains("не помещается") => {}
            _ => panic!(
                "conv.f64.f32({:?}): ожидалось {:?}, вышло {:?}",
                x, expected, got
            ),
        }
    }
    match eval_conv(Scalar::F64, Scalar::F32, &Value::F64(f64::NAN)) {
        Ok(Value::F32(x)) if x.is_nan() => {}
        other => panic!("NaN в f32: {:?}", other),
    }
    assert_eq!(
        eval_conv(Scalar::F32, Scalar::F64, &Value::F32(0.1)),
        Ok(Value::F64(0.1f32 as f64))
    );
}

#[test]
fn characters_and_booleans_convert_as_decided() {
    let c = |n: i128| eval_conv(Scalar::U32, Scalar::Char, &Value::Int(Scalar::U32, n));
    assert_eq!(c(0x41), Ok(Value::Char('A')));
    assert_eq!(c(0x10FFFF), Ok(Value::Char('\u{10FFFF}')));
    crash_with(c(0xD800), "не символ Unicode");
    crash_with(c(0xDFFF), "не символ Unicode");
    crash_with(c(0x110000), "не символ Unicode");
    crash_with(
        eval_conv(Scalar::I64, Scalar::Char, &Value::Int(Scalar::I64, -1)),
        "не символ Unicode",
    );
    assert_eq!(
        eval_conv(Scalar::Char, Scalar::U8, &Value::Char('ÿ')),
        Ok(Value::Int(Scalar::U8, 255))
    );
    crash_with(
        eval_conv(Scalar::Char, Scalar::U8, &Value::Char('Ā')),
        "не помещается",
    );
    crash_with(
        eval_conv(Scalar::Char, Scalar::I16, &Value::Char('😀')),
        "не помещается",
    );
    assert_eq!(
        eval_conv(Scalar::Char, Scalar::U32, &Value::Char('😀')),
        Ok(Value::Int(Scalar::U32, 0x1F600))
    );
    invalid_with(
        eval_conv(Scalar::Bool, Scalar::U8, &Value::Bool(true)),
        "bool ни во что",
    );
    invalid_with(
        eval_conv(Scalar::U8, Scalar::Bool, &Value::Int(Scalar::U8, 1)),
        "bool ни во что",
    );
    invalid_with(
        eval_conv(Scalar::Char, Scalar::F64, &Value::Char('a')),
        "друг в друга",
    );
    invalid_with(
        eval_conv(Scalar::F64, Scalar::Char, &Value::F64(65.0)),
        "друг в друга",
    );
    // операнд не того типа, что указан в conv
    invalid_with(
        eval_conv(Scalar::I32, Scalar::I64, &Value::Int(Scalar::I64, 1)),
        "операнд не типа i32",
    );
}

// ───────── дробные ─────────

#[test]
fn float_arithmetic_follows_ieee_without_crashes() {
    let f = Value::F64;
    let op = |o: Op, a: f64, b: f64| eval_op(o, Scalar::F64, &[f(a), f(b)]);
    let is_nan = |r: Result<Value, Stop>| matches!(r, Ok(Value::F64(x)) if x.is_nan());
    assert_eq!(op(Op::Div, 1.0, 0.0), Ok(f(f64::INFINITY)));
    assert_eq!(op(Op::Div, -1.0, 0.0), Ok(f(f64::NEG_INFINITY)));
    assert!(is_nan(op(Op::Div, 0.0, 0.0)));
    assert_eq!(op(Op::Mul, f64::MAX, 2.0), Ok(f(f64::INFINITY)));
    assert!(is_nan(op(Op::Add, f64::INFINITY, f64::NEG_INFINITY)));
    // остаток как fmod: знак делимого, при нулевом делителе NaN
    assert_eq!(op(Op::Rem, -5.5, 2.0), Ok(f(-1.5)));
    assert_eq!(op(Op::Rem, 5.5, -2.0), Ok(f(1.5)));
    assert!(is_nan(op(Op::Rem, 5.0, 0.0)));
    assert!(is_nan(op(Op::Rem, f64::INFINITY, 3.0)));
    assert_eq!(op(Op::Rem, 3.0, f64::INFINITY), Ok(f(3.0)));
    match op(Op::Rem, -0.0, 1.0) {
        Ok(Value::F64(x)) => assert_eq!(x.to_bits(), (-0.0f64).to_bits()),
        other => panic!("{:?}", other),
    }
    // сравнения по IEEE 754
    let nan = f64::NAN;
    assert_eq!(op(Op::Eq, nan, nan), Ok(Value::Bool(false)));
    assert_eq!(op(Op::Ne, nan, nan), Ok(Value::Bool(true)));
    assert_eq!(op(Op::Lt, nan, 1.0), Ok(Value::Bool(false)));
    assert_eq!(op(Op::Ge, nan, nan), Ok(Value::Bool(false)));
    assert_eq!(op(Op::Eq, -0.0, 0.0), Ok(Value::Bool(true)));
    match eval_op(Op::Neg, Scalar::F64, &[f(0.0)]) {
        Ok(Value::F64(x)) => assert_eq!(x.to_bits(), (-0.0f64).to_bits()),
        other => panic!("{:?}", other),
    }
    // f32 считается в одинарной точности, а не в двойной
    assert_eq!(
        eval_op(
            Op::Add,
            Scalar::F32,
            &[Value::F32(16777216.0), Value::F32(1.0)]
        ),
        Ok(Value::F32(16777216.0))
    );
    invalid_with(
        eval_op(Op::Shl, Scalar::F64, &[f(1.0), f(1.0)]),
        "нет такой операции",
    );
}

#[test]
fn operations_exist_only_where_decided() {
    let b = Value::Bool;
    assert_eq!(
        eval_op(Op::Xor, Scalar::Bool, &[b(true), b(true)]),
        Ok(b(false))
    );
    assert_eq!(eval_op(Op::Not, Scalar::Bool, &[b(false)]), Ok(b(true)));
    assert_eq!(
        eval_op(Op::Ne, Scalar::Bool, &[b(true), b(false)]),
        Ok(b(true))
    );
    invalid_with(
        eval_op(Op::Lt, Scalar::Bool, &[b(false), b(true)]),
        "нет такой операции",
    );
    let c = Value::Char;
    assert_eq!(
        eval_op(Op::Lt, Scalar::Char, &[c('a'), c('я')]),
        Ok(b(true))
    );
    invalid_with(
        eval_op(Op::Add, Scalar::Char, &[c('a'), c('b')]),
        "нет такой операции",
    );
    invalid_with(
        eval_op(Op::Neg, Scalar::U8, &[Value::Int(Scalar::U8, 1)]),
        "нет такой операции",
    );
    invalid_with(
        eval_op(Op::Add, Scalar::I64, &[i64v(1), Value::Int(Scalar::I32, 1)]),
        "операнды не того типа",
    );
    invalid_with(
        eval_op(Op::Add, Scalar::I64, &[i64v(1)]),
        "берёт операндов: 2",
    );
}

// ───────── программы ─────────

/// Первый пример IR из `spec/ir-core.md` — функция gcd — исполняется так, как описан.
#[test]
fn the_gcd_example_from_the_spec_runs() {
    let path = format!("{}/../spec/ir-core.md", env!("CARGO_MANIFEST_DIR"));
    let doc = std::fs::read_to_string(&path).expect("не найден spec/ir-core.md");
    let start = doc.find("```ir\n").expect("в документе нет примера IR") + "```ir\n".len();
    let end = start + doc[start..].find("```").expect("пример не закрыт");
    let m = module(&doc[start..end]);
    for (a, b, g) in [
        (12u64, 18u64, 6u64),
        (18, 12, 6),
        (0, 5, 5),
        (7, 0, 7),
        (u64::MAX, u64::MAX - 1, 1),
        (1 << 63, 1 << 62, 1 << 62),
    ] {
        assert_eq!(
            call(&m, "gcd", vec![u64v(a), u64v(b)]),
            Ok(u64v(g)),
            "gcd({}, {})",
            a,
            b
        );
    }
}

const FLOW: &str = include_str!("ir/flow.ir");

#[test]
fn branches_and_loops() {
    let m = module(FLOW);
    assert_eq!(call(&m, "count_even", vec![i64v(10)]), Ok(i64v(5)));
    assert_eq!(call(&m, "count_even", vec![i64v(0)]), Ok(i64v(0)));
    assert_eq!(
        call(&m, "first_product", vec![i64v(12), i64v(10)]),
        Ok(i64v(206))
    );
    assert_eq!(
        call(&m, "first_product", vec![i64v(7), i64v(3)]),
        Ok(i64v(-1))
    );
    assert_eq!(call(&m, "classify", vec![Value::Char('a')]), Ok(i64v(1)));
    assert_eq!(call(&m, "classify", vec![Value::Char('я')]), Ok(i64v(2)));
    assert_eq!(call(&m, "classify", vec![Value::Char('b')]), Ok(i64v(0)));
    let i32v = |n: i32| Value::Int(Scalar::I32, n as i128);
    assert_eq!(call(&m, "sign", vec![i32v(0)]), Ok(i32v(0)));
    assert_eq!(call(&m, "sign", vec![i32v(-5)]), Ok(i32v(-1)));
    assert_eq!(call(&m, "sign", vec![i32v(i32::MAX)]), Ok(i32v(1)));
}

const DATA: &str = include_str!("ir/data.ir");

#[test]
fn records_variants_arrays_and_parameter_modes() {
    let m = module(DATA);
    assert_eq!(call(&m, "areas", vec![]), Ok(Value::F64(5.5)));
    assert_eq!(call(&m, "use_swap", vec![]), Ok(i64v(2)));
    assert_eq!(call(&m, "use_take", vec![]), Ok(i64v(3)));
    assert_eq!(call(&m, "use_refill", vec![]), Ok(i64v(74)));
    assert_eq!(call(&m, "use_bump", vec![]), Ok(i64v(11)));
    let point = |x: f64, y: f64| {
        Value::Struct(
            "Point".to_string(),
            vec![Some(Value::F64(x)), Some(Value::F64(y))],
        )
    };
    assert_eq!(
        call(&m, "mirror", vec![point(1.5, 2.0)]),
        Ok(point(-1.5, 2.0))
    );
    assert_eq!(call(&m, "fill_sum", vec![]), Ok(i64v(1020)));
    assert_eq!(call(&m, "grid", vec![]), Ok(i64v(33)));
    assert_eq!(call(&m, "tuples", vec![]), Ok(Value::Char('x')));
    assert_eq!(call(&m, "carry", vec![i64v(4)]), Ok(i64v(6)));
    assert_eq!(call(&m, "carry", vec![i64v(0)]), Ok(i64v(0)));
    assert_eq!(call(&m, "split", vec![Value::Bool(true)]), Ok(i64v(2)));
    assert_eq!(call(&m, "split", vec![Value::Bool(false)]), Ok(i64v(2)));
    assert_eq!(call(&m, "use_unwrap", vec![i64v(5)]), Ok(i64v(-5)));
    let rect = Value::Enum(
        "Shape".to_string(),
        1,
        vec![Some(Value::F64(2.5)), Some(Value::F64(1.0))],
    );
    let dot = Value::Enum("Shape".to_string(), 2, vec![]);
    assert_eq!(
        call(&m, "sum_width", vec![rect, i64v(3)]),
        Ok(Value::F64(7.5))
    );
    assert_eq!(
        call(&m, "sum_width", vec![dot, i64v(3)]),
        Ok(Value::F64(0.0))
    );
    assert_eq!(call(&m, "swap_ends", vec![]), Ok(i64v(31)));
    assert_eq!(call(&m, "use_swap_instr", vec![]), Ok(i64v(25)));
    assert_eq!(call(&m, "use_reverse", vec![]), Ok(i64v(321)));
    assert_eq!(call(&m, "swap_rest", vec![]), Ok(i64v(7)));
    let left = |n: i64| Value::Enum("Dir".to_string(), 0, vec![Some(i64v(n))]);
    let right = Value::Enum("Dir".to_string(), 1, vec![Some(i64v(1))]);
    assert_eq!(
        call(&m, "turn", vec![left(5), Value::Bool(false)]),
        Ok(i64v(5))
    );
    assert_eq!(
        call(&m, "turn", vec![left(5), Value::Bool(true)]),
        Ok(i64v(-1))
    );
    assert_eq!(
        call(&m, "turn", vec![right.clone(), Value::Bool(false)]),
        Ok(i64v(0))
    );
    assert_eq!(call(&m, "turn_by", vec![right, i64v(0)]), Ok(i64v(0)));
    assert_eq!(call(&m, "use_rebuild", vec![]), Ok(i64v(21)));
    assert_eq!(call(&m, "turn_by", vec![left(5), i64v(0)]), Ok(i64v(-1)));
    assert_eq!(call(&m, "turn_by", vec![left(5), i64v(1)]), Ok(i64v(5)));
    assert_eq!(call(&m, "turn_by", vec![left(5), i64v(2)]), Ok(i64v(-2)));
    assert_eq!(call(&m, "turn_by", vec![left(5), i64v(3)]), Ok(i64v(5)));
    let xs = Value::Array((1..=4).map(|n| Some(i64v(n))).collect());
    assert_eq!(call(&m, "at", vec![xs.clone(), i64v(3)]), Ok(i64v(4)));
    crash_with(
        call(&m, "at", vec![xs.clone(), i64v(4)]),
        "выход за границы: индекс 4, длина 4",
    );
    crash_with(call(&m, "at", vec![xs, i64v(-1)]), "индекс -1");
}

const ORDER: &str = include_str!("ir/order.ir");

#[test]
fn evaluation_order() {
    let m = module(ORDER);
    crash_with(call(&m, "rhs_first", vec![]), "правая часть");
    crash_with(
        call(&m, "bounds_at_write", vec![]),
        "выход за границы: индекс 5, длина 2",
    );
    assert_eq!(call(&m, "index_before_rhs", vec![]), Ok(i64v(109)));
    assert_eq!(call(&m, "left_to_right_ok", vec![]), Ok(Value::Unit));
}

const RUNNER: &str = include_str!("ir/runner.ir");

/// Тест, который вызывает неверную функцию: останавливается только он. В `runner.ir` его нет:
/// этот файл проверщик принимает целиком.
const RUNNER_BAD: &str = "
func lie() -> Never {
  return
}

test \"never возвращается\" {
  call lie()
}
";

#[test]
fn tests_run_one_by_one_within_limits() {
    let m = module(&format!("{}{}", RUNNER, RUNNER_BAD));
    let limits = Limits {
        steps: 10_000,
        depth: 50,
    };
    let results = interp::run_tests(&m, limits).expect("модуль исполняется");
    let names: Vec<&str> = results.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "проходит",
            "авария",
            "бюджет",
            "стек",
            "never",
            "три шага",
            "после",
            "never возвращается"
        ]
    );
    assert_eq!(results[0].stop, None);
    assert_eq!(results[1].stop, Some(Stop::Crash("бах".to_string())));
    assert_eq!(results[2].stop, Some(Stop::OutOfSteps));
    assert_eq!(
        results[3].stop,
        Some(Stop::Crash(
            "переполнение стека: глубина вызовов больше 50".to_string()
        ))
    );
    assert_eq!(results[4].stop, Some(Stop::Crash("отказ".to_string())));
    assert_eq!(results[5].stop, None);
    assert_eq!(results[6].stop, None);
    assert!(
        matches!(&results[7].stop, Some(Stop::InvalidIr(m)) if m.contains("return без значения"))
    );
    // три инструкции — три шага
    let exact = |steps| {
        let r = interp::run_tests(&m, Limits { steps, depth: 50 }).expect("модуль исполняется");
        r[5].stop.clone()
    };
    assert_eq!(exact(3), None);
    assert_eq!(exact(2), Some(Stop::OutOfSteps));
    // глубина по умолчанию — 1000 вызовов
    assert_eq!(call(&m, "depth", vec![i64v(999)]), Ok(i64v(0)));
    crash_with(
        call(&m, "depth", vec![i64v(1000)]),
        "переполнение стека: глубина вызовов больше 1000",
    );
}

// ───────── шаг 4: обобщения, интерфейсы, реализации ─────────

/// Программы шага 4 на IR, написанном вручную (`spec/core-interfaces.md`, раздел 8, часть 2):
/// обобщённые функции и типы, реализации и тела по умолчанию, собственные методы, простота по
/// реализации `Copy`, полиморфная рекурсия, сведённые `try` и `catch`, переменные требований.
const GENERICS: &str = include_str!("ir/generics.ir");

#[test]
fn generic_programs_run() {
    let m = module(GENERICS);
    let results = interp::run_tests(&m, Limits::default()).expect("модуль исполняется");
    assert_eq!(results.len(), 35);
    for r in &results {
        assert_eq!(r.stop, None, "тест «{}»", r.name);
    }
    // текст записан канонически
    assert_eq!(nulixc::ir_text::print(&m), GENERICS);
    // catch, чей блок кончается аварией
    assert_eq!(call(&m, "must", vec![i64v(4)]), Ok(i64v(4)));
    crash_with(call(&m, "must", vec![i64v(-1)]), "не разобрано");
    // отмена в каждом await: значение ждёт в поле, перемещённое — в переменной, остаток записи —
    // без забранной части, а у простого типа уничтожать нечего
    let tok = || Value::Struct("Tok".to_string(), vec![Some(i64v(1))]);
    let drops = [
        &["hold: drop x"][..],
        &["hold: drop w"],
        &["hold: drop v"],
        &["rest: drop u"],
        &["rest: drop u"],
        &["hold: drop w", "rest: drop u"],
        &["rest: drop u"],
    ];
    for (k, drops) in drops.iter().enumerate() {
        assert_eq!(
            cancelled(&m, "rest", vec![i64v(5), tok()], k as u64 + 1),
            Err(Stop::Cancelled(
                drops.iter().map(|d| d.to_string()).collect()
            )),
            "await №{}",
            k + 1
        );
    }
    let done = cancelled(&m, "rest", vec![i64v(5), tok()], 8);
    assert_eq!(done, Ok(i64v(5)));
}

/// Предел глубины поиска реализаций — 4096 уровней. Итог не зависит от того, что искали до
/// этого — другой тест или другая инструкция этого же.
#[test]
fn impl_search_depth_does_not_depend_on_order() {
    // I(k) у i64 требует I(k-1), и так до I0, которому нужна встроенная простота: k + 1 уровень
    let mut text =
        "ir 1\n\ninterface I0 { }\n\nimpl[T: std.Copy] I0 for T { }\n\nfunc at0[T: I0]() { }\n"
            .to_string();
    for k in 1..=4200 {
        text += &format!(
            "\ninterface I{0} {{ }}\n\nimpl[T: I{1}] I{0} for T {{ }}\n\nfunc at{0}[T: I{0}]() {{ }}\n",
            k,
            k - 1
        );
    }
    // вход в кортеж внутри поиска — тоже уровень
    let (one, pair) = ("i64", "(i64, i64)");
    let tests: [(&[(usize, &str)], bool); 8] = [
        (&[(4095, one)], false),
        (&[(4096, one)], true),
        (&[(2000, one), (4095, one)], false),
        (&[(2000, one), (4096, one)], true),
        (&[(4095, one), (4200, one)], true),
        (&[(4094, pair)], false),
        (&[(4095, pair)], true),
        (&[(2000, pair), (4095, pair)], true),
    ];
    for (i, (calls, _)) in tests.iter().enumerate() {
        text += &format!("\ntest \"{}\" {{\n", i);
        for (k, ty) in *calls {
            text += &format!("  call at{}[{}]()\n", k, ty);
        }
        text += "}\n";
    }
    let r = interp::run_tests(&module(&text), Limits::default()).expect("модуль исполняется");
    for (r, (calls, deep)) in r.iter().zip(tests) {
        match &r.stop {
            None => assert!(!deep, "{:?}", calls),
            Some(Stop::Limit(m)) if m.contains("глубже 4096 уровней") => {
                assert!(deep, "{:?}", calls)
            }
            r => panic!("{:?}: {:?}", calls, r),
        }
    }
}

/// Поиск, который растёт без конца, исчерпывает бюджет.
#[test]
fn growing_impl_search_runs_out_of_steps() {
    let m = module(
        "ir 1

struct Wrap[T] { inner: T }

interface I[X] { }

impl[X, T: I[Wrap[X]]] I[X] for T { }

func f[T: I[i64]]() { }

test \"t\" {
  call f[i64]()
}
",
    );
    let limits = Limits {
        steps: 100_000,
        depth: 1000,
    };
    let r = interp::run_tests(&m, limits).expect("модуль исполняется");
    assert_eq!(r[0].stop, Some(Stop::OutOfSteps));
}

/// Полиморфная рекурсия с ограничением глубже 128 уровней: проверка тела — один уровень, и
/// поиск для выросшего типа её не отвергает — ни при вызове, ни при отмене. Вложенный тип
/// с ограничениями проверяется один раз, и время остаётся квадратичным.
#[test]
fn bounded_polymorphic_recursion_is_deep() {
    let m = module(
        "ir 1

struct S[T: std.Eq] { x: T }

impl[T: std.Eq] std.Eq for S[T] {
  func eq(self: S[T], other: S[T]) -> bool {
    return const true
  }
}

func copies[T: std.Copy](x: T, n: i64) -> i64 uses (crash) {
  t0: bool = eq.i64(copy n, const 0)
  if t0 {
    return const 0
  } else {
    o: std.Option[T] = make std.Option[T].Some(copy x)
    m: i64 = sub.i64(copy n, const 1)
    r: i64 = call copies[std.Option[T]](copy o, copy m)
    s: i64 = add.i64(copy r, const 1)
    return copy s
  }
}

func bounds[T: std.Eq](n: i64) -> i64 uses (crash) {
  t0: bool = eq.i64(copy n, const 0)
  if t0 {
    return const 0
  } else {
    m: i64 = sub.i64(copy n, const 1)
    r: i64 = call bounds[S[T]](copy m)
    s: i64 = add.i64(copy r, const 1)
    return copy s
  }
}

struct D[T] { o: std.Option[std.Option[T]] }

impl[T: std.Copy] std.Copy for D[T] { }

func fields[T: std.Copy](n: i64) -> i64 uses (crash) {
  t0: bool = eq.i64(copy n, const 0)
  if t0 {
    return const 0
  } else {
    m: i64 = sub.i64(copy n, const 1)
    r: i64 = call fields[D[T]](copy m)
    s: i64 = add.i64(copy r, const 1)
    return copy s
  }
}

func tick() uses (suspend) { }

func waits[T](x: T take, n: i64) uses (crash, suspend) {
  t0: bool = eq.i64(copy n, const 0)
  if t0 {
    await call tick()
    drop x
  } else {
    o: std.Option[T] = make std.Option[T].Some(move x)
    m: i64 = sub.i64(copy n, const 1)
    call waits[std.Option[T]](move o, copy m)
  }
}

func entry(which: i64) -> i64 uses (crash, suspend) {
  a: bool = eq.i64(copy which, const 0)
  if a {
    r: i64 = call copies[i64](const 7, const 400)
    return copy r
  } else { }
  b: bool = eq.i64(copy which, const 1)
  if b {
    r: i64 = call bounds[i64](const 400)
    return copy r
  } else { }
  c: bool = eq.i64(copy which, const 2)
  if c {
    r: i64 = call fields[i64](const 400)
    return copy r
  } else { }
  call waits[i64](const 7, const 200)
  return const 0
}
",
    );
    assert_eq!(call(&m, "entry", vec![i64v(0)]), Ok(i64v(400)));
    assert_eq!(call(&m, "entry", vec![i64v(1)]), Ok(i64v(400)));
    // у D на уровень типа несколько уровней поиска: ещё и поле
    assert_eq!(call(&m, "entry", vec![i64v(2)]), Ok(i64v(400)));
    assert_eq!(call(&m, "entry", vec![i64v(3)]), Ok(i64v(0)));
    match cancelled(&m, "entry", vec![i64v(3)], 1) {
        Err(Stop::Cancelled(_)) => {}
        r => panic!("{:?}", r),
    }
}

/// Узлы проверенного типа, у параметров которого есть ограничения, — тоже шаги.
#[test]
fn checked_types_cost_steps() {
    const WIDTH: u64 = 5000;
    let m = module(&format!(
        "ir 1\n\nstruct B[T: std.Copy] {{ x: T }}\n\ntest \"t\" {{\n  local x: B[({})]\n}}\n",
        vec!["u8"; WIDTH as usize].join(", ")
    ));
    let stop = |steps| {
        let limits = Limits { steps, depth: 10 };
        interp::run_tests(&m, limits).unwrap()[0].stop.clone()
    };
    assert_eq!(stop(WIDTH), Some(Stop::OutOfSteps));
    assert_eq!(stop(WIDTH + 100), None);
}

/// Поиск реализаций идёт поверх кадров вызовов, и стек на него — сверх обычного.
#[test]
fn generic_programs_get_stack_for_the_search() {
    let stack = |text: &str| {
        let limits = Limits {
            steps: 0,
            depth: 5000,
        };
        interp::stack_for(&module(text), &limits)
    };
    let extra = stack("ir 1\n\nfunc f[T]() {\n}\n") - stack("ir 1\n\nfunc f() {\n}\n");
    // 4096 уровней; уровень стоит около 6 КБ в выпускной сборке и 18 КБ в отладочной
    let level = if cfg!(debug_assertions) { 17 } else { 6 };
    assert!(extra >= 4096 * level * 1024, "{}", extra);
}

/// Искомое поиска хранится, и его узлы — шаги: много поисков с большим типом исчерпывают бюджет.
#[test]
fn searched_types_cost_steps() {
    let big = vec!["i64"; 200].join(", ");
    let ty = (0..5).fold(format!("Z[({})]", big), |t, _| format!("W[{}]", t));
    let m = module(&format!(
        "ir 1

struct W[T] {{ x: std.Option[T] }}

struct Z[T] {{ x: std.Option[T] }}

interface I[X] {{ }}

impl[X, T: I[(X, i64)] and I[(i64, X)]] I[X] for W[T] {{ }}

impl[X, T] I[X] for Z[T] {{ }}

func f[T: I[bool]]() {{ }}

test \"t\" {{
  call f[{}]()
}}
",
        ty
    ));
    // 63 разных поиска; тип в каждом — больше 200 узлов, а аргументы интерфейса — до 11
    let run = |steps| {
        interp::run_tests(&m, Limits { steps, depth: 1000 }).expect("исполняется")[0]
            .stop
            .clone()
    };
    // каждое искомое — трижды: столько его копий живёт, пока итог запомнен
    assert_eq!(run(35_000), Some(Stop::OutOfSteps));
    assert_eq!(run(45_000), None);
}

/// Типы полей, которые `make` и путь строят подстановкой, — тоже шаги.
#[test]
fn field_types_cost_steps() {
    let ts = vec!["T"; 200].join(", ");
    let big = vec!["i64"; 200].join(", ");
    let m = module(&format!(
        "ir 1

struct Fan[T] {{ o: std.Option[({ts})] }}

test \"t\" {{
  n: std.Option[({ts2})] = make std.Option[({ts2})].None
  f: Fan[({big})] = make Fan[({big})](o: move n)
  drop f
}}
",
        ts = ts,
        ts2 = vec![format!("({})", big); 200].join(", "),
        big = big
    ));
    let run = |steps| {
        interp::run_tests(&m, Limits { steps, depth: 1000 }).expect("исполняется")[0]
            .stop
            .clone()
    };
    assert_eq!(run(30_000), Some(Stop::OutOfSteps));
    assert_eq!(run(100_000), None);
}

/// Полиморфная рекурсия растит тип с каждым вызовом, а обход типа рекурсивный: на 4097-м уровне
/// вложенности — предел интерпретатора, а не переполнение его стека.
#[test]
fn types_built_at_run_time_are_at_most_4096_levels_deep() {
    let nest = |k: usize, t: &str| format!("{}{}{}", "W[".repeat(k), t, "]".repeat(k));
    let run = |by: usize, from: usize, calls: usize| {
        let m = module(&format!(
            "ir 1

struct W[T] {{ x: T }}

func f[T](n: i64) uses (crash) {{
  c: bool = le.i64(copy n, const 0)
  if c {{
    a: std.Option[T] = make std.Option[T].None
    drop a
    return
  }} else {{ }} [held:]
  m: i64 = sub.i64(copy n, const 1)
  call f[{}](copy m)
}}

func go() uses (crash) {{
  call f[{}](const {})
}}
",
            nest(by, "T"),
            nest(from, "i64"),
            calls
        ));
        nulixc::verify::verify(&m).expect("проверщик принимает");
        call(&m, "go", vec![])
    };
    // `Option` — тоже уровень: 8 * 511 + 6 + 2
    assert_eq!(run(8, 6, 511), Ok(Value::Unit));
    for (by, from, calls) in [(8, 7, 511), (100, 0, 900)] {
        match run(by, from, calls) {
            Err(Stop::Limit(m)) => {
                assert_eq!(m, "подстановка строит тип глубже 4096 уровней")
            }
            r => panic!("{} {} {}: {:?}", by, from, calls, r),
        }
    }
}

/// Типы, которые строит поиск реализаций, — тоже шаги, а их размер ограничен и без бюджета.
#[test]
fn types_built_by_impl_search_are_bounded() {
    let chain = |k: usize| {
        let mut text = "ir 1\n\nstruct N0[T] { o: std.Option[T] }\n\nimpl[T: std.Copy] std.Copy for N0[T] { }\n".to_string();
        for i in 1..=k {
            text += &format!("\nstruct N{0}[T] {{ y: N{1}[(T, T)] }}\n\nimpl[T: std.Copy] std.Copy for N{0}[T] {{ }}\n", i, i - 1);
        }
        text += &format!("\ntest \"t\" {{\n  a: std.Option[N{0}[i64]] = make std.Option[N{0}[i64]].None\n  b: std.Option[N{0}[i64]] = copy a\n}}\n", k);
        module(&text)
    };
    // шаги поиска у каждого теста свои: второй такой же тест не дешевле первого
    let body = ["i64", "u8"].map(|t| {
        format!(
            "  a_{t}: std.Option[N6[{t}]] = make std.Option[N6[{t}]].None\n  b_{t}: std.Option[N6[{t}]] = copy a_{t}\n"
        )
    });
    let test = |name: &str| format!("\ntest \"{}\" {{\n{}}}\n", name, body.concat());
    let mut decls = chain(6);
    decls.decls.pop();
    let text = nulixc::ir_text::print(&decls) + &test("a") + &test("b");
    let twice = module(&text);
    for steps in (0..3000).step_by(20) {
        let r = interp::run_tests(&twice, Limits { steps, depth: 1000 }).expect("исполняется");
        assert_eq!(r[0].stop, r[1].stop, "бюджет {}", steps);
    }
    let run = |k: usize, steps: u64| {
        let limits = Limits { steps, depth: 1000 };
        interp::run_tests(&chain(k), limits).expect("модуль исполняется")[0]
            .stop
            .clone()
    };
    assert_eq!(run(8, 10_000), None);
    assert_eq!(run(20, 10_000), Some(Stop::OutOfSteps));
    match run(30, u64::MAX) {
        Some(Stop::Limit(m)) => assert!(m.contains("больше 1048576 узлов"), "{}", m),
        r => panic!("{:?}", r),
    }
}

/// Подстановка строит типы, и каждый узел построенного типа — шаг бюджета: тип, который
/// удваивается с каждым уровнем полиморфной рекурсии, исчерпывает бюджет, а не память.
#[test]
fn types_built_by_substitution_cost_steps() {
    let m = module(
        "ir 1

func dbl[T](n: i64) uses (crash) {
  t0: bool = eq.i64(copy n, const 0)
  if t0 {
    return
  } else {
    m: i64 = sub.i64(copy n, const 1)
    call dbl[(T, T)](copy m)
  }
}

test \"десять уровней\" {
  call dbl[i64](const 10)
}

test \"сто уровней\" {
  call dbl[i64](const 100)
}
",
    );
    let limits = Limits {
        steps: 100_000,
        depth: 1000,
    };
    let r = interp::run_tests(&m, limits).expect("модуль исполняется");
    assert_eq!(r[0].stop, None);
    assert_eq!(r[1].stop, Some(Stop::OutOfSteps));
}

/// Отмена в `await` внутри обобщённой функции: значение типа параметра уничтожается по его
/// подставленному типу, как любое другое.
#[test]
fn cancellation_destroys_generic_values() {
    let m = module(
        "ir 1

struct Pair[T] { a: T, b: T }

struct Tok { id: i64 }

func tick() uses (suspend) { }

func hold[T](x: T take) uses (suspend) {
  await call tick()
  drop x
}

func entry() uses (suspend) {
  t: Tok = make Tok(id: const 1)
  u: Tok = make Tok(id: const 2)
  p: Pair[Tok] = make Pair[Tok](a: move t, b: move u)
  await call hold[Pair[Tok]](move p)
}

struct Wrap[T] { inner: T }

func two[T](x: T take, y0: T take) uses (suspend) {
  await call tick()
  y: Wrap[T] = make Wrap[T](inner: move y0)
  await call tick()
  drop y
  drop x
}

func entry2() uses (suspend) {
  t: Tok = make Tok(id: const 1)
  u: Tok = make Tok(id: const 2)
  call two[Tok](move t, move u)
}

interface Waiter {
  func wait_on(self: Self take) uses (suspend)
}

impl Waiter for Tok {
  func wait_on(self: Tok take) uses (suspend) {
    await call tick()
    drop self
  }
}

impl Tok {
  func park(self: Tok take) uses (suspend) {
    await call tick()
    drop self
  }
}

func entry3() uses (suspend) {
  t: Tok = make Tok(id: const 1)
  call (Tok as Waiter).wait_on(move t)
  u: Tok = make Tok(id: const 2)
  call (Tok).park(move u)
}
",
    );
    let log = |items: &[&str]| {
        Err(Stop::Cancelled(
            items.iter().map(|s| s.to_string()).collect(),
        ))
    };
    for at in [1, 2] {
        assert_eq!(
            cancelled(&m, "entry", vec![], at),
            log(&["hold: drop x"]),
            "отмена на await №{}",
            at
        );
    }
    assert_eq!(call(&m, "entry", vec![]), Ok(Value::Unit));
    // между первым и вторым await значение перешло из y0 в y
    assert_eq!(
        cancelled(&m, "entry2", vec![], 1),
        log(&["two: drop y0", "two: drop x"])
    );
    assert_eq!(
        cancelled(&m, "entry2", vec![], 2),
        log(&["two: drop y", "two: drop x"])
    );
    assert_eq!(call(&m, "entry2", vec![]), Ok(Value::Unit));
    // метод в перечне назван типом и методом
    assert_eq!(
        cancelled(&m, "entry3", vec![], 1),
        log(&["(Tok as Waiter).wait_on: drop self"])
    );
    assert_eq!(
        cancelled(&m, "entry3", vec![], 2),
        log(&["(Tok).park: drop self"])
    );
    assert_eq!(call(&m, "entry3", vec![]), Ok(Value::Unit));
}

/// Проверщик судит о `W[T]` при неизвестном `T`: он не простой. Отмена впервые спрашивает о
/// `W[A]`, и ответа нет — поиск требует сам себя. Значение уничтожается, а принятая программа не
/// оказывается неверной.
#[test]
fn cancellation_destroys_a_value_whose_simplicity_has_no_answer() {
    let m = module(
        "ir 1

struct W[T] { x: T }

struct A { x: i64 }

impl std.Copy for A { }

interface Rel[U]: std.Copy { }

impl[T: Rel[W[T]]] std.Copy for W[T] { }

impl[U: std.Copy] Rel[U] for A { }

func tick() uses (suspend) { }

func hold[T](a: T take) uses (suspend) {
  w: W[T] = make W[T](x: move a)
  await call tick()
  drop w
}

func entry() uses (suspend) {
  a: A = make A(x: const 1)
  await call hold[A](copy a)
}
",
    );
    nulixc::verify::verify(&m).expect("проверщик принимает");
    assert_eq!(call(&m, "entry", vec![]), Ok(Value::Unit));
    assert_eq!(
        cancelled(&m, "entry", vec![], 2),
        Err(Stop::Cancelled(vec!["hold: drop w".to_string()]))
    );
}

/// Встроенные `eq` и `cmp` кортежей и массивов — по элементам, до первого различия: итог тот же,
/// что у таких же значений в Rust.
#[test]
fn tuples_and_arrays_compare_by_elements() {
    let m = module(
        "ir 1

func order(a: (u8, Array[(i64, char), 2]), b: (u8, Array[(i64, char), 2])) -> i64 {
  o: std.Order = call ((u8, Array[(i64, char), 2]) as std.Ord).cmp(copy a, copy b)
  switch o {
    case Less {
      return const -1
    }
    case Equal {
      return const 0
    }
    case Greater {
      return const 1
    }
  }
}

func same(a: (u8, Array[(i64, char), 2]), b: (u8, Array[(i64, char), 2])) -> bool {
  t: bool = call ((u8, Array[(i64, char), 2]) as std.Eq).eq(copy a, copy b)
  return copy t
}

func empty() -> bool {
  a: Array[(i64, i64), 0] = array()
  t: bool = call (Array[(i64, i64), 0] as std.Eq).eq(copy a, copy a)
  return copy t
}
",
    );
    nulixc::verify::verify(&m).expect("проверщик принимает");
    type T = (u8, [(i64, char); 2]);
    let value = |x: &T| {
        let cell = |c: &(i64, char)| Value::Tuple(vec![Some(i64v(c.0)), Some(Value::Char(c.1))]);
        let array = Value::Array(x.1.iter().map(|c| Some(cell(c))).collect());
        Value::Tuple(vec![Some(Value::Int(Scalar::U8, x.0 as i128)), Some(array)])
    };
    let mut all: Vec<T> = Vec::new();
    for k in 0..64 {
        let bit = |n: u32| k >> n & 1;
        let ch = |n: u32| if bit(n) == 0 { 'a' } else { 'я' };
        let cells = [(bit(1) as i64 - 1, ch(2)), (bit(3) as i64, ch(4))];
        all.push((bit(0) as u8 + 100 * bit(5) as u8, cells));
    }
    for a in &all {
        for b in &all {
            let args = || vec![value(a), value(b)];
            let order = a.cmp(b) as i64;
            assert_eq!(call(&m, "order", args()), Ok(i64v(order)), "{a:?} и {b:?}");
            let same = Ok(Value::Bool(a == b));
            assert_eq!(call(&m, "same", args()), same, "{a:?} и {b:?}");
        }
    }
    assert_eq!(call(&m, "empty", vec![]), Ok(Value::Bool(true)));
}

/// Элементы сравнивает их реализация: после первого различия она не вызывается, а её авария и
/// отмена — как у обычного вызова. Каждый элемент — шаг бюджета.
#[test]
fn comparison_calls_the_elements_implementation() {
    let m = module(
        "ir 1

struct P { x: i64 }

impl std.Eq for P {
  func eq(self: P, other: P) -> bool uses (crash) {
    t0: bool = eq.i64(copy self.x, const 13)
    if t0 {
      crash \"тринадцать\"
    } else { } [held:]
    t1: bool = eq.i64(copy self.x, copy other.x)
    return copy t1
  }
}

func pairs(a: i64, x: i64, b: i64, y: i64) -> bool uses (crash) {
  p: P = make P(x: copy x)
  l: (i64, P) = tuple(copy a, move p)
  q: P = make P(x: copy y)
  r: (i64, P) = tuple(copy b, move q)
  t: bool = call ((i64, P) as std.Eq).eq(borrow l, borrow r)
  drop r
  drop l
  return copy t
}

func waits() -> bool uses (crash) {
  p: P = make P(x: const 1)
  l: (i64, P) = tuple(const 1, move p)
  t: bool = await call ((i64, P) as std.Eq).eq(borrow l, borrow l)
  drop l
  return copy t
}

func long(a: Array[u8, 1000]) -> bool {
  t: bool = call (Array[u8, 1000] as std.Eq).eq(copy a, copy a)
  return copy t
}
",
    );
    nulixc::verify::verify(&m).expect("проверщик принимает");
    let pairs = |a, x, b, y| call(&m, "pairs", vec![i64v(a), i64v(x), i64v(b), i64v(y)]);
    assert_eq!(pairs(1, 2, 1, 2), Ok(Value::Bool(true)));
    assert_eq!(pairs(1, 2, 1, 3), Ok(Value::Bool(false)));
    assert_eq!(pairs(1, 13, 2, 13), Ok(Value::Bool(false)));
    crash_with(pairs(1, 13, 1, 2), "тринадцать");
    assert_eq!(call(&m, "waits", vec![]), Ok(Value::Bool(true)));
    assert_eq!(
        cancelled(&m, "waits", vec![], 1),
        Err(Stop::Cancelled(vec!["waits: drop l".to_string()]))
    );
    let row = Value::Array(vec![Some(Value::Int(Scalar::U8, 7)); 1000]);
    let long = |steps| {
        let limits = Limits { steps, depth: 1000 };
        interp::call(&m, "long", vec![row.clone()], limits)
    };
    assert_eq!(long(1000), Err(Stop::OutOfSteps));
    assert_eq!(long(10_000), Ok(Value::Bool(true)));
}

/// Поиск, в котором тип удваивается с каждым уровнем, кончается пределом размера, а не памятью:
/// ни бюджета шагов, ни проверщика, который такой модуль отвергает, здесь нет.
#[test]
fn doubling_types_reach_the_size_limit() {
    let cases = [
        "interface I[X] { }\n\nimpl[X, T: I[(X, X)]] I[X] for T { }\n\nfunc f[T: I[i64]]() { }\n\nfunc go() {\n  call f[i64]()\n}\n",
        "struct L[T] { n: std.Option[L[(T, T)]] }\n\nimpl[T: std.Copy] std.Copy for L[T] { }\n\nfunc go() {\n  a: std.Option[L[i64]] = make std.Option[L[i64]].None\n  b: std.Option[L[i64]] = copy a\n}\n",
    ];
    for text in cases {
        let m = module(&format!("ir 1\n\n{}", text));
        let limits = Limits {
            steps: u64::MAX,
            depth: 1000,
        };
        match interp::call(&m, "go", vec![], limits) {
            Err(Stop::Limit(e)) => assert!(e.contains("больше 1048576 узлов"), "{}", e),
            r => panic!("{:?}\n{}", r, text),
        }
        let e = nulixc::verify::verify(&m).expect_err("проверщик отвергает");
        let known = ["(E0275)", "содержит сам себя без косвенности"];
        assert!(known.iter().any(|k| e.message.contains(k)), "{}", e.message);
    }
}

/// Требуемый интерфейс бывает реализован через тот, что его требует: поиск этим не зацикливается,
/// а чего у типа нет — находится.
#[test]
fn required_interfaces_may_be_proved_by_the_one_that_requires_them() {
    let text = |copy: &str| {
        format!(
            "ir 1

struct P {{ x: i64 }}
{copy}
interface Partial: std.Copy {{
  func part(self: Self) -> i64 without (crash)
}}

interface Complete: Partial {{
  func whole(self: Self) -> i64 without (crash)
}}

impl[T: Complete] Partial for T {{
  func part(self: T) -> i64 {{
    t: i64 = call (T as Complete).whole(copy self)
    return copy t
  }}
}}

impl Complete for P {{
  func whole(self: P) -> i64 {{
    return copy self.x
  }}
}}

func twice[T: Complete](x: T) -> (i64, i64) {{
  a: T = copy x
  b: i64 = call (T as Partial).part(copy a)
  c: i64 = call (T as Complete).whole(copy a)
  t: (i64, i64) = tuple(copy b, copy c)
  return copy t
}}

func go() -> (i64, i64) {{
  p: P = make P(x: const 7)
  t: (i64, i64) = call twice[P](borrow p)
  drop p
  return copy t
}}
"
        )
    };
    let m = module(&text("\nimpl std.Copy for P { }\n"));
    nulixc::verify::verify(&m).expect("проверщик принимает");
    let both = Value::Tuple(vec![Some(i64v(7)), Some(i64v(7))]);
    assert_eq!(call(&m, "go", vec![]), Ok(both));
    let m = module(&text(""));
    invalid_with(
        call(&m, "go", vec![]),
        "P не реализует std.Copy, а его требует Partial (E0277)",
    );
    let e = nulixc::verify::verify(&m).expect_err("проверщик отвергает");
    assert_eq!(e.at, "реализация Complete для P");
    assert!(
        e.message
            .contains("P не реализует std.Copy, а его требует Complete (E0277)"),
        "{}",
        e.message
    );
}

/// Проверяется то, о чём спросила сама программа, а не всё, что поиск нашёл по дороге: у верной
/// программы такая цепочка бывает без конца. И неважно, что нашлось раньше.
#[test]
fn only_what_the_program_asks_about_is_checked() {
    // `u8: P[i64]` требует `Q[W[i64]]`, он — `P[W[i64]]`, а тот потребовал бы `Q[W[W[i64]]]` …
    let m = module(
        "ir 1

struct W[T] { x: T }

interface Q[X] {
  func q(self: Self) -> i64 without (crash)
}

interface P[X]: Q[W[X]] {
  func p(self: Self) -> i64 without (crash)
}

impl[X, T] P[X] for T {
  func p(self: T) -> i64 {
    return const 1
  }
}

impl[X, T: P[X]] Q[X] for T {
  func q(self: T) -> i64 {
    a: i64 = call (T as P[X]).p(borrow self)
    return copy a
  }
}

func both[X, T: P[X]](x: T) -> i64 uses (crash) {
  a: i64 = call (T as P[X]).p(borrow x)
  b: i64 = call (T as Q[W[X]]).q(borrow x)
  c: i64 = add.i64(copy a, copy b)
  return copy c
}

func go() -> i64 uses (crash) {
  x: u8 = const 0
  a: i64 = call both[i64, u8](borrow x)
  return copy a
}
",
    );
    nulixc::verify::verify(&m).expect("проверщик принимает");
    let limits = Limits {
        steps: 200,
        depth: 1000,
    };
    assert_eq!(interp::call(&m, "go", vec![], limits), Ok(i64v(2)));

    // реализации Low для P и простоты B[…] неверны, но первая найдена по дороге
    let m = module(
        "ir 1

struct P { x: i64 }

struct W[T] { x: T }

struct B[T] { x: T, p: P }

interface Low: std.Copy { }

interface J { }

impl Low for P { }

impl[T: Low] J for W[T] { }

impl[T: std.Copy] std.Copy for W[T] { }

impl[T: std.Copy] std.Copy for B[T] { }

func low[T: Low]() { }

func j[T: J]() { }

func simple[T: std.Copy]() { }

test \"по дороге\" {
  call j[W[P]]()
}

test \"спрошено\" {
  call low[P]()
}

test \"спрошено после\" {
  call j[W[P]]()
  call low[P]()
}

test \"поле поля\" {
  call simple[W[B[i64]]]()
}
",
    );
    let stops = interp::run_tests(&m, Limits::default()).expect("исполняется");
    let stop = |k: usize| format!("{:?}", stops[k].stop);
    assert_eq!(stop(0), "None");
    for k in [1, 2] {
        let why = "P не реализует std.Copy, а его требует Low (E0277)";
        assert!(stop(k).contains(why), "{}", stop(k));
    }
    let why = "поле p типа P не простое (E0204)";
    assert!(stop(3).contains(why), "{}", stop(3));
}

/// Требуемые интерфейсы проверяются по одному, а не вглубь: цепочка из них не занимает стек.
#[test]
fn a_long_chain_of_required_interfaces_takes_no_stack() {
    const LONG: usize = 20_000;
    let mut text = "ir 1\n\ninterface C0 { }\n\nimpl[T] C0 for T { }\n".to_string();
    for k in 1..LONG {
        text += &format!(
            "\ninterface C{0}: C{1} {{ }}\n\nimpl[T] C{0} for T {{ }}\n",
            k,
            k - 1
        );
    }
    text += &format!(
        "\nfunc f[T: C{}]() {{ }}\n\nfunc go() {{\n  call f[i64]()\n}}\n",
        LONG - 1
    );
    let limits = Limits {
        steps: 1_000_000,
        depth: 2,
    };
    let done = interp::call(&module(&text), "go", vec![], limits);
    assert_eq!(done, Ok(Value::Unit));
}

/// Граница требований у ограничения — часть ограничения: аргумент, методам которого нужно больше,
/// не подходит, как и тип, который интерфейса не реализует. Проверщик в модуль с такой ошибкой
/// не пропустит, а интерпретатор смотрит сам.
#[test]
fn limits_of_bounds_are_checked() {
    let base = "
struct Log { n: i64 }

impl std.Eq for Log {
  func eq(self: Log, other: Log) -> bool uses (fs) {
    return const true
  }
}

struct Pair[T] { a: T, b: T }

impl[T: std.Eq] std.Eq for Pair[T] {
  func eq(self: Pair[T], other: Pair[T]) -> bool uses ((T as std.Eq).eq, crash) {
    return const true
  }
}

struct Node[T] { x: T }

impl[T: std.Eq] std.Eq for Node[T] {
  func eq(self: Node[T], other: Node[T]) -> bool uses ((Node[T] as std.Eq).eq, (T as std.Eq).eq) {
    return const true
  }
}

func calm[T: std.Eq uses ()]() { }

func known[T: std.Eq uses (E, crash), uses E]() { }

func either[T: std.Eq uses (E, F), uses E, uses F]() { }

func than[T: std.Eq uses ((U as std.Eq).eq), U: std.Eq]() { }

struct Only[T: std.Eq uses (crash)] { x: T }

interface Mark: std.Eq uses (crash) {
  func mark(self: Self)
}

impl[T: std.Eq] Mark for Pair[T] {
  func mark(self: Pair[T]) { }
}

interface Same { }

impl[T: std.Eq uses (crash)] Same for Array[T, 2] { }

func same[T: Same]() { }

interface Own {
  func own(self: Self) uses (net, (Self as std.Eq).eq) { }
}

impl[T: std.Eq] Own for Pair[T] { }

func owned[T: Own uses (net, crash)]() { }

test \"t\" {
  call calm[(i64, bool)]()
  call known[Log, uses (fs)]()
  call known[Pair[Log], uses (fs)]()
  call known[Node[Log], uses (fs)]()
  call either[Log, uses (net), uses (fs)]()
  call than[Pair[u8], Pair[i64]]()
  call than[Node[Log], Node[Node[Log]]]()
  call than[(Log, Log), Array[Log, 3]]()
  call than[(Log, Log), Node[Node[Node[Node[Node[Node[Node[Node[Node[Node[Node[Node[Log]]]]]]]]]]]]]()
  local o: Only[Pair[i64]]
  call same[Array[Pair[i64], 2]]()
  call owned[Pair[i64]]()
}
";
    let run = |text: &str| {
        let m = module(&format!("ir 1\n{}", text));
        interp::run_tests(&m, Limits::default()).expect("модуль исполняется")[0]
            .stop
            .clone()
    };
    assert_eq!(run(base), None);
    for (from, to, why) in [
        (
            "calm[(i64, bool)]",
            "calm[(i64, Pair[bool])]",
            "функция calm[(i64, Pair[bool])]: ограничение T: ((i64, Pair[bool]) as std.Eq).eq требует crash, а граница — uses ()",
        ),
        (
            "known[Log, uses (fs)]",
            "known[Log, uses (net)]",
            "ограничение T: (Log as std.Eq).eq требует fs, а граница — uses (net, crash)",
        ),
        (
            "than[(Log, Log), Array[Log, 3]]",
            "than[(Log, Log), Array[i64, 3]]",
            "ограничение T: ((Log, Log) as std.Eq).eq требует fs, а граница — uses ((Array[i64, 3] as std.Eq).eq)",
        ),
        (
            "local o: Only[Pair[i64]]",
            "local o: Only[Pair[Log]]",
            "тип Only[Pair[Log]]: ограничение T: (Pair[Log] as std.Eq).eq требует fs, а граница — uses (crash)",
        ),
        (
            "same[Array[Pair[i64], 2]]",
            "same[Array[Pair[Log], 2]]",
            "ограничение T: Same не выполнено для Array[Pair[Log], 2]",
        ),
        // метод по умолчанию требует то, что записано у интерфейса
        (
            "owned[Pair[i64]]",
            "owned[Pair[Log]]",
            "ограничение T: (Pair[Log] as Own).own требует fs, а граница — uses (net, crash)",
        ),
        // требуемый интерфейс со своей границей
        (
            "local o: Only[Pair[i64]]",
            "local l: Pair[Log]\n  call (Pair[Log] as Mark).mark(borrow l)",
            "реализация Mark для Pair[Log]: (Pair[Log] as std.Eq).eq требует fs, а граница — uses (crash)",
        ),
    ] {
        assert!(base.contains(from), "{}", from);
        match run(&base.replacen(from, to, 1)) {
            Some(Stop::InvalidIr(m)) if m.contains(why) => {}
            stop => panic!("{}: {:?}", to, stop),
        }
    }
}

/// Требования методов раскрываются при сверке с границей, а методы бывают нужны друг другу с
/// растущим аргументом — без конца. Поэтому пункт, который стоит в самой границе, не раскрывается,
/// а граница и требования раскрываются понемногу: проверщик доказал такое же. О чём он не судил —
/// прост ли `P[Y]`, — то останавливает предел.
#[test]
fn limits_are_checked_without_endless_expansion() {
    let base = "ir 1

struct Y { x: i64 }

struct W[T] { x: T }

struct V[T] { x: T }

struct P[T] { x: T }

interface K: std.From[V[W[Self]]] { }

impl[T: K] std.From[V[T]] for Y {
  func from(value: V[T] take) -> Y uses ((T as std.From[V[W[T]]]).from) {
    drop value
    y: Y = make Y(x: const 1)
    return move y
  }
}

impl[T: K, Z] std.From[V[T]] for W[Z] {
  func from(value: V[T] take) -> W[Z] uses ((T as std.From[V[W[T]]]).from) {
    drop value
    loop L [held:] { }
  }
}

impl K for Y { }

impl[X] K for W[X] { }

impl std.Copy for Y { }

impl[T: std.Copy and std.From[V[T]] uses ()] std.Copy for P[T] { }

struct G[T] { x: T }

impl[T: std.From[V[T]]] std.From[V[G[T]]] for G[T] {
  func from(value: V[G[T]] take) -> G[T] uses ((T as std.From[V[T]]).from) {
    drop value
    loop L [held:] { }
  }
}

struct H[T] { x: T }

impl[T: std.From[V[T]]] std.From[V[H[T]]] for H[T] {
  func from(value: V[H[T]] take) -> H[T] uses (crash, (T as std.From[V[T]]).from) {
    drop value
    loop L [held:] { }
  }
}

func in_itself[U: std.From[V[U]] uses ((U as std.From[V[U]]).from)]() { }

func in_other[U: std.From[V[U]] uses ((O as std.From[V[O]]).from), O: std.From[V[O]]]() { }

func tick() uses (suspend) { }

func go[T: std.From[V[T]]](x: T take) uses (suspend) {
  call in_itself[T]()
  call in_other[G[T], H[T]]()
  p: P[T] = make P[T](x: move x)
  await call tick()
  drop p
}

func entry() uses (suspend) {
  y: Y = make Y(x: const 1)
  await call go[Y](move y)
}

struct R[A, T] { a: A, t: T }

impl[A: std.Copy and std.From[i64] uses ((T as std.From[V[T]]).from), T: std.Copy and std.From[V[T]]] std.Copy for R[A, T] { }

impl[T: std.Copy] std.Copy for H[T] { }

impl std.From[i64] for Y {
  func from(value: i64 take) -> Y uses (crash) {
    crash \"нет\"
  }
}

func still[T: std.Copy and std.From[V[T]]](x: T) uses (suspend) {
  y: Y = make Y(x: const 1)
  h: H[T] = make H[T](x: copy x)
  r: R[Y, H[T]] = make R[Y, H[T]](a: copy y, t: copy h)
  await call tick()
}

func calm() uses (suspend) {
  y: Y = make Y(x: const 1)
  await call still[Y](borrow y)
}
";
    let m = module(base);
    nulixc::verify::verify(&m).expect("проверщик принимает");
    assert_eq!(call(&m, "entry", vec![]), Ok(Value::Unit));
    // бюджета шагов нет, как в `nulixc run`
    let limits = Limits {
        steps: u64::MAX,
        depth: 100,
    };
    // `crash` в границе нашёлся сразу, хотя она раскрывается без конца: R[Y, H[Y]] простой
    assert_eq!(
        interp::call_cancelled_at(&m, "calm", vec![], 2, limits),
        Err(Stop::Cancelled(Vec::new()))
    );
    // о простоте P[T] проверщик ничего не доказывал
    match interp::call_cancelled_at(&m, "entry", vec![], 2, limits) {
        Err(Stop::Limit(m)) if m.contains("раскрывает больше 1048576 узлов") =>
            {}
        stop => panic!("{:?}", stop),
    }
}

/// Наборы в аргументах пункта — множества: пункт стоит в самой границе и тогда, когда записан там в
/// другом порядке. Раскрывать его здесь нельзя: у `from` растёт аргумент.
#[test]
fn sets_in_the_arguments_of_a_limit_are_unordered() {
    // `near` сверяет с границей сам этот метод, `far` — метод, которому он нужен
    let text = "ir 1

struct W[T] { x: T }

struct V[T, uses E] { x: T }

interface K[uses E]: std.From[V[W[Self], uses (E)]] { }

impl[X, uses E] K[uses (E)] for W[X] { }

impl[T: K[uses (E)], Z, uses E] std.From[V[T, uses (E)]] for W[Z] {
  func from(value: V[T, uses (E)] take) -> W[Z] uses ((T as std.From[V[W[T], uses (E)]]).from) {
    drop value
    loop L [held:] { }
  }
}

func same[T: std.From[V[T, uses (net, fs)]] uses ((T as std.From[V[T, uses (fs, net)]]).from)]() { }

func near[T: std.From[V[T, uses (fs, net)]]]() {
  call same[T]()
}

struct S { }

impl[T: K[uses (net, fs)]] std.From[W[T]] for S {
  func from(value: W[T] take) -> S uses ((T as std.From[V[W[T], uses (net, fs)]]).from) {
    drop value
    s: S = make S()
    return move s
  }
}

func within[U: std.From[W[T]] uses ((T as std.From[V[W[T], uses (fs, net)]]).from), T: K[uses (fs, net)]]() { }

func far[T: K[uses (fs, net)]]() {
  call within[S, T]()
}

test \"near\" {
  call near[W[i64]]()
}

test \"far\" {
  call far[W[i64]]()
}
";
    let m = module(text);
    nulixc::verify::verify(&m).expect("проверщик принимает");
    let limits = Limits {
        steps: 1000,
        depth: 10,
    };
    for result in interp::run_tests(&m, limits).expect("модуль исполняется") {
        assert_eq!(result.stop, None, "{}", result.name);
    }
}

/// Итог у каждого пункта свой: если один вышел из границы, о его соседе это ничего не говорит, а
/// о том, кто стоит с ним на круге, — говорит.
#[test]
fn every_method_has_its_own_answer() {
    // `eq` у `(X, A)` требует `fs` от `X` и `log` от `A`; простому `P[T]` можно только `log`
    let neighbours = "
struct A { }

struct X { }

struct P[T] { x: T }

impl std.Copy for A { }

impl std.Copy for X { }

impl[T: std.Copy and std.Eq uses (log)] std.Copy for P[T] { }

impl std.Eq for A {
  func eq(self: A, other: A) -> bool uses (log) {
    return const true
  }
}

impl std.Eq for X {
  func eq(self: X, other: X) -> bool uses (fs) {
    return const true
  }
}

func main() uses (suspend) {
  a: A = make A()
  x: X = make X()
  t: (X, A) = tuple(copy x, copy a)
  q: P[A] = make P[A](x: copy a)
  p: P[(X, A)] = make P[(X, A)](x: copy t)
  await call stop()
  drop p
}
";
    // `from` у `A` и у `B` требуют друг друга, а `fs` записан только у первого
    let circle = "
struct A { }

struct B { }

struct V[T] { x: T }

struct P[T] { x: T }

struct Q[T] { x: T }

impl std.Copy for A { }

impl std.Copy for B { }

impl[T: std.Copy and std.From[V[B]] uses (log)] std.Copy for P[T] { }

impl[T: std.Copy and std.From[V[A]] uses (log)] std.Copy for Q[T] { }

interface FromA: std.From[V[A]] { }

interface FromB: std.From[V[B]] { }

impl FromB for A { }

impl FromA for B { }

impl[T: FromA] std.From[V[T]] for A {
  func from(value: V[T] take) -> A uses (fs, (T as std.From[V[A]]).from) {
    drop value
    a: A = make A()
    return copy a
  }
}

impl[T: FromB] std.From[V[T]] for B {
  func from(value: V[T] take) -> B uses ((T as std.From[V[B]]).from) {
    drop value
    b: B = make B()
    return copy b
  }
}

func main() uses (suspend) {
  a: A = make A()
  b: B = make B()
  p: P[A] = make P[A](x: copy a)
  q: Q[B] = make Q[B](x: copy b)
  await call stop()
  drop p
  drop q
}
";
    for (text, dropped) in [
        (neighbours, vec!["main: drop p"]),
        (circle, vec!["main: drop q", "main: drop p"]),
    ] {
        let m = module(&format!("ir 1\n{text}\nfunc stop() uses (suspend) {{ }}\n"));
        assert_eq!(nulixc::verify::verify(&m), Ok(()));
        let dropped = dropped.iter().map(|x| x.to_string()).collect();
        assert_eq!(
            cancelled(&m, "main", vec![], 1),
            Err(Stop::Cancelled(dropped))
        );
    }
}

/// Раскрытое при сверке запоминается у каждого пункта: рекурсия спрашивает об `W[T]`, когда о `T` уже
/// спросили, а отмена — наоборот, с самого вложенного типа. Поэтому от глубины полиморфной
/// рекурсии шаги растут как квадрат — как сами типы, — а не как куб: выполнена граница или нет,
/// одна она на всех уровнях или растёт вместе с типом.
#[test]
fn checked_limits_are_remembered() {
    let text = |limit: &str, second: &str, n: usize| {
        let ty = &second[..second.find(" =").expect("значение")];
        format!(
            "ir 1

struct Z {{ x: i64 }}

impl std.Copy for Z {{ }}

impl std.Eq for Z {{
  func eq(self: Z, other: Z) -> bool uses (log) {{
    return const true
  }}
}}

struct W[T] {{ x: T }}

impl[T: std.Copy] std.Copy for W[T] {{ }}

impl[T: std.Eq] std.Eq for W[T] {{
  func eq(self: W[T], other: W[T]) -> bool uses ((T as std.Eq).eq) {{
    r: bool = call (T as std.Eq).eq(borrow self.x, borrow other.x)
    return copy r
  }}
}}

struct D[T, U] {{ x: T, y: U }}

impl[T: std.Copy and std.Eq uses ({limit}), U: std.Copy and std.Eq] std.Copy for D[T, U] {{ }}

func tick() uses (suspend) {{ }}

func f[T: std.Copy and std.Eq, U: std.Copy and std.Eq](x: T, y: U, n: i64) uses (suspend, crash) {{
  d: D[T, U] = make D[T, U](x: copy x, y: copy y)
  z: bool = eq.i64(copy n, const 0)
  if z {{
    await call tick()
  }} else {{
    wx: W[T] = make W[T](x: copy x)
    wy: W[U] = make W[U](x: copy y)
    m: i64 = sub.i64(copy n, const 1)
    await call f[W[T], W[U]](borrow wx, borrow wy, copy m)
    drop wx
    drop wy
  }} [held: z, d]
  drop d
}}

func entry() uses (suspend, crash) {{
  z: Z = make Z(x: const 1)
  y: {second}
  await call f[Z, {ty}](borrow z, borrow y, const {n})
  drop y
}}
"
        )
    };
    let [plain, log] = [
        "W[i64] = make W[i64](x: const 1)",
        "W[Z] = make W[Z](x: copy z)",
    ];
    let other = "(U as std.Eq).eq";
    for (limit, second, dropped) in [
        ("log", plain, false),
        ("crash", plain, true),
        (other, log, false),
        (other, plain, true),
    ] {
        let least = |n: usize| {
            let m = module(&text(limit, second, n));
            nulixc::verify::verify(&m).expect("проверщик принимает");
            let run = |steps| {
                let limits = Limits { steps, depth: 1000 };
                interp::call_cancelled_at(&m, "entry", vec![], n as u64 + 2, limits)
            };
            // с точностью до сотой
            let (mut less, mut enough) = (0, 1 << 20);
            while enough - less > enough / 100 {
                let steps = (less + enough) / 2;
                match run(steps) {
                    Err(Stop::OutOfSteps) => less = steps,
                    _ => enough = steps,
                }
            }
            let Err(Stop::Cancelled(log)) = run(enough) else {
                panic!("uses ({}): {:?}", limit, run(enough));
            };
            assert_eq!(log.contains(&"f: drop d".to_string()), dropped);
            enough
        };
        let (small, large) = (least(30), least(60));
        assert!(large < 5 * small, "{}: {} и {}", limit, small, large);
    }
}

/// Сверка спрашивает о реализациях, а их ограничения ставят свои границы: сверка внутри сверки.
#[test]
fn limit_checks_may_nest() {
    let nested = |n: usize| format!("{}i64{}", "W[".repeat(n), "]".repeat(n));
    let text = format!(
        "ir 1

struct W[T] {{ x: T }}

interface Q: std.Ord uses ((Self as std.Eq).eq) {{ }}

impl Q for i64 {{ }}

impl[T: std.Ord uses ((T as std.Eq).eq)] std.Eq for W[T] {{
  func eq(self: W[T], other: W[T]) -> bool uses ((T as std.Eq).eq) {{
    r: bool = call (T as std.Eq).eq(borrow self.x, borrow other.x)
    return copy r
  }}
}}

impl[T: Q] std.Ord for W[T] {{
  func cmp(self: W[T], other: W[T]) -> std.Order uses ((T as std.Eq).eq) {{
    r: bool = call (T as std.Eq).eq(borrow self.x, borrow other.x)
    o: std.Order = make std.Order.Equal
    return copy o
  }}
}}

impl[T: Q] Q for W[T] {{ }}

func g[T: std.Eq uses ()]() {{ }}

test \"t\" {{
  call g[{}]()
}}
",
        nested(20)
    );
    let m = module(&text);
    nulixc::verify::verify(&m).expect("проверщик принимает");
    let results = interp::run_tests(&m, Limits::default()).expect("модуль исполняется");
    assert_eq!(results[0].stop, None);
}

/// Сверка с границей стоит шагов — столько, сколько узлов в методе, в границе и в раскрытых
/// пунктах, — а повторная только узлов метода. Сверенное у каждого теста своё.
#[test]
fn limit_checks_cost_steps() {
    const N: usize = 300;
    let text = |limit: &str, calls: usize| {
        let big = vec!["i64"; N].join(", ");
        let call = format!("  call g[({})]()\n", big).repeat(calls);
        format!(
            "ir 1\n\nfunc g[T: std.Eq{}]() {{ }}\n\ntest \"t\" {{\n{1}}}\n\ntest \"ещё раз\" {{\n{1}}}\n",
            limit, call
        )
    };
    let least = |limit: &str, calls: usize| {
        let m = module(&text(limit, calls));
        let (mut less, mut enough) = (0, 1 << 20);
        while less + 1 < enough {
            let steps = (less + enough) / 2;
            let r = interp::run_tests(&m, Limits { steps, depth: 10 }).expect("исполняется");
            assert_eq!(r[0].stop, r[1].stop, "бюджет {}", steps);
            match &r[0].stop {
                Some(Stop::OutOfSteps) => less = steps,
                None => enough = steps,
                stop => panic!("{:?}", stop),
            }
        }
        enough
    };
    let wide: Vec<String> = (0..N).map(|k| format!("s{}", k)).collect();
    let wide = format!(" uses ({})", wide.join(", "));
    // в наборах ширины N: пункты, которые от N не зависят, — меньше четверти
    let cost = |limit: &str, calls: usize| {
        let steps = (least(limit, calls) - least("", calls)) as usize;
        assert!(steps % N < N / 4, "{}", steps);
        steps / N
    };
    // метод и его раскрытие; потом — только метод
    assert_eq!([cost(" uses ()", 1), cost(" uses ()", 3)], [2, 4]);
    // граница — при подстановке и пока сверенное с ней живёт; потом — при подстановке
    assert_eq!([cost(&wide, 1), cost(&wide, 3)], [4, 8]);
}

/// Неверный IR шага 4: интерпретатор останавливается с понятным сообщением, а не гадает.
#[test]
fn generic_errors_are_invalid_ir() {
    let cases: &[(&str, &str)] = &[
        (
            "test \"t\" {\n  t0: bool = call (f64 as std.Eq).eq(const 1.0, const 1.0)\n}",
            "нет реализации std.Eq для f64",
        ),
        (
            "test \"t\" {\n  t0: std.Order = call (bool as std.Ord).cmp(const true, const false)\n}",
            "нет реализации std.Ord для bool",
        ),
        (
            "func f[uses E without (suspend)]() { }\n\ntest \"t\" {\n  call f[uses (fs)]()\n  call f[uses (fs, suspend)]()\n}",
            "функция f[uses (fs, suspend)]: запрет E without (suspend) нарушен",
        ),
        (
            "struct R[uses E without (crash)] { x: i64 }\n\nfunc f[T]() { }\n\ntest \"t\" {\n  call f[R[uses (crash)]]()\n}",
            "запрет E without (crash) нарушен",
        ),
        (
            "struct R[uses E, uses F] { x: i64 }\n\nimpl[uses E, uses F without (E)] std.Copy for R[uses (E), uses (F)] { }\n\ntest \"t\" {\n  a: R[uses (fs), uses ()] = make R[uses (fs), uses ()](x: const 1)\n  b: R[uses (fs), uses ()] = copy a\n  c: R[uses (fs), uses (fs)] = make R[uses (fs), uses (fs)](x: const 1)\n  d: R[uses (fs), uses (fs)] = copy c\n}",
            "copy c: тип R[uses (fs), uses (fs)] не простой",
        ),
        (
            "test \"t\" {\n  a: (i64, f64) = tuple(const 1, const 1.0)\n  t0: bool = call ((i64, f64) as std.Eq).eq(copy a, copy a)\n}",
            "метод ((i64, f64) as std.Eq).eq: нет реализации std.Eq для (i64, f64)",
        ),
        (
            "test \"t\" {\n  a: (i64, bool) = tuple(const 1, const true)\n  t0: std.Order = call ((i64, bool) as std.Ord).cmp(copy a, copy a)\n}",
            "нет реализации std.Ord для (i64, bool)",
        ),
        (
            "test \"t\" {\n  a: (i64, i64) = tuple(const 1, const 1)\n  t0: bool = call ((i64, i64) as std.Eq).ne(copy a, copy a)\n}",
            "у интерфейса std.Eq нет такого метода",
        ),
        (
            "test \"t\" {\n  a: (i64, i64) = tuple(const 1, const 1)\n  t0: bool = call ((i64, i64) as std.Eq).eq[i64](copy a, copy a)\n}",
            "у интерфейса std.Eq нет такого метода",
        ),
        (
            "test \"t\" {\n  a: (i64, i64) = tuple(const 1, const 1)\n  t0: bool = call ((i64, i64) as std.Eq).eq(copy a)\n}",
            "метод ((i64, i64) as std.Eq).eq берёт аргументов: 2; дано: 1",
        ),
        (
            "test \"t\" {\n  a: (i64, i64) = tuple(const 1, const 1)\n  t0: bool = call ((i64, i64) as std.Eq).eq(copy a, borrow mut a)\n}",
            "аргумент не подходит к режиму параметра",
        ),
        (
            "test \"t\" {\n  a: (i64, u8) = tuple(const 1, const 1)\n  t0: bool = call ((i64, i64) as std.Eq).eq(borrow a, borrow a)\n}",
            "не подходит к типу",
        ),
        (
            "struct Pair[T] { a: T, b: T }\n\nimpl[T: std.Eq] std.Eq for Pair[T] {\n  func eq(self: Pair[T], other: Pair[T]) -> bool {\n    return const true\n  }\n}\n\ntest \"t\" {\n  p: Pair[f64] = make Pair[f64](a: const 1.0, b: const 2.0)\n  t0: bool = call (Pair[f64] as std.Eq).eq(borrow p, borrow p)\n  drop p\n}",
            "нет реализации std.Eq для Pair[f64]: ограничение T: std.Eq не выполнено для f64",
        ),
        (
            "func id[T: std.Ord](a: T take) -> T {\n  return move a\n}\n\ntest \"t\" {\n  x: f64 = call id[f64](const 1.0)\n}",
            "функция id[f64]: ограничение T: std.Ord не выполнено для f64",
        ),
        (
            "func id[T](a: T take) -> T {\n  return move a\n}\n\ntest \"t\" {\n  x: i64 = call id(const 1)\n}",
            "вызов id: аргументов обобщения 0, а параметров 1",
        ),
        (
            "func wait[uses E]() { }\n\ntest \"t\" {\n  call wait[i64]()\n}",
            "вызов wait: E — переменная требований, а аргумент — тип",
        ),
        (
            "struct P { x: i64 }\n\nfunc dup[T: std.Copy](x: T) -> (T, T) {\n  t0: (T, T) = tuple(copy x, copy x)\n  return move t0\n}\n\ntest \"t\" {\n  p: P = make P(x: const 1)\n  t0: (P, P) = call dup[P](borrow p)\n  drop p\n}",
            "функция dup[P]: ограничение T: std.Copy не выполнено для P",
        ),
        (
            "struct P { x: i64 }\n\ntest \"t\" {\n  p: P = make P(x: const 1)\n  o: std.Option[P] = make std.Option[P].Some(move p)\n  o2: std.Option[P] = copy o\n}",
            "copy o: тип std.Option[P] не простой",
        ),
        (
            "struct P { x: i64 }\n\ninterface I {\n  func m(self: Self) -> i64\n}\n\nimpl I for P {\n  func m(self: P) -> i64 {\n    return const 1\n  }\n}\n\nimpl I for P {\n  func m(self: P) -> i64 {\n    return const 2\n  }\n}\n\ntest \"t\" {\n  p: P = make P(x: const 1)\n  r: i64 = call (P as I).m(borrow p)\n  drop p\n}",
            "к P подходят две реализации I",
        ),
        (
            "struct P { x: i64 }\n\ninterface I {\n  func m(self: Self) -> i64\n}\n\ntest \"t\" {\n  p: P = make P(x: const 1)\n  r: i64 = call (P as I).n(borrow p)\n  drop p\n}",
            "у интерфейса I нет метода n",
        ),
        (
            "test \"t\" {\n  call (i64 as Nope).m()\n}",
            "нет интерфейса Nope",
        ),
        (
            "test \"t\" {\n  x: i64 = call (i64 as std.From).from(const 1)\n}",
            "метод (i64 as std.From).from: аргументов обобщения 0, а параметров 1",
        ),
        (
            "interface I[U: std.Copy] {\n  func m(self: Self)\n}\n\nstruct P { }\n\nimpl I[P] for i64 {\n  func m(self: i64) { }\n}\n\ntest \"t\" {\n  call (i64 as I[P]).m(const 1)\n}",
            "метод (i64 as I[P]).m: ограничение U: std.Copy не выполнено для P",
        ),
        (
            "struct P { }\n\ninterface I {\n  func m(self: Self)\n}\n\nimpl I for P { }\n\ntest \"t\" {\n  p: P = make P()\n  call (P as I).m(borrow p)\n  drop p\n}",
            "в реализации нет метода m, а у интерфейса нет тела по умолчанию",
        ),
        (
            "struct P { x: i64 }\n\ntest \"t\" {\n  p: P = make P(x: const 1)\n  call (P).m(borrow p)\n  drop p\n}",
            "у P нет собственного метода m",
        ),
        (
            "struct W[T] { x: T }\n\nimpl[T] W[T] {\n  func m(self: W[T]) { }\n}\n\nimpl W[i64] {\n  func m(self: W[i64]) { }\n}\n\ntest \"t\" {\n  w: W[i64] = make W[i64](x: const 1)\n  call (W[i64]).m(borrow w)\n  drop w\n}",
            "к W[i64] подходят два собственных метода m",
        ),
        (
            "interface I { }\n\nimpl[T: I] I for T { }\n\nfunc f[T: I]() { }\n\ntest \"t\" {\n  call f[i64]()\n}",
            "поиск реализации I для i64 требует сам себя",
        ),
        (
            "struct W[T] { x: T }\n\ninterface I {\n  func m(self: Self)\n}\n\nimpl[T, U] I for W[T] {\n  func m(self: W[T]) { }\n}\n\ntest \"t\" {\n  w: W[i64] = make W[i64](x: const 1)\n  call (W[i64] as I).m(borrow w)\n  drop w\n}",
            "реализация I для W[i64]: параметр U не встречается ни в интерфейсе, ни в типе",
        ),
        (
            "struct W[T] { x: T }\n\ntest \"t\" {\n  w: W[i64, i64] = make W[i64, i64](x: const 1)\n}",
            "тип W[i64, i64]: аргументов обобщения 2, а параметров 1",
        ),
        (
            "struct W[T] { x: T }\n\ntest \"t\" {\n  local w: W\n}",
            "тип W: аргументов обобщения 0, а параметров 1",
        ),
        (
            "struct P { }\n\nimpl std.Drop for P {\n  func `drop`(self: P mut) { }\n}",
            "реализация std.Drop для P — шаг 4, часть 6 (spec/core-interfaces.md): интерпретатор пока не исполняет",
        ),
        ("struct std.X { }", "std.X: имя прелюдии объявляет только прелюдия"),
        ("enum std.Order { Less }", "std.Order: имя прелюдии объявляет только прелюдия"),
        ("struct P[T: std.Eq] { a: T }\n\ntest \"t\" {\n  x: std.Option[P[f64]] = make std.Option[P[f64]].None\n}", "тип P[f64]: ограничение T: std.Eq не выполнено для f64"),
        ("struct P[T: std.Eq] { a: T }\n\nfunc g[T]() { }\n\ntest \"t\" {\n  call g[P[f64]]()\n}", "тип P[f64]: ограничение T: std.Eq не выполнено для f64"),
        ("struct P[T: std.Eq] { a: T }\n\ntest \"t\" {\n  local x: P[f64]\n}", "тип P[f64]: ограничение T: std.Eq не выполнено для f64"),
        ("struct W[T] { x: T }\n\ninterface I { }\n\nimpl I for W[Self] { }", "реализация I для W[Self]: Self в типе, для которого она написана"),
        // аргумент make, которого поля не используют
        (
            "struct W[T: std.Eq] { x: i64 }\n\ntest \"t\" {\n  w: W[i64] = make W[f64](x: const 1)\n}",
            "make W[f64]: ограничение T: std.Eq не выполнено для f64",
        ),
        (
            "struct W[T] { x: i64 }\n\ntest \"t\" {\n  w: W[i64] = make W[Nope](x: const 1)\n}",
            "нет типа Nope",
        ),
        (
            "struct Router[uses E] { hits: u64 }\n\ninterface Size {\n  func size(self: Self) -> u64\n}\n\nimpl[uses E] Size for Router[uses (E, fs)] {\n  func size(self: Router[uses (E, fs)]) -> u64 {\n    return const 1\n  }\n}\n\ntest \"t\" {\n  r: Router[uses (net, fs)] = make Router[uses (net, fs)](hits: const 0)\n  t0: u64 = call (Router[uses (net, fs)] as Size).size(borrow r)\n  drop r\n}",
            "набор uses (E, fs) в заголовке не сопоставить однозначно",
        ),
        (
            "struct A { }\n\nstruct B { }\n\ninterface Conv[X: std.From[Self]] {\n  func go(self: Self)\n}\n\nimpl Conv[B] for A {\n  func go(self: A) { }\n}\n\ntest \"t\" {\n  a: A = make A()\n  call (A as Conv[B]).go(borrow a)\n  drop a\n}",
            "метод (A as Conv[B]).go: ограничение X: std.From[A] не выполнено для B",
        ),
        (
            "struct Sorted[T: std.Ord] { x: T }\n\ntest \"t\" {\n  s: Sorted[f64] = make Sorted[f64](x: const 1.0)\n}",
            "тип Sorted[f64]: ограничение T: std.Ord не выполнено для f64",
        ),
        (
            "struct Tok { id: i64 }\n\nstruct Pair[T] { a: T, b: T }\n\nimpl[T] std.Copy for Pair[T] { }\n\ntest \"t\" {\n  t: Tok = make Tok(id: const 1)\n  u: Tok = make Tok(id: const 2)\n  p: Pair[Tok] = make Pair[Tok](a: move t, b: move u)\n  q: Pair[Tok] = copy p\n}",
            "реализация std.Copy для Pair[Tok]: поле a типа Tok не простое (E0204)",
        ),
        (
            "struct Tok { id: i64 }\n\nstruct C { s: Tok }\n\nimpl std.Copy for C { }",
            "реализация std.Copy для C: поле s типа Tok не простое (E0204)",
        ),
        (
            "struct Tok { id: i64 }\n\nenum E { A(Tok), B }\n\nimpl std.Copy for E { }",
            "реализация std.Copy для E: значение варианта A типа Tok не простое (E0204)",
        ),
        (
            "struct C { x: i64 }\n\nimpl std.Copy for C { }\n\nimpl std.Copy for C { }",
            "к C подходят две реализации std.Copy",
        ),
        (
            "func f[T, T]() { }",
            "функция f: параметр обобщения T повторён",
        ),
        (
            "struct W[T] { x: T }\n\nimpl[T] W[T] {\n  func m[T](self: W[T]) { }\n}",
            "собственные методы W[T], метод m: параметр обобщения T уже объявлен в заголовке",
        ),
        (
            "struct P { x: i64 }\n\ninterface I {\n  func m(self: Self) -> i64\n}\n\nimpl I for P {\n  func m(self: P) -> i64 {\n    return const 1\n  }\n  func m(self: P) -> i64 {\n    return const 2\n  }\n}",
            "реализация I для P: метод m повторён",
        ),
        (
            "interface I {\n  func m(self: Self)\n  func m(self: Self)\n}",
            "интерфейс I: метод m повторён",
        ),
        (
            "interface I { }\n\ninterface I { }",
            "интерфейс I объявлен дважды",
        ),
        (
            "impl std.Ord for bool {\n  func cmp(self: bool, other: bool) -> std.Order {\n    t0: std.Order = make std.Order.Equal\n    return copy t0\n  }\n}",
            "реализация std.Ord для bool: реализацию пишет пакет интерфейса или пакет типа",
        ),
        (
            "struct P { x: i64 }\n\nimpl std.Eq for std.Option[P] {\n  func eq(self: std.Option[P], other: std.Option[P]) -> bool {\n    return const true\n  }\n}",
            "реализация std.Eq для std.Option[P]: реализацию пишет пакет интерфейса или пакет типа",
        ),
        (
            "impl i64 {\n  func m(self: i64) { }\n}",
            "собственные методы i64: их пишут только у типов своего пакета",
        ),
        (
            "struct P { x: i64 }\n\nimpl std.Ord for P {\n  func cmp(self: P, other: P) -> std.Order {\n    t0: std.Order = make std.Order.Equal\n    return copy t0\n  }\n}\n\ntest \"t\" {\n  p: P = make P(x: const 1)\n  t0: std.Order = call (P as std.Ord).cmp(borrow p, borrow p)\n  drop p\n}",
            "реализация std.Ord для P: P не реализует std.Eq, а его требует std.Ord (E0277)",
        ),
        (
            "func g[T]() { }\n\ntest \"t\" {\n  call g[Nope]()\n}",
            "нет типа Nope",
        ),
        (
            "struct W[T] { x: T }\n\nfunc g[T]() { }\n\ntest \"t\" {\n  call g[W]()\n}",
            "тип W: аргументов обобщения 0, а параметров 1",
        ),
        (
            "func g[T]() { }\n\ntest \"t\" {\n  call g[ref i64]()\n}",
            "тип ref i64 — ссылки бывают только у переменных функции",
        ),
        (
            "struct W[T] { x: T }\n\ntest \"t\" {\n  w: W[Nope] = make W[Nope](x: const 1)\n}",
            "нет типа Nope",
        ),
        (
            "struct Pair[T] { a: T, b: T }\n\nfunc takes(p: Pair[i64] take) {\n  drop p\n}\n\ntest \"t\" {\n  p: Pair[u8] = make Pair[u8](a: const 1, b: const 2)\n  call takes(move p)\n}",
            "значение … не подходит к типу Pair[i64]",
        ),
        (
            "struct Tok { id: i64 }\n\ninterface Pick {\n  func pick[V: std.Copy](self: Self, v: V take) -> V {\n    return move v\n  }\n}\n\nimpl Pick for i64 { }\n\ntest \"t\" {\n  t: Tok = make Tok(id: const 1)\n  u: Tok = call (i64 as Pick).pick[Tok](const 1, move t)\n  drop u\n}",
            "метод (i64 as Pick).pick[Tok]: ограничение V: std.Copy не выполнено для Tok",
        ),
        (
            "struct Tok { id: i64 }\n\nstruct W[T] { x: T }\n\nimpl[T] W[T] {\n  func dup[U: std.Copy](self: W[T], u: U) -> (U, U) {\n    t0: (U, U) = tuple(copy u, copy u)\n    return move t0\n  }\n}\n\ntest \"t\" {\n  w: W[i64] = make W[i64](x: const 1)\n  t: Tok = make Tok(id: const 2)\n  r: (Tok, Tok) = call (W[i64]).dup[Tok](borrow w, borrow t)\n  drop w\n  drop t\n}",
            "метод (W[i64]).dup[Tok]: ограничение U: std.Copy не выполнено для Tok",
        ),
        (
            "struct Tok { id: i64 }\n\nstruct W[T] { x: T }\n\nimpl[T: std.Copy] W[T] {\n  func get(self: W[T]) -> T {\n    return copy self.x\n  }\n}\n\ntest \"t\" {\n  t: Tok = make Tok(id: const 1)\n  w: W[Tok] = make W[Tok](x: move t)\n  u: Tok = call (W[Tok]).get(borrow w)\n  drop u\n  drop w\n}",
            "собственные методы W[Tok]: ограничение T: std.Copy не выполнено для Tok",
        ),
        (
            "struct P { x: i64 }\n\ntest \"t\" {\n  r: std.Result[i64, P] = make std.Result[i64, P].Ok(const 1)\n  r2: std.Result[i64, P] = copy r\n}",
            "copy r: тип std.Result[i64, P] не простой",
        ),
        (
            "struct Tok { id: i64 }\n\nstruct E1 { code: i64 }\n\nfunc run(x: bool) -> std.Result[i64, E1] {\n  tok: Tok = make Tok(id: const 1)\n  if x {\n    e: E1 = make E1(code: const 1)\n    r: std.Result[i64, E1] = make std.Result[i64, E1].Err(move e)\n    return move r\n  } else { }\n  drop tok\n  r2: std.Result[i64, E1] = make std.Result[i64, E1].Ok(const 2)\n  return move r2\n}\n\ntest \"t\" {\n  r: std.Result[i64, E1] = call run(const true)\n  drop r\n}",
            "функция run: значение в tok не отдано и не уничтожено",
        ),
        (
            "struct Tok { id: i64 }\n\nstruct Pair[T] { a: T, b: T }\n\ntest \"t\" {\n  t: Tok = make Tok(id: const 1)\n  u: Tok = make Tok(id: const 2)\n  p: Pair[Tok] = make Pair[Tok](a: move t, b: move u)\n  v: Tok = move p.a\n  drop v\n}",
            "значение в p не отдано и не уничтожено",
        ),
        (
            "func `два слова`() -> i64 {\n  return const 1\n}\n\ntest \"t\" {\n  call `два слова`()\n}",
            "результат вызова два слова не используется",
        ),
        (
            "func id[T](x: T take) -> T {\n  return move x\n}\n\ntest \"t\" {\n  call id[i64](const 1)\n}",
            "результат вызова id[i64] не используется",
        ),
    ];
    for (text, fragment) in cases {
        let m = module(&format!("ir 1\n\n{}\n", text));
        let stop = match interp::run_tests(&m, Limits::default()) {
            Ok(results) => results.into_iter().next().and_then(|r| r.stop),
            Err(stop) => Some(stop),
        };
        match stop {
            Some(Stop::InvalidIr(msg)) if msg.contains(fragment) => {}
            other => panic!(
                "{}\nожидался неверный IR «{}», а вышло {:?}",
                text, fragment, other
            ),
        }
    }
    // обобщённую функцию снаружи вызвать нельзя: аргументов обобщения не передать
    let m = module("ir 1\n\nfunc id[T](a: T take) -> T {\n  return move a\n}\n");
    invalid_with(
        call(&m, "id", vec![i64v(1)]),
        "функция id с параметрами обобщения",
    );
    // параметр типа без обобщения бывает только в построенном модуле
    let mut m = module("ir 1\n\nfunc f(a: i64) { }\n");
    if let Decl::Func(f) = &mut m.decls[0] {
        f.params[0].ty = Type::Param("T".to_string());
    }
    let stop = interp::run_tests(
        &Module {
            version: VERSION,
            decls: vec![
                m.decls[0].clone(),
                Decl::Test(Test {
                    name: "t".to_string(),
                    body: Block {
                        stmts: vec![Stmt::Call {
                            callee: Callee::func("f"),
                            args: vec![Operand::Const(Const::Int(1))],
                            awaited: false,
                        }],
                    },
                }),
            ],
        },
        Limits::default(),
    )
    .expect("модуль исполняется")
    .remove(0)
    .stop;
    assert!(
        matches!(&stop, Some(Stop::InvalidIr(m)) if m.contains("параметр типа T вне своего обобщения")),
        "{:?}",
        stop
    );
}

const INVALID: &str = include_str!("ir/invalid.ir");

/// Вызовы функций с параметром `mut`: снаружи их не вызвать. В `invalid.ir` таких вызовов нет:
/// там каждая функция — отдельный случай для проверщика или помощник.
const INVALID_CALLERS: &str = "
func call_move_mut_part() {
  p: Pair = call make_pair()
  call move_mut_part(borrow mut p)
  drop p
}
";

#[test]
fn invalid_ir_stops_with_a_reason() {
    let m = module(&format!("{}{}", INVALID, INVALID_CALLERS));
    let token = Value::Struct("Token".to_string(), vec![Some(i64v(1))]);
    let circle = Value::Enum("Shape".to_string(), 0, vec![Some(Value::F64(1.0))]);
    let xs2 = Value::Array(vec![Some(i64v(1)), Some(i64v(2))]);
    let cases: Vec<(&str, Vec<Value>, &str)> = vec![
        ("read_empty", vec![], "нет значения"),
        ("copy_owned", vec![], "не простой"),
        ("copy_tuple_owned", vec![], "не простой"),
        ("overwrite", vec![], "сначала drop"),
        ("leak", vec![], "не отдано и не уничтожено"),
        ("half_leak", vec![], "значение в p не отдано"),
        (
            "forget_simple_part",
            vec![Value::Bool(true)],
            "значение в p не отдано",
        ),
        ("no_return", vec![], "конец тела достигнут"),
        ("bare_return", vec![], "return без значения"),
        ("no_case", vec![i64v(2)], "нет ветки"),
        ("bad_label", vec![], "нет цикла Nowhere"),
        ("big_const", vec![], "не помещается в u8"),
        ("f32_inexact", vec![], "не точное значение f32"),
        (
            "borrow_value",
            vec![],
            "заимствование даёт ref, а тип — i64",
        ),
        ("unknown", vec![], "нет функции nobody"),
        ("arity", vec![], "берёт аргументов: 1; дано: 0"),
        ("wrong_mode", vec![], "к режиму параметра"),
        ("drop_param", vec![token.clone()], "не принадлежит"),
        ("move_param", vec![token], "не принадлежит"),
        ("write_param", vec![i64v(1)], "параметр для чтения"),
        ("wrong_variant", vec![circle], "другой вариант"),
        ("discard", vec![], "не используется"),
        ("redeclare", vec![], "объявлена с типом i64"),
        ("lie", vec![], "return без значения"),
        ("left_to_right_bad", vec![], "нет значения"),
        ("read_mut", vec![i64v(1)], "параметр для чтения"),
        ("stale_after_call", vec![], "другой вариант"),
        ("stale_in_loop", vec![], "другой вариант"),
        ("stale_index", vec![], "другой вариант"),
        ("stale_element", vec![], "другой вариант"),
        ("stale_target", vec![], "другой вариант"),
        ("lent_index", vec![], "не переменная i64 со значением"),
        (
            "stale_after_branch",
            vec![Value::Bool(true)],
            "другой вариант",
        ),
        ("stale_after_inner_switch", vec![i64v(0)], "другой вариант"),
        ("stale_in_outer_loop", vec![], "другой вариант"),
        ("stale_after_define", vec![], "другой вариант"),
        (
            "index_empty",
            vec![xs2.clone()],
            "не переменная i64 со значением",
        ),
        ("borrow_after_lend", vec![], "нет значения"),
        ("borrow_empty", vec![], "нет значения"),
        ("lend_empty", vec![], "нет значения"),
        ("move_while_lent", vec![], "часть значения перемещена"),
        ("drop_twice", vec![], "drop t: значения нет"),
        ("if_empty", vec![], "нет значения"),
        (
            "return_leak",
            vec![],
            "значение в t не отдано и не уничтожено",
        ),
        ("write_empty_array", vec![], "на пути к xs[0] нет значения"),
        ("write_into_empty", vec![], "на пути к p.a нет значения"),
        (
            "call_move_mut_part",
            vec![],
            "параметр p функции не принадлежит",
        ),
        ("switch_empty", vec![], "нет значения"),
        ("if_not_bool", vec![i64v(1)], "не bool"),
        (
            "return_wrong_type",
            vec![],
            "константа не подходит к типу i64",
        ),
        ("call_result_type", vec![], "не подходит к типу bool"),
        ("make_wrong_type", vec![], "не подходит к типу Pair"),
        ("make_missing_field", vec![], "указаны не все поля"),
        (
            "array_length",
            vec![],
            "массив не подходит к типу Array[i64, 3]",
        ),
        ("conv_operand_type", vec![i64v(1)], "не подходит к типу i32"),
        ("stale_lent_in_loop", vec![], "другой вариант"),
        ("move_twice", vec![], "в t нет значения"),
        (
            "redeclare_owned",
            vec![],
            "в t ещё есть значение: сначала drop",
        ),
        ("stale_lent_in_define", vec![], "другой вариант"),
        ("stale_redefined_in_loop", vec![], "другой вариант"),
        ("stale_lent_in_assign", vec![], "другой вариант"),
        ("stale_if_in_loop", vec![], "другой вариант"),
        ("stale_case_in_loop", vec![], "другой вариант"),
        ("stale_else_in_loop", vec![], "другой вариант"),
        ("stale_after_whole_write", vec![], "другой вариант"),
        ("local_empties", vec![], "в x нет значения"),
        ("local_unknown_type", vec![], "нет типа Q"),
        ("conv_result_type", vec![], "не подходит к типу i32"),
        ("borrow_wrong_type", vec![], "не подходит к параметру t"),
        ("lend_wrong_type", vec![], "не подходит к параметру t"),
        (
            "make_duplicate_field",
            vec![],
            "поля указаны не так, как объявлены",
        ),
        (
            "make_named_payload",
            vec![],
            "значения не подходят к объявлению варианта",
        ),
        ("shift_count_bool", vec![], "величина сдвига — целое"),
        ("swap_empty", vec![], "в t нет значения"),
        ("swap_partial", vec![], "в p часть значения перемещена"),
        (
            "swap_read_param",
            vec![Value::Struct("Token".to_string(), vec![Some(i64v(1))])],
            "t — параметр для чтения",
        ),
        ("swap_types", vec![], "типы Token и Other разные"),
        ("stale_after_swap", vec![], "другой вариант"),
        ("stale_swap_in_loop", vec![], "другой вариант"),
        ("stale_after_swap_second", vec![], "другой вариант"),
        ("stale_swap_second_in_loop", vec![], "другой вариант"),
    ];
    for (func, args, fragment) in cases {
        invalid_with(call(&m, func, args), fragment);
    }
    assert_eq!(call(&m, "f32_exact", vec![]), Ok(Value::F32(0.1)));
    assert_eq!(call(&m, "half_ok", vec![]), Ok(Value::Unit));
    assert_eq!(call(&m, "no_case", vec![i64v(1)]), Ok(i64v(1)));
    // на другой ветке вариант не меняется: исполнение законно, отвергает только проверщик
    assert_eq!(
        call(&m, "stale_after_branch", vec![Value::Bool(false)]),
        Ok(i64v(5))
    );
    assert_eq!(
        call(&m, "stale_after_inner_switch", vec![i64v(1)]),
        Ok(i64v(5))
    );
}

#[test]
fn a_module_with_a_repeated_name_does_not_run() {
    let m = module("ir 1\n\nstruct A { }\n\nenum A { }\n");
    match interp::run_tests(&m, Limits::default()) {
        Err(Stop::InvalidIr(msg)) => assert!(msg.contains("объявлен дважды"), "{}", msg),
        other => panic!("{:?}", other),
    }
}

// ───────── опыт шага 3: ссылки ─────────

/// Программы со ссылками опыта шага 3 (`spec/ir-borrows.md`): ссылки ведут на места, заём
/// кончает `end`, результат `ref(a)` переходит на место аргумента, `await` — обычный вызов.
/// Проверщик их принимает (`tests/verify.rs`).
const REFS: &str = include_str!("ir/refs.ir");

fn pair(a: i64, b: i64) -> Value {
    Value::Struct("Pair".to_string(), vec![Some(i64v(a)), Some(i64v(b))])
}

fn cell(v: i64) -> Value {
    Value::Struct("Cell".to_string(), vec![Some(i64v(v))])
}

fn arr(xs: &[i64]) -> Value {
    Value::Array(xs.iter().map(|x| Some(i64v(*x))).collect())
}

#[test]
fn references_lead_to_places() {
    let m = module(REFS);
    let grid = Value::Struct(
        "Grid".to_string(),
        vec![Some(arr(&[1, 2, 3])), Some(i64v(10))],
    );
    let cases = [
        ("sum_through", vec![pair(1, 2)], 4),
        ("write_through", vec![pair(3, 4), Value::Bool(true)], 51),
        ("write_through", vec![pair(3, 4), Value::Bool(false)], 31),
        ("through_paths", vec![grid, i64v(1)], 17),
        ("reborrow", vec![cell(4)], 10),
        ("swap_through", vec![cell(1), cell(5)], 4),
        (
            "branch_through",
            vec![Value::Bool(true), i64v(1), i64v(2)],
            1,
        ),
        (
            "branch_through",
            vec![Value::Bool(false), i64v(1), i64v(2)],
            2,
        ),
        // заём p.a не мешает забрать p.b: места не пересекаются
        ("sibling", vec![pair(9, 4)], 5),
        // читателей сколько угодно
        ("readers", vec![pair(3, 4)], 10),
        // заём через весь цикл и заём на каждый проход
        ("walk", vec![arr(&[1, 2, 3, 4])], 10),
        ("walk_continue", vec![arr(&[1, 2, 3, 4])], 10),
        // вариант через ссылку; перезаём через копию ссылки
        (
            "via_switch",
            vec![Value::Enum("Opt".to_string(), 0, vec![Some(i64v(7))])],
            7,
        ),
        (
            "via_switch",
            vec![Value::Enum("Opt".to_string(), 1, vec![])],
            0,
        ),
        ("copy_parent", vec![pair(3, 4), Value::Bool(true)], 3),
        ("walk_mut", vec![arr(&[1, 2, 3, 4])], 416),
    ];
    for (func, args, want) in cases {
        assert_eq!(call(&m, func, args), Ok(i64v(want)), "{}", func);
    }
}

#[test]
fn a_reference_result_moves_to_the_argument_place() {
    let m = module(REFS);
    assert_eq!(
        call(&m, "use_first", vec![arr(&[7, 8, 9, 10])]),
        Ok(i64v(7))
    );
    assert_eq!(
        call(&m, "first_via", vec![arr(&[7, 8, 9, 10])]),
        Ok(i64v(7))
    );
    // аргумент — поле записи: ссылка ведёт внутрь этого поля
    let holder =
        |xs: &[i64]| Value::Struct("Holder".to_string(), vec![Some(i64v(0)), Some(arr(xs))]);
    assert_eq!(
        call(&m, "first_field", vec![holder(&[7, 8, 9, 10])]),
        Ok(i64v(7))
    );
    assert_eq!(
        call(&m, "pick_field", vec![holder(&[5, 6, 7, 8]), i64v(2)]),
        Ok(i64v(47))
    );
    assert_eq!(
        call(&m, "pick_field", vec![holder(&[5, 6, -7, 8]), i64v(2)]),
        Ok(i64v(35))
    );
    // a[2] > 0: ссылка на a[2]; иначе a[0] = 1 и ссылка на a[0]
    assert_eq!(
        call(&m, "use_pick", vec![arr(&[5, 6, 7, 8]), i64v(2)]),
        Ok(i64v(5107))
    );
    assert_eq!(
        call(&m, "use_pick", vec![arr(&[5, 6, -7, 8]), i64v(2)]),
        Ok(i64v(100_993))
    );
    // ссылку из интерпретатора вернуть некуда
    invalid_with(
        call(&m, "first", vec![arr(&[1, 2, 3, 4])]),
        "результат — ссылка, вернуть её из интерпретатора некуда",
    );
}

#[test]
fn await_runs_as_a_call() {
    let m = module(REFS);
    assert_eq!(call(&m, "await_read", vec![pair(1, 2)]), Ok(i64v(3)));
    assert_eq!(
        call(&m, "outer", vec![pair(1, 2), pair(10, 20)]),
        Ok(i64v(19))
    );
    assert_eq!(call(&m, "deep", vec![cell(6)]), Ok(i64v(6)));
    let results = interp::run_tests(&m, Limits::default()).expect("модуль исполняется");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].stop, None, "{:?}", results[0]);
}

fn cancelled(m: &Module, func: &str, args: Vec<Value>, at: u64) -> Result<Value, Stop> {
    interp::call_cancelled_at(m, func, args, at, Limits::default())
}

/// Решение 5 опыта: отмена в `await` уничтожает состояние, как выход из области (9.41), —
/// от вызываемой функции к входной, переменные в порядке, обратном объявлению (10.4). Заём
/// кончается раньше, чем уничтожается его место, а перезаём — раньше родителя.
#[test]
fn cancelling_at_an_await_destroys_the_state_in_order() {
    let m = module(REFS);
    let log = |xs: &[&str]| Err(Stop::Cancelled(xs.iter().map(|x| x.to_string()).collect()));
    // первый await — вызов inner: аргументы переданы, тело не начато; q принадлежит inner,
    // а b после возврата значения параметра mut уничтожает outer
    assert_eq!(
        cancelled(&m, "outer", vec![pair(1, 2), pair(10, 20)], 1),
        log(&[
            "inner: drop q",
            "outer: end x",
            "outer: drop b",
            "outer: drop p",
        ])
    );
    // второй await — внутри inner, при живых заёмах r и m
    assert_eq!(
        cancelled(&m, "outer", vec![pair(1, 2), pair(10, 20)], 2),
        log(&[
            "inner: end m",
            "inner: end r",
            "inner: drop q",
            "outer: end x",
            "outer: drop b",
            "outer: drop p",
        ])
    );
    // третьего await нет: вызов кончается как обычно
    assert_eq!(
        cancelled(&m, "outer", vec![pair(1, 2), pair(10, 20)], 3),
        Ok(i64v(19))
    );
    // ссылка объявлена раньше значения: заём на x кончается раньше drop x (случай ревью)
    assert_eq!(
        cancelled(&m, "cancel_ref_declared_first", vec![], 1),
        log(&[
            "cancel_ref_declared_first: end r",
            "cancel_ref_declared_first: drop x",
        ])
    );
    // переменные, объявленные в ветках в одном порядке, отмена уничтожает одинаково на любом
    // пути (поправка к решению 2, 7 декабря 2026)
    for c in [true, false] {
        assert_eq!(
            cancelled(&m, "same_order", vec![Value::Bool(c)], 1),
            log(&["same_order: drop y", "same_order: drop x"]),
            "c = {}",
            c
        );
    }
    // простые части, записанные обратно после слияния, снова делают значения непростыми: p и q
    // объявлены на обоих путях в одном порядке, и отмена уничтожает их одинаково
    for c in [true, false] {
        assert_eq!(
            cancelled(&m, "refill_parts_after_merge", vec![Value::Bool(c)], 1),
            log(&[
                "refill_parts_after_merge: drop q",
                "refill_parts_after_merge: drop p",
            ]),
            "c = {}",
            c
        );
    }
    // копия ссылки, забытая при слиянии, заёма не держит: заём кончается у r, в одном месте
    // на обоих путях и на каждом проходе цикла (повторное ревью, П1)
    for f in ["copy_forgotten_in_branch", "copy_forgotten_declared_before"] {
        for c in [true, false] {
            let at = |x: &str| format!("{}: {}", f, x);
            assert_eq!(
                cancelled(&m, f, vec![Value::Bool(c)], 1),
                Err(Stop::Cancelled(vec![
                    at("drop x"),
                    at("end r"),
                    at("drop y")
                ])),
                "{}, c = {}",
                f,
                c
            );
        }
    }
    for n in 1..=3 {
        assert_eq!(
            cancelled(&m, "copy_forgotten_in_loop", vec![], n),
            log(&[
                "copy_forgotten_in_loop: drop x",
                "copy_forgotten_in_loop: end r",
                "copy_forgotten_in_loop: drop y",
            ]),
            "проход {}",
            n
        );
    }
    // копия из конца тела забыта в заголовке цикла
    for n in 1..=3 {
        assert_eq!(
            cancelled(&m, "copy_forgotten_at_loop_head", vec![], n),
            log(&[
                "copy_forgotten_at_loop_head: drop x",
                "copy_forgotten_at_loop_head: end r",
                "copy_forgotten_at_loop_head: drop y",
            ]),
            "проход {}",
            n
        );
    }
    // забытую копию объявили заново со ссылкой — она снова держит заём
    for c in [true, false] {
        assert_eq!(
            cancelled(&m, "copy_redeclared_holds", vec![Value::Bool(c)], 1),
            log(&[
                "copy_redeclared_holds: end r",
                "copy_redeclared_holds: drop x",
                "copy_redeclared_holds: drop y",
            ]),
            "c = {}",
            c
        );
    }
    // x и y объявлены на всех путях в одном порядке, и во внутреннем слиянии тоже
    for c in [true, false] {
        for d in [true, false] {
            assert_eq!(
                cancelled(
                    &m,
                    "nested_fresh_order",
                    vec![Value::Bool(c), Value::Bool(d)],
                    1
                ),
                log(&["nested_fresh_order: drop y", "nested_fresh_order: drop x"]),
                "c = {}, d = {}",
                c,
                d
            );
        }
    }
    // перенесённая ссылка держит заём: он кончается у неё, а не в порядке начала заёмов
    for c in [true, false] {
        assert_eq!(
            cancelled(
                &m,
                "moved_read_refs",
                vec![pair(1, 2), pair(3, 4), Value::Bool(c)],
                1
            ),
            log(&["moved_read_refs: end s", "moved_read_refs: end r"]),
            "c = {}",
            c
        );
    }
    // параметр чтения функции не принадлежит
    assert_eq!(
        cancelled(&m, "await_read", vec![pair(1, 2)], 1),
        log(&["await_read: end r"])
    );
    // держатель перезайма объявлен раньше родителя, а перезаём всё равно кончается первым
    assert_eq!(
        cancelled(&m, "deep", vec![cell(6)], 1),
        log(&["deep: end r", "deep: end m", "deep: drop c"])
    );
    assert_eq!(
        cancelled(&m, "use_first", vec![arr(&[7, 8, 9, 10])], 1),
        Ok(i64v(7))
    );
}

/// Неверное исполнение ссылок — остановка «неверный IR», а не авария: ссылка пережила бы своё
/// место, держатель кончившегося займа, запись через ссылку для чтения, заём к концу функции.
const REFS_INVALID: &str = r##"ir 1

struct Pair { a: i64, b: i64 }

struct Cell { v: i64 }

func bump_cell(c: Cell mut) {
  t0: i64 = copy c.v
  c.v = add.i64(copy t0, const 1)
}

func first(a: Array[i64, 4]) -> ref(a) i64 {
  r: ref i64 = borrow a[0]
  return copy r
}

func use_after_end(p: Pair take) -> i64 {
  r: ref i64 = borrow p.a
  end r
  t0: i64 = copy *r
  drop p
  return copy t0
}

func use_copy_after_end(p: Pair take) -> i64 {
  r: ref i64 = borrow p.a
  r2: ref i64 = copy r
  end r2
  t0: i64 = copy *r
  drop p
  return copy t0
}

func copy_holder_after_end(p: Pair take) -> i64 {
  r: ref i64 = borrow p.a
  end r
  r2: ref i64 = copy r
  drop p
  return const 0
}

func end_twice(p: Pair take) {
  r: ref i64 = borrow p.a
  r2: ref i64 = copy r
  end r
  end r2
  drop p
}

func end_not_ref(a: i64) {
  end a
}

func move_under_loan(p: Pair take) -> i64 {
  r: ref i64 = borrow p.a
  q: Pair = move p
  end r
  drop q
  return const 0
}

func drop_under_loan(p: Pair take) {
  r: ref i64 = borrow p.a
  drop p
  end r
}

func drop_part_under_loan(p: Pair take) {
  r: ref Pair = borrow p
  drop p.a
  end r
  drop p
}

func redeclare_under_loan() {
  x: i64 = const 1
  r: ref i64 = borrow x
  x: i64 = const 2
  end r
}

func move_arg_under_result(a: Array[i64, 4] take) -> i64 {
  x: ref i64 = call first(borrow a)
  b: Array[i64, 4] = move a
  end x
  drop b
  return const 0
}

func write_through_read(p: Pair take) {
  r: ref i64 = borrow p.a
  *r = const 1
  end r
  drop p
}

func mut_borrow_through_read(p: Pair take) {
  r: ref Pair = borrow p
  m: mut ref i64 = borrow mut *r.a
  end m
  end r
  drop p
}

func mut_arg_through_read(c: Cell take) {
  r: ref Cell = borrow c
  call bump_cell(borrow mut *r)
  end r
  drop c
}

func swap_through_read(c: Cell take, d: Cell take) {
  r: ref Cell = borrow c
  swap *r, d
  end r
  drop c
  drop d
}

func move_through_ref(c: Cell take) {
  m: mut ref Cell = borrow mut c
  d: Cell = move *m
  end m
  drop d
  drop c
}

func drop_through_ref(c: Cell take) {
  m: mut ref Cell = borrow mut c
  drop *m
  end m
  drop c
}

func copy_mut_ref(p: Pair take) {
  m: mut ref i64 = borrow mut p.a
  m2: mut ref i64 = copy m
  end m
  drop p
}

func use_moved_mut_ref(p: Pair take) -> i64 {
  m: mut ref i64 = borrow mut p.a
  m2: mut ref i64 = move m
  t0: i64 = copy *m
  end m2
  drop p
  return copy t0
}

func end_parent_first(c: Cell take) {
  m: mut ref Cell = borrow mut c
  r: ref i64 = borrow *m.v
  end m
  end r
  drop c
}

func end_parent_of_result(a: Array[i64, 4] take) -> i64 {
  r: ref Array[i64, 4] = borrow a
  x: ref i64 = call first(borrow *r)
  end r
  end x
  drop a
  return const 0
}

func loan_left_open(p: Pair) -> i64 {
  r: ref i64 = borrow p.a
  t0: i64 = copy *r
  return copy t0
}

func holder_dropped(p: Pair) {
  r: ref i64 = borrow p.a
  drop r
}

func ref_to_local(a: i64) -> ref(a) i64 {
  x: i64 = const 1
  r: ref i64 = borrow x
  return copy r
}

func ref_wrong_param(a: i64, b: i64) -> ref(a) i64 {
  r: ref i64 = borrow b
  return copy r
}

func ref_no_source(a: i64) -> ref i64 {
  r: ref i64 = borrow a
  return copy r
}

func ref_bad_source(a: i64) -> ref(b) i64 {
  r: ref i64 = borrow a
  return copy r
}

func ref_into_mut(a: i64 mut) -> ref(a) i64 {
  r: ref i64 = borrow a
  return copy r
}

func mut_into_read(a: i64) -> mut ref(a) i64 {
  m: mut ref i64 = borrow mut a
  return move m
}

func ref_into_take(a: i64 take) -> ref(a) i64 {
  r: ref i64 = borrow a
  return copy r
}

func call_ref_to_local() -> i64 {
  y: i64 = const 5
  x: ref i64 = call ref_to_local(borrow y)
  t0: i64 = copy *x
  end x
  return copy t0
}

func call_ref_wrong_param() -> i64 {
  y: i64 = const 5
  z: i64 = const 6
  x: ref i64 = call ref_wrong_param(borrow y, borrow z)
  t0: i64 = copy *x
  end x
  return copy t0
}

func call_ref_no_source() -> i64 {
  y: i64 = const 5
  x: ref i64 = call ref_no_source(borrow y)
  end x
  return const 0
}

func call_ref_bad_source() -> i64 {
  y: i64 = const 5
  x: ref i64 = call ref_bad_source(borrow y)
  end x
  return const 0
}

func call_ref_into_mut() -> i64 {
  y: i64 = const 5
  x: ref i64 = call ref_into_mut(borrow mut y)
  end x
  return const 0
}

func call_mut_into_read() -> i64 {
  y: i64 = const 5
  x: mut ref i64 = call mut_into_read(borrow y)
  end x
  return const 0
}

func call_ref_into_take() -> i64 {
  y: i64 = const 5
  x: ref i64 = call ref_into_take(copy y)
  end x
  return const 0
}

func copy_arg_for_result() -> i64 {
  y: Array[i64, 4] = array(const 1, const 2, const 3, const 4)
  x: ref i64 = call first(copy y)
  t0: i64 = copy *x
  end x
  return copy t0
}

func ref_param(r: ref i64) -> i64 {
  return const 0
}

func tuple_with_ref() {
  local x: (ref i64, i64)
}

func ref_to_ref() {
  local x: ref ref i64
}

func local_with_source(a: i64) {
  r: ref(a) i64 = borrow a
  end r
}

func borrow_kind_mismatch(p: Pair take) {
  r: ref i64 = borrow mut p.a
  end r
  drop p
}

func borrow_target_mismatch(p: Pair take) {
  r: ref i64 = borrow p
  end r
  drop p
}

func borrow_empty(p: Pair take) {
  q: Pair = move p
  r: ref Pair = borrow p
  end r
  drop q
}

func borrow_partial(p: Pair take) {
  t: i64 = move p.a
  r: ref Pair = borrow p
  end r
  drop p
}

func mut_borrow_read_param(a: i64) {
  m: mut ref i64 = borrow mut a
  end m
}

func ref_as_condition(f: bool) {
  r: ref bool = borrow f
  if r { } else { } [held:] [loans: r = f]
  end r
}

func deref_non_ref(a: i64) -> i64 {
  t: i64 = copy *a
  return copy t
}

func write_under_read(p: Pair take) {
  r: ref i64 = borrow p.a
  p.a = const 1
  end r
  drop p
}

func read_under_mut(p: Pair take) -> i64 {
  m: mut ref i64 = borrow mut p.a
  t0: i64 = copy p.a
  end m
  drop p
  return copy t0
}

func two_mut(p: Pair take) {
  m: mut ref i64 = borrow mut p.a
  m2: mut ref i64 = borrow mut p.a
  end m2
  end m
  drop p
}

func mut_under_read(p: Pair take) {
  r: ref Pair = borrow p
  m: mut ref i64 = borrow mut p.b
  end m
  end r
  drop p
}

func swap_under_read(c: Cell take, d: Cell take) {
  r: ref Cell = borrow c
  swap c, d
  end r
  drop c
  drop d
}

func mut_arg_under_read(c: Cell take) {
  r: ref Cell = borrow c
  call bump_cell(borrow mut c)
  end r
  drop c
}

func parent_write_under_child(c: Cell take) {
  m: mut ref Cell = borrow mut c
  r: ref i64 = borrow *m.v
  *m.v = const 1
  end r
  end m
  drop c
}

func parent_read_under_mut_child(c: Cell take) -> i64 {
  m: mut ref Cell = borrow mut c
  m2: mut ref i64 = borrow mut *m.v
  t0: i64 = copy *m.v
  end m2
  end m
  drop c
  return copy t0
}

func index_under_mut(a: Array[i64, 4]) -> i64 {
  i: i64 = const 0
  m: mut ref i64 = borrow mut i
  t0: i64 = copy a[i]
  end m
  return copy t0
}

func condition_under_mut(f: bool take) {
  m: mut ref bool = borrow mut f
  if f { } else { } [held:] [loans: m = mut f]
  end m
}
"##;

#[test]
fn reference_misuse_is_invalid_ir() {
    let m = module(REFS_INVALID);
    let cases: [(&str, Vec<Value>, &str); 52] = [
        (
            "use_after_end",
            vec![pair(1, 2)],
            "заём r кончился, r больше не годится",
        ),
        (
            "use_copy_after_end",
            vec![pair(1, 2)],
            "заём r кончился, r больше не годится",
        ),
        (
            "copy_holder_after_end",
            vec![pair(1, 2)],
            "заём r кончился, r больше не годится",
        ),
        ("end_twice", vec![pair(1, 2)], "end r2 — заём r уже кончился"),
        ("end_not_ref", vec![i64v(1)], "end a — в a нет ссылки"),
        (
            "move_under_loan",
            vec![pair(1, 2)],
            "move p при живом займе r — ссылка пережила бы своё место",
        ),
        (
            "drop_under_loan",
            vec![pair(1, 2)],
            "drop p при живом займе r — ссылка пережила бы своё место",
        ),
        (
            "drop_part_under_loan",
            vec![pair(1, 2)],
            "drop p.a при живом займе r",
        ),
        (
            "redeclare_under_loan",
            vec![],
            "x объявлена заново при живом займе r — ссылка пережила бы своё место",
        ),
        (
            "move_arg_under_result",
            vec![arr(&[1, 2, 3, 4])],
            "move a при живом займе x",
        ),
        (
            "write_through_read",
            vec![pair(1, 2)],
            "запись в *r: r — ссылка для чтения",
        ),
        (
            "mut_borrow_through_read",
            vec![pair(1, 2)],
            "borrow mut *r.a: r — ссылка для чтения",
        ),
        (
            "mut_arg_through_read",
            vec![cell(1)],
            "borrow mut *r: r — ссылка для чтения",
        ),
        (
            "swap_through_read",
            vec![cell(1), cell(2)],
            "swap *r: r — ссылка для чтения",
        ),
        (
            "move_through_ref",
            vec![cell(1)],
            "move *m: через ссылку значение не забирают",
        ),
        (
            "drop_through_ref",
            vec![cell(1)],
            "drop *m: через ссылку значение не уничтожают",
        ),
        (
            "copy_mut_ref",
            vec![pair(1, 2)],
            "copy m: тип mut ref i64 не простой",
        ),
        ("use_moved_mut_ref", vec![pair(1, 2)], "в m нет ссылки"),
        (
            "end_parent_first",
            vec![cell(1)],
            "end m — жив перезаём r, он пережил бы родителя",
        ),
        (
            "end_parent_of_result",
            vec![arr(&[1, 2, 3, 4])],
            "end r — жив перезаём x, он пережил бы родителя",
        ),
        ("loan_left_open", vec![pair(1, 2)], "заём r не кончен"),
        ("holder_dropped", vec![pair(1, 2)], "заём r не кончен"),
        (
            "call_ref_to_local",
            vec![],
            "результат ведёт на локальную переменную x: ссылка пережила бы своё место, а в сигнатуре — ref(a)",
        ),
        (
            "call_ref_wrong_param",
            vec![],
            "результат ведёт внутрь параметра b, а в сигнатуре — ref(a)",
        ),
        (
            "call_ref_no_source",
            vec![],
            "не назван параметр, внутрь которого ведёт ссылка",
        ),
        ("call_ref_bad_source", vec![], "нет параметра b"),
        ("call_ref_into_mut", vec![], "параметр a не для чтения"),
        ("call_mut_into_read", vec![], "параметр a не mut"),
        ("call_ref_into_take", vec![], "параметр a не для чтения"),
        (
            "copy_arg_for_result",
            vec![],
            "результат ведёт внутрь параметра a, а аргумент передан не заимствованием",
        ),
        (
            "ref_param",
            vec![i64v(1)],
            "тип ref i64 — ссылки бывают только у переменных функции и в её результате",
        ),
        (
            "tuple_with_ref",
            vec![],
            "ссылки бывают только у переменных функции",
        ),
        ("ref_to_ref", vec![], "ссылки бывают только у переменных функции"),
        (
            "local_with_source",
            vec![i64v(1)],
            "источник (a) пишется только у результата функции",
        ),
        (
            "borrow_kind_mismatch",
            vec![pair(1, 2)],
            "borrow mut p.a: заимствование даёт mut ref, а тип — ref i64",
        ),
        (
            "borrow_target_mismatch",
            vec![pair(1, 2)],
            "borrow p: место типа Pair, а ссылка на i64",
        ),
        ("borrow_empty", vec![pair(1, 2)], "в p нет значения"),
        (
            "borrow_partial",
            vec![pair(1, 2)],
            "в p часть значения перемещена",
        ),
        (
            "mut_borrow_read_param",
            vec![i64v(1)],
            "borrow mut a: a — параметр для чтения",
        ),
        (
            "ref_as_condition",
            vec![Value::Bool(true)],
            "r — не вариант и не целое, символ или bool",
        ),
        (
            "deref_non_ref",
            vec![i64v(1)],
            "a — не ссылка, места *a нет",
        ),
        (
            "first",
            vec![arr(&[1, 2, 3, 4])],
            "вернуть её из интерпретатора некуда",
        ),
        // исключительность: правила 2, 3 и 5
        (
            "write_under_read",
            vec![pair(1, 2)],
            "запись в p.a: место под живым займом для чтения r — его только читают",
        ),
        (
            "read_under_mut",
            vec![pair(1, 2)],
            "copy p.a: место под живым изменяемым займом m — к нему обращаются только через его ссылку",
        ),
        (
            "two_mut",
            vec![pair(1, 2)],
            "borrow mut p.a: место под живым изменяемым займом m",
        ),
        (
            "mut_under_read",
            vec![pair(1, 2)],
            "borrow mut p.b: место под живым займом для чтения r",
        ),
        (
            "swap_under_read",
            vec![cell(1), cell(2)],
            "swap c: место под живым займом для чтения r",
        ),
        (
            "mut_arg_under_read",
            vec![cell(1)],
            "borrow mut c: место под живым займом для чтения r",
        ),
        (
            "parent_write_under_child",
            vec![cell(1)],
            "запись в *m.v: место под живым займом для чтения r",
        ),
        (
            "parent_read_under_mut_child",
            vec![cell(1)],
            "copy *m.v: место под живым изменяемым займом m2",
        ),
        (
            "index_under_mut",
            vec![arr(&[1, 2, 3, 4])],
            "номер элемента i: место под живым изменяемым займом m",
        ),
        (
            "condition_under_mut",
            vec![Value::Bool(true)],
            "чтение f: место под живым изменяемым займом m",
        ),
    ];
    for (func, args, fragment) in cases {
        invalid_with(call(&m, func, args), fragment);
    }
}

/// Ссылки бывают только у переменных функции и в её результате: модуль со ссылкой в поле
/// записи или в варианте не исполняется.
#[test]
fn references_stay_out_of_data_types() {
    let cases = [
        (
            "struct S { r: ref i64 }",
            "поле S.r: тип ref i64 — ссылки бывают только у переменных функции",
        ),
        (
            "enum E { A(mut ref i64), B }",
            "вариант E.A: тип mut ref i64",
        ),
    ];
    for (decl, fragment) in cases {
        let m = module(&format!("ir 1\n\n{}\n", decl));
        match interp::run_tests(&m, Limits::default()) {
            Err(Stop::InvalidIr(msg)) => assert!(msg.contains(fragment), "{}", msg),
            other => panic!("{}: {:?}", decl, other),
        }
    }
}
