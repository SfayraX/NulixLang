//! Деление по таблице 16.48 `spec/nulix.md`: путь от исходника до IR и интерпретатора и
//! исполняемая модель охранных проверок на целях (16.44).
//!
//! Backend'а ещё нет, поэтому цели здесь — модели инструкций по руководствам, а не машинный код:
//! - x86, `idiv` и `div` (руководство Intel, IDIV и DIV): делимое вдвое шире операнда; если
//!   делитель 0 или частное не помещается в операнд — исключение #DE. Остаток со знаком делимого.
//! - AArch64, `sdiv` и `udiv` (псевдокод Arm A64): только 32 и 64 бита; при нулевом делителе
//!   результат 0, иначе частное с округлением к нулю, от которого остаются младшие биты
//!   регистра, — `MIN / -1` даёт `MIN`; исключений нет. Остаток — `msub`: n − q·m в ширине
//!   регистра.
//!
//! Из инструкций и охранных проверок собраны переводы `div` и `rem` IR, и каждый сверяется с
//! эталоном — интерпретатором (`interp::eval_op`): все пары значений `i8` и `u8`, у типов шире —
//! крайние значения и случайные пары. Охрана надёжна, если перевод не пропускает аварию эталона,
//! и полна, если не останавливает программу там, где эталон даёт значение. Переводы без нужной
//! охраны обязаны расходиться с эталоном ровно на предсказанных парах: так тест показывает,
//! зачем каждая охрана.

use nulixc::interp::{self, eval_op, Limits, Stop, Value};
use nulixc::ir::{Op, Scalar};

// ───────── путь от исходника ─────────

#[test]
fn division_goes_from_source_to_one_ir_operation() {
    let text = "func div8(a: i8, b: i8) -> i8 {
\ta / b
}
func rem8(a: i8, b: i8) -> i8 {
\ta % b
}
test \"деление на ноль\" {
\tlet x = div8(1, 0)
}
test \"остаток на ноль\" {
\tlet x = rem8(1, 0)
}
test \"MIN / -1\" {
\tlet x = div8(-128, -1)
}
test \"MIN % -1\" {
\tassert rem8(-128, -1) == 0
}
test \"к нулю\" {
\tassert div8(-7, 2) == -3 and rem8(-7, 2) == -1
}
";
    let module = nulixc::stack::run(move || {
        let file = nulixc::parser::parse_file(text).expect("разбор");
        let program = nulixc::check::check(&file).expect("проверка");
        let m = nulixc::lower::lower(&program).expect("перевод");
        nulixc::verify::verify(&m).expect("проверщик");
        m
    });
    // в IR деление — одна операция: аварии — часть её смысла, охрану решает специализация
    let ir = nulixc::ir_text::print(&module);
    for (name, op) in [("div8", "div.i8"), ("rem8", "rem.i8")] {
        let start = ir.find(&format!("func {}(", name)).expect("функция в IR");
        let body = &ir[start..start + ir[start..].find("\n}\n").unwrap()];
        assert_eq!(body.matches(op).count(), 1, "{}", body);
        assert!(body.contains("uses (crash)"), "{}", body);
        assert!(
            !body.contains("if ") && !body.contains("crash \""),
            "{}",
            body
        );
    }
    let results = interp::run_tests(&module, Limits::default()).expect("модуль исполняется");
    let got: Vec<(String, Option<String>)> = results
        .into_iter()
        .map(|r| {
            let stop = r.stop.map(|s| match s {
                Stop::Crash(msg) => msg,
                other => format!("{:?}", other),
            });
            (r.name, stop)
        })
        .collect();
    let want: Vec<(String, Option<String>)> = vec![
        (
            "деление на ноль".into(),
            Some("деление на ноль: div.i8(1, 0)".into()),
        ),
        (
            "остаток на ноль".into(),
            Some("деление на ноль: rem.i8(1, 0)".into()),
        ),
        (
            "MIN / -1".into(),
            Some("переполнение: div.i8(-128, -1)".into()),
        ),
        ("MIN % -1".into(), None),
        ("к нулю".into(), None),
    ];
    assert_eq!(got, want);
}

// ───────── модель целей ─────────

/// Итог операции: значение или авария своего вида (9.56).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Outcome {
    Value(i128),
    Crash(Kind),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    DivByZero,
    Overflow,
}

use Kind::*;
use Outcome::*;

/// Тип IR: ширина и знак.
#[derive(Clone, Copy, Debug)]
struct Int {
    bits: u32,
    signed: bool,
    scalar: Scalar,
}

impl Int {
    fn min(self) -> i128 {
        if self.signed {
            -(1i128 << (self.bits - 1))
        } else {
            0
        }
    }
    fn max(self) -> i128 {
        if self.signed {
            (1i128 << (self.bits - 1)) - 1
        } else {
            (1i128 << self.bits) - 1
        }
    }
    /// Младшие `bits` битов `v` как значение этого типа.
    fn wrap(self, v: i128) -> i128 {
        wrap(v, self.bits, self.signed)
    }
}

fn wrap(v: i128, bits: u32, signed: bool) -> i128 {
    let m = (1i128 << bits) - 1;
    let low = v & m;
    if signed && low >> (bits - 1) == 1 {
        low - (1i128 << bits)
    } else {
        low
    }
}

const I8: Int = Int {
    bits: 8,
    signed: true,
    scalar: Scalar::I8,
};
const I16: Int = Int {
    bits: 16,
    signed: true,
    scalar: Scalar::I16,
};
const I32: Int = Int {
    bits: 32,
    signed: true,
    scalar: Scalar::I32,
};
const I64: Int = Int {
    bits: 64,
    signed: true,
    scalar: Scalar::I64,
};
const U8: Int = Int {
    bits: 8,
    signed: false,
    scalar: Scalar::U8,
};
const U16: Int = Int {
    bits: 16,
    signed: false,
    scalar: Scalar::U16,
};
const U32: Int = Int {
    bits: 32,
    signed: false,
    scalar: Scalar::U32,
};
const U64: Int = Int {
    bits: 64,
    signed: false,
    scalar: Scalar::U64,
};

/// Эталон — интерпретатор IR.
fn reference(op: Op, t: Int, a: i128, b: i128) -> Outcome {
    match eval_op(
        op,
        t.scalar,
        &[Value::Int(t.scalar, a), Value::Int(t.scalar, b)],
    ) {
        Ok(Value::Int(_, r)) => Value(r),
        Err(Stop::Crash(msg)) if msg.starts_with("деление на ноль") => {
            Crash(DivByZero)
        }
        Err(Stop::Crash(msg)) if msg.starts_with("переполнение") => Crash(Overflow),
        other => panic!("{:?} {:?} {} {}: {:?}", op, t, a, b, other),
    }
}

/// Итог инструкции x86: частное и остаток или исключение #DE.
enum X86 {
    Pair(i128, i128),
    DivideError,
}

/// `idiv` (знаковое) или `div` с операндом ширины `w`: делимое — `a`, расширенное до 2w битов
/// знаком или нулями, поэтому его значение — само `a`.
fn x86_divide(w: u32, signed: bool, a: i128, b: i128) -> X86 {
    if b == 0 {
        return X86::DivideError;
    }
    let (q, r) = (a / b, a % b);
    let (lo, hi) = if signed {
        (-(1i128 << (w - 1)), (1i128 << (w - 1)) - 1)
    } else {
        (0, (1i128 << w) - 1)
    };
    if q < lo || q > hi {
        return X86::DivideError;
    }
    X86::Pair(q, r)
}

/// `sdiv` или `udiv` AArch64 в регистре ширины `ds` (32 или 64): при нулевом делителе 0, иначе
/// частное с округлением к нулю, усечённое до ширины регистра.
fn a64_divide(ds: u32, signed: bool, n: i128, m: i128) -> i128 {
    if m == 0 {
        return 0;
    }
    wrap(n / m, ds, signed)
}

/// `msub`: n − q·m в ширине регистра.
fn a64_msub(ds: u32, signed: bool, q: i128, m: i128, n: i128) -> i128 {
    wrap(n - q * m, ds, signed)
}

/// Ширина регистра AArch64 для типа: `i8`–`i32` и `u8`–`u32` — 32 бита, остальные — 64.
fn a64_reg(t: Int) -> u32 {
    if t.bits <= 32 {
        32
    } else {
        64
    }
}

/// Как среда превращает #DE в аварию: по делителю, как ядро Windows NT, или всегда как деление
/// на ноль, как Windows 95.
#[derive(Clone, Copy)]
enum Handler {
    ByDivisor,
    AlwaysDivByZero,
}

fn x86_trap(h: Handler, b: i128) -> Outcome {
    match h {
        Handler::ByDivisor if b != 0 => Crash(Overflow),
        _ => Crash(DivByZero),
    }
}

/// Перевод операции IR в инструкции цели — с охраной или без.
type Lowering = fn(Int, i128, i128) -> Outcome;

// x86: операнд той же ширины, что тип IR; #DE становится аварией
fn x86_div_native(t: Int, a: i128, b: i128) -> Outcome {
    match x86_divide(t.bits, t.signed, a, b) {
        X86::Pair(q, _) => Value(q),
        X86::DivideError => x86_trap(Handler::ByDivisor, b),
    }
}
fn x86_div_native_coarse_handler(t: Int, a: i128, b: i128) -> Outcome {
    match x86_divide(t.bits, t.signed, a, b) {
        X86::Pair(q, _) => Value(q),
        X86::DivideError => x86_trap(Handler::AlwaysDivByZero, b),
    }
}
fn x86_rem_native(t: Int, a: i128, b: i128) -> Outcome {
    match x86_divide(t.bits, t.signed, a, b) {
        X86::Pair(_, r) => Value(r),
        X86::DivideError => x86_trap(Handler::ByDivisor, b),
    }
}
// охрана полноты: остаток от деления на −1 — всегда 0, и `idiv` не вызывается
fn x86_rem_native_guarded(t: Int, a: i128, b: i128) -> Outcome {
    if t.signed && b == -1 {
        return Value(0);
    }
    x86_rem_native(t, a, b)
}
// x86: `i8` и `i16` расширяются до 32 битов, результат — младшие биты
fn x86_div_widened(t: Int, a: i128, b: i128) -> Outcome {
    match x86_divide(32, t.signed, a, b) {
        X86::Pair(q, _) => Value(t.wrap(q)),
        X86::DivideError => x86_trap(Handler::ByDivisor, b),
    }
}
// охрана надёжности: в 32 битах `MIN / -1` типа уже не переполняет `idiv`
fn x86_div_widened_guarded(t: Int, a: i128, b: i128) -> Outcome {
    if t.signed && a == t.min() && b == -1 {
        return Crash(Overflow);
    }
    x86_div_widened(t, a, b)
}
fn x86_rem_widened(t: Int, a: i128, b: i128) -> Outcome {
    match x86_divide(32, t.signed, a, b) {
        X86::Pair(_, r) => Value(t.wrap(r)),
        X86::DivideError => x86_trap(Handler::ByDivisor, b),
    }
}

// AArch64: инструкции не останавливаются, аварии даёт только охрана
fn a64_div(t: Int, a: i128, b: i128) -> Outcome {
    Value(t.wrap(a64_divide(a64_reg(t), t.signed, a, b)))
}
fn a64_div_guarded(t: Int, a: i128, b: i128) -> Outcome {
    if b == 0 {
        return Crash(DivByZero);
    }
    if t.signed && a == t.min() && b == -1 {
        return Crash(Overflow);
    }
    a64_div(t, a, b)
}
fn a64_rem(t: Int, a: i128, b: i128) -> Outcome {
    let ds = a64_reg(t);
    let q = a64_divide(ds, t.signed, a, b);
    Value(t.wrap(a64_msub(ds, t.signed, q, b, a)))
}
fn a64_rem_guarded(t: Int, a: i128, b: i128) -> Outcome {
    if b == 0 {
        return Crash(DivByZero);
    }
    a64_rem(t, a, b)
}

/// Перевод и пары, на которых он обязан расходиться с эталоном (пусто — совпадает везде).
struct Case {
    name: &'static str,
    op: Op,
    types: &'static [Int],
    lower: Lowering,
    differs: fn(Int, i128, i128) -> bool,
}

fn never(_: Int, _: i128, _: i128) -> bool {
    false
}
fn min_by_minus_one(t: Int, a: i128, b: i128) -> bool {
    t.signed && a == t.min() && b == -1
}
fn by_zero(_: Int, _: i128, b: i128) -> bool {
    b == 0
}
fn by_zero_or_min_by_minus_one(t: Int, a: i128, b: i128) -> bool {
    by_zero(t, a, b) || min_by_minus_one(t, a, b)
}

const ALL: &[Int] = &[I8, I16, I32, I64, U8, U16, U32, U64];
const NARROW: &[Int] = &[I8, I16, U8, U16];
const SIGNED: &[Int] = &[I8, I16, I32, I64];

fn cases() -> Vec<Case> {
    vec![
        // x86
        Case {
            name: "x86 div: idiv той же ширины, #DE по делителю",
            op: Op::Div,
            types: ALL,
            lower: x86_div_native,
            differs: never,
        },
        Case {
            name: "x86 div: idiv той же ширины, #DE всегда «деление на ноль»",
            op: Op::Div,
            types: SIGNED,
            lower: x86_div_native_coarse_handler,
            differs: min_by_minus_one,
        },
        Case {
            name: "x86 rem: idiv той же ширины без охраны",
            op: Op::Rem,
            types: SIGNED,
            lower: x86_rem_native,
            differs: min_by_minus_one,
        },
        Case {
            name: "x86 rem: idiv той же ширины, охрана «делитель −1 — 0»",
            op: Op::Rem,
            types: ALL,
            lower: x86_rem_native_guarded,
            differs: never,
        },
        Case {
            name: "x86 div: i8 и i16 в 32 битах без охраны",
            op: Op::Div,
            types: NARROW,
            lower: x86_div_widened,
            differs: min_by_minus_one,
        },
        Case {
            name: "x86 div: i8 и i16 в 32 битах, охрана MIN / −1",
            op: Op::Div,
            types: NARROW,
            lower: x86_div_widened_guarded,
            differs: never,
        },
        Case {
            name: "x86 rem: i8 и i16 в 32 битах без охраны",
            op: Op::Rem,
            types: NARROW,
            lower: x86_rem_widened,
            differs: never,
        },
        // AArch64
        Case {
            name: "AArch64 div: sdiv/udiv без охраны",
            op: Op::Div,
            types: ALL,
            lower: a64_div,
            differs: by_zero_or_min_by_minus_one,
        },
        Case {
            name: "AArch64 div: охрана «делитель 0» и MIN / −1",
            op: Op::Div,
            types: ALL,
            lower: a64_div_guarded,
            differs: never,
        },
        Case {
            name: "AArch64 rem: sdiv/udiv и msub без охраны",
            op: Op::Rem,
            types: ALL,
            lower: a64_rem,
            differs: by_zero,
        },
        Case {
            name: "AArch64 rem: охрана «делитель 0»",
            op: Op::Rem,
            types: ALL,
            lower: a64_rem_guarded,
            differs: never,
        },
    ]
}

/// Пары для сверки: у 8-битных — все, у шире — крайние значения попарно и случайные пары,
/// в том числе с делителями 0 и −1.
fn pairs(t: Int) -> Vec<(i128, i128)> {
    if t.bits == 8 {
        let mut out = Vec::new();
        for a in t.min()..=t.max() {
            for b in t.min()..=t.max() {
                out.push((a, b));
            }
        }
        return out;
    }
    let (lo, hi) = (t.min(), t.max());
    let mut edges = vec![lo, lo + 1, 0, 1, 2, hi - 1, hi, hi / 2, hi / 3 + 1];
    if t.signed {
        edges.extend([-1, -2, lo / 2, -(hi / 3) - 1]);
    }
    let mut out = Vec::new();
    for &a in &edges {
        for &b in &edges {
            out.push((a, b));
        }
    }
    let mut seed: u64 = 0x9E37_79B9_7F4A_7C15 ^ t.bits as u64 ^ if t.signed { 1 } else { 0 };
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let span = (hi - lo + 1) as u128;
    let mut any = || lo + ((next() as u128 * 0x1_0000_0001 % span) as i128);
    for k in 0..30_000 {
        let a = any();
        let b = match k % 10 {
            0 => 0,
            1 if t.signed => -1,
            _ => any(),
        };
        out.push((a, b));
    }
    out
}

/// Как перевод разошёлся с эталоном на одной паре.
#[derive(Debug, PartialEq, Eq, Hash, Clone, Copy, PartialOrd, Ord)]
enum Miss {
    /// Эталон — авария, перевод — значение: охрана не надёжна.
    MissedCrash,
    /// Эталон — значение, перевод — авария: охрана не полна.
    SpuriousCrash,
    WrongValue,
    WrongKind,
}

fn classify(want: Outcome, got: Outcome) -> Option<Miss> {
    match (want, got) {
        _ if want == got => None,
        (Crash(_), Value(_)) => Some(Miss::MissedCrash),
        (Value(_), Crash(_)) => Some(Miss::SpuriousCrash),
        (Value(_), Value(_)) => Some(Miss::WrongValue),
        (Crash(_), Crash(_)) => Some(Miss::WrongKind),
    }
}

#[test]
fn guards_on_targets_are_sound_and_complete() {
    let mut report = Vec::new();
    for case in cases() {
        for &t in case.types {
            let mut misses: std::collections::BTreeMap<Miss, usize> = Default::default();
            let mut checked = 0usize;
            for (a, b) in pairs(t) {
                checked += 1;
                let want = reference(case.op, t, a, b);
                let got = (case.lower)(t, a, b);
                let miss = classify(want, got);
                assert_eq!(
                    miss.is_some(),
                    (case.differs)(t, a, b),
                    "{} на {:?}: {} и {} — эталон {:?}, перевод {:?}",
                    case.name,
                    t.scalar,
                    a,
                    b,
                    want,
                    got
                );
                if let Some(m) = miss {
                    *misses.entry(m).or_default() += 1;
                }
            }
            report.push(format!(
                "{} — {}: пар {}, расхождений {:?}",
                case.name,
                t.scalar.name(),
                checked,
                misses
            ));
        }
    }
    for line in &report {
        println!("{}", line);
    }
}

#[test]
fn eight_bit_misses_are_exactly_the_predicted_pairs() {
    // все пары i8 и u8: сколько расхождений у переводов без нужной охраны
    let count = |lower: Lowering, op: Op, t: Int| {
        let mut n: std::collections::BTreeMap<Miss, usize> = Default::default();
        for (a, b) in pairs(t) {
            if let Some(m) = classify(reference(op, t, a, b), lower(t, a, b)) {
                *n.entry(m).or_default() += 1;
            }
        }
        n.into_iter().collect::<Vec<_>>()
    };
    // x86: остаток MIN % −1 останавливает процессор — охрана не полна
    assert_eq!(
        count(x86_rem_native, Op::Rem, I8),
        vec![(Miss::SpuriousCrash, 1)]
    );
    // x86: #DE без различения вида — MIN / −1 названо делением на ноль
    assert_eq!(
        count(x86_div_native_coarse_handler, Op::Div, I8),
        vec![(Miss::WrongKind, 1)]
    );
    // x86: в 32 битах MIN / −1 для i8 не переполняется — авария пропущена
    assert_eq!(
        count(x86_div_widened, Op::Div, I8),
        vec![(Miss::MissedCrash, 1)]
    );
    // AArch64: 256 делений на ноль дают 0 и MIN / −1 даёт MIN — авария пропущена 257 раз
    assert_eq!(count(a64_div, Op::Div, I8), vec![(Miss::MissedCrash, 257)]);
    assert_eq!(count(a64_div, Op::Div, U8), vec![(Miss::MissedCrash, 256)]);
    // AArch64: остаток при делителе 0 — делимое; MIN % −1 msub даёт верный 0
    assert_eq!(count(a64_rem, Op::Rem, I8), vec![(Miss::MissedCrash, 256)]);
    assert_eq!(count(a64_rem, Op::Rem, U8), vec![(Miss::MissedCrash, 256)]);
}
