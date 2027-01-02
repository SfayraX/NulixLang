//! Интерпретатор IR — эталон смысла.
//!
//! Исполняет IR буквально, инструкция за инструкцией, по правилам `spec/ir-core.md`, раздел 3.
//! Аварии Nulix — `Stop::Crash`. Если IR нарушает правило, которое должен проверить проверщик,
//! интерпретатор не гадает, а останавливается с `Stop::InvalidIr`. Записанные состояния
//! `[held: …]` он не читает: их сверяет проверщик. Владение он проверяет там, где без этого
//! нельзя исполнять: пустое место, копия непростого значения, запись поверх значения,
//! неотданное значение в конце функции.
//!
//! Ссылки опыта шага 3 (`spec/ir-borrows.md`) ведут на места в кадре функции, заём кончает
//! инструкция `end`, а `await` исполняется как обычный вызов. Неверный IR — ссылка, которая
//! пережила бы своё место, держатель кончившегося займа, заём, не кончившийся к концу функции,
//! и нарушение исключительности заёмов (правила 2, 3 и 5 плана): так фаззер видит IR, который
//! проверщик принял зря.
//!
//! Шаг 4 (`spec/core-interfaces.md`): программа исполняется вместе с модулем прелюдии.
//! Обобщённый код исполняется как есть, без копий функций под типы: у кадра есть подстановка
//! аргументов обобщения, вызов `(X as I).m` находит реализацию по типу — или тело по умолчанию,
//! — а найденную реализацию запоминает. Поэтому исполняется и полиморфная рекурсия. Узлы типов,
//! которые строит подстановка, — шаги бюджета: иначе растущий тип обходил бы бюджет.

use crate::ir::*;
use crate::ir_text;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::rc::Rc;

// ───────── значения и итоги ─────────

/// Значение во время исполнения.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// Целое и его тип: от `i8` до `u64`.
    Int(Scalar, i128),
    F32(f32),
    F64(f64),
    Bool(bool),
    Char(char),
    Unit,
    Tuple(Vec<Slot>),
    Array(Vec<Slot>),
    /// Запись: имя типа и поля в порядке объявления.
    Struct(String, Vec<Slot>),
    /// Вариант: имя типа, номер варианта и его значения в порядке объявления.
    Enum(String, usize, Vec<Slot>),
    /// Ссылка опыта шага 3.
    Ref(Ptr),
}

/// Ссылка: номер займа в кадре функции, вид и тип места; само место хранит заём. Ссылка не
/// покидает кадр, в котором начат её заём: ссылки бывают только у переменных функции, а
/// результат `ref(a)` вызывающий переносит на своё место. Поэтому снаружи интерпретатора её
/// не сделать и не получить.
#[derive(Debug, Clone, PartialEq)]
pub struct Ptr {
    loan: usize,
    mutable: bool,
    ty: Type,
}

/// Место для значения; `None` — значения нет: не положено, перемещено или уничтожено.
pub type Slot = Option<Value>;

/// Почему исполнение остановилось.
#[derive(Debug, Clone, PartialEq)]
pub enum Stop {
    /// Авария Nulix.
    Crash(String),
    /// IR нарушает правило, которое проверяет проверщик.
    InvalidIr(String),
    /// Исчерпан бюджет шагов.
    OutOfSteps,
    /// Предел самого интерпретатора: поиск реализаций глубже `SEARCH_DEPTH` уровней, тип больше
    /// `TYPE_NODES` узлов или глубже `TYPE_LEVELS` уровней. IR при этом правильный: проверщик
    /// ищет по записанным ограничениям, а типы с аргументами строит только исполнение.
    Limit(String),
    /// Задача отменена тестовым крючком на n-м `await` (`call_cancelled_at`): что уничтожено,
    /// по порядку, — `функция: end заём` и `функция: drop переменная`.
    Cancelled(Vec<String>),
}

/// Пределы исполнения — настройки интерпретатора, а не правила языка.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Сколько шагов можно сделать. Шаг — одна выполненная инструкция; каждый следующий проход
    /// цикла — тоже шаг, как и каждый узел типа, построенного подстановкой (шаг 4).
    pub steps: u64,
    /// Наибольшая глубина вызовов; глубже — авария «переполнение стека».
    pub depth: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            steps: 10_000_000,
            depth: 1000,
        }
    }
}

/// Итог теста: `stop` пуст, если тест прошёл.
#[derive(Debug, Clone, PartialEq)]
pub struct TestResult {
    pub name: String,
    pub stop: Option<Stop>,
}

fn crash<T>(message: String) -> Result<T, Stop> {
    Err(Stop::Crash(message))
}

fn invalid<T>(message: String) -> Result<T, Stop> {
    Err(Stop::InvalidIr(message))
}

fn over_limit<T>(message: String) -> Result<T, Stop> {
    Err(Stop::Limit(message))
}

// ───────── входы ─────────

/// Стек потока интерпретатора. Рекурсия идёт по вызовам и по вложенности блоков в каждом вызове,
/// а уровень блока стоит до 1,3 КБ стека в выпускной сборке и около 12 КБ в отладочной
/// (`ir-core.md`, «Тесты и пределы»). Стек берётся по программе: глубина вызовов на наибольшую
/// вложенность блоков, с запасом — у программ с обобщениями и на поиск реализаций, — но не
/// меньше `STACK_BYTES` и не больше `INTERP_STACK_MAX`.
/// Под пределом адресного пространства (`ulimit -v`) стек резервируется сразу целиком, и
/// программе без глубокой вложенности большой стек отнял бы место у кучи.
pub fn stack_for(m: &Module, limits: &Limits) -> usize {
    let per_level: usize = if cfg!(debug_assertions) {
        16 * 1024
    } else {
        2 * 1024
    };
    let levels = block_depth(m) + 8;
    // поиск реализаций рекурсивный и идёт поверх кадров вызовов; его уровень стоит около 6 КБ в
    // выпускной сборке и 20 КБ в отладочной
    let search = match has_generics(m) {
        true if cfg!(debug_assertions) => SEARCH_DEPTH * 24 * 1024,
        true => SEARCH_DEPTH * 8 * 1024,
        false => 0,
    };
    limits
        .depth
        .saturating_mul(levels)
        .saturating_mul(per_level)
        .saturating_add(search)
        .saturating_add(16 * 1024 * 1024)
        .clamp(crate::stack::STACK_BYTES, crate::stack::INTERP_STACK_MAX)
}

/// Обходит блоки модуля вместе с их вложенностью, начиная с тел. Без рекурсии: обход идёт на
/// стеке вызывающего, а вложенность блоков ничем не ограничена.
fn each_block<'m>(m: &'m Module, mut f: impl FnMut(&'m Block, usize)) {
    let mut work: Vec<(&Block, usize)> = Vec::new();
    for d in &m.decls {
        match d {
            Decl::Func(f) => work.push((&f.body, 1)),
            Decl::Test(t) => work.push((&t.body, 1)),
            Decl::Interface(i) => work.extend(i.methods.iter().map(|m| (&m.func.body, 1))),
            Decl::Impl(im) => work.extend(im.methods.iter().map(|f| (&f.body, 1))),
            Decl::Struct(_) | Decl::Enum(_) => {}
        }
    }
    while let Some((b, depth)) = work.pop() {
        f(b, depth);
        for s in &b.stmts {
            match s {
                Stmt::If {
                    then, otherwise, ..
                } => {
                    work.push((then, depth + 1));
                    work.push((otherwise, depth + 1));
                }
                Stmt::Switch {
                    cases, otherwise, ..
                } => {
                    work.extend(cases.iter().map(|c| (&c.body, depth + 1)));
                    if let Some(o) = otherwise {
                        work.push((o, depth + 1));
                    }
                }
                Stmt::Loop { body, .. } => work.push((body, depth + 1)),
                _ => {}
            }
        }
    }
}

/// Наибольшая вложенность блоков у функций и тестов модуля.
fn block_depth(m: &Module) -> usize {
    let mut best = 0;
    each_block(m, |_, depth| best = best.max(depth));
    best
}

/// Есть ли в модуле обобщения — параметры или аргументы: только с ними поиск реализаций уходит
/// вглубь и ему нужен запас стека. Обход без рекурсии, как у `each_block`.
fn has_generics(m: &Module) -> bool {
    let mut found = false;
    let mut types: Vec<&Type> = Vec::new();
    for d in &m.decls {
        let funcs: Vec<&Func> = match d {
            Decl::Struct(s) => {
                found |= !s.generics.is_empty();
                types.extend(s.fields.iter().map(|f| &f.ty));
                continue;
            }
            Decl::Enum(e) => {
                found |= !e.generics.is_empty();
                types.extend(e.variants.iter().flat_map(|v| payload_types(&v.payload)));
                continue;
            }
            Decl::Func(f) => vec![f],
            Decl::Interface(i) => {
                found |= !i.generics.is_empty();
                i.methods.iter().map(|m| &m.func).collect()
            }
            Decl::Impl(im) => {
                found |= !im.generics.is_empty();
                types.push(&im.for_type);
                im.methods.iter().collect()
            }
            Decl::Test(_) => continue,
        };
        for f in funcs {
            found |= !f.generics.is_empty();
            types.push(&f.result);
            types.extend(f.params.iter().map(|p| &p.ty));
        }
    }
    let mut callee = |c: &'_ Callee| match c {
        Callee::Func { args, .. } | Callee::Inherent { args, .. } => found |= !args.is_empty(),
        Callee::Iface { iface, args, .. } => {
            found |= !args.is_empty() || !iface.args.is_empty();
        }
    };
    let mut made = false;
    each_block(m, |b, _| {
        for s in &b.stmts {
            let value = match s {
                Stmt::Local { ty, .. } => {
                    types.push(ty);
                    continue;
                }
                Stmt::Define { ty, value, .. } => {
                    types.push(ty);
                    value
                }
                Stmt::Assign { value, .. } => value,
                Stmt::Call { callee: c, .. } => {
                    callee(c);
                    continue;
                }
                _ => continue,
            };
            match value {
                Rhs::Call { callee: c, .. } => callee(c),
                Rhs::Make { targs, .. } => made |= !targs.is_empty(),
                _ => {}
            }
        }
    });
    while let Some(t) = types.pop() {
        match t {
            Type::Tuple(ts) => types.extend(ts),
            Type::Array(t, _) | Type::Ref { target: t, .. } => types.push(t),
            Type::Named(_, args) => made |= !args.is_empty(),
            Type::Scalar(_) | Type::Unit | Type::Param(_) | Type::SelfType => {}
        }
    }
    found || made
}

/// Выполняет тесты модуля по порядку, каждый отдельно и со своим бюджетом шагов. Ошибка —
/// если модуль нельзя исполнять совсем: другая версия IR, имя объявлено дважды.
pub fn run_tests(m: &Module, limits: Limits) -> Result<Vec<TestResult>, Stop> {
    let m = m.clone();
    crate::stack::run_with(stack_for(&m, &limits), move || {
        let prog = Program::new(std()?, &m, limits.steps)?;
        let mut results = Vec::new();
        for d in &m.decls {
            if let Decl::Test(t) = d {
                let mut machine = Machine::new(&prog, limits);
                let stop = machine.run_test(t).err();
                results.push(TestResult {
                    name: t.name.clone(),
                    stop,
                });
            }
        }
        Ok(results)
    })
}

/// Вызывает функцию с готовыми аргументами и возвращает её результат. Параметры `mut` здесь
/// не поддерживаются: изменённое значение некуда вернуть.
pub fn call(m: &Module, func: &str, args: Vec<Value>, limits: Limits) -> Result<Value, Stop> {
    let m = m.clone();
    let func = func.to_string();
    crate::stack::run_with(stack_for(&m, &limits), move || {
        let prog = Program::new(std()?, &m, limits.steps)?;
        let mut machine = Machine::new(&prog, limits);
        machine.call_with_values(&func, args)
    })
}

/// Как `call`, но с тестовым крючком опыта шага 3 (`spec/ir-borrows.md`, решение 5): задача
/// отменяется на `at`-м исполненном `await`, считая с 1. Аргументы этого вызова уже переданы,
/// тело вызываемой функции не начато. Состояние уничтожается, как при выходе из области (9.41),
/// от вызываемой функции до входной, и итог — `Stop::Cancelled` с перечнем уничтоженного. Если
/// столько `await` не было, итог — как у `call`.
pub fn call_cancelled_at(
    m: &Module,
    func: &str,
    args: Vec<Value>,
    at: u64,
    limits: Limits,
) -> Result<Value, Stop> {
    let m = m.clone();
    let func = func.to_string();
    crate::stack::run_with(stack_for(&m, &limits), move || {
        let prog = Program::new(std()?, &m, limits.steps)?;
        let mut machine = Machine::new(&prog, limits);
        machine.cancel_at = Some(at);
        machine.call_with_values(&func, args)
    })
}

// ───────── числа ─────────

fn int_bits(s: Scalar) -> u32 {
    match s {
        Scalar::I8 | Scalar::U8 => 8,
        Scalar::I16 | Scalar::U16 => 16,
        Scalar::I32 | Scalar::U32 => 32,
        _ => 64,
    }
}

/// Все биты целого типа.
fn mask(s: Scalar) -> i128 {
    (1i128 << int_bits(s)) - 1
}

/// Значение в сообщении.
fn show(v: &Value) -> String {
    match v {
        Value::Int(_, n) => n.to_string(),
        Value::F32(x) => format!("{:?}", x),
        Value::F64(x) => format!("{:?}", x),
        Value::Bool(b) => b.to_string(),
        Value::Char(c) => format!("{:?}", c),
        Value::Unit => "()".to_string(),
        Value::Ref(_) => "ссылка".to_string(),
        _ => "…".to_string(),
    }
}

fn compare(op: Op, ord: Ordering) -> Option<bool> {
    Some(match op {
        Op::Eq => ord == Ordering::Equal,
        Op::Ne => ord != Ordering::Equal,
        Op::Lt => ord == Ordering::Less,
        Op::Le => ord != Ordering::Greater,
        Op::Gt => ord == Ordering::Greater,
        Op::Ge => ord != Ordering::Less,
        _ => return None,
    })
}

/// Действия над дробными одного типа; `None` — у дробных такой операции нет.
fn float_op<F>(op: Op, a: F, b: Option<F>, wrap: fn(F) -> Value) -> Option<Value>
where
    F: Copy
        + PartialOrd
        + std::ops::Add<Output = F>
        + std::ops::Sub<Output = F>
        + std::ops::Mul<Output = F>
        + std::ops::Div<Output = F>
        + std::ops::Rem<Output = F>
        + std::ops::Neg<Output = F>,
{
    Some(match op {
        Op::Add => wrap(a + b?),
        Op::Sub => wrap(a - b?),
        Op::Mul => wrap(a * b?),
        Op::Div => wrap(a / b?),
        Op::Rem => wrap(a % b?),
        Op::Neg => wrap(-a),
        // сравнения по IEEE 754: с NaN ложно всё, кроме ne
        Op::Eq => Value::Bool(a == b?),
        Op::Ne => Value::Bool(a != b?),
        Op::Lt => Value::Bool(a < b?),
        Op::Le => Value::Bool(a <= b?),
        Op::Gt => Value::Bool(a > b?),
        Op::Ge => Value::Bool(a >= b?),
        _ => return None,
    })
}

/// Операция с проверкой над готовыми значениями. У `shl` и `shr` второй операнд — целое
/// любого типа; у остальных все операнды типа `ty`.
pub fn eval_op(op: Op, ty: Scalar, args: &[Value]) -> Result<Value, Stop> {
    let text = || {
        let shown: Vec<String> = args.iter().map(show).collect();
        format!("{}.{}({})", op.name(), ty.name(), shown.join(", "))
    };
    if args.len() != op.arity() {
        return invalid(format!(
            "операция {} берёт операндов: {}; дано: {}",
            op.name(),
            op.arity(),
            args.len()
        ));
    }
    let wrong = || invalid(format!("{}: операнды не того типа", text()));
    let no_op = || {
        invalid(format!(
            "{}: у типа {} нет такой операции",
            text(),
            ty.name()
        ))
    };
    if let Some((lo, hi)) = ty.int_range() {
        let a = match &args[0] {
            Value::Int(s, n) if *s == ty => *n,
            _ => return wrong(),
        };
        let fit = |r: Option<i128>| match r {
            Some(r) if lo <= r && r <= hi => Ok(Value::Int(ty, r)),
            _ => crash(format!("переполнение: {}", text())),
        };
        match op {
            Op::Neg if ty.is_signed() => return fit(a.checked_neg()),
            Op::Neg => return no_op(),
            Op::Not if ty.is_signed() => return Ok(Value::Int(ty, !a)),
            Op::Not => return Ok(Value::Int(ty, !a & mask(ty))),
            Op::Shl | Op::Shr => {
                let count = match &args[1] {
                    Value::Int(_, c) => *c,
                    _ => return wrong(),
                };
                let bits = int_bits(ty);
                if count < 0 || count >= bits as i128 {
                    return crash(format!(
                        "сдвиг на {} при ширине {}: {}",
                        count,
                        bits,
                        text()
                    ));
                }
                if op == Op::Shr {
                    // у знаковых арифметический: значение хранится со знаком
                    return Ok(Value::Int(ty, a >> count));
                }
                let m = mask(ty) as u128;
                let r = (((a as u128) & m) << count) & m;
                let r = if ty.is_signed() && (r >> (bits - 1)) & 1 == 1 {
                    r as i128 - (1i128 << bits)
                } else {
                    r as i128
                };
                return Ok(Value::Int(ty, r));
            }
            _ => {}
        }
        let b = match &args[1] {
            Value::Int(s, n) if *s == ty => *n,
            _ => return wrong(),
        };
        return match op {
            Op::Add => fit(a.checked_add(b)),
            Op::Sub => fit(a.checked_sub(b)),
            Op::Mul => fit(a.checked_mul(b)),
            Op::Div | Op::Rem if b == 0 => crash(format!("деление на ноль: {}", text())),
            Op::Div => fit(a.checked_div(b)),
            Op::Rem => fit(a.checked_rem(b)),
            Op::And => Ok(Value::Int(ty, a & b)),
            Op::Or => Ok(Value::Int(ty, a | b)),
            Op::Xor => Ok(Value::Int(ty, a ^ b)),
            _ => match compare(op, a.cmp(&b)) {
                Some(r) => Ok(Value::Bool(r)),
                None => no_op(),
            },
        };
    }
    let result = match (ty, &args[0], args.get(1)) {
        (Scalar::F32, Value::F32(a), None) => float_op(op, *a, None, Value::F32),
        (Scalar::F32, Value::F32(a), Some(Value::F32(b))) => float_op(op, *a, Some(*b), Value::F32),
        (Scalar::F64, Value::F64(a), None) => float_op(op, *a, None, Value::F64),
        (Scalar::F64, Value::F64(a), Some(Value::F64(b))) => float_op(op, *a, Some(*b), Value::F64),
        (Scalar::Bool, Value::Bool(a), None) => match op {
            Op::Not => Some(Value::Bool(!a)),
            _ => None,
        },
        (Scalar::Bool, Value::Bool(a), Some(Value::Bool(b))) => match op {
            Op::And => Some(Value::Bool(*a & *b)),
            Op::Or => Some(Value::Bool(*a | *b)),
            Op::Xor => Some(Value::Bool(*a ^ *b)),
            // у bool нет порядка: только eq и ne
            Op::Eq => Some(Value::Bool(a == b)),
            Op::Ne => Some(Value::Bool(a != b)),
            _ => None,
        },
        (Scalar::Char, Value::Char(a), Some(Value::Char(b))) => {
            compare(op, a.cmp(b)).map(Value::Bool)
        }
        (Scalar::Char, Value::Char(_), None) => None,
        _ => return wrong(),
    };
    match result {
        Some(v) => Ok(v),
        None => no_op(),
    }
}

/// Дробное в целое с отбрасыванием дробной части; `None` — NaN или бесконечность. Диапазон
/// проверяет вызывающий: `as` насыщает значения за пределами i128, а они вне любого типа.
fn float_to_int(x: f64) -> Option<i128> {
    if x.is_finite() {
        Some(x.trunc() as i128)
    } else {
        None
    }
}

/// Преобразование `conv`: диапазон проверяется, точность округляется.
pub fn eval_conv(from: Scalar, to: Scalar, v: &Value) -> Result<Value, Stop> {
    let text = || format!("conv.{}.{}({})", from.name(), to.name(), show(v));
    let source_ok = match (from, v) {
        (s, Value::Int(s2, _)) => s == *s2,
        (Scalar::F32, Value::F32(_)) | (Scalar::F64, Value::F64(_)) => true,
        (Scalar::Char, Value::Char(_)) | (Scalar::Bool, Value::Bool(_)) => true,
        _ => false,
    };
    if !source_ok {
        return invalid(format!("{}: операнд не типа {}", text(), from.name()));
    }
    let not_fit = || crash(format!("не помещается: {}", text()));
    match (v, to) {
        (Value::Bool(_), _) | (_, Scalar::Bool) => {
            invalid(format!("{}: bool ни во что не преобразуется", text()))
        }
        (Value::Char(_), Scalar::F32 | Scalar::F64)
        | (Value::F32(_) | Value::F64(_), Scalar::Char) => invalid(format!(
            "{}: символ и дробное друг в друга не преобразуются",
            text()
        )),
        (Value::Char(c), Scalar::Char) => Ok(Value::Char(*c)),
        (Value::Int(_, n), Scalar::Char) => match u32::try_from(*n).ok().and_then(char::from_u32) {
            Some(c) => Ok(Value::Char(c)),
            None => crash(format!("не символ Unicode: {}", text())),
        },
        // к ближайшему, при равенстве — к чётному
        (Value::Int(_, n), Scalar::F32) => Ok(Value::F32(*n as f32)),
        (Value::Int(_, n), Scalar::F64) => Ok(Value::F64(*n as f64)),
        (Value::F32(x), Scalar::F32) => Ok(Value::F32(*x)),
        (Value::F32(x), Scalar::F64) => Ok(Value::F64(*x as f64)),
        (Value::F64(x), Scalar::F64) => Ok(Value::F64(*x)),
        (Value::F64(x), Scalar::F32) => {
            let r = *x as f32;
            // бесконечность и NaN переходят как есть, конечное за пределами f32 — авария
            if r.is_infinite() && x.is_finite() {
                not_fit()
            } else {
                Ok(Value::F32(r))
            }
        }
        _ => {
            let (lo, hi) = match to.int_range() {
                Some(range) => range,
                None => return invalid(format!("{}: нет такого преобразования", text())),
            };
            let n = match v {
                Value::Int(_, n) => Some(*n),
                Value::Char(c) => Some(*c as u32 as i128),
                Value::F32(x) => float_to_int(*x as f64),
                Value::F64(x) => float_to_int(*x),
                _ => None,
            };
            match n {
                Some(n) if lo <= n && n <= hi => Ok(Value::Int(to, n)),
                _ => not_fit(),
            }
        }
    }
}

// ───────── модуль ─────────

/// Мера построенного подстановкой: сколько узлов ещё можно построить и до какого уровня
/// вложенности дошло.
struct Room {
    left: u64,
    deepest: usize,
}

impl Room {
    fn new(left: u64) -> Self {
        Room { left, deepest: 0 }
    }

    /// На уровень `level` встаёт то, в чём столько узлов и уровней.
    fn take(&mut self, (nodes, levels): Size, level: usize) -> Option<()> {
        self.left = self.left.checked_sub(nodes)?;
        self.deepest = self.deepest.max(level + levels - 1);
        Some(())
    }
}

/// Подстановка в кадре обобщённого кода (шаг 4): аргументы параметров типов и переменных
/// требований, а у метода — тип `Self`. У кадра без обобщений она пуста, и типы берутся как
/// записаны.
#[derive(Clone, Debug, Default)]
struct Subst {
    types: HashMap<String, Type>,
    reqs: HashMap<String, Vec<Req>>,
    self_ty: Option<Type>,
}

impl Subst {
    fn is_empty(&self) -> bool {
        self.types.is_empty() && self.reqs.is_empty() && self.self_ty.is_none()
    }

    /// Параметр, которого в подстановке нет, остаётся параметром: его отвергнет `check_type`.
    fn apply(&self, t: &Type) -> Type {
        self.apply_in(t, 1, &mut Room::new(u64::MAX))
            .expect("без предела тип строится всегда")
    }

    fn args(&self, args: &[GenArg]) -> Vec<GenArg> {
        self.args_in(args, 1, &mut Room::new(u64::MAX))
            .expect("без предела аргументы строятся всегда")
    }

    fn iface(&self, i: &IfaceRef) -> IfaceRef {
        IfaceRef {
            name: i.name.clone(),
            args: self.args(&i.args),
        }
    }

    /// Набор требований после подстановки: переменная раскрывается в свой набор, повторы
    /// убираются, порядок первого появления сохраняется. Наборы — множества: сравнивает их
    /// `same_set`.
    fn reqs(&self, r: &[Req]) -> Vec<Req> {
        self.reqs_in(r, 1, &mut Room::new(u64::MAX))
            .expect("без предела набор строится всегда")
    }

    /// `apply`, где каждый построенный узел списывается с `room`; `level` — на каком уровне
    /// вложенности тип встаёт. Если узлов не хватает, тип дальше не строится — `None`: так
    /// подстановка не займёт памяти больше бюджета.
    fn apply_in(&self, t: &Type, level: usize, room: &mut Room) -> Option<Type> {
        let bound = match t {
            Type::Param(n) => self.types.get(n),
            Type::SelfType => self.self_ty.as_ref(),
            _ => None,
        };
        if let Some(b) = bound {
            room.take(type_size(b), level)?;
            return Some(b.clone());
        }
        room.take(NODE, level)?;
        let inner = level + 1;
        Some(match t {
            Type::Named(n, args) => Type::Named(n.clone(), self.args_in(args, inner, room)?),
            Type::Tuple(ts) => Type::Tuple(
                ts.iter()
                    .map(|t| self.apply_in(t, inner, room))
                    .collect::<Option<_>>()?,
            ),
            Type::Array(t, n) => Type::Array(Box::new(self.apply_in(t, inner, room)?), *n),
            Type::Ref {
                mutable,
                source,
                target,
            } => Type::Ref {
                mutable: *mutable,
                source: source.clone(),
                target: Box::new(self.apply_in(target, inner, room)?),
            },
            Type::Scalar(_) | Type::Unit | Type::Param(_) | Type::SelfType => t.clone(),
        })
    }

    fn args_in(&self, args: &[GenArg], level: usize, room: &mut Room) -> Option<Vec<GenArg>> {
        args.iter()
            .map(|a| {
                Some(match a {
                    GenArg::Type(t) => GenArg::Type(self.apply_in(t, level, room)?),
                    GenArg::Reqs(r) => GenArg::Reqs(self.reqs_in(r, level, room)?),
                })
            })
            .collect()
    }

    fn reqs_in(&self, r: &[Req], level: usize, room: &mut Room) -> Option<Vec<Req>> {
        let mut out: Vec<Req> = Vec::new();
        // имён в наборе бывает много, и повтор ищет таблица; пункты `(X as I).m` сверяются попарно:
        // наборы в их аргументах — множества
        let mut names = HashSet::new();
        let mut add = |q: Req, size: Size, room: &mut Room| {
            let new = match &q {
                Req::Method { .. } => !out.iter().any(|x| same_req(x, &q)),
                Req::Name(_) | Req::Crash | Req::Var(_) => names.insert(q.clone()),
            };
            if new {
                room.take(size, level)?;
                out.push(q);
            }
            Some(())
        };
        let mut vars = HashSet::new();
        for q in r {
            match q {
                Req::Var(v) if !vars.insert(v) => {}
                Req::Var(v) => match self.reqs.get(v) {
                    Some(set) => {
                        for x in set {
                            add(x.clone(), req_size(x), room)?;
                        }
                    }
                    None => add(q.clone(), NODE, room)?,
                },
                Req::Method { ty, iface, method } => {
                    let q = Req::Method {
                        ty: self.apply_in(ty, level + 1, room)?,
                        iface: IfaceRef {
                            name: iface.name.clone(),
                            args: self.args_in(&iface.args, level + 1, room)?,
                        },
                        method: method.clone(),
                    };
                    // узлы частей уже списаны, пока они строились
                    add(q, NODE, room)?;
                }
                Req::Name(_) | Req::Crash => add(q.clone(), NODE, room)?,
            }
        }
        Some(out)
    }

    /// Добавляет привязки другой подстановки: параметры метода — к параметрам его реализации.
    fn extend(&mut self, other: Subst) {
        self.types.extend(other.types);
        self.reqs.extend(other.reqs);
        if other.self_ty.is_some() {
            self.self_ty = other.self_ty;
        }
    }
}

/// Аргументы подходят к параметрам: сколько параметров, столько и аргументов, параметру
/// типа — тип, переменной требований — набор. Ошибка — словами, без того, что проверялось.
fn check_args(generics: &[Generic], args: &[GenArg]) -> Result<(), String> {
    if generics.len() != args.len() {
        return Err(format!(
            "аргументов обобщения {}, а параметров {}",
            args.len(),
            generics.len()
        ));
    }
    for (g, a) in generics.iter().zip(args) {
        match (g, a) {
            (Generic::Type { name, .. }, GenArg::Reqs(_)) => {
                return Err(format!(
                    "{} — параметр типа, а аргумент — набор требований",
                    name
                ))
            }
            (Generic::Reqs { name, .. }, GenArg::Type(_)) => {
                return Err(format!(
                    "{} — переменная требований, а аргумент — тип",
                    name
                ))
            }
            _ => {}
        }
    }
    Ok(())
}

/// Подстановка для объявления с параметрами `generics` и аргументами `args`; `what` — для
/// сообщения об ошибке, текст строится только тогда.
fn bind(generics: &[Generic], args: &[GenArg], what: &dyn fmt::Display) -> Result<Subst, Stop> {
    if let Err(e) = check_args(generics, args) {
        return invalid(format!("{}: {}", what, e));
    }
    let mut s = Subst::default();
    for (g, a) in generics.iter().zip(args) {
        match (g, a) {
            (Generic::Type { name, .. }, GenArg::Type(t)) => {
                s.types.insert(name.clone(), t.clone());
            }
            (Generic::Reqs { name, .. }, GenArg::Reqs(r)) => {
                s.reqs.insert(name.clone(), r.clone());
            }
            _ => {}
        }
    }
    Ok(s)
}

/// Наборы требований из заголовка реализации, которые сверяются после сопоставления, когда
/// связаны все переменные: образец и набор типа.
type Later<'a> = Vec<(&'a [Req], &'a [Req])>;

/// `bind`, который забирает построенные аргументы, а не копирует их: типы после подстановки
/// бывают большими.
fn bind_cow(
    generics: &[Generic],
    args: Cow<[GenArg]>,
    what: &dyn fmt::Display,
) -> Result<Subst, Stop> {
    let args = match args {
        Cow::Borrowed(args) => return bind(generics, args, what),
        Cow::Owned(args) => args,
    };
    if let Err(e) = check_args(generics, &args) {
        return invalid(format!("{}: {}", what, e));
    }
    let mut s = Subst::default();
    for (g, a) in generics.iter().zip(args) {
        match (g, a) {
            (Generic::Type { name, .. }, GenArg::Type(t)) => {
                s.types.insert(name.clone(), t);
            }
            (Generic::Reqs { name, .. }, GenArg::Reqs(r)) => {
                s.reqs.insert(name.clone(), r);
            }
            _ => {}
        }
    }
    Ok(s)
}

/// Сопоставляет образец из заголовка реализации с типом без параметров и дополняет
/// подстановку параметров реализации. Параметр в образце — переменная; связанная уже
/// переменная должна совпасть. Набор требований из одной несвязанной переменной связывает её
/// со всем набором; остальные наборы откладываются в `later` — их сверяет `sets_fit`.
fn unify<'a>(pat: &'a Type, ty: &'a Type, s: &mut Subst, later: &mut Later<'a>) -> bool {
    match (pat, ty) {
        (Type::Param(n), _) => match s.types.get(n) {
            Some(bound) => same_type(bound, ty),
            None => {
                s.types.insert(n.clone(), ty.clone());
                true
            }
        },
        (Type::SelfType, _) => s.self_ty.as_ref().is_some_and(|t| same_type(t, ty)),
        (Type::Named(a, xs), Type::Named(b, ys)) => {
            a == b
                && xs.len() == ys.len()
                && xs.iter().zip(ys).all(|(x, y)| unify_arg(x, y, s, later))
        }
        (Type::Tuple(xs), Type::Tuple(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| unify(x, y, s, later))
        }
        (Type::Array(x, n), Type::Array(y, m)) => n == m && unify(x, y, s, later),
        (
            Type::Ref {
                mutable: a,
                target: x,
                ..
            },
            Type::Ref {
                mutable: b,
                target: y,
                ..
            },
        ) => a == b && unify(x, y, s, later),
        (Type::Scalar(a), Type::Scalar(b)) => a == b,
        (Type::Unit, Type::Unit) => true,
        _ => false,
    }
}

fn unify_arg<'a>(pat: &'a GenArg, arg: &'a GenArg, s: &mut Subst, later: &mut Later<'a>) -> bool {
    match (pat, arg) {
        (GenArg::Type(p), GenArg::Type(t)) => unify(p, t, s, later),
        (GenArg::Reqs(p), GenArg::Reqs(r)) => {
            // набор — множество: `uses (E, E)` — тоже одна переменная
            match p.split_first() {
                Some((q @ Req::Var(v), rest))
                    if rest.iter().all(|x| x == q) && !s.reqs.contains_key(v) =>
                {
                    s.reqs.insert(v.clone(), r.clone());
                }
                _ => later.push((p, r)),
            }
            true
        }
        _ => false,
    }
}

/// Отложенные наборы требований: после подстановки в образце нет параметров, и он совпадает
/// с набором как множество. Набор связывает только переменную, которая стоит в нём одна;
/// если параметр остался несвязанным, решение не одно: `uses (E, fs)` подходит к
/// `uses (net, fs)` и при `E = (net)`, и при `E = (net, fs)`. Такой IR неверен.
fn sets_fit(later: &Later, s: &Subst, what: &dyn fmt::Display) -> Result<bool, Stop> {
    for (p, r) in later {
        let p = s.reqs(p);
        if p.iter().any(req_has_params) {
            return invalid(format!(
                "{}: набор uses ({}) в заголовке не сопоставить однозначно — набор связывает только переменную, которая стоит в нём одна",
                what,
                p.iter().map(ir_text::req).collect::<Vec<_>>().join(", ")
            ));
        }
        if !same_set(&p, r) {
            return Ok(false);
        }
    }
    Ok(true)
}

// ───────── сравнение и мера типов ─────────

/// Типы совпадают. Наборы требований в аргументах — множества: порядок и повторы пунктов не
/// важны.
fn same_type(a: &Type, b: &Type) -> bool {
    match (a, b) {
        (Type::Named(x, xs), Type::Named(y, ys)) => x == y && same_args(xs, ys),
        (Type::Tuple(xs), Type::Tuple(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| same_type(x, y))
        }
        (Type::Array(x, n), Type::Array(y, m)) => n == m && same_type(x, y),
        (
            Type::Ref {
                mutable: m1,
                source: s1,
                target: t1,
            },
            Type::Ref {
                mutable: m2,
                source: s2,
                target: t2,
            },
        ) => m1 == m2 && s1 == s2 && same_type(t1, t2),
        _ => a == b,
    }
}

fn same_args(xs: &[GenArg], ys: &[GenArg]) -> bool {
    xs.len() == ys.len()
        && xs.iter().zip(ys).all(|(x, y)| match (x, y) {
            (GenArg::Type(a), GenArg::Type(b)) => same_type(a, b),
            (GenArg::Reqs(a), GenArg::Reqs(b)) => same_set(a, b),
            _ => false,
        })
}

fn same_req(a: &Req, b: &Req) -> bool {
    match (a, b) {
        (
            Req::Method {
                ty: t1,
                iface: i1,
                method: m1,
            },
            Req::Method {
                ty: t2,
                iface: i2,
                method: m2,
            },
        ) => m1 == m2 && i1.name == i2.name && same_type(t1, t2) && same_args(&i1.args, &i2.args),
        _ => a == b,
    }
}

/// Наборы требований совпадают как множества.
fn same_set(a: &[Req], b: &[Req]) -> bool {
    a.iter().all(|x| b.iter().any(|y| same_req(x, y)))
        && b.iter().all(|y| a.iter().any(|x| same_req(x, y)))
}

/// Есть ли в типе `Self`.
fn has_self(t: &Type) -> bool {
    let in_args = |args: &[GenArg]| {
        args.iter().any(|a| match a {
            GenArg::Type(t) => has_self(t),
            GenArg::Reqs(r) => r.iter().any(|q| match q {
                Req::Method { ty, iface, .. } => {
                    has_self(ty)
                        || iface
                            .args
                            .iter()
                            .any(|a| matches!(a, GenArg::Type(t) if has_self(t)))
                }
                Req::Name(_) | Req::Crash | Req::Var(_) => false,
            }),
        })
    };
    match t {
        Type::SelfType => true,
        Type::Scalar(_) | Type::Unit | Type::Param(_) => false,
        Type::Tuple(ts) => ts.iter().any(has_self),
        Type::Array(t, _) => has_self(t),
        Type::Ref { target, .. } => has_self(target),
        Type::Named(_, args) => in_args(args),
    }
}

/// Есть ли в типе что подставлять: параметр типа, `Self` или переменная требований.
fn has_params(t: &Type) -> bool {
    match t {
        Type::Param(_) | Type::SelfType => true,
        Type::Scalar(_) | Type::Unit => false,
        Type::Tuple(ts) => ts.iter().any(has_params),
        Type::Array(t, _) => has_params(t),
        Type::Ref { target, .. } => has_params(target),
        Type::Named(_, args) => args_have_params(args),
    }
}

fn args_have_params(args: &[GenArg]) -> bool {
    args.iter().any(|a| match a {
        GenArg::Type(t) => has_params(t),
        GenArg::Reqs(r) => r.iter().any(req_has_params),
    })
}

fn req_has_params(q: &Req) -> bool {
    match q {
        Req::Var(_) => true,
        Req::Method { ty, iface, .. } => has_params(ty) || args_have_params(&iface.args),
        Req::Name(_) | Req::Crash => false,
    }
}

/// Узлы и уровни вложенности. Узлы — сам тип, его части и пункты наборов требований — мера работы
/// подстановки для бюджета шагов.
type Size = (u64, usize);

/// Узел без частей.
const NODE: Size = (1, 1);

fn type_size(t: &Type) -> Size {
    match t {
        Type::Scalar(_) | Type::Unit | Type::Param(_) | Type::SelfType => NODE,
        Type::Tuple(ts) => over(ts.iter().map(type_size)),
        Type::Array(t, _) | Type::Ref { target: t, .. } => over([type_size(t)]),
        Type::Named(_, args) => over(args.iter().map(arg_size)),
    }
}

/// Узел над такими частями.
fn over(parts: impl IntoIterator<Item = Size>) -> Size {
    let (nodes, levels) = beside(parts);
    (nodes + 1, levels + 1)
}

/// Такие части рядом.
fn beside(parts: impl IntoIterator<Item = Size>) -> Size {
    parts
        .into_iter()
        .fold((0, 0), |all, part| (all.0 + part.0, all.1.max(part.1)))
}

fn arg_size(a: &GenArg) -> Size {
    match a {
        GenArg::Type(t) => type_size(t),
        GenArg::Reqs(r) => beside(r.iter().map(req_size)),
    }
}

fn req_size(q: &Req) -> Size {
    match q {
        Req::Method { ty, iface, .. } => {
            over(std::iter::once(type_size(ty)).chain(iface.args.iter().map(arg_size)))
        }
        Req::Name(_) | Req::Crash | Req::Var(_) => NODE,
    }
}

/// Найденная реализация интерфейса: объявление и подстановка её параметров.
#[derive(Clone)]
struct Found<'m> {
    decl: &'m ImplDecl,
    subst: Subst,
}

/// Итог поиска реализации: найдена; нет ни одной с подходящим заголовком; заголовок подошёл,
/// но не выполнено её ограничение — тогда тип интерфейс не реализует, как в Rust с
/// `impl<T: Copy> Copy for Option<T>`.
#[derive(Clone)]
enum Lookup<'m> {
    Found(Found<'m>),
    Missing,
    Unmet(String),
}

/// Запомненный итог поиска реализации.
struct Known<'m> {
    lookup: Lookup<'m>,
    /// Сколько уровней поиска на него нужно: предел глубины не зависит от того, что запомнено
    /// раньше.
    levels: usize,
    /// Спрашивала ли об этом сама программа, а не поиск по дороге к другому: спрошенное
    /// проверяется (`check_found`).
    asked: bool,
}

/// Модуль прелюдии.
fn std() -> Result<&'static Module, Stop> {
    ir_text::prelude().or_else(invalid)
}

/// Программа: модуль прелюдии и модуль программы, который ссылается на её объявления именами
/// `std.…` (`spec/core-interfaces.md`, раздел 4).
struct Program<'m> {
    structs: HashMap<&'m str, &'m StructDecl>,
    enums: HashMap<&'m str, &'m EnumDecl>,
    funcs: HashMap<&'m str, &'m Func>,
    /// Шаг 4: интерфейсы по имени.
    interfaces: HashMap<&'m str, &'m InterfaceDecl>,
    /// Реализации интерфейсов по имени интерфейса, в порядке объявления.
    impls: HashMap<&'m str, Vec<&'m ImplDecl>>,
    /// Собственные методы типов.
    inherent: Vec<&'m ImplDecl>,
    /// Найденные реализации: интерфейс с аргументами и тип — что найдено («найденное
    /// запоминает», план, раздел 4).
    found: RefCell<HashMap<Sought, Known<'m>>>,
    borders: RefCell<Borders>,
    /// Пункты `(T as I).m`, раскрытые до конца.
    opened: RefCell<HashMap<Rc<Req>, Names>>,
    /// Что ищется сейчас: поиск, который требует сам себя, — неверный IR.
    searching: RefCell<HashSet<Sought>>,
    /// Искомое, с которого поиск начался, — для сообщений.
    root: RefCell<Option<Sought>>,
    /// Сколько уровней занял поиск, идущий сейчас: вложенные поиски и входы в кортежи и массивы.
    level: Cell<usize>,
    /// Самый глубокий уровень, до которого он доходил.
    reach: Cell<usize>,
    /// Спрошенное и найденное, у которого ещё не проверено, что тип реализует и требуемые
    /// интерфейсы, а у `std.Copy` — что части простые (`check_found`).
    unchecked: RefCell<Vec<Sought>>,
    /// Идёт ли эта проверка.
    checking: Cell<bool>,
    /// Типы с ограничениями параметров, про которые `check_type` уже знает, что они правильные.
    well_formed: RefCell<HashSet<Type>>,
    /// Сколько шагов осталось — у загрузки программы, а потом у каждого теста или вызова свой
    /// бюджет. Он здесь, а не в `Machine`, потому что типы строит и поиск реализаций.
    steps: Cell<u64>,
    /// Типы без аргументов, у которых есть `impl std.Copy for P { }`: их простоту спрашивают на
    /// каждом шаге, а искать тут нечего. Поля проверены при загрузке (E0204).
    plain_copy: HashSet<&'m str>,
    /// `std.Copy` без аргументов — ключ поиска простоты.
    copy_iface: IfaceRef,
}

/// Предел глубины поиска реализаций: он рекурсивный и занимает стек, запас на него берёт
/// `stack_for`. Это защита интерпретатора (`Stop::Limit`), а не правило E0275 (план, раздел 3):
/// то проверяет проверщик по записанным ограничениям. Интерпретатор ищет для типов уже с аргументами, и в
/// полиморфной рекурсии `f[T: std.Copy]` → `f[std.Option[T]]`, где проверка тела — один
/// уровень, поиск идёт по всем вложенным типам. Поиск, который растёт без конца, останавливает
/// бюджет шагов.
const SEARCH_DEPTH: usize = 4096;

/// Искомое поиска: интерфейс с аргументами и тип. Хранится в запомненном и среди того, что
/// ищется сейчас, — без копий.
type Sought = Rc<(IfaceRef, Type)>;

/// Предел узлов одного типа, построенного подстановкой, как у rustc предел длины типа;
/// превышение — `Stop::Limit`. Действует и там, где бюджета шагов нет, — в `nulixc run`.
const TYPE_NODES: u64 = 1 << 20;

/// Сколько узлов требований раскрывает сверка метода с границей; превышение — `Stop::Limit`.
/// Методы, которые нужны друг другу с растущим аргументом, раскрывались бы без конца.
const BORDER_NODES: u64 = 1 << 20;

/// Сверенное с границами: набор границы после подстановки, метод и требование, с которым он из неё
/// выходит, или `None`.
type Borders = HashMap<Vec<Req>, HashMap<Rc<Req>, Option<Rc<Req>>>>;

/// Службы, свойства и переменные — по порядку.
type Names = Rc<[Req]>;

/// Требования, собранные у пункта и у тех, кто ему нужен.
#[derive(Default)]
struct Gathered {
    names: Vec<Req>,
    /// То, что раскрыто раньше.
    sets: Vec<Names>,
}

impl Gathered {
    /// Меньшее дописывается к большему: у длинной цепочки собранное не копируется на каждом шаге.
    fn add(&mut self, mut other: Gathered) {
        if self.names.len() < other.names.len() {
            std::mem::swap(&mut self.names, &mut other.names);
        }
        if self.sets.len() < other.sets.len() {
            std::mem::swap(&mut self.sets, &mut other.sets);
        }
        self.names.append(&mut other.names);
        self.sets.append(&mut other.sets);
    }
}

/// Пункт вида `(T as I).m`.
fn is_method(q: &Req) -> bool {
    matches!(q, Req::Method { .. })
}

/// Наборы в аргументах пункта — множества: по порядку и без повторов, чтобы одинаковые пункты
/// совпадали и как записи.
fn in_order(q: &mut Req) {
    fn args_in_order(args: &mut [GenArg]) {
        for a in args {
            match a {
                GenArg::Type(t) => type_in_order(t),
                GenArg::Reqs(r) => {
                    r.iter_mut().for_each(in_order);
                    r.sort();
                    r.dedup();
                }
            }
        }
    }
    fn type_in_order(t: &mut Type) {
        match t {
            Type::Named(_, args) => args_in_order(args),
            Type::Tuple(items) => items.iter_mut().for_each(type_in_order),
            Type::Array(item, _) => type_in_order(item),
            Type::Ref { target, .. } => type_in_order(target),
            Type::Scalar(_) | Type::Unit | Type::Param(_) | Type::SelfType => {}
        }
    }
    if let Req::Method { ty, iface, .. } = q {
        type_in_order(ty);
        args_in_order(&mut iface.args);
    }
}

/// Предел вложенности такого типа — тоже `Stop::Limit`. Обход типа рекурсивный, а полиморфная
/// рекурсия растит тип с каждым вызовом: уровень стоит до 0,7 КБ стека в выпускной сборке и до
/// 7 КБ в отладочной, запас `stack_for` на поиск реализаций и этот предел выдерживает вместе.
const TYPE_LEVELS: usize = 4096;

fn payload_types(p: &Payload) -> Vec<&Type> {
    match p {
        Payload::None => Vec::new(),
        Payload::One(t) => vec![t],
        Payload::Fields(fs) => fs.iter().map(|f| &f.ty).collect(),
    }
}

/// Все части значения на месте.
fn is_complete(v: &Value) -> bool {
    match v {
        Value::Tuple(xs) | Value::Array(xs) | Value::Struct(_, xs) | Value::Enum(_, _, xs) => {
            xs.iter().all(|x| x.as_ref().is_some_and(is_complete))
        }
        _ => true,
    }
}

/// Где бывают ссылки опыта шага 3 (`spec/ir-borrows.md`, раздел 3). Поэтому ссылка не
/// покидает кадр, в котором начат её заём, — кроме результата `ref(a)`, который вызывающий
/// переносит на своё место.
const REF_PLACES: &str =
    "ссылки бывают только у переменных функции и в её результате (spec/ir-borrows.md, раздел 3)";

/// Есть ли в типе ссылка.
fn has_ref(t: &Type) -> bool {
    match t {
        Type::Ref { .. } => true,
        Type::Tuple(ts) => ts.iter().any(has_ref),
        Type::Array(t, _) => has_ref(t),
        Type::Named(_, args) => args
            .iter()
            .any(|a| matches!(a, GenArg::Type(t) if has_ref(t))),
        Type::Scalar(_) | Type::Unit | Type::Param(_) | Type::SelfType => false,
    }
}

/// Поле записи или значение варианта без ссылок.
fn no_ref(t: &Type, what: &str) -> Result<(), Stop> {
    if has_ref(t) {
        return invalid(format!("{}: тип {} — {}", what, ir_text::ty(t), REF_PLACES));
    }
    Ok(())
}

/// Интерфейс простоты: его реализации не нужны скалярам, кортежам и массивам — их простота
/// встроена (10.2).
const COPY: &str = "std.Copy";

/// `Eq` и `Ord` у кортежей и массивов — тоже встроенное правило: по элементам (план, раздел 3).
fn compared_by_parts(iface: &IfaceRef, t: &Type) -> bool {
    matches!(t, Type::Tuple(_) | Type::Array(..)) && matches!(&*iface.name, "std.Eq" | "std.Ord")
}

impl<'m> Program<'m> {
    /// `steps` — бюджет самой загрузки: проверка простоты строит типы подстановкой.
    fn new(prelude: &'m Module, m: &'m Module, steps: u64) -> Result<Program<'m>, Stop> {
        for module in [prelude, m] {
            if module.version != VERSION {
                return invalid(format!("версия IR {} не поддерживается", module.version));
            }
        }
        let mut p = Program {
            structs: HashMap::new(),
            enums: HashMap::new(),
            funcs: HashMap::new(),
            interfaces: HashMap::new(),
            impls: HashMap::new(),
            inherent: Vec::new(),
            found: RefCell::new(HashMap::new()),
            borders: RefCell::new(HashMap::new()),
            opened: RefCell::new(HashMap::new()),
            searching: RefCell::new(HashSet::new()),
            root: RefCell::new(None),
            level: Cell::new(0),
            reach: Cell::new(0),
            unchecked: RefCell::new(Vec::new()),
            checking: Cell::new(false),
            well_formed: RefCell::new(HashSet::new()),
            steps: Cell::new(steps),
            plain_copy: HashSet::new(),
            copy_iface: IfaceRef {
                name: COPY.to_string(),
                args: Vec::new(),
            },
        };
        for (module, own) in [(prelude, true), (m, false)] {
            for d in &module.decls {
                p.add(d, own)?;
            }
        }
        // простоту по полям можно проверить, только когда известны все реализации
        for module in [prelude, m] {
            for d in &module.decls {
                p.check_decl(d)?;
            }
        }
        Ok(p)
    }

    /// Объявление модуля прелюдии (`own`) или программы. Имена прелюдии объявляет только она;
    /// реализации `Drop` придут в части 6 шага. Реализацию пишет пакет интерфейса или пакет
    /// типа (решение 2 плана): пакетов два, поэтому программа не реализует интерфейс прелюдии
    /// для встроенного типа и типа прелюдии и не пишет им собственных методов. У обобщённого
    /// типа своё — только имя, аргументы не в счёт.
    fn add(&mut self, d: &'m Decl, own: bool) -> Result<(), Stop> {
        if let (Decl::Impl(im), false) = (d, own) {
            let own_type = matches!(&im.for_type, Type::Named(n, _) if !is_prelude_name(n));
            match &im.iface {
                Some(i) if is_prelude_name(&i.name) && !own_type => {
                    return invalid(format!(
                        "реализация {} для {}: реализацию пишет пакет интерфейса или пакет типа (решение 2 плана), а ни интерфейс, ни тип не объявлены программой",
                        ir_text::iface_ref(i),
                        ir_text::ty(&im.for_type)
                    ))
                }
                None if !own_type => {
                    return invalid(format!(
                        "собственные методы {}: их пишут только у типов своего пакета",
                        ir_text::ty(&im.for_type)
                    ))
                }
                _ => {}
            }
        }
        let name = match d {
            Decl::Struct(s) => Some(&s.name),
            Decl::Enum(e) => Some(&e.name),
            Decl::Interface(i) => Some(&i.name),
            Decl::Func(_) | Decl::Test(_) | Decl::Impl(_) => None,
        };
        if let Some(n) = name {
            if !own && is_prelude_name(n) {
                return invalid(format!("{}: имя прелюдии объявляет только прелюдия", n));
            }
        }
        match d {
            Decl::Struct(s) => {
                if self.is_type(&s.name) {
                    return invalid(format!("тип {} объявлен дважды", s.name));
                }
                for f in &s.fields {
                    no_ref(&f.ty, &format!("поле {}.{}", s.name, f.name))?;
                }
                self.structs.insert(&s.name, s);
            }
            Decl::Enum(e) => {
                if self.is_type(&e.name) {
                    return invalid(format!("тип {} объявлен дважды", e.name));
                }
                for v in &e.variants {
                    for t in payload_types(&v.payload) {
                        no_ref(t, &format!("вариант {}.{}", e.name, v.name))?;
                    }
                }
                self.enums.insert(&e.name, e);
            }
            Decl::Func(f) => {
                if self.funcs.insert(&f.name, f).is_some() {
                    return invalid(format!("функция {} объявлена дважды", f.name));
                }
            }
            Decl::Interface(i) => {
                if self.interfaces.insert(&i.name, i).is_some() {
                    return invalid(format!("интерфейс {} объявлен дважды", i.name));
                }
            }
            Decl::Impl(im) => match &im.iface {
                Some(i) if i.name == "std.Drop" => {
                    return invalid(format!(
                        "реализация std.Drop для {} — шаг 4, часть 6 (spec/core-interfaces.md): интерпретатор пока не исполняет",
                        ir_text::ty(&im.for_type)
                    ))
                }
                Some(i) => match &im.for_type {
                    Type::Named(n, args) if i.name == COPY && args.is_empty() => {
                        if !self.plain_copy.insert(n) {
                            return invalid(format!("к {} подходят две реализации {}", n, COPY));
                        }
                    }
                    _ => self.impls.entry(&i.name).or_default().push(im),
                },
                None => self.inherent.push(im),
            },
            Decl::Test(_) => {}
        }
        Ok(())
    }

    /// Что без догадок нельзя исполнять (план, раздел 4, правила 1 и 2): параметры обобщения
    /// повторяются — какой аргумент к какому? — или параметр метода повторяет параметр его
    /// интерфейса или реализации; метод в интерфейсе или реализации повторён; у простого типа
    /// без параметров непростое поле — простота строится на простых полях (10.2; E0204).
    fn check_decl(&self, d: &'m Decl) -> Result<(), Stop> {
        match d {
            Decl::Func(f) => distinct(&f.generics, &[], &format_args!("функция {}", f.name)),
            Decl::Struct(s) => distinct(&s.generics, &[], &format_args!("запись {}", s.name)),
            Decl::Enum(e) => distinct(&e.generics, &[], &format_args!("перечисление {}", e.name)),
            Decl::Interface(i) => {
                distinct(&i.generics, &[], &format_args!("интерфейс {}", i.name))?;
                distinct_methods(
                    i.methods.iter().map(|m| &m.func),
                    &i.generics,
                    &format_args!("интерфейс {}", i.name),
                )
            }
            Decl::Impl(im) => {
                let what = ImplWhat(im);
                if has_self(&im.for_type) {
                    return invalid(format!("{}: Self в типе, для которого она написана", what));
                }
                distinct(&im.generics, &[], &what)?;
                let plain = matches!(&im.for_type, Type::Named(_, args) if args.is_empty());
                if plain && im.iface.as_ref().is_some_and(|i| i.name == COPY) {
                    if let Some(why) = self.copy_fields(&im.for_type)? {
                        return invalid(format!("{}: {} (E0204)", what, why));
                    }
                }
                distinct_methods(im.methods.iter(), &im.generics, &what)
            }
            Decl::Test(_) => Ok(()),
        }
    }

    /// Начало теста или вызова: свой бюджет и ничего запомненного. Шаги, потраченные на поиск
    /// реализаций, не зависят от того, что исполнялось раньше.
    fn start(&self, steps: u64) {
        self.steps.set(steps);
        self.found.borrow_mut().clear();
        self.borders.borrow_mut().clear();
        self.opened.borrow_mut().clear();
        self.unchecked.borrow_mut().clear();
        self.well_formed.borrow_mut().clear();
    }

    /// Списывает `n` шагов.
    fn charge(&self, n: u64) -> Result<(), Stop> {
        let steps = self.steps.get();
        self.steps.set(steps.saturating_sub(n));
        if steps < n {
            return Err(Stop::OutOfSteps);
        }
        Ok(())
    }

    /// Строит подстановкой то, чьи узлы списываются с бюджета по ходу: если шагов не хватит или
    /// узлов больше `TYPE_NODES`, строить дальше не нужно, и память не растёт. Глубже
    /// `TYPE_LEVELS` построенное не идёт дальше.
    fn within<T>(&self, build: impl FnOnce(&mut Room) -> Option<T>) -> Result<T, Stop> {
        let steps = self.steps.get();
        let limit = steps.min(TYPE_NODES);
        let mut room = Room::new(limit);
        let built = build(&mut room);
        let beyond = match built {
            Some(built) if room.deepest <= TYPE_LEVELS => {
                self.steps.set(steps - (limit - room.left));
                return Ok(built);
            }
            Some(_) => format!("глубже {} уровней", TYPE_LEVELS),
            None if steps <= TYPE_NODES => {
                self.steps.set(0);
                return Err(Stop::OutOfSteps);
            }
            None => format!("больше {} узлов", TYPE_NODES),
        };
        match self.root.borrow().as_deref() {
            Some((i, t)) => over_limit(format!(
                "поиск реализации {} для {} строит тип {}",
                ir_text::iface_ref(i),
                ir_text::ty(t),
                beyond
            )),
            None => over_limit(format!("подстановка строит тип {}", beyond)),
        }
    }

    /// Тип после подстановки; построенное — шаги бюджета.
    fn subst_ty<'t>(&self, sub: &Subst, t: &'t Type) -> Result<Cow<'t, Type>, Stop> {
        if sub.is_empty() || !has_params(t) {
            return Ok(Cow::Borrowed(t));
        }
        self.within(|room| sub.apply_in(t, 1, room)).map(Cow::Owned)
    }

    /// Аргументы обобщения после подстановки; построенное — шаги бюджета.
    fn subst_args<'a>(&self, sub: &Subst, args: &'a [GenArg]) -> Result<Cow<'a, [GenArg]>, Stop> {
        if sub.is_empty() || !args_have_params(args) {
            return Ok(Cow::Borrowed(args));
        }
        self.within(|room| sub.args_in(args, 1, room))
            .map(Cow::Owned)
    }

    fn subst_iface<'a>(&self, sub: &Subst, i: &'a IfaceRef) -> Result<Cow<'a, IfaceRef>, Stop> {
        Ok(match self.subst_args(sub, &i.args)? {
            Cow::Borrowed(_) => Cow::Borrowed(i),
            Cow::Owned(args) => Cow::Owned(IfaceRef {
                name: i.name.clone(),
                args,
            }),
        })
    }

    fn is_type(&self, name: &str) -> bool {
        self.structs.contains_key(name) || self.enums.contains_key(name)
    }

    /// Параметры обобщения объявленного типа.
    fn type_generics(&self, name: &str) -> Option<&'m [Generic]> {
        if let Some(s) = self.structs.get(name) {
            return Some(&s.generics);
        }
        self.enums.get(name).map(|e| &e.generics[..])
    }

    /// Тип записан правильно: все имена типов объявлены, аргументов обобщения столько, сколько
    /// параметров, ограничения параметров выполнены, параметров типов и `Self` после
    /// подстановки не осталось, ссылок нет.
    fn check_type(&self, t: &Type) -> Result<(), Stop> {
        match t {
            Type::Scalar(_) | Type::Unit => Ok(()),
            Type::Tuple(ts) => ts.iter().try_for_each(|t| self.check_type(t)),
            Type::Array(t, _) => self.check_type(t),
            Type::Named(n, args) => match self.type_generics(n) {
                Some(g) => {
                    if let Err(e) = check_args(g, args) {
                        return invalid(format!("тип {}: {}", ir_text::ty(t), e));
                    }
                    let bounded = g.iter().any(|g| match g {
                        Generic::Type { bounds, .. } => !bounds.is_empty(),
                        Generic::Reqs { without, .. } => !without.is_empty(),
                    });
                    if bounded && self.well_formed.borrow().contains(t) {
                        return Ok(());
                    }
                    for a in args {
                        if let GenArg::Type(t) = a {
                            self.check_type(t)?;
                        }
                    }
                    if bounded {
                        self.charge(type_size(t).0)?;
                        let s = bind(g, args, &TypeWhat(t))?;
                        self.check_bounds(g, &s, &TypeWhat(t))?;
                        self.well_formed.borrow_mut().insert(t.clone());
                    }
                    Ok(())
                }
                None => invalid(format!("нет типа {}", n)),
            },
            Type::Ref { .. } => invalid(format!("тип {} — {}", ir_text::ty(t), REF_PLACES)),
            Type::Param(n) => invalid(format!("параметр типа {} вне своего обобщения", n)),
            Type::SelfType => invalid("Self вне интерфейса и реализации".to_string()),
        }
    }

    /// Тип переменной функции: ссылка бывает только сверху и без источника — источник
    /// `ref(a)` пишется у результата функции.
    fn check_var_type(&self, t: &Type) -> Result<(), Stop> {
        match t {
            Type::Ref {
                source: Some(s), ..
            } => invalid(format!(
                "тип {}: источник ({}) пишется только у результата функции",
                ir_text::ty(t),
                s
            )),
            Type::Ref { target, .. } => self.check_type(target),
            _ => self.check_type(t),
        }
    }

    /// Результат-ссылка ведёт внутрь параметра, названного в сигнатуре: `ref(a)` — параметра
    /// для чтения, `mut ref(a)` — параметра `mut` (`spec/ir-borrows.md`, правило 9).
    fn check_result(&self, f: &Func, result: &Type) -> Result<(), Stop> {
        let (mutable, source, target) = match result {
            Type::Ref {
                mutable,
                source,
                target,
            } => (*mutable, source, target),
            _ => return Ok(()),
        };
        let what = format!("функция {}: результат {}", f.name, ir_text::ty(result));
        let src = match source {
            Some(s) => s,
            None => {
                return invalid(format!(
                    "{} — не назван параметр, внутрь которого ведёт ссылка",
                    what
                ))
            }
        };
        let (need, kind) = if mutable {
            (Mode::Mut, "mut")
        } else {
            (Mode::Read, "для чтения")
        };
        match f.params.iter().find(|p| p.name == *src) {
            None => invalid(format!("{} — нет параметра {}", what, src)),
            Some(p) if p.mode != need => {
                invalid(format!("{} — параметр {} не {}", what, src, kind))
            }
            Some(_) => self.check_type(target),
        }
    }

    /// Простой ли тип без параметров. Скаляры, `()` и ссылки для чтения простые, кортеж и
    /// массив — если простые элементы; запись и перечисление — по реализации `std.Copy`.
    fn is_copy(&self, t: &Type) -> Result<bool, Stop> {
        Ok(match t {
            Type::Scalar(_) | Type::Unit => true,
            // внутри поиска вход в кортеж и массив — тоже его уровень: стек у них общий
            Type::Tuple(_) | Type::Array(..) if self.level.get() > 0 => {
                return self.deeper(|| self.parts_copy(t))
            }
            Type::Tuple(_) | Type::Array(..) => return self.parts_copy(t),
            Type::Named(n, args) => {
                (args.is_empty() && self.plain_copy.contains(n.as_str()))
                    || matches!(self.find_impl(&self.copy_iface, t)?, Lookup::Found(_))
            }
            Type::Ref { mutable, .. } => !mutable,
            Type::Param(n) => return invalid(format!("параметр типа {} вне своего обобщения", n)),
            Type::SelfType => return invalid("Self вне интерфейса и реализации".to_string()),
        })
    }

    /// Простые ли элементы кортежа и массива.
    fn parts_copy(&self, t: &Type) -> Result<bool, Stop> {
        match t {
            Type::Tuple(ts) => {
                for t in ts {
                    if !self.is_copy(t)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Type::Array(t, _) => self.is_copy(t),
            _ => self.is_copy(t),
        }
    }

    /// Первая непростая часть записи или перечисления `t` без параметров — поле или значение
    /// варианта — словами: простота типа строится на простоте частей (10.2; E0204). `None` —
    /// все части простые.
    fn copy_fields(&self, t: &Type) -> Result<Option<String>, Stop> {
        let (n, args) = match t {
            Type::Named(n, args) => (n, args),
            _ => return Ok(None),
        };
        if let Some(s) = self.structs.get(n.as_str()) {
            let sub = bind(&s.generics, args, &TypeWhat(t))?;
            for f in &s.fields {
                let ft = self.subst_ty(&sub, &f.ty)?;
                if !self.is_copy(&ft)? {
                    return Ok(Some(format!(
                        "поле {} типа {} не простое",
                        f.name,
                        ir_text::ty(&ft)
                    )));
                }
            }
        } else if let Some(e) = self.enums.get(n.as_str()) {
            let sub = bind(&e.generics, args, &TypeWhat(t))?;
            for v in &e.variants {
                for pt in payload_types(&v.payload) {
                    let pt = self.subst_ty(&sub, pt)?;
                    if !self.is_copy(&pt)? {
                        return Ok(Some(format!(
                            "значение варианта {} типа {} не простое",
                            v.name,
                            ir_text::ty(&pt)
                        )));
                    }
                }
            }
        }
        Ok(None)
    }

    /// Выполнено ли ограничение `t: iface` у типа без параметров.
    fn satisfies(&self, t: &Type, iface: &IfaceRef) -> Result<bool, Stop> {
        if iface.name == COPY && iface.args.is_empty() {
            return self.is_copy(t);
        }
        if compared_by_parts(iface, t) {
            // внутри поиска вход в кортеж и массив — тоже его уровень, как в `is_copy`
            if self.level.get() > 0 {
                return self.deeper(|| self.parts_satisfy(t, iface));
            }
            return self.parts_satisfy(t, iface);
        }
        Ok(matches!(self.find_impl(iface, t)?, Lookup::Found(_)))
    }

    /// Реализуют ли интерфейс все элементы кортежа или массива.
    fn parts_satisfy(&self, t: &Type, iface: &IfaceRef) -> Result<bool, Stop> {
        match t {
            Type::Tuple(ts) => {
                for t in ts {
                    if !self.satisfies(t, iface)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Type::Array(t, _) => self.satisfies(t, iface),
            _ => self.satisfies(t, iface),
        }
    }

    /// Первое невыполненное ограничение параметров `generics` или нарушенный запрет переменной
    /// требований при подстановке `s` — словами; `None` — всё выполнено.
    fn unmet(&self, generics: &[Generic], s: &Subst) -> Result<Option<String>, Stop> {
        for g in generics {
            let (name, bounds) = match g {
                Generic::Type { name, bounds } => (name, bounds),
                Generic::Reqs { name, without } => {
                    if without.is_empty() {
                        continue;
                    }
                    let Some(set) = s.reqs.get(name) else {
                        return Ok(Some(format!("у переменной {} нет аргумента", name)));
                    };
                    let without = self.within(|room| s.reqs_in(without, 1, room))?;
                    let banned = |q: &&Req| without.iter().any(|w| same_req(w, q));
                    match set.iter().find(banned) {
                        Some(q) => {
                            let q = ir_text::req(q);
                            return Ok(Some(format!("запрет {} without ({}) нарушен", name, q)));
                        }
                        None => continue,
                    }
                }
            };
            let t = match s.types.get(name) {
                Some(t) => t,
                None => return Ok(Some(format!("у параметра {} нет аргумента", name))),
            };
            for b in bounds {
                let i = self.subst_iface(s, &b.iface)?;
                if !self.satisfies(t, &i)? {
                    return Ok(Some(format!(
                        "ограничение {}: {} не выполнено для {}",
                        name,
                        ir_text::iface_ref(&i),
                        ir_text::ty(t)
                    )));
                }
                if let Some(why) = self.outside(t, &i, b, s)? {
                    return Ok(Some(format!("ограничение {}: {}", name, why)));
                }
            }
        }
        Ok(None)
    }

    /// Требование метода интерфейса `i` у типа `t`, который его реализует, за границей
    /// ограничения `b` — словами; `None` — требования в границе или границы нет.
    fn outside(
        &self,
        t: &Type,
        i: &IfaceRef,
        b: &Bound,
        s: &Subst,
    ) -> Result<Option<String>, Stop> {
        let (Some(uses), Some(decl)) = (&b.uses, self.interfaces.get(i.name.as_str())) else {
            return Ok(None);
        };
        let mut uses = self.within(|room| s.reqs_in(uses, 1, room))?;
        uses.iter_mut().for_each(in_order);
        for m in &decl.methods {
            let mut method = Req::Method {
                ty: t.clone(),
                iface: i.clone(),
                method: m.func.name.clone(),
            };
            in_order(&mut method);
            let method = Rc::new(method);
            if let Some(q) = self.beyond(&method, &uses)? {
                let uses: Vec<String> = uses.iter().map(ir_text::req).collect();
                return Ok(Some(format!(
                    "{} требует {}, а граница — uses ({})",
                    ir_text::req(&method),
                    ir_text::req(&q),
                    uses.join(", ")
                )));
            }
        }
        Ok(None)
    }

    /// Требование метода, которого нет в границе `uses`; `None` — в ней есть все. Сверяются службы
    /// и свойства: вместо `(X as I).m` — требования найденного метода.
    ///
    /// Раскрыть всё до конца можно не всегда: методы бывают нужны друг другу с растущим аргументом,
    /// а проверщику хватает того, что пункт стоит в самой границе. Поэтому пункты раскрываются
    /// понемногу, с каждым разом глубже, и каждый раз сверяется то, что раскрыто.
    fn beyond(&self, method: &Rc<Req>, uses: &[Req]) -> Result<Option<Rc<Req>>, Stop> {
        self.charge(req_size(method).0)?;
        let borders = self.borders.borrow();
        let known = borders.get(uses).and_then(|known| known.get(method));
        if let Some(known) = known.cloned() {
            return Ok(known);
        }
        drop(borders);
        // граница живёт, пока живёт итог
        self.charge(uses.iter().map(|q| req_size(q).0).sum())?;
        let all = uses.iter().filter(|q| is_method(q)).cloned().map(Rc::new);
        let all: Vec<Rc<Req>> = all.chain([method.clone()]).collect();
        let mut room = BORDER_NODES;
        // сначала — без раскрытия: ответ бывает готов
        let mut most = 0;
        let beyond = loop {
            let opened = self.open(all.clone(), most, &mut room)?;
            let deep = if opened { usize::MAX } else { most };
            if let Some(beyond) = self.compare(method, uses, deep, &mut room)? {
                break beyond;
            }
            most = 4.max(2 * most);
        };
        let mut borders = self.borders.borrow_mut();
        let known = borders.entry(uses.to_vec()).or_default();
        known.insert(method.clone(), beyond.clone());
        Ok(beyond)
    }

    /// Сверяет требования метода с границей, раскрывая с каждой стороны не больше `most` пунктов.
    /// `None` — этого не хватило.
    fn compare(
        &self,
        method: &Rc<Req>,
        uses: &[Req],
        most: usize,
        room: &mut u64,
    ) -> Result<Option<Option<Rc<Req>>>, Stop> {
        let mut allowed: HashSet<Req> = uses.iter().cloned().collect();
        let mut closed: VecDeque<Req> = uses.iter().filter(|q| is_method(q)).cloned().collect();
        for _ in 0..most {
            let Some(q) = closed.pop_front() else {
                break;
            };
            for q in self.next(&q, room)? {
                if allowed.insert(q.clone()) && is_method(&q) {
                    closed.push_back(q);
                }
            }
        }
        let mut seen = HashSet::new();
        let mut work = vec![method.clone()];
        while let Some(q) = work.pop() {
            if allowed.contains(&*q) || !seen.insert(q.clone()) {
                continue;
            }
            if !is_method(&q) {
                // за границей то, чего нет и в раскрытой целиком
                return Ok(closed.is_empty().then_some(Some(q)));
            }
            if seen.len() > most {
                return Ok(None);
            }
            work.extend(self.next(&q, room)?.into_iter().map(Rc::new));
        }
        Ok(Some(None))
    }

    /// Раскрывает пункты до конца — до служб, свойств и переменных. Раскрытое запоминается и у тех,
    /// которые понадобились по дороге: о `W[X]` спрашивают то же, что уже спросили об `X`. Методы
    /// могут требовать друг друга по кругу; у всех на круге требования одни — всё, чего круг
    /// достигает (алгоритм Тарьяна). Набор больше своей записи не строится: у длинной цепочки
    /// методов, где у каждого своя служба, такие наборы складывались бы в квадрат. Раскрывает не
    /// больше `most` пунктов; `false` — этого не хватило. Пункт без набора, который понадобился ещё
    /// раз, раскрывается снова и считается снова.
    fn open(&self, items: Vec<Rc<Req>>, most: usize, room: &mut u64) -> Result<bool, Stop> {
        struct Node {
            /// Пункт, который раскрывается; у начального набора его нет.
            q: Option<Rc<Req>>,
            /// Чего требует его метод, сколько этого и что из этого уже собрано.
            work: Vec<Rc<Req>>,
            size: usize,
            found: Gathered,
            /// Самый ранний из `nodes`, которого он достигает.
            low: usize,
        }
        let node = |q, work: Vec<Rc<Req>>, low| Node {
            q,
            size: work.len(),
            work,
            found: Gathered::default(),
            low,
        };
        // раскрываемые и те, чей круг ещё не пройден; `path` — от начального набора к последнему
        let mut nodes = vec![node(None, items, 0)];
        let mut path = vec![0];
        let mut places: HashMap<Rc<Req>, usize> = HashMap::new();
        let mut left = most;
        loop {
            let at = path[path.len() - 1];
            let top = &mut nodes[at];
            if let Some(q) = top.work.pop() {
                if !is_method(&q) {
                    top.found.names.push(Req::clone(&q));
                    continue;
                }
                if let Some(&place) = places.get(&q) {
                    top.low = top.low.min(place);
                    continue;
                }
                let opened = self.opened.borrow().get(&q).cloned();
                if let Some(names) = opened {
                    top.found.sets.push(names);
                    continue;
                }
                if left == 0 {
                    return Ok(false);
                }
                left -= 1;
                let work = self.needs(&q, room)?.into_iter().map(Rc::new).collect();
                let place = nodes.len();
                nodes.push(node(Some(q.clone()), work, place));
                places.insert(q, place);
                path.push(place);
                continue;
            }
            path.pop();
            let low = top.low;
            let Some(&up) = path.last() else {
                return Ok(true);
            };
            if low < at {
                nodes[up].low = nodes[up].low.min(low);
                continue;
            }
            // дальше `at` никто не ведёт: он и все после него — один круг
            let (mut circle, mut size, mut found) = (Vec::new(), 0, Gathered::default());
            for node in nodes.split_off(at) {
                circle.extend(node.q);
                size += node.size;
                found.add(node.found);
            }
            for q in &circle {
                places.remove(q);
            }
            match self.union(&found, 32 + 2 * size)? {
                Some(names) => {
                    let mut opened = self.opened.borrow_mut();
                    opened.extend(circle.into_iter().map(|q| (q, names.clone())));
                    nodes[up].found.sets.push(names);
                }
                None => nodes[up].found.add(found),
            }
        }
    }

    /// Собранное одним набором; `None` — ради него пришлось бы копировать больше `most` имён.
    /// Обычно всё уже есть в одном из наборов, и копировать нечего.
    fn union(&self, found: &Gathered, most: usize) -> Result<Option<Names>, Stop> {
        if found.names.len() + found.sets.len() > most {
            return Ok(None);
        }
        let mut sets = found.sets.clone();
        sets.sort_by_key(|set| set.len());
        let largest = sets.pop().unwrap_or_default();
        sets.retain(|set| !Rc::ptr_eq(set, &largest));
        let copied = found.names.len() + sets.iter().map(|set| set.len()).sum::<usize>();
        if copied > most {
            return Ok(None);
        }
        self.charge(copied as u64)?;
        let mut names = found.names.clone();
        names.extend(sets.iter().flat_map(|set| set.iter().cloned()));
        names.retain(|q| largest.binary_search(q).is_err());
        if names.is_empty() {
            return Ok(Some(largest));
        }
        if copied + largest.len() > most {
            return Ok(None);
        }
        self.charge(largest.len() as u64)?;
        names.extend(largest.iter().cloned());
        names.sort();
        names.dedup();
        Ok(Some(names.into()))
    }

    /// Чего требует пункт: если он раскрыт до конца — сразу всё, иначе — то, что в `uses` самого
    /// метода.
    fn next(&self, q: &Req, room: &mut u64) -> Result<Vec<Req>, Stop> {
        let opened = self.opened.borrow().get(q).cloned();
        match opened {
            Some(names) => {
                self.charge(names.len() as u64)?;
                Ok(names.to_vec())
            }
            None => self.needs(q, room),
        }
    }

    /// Что требует пункт `(T as I).m` без параметров: требования найденного метода, а у `eq` и
    /// `cmp` кортежей и массивов — тех же методов у элементов (план, раздел 5). Узлы раскрытого
    /// пункта списываются с `room`.
    fn needs(&self, q: &Req, room: &mut u64) -> Result<Vec<Req>, Stop> {
        let Req::Method { ty, iface, method } = q else {
            return Ok(Vec::new());
        };
        let nodes = req_size(q).0;
        self.charge(nodes)?;
        *room = match room.checked_sub(nodes) {
            Some(left) => left,
            None => {
                return over_limit(format!(
                    "сверка с границей раскрывает больше {} узлов требований",
                    BORDER_NODES
                ))
            }
        };
        if compared_by_parts(iface, ty) {
            let parts: &[Type] = match ty {
                Type::Tuple(ts) => ts,
                Type::Array(t, _) => std::slice::from_ref(t.as_ref()),
                _ => &[],
            };
            let part = |t: &Type| Req::Method {
                ty: t.clone(),
                iface: iface.clone(),
                method: method.clone(),
            };
            return Ok(parts.iter().map(part).collect());
        }
        let (found, decl) = match (
            self.find_impl(iface, ty)?,
            self.interfaces.get(iface.name.as_str()),
        ) {
            (Lookup::Found(found), Some(decl)) => (found, *decl),
            _ => {
                return invalid(format!(
                    "{}: {} не реализует {}",
                    ir_text::req(q),
                    ir_text::ty(ty),
                    ir_text::iface_ref(iface)
                ))
            }
        };
        let mut s = found.subst;
        let own = found.decl.methods.iter().find(|f| f.name == *method);
        let default = decl.methods.iter().find(|m| m.func.name == *method);
        let uses = match (own, default) {
            (Some(f), _) => &f.uses,
            (None, Some(m)) => {
                s = bind(&decl.generics, &iface.args, &ImplFor(iface, ty))?;
                &m.func.uses
            }
            (None, None) => {
                return invalid(format!(
                    "{}: у интерфейса нет такого метода",
                    ir_text::req(q)
                ))
            }
        };
        s.self_ty = Some(ty.clone());
        let mut needs = self.within(|room| s.reqs_in(uses, 1, room))?;
        needs.iter_mut().for_each(in_order);
        Ok(needs)
    }

    /// Ограничения вызываемого выполнены: иначе IR неверен (план, раздел 4, правило 4).
    fn check_bounds(
        &self,
        generics: &[Generic],
        s: &Subst,
        what: &dyn fmt::Display,
    ) -> Result<(), Stop> {
        match self.unmet(generics, s)? {
            Some(why) => invalid(format!("{}: {}", what, why)),
            None => Ok(()),
        }
    }

    /// Ищет `key` на следующем уровне поиска реализаций и возвращает итог с числом уровней,
    /// которые понадобились, считая этот. Поиск, который требует сам себя, — неверный IR, а
    /// глубже `SEARCH_DEPTH` — предел интерпретатора.
    fn in_search<T>(
        &self,
        key: &Sought,
        find: impl FnOnce() -> Result<T, Stop>,
    ) -> Result<(T, usize), Stop> {
        // искомое живёт в ключе, в подстановке реализации и как Self — это тоже шаги
        let (nodes, _) = beside(key.0.args.iter().map(arg_size).chain([type_size(&key.1)]));
        self.charge(3 * nodes)?;
        if self.searching.borrow().contains(key) {
            return invalid(format!(
                "поиск реализации {} для {} требует сам себя",
                ir_text::iface_ref(&key.0),
                ir_text::ty(&key.1)
            ));
        }
        let above = self.level.get();
        if above == 0 {
            self.root.replace(Some(key.clone()));
        }
        self.searching.borrow_mut().insert(key.clone());
        let outer = self.reach.replace(above + 1);
        let out = self.deeper(find);
        self.searching.borrow_mut().remove(key);
        let reach = self.reach.get();
        self.reach.set(reach.max(outer));
        if above == 0 {
            self.root.replace(None);
        }
        Ok((out?, reach - above))
    }

    /// Уровень поиска глубже.
    fn deeper<T>(&self, find: impl FnOnce() -> Result<T, Stop>) -> Result<T, Stop> {
        let above = self.level.get();
        self.reach_to(above + 1)?;
        self.level.set(above + 1);
        let out = find();
        self.level.set(above);
        out
    }

    /// Запомненный итог поиска, которому понадобилось `levels` уровней: глубина та же, как если
    /// бы он шёл заново.
    fn known_search(&self, levels: usize) -> Result<(), Stop> {
        self.reach_to(self.level.get() + levels)
    }

    /// Поиск дошёл до уровня `depth`.
    fn reach_to(&self, depth: usize) -> Result<(), Stop> {
        self.reach.set(self.reach.get().max(depth));
        // один уровень предела не превышает, поэтому начальное искомое есть
        match self.root.borrow().as_deref() {
            Some((i, t)) if depth > SEARCH_DEPTH => over_limit(format!(
                "поиск реализации {} для {} глубже {} уровней",
                ir_text::iface_ref(i),
                ir_text::ty(t),
                SEARCH_DEPTH
            )),
            _ => Ok(()),
        }
    }

    /// Реализация интерфейса `iface` для типа `t` — оба без параметров. Подходит та, чей
    /// заголовок совпадает с ними при подстановке её параметров; две подходящие — неверный IR
    /// (решение 2), как и параметр реализации, который не получил аргумента. Если ограничение
    /// подошедшей не выполнено, тип интерфейс не реализует. Глубина поиска ограничена
    /// (`SEARCH_DEPTH`); итог запоминается, а найденное для самой программы проверяет
    /// `check_found`.
    fn find_impl(&self, iface: &IfaceRef, t: &Type) -> Result<Lookup<'m>, Stop> {
        let candidates = match self.impls.get(iface.name.as_str()) {
            Some(c) => c,
            None => return Ok(Lookup::Missing),
        };
        // быстрый отказ без копий: ни одна реализация не начинается так, как этот тип
        if !candidates.iter().any(|d| same_head(&d.for_type, t)) {
            return Ok(Lookup::Missing);
        }
        let key = Rc::new((iface.clone(), t.clone()));
        let asks = self.level.get() == 0;
        let known = self.found.borrow_mut().get_mut(&key).map(|k| {
            let new = asks && !k.asked;
            k.asked |= asks;
            (k.lookup.clone(), k.levels, new)
        });
        let (lookup, new) = match known {
            Some((lookup, levels, new)) => {
                self.known_search(levels)?;
                (lookup, new)
            }
            None => {
                let (lookup, levels) =
                    self.in_search(&key, || self.search(iface, t, candidates))?;
                let known = Known {
                    lookup: lookup.clone(),
                    levels,
                    asked: asks,
                };
                self.found.borrow_mut().insert(key.clone(), known);
                (lookup, asks)
            }
        };
        if new && matches!(lookup, Lookup::Found(_)) {
            self.unchecked.borrow_mut().push(key);
            self.check_found()?;
        }
        Ok(lookup)
    }

    /// Проверяет найденное для программы, когда поиск кончился: тип реализует и интерфейсы, которые
    /// требует найденный (E0277), а у реализации `Copy` части типа простые (E0204) — иначе IR
    /// неверен. О них программа тем самым спрашивает тоже, а о найденном по дороге к ним — нет: у
    /// `P[X]`, который требует `Q[W[X]]`, и `impl[X, T: P[X]] Q[X] for T` верная программа
    /// проверялась бы без конца.
    fn check_found(&self) -> Result<(), Stop> {
        if self.checking.replace(true) {
            return Ok(());
        }
        let mut out = Ok(());
        while out.is_ok() {
            let Some(key) = self.unchecked.borrow_mut().pop() else {
                break;
            };
            out = self.check_impl_of(&key.0, &key.1);
        }
        self.checking.set(false);
        out
    }

    fn check_impl_of(&self, iface: &IfaceRef, t: &Type) -> Result<(), Stop> {
        self.check_supers(iface, t)?;
        if iface.name == COPY {
            if let Some(why) = self.copy_fields(t)? {
                return invalid(format!("{}: {} (E0204)", ImplFor(iface, t), why));
            }
        }
        Ok(())
    }

    fn search(
        &self,
        iface: &IfaceRef,
        t: &Type,
        candidates: &[&'m ImplDecl],
    ) -> Result<Lookup<'m>, Stop> {
        let what = ImplFor(iface, t);
        let mut hit: Option<Found<'m>> = None;
        for d in candidates {
            let head = match &d.iface {
                Some(i) if i.args.len() == iface.args.len() => i,
                _ => continue,
            };
            let mut s = Subst::default();
            let mut later = Vec::new();
            let mut fits = unify(&d.for_type, t, &mut s, &mut later);
            // в аргументах интерфейса и в ограничениях реализации Self — это тип, для которого
            // она написана
            s.self_ty = Some(t.clone());
            fits = fits
                && head
                    .args
                    .iter()
                    .zip(&iface.args)
                    .all(|(x, y)| unify_arg(x, y, &mut s, &mut later));
            if !fits || !sets_fit(&later, &s, &what)? {
                continue;
            }
            if hit.is_some() {
                return invalid(format!(
                    "к {} подходят две реализации {}",
                    ir_text::ty(t),
                    ir_text::iface_ref(iface)
                ));
            }
            hit = Some(Found { decl: d, subst: s });
        }
        let mut h = match hit {
            Some(h) => h,
            None => return Ok(Lookup::Missing),
        };
        for g in &h.decl.generics {
            let bound = match g {
                Generic::Type { name, .. } => h.subst.types.contains_key(name),
                Generic::Reqs { name, .. } => h.subst.reqs.contains_key(name),
            };
            if !bound {
                return invalid(format!(
                    "{}: параметр {} не встречается ни в интерфейсе, ни в типе",
                    what,
                    g_name(g)
                ));
            }
        }
        if let Some(why) = self.unmet(&h.decl.generics, &h.subst)? {
            return Ok(Lookup::Unmet(why));
        }
        // запоминается без Self: тип уже есть в искомом, а вызов подставит свой
        h.subst.self_ty = None;
        Ok(Lookup::Found(h))
    }

    /// Тип, который реализует `iface`, реализует и интерфейсы, которые она требует (план,
    /// раздел 3; E0277): `std.Ord` требует `std.Eq`.
    fn check_supers(&self, iface: &IfaceRef, t: &Type) -> Result<(), Stop> {
        let decl = match self.interfaces.get(iface.name.as_str()) {
            Some(d) => *d,
            None => return invalid(format!("нет интерфейса {}", iface.name)),
        };
        if decl.supers.is_empty() {
            return Ok(());
        }
        let what = ImplFor(iface, t);
        let mut s = bind(&decl.generics, &iface.args, &what)?;
        s.self_ty = Some(t.clone());
        for b in &decl.supers {
            let sup = self.subst_iface(&s, &b.iface)?;
            if !self.satisfies(t, &sup)? {
                return invalid(format!(
                    "{}: {} не реализует {}, а его требует {} (E0277)",
                    what,
                    ir_text::ty(t),
                    ir_text::iface_ref(&sup),
                    ir_text::iface_ref(iface)
                ));
            }
            if let Some(why) = self.outside(t, &sup, b, &s)? {
                return invalid(format!("{}: {}", what, why));
            }
        }
        Ok(())
    }

    /// Собственный метод `method` типа `t` без параметров: ровно одна собственная реализация,
    /// чей заголовок совпадает с типом, содержит его. Её ограничения, где `Self` — это `t`,
    /// выполнены. Ищется при каждом вызове: реализаций с методом обычно одна-две.
    fn find_inherent(&self, t: &Type, method: &str) -> Result<(&'m Func, Subst), Stop> {
        let mut hit: Option<(&'m ImplDecl, &'m Func, Subst)> = None;
        for d in &self.inherent {
            if !same_head(&d.for_type, t) {
                continue;
            }
            let f = match d.methods.iter().find(|f| f.name == method) {
                Some(f) => f,
                None => continue,
            };
            let mut s = Subst::default();
            let mut later = Vec::new();
            if !unify(&d.for_type, t, &mut s, &mut later) || !sets_fit(&later, &s, &ImplWhat(d))? {
                continue;
            }
            if hit.is_some() {
                return invalid(format!(
                    "к {} подходят два собственных метода {}",
                    ir_text::ty(t),
                    method
                ));
            }
            hit = Some((d, f, s));
        }
        let (d, f, mut s) = match hit {
            Some(h) => h,
            None => {
                return invalid(format!(
                    "у {} нет собственного метода {}",
                    ir_text::ty(t),
                    method
                ))
            }
        };
        let what = InherentOf(t);
        for g in &d.generics {
            let bound = match g {
                Generic::Type { name, .. } => s.types.contains_key(name),
                Generic::Reqs { name, .. } => s.reqs.contains_key(name),
            };
            if !bound {
                return invalid(format!(
                    "{}: параметр {} не встречается в типе",
                    what,
                    g_name(g)
                ));
            }
        }
        s.self_ty = Some(t.clone());
        self.check_bounds(&d.generics, &s, &what)?;
        Ok((f, s))
    }

    /// Значение `std.Order.Equal`.
    fn order_equal(&self) -> Option<Value> {
        let order = self.enums.get("std.Order")?;
        let equal = order.variants.iter().position(|v| v.name == "Equal")?;
        Some(Value::Enum(order.name.clone(), equal, Vec::new()))
    }

    fn is_never(&self, t: &Type) -> bool {
        match t {
            Type::Named(n, _) => self
                .enums
                .get(n.as_str())
                .is_some_and(|e| e.variants.is_empty()),
            _ => false,
        }
    }

    /// Подстановка для типа `Named(n, args)` по параметрам его объявления; `None` — аргументы
    /// не подходят к параметрам.
    fn type_subst(generics: &[Generic], args: &[GenArg]) -> Option<Subst> {
        if generics.is_empty() && args.is_empty() {
            return Some(Subst::default());
        }
        bind(generics, args, &"").ok()
    }

    /// Значение целиком подходит к типу без параметров: все части на месте и нужных типов.
    fn conforms(&self, v: &Value, t: &Type) -> bool {
        self.conforms_in(v, t, None)
    }

    /// То же для типа части обобщённого объявления: его параметры читаются в окружении `env`.
    /// Типы не копируются, поэтому проверка глубоко вложенного значения линейна.
    fn conforms_in(&self, v: &Value, t: &Type, env: Option<&Env>) -> bool {
        match (v, t) {
            (Value::Int(s, n), Type::Scalar(s2)) => {
                s == s2 && s.int_range().is_some_and(|(lo, hi)| lo <= *n && *n <= hi)
            }
            (Value::F32(_), Type::Scalar(Scalar::F32))
            | (Value::F64(_), Type::Scalar(Scalar::F64))
            | (Value::Bool(_), Type::Scalar(Scalar::Bool))
            | (Value::Char(_), Type::Scalar(Scalar::Char))
            | (Value::Unit, Type::Unit) => true,
            (Value::Tuple(xs), Type::Tuple(ts)) => {
                xs.len() == ts.len()
                    && xs
                        .iter()
                        .zip(ts)
                        .all(|(x, t)| self.slot_conforms_in(x, t, env))
            }
            (Value::Array(xs), Type::Array(t, n)) => {
                xs.len() as u64 == *n && xs.iter().all(|x| self.slot_conforms_in(x, t, env))
            }
            (Value::Struct(name, xs), Type::Named(n, args)) => {
                name == n
                    && self.structs.get(n.as_str()).is_some_and(|s| {
                        // у записи без параметров типы полей без параметров
                        let inner = Env {
                            generics: &s.generics,
                            args,
                            outer: env,
                        };
                        let inner = (!s.generics.is_empty()).then_some(&inner);
                        s.generics.len() == args.len()
                            && s.fields.len() == xs.len()
                            && xs
                                .iter()
                                .zip(&s.fields)
                                .all(|(x, f)| self.slot_conforms_in(x, &f.ty, inner))
                    })
            }
            (
                Value::Ref(p),
                Type::Ref {
                    mutable, target, ..
                },
            ) => p.mutable == *mutable && same_type(&p.ty, &env_apply(target, env)),
            (Value::Enum(name, vi, xs), Type::Named(n, args)) => {
                name == n
                    && self.enums.get(n.as_str()).is_some_and(|e| {
                        let inner = Env {
                            generics: &e.generics,
                            args,
                            outer: env,
                        };
                        let inner = (!e.generics.is_empty()).then_some(&inner);
                        e.generics.len() == args.len()
                            && e.variants.get(*vi).is_some_and(|var| {
                                let ts = payload_types(&var.payload);
                                ts.len() == xs.len()
                                    && xs
                                        .iter()
                                        .zip(ts)
                                        .all(|(x, t)| self.slot_conforms_in(x, t, inner))
                            })
                    })
            }
            (_, Type::Param(p)) => match env.and_then(|e| e.lookup(p)) {
                Some((t, outer)) => self.conforms_in(v, t, outer),
                None => false,
            },
            _ => false,
        }
    }

    fn slot_conforms_in(&self, s: &Slot, t: &Type, env: Option<&Env>) -> bool {
        s.as_ref().is_some_and(|v| self.conforms_in(v, t, env))
    }

    /// Осталось ли в значении то, что нужно отдать или уничтожить. У значения без перемещённых
    /// частей это так, если тип не простой; у частично перемещённого считаются оставшиеся части.
    fn owns(&self, v: &Value, t: &Type) -> Result<bool, Stop> {
        self.owns_in(v, t, None)
    }

    fn owns_in(&self, v: &Value, t: &Type, env: Option<&Env>) -> Result<bool, Stop> {
        if let Type::Param(p) = t {
            return match env.and_then(|e| e.lookup(p)) {
                Some((t, outer)) => self.owns_in(v, t, outer),
                None => invalid(format!("параметр типа {} вне своего обобщения", p)),
            };
        }
        // ссылка ничем не владеет: её заём кончает `end`, а не `drop`
        if matches!(t, Type::Ref { .. }) {
            return Ok(false);
        }
        if is_complete(v) {
            let copy = if env.is_some() && has_params(t) {
                self.is_copy(&env_apply(t, env))?
            } else {
                self.is_copy(t)?
            };
            return Ok(!copy);
        }
        let any = |xs: &[Slot], ts: Vec<&Type>, env: Option<&Env>| -> Result<bool, Stop> {
            for (x, t) in xs.iter().zip(ts) {
                if let Some(x) = x {
                    if self.owns_in(x, t, env)? {
                        return Ok(true);
                    }
                }
            }
            Ok(false)
        };
        match (v, t) {
            (Value::Tuple(xs), Type::Tuple(ts)) => any(xs, ts.iter().collect(), env),
            (Value::Array(xs), Type::Array(t, _)) => any(xs, vec![t.as_ref(); xs.len()], env),
            (Value::Struct(_, xs), Type::Named(n, args)) => match self.structs.get(n.as_str()) {
                Some(s) => {
                    let inner = Env {
                        generics: &s.generics,
                        args,
                        outer: env,
                    };
                    let inner = (!s.generics.is_empty()).then_some(&inner);
                    any(xs, s.fields.iter().map(|f| &f.ty).collect(), inner)
                }
                None => Ok(true),
            },
            (Value::Enum(_, vi, xs), Type::Named(n, args)) => {
                let e = self.enums.get(n.as_str());
                match (e, e.and_then(|e| e.variants.get(*vi))) {
                    (Some(e), Some(var)) => {
                        let inner = Env {
                            generics: &e.generics,
                            args,
                            outer: env,
                        };
                        let inner = (!e.generics.is_empty()).then_some(&inner);
                        any(xs, payload_types(&var.payload), inner)
                    }
                    _ => Ok(true),
                }
            }
            _ => Ok(true),
        }
    }
}

/// Окружение типа части обобщённого объявления: параметры объявления и аргументы, а сами
/// аргументы читаются в окружении снаружи — у типа без параметров его нет.
#[derive(Clone, Copy)]
struct Env<'a> {
    generics: &'a [Generic],
    args: &'a [GenArg],
    outer: Option<&'a Env<'a>>,
}

impl<'a> Env<'a> {
    /// Аргумент параметра `p` — тип или набор требований — и окружение, в котором его читать.
    fn arg(&self, p: &str) -> Option<(&'a GenArg, Option<&'a Env<'a>>)> {
        let i = self.generics.iter().position(|g| g_name(g) == p)?;
        Some((self.args.get(i)?, self.outer))
    }

    /// Аргумент параметра типа `p` и окружение, в котором его читать.
    fn lookup(&self, p: &str) -> Option<(&'a Type, Option<&'a Env<'a>>)> {
        match self.arg(p)? {
            (GenArg::Type(t), outer) => Some((t, outer)),
            (GenArg::Reqs(_), _) => None,
        }
    }
}

/// Набор требований в окружении: переменная раскрывается в свой набор, повторы убираются.
fn env_reqs(r: &[Req], env: Option<&Env>) -> Vec<Req> {
    fn add(out: &mut Vec<Req>, q: Req) {
        if !out.iter().any(|x| same_req(x, &q)) {
            out.push(q);
        }
    }
    let mut out = Vec::new();
    for q in r {
        match q {
            Req::Var(v) => match env.and_then(|e| e.arg(v)) {
                Some((GenArg::Reqs(set), outer)) => env_reqs(set, outer)
                    .into_iter()
                    .for_each(|x| add(&mut out, x)),
                _ => add(&mut out, q.clone()),
            },
            Req::Method { ty, iface, method } => add(
                &mut out,
                Req::Method {
                    ty: env_apply(ty, env),
                    iface: IfaceRef {
                        name: iface.name.clone(),
                        args: env_args(&iface.args, env),
                    },
                    method: method.clone(),
                },
            ),
            Req::Name(_) | Req::Crash => add(&mut out, q.clone()),
        }
    }
    out
}

fn env_args(args: &[GenArg], env: Option<&Env>) -> Vec<GenArg> {
    args.iter()
        .map(|a| match a {
            GenArg::Type(t) => GenArg::Type(env_apply(t, env)),
            GenArg::Reqs(r) => GenArg::Reqs(env_reqs(r, env)),
        })
        .collect()
}

/// Тип в окружении — уже без параметров; без окружения — тот же тип.
fn env_apply(t: &Type, env: Option<&Env>) -> Type {
    match env {
        None => t.clone(),
        Some(e) => match t {
            Type::Param(p) => match e.lookup(p) {
                Some((t, outer)) => env_apply(t, outer),
                None => t.clone(),
            },
            Type::Named(n, args) => Type::Named(n.clone(), env_args(args, env)),
            Type::Tuple(ts) => Type::Tuple(ts.iter().map(|t| env_apply(t, env)).collect()),
            Type::Array(t, n) => Type::Array(Box::new(env_apply(t, env)), *n),
            Type::Ref {
                mutable,
                source,
                target,
            } => Type::Ref {
                mutable: *mutable,
                source: source.clone(),
                target: Box::new(env_apply(target, env)),
            },
            Type::Scalar(_) | Type::Unit | Type::SelfType => t.clone(),
        },
    }
}

/// Имя параметра обобщения — для сообщений.
fn g_name(g: &Generic) -> &str {
    match g {
        Generic::Type { name, .. } | Generic::Reqs { name, .. } => name,
    }
}

/// Параметры обобщения не повторяются — ни в своём списке, ни в `outer`: у метода одна
/// область с параметрами его интерфейса или реализации.
fn distinct(generics: &[Generic], outer: &[Generic], what: &dyn fmt::Display) -> Result<(), Stop> {
    for (i, g) in generics.iter().enumerate() {
        let n = g_name(g);
        if generics[..i].iter().any(|h| g_name(h) == n) {
            return invalid(format!("{}: параметр обобщения {} повторён", what, n));
        }
        if outer.iter().any(|h| g_name(h) == n) {
            return invalid(format!(
                "{}: параметр обобщения {} уже объявлен в заголовке",
                what, n
            ));
        }
    }
    Ok(())
}

/// Методы интерфейса или реализации не повторяются, а их параметры обобщения — свои и
/// заголовка `outer`.
fn distinct_methods<'a>(
    methods: impl Iterator<Item = &'a Func>,
    outer: &[Generic],
    what: &dyn fmt::Display,
) -> Result<(), Stop> {
    let mut seen = HashSet::new();
    for f in methods {
        if !seen.insert(f.name.as_str()) {
            return invalid(format!("{}: метод {} повторён", what, f.name));
        }
        distinct(
            &f.generics,
            outer,
            &format_args!("{}, метод {}", what, f.name),
        )?;
    }
    Ok(())
}

/// Тип — для сообщений.
struct TypeWhat<'a>(&'a Type);

impl fmt::Display for TypeWhat<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "тип {}", ir_text::ty(self.0))
    }
}

/// Реализация интерфейса для типа без параметров — для сообщений.
struct ImplFor<'a>(&'a IfaceRef, &'a Type);

impl fmt::Display for ImplFor<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "реализация {} для {}",
            ir_text::iface_ref(self.0),
            ir_text::ty(self.1)
        )
    }
}

/// Собственные методы типа без параметров — для сообщений.
struct InherentOf<'a>(&'a Type);

impl fmt::Display for InherentOf<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "собственные методы {}", ir_text::ty(self.0))
    }
}

/// Объявление реализации — для сообщений: `реализация I для T` или `собственные методы T`.
struct ImplWhat<'a>(&'a ImplDecl);

impl fmt::Display for ImplWhat<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match &self.0.iface {
            Some(i) => write!(
                f,
                "реализация {} для {}",
                ir_text::iface_ref(i),
                ir_text::ty(&self.0.for_type)
            ),
            None => write!(f, "собственные методы {}", ir_text::ty(&self.0.for_type)),
        }
    }
}

/// Может ли заголовок реализации подойти к типу: параметр подходит к любому, иначе вид и имя
/// совпадают. Проверка без копий — до поиска в запомненном.
fn same_head(pat: &Type, t: &Type) -> bool {
    match (pat, t) {
        (Type::Param(_), _) => true,
        (Type::Named(a, _), Type::Named(b, _)) => a == b,
        (Type::Scalar(a), Type::Scalar(b)) => a == b,
        (Type::Tuple(a), Type::Tuple(b)) => a.len() == b.len(),
        (Type::Array(..), Type::Array(..))
        | (Type::Unit, Type::Unit)
        | (Type::Ref { .. }, Type::Ref { .. }) => true,
        _ => false,
    }
}

// ───────── исполнение ─────────

/// Переменная функции: тип, режим параметра (у локальных его нет), значение и номер
/// объявления. По номерам при отмене переменные уничтожаются в обратном порядке (10.4);
/// 0 — переменная ещё не объявлена.
struct Var {
    ty: Type,
    mode: Option<Mode>,
    slot: Slot,
    seq: u64,
    /// Копия ссылки, забытая при слиянии (правило 10 опыта): заём держит переменная с его
    /// именем, а эта копия при отмене заёма не кончает.
    forgotten: bool,
}

/// Что исполняет кадр: тест, функция, вызванная снаружи интерпретатора, или функция или метод,
/// вызванные из IR. У вызова из IR хранятся инструкция и подстановка кадра вызывающего: текст
/// после подстановки строится, только когда нужен — для сообщения или перечня при отмене.
enum What<'m> {
    Test(&'m str),
    Entry(&'m str),
    Call(&'m Callee, Rc<Subst>),
    /// Метод интерфейса у элемента кортежа или массива: его вызывает само встроенное сравнение.
    Part(Rc<(Type, IfaceRef)>, &'m str),
}

/// Вызываемое после подстановки; без подстановки — то же, без копии.
fn substituted<'c>(c: &'c Callee, sub: &Subst) -> Cow<'c, Callee> {
    if sub.is_empty() {
        return Cow::Borrowed(c);
    }
    Cow::Owned(match c {
        Callee::Func { name, args } => Callee::Func {
            name: name.clone(),
            args: sub.args(args),
        },
        Callee::Inherent { ty, method, args } => Callee::Inherent {
            ty: sub.apply(ty),
            method: method.clone(),
            args: sub.args(args),
        },
        Callee::Iface {
            ty,
            iface,
            method,
            args,
        } => Callee::Iface {
            ty: sub.apply(ty),
            iface: sub.iface(iface),
            method: method.clone(),
            args: sub.args(args),
        },
    })
}

impl What<'_> {
    /// Имя в перечне уничтоженного при отмене: имя теста или функции, у метода — тип и
    /// метод, `(Pair[i64]).first` или `(Point as Shape).area`.
    fn name(&self) -> String {
        let (c, sub) = match self {
            What::Test(n) | What::Entry(n) => return n.to_string(),
            What::Part(of, method) => {
                let (t, i) = (ir_text::ty(&of.0), ir_text::iface_ref(&of.1));
                return format!("({} as {}).{}", t, i, method);
            }
            What::Call(c, sub) => (c, sub),
        };
        match &*substituted(c, sub) {
            Callee::Func { name, .. } => name.clone(),
            Callee::Inherent { ty, method, .. } => format!("({}).{}", ir_text::ty(ty), method),
            Callee::Iface {
                ty, iface, method, ..
            } => format!(
                "({} as {}).{}",
                ir_text::ty(ty),
                ir_text::iface_ref(iface),
                method
            ),
        }
    }
}

impl fmt::Display for What<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            What::Test(n) => write!(f, "тест «{}»", n),
            What::Entry(n) => write!(f, "функция {}", n),
            What::Part(..) => write!(f, "метод {}", self.name()),
            What::Call(c, sub) => match &*substituted(c, sub) {
                Callee::Func { name, args } => {
                    write!(f, "функция {}{}", name, ir_text::gen_args(args))
                }
                c => write!(f, "метод {}", ir_text::callee_text(c)),
            },
        }
    }
}

/// Вызываемое, как оно записано в инструкции: функция — по имени, метод — как в текстовой
/// форме.
fn callee_name(c: &Callee) -> String {
    match c {
        Callee::Func { name, args } => format!("{}{}", name, ir_text::gen_args(args)),
        _ => ir_text::callee_text(c),
    }
}

/// `make` — для сообщений: тип с аргументами и вариант.
struct MakeText<'a>(&'a str, &'a [GenArg], Option<&'a str>);

impl fmt::Display for MakeText<'_> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "make {}{}", self.0, ir_text::gen_args(self.1))?;
        match self.2 {
            Some(v) => write!(f, ".{}", v),
            None => Ok(()),
        }
    }
}

struct Frame<'m> {
    /// Что исполняется — для сообщений и перечня уничтоженного при отмене.
    what: What<'m>,
    /// Шаг 4: подстановка параметров обобщения; типы кадра — параметров, переменных,
    /// результата — уже с ней.
    subst: Rc<Subst>,
    result: Type,
    vars: HashMap<String, Var>,
    /// Номер следующего объявления.
    next_seq: u64,
    /// Заёмы кадра в порядке начала: перезаём всегда начат позже родителя.
    loans: Vec<LoanEntry>,
}

/// Заём опыта шага 3. Имя — переменная, которая его получила; место, на которое ведёт его
/// ссылка, — переменная кадра и путь в ней; у перезайма есть родитель.
struct LoanEntry {
    name: String,
    mutable: bool,
    base: String,
    steps: Vec<Step>,
    live: bool,
    parent: Option<usize>,
}

/// Место, сверенное с типами: путь в переменной кадра и тип. `via` — заём, через ссылку
/// которого записано место `*r…`.
#[derive(Clone)]
struct Loc {
    steps: Vec<Step>,
    ty: Type,
    via: Option<usize>,
}

impl Loc {
    /// Переменная кадра, в которой место: у места через ссылку — переменная её займа, иначе —
    /// переменная из записи места. Имя не копируется: места читаются на каждом шаге.
    fn base<'a>(&self, loans: &'a [LoanEntry], p: &'a Place) -> &'a str {
        match self.via {
            Some(id) => &loans[id].base,
            None => &p.base,
        }
    }
}

enum Flow {
    Next,
    Break(String),
    Continue(String),
    Return(Value),
}

/// Шаг пути к месту, уже сверенный с типами.
#[derive(Clone, Copy, PartialEq)]
enum Step {
    /// Поле записи.
    Field(usize),
    /// Элемент кортежа.
    Pos(usize),
    /// Элемент массива; номер проверяется при обращении.
    Elem(i128),
    /// Значение варианта: номер варианта и номер значения в нём.
    Variant(usize, usize),
}

/// Что смотрит `switch` и `if`.
enum Key {
    Variant(usize),
    Int(i128),
    Char(char),
    Bool(bool),
}

/// Имена и типы всех переменных тела: из `local` и определений, по порядку записи.
fn collect_locals<'b>(b: &'b Block, out: &mut Vec<(&'b str, &'b Type)>) {
    for s in &b.stmts {
        match s {
            Stmt::Local { name, ty } | Stmt::Define { name, ty, .. } => out.push((name, ty)),
            Stmt::If {
                then, otherwise, ..
            } => {
                collect_locals(then, out);
                collect_locals(otherwise, out);
            }
            Stmt::Switch {
                cases, otherwise, ..
            } => {
                for c in cases {
                    collect_locals(&c.body, out);
                }
                if let Some(b) = otherwise {
                    collect_locals(b, out);
                }
            }
            Stmt::Loop { body, .. } => collect_locals(body, out),
            _ => {}
        }
    }
}

/// Спуск по пути к месту. Номер элемента вне массива — авария.
fn walk<'a>(mut cur: &'a mut Slot, steps: &[Step], p: &Place) -> Result<&'a mut Slot, Stop> {
    for step in steps {
        let value = match cur {
            Some(v) => v,
            None => return invalid(format!("на пути к {} нет значения", ir_text::place(p))),
        };
        cur = match (*step, value) {
            (Step::Field(k), Value::Struct(_, xs)) | (Step::Pos(k), Value::Tuple(xs)) => {
                match xs.get_mut(k) {
                    Some(s) => s,
                    None => return invalid(format!("в {} нет такой части", ir_text::place(p))),
                }
            }
            (Step::Elem(n), Value::Array(xs)) => {
                let len = xs.len();
                if n < 0 || n >= len as i128 {
                    return crash(format!("выход за границы: индекс {}, длина {}", n, len));
                }
                &mut xs[n as usize]
            }
            (Step::Variant(vi, k), Value::Enum(_, current, xs)) => {
                if *current != vi {
                    return invalid(format!("в {} другой вариант", ir_text::place(p)));
                }
                match xs.get_mut(k) {
                    Some(s) => s,
                    None => return invalid(format!("в {} нет такой части", ir_text::place(p))),
                }
            }
            _ => {
                return invalid(format!(
                    "значение на пути к {} не того вида",
                    ir_text::place(p)
                ))
            }
        };
    }
    Ok(cur)
}

/// Держатель кончившегося займа не используется (`spec/ir-borrows.md`, правило 4).
fn dead(frame: &Frame, holder: &str, loan: &LoanEntry) -> Stop {
    Stop::InvalidIr(format!(
        "{}: заём {} кончился, {} больше не годится",
        frame.what, loan.name, holder
    ))
}

/// Ссылку берут из держателя только при живом займе.
fn live(frame: &Frame, v: &Value, holder: &str) -> Result<(), Stop> {
    match v {
        Value::Ref(p) if !frame.loans[p.loan].live => {
            Err(dead(frame, holder, &frame.loans[p.loan]))
        }
        _ => Ok(()),
    }
}

/// Место пустеет, а место живого займа с ним пересекается — одно лежит внутри другого: ссылка
/// пережила бы своё место (`spec/ir-borrows.md`, раздел 8, пункт 2).
fn outlives(frame: &Frame, base: &str, steps: &[Step], what: &str) -> Result<(), Stop> {
    let hit = frame
        .loans
        .iter()
        .find(|l| l.live && l.base == base && l.steps.iter().zip(steps).all(|(a, b)| a == b));
    match hit {
        Some(l) => invalid(format!(
            "{}: {} при живом займе {} — ссылка пережила бы своё место",
            frame.what, what, l.name
        )),
        None => Ok(()),
    }
}

/// Как обращаются к месту при живых заёмах: читают или пишут; отдача для изменения — запись.
#[derive(Clone, Copy, PartialEq)]
enum Use {
    Read,
    Write,
}

/// Исключительность заёмов (`spec/ir-borrows.md`, правила 2, 3 и 5): место, которое
/// пересекается с местом живого займа, только читают и только при заёме для чтения. Обращению
/// через ссылку займа `via` не мешают он сам и его предки: это доступ через свою ссылку.
/// Забирают и уничтожают место — `outlives`.
fn guard(
    frame: &Frame,
    base: &str,
    steps: &[Step],
    via: Option<usize>,
    kind: Use,
    what: &str,
) -> Result<(), Stop> {
    let mut mine = Vec::new();
    let mut up = via;
    while let Some(id) = up {
        mine.push(id);
        up = frame.loans[id].parent;
    }
    for (id, l) in frame.loans.iter().enumerate() {
        if !l.live || mine.contains(&id) || l.base != base {
            continue;
        }
        if !l.steps.iter().zip(steps).all(|(a, b)| a == b) {
            continue;
        }
        if l.mutable {
            return invalid(format!(
                "{}: {}: место под живым изменяемым займом {} — к нему обращаются только через его ссылку",
                frame.what, what, l.name
            ));
        }
        if kind == Use::Write {
            return invalid(format!(
                "{}: {}: место под живым займом для чтения {} — его только читают",
                frame.what, what, l.name
            ));
        }
    }
    Ok(())
}

/// Кончает живой заём, а прежде — его живые перезаёмы, от поздних к ранним.
fn end_loan(frame: &mut Frame, id: usize, log: &mut Vec<String>) {
    if !frame.loans[id].live {
        return;
    }
    for child in (id + 1..frame.loans.len()).rev() {
        if frame.loans[child].parent == Some(id) {
            end_loan(frame, child, log);
        }
    }
    frame.loans[id].live = false;
    log.push(format!(
        "{}: end {}",
        frame.what.name(),
        frame.loans[id].name
    ));
}

/// Что вызывает `call`: тело функции или метода или встроенное сравнение.
enum Called<'m> {
    Body(Target<'m>),
    /// `eq` или `cmp` у кортежа или массива: тип и интерфейс — после подстановки — и метод.
    Parts(Type, IfaceRef, &'m str),
}

/// Функция или метод, подстановка в кадре и что это — для сообщений.
struct Target<'m> {
    f: &'m Func,
    subst: Rc<Subst>,
    what: What<'m>,
}

struct Machine<'p, 'm> {
    prog: &'p Program<'m>,
    depth: usize,
    max_depth: usize,
    /// Сколько исполнено `await`.
    awaits: u64,
    /// На каком `await` отменить задачу — тестовый крючок опыта шага 3.
    cancel_at: Option<u64>,
    /// Пустая подстановка — общая для кадров без обобщений.
    empty: Rc<Subst>,
}

impl<'p, 'm> Machine<'p, 'm> {
    fn new(prog: &'p Program<'m>, limits: Limits) -> Self {
        prog.start(limits.steps);
        Machine {
            prog,
            depth: 0,
            max_depth: limits.depth,
            awaits: 0,
            cancel_at: None,
            empty: Rc::new(Subst::default()),
        }
    }

    fn tick(&self) -> Result<(), Stop> {
        let left = self.prog.steps.get();
        if left == 0 {
            return Err(Stop::OutOfSteps);
        }
        self.prog.steps.set(left - 1);
        Ok(())
    }

    /// Тип после подстановки кадра. Каждый узел типа, построенного подстановкой, — шаг
    /// бюджета: иначе тип, растущий с глубиной полиморфной рекурсии, обходил бы бюджет —
    /// `f[T]`, вызывающая `f[(T, T)]`, удваивает его на каждом уровне.
    #[inline]
    fn subst_ty<'t>(&self, sub: &Subst, t: &'t Type) -> Result<Cow<'t, Type>, Stop> {
        if sub.is_empty() {
            return Ok(Cow::Borrowed(t));
        }
        self.subst_built(sub, t)
    }

    /// Подстановка в кадре с обобщениями — не встраивается: без обобщений до неё не доходит.
    #[inline(never)]
    fn subst_built<'t>(&self, sub: &Subst, t: &'t Type) -> Result<Cow<'t, Type>, Stop> {
        self.prog.subst_ty(sub, t)
    }

    /// Аргументы обобщения после подстановки кадра; построенное подстановкой — тоже шаги.
    #[inline]
    fn subst_args<'a>(&self, sub: &Subst, args: &'a [GenArg]) -> Result<Cow<'a, [GenArg]>, Stop> {
        if sub.is_empty() || args.is_empty() {
            return Ok(Cow::Borrowed(args));
        }
        self.args_built(sub, args)
    }

    #[inline(never)]
    fn args_built<'a>(&self, sub: &Subst, args: &'a [GenArg]) -> Result<Cow<'a, [GenArg]>, Stop> {
        self.prog.subst_args(sub, args)
    }

    /// Аргументы-типы вызова или `make` записаны правильно, даже те, которых вызываемое не
    /// использует.
    fn check_gen_args(&self, args: &[GenArg]) -> Result<(), Stop> {
        for a in args {
            if let GenArg::Type(t) = a {
                self.prog.check_type(t)?;
            }
        }
        Ok(())
    }

    fn func(&self, name: &str) -> Result<&'m Func, Stop> {
        match self.prog.funcs.get(name) {
            Some(f) => Ok(*f),
            None => invalid(format!("нет функции {}", name)),
        }
    }

    /// Что вызывается: функция по имени с аргументами обобщения, собственный метод типа или
    /// метод интерфейса у типа (шаг 4). Типы и аргументы вызова — после подстановки кадра
    /// вызывающего. Метод интерфейса берётся из реализации, найденной по типу, а если в ней его
    /// нет — тело по умолчанию из интерфейса; `eq` и `cmp` у кортежей и массивов встроены.
    /// Ограничения вызываемого проверяются; в них `Self` — тип, у которого вызван метод.
    fn target(&self, frame: &Frame, callee: &'m Callee) -> Result<Called<'m>, Stop> {
        let sub = &frame.subst;
        let what = What::Call(callee, sub.clone());
        match callee {
            Callee::Func { name, args } => {
                let f = self.func(name)?;
                if args.is_empty() && f.generics.is_empty() {
                    // вызов шага 2: подставлять нечего
                    return Ok(Called::Body(Target {
                        f,
                        subst: self.empty.clone(),
                        what,
                    }));
                }
                let args = self.subst_args(sub, args)?;
                self.check_gen_args(&args)?;
                let s = bind_cow(&f.generics, args, &format_args!("вызов {}", name))?;
                self.prog.check_bounds(&f.generics, &s, &what)?;
                Ok(Called::Body(Target {
                    f,
                    subst: Rc::new(s),
                    what,
                }))
            }
            Callee::Inherent { ty, method, args } => {
                let t = self.subst_ty(sub, ty)?;
                self.prog.check_type(&t)?;
                let (f, mut s) = self.prog.find_inherent(&t, method)?;
                let args = self.subst_args(sub, args)?;
                self.check_gen_args(&args)?;
                // ограничения метода могут называть параметры реализации и Self
                s.extend(bind_cow(&f.generics, args, &what)?);
                s.self_ty = Some(t.into_owned());
                self.prog.check_bounds(&f.generics, &s, &what)?;
                Ok(Called::Body(Target {
                    f,
                    subst: Rc::new(s),
                    what,
                }))
            }
            Callee::Iface {
                ty,
                iface,
                method,
                args,
            } => {
                let t = self.subst_ty(sub, ty)?;
                self.prog.check_type(&t)?;
                let i = self.prog.subst_iface(sub, iface)?;
                self.check_gen_args(&i.args)?;
                let args = self.subst_args(sub, args)?;
                self.check_gen_args(&args)?;
                if compared_by_parts(&i, &t) {
                    return self.compared(t.into_owned(), i.into_owned(), method, &args, &what);
                }
                let (f, s) = self.iface_method(t.into_owned(), &i, method, args, &what)?;
                Ok(Called::Body(Target {
                    f,
                    subst: Rc::new(s),
                    what,
                }))
            }
        }
    }

    /// Встроенное сравнение кортежа или массива `t`: элементы реализуют интерфейс, и метод в нём
    /// есть.
    fn compared(
        &self,
        t: Type,
        i: IfaceRef,
        method: &'m str,
        args: &[GenArg],
        what: &What,
    ) -> Result<Called<'m>, Stop> {
        let known = match self.prog.interfaces.get(i.name.as_str()) {
            Some(d) => d.methods.iter().any(|m| m.func.name == method),
            None => false,
        };
        if !known || !args.is_empty() || !i.args.is_empty() {
            return invalid(format!(
                "{}: у интерфейса {} нет такого метода",
                what, i.name
            ));
        }
        if !self.prog.parts_satisfy(&t, &i)? {
            return invalid(format!(
                "{}: нет реализации {} для {}",
                what,
                i.name,
                ir_text::ty(&t)
            ));
        }
        Ok(Called::Parts(t, i, method))
    }

    /// Метод `m` интерфейса `i` у типа `t` с аргументами обобщения метода `args` — всё без
    /// параметров — и подстановка его кадра.
    fn iface_method(
        &self,
        t: Type,
        i: &IfaceRef,
        method: &str,
        args: Cow<[GenArg]>,
        what: &What,
    ) -> Result<(&'m Func, Subst), Stop> {
        let decl = match self.prog.interfaces.get(i.name.as_str()) {
            Some(d) => *d,
            None => return invalid(format!("{}: нет интерфейса {}", what, i.name)),
        };
        let mut params = bind(&decl.generics, &i.args, what)?;
        // ограничения параметров интерфейса могут называть Self
        params.self_ty = Some(t.clone());
        self.prog.check_bounds(&decl.generics, &params, what)?;
        let declared = match decl.methods.iter().find(|m| m.func.name == method) {
            Some(m) => m,
            None => {
                return invalid(format!(
                    "{}: у интерфейса {} нет метода {}",
                    what, i.name, method
                ))
            }
        };
        let found = match self.prog.find_impl(i, &t)? {
            Lookup::Found(found) => found,
            Lookup::Missing => {
                return invalid(format!(
                    "{}: нет реализации {} для {}",
                    what,
                    ir_text::iface_ref(i),
                    ir_text::ty(&t)
                ))
            }
            Lookup::Unmet(why) => {
                return invalid(format!(
                    "{}: нет реализации {} для {}: {}",
                    what,
                    ir_text::iface_ref(i),
                    ir_text::ty(&t),
                    why
                ))
            }
        };
        let (f, mut s) = match found.decl.methods.iter().find(|f| f.name == method) {
            Some(f) => (f, found.subst),
            None if declared.default => (&declared.func, params),
            None => {
                return invalid(format!(
                    "{}: в реализации нет метода {}, а у интерфейса нет тела по умолчанию",
                    what, method
                ))
            }
        };
        // ограничения метода могут называть параметры реализации или интерфейса и Self
        s.extend(bind_cow(&f.generics, args, what)?);
        s.self_ty = Some(t);
        self.prog.check_bounds(&f.generics, &s, what)?;
        Ok((f, s))
    }

    /// Переменные функции заводятся при входе, пустыми: у переменной одно место и один тип
    /// на всю функцию, на каком бы пути её ни объявили.
    fn with_locals(
        &self,
        what: &What,
        body: &Block,
        mut vars: HashMap<String, Var>,
        subst: &Subst,
    ) -> Result<HashMap<String, Var>, Stop> {
        let mut locals = Vec::new();
        collect_locals(body, &mut locals);
        for (name, ty) in locals {
            let ty = self.subst_ty(subst, ty)?.into_owned();
            self.prog.check_var_type(&ty)?;
            match vars.get(name) {
                Some(var) if var.mode.is_some() => {
                    return invalid(format!(
                        "{}: {} — параметр, объявить его заново нельзя",
                        what, name
                    ))
                }
                Some(var) if !same_type(&var.ty, &ty) => {
                    return invalid(format!(
                        "{}: {} объявлена с типом {}, а здесь {}",
                        what,
                        name,
                        ir_text::ty(&var.ty),
                        ir_text::ty(&ty)
                    ))
                }
                Some(_) => {}
                None => {
                    let var = Var {
                        ty,
                        mode: None,
                        slot: None,
                        seq: 0,
                        forgotten: false,
                    };
                    vars.insert(name.to_string(), var);
                }
            }
        }
        Ok(vars)
    }

    fn run_test(&mut self, t: &'m Test) -> Result<(), Stop> {
        let what = What::Test(&t.name);
        let vars = self.with_locals(&what, &t.body, HashMap::new(), &Subst::default())?;
        let mut frame = Frame {
            what,
            subst: self.empty.clone(),
            result: Type::Unit,
            vars,
            next_seq: 1,
            loans: Vec::new(),
        };
        let flow = self.block(&mut frame, &t.body)?;
        self.finish(&frame, flow).map(|_| ())
    }

    fn call_with_values(&mut self, name: &str, args: Vec<Value>) -> Result<Value, Stop> {
        let f = self.func(name)?;
        if !f.generics.is_empty() {
            return invalid(format!(
                "функция {} с параметрами обобщения: её вызывают из IR с аргументами обобщения",
                f.name
            ));
        }
        if args.len() != f.params.len() {
            return invalid(format!(
                "функция {} берёт аргументов: {}; дано: {}",
                f.name,
                f.params.len(),
                args.len()
            ));
        }
        if matches!(f.result, Type::Ref { .. }) {
            return invalid(format!(
                "функция {}: результат — ссылка, вернуть её из интерпретатора некуда",
                f.name
            ));
        }
        let mut vars = HashMap::new();
        for (p, v) in f.params.iter().zip(args) {
            self.prog.check_type(&p.ty)?;
            if p.mode == Mode::Mut {
                return invalid(format!("параметр mut {} здесь не поддерживается", p.name));
            }
            if !self.prog.conforms(&v, &p.ty) {
                return invalid(format!(
                    "аргумент {} не подходит к параметру {}",
                    show(&v),
                    p.name
                ));
            }
            let var = Var {
                ty: p.ty.clone(),
                mode: Some(p.mode),
                slot: Some(v),
                seq: 0,
                forgotten: false,
            };
            if vars.insert(p.name.clone(), var).is_some() {
                return invalid(format!("параметр {} повторён", p.name));
            }
        }
        let target = Target {
            f,
            subst: self.empty.clone(),
            what: What::Entry(&f.name),
        };
        let mut frame = self.enter(target, vars)?;
        self.run(f, &mut frame)
    }

    /// Кадр вызова с готовыми параметрами: они объявлены по порядку, переменные тела заведены
    /// пустыми.
    fn enter(&self, target: Target<'m>, mut vars: HashMap<String, Var>) -> Result<Frame<'m>, Stop> {
        let Target { f, subst, what } = target;
        if self.depth >= self.max_depth {
            return crash(format!(
                "переполнение стека: глубина вызовов больше {}",
                self.max_depth
            ));
        }
        let result = self.subst_ty(&subst, &f.result)?.into_owned();
        self.prog.check_result(f, &result)?;
        let mut next_seq = 1;
        for p in &f.params {
            if let Some(var) = vars.get_mut(&p.name) {
                var.seq = next_seq;
                next_seq += 1;
            }
        }
        let vars = self.with_locals(&what, &f.body, vars, &subst)?;
        Ok(Frame {
            what,
            subst,
            result,
            vars,
            next_seq,
            loans: Vec::new(),
        })
    }

    /// Исполняет тело функции в готовом кадре. Кадр остаётся у вызывающего: из него он берёт
    /// значения параметров `mut` и место результата-ссылки. При отмене кадр уничтожается здесь.
    fn run(&mut self, f: &'m Func, frame: &mut Frame) -> Result<Value, Stop> {
        self.depth += 1;
        let flow = self.block(frame, &f.body);
        self.depth -= 1;
        match flow {
            Ok(flow) => self.finish(frame, flow),
            Err(Stop::Cancelled(mut log)) => {
                self.destroy(frame, &mut log)?;
                Err(Stop::Cancelled(log))
            }
            Err(stop) => Err(stop),
        }
    }

    /// Конец тела: результат и проверка, что каждое значение отдано или уничтожено.
    fn finish(&self, frame: &Frame, flow: Flow) -> Result<Value, Stop> {
        let value = match flow {
            Flow::Return(v) => v,
            Flow::Next if frame.result == Type::Unit => Value::Unit,
            Flow::Next => {
                return invalid(format!(
                    "{}: конец тела достигнут, а результат {}",
                    frame.what,
                    ir_text::ty(&frame.result)
                ))
            }
            Flow::Break(l) | Flow::Continue(l) => {
                return invalid(format!("{}: нет цикла {}", frame.what, l))
            }
        };
        let mut names: Vec<&String> = frame.vars.keys().collect();
        names.sort();
        for name in names {
            let var = &frame.vars[name];
            if matches!(var.mode, Some(Mode::Read) | Some(Mode::Mut)) {
                continue;
            }
            if let Some(v) = &var.slot {
                if self.prog.owns(v, &var.ty)? {
                    return invalid(format!(
                        "{}: значение в {} не отдано и не уничтожено",
                        frame.what, name
                    ));
                }
            }
        }
        // к концу кончились все заёмы, кроме займа возвращаемой ссылки; он стоит на
        // параметре, названном в сигнатуре, или внутри него (правило 8)
        let kept = match (&value, &frame.result) {
            (
                Value::Ref(p),
                Type::Ref {
                    source: Some(src), ..
                },
            ) => {
                let base = &frame.loans[p.loan].base;
                if base != src {
                    let whose = match frame.vars.get(base) {
                        Some(var) if var.mode.is_some() => format!("внутрь параметра {}", base),
                        _ => format!(
                            "на локальную переменную {}: ссылка пережила бы своё место",
                            base
                        ),
                    };
                    return invalid(format!(
                        "{}: результат ведёт {}, а в сигнатуре — ref({})",
                        frame.what, whose, src
                    ));
                }
                Some(p.loan)
            }
            _ => None,
        };
        let open = frame
            .loans
            .iter()
            .enumerate()
            .find(|(i, l)| l.live && Some(*i) != kept);
        if let Some((_, l)) = open {
            return invalid(format!("{}: заём {} не кончен", frame.what, l.name));
        }
        Ok(value)
    }

    /// Слияние — после `if` и `switch`, в заголовке цикла и на выходе из него: заём держит
    /// переменная с его именем, а копии его ссылки в других переменных забыты (правило 10
    /// опыта). Проверщик их забывает так же, и держатели при исполнении совпадают с его.
    fn forget_copies(frame: &mut Frame) {
        let loans = &frame.loans;
        for (name, var) in frame.vars.iter_mut() {
            if let Some(Value::Ref(p)) = &var.slot {
                if loans[p.loan].name != *name {
                    var.forgotten = true;
                }
            }
        }
    }

    /// После `if` и `switch`: если исполнение идёт дальше, это слияние.
    fn merged(frame: &mut Frame, flow: Flow) -> Flow {
        if matches!(flow, Flow::Next) {
            Self::forget_copies(frame);
        }
        flow
    }

    /// Отмена в `await` (9.41): состояние кадра уничтожается, как при выходе из области, —
    /// переменные в порядке, обратном объявлению (10.4). У переменной, которая держит заём, он
    /// кончается, а прежде — его живые перезаёмы; копия, забытая при слиянии, заёма не держит.
    /// Значение, которым функция владеет, уничтожается, а прежде кончаются живые заёмы на нём.
    /// Параметры чтения и `mut` функции не принадлежат. Заёмы, которые остались живы,
    /// кончаются последними, от поздних к ранним.
    fn destroy(&self, frame: &mut Frame, log: &mut Vec<String>) -> Result<(), Stop> {
        let mut order: Vec<(u64, String)> = frame
            .vars
            .iter()
            .filter(|(_, var)| var.seq > 0)
            .map(|(name, var)| (var.seq, name.clone()))
            .collect();
        order.sort_unstable_by_key(|(seq, _)| std::cmp::Reverse(*seq));
        for (_, name) in order {
            let var = &frame.vars[&name];
            if let Some(Value::Ref(p)) = &var.slot {
                if !var.forgotten {
                    let id = p.loan;
                    end_loan(frame, id, log);
                }
                continue;
            }
            let owned = match (&var.mode, &var.slot) {
                (None | Some(Mode::Take), Some(v)) => match self.prog.owns(v, &var.ty) {
                    // о простоте значения здесь спрашивают впервые: проверщик судил о типе с
                    // параметрами и простым его не нашёл, а у типа с аргументами ответа может и
                    // не быть — поиск требует сам себя
                    Err(Stop::InvalidIr(_)) => true,
                    owned => owned?,
                },
                _ => false,
            };
            if owned {
                for id in (0..frame.loans.len()).rev() {
                    if frame.loans[id].base == name {
                        end_loan(frame, id, log);
                    }
                }
                log.push(format!("{}: drop {}", frame.what.name(), name));
                if let Some(var) = frame.vars.get_mut(&name) {
                    var.slot = None;
                }
            }
        }
        for id in (0..frame.loans.len()).rev() {
            end_loan(frame, id, log);
        }
        Ok(())
    }

    fn block(&mut self, frame: &mut Frame, b: &'m Block) -> Result<Flow, Stop> {
        for s in &b.stmts {
            let flow = self.stmt(frame, s)?;
            if !matches!(flow, Flow::Next) {
                return Ok(flow);
            }
        }
        Ok(Flow::Next)
    }

    fn stmt(&mut self, frame: &mut Frame, s: &'m Stmt) -> Result<Flow, Stop> {
        self.tick()?;
        match s {
            Stmt::Local { name, ty } => self.define(frame, name, ty, None)?,
            Stmt::Define { name, ty, value } => self.define(frame, name, ty, Some(value))?,
            Stmt::Assign { place, value } => {
                // номера элементов читаются до правой части, границы проверяются при записи
                let loc = self.resolve(frame, place, true)?;
                let v = self.rhs(frame, value, &loc.ty, &place.base)?;
                self.write(frame, place, &loc, v)?;
                if !place.deref && place.path.is_empty() {
                    if let Some(var) = frame.vars.get_mut(&place.base) {
                        var.forgotten = false;
                    }
                }
            }
            Stmt::Drop(place) => {
                let loc = self.resolve(frame, place, true)?;
                if loc.via.is_some() {
                    return invalid(format!(
                        "drop {}: через ссылку значение не уничтожают",
                        ir_text::place(place)
                    ));
                }
                self.owned_var(frame, place, "drop")?;
                let what = format!("drop {}", ir_text::place(place));
                outlives(frame, &place.base, &loc.steps, &what)?;
                let var = frame
                    .vars
                    .get_mut(&place.base)
                    .expect("место прочитано выше");
                let slot = walk(&mut var.slot, &loc.steps, place)?;
                if slot.is_none() {
                    return invalid(format!("drop {}: значения нет", ir_text::place(place)));
                }
                *slot = None;
            }
            Stmt::Swap(a, b) => {
                // номера элементов обоих мест читаются слева направо, границы проверяются до обмена
                let la = self.resolve(frame, a, true)?;
                let lb = self.resolve(frame, b, true)?;
                if !same_type(&la.ty, &lb.ty) {
                    return invalid(format!(
                        "swap {}, {}: типы {} и {} разные",
                        ir_text::place(a),
                        ir_text::place(b),
                        ir_text::ty(&la.ty),
                        ir_text::ty(&lb.ty)
                    ));
                }
                let va = Self::swap_side(frame, a, &la)?;
                let vb = Self::swap_side(frame, b, &lb)?;
                for (p, loc, v) in [(a, &la, vb), (b, &lb, va)] {
                    let base = loc.base(&frame.loans, p);
                    let var = frame.vars.get_mut(base).expect("место прочитано выше");
                    *walk(&mut var.slot, &loc.steps, p)? = Some(v);
                }
            }
            Stmt::Call {
                callee,
                args,
                awaited,
            } => {
                let target = self.target(frame, callee)?;
                let target = self.unit_result(target, callee)?;
                self.call(frame, target, args, *awaited, "")?;
            }
            Stmt::If {
                cond,
                then,
                otherwise,
                ..
            } => {
                let flow = match self.inspect(frame, cond)? {
                    Key::Bool(true) => self.block(frame, then)?,
                    Key::Bool(false) => self.block(frame, otherwise)?,
                    _ => return invalid(format!("условие if {} — не bool", ir_text::place(cond))),
                };
                return Ok(Self::merged(frame, flow));
            }
            Stmt::Switch {
                on,
                cases,
                otherwise,
                ..
            } => {
                let key = self.inspect(frame, on)?;
                let ty = self.resolve(frame, on, false)?.ty;
                for c in cases {
                    if self.matches(&key, &ty, &c.label)? {
                        let flow = self.block(frame, &c.body)?;
                        return Ok(Self::merged(frame, flow));
                    }
                }
                let flow = match otherwise {
                    Some(b) => self.block(frame, b)?,
                    None => {
                        return invalid(format!(
                            "в switch {} нет ветки для этого значения",
                            ir_text::place(on)
                        ))
                    }
                };
                return Ok(Self::merged(frame, flow));
            }
            Stmt::Loop { label, body, .. } => loop {
                // заголовок цикла — слияние входа и проходов
                Self::forget_copies(frame);
                match self.block(frame, body)? {
                    Flow::Next => {}
                    Flow::Continue(l) if l == *label => {}
                    Flow::Break(l) if l == *label => {
                        Self::forget_copies(frame);
                        return Ok(Flow::Next);
                    }
                    other => return Ok(other),
                }
                // следующий проход — тоже шаг: иначе пустой цикл обходил бы бюджет
                self.tick()?;
            },
            Stmt::Break(l) => return Ok(Flow::Break(l.clone())),
            Stmt::Continue(l) => return Ok(Flow::Continue(l.clone())),
            Stmt::Return(None) => {
                if frame.result != Type::Unit {
                    return invalid(format!(
                        "{}: return без значения, а результат {}",
                        frame.what,
                        ir_text::ty(&frame.result)
                    ));
                }
                return Ok(Flow::Return(Value::Unit));
            }
            Stmt::Return(Some(o)) => {
                let ty = frame.result.clone();
                let v = self.operand(frame, o, &ty)?;
                return Ok(Flow::Return(v));
            }
            Stmt::Crash(message) => return crash(message.clone()),
            Stmt::End(r) => self.end(frame, r)?,
        }
        Ok(Flow::Next)
    }

    /// `local` — объявление без значения — и определение. Тип — после подстановки кадра.
    /// Отдельно от `stmt`: та лежит на пути рекурсии по вложенности блоков, и в отладочной
    /// сборке, где ничего не встраивается, её кадр стека не должен расти; в выпускной
    /// встраивание быстрее, а кадр `stmt` от него почти не растёт.
    #[cfg_attr(debug_assertions, inline(never))]
    fn define(
        &mut self,
        frame: &mut Frame,
        name: &str,
        ty: &Type,
        value: Option<&'m Rhs>,
    ) -> Result<(), Stop> {
        let ty = self.subst_ty(&frame.subst, ty)?;
        let value = match value {
            Some(value) => value,
            None => return self.declare(frame, name, &ty),
        };
        self.prog.check_var_type(&ty)?;
        let v = self.rhs(frame, value, &ty, name)?;
        self.declare(frame, name, &ty)?;
        if let Some(var) = frame.vars.get_mut(name) {
            var.slot = Some(v);
        }
        Ok(())
    }

    /// Инструкция `call` — для вызываемого с результатом `()` или `Never`. Отдельно от `stmt`:
    /// та лежит на пути рекурсии интерпретатора, и её кадр стека не должен расти.
    #[inline(never)]
    fn unit_result(&self, called: Called<'m>, callee: &Callee) -> Result<Target<'m>, Stop> {
        if let Called::Body(target) = called {
            let result = self.subst_ty(&target.subst, &target.f.result)?;
            if *result == Type::Unit || self.prog.is_never(&result) {
                return Ok(target);
            }
        }
        invalid(format!(
            "результат вызова {} не используется; инструкция call — для функций с результатом ()",
            callee_name(callee)
        ))
    }

    /// `local` и определение: переменная объявлена один раз с одним типом; повтор — только
    /// когда в ней нет значения, которое надо отдать или уничтожить, и в неё не ведёт живой
    /// заём. Номер объявления растёт.
    fn declare(&self, frame: &mut Frame, name: &str, ty: &Type) -> Result<(), Stop> {
        self.prog.check_var_type(ty)?;
        let seq = frame.next_seq;
        match frame.vars.get_mut(name) {
            Some(var) => {
                if var.mode.is_some() {
                    return invalid(format!("{} — параметр, объявить его заново нельзя", name));
                }
                if !same_type(&var.ty, ty) {
                    return invalid(format!(
                        "{} объявлена с типом {}, а здесь {}",
                        name,
                        ir_text::ty(&var.ty),
                        ir_text::ty(ty)
                    ));
                }
                if let Some(v) = &var.slot {
                    if self.prog.owns(v, &var.ty)? {
                        return invalid(format!("в {} ещё есть значение: сначала drop", name));
                    }
                }
                if let Some(l) = frame.loans.iter().find(|l| l.live && l.base == name) {
                    return invalid(format!(
                        "{}: {} объявлена заново при живом займе {} — ссылка пережила бы своё место",
                        frame.what, name, l.name
                    ));
                }
                var.slot = None;
                var.seq = seq;
                var.forgotten = false;
            }
            None => {
                let var = Var {
                    ty: ty.clone(),
                    mode: None,
                    slot: None,
                    seq,
                    forgotten: false,
                };
                frame.vars.insert(name.to_string(), var);
            }
        }
        frame.next_seq += 1;
        Ok(())
    }

    /// Место, сверенное с типами. Номера элементов читаются, только если `read`: при записи —
    /// после вычисления правой части. Место `*r…` начинается там, куда ведёт ссылка в `r`, и
    /// только при живом займе.
    fn resolve(&self, frame: &Frame, p: &Place, read: bool) -> Result<Loc, Stop> {
        let var = match frame.vars.get(&p.base) {
            Some(var) => var,
            None => return invalid(format!("{}: нет переменной {}", frame.what, p.base)),
        };
        let mut loc = if p.deref {
            let ptr = match &var.slot {
                Some(Value::Ref(ptr)) => ptr,
                Some(_) => {
                    return invalid(format!(
                        "{}: {} — не ссылка, места {} нет",
                        frame.what,
                        p.base,
                        ir_text::place(p)
                    ))
                }
                None => return invalid(format!("{}: в {} нет ссылки", frame.what, p.base)),
            };
            let loan = &frame.loans[ptr.loan];
            if !loan.live {
                return Err(dead(frame, &p.base, loan));
            }
            Loc {
                steps: loan.steps.clone(),
                ty: ptr.ty.clone(),
                via: Some(ptr.loan),
            }
        } else {
            Loc {
                steps: Vec::new(),
                ty: var.ty.clone(),
                via: None,
            }
        };
        let bad_path = || {
            invalid(format!(
                "{}: путь {} не подходит к типу",
                frame.what,
                ir_text::place(p)
            ))
        };
        let mut i = 0;
        while i < p.path.len() {
            let (step, next) = match (&p.path[i], &loc.ty) {
                (Seg::Field(f), Type::Named(n, args)) => {
                    if let Some(s) = self.prog.structs.get(n.as_str()) {
                        let sub = match Program::type_subst(&s.generics, args) {
                            Some(sub) => sub,
                            None => return bad_path(),
                        };
                        match s.fields.iter().position(|x| x.name == *f) {
                            Some(k) => (
                                Step::Field(k),
                                self.prog.subst_ty(&sub, &s.fields[k].ty)?.into_owned(),
                            ),
                            None => return bad_path(),
                        }
                    } else if let Some(e) = self.prog.enums.get(n.as_str()) {
                        let sub = match Program::type_subst(&e.generics, args) {
                            Some(sub) => sub,
                            None => return bad_path(),
                        };
                        let vi = match e.variants.iter().position(|v| v.name == *f) {
                            Some(vi) => vi,
                            None => return bad_path(),
                        };
                        i += 1;
                        match (&e.variants[vi].payload, p.path.get(i)) {
                            (Payload::One(t), Some(Seg::Pos(0))) => (
                                Step::Variant(vi, 0),
                                self.prog.subst_ty(&sub, t)?.into_owned(),
                            ),
                            (Payload::Fields(fs), Some(Seg::Field(name))) => {
                                match fs.iter().position(|x| x.name == *name) {
                                    Some(k) => (
                                        Step::Variant(vi, k),
                                        self.prog.subst_ty(&sub, &fs[k].ty)?.into_owned(),
                                    ),
                                    None => return bad_path(),
                                }
                            }
                            _ => return bad_path(),
                        }
                    } else {
                        return bad_path();
                    }
                }
                (Seg::Pos(k), Type::Tuple(ts)) if (*k as usize) < ts.len() => {
                    (Step::Pos(*k as usize), ts[*k as usize].clone())
                }
                (Seg::Elem(index), Type::Array(t, _)) => {
                    let n = match index {
                        Index::Lit(n) => *n as i128,
                        Index::Var(_) if !read => 0,
                        Index::Var(v) => match frame.vars.get(v).and_then(|x| x.slot.as_ref()) {
                            Some(Value::Int(Scalar::I64, n)) => {
                                let what = format!("номер элемента {}", v);
                                guard(frame, v, &[], None, Use::Read, &what)?;
                                *n
                            }
                            _ => {
                                return invalid(format!(
                                    "{}: индекс {} — не переменная i64 со значением",
                                    frame.what, v
                                ))
                            }
                        },
                    };
                    (Step::Elem(n), t.as_ref().clone())
                }
                _ => return bad_path(),
            };
            loc.steps.push(step);
            loc.ty = next;
            i += 1;
        }
        Ok(loc)
    }

    /// Переменная, из которой можно забирать значение: локальная или забранный параметр.
    fn owned_var<'f>(
        &self,
        frame: &'f mut Frame,
        p: &Place,
        what: &str,
    ) -> Result<&'f mut Var, Stop> {
        let var = match frame.vars.get_mut(&p.base) {
            Some(var) => var,
            None => return invalid(format!("нет переменной {}", p.base)),
        };
        if matches!(var.mode, Some(Mode::Read) | Some(Mode::Mut)) {
            return invalid(format!(
                "{} {}: параметр {} функции не принадлежит",
                what,
                ir_text::place(p),
                p.base
            ));
        }
        Ok(var)
    }

    /// Сторона `swap`: место можно писать, и в нём значение целиком.
    fn swap_side(frame: &mut Frame, p: &Place, loc: &Loc) -> Result<Value, Stop> {
        if let Some(id) = loc.via {
            if !frame.loans[id].mutable {
                return invalid(format!(
                    "swap {}: {} — ссылка для чтения",
                    ir_text::place(p),
                    p.base
                ));
            }
        }
        let what = format!("swap {}", ir_text::place(p));
        guard(
            frame,
            loc.base(&frame.loans, p),
            &loc.steps,
            loc.via,
            Use::Write,
            &what,
        )?;
        let var = match frame.vars.get_mut(loc.base(&frame.loans, p)) {
            Some(var) if var.mode == Some(Mode::Read) => {
                return invalid(format!(
                    "swap {}: {} — параметр для чтения",
                    ir_text::place(p),
                    loc.base(&frame.loans, p)
                ))
            }
            Some(var) => var,
            None => return invalid(format!("нет переменной {}", loc.base(&frame.loans, p))),
        };
        let v = Self::whole(walk(&mut var.slot, &loc.steps, p)?, p)?;
        live(frame, &v, &p.base)?;
        Ok(v)
    }

    /// Значение на месте целиком, без перемещённых частей.
    fn complete<'s>(slot: &'s Slot, p: &Place) -> Result<&'s Value, Stop> {
        match slot {
            Some(v) if is_complete(v) => Ok(v),
            Some(_) => invalid(format!("в {} часть значения перемещена", ir_text::place(p))),
            None => invalid(format!("в {} нет значения", ir_text::place(p))),
        }
    }

    /// Значение целиком, без перемещённых частей.
    fn whole(slot: &Slot, p: &Place) -> Result<Value, Stop> {
        Self::complete(slot, p).cloned()
    }

    fn copy_of(&self, frame: &mut Frame, p: &Place) -> Result<Value, Stop> {
        let loc = self.resolve(frame, p, true)?;
        if !self.prog.is_copy(&loc.ty)? {
            return invalid(format!(
                "copy {}: тип {} не простой",
                ir_text::place(p),
                ir_text::ty(&loc.ty)
            ));
        }
        let what = format!("copy {}", ir_text::place(p));
        guard(
            frame,
            loc.base(&frame.loans, p),
            &loc.steps,
            loc.via,
            Use::Read,
            &what,
        )?;
        let var = match frame.vars.get_mut(loc.base(&frame.loans, p)) {
            Some(var) => var,
            None => return invalid(format!("нет переменной {}", loc.base(&frame.loans, p))),
        };
        let v = Self::whole(walk(&mut var.slot, &loc.steps, p)?, p)?;
        live(frame, &v, &p.base)?;
        Ok(v)
    }

    /// Значение для параметра чтения, переданное заимствованием: вызывающий его не теряет.
    /// Возвращает и место: на него переносится результат-ссылка.
    fn lend_read(&self, frame: &mut Frame, p: &Place) -> Result<(Value, Loc), Stop> {
        let loc = self.resolve(frame, p, true)?;
        let what = format!("borrow {}", ir_text::place(p));
        guard(
            frame,
            loc.base(&frame.loans, p),
            &loc.steps,
            loc.via,
            Use::Read,
            &what,
        )?;
        let var = match frame.vars.get_mut(loc.base(&frame.loans, p)) {
            Some(var) => var,
            None => return invalid(format!("нет переменной {}", loc.base(&frame.loans, p))),
        };
        let v = Self::whole(walk(&mut var.slot, &loc.steps, p)?, p)?;
        Ok((v, loc))
    }

    /// Забирает значение из места целиком: `move`, а для `borrow mut` — на время вызова.
    /// Возвращает и место, откуда взято: на него значение `mut` вернётся. Через ссылку значение
    /// не забирают, а заимствовать для изменения через неё можно, только если она изменяемая.
    fn take_from(&self, frame: &mut Frame, p: &Place, mutable: bool) -> Result<(Value, Loc), Stop> {
        let loc = self.resolve(frame, p, true)?;
        match loc.via {
            Some(_) if !mutable => {
                return invalid(format!(
                    "move {}: через ссылку значение не забирают",
                    ir_text::place(p)
                ))
            }
            Some(id) if !frame.loans[id].mutable => {
                return invalid(format!(
                    "borrow mut {}: {} — ссылка для чтения",
                    ir_text::place(p),
                    p.base
                ))
            }
            Some(_) => {}
            None if mutable => {
                if frame
                    .vars
                    .get(loc.base(&frame.loans, p))
                    .and_then(|v| v.mode)
                    == Some(Mode::Read)
                {
                    return invalid(format!(
                        "borrow mut {}: {} — параметр для чтения",
                        ir_text::place(p),
                        loc.base(&frame.loans, p)
                    ));
                }
            }
            None => {
                self.owned_var(frame, p, "move")?;
                let what = format!("move {}", ir_text::place(p));
                outlives(frame, loc.base(&frame.loans, p), &loc.steps, &what)?;
            }
        }
        if mutable {
            let what = format!("borrow mut {}", ir_text::place(p));
            guard(
                frame,
                loc.base(&frame.loans, p),
                &loc.steps,
                loc.via,
                Use::Write,
                &what,
            )?;
        }
        let var = match frame.vars.get_mut(loc.base(&frame.loans, p)) {
            Some(var) => var,
            None => return invalid(format!("нет переменной {}", loc.base(&frame.loans, p))),
        };
        let slot = walk(&mut var.slot, &loc.steps, p)?;
        let v = Self::whole(slot, p)?;
        *slot = None;
        live(frame, &v, &p.base)?;
        Ok((v, loc))
    }

    /// Запись в место по уже прочитанному пути: правая часть вычислена.
    fn write(&self, frame: &mut Frame, p: &Place, loc: &Loc, v: Value) -> Result<(), Stop> {
        if let Some(id) = loc.via {
            if !frame.loans[id].mutable {
                return invalid(format!(
                    "запись в {}: {} — ссылка для чтения",
                    ir_text::place(p),
                    p.base
                ));
            }
        }
        let what = format!("запись в {}", ir_text::place(p));
        guard(
            frame,
            loc.base(&frame.loans, p),
            &loc.steps,
            loc.via,
            Use::Write,
            &what,
        )?;
        let var = match frame.vars.get_mut(loc.base(&frame.loans, p)) {
            Some(var) if var.mode == Some(Mode::Read) => {
                return invalid(format!(
                    "запись в {}: {} — параметр для чтения",
                    ir_text::place(p),
                    loc.base(&frame.loans, p)
                ))
            }
            Some(var) => var,
            None => return invalid(format!("нет переменной {}", loc.base(&frame.loans, p))),
        };
        let slot = walk(&mut var.slot, &loc.steps, p)?;
        if let Some(old) = slot {
            if self.prog.owns(old, &loc.ty)? {
                return invalid(format!(
                    "в {} ещё есть значение: сначала drop",
                    ir_text::place(p)
                ));
            }
        }
        if !self.prog.conforms(&v, &loc.ty) {
            return invalid(format!(
                "значение {} не подходит к {}",
                show(&v),
                ir_text::place(p)
            ));
        }
        *slot = Some(v);
        Ok(())
    }

    /// Возвращает значение параметра `mut` на то место, откуда оно было взято.
    fn give_back(frame: &mut Frame, p: &Place, loc: &Loc, v: Value) -> Result<(), Stop> {
        let var = match frame.vars.get_mut(loc.base(&frame.loans, p)) {
            Some(var) => var,
            None => return invalid(format!("нет переменной {}", loc.base(&frame.loans, p))),
        };
        let slot = walk(&mut var.slot, &loc.steps, p)?;
        if slot.is_some() {
            return invalid(format!(
                "место {} занято во время вызова",
                ir_text::place(p)
            ));
        }
        *slot = Some(v);
        Ok(())
    }

    /// Что видят `if` и `switch`: вариант или значение скаляра; значение не забирается.
    fn inspect(&self, frame: &mut Frame, p: &Place) -> Result<Key, Stop> {
        let loc = self.resolve(frame, p, true)?;
        let what = format!("чтение {}", ir_text::place(p));
        guard(
            frame,
            loc.base(&frame.loans, p),
            &loc.steps,
            loc.via,
            Use::Read,
            &what,
        )?;
        let var = match frame.vars.get_mut(loc.base(&frame.loans, p)) {
            Some(var) => var,
            None => return invalid(format!("нет переменной {}", loc.base(&frame.loans, p))),
        };
        match walk(&mut var.slot, &loc.steps, p)? {
            Some(Value::Enum(_, vi, _)) => Ok(Key::Variant(*vi)),
            Some(Value::Int(_, n)) => Ok(Key::Int(*n)),
            Some(Value::Char(c)) => Ok(Key::Char(*c)),
            Some(Value::Bool(b)) => Ok(Key::Bool(*b)),
            Some(_) => invalid(format!(
                "{} — не вариант и не целое, символ или bool",
                ir_text::place(p)
            )),
            None => invalid(format!("в {} нет значения", ir_text::place(p))),
        }
    }

    fn matches(&self, key: &Key, ty: &Type, label: &CaseLabel) -> Result<bool, Stop> {
        match (key, label) {
            (Key::Variant(vi), CaseLabel::Variant(name)) => {
                let e = match ty {
                    Type::Named(n, _) => self.prog.enums.get(n.as_str()),
                    _ => None,
                };
                match e {
                    Some(e) if e.variants.iter().any(|v| v.name == *name) => {
                        Ok(e.variants[*vi].name == *name)
                    }
                    _ => invalid(format!("case {}: такого варианта нет", name)),
                }
            }
            (Key::Int(n), CaseLabel::Value(Const::Int(m))) => Ok(n == m),
            (Key::Char(c), CaseLabel::Value(Const::Char(d))) => Ok(c == d),
            (Key::Bool(b), CaseLabel::Value(Const::Bool(d))) => Ok(b == d),
            _ => invalid("метка case не подходит к значению switch".to_string()),
        }
    }

    /// Константа получает тип места, где стоит.
    fn constant(&self, c: &Const, expected: &Type) -> Result<Value, Stop> {
        match (c, expected) {
            (Const::Int(n), Type::Scalar(s)) if s.int_range().is_some() => match s.int_range() {
                Some((lo, hi)) if lo <= *n && *n <= hi => Ok(Value::Int(*s, *n)),
                _ => invalid(format!("константа {} не помещается в {}", n, s.name())),
            },
            (Const::Float(bits), Type::Scalar(s @ (Scalar::F32 | Scalar::F64))) => {
                let x = f64::from_bits(*bits);
                if !x.is_finite() {
                    return invalid("дробная константа должна быть конечной".to_string());
                }
                if *s == Scalar::F64 {
                    return Ok(Value::F64(x));
                }
                let y = x as f32;
                if (y as f64).to_bits() == *bits {
                    Ok(Value::F32(y))
                } else {
                    invalid(format!("константа {:?} — не точное значение f32", x))
                }
            }
            (Const::Bool(b), Type::Scalar(Scalar::Bool)) => Ok(Value::Bool(*b)),
            (Const::Char(ch), Type::Scalar(Scalar::Char)) => Ok(Value::Char(*ch)),
            (Const::Unit, Type::Unit) => Ok(Value::Unit),
            _ => invalid(format!(
                "константа не подходит к типу {}",
                ir_text::ty(expected)
            )),
        }
    }

    fn operand(&mut self, frame: &mut Frame, o: &Operand, expected: &Type) -> Result<Value, Stop> {
        let v = match o {
            Operand::Const(c) => self.constant(c, expected)?,
            Operand::Copy(p) => self.copy_of(frame, p)?,
            Operand::Move(p) => self.take_from(frame, p, false)?.0,
            Operand::Borrow(p) | Operand::BorrowMut(p) => {
                return invalid(format!(
                    "заимствование {} бывает аргументом вызова или значением переменной-ссылки: r: ref T = borrow …",
                    ir_text::place(p)
                ))
            }
        };
        if !self.prog.conforms(&v, expected) {
            return invalid(format!(
                "значение {} не подходит к типу {}",
                show(&v),
                ir_text::ty(expected)
            ));
        }
        Ok(v)
    }

    /// Величина сдвига: целое любого типа.
    fn shift_count(&mut self, frame: &mut Frame, o: &Operand) -> Result<Value, Stop> {
        let v = match o {
            Operand::Const(Const::Int(n)) => return Ok(Value::Int(Scalar::I64, *n)),
            Operand::Copy(p) => self.copy_of(frame, p)?,
            Operand::Move(p) => self.take_from(frame, p, false)?.0,
            _ => return invalid("величина сдвига — целое".to_string()),
        };
        match v {
            Value::Int(..) => Ok(v),
            _ => invalid(format!("величина сдвига {} — не целое", show(&v))),
        }
    }

    /// Правая часть для переменной `into`: так называется заём, который здесь начат.
    fn rhs(
        &mut self,
        frame: &mut Frame,
        r: &'m Rhs,
        expected: &Type,
        into: &str,
    ) -> Result<Value, Stop> {
        let v = match r {
            Rhs::Use(Operand::Borrow(p)) => self.loan(frame, p, false, expected, into)?,
            Rhs::Use(Operand::BorrowMut(p)) => self.loan(frame, p, true, expected, into)?,
            Rhs::Use(o) => self.operand(frame, o, expected)?,
            Rhs::Op { op, ty, args } => {
                let mut values = Vec::new();
                for (i, a) in args.iter().enumerate() {
                    let v = if i == 1 && matches!(op, Op::Shl | Op::Shr) {
                        self.shift_count(frame, a)?
                    } else {
                        self.operand(frame, a, &Type::Scalar(*ty))?
                    };
                    values.push(v);
                }
                eval_op(*op, *ty, &values)?
            }
            Rhs::Conv { from, to, arg } => {
                let v = self.operand(frame, arg, &Type::Scalar(*from))?;
                eval_conv(*from, *to, &v)?
            }
            Rhs::Call {
                callee,
                args,
                awaited,
            } => match self.target(frame, callee)? {
                Called::Body(target) => self.call(frame, target, args, *awaited, into)?,
                Called::Parts(t, i, method) => {
                    self.compare(frame, (&t, &i, method), args, *awaited)?
                }
            },
            Rhs::Make {
                ty,
                targs,
                variant,
                args,
            } => self.make(frame, ty, targs, variant.as_deref(), args.as_deref())?,
            Rhs::Tuple(items) => match expected {
                Type::Tuple(ts) if ts.len() == items.len() => {
                    let mut xs = Vec::new();
                    for (o, t) in items.iter().zip(ts) {
                        xs.push(Some(self.operand(frame, o, t)?));
                    }
                    Value::Tuple(xs)
                }
                _ => {
                    return invalid(format!(
                        "кортеж не подходит к типу {}",
                        ir_text::ty(expected)
                    ))
                }
            },
            Rhs::Array(items) => match expected {
                Type::Array(t, n) if *n == items.len() as u64 => {
                    let mut xs = Vec::new();
                    for o in items {
                        xs.push(Some(self.operand(frame, o, t)?));
                    }
                    Value::Array(xs)
                }
                _ => {
                    return invalid(format!(
                        "массив не подходит к типу {}",
                        ir_text::ty(expected)
                    ))
                }
            },
        };
        if !self.prog.conforms(&v, expected) {
            return invalid(format!(
                "значение {} не подходит к типу {}",
                show(&v),
                ir_text::ty(expected)
            ));
        }
        Ok(v)
    }

    /// Поля по именам в порядке записи; каждое ровно один раз.
    fn named_fields(
        &mut self,
        frame: &mut Frame,
        fields: &[Field],
        sub: &Subst,
        args: &[Arg],
        what: &dyn fmt::Display,
    ) -> Result<Vec<Slot>, Stop> {
        let mut slots: Vec<Slot> = vec![None; fields.len()];
        for a in args {
            let k = match &a.name {
                Some(name) => fields.iter().position(|f| f.name == *name),
                None => None,
            };
            let k = match k {
                Some(k) if slots[k].is_none() => k,
                _ => return invalid(format!("{}: поля указаны не так, как объявлены", what)),
            };
            let ty = self.prog.subst_ty(sub, &fields[k].ty)?;
            slots[k] = Some(self.operand(frame, &a.value, &ty)?);
        }
        if slots.iter().any(Option::is_none) {
            return invalid(format!("{}: указаны не все поля", what));
        }
        Ok(slots)
    }

    /// Подстановка параметров типа для `make`: аргументы подходят к параметрам и записаны
    /// правильно, ограничения параметров выполнены.
    fn type_args(
        &self,
        generics: &[Generic],
        targs: &[GenArg],
        what: &dyn fmt::Display,
    ) -> Result<Subst, Stop> {
        if generics.is_empty() && targs.is_empty() {
            return Ok(Subst::default());
        }
        let sub = bind(generics, targs, what)?;
        self.check_gen_args(targs)?;
        self.prog.check_bounds(generics, &sub, what)?;
        Ok(sub)
    }

    /// Запись или вариант. Шаг 4: аргументы обобщения типа — после подстановки кадра; типы
    /// полей и значений варианта — с ними.
    fn make(
        &mut self,
        frame: &mut Frame,
        ty: &str,
        targs: &[GenArg],
        variant: Option<&str>,
        args: Option<&[Arg]>,
    ) -> Result<Value, Stop> {
        let targs = self.subst_args(&frame.subst, targs)?;
        let what = MakeText(ty, &targs, variant);
        let vname = match variant {
            None => {
                let s: &'m StructDecl = match self.prog.structs.get(ty) {
                    Some(s) => s,
                    None => return invalid(format!("{}: нет такой записи", what)),
                };
                let sub = self.type_args(&s.generics, &targs, &what)?;
                let args = match args {
                    Some(args) => args,
                    None => return invalid(format!("{}: поля записи — в скобках", what)),
                };
                let fields = self.named_fields(frame, &s.fields, &sub, args, &what)?;
                return Ok(Value::Struct(ty.to_string(), fields));
            }
            Some(v) => v,
        };
        let e: &'m EnumDecl = match self.prog.enums.get(ty) {
            Some(e) => e,
            None => return invalid(format!("{}: нет такого перечисления", what)),
        };
        let sub = self.type_args(&e.generics, &targs, &what)?;
        let vi = match e.variants.iter().position(|v| v.name == vname) {
            Some(vi) => vi,
            None => return invalid(format!("{}: нет такого варианта", what)),
        };
        let payload = match (&e.variants[vi].payload, args) {
            (Payload::None, None) => Vec::new(),
            (Payload::One(t), Some([a])) if a.name.is_none() => {
                let ty = self.prog.subst_ty(&sub, t)?;
                vec![Some(self.operand(frame, &a.value, &ty)?)]
            }
            (Payload::Fields(fs), Some(args)) => self.named_fields(frame, fs, &sub, args, &what)?,
            _ => {
                return invalid(format!(
                    "{}: значения не подходят к объявлению варианта",
                    what
                ))
            }
        };
        Ok(Value::Enum(ty.to_string(), vi, payload))
    }

    /// Начало займа: `r: ref T = borrow место`, `m: mut ref T = borrow mut место`. Заём
    /// называется по переменной `into`, которая его получила. Место целиком на месте, изменяемый
    /// заём — не у параметра для чтения (правило 1). Заём через `*r` — перезаём, дочерний заём
    /// займа `r`; изменяемый перезаём — только через изменяемую ссылку.
    fn loan(
        &self,
        frame: &mut Frame,
        p: &Place,
        mutable: bool,
        expected: &Type,
        into: &str,
    ) -> Result<Value, Stop> {
        let word = if mutable { "borrow mut" } else { "borrow" };
        let target = match expected {
            Type::Ref {
                mutable: m, target, ..
            } if *m == mutable => target,
            _ => {
                return invalid(format!(
                    "{} {}: заимствование даёт {}, а тип — {}",
                    word,
                    ir_text::place(p),
                    if mutable { "mut ref" } else { "ref" },
                    ir_text::ty(expected)
                ))
            }
        };
        let loc = self.resolve(frame, p, true)?;
        if !same_type(&loc.ty, target) {
            return invalid(format!(
                "{} {}: место типа {}, а ссылка на {}",
                word,
                ir_text::place(p),
                ir_text::ty(&loc.ty),
                ir_text::ty(target)
            ));
        }
        if mutable {
            match loc.via {
                Some(id) if !frame.loans[id].mutable => {
                    return invalid(format!(
                        "borrow mut {}: {} — ссылка для чтения",
                        ir_text::place(p),
                        p.base
                    ))
                }
                Some(_) => {}
                None => {
                    if frame
                        .vars
                        .get(loc.base(&frame.loans, p))
                        .and_then(|v| v.mode)
                        == Some(Mode::Read)
                    {
                        return invalid(format!(
                            "borrow mut {}: {} — параметр для чтения",
                            ir_text::place(p),
                            loc.base(&frame.loans, p)
                        ));
                    }
                }
            }
        }
        let what = format!("{} {}", word, ir_text::place(p));
        let kind = if mutable { Use::Write } else { Use::Read };
        guard(
            frame,
            loc.base(&frame.loans, p),
            &loc.steps,
            loc.via,
            kind,
            &what,
        )?;
        let var = match frame.vars.get_mut(loc.base(&frame.loans, p)) {
            Some(var) => var,
            None => return invalid(format!("нет переменной {}", loc.base(&frame.loans, p))),
        };
        Self::complete(walk(&mut var.slot, &loc.steps, p)?, p)?;
        let base = loc.base(&frame.loans, p).to_string();
        let ptr = Ptr {
            loan: frame.loans.len(),
            mutable,
            ty: loc.ty,
        };
        frame.loans.push(LoanEntry {
            name: into.to_string(),
            mutable,
            base,
            steps: loc.steps,
            live: true,
            parent: loc.via,
        });
        Ok(Value::Ref(ptr))
    }

    /// `end r`: кончает заём, который держит `r`, вместе со всеми его держателями. Заём жив, а
    /// его перезаёмы уже кончились (правило 7).
    fn end(&self, frame: &mut Frame, r: &str) -> Result<(), Stop> {
        let id = match frame.vars.get(r).map(|var| &var.slot) {
            Some(Some(Value::Ref(p))) => p.loan,
            Some(_) => return invalid(format!("{}: end {} — в {} нет ссылки", frame.what, r, r)),
            None => return invalid(format!("{}: нет переменной {}", frame.what, r)),
        };
        let loan = &frame.loans[id];
        if !loan.live {
            return invalid(format!(
                "{}: end {} — заём {} уже кончился",
                frame.what, r, loan.name
            ));
        }
        if let Some(child) = frame.loans.iter().find(|l| l.live && l.parent == Some(id)) {
            return invalid(format!(
                "{}: end {} — жив перезаём {}, он пережил бы родителя",
                frame.what, r, child.name
            ));
        }
        frame.loans[id].live = false;
        Ok(())
    }

    /// Вызов: аргументы по порядку и по режимам параметров, затем тело, затем возврат
    /// значений параметров `mut` на их места. Результат `ref(a)` переносится на место аргумента
    /// `a`. Вызов с `await` исполняется так же; на нём срабатывает крючок отмены.
    fn call(
        &mut self,
        frame: &mut Frame,
        target: Target<'m>,
        args: &[Operand],
        awaited: bool,
        into: &str,
    ) -> Result<Value, Stop> {
        let f = target.f;
        if args.len() != f.params.len() {
            return invalid(format!(
                "{} берёт аргументов: {}; дано: {}",
                target.what,
                f.params.len(),
                args.len()
            ));
        }
        let mut vars = HashMap::new();
        // аргументы-заимствования: на их места вернутся значения параметров mut и на них
        // переносится результат-ссылка
        let mut borrowed: Vec<(&'m str, &Place, Loc)> = Vec::new();
        for (p, a) in f.params.iter().zip(args) {
            let pty = self.subst_ty(&target.subst, &p.ty)?.into_owned();
            self.prog.check_type(&pty)?;
            let v = match (p.mode, a) {
                (Mode::Read, Operand::Borrow(place)) => {
                    let (v, loc) = self.lend_read(frame, place)?;
                    borrowed.push((&p.name, place, loc));
                    v
                }
                (Mode::Read, Operand::Copy(_) | Operand::Const(_)) => {
                    self.operand(frame, a, &pty)?
                }
                (Mode::Mut, Operand::BorrowMut(place)) => {
                    let (v, loc) = self.take_from(frame, place, true)?;
                    borrowed.push((&p.name, place, loc));
                    v
                }
                (Mode::Take, Operand::Move(_) | Operand::Copy(_) | Operand::Const(_)) => {
                    self.operand(frame, a, &pty)?
                }
                _ => {
                    return invalid(format!(
                        "вызов {}: аргумент не подходит к режиму параметра {}",
                        target.what.name(),
                        p.name
                    ))
                }
            };
            if !self.prog.conforms(&v, &pty) {
                return invalid(format!(
                    "вызов {}: аргумент {} не подходит к параметру {}",
                    target.what.name(),
                    show(&v),
                    p.name
                ));
            }
            let var = Var {
                ty: pty,
                mode: Some(p.mode),
                slot: Some(v),
                seq: 0,
                forgotten: false,
            };
            if vars.insert(p.name.clone(), var).is_some() {
                return invalid(format!("{}: параметр {} повторён", target.what, p.name));
            }
        }
        let mut callee = self.enter(target, vars)?;
        let outcome = if awaited && self.cancel_now() {
            // отмена в этом await: тело вызываемой функции не начато
            let mut log = Vec::new();
            self.destroy(&mut callee, &mut log)?;
            Err(Stop::Cancelled(log))
        } else {
            self.run(f, &mut callee)
        };
        match outcome {
            Ok(value) => {
                Self::give_back_all(frame, f, &mut callee, &borrowed)?;
                Self::reroot(frame, f, &callee, value, &borrowed, into)
            }
            Err(Stop::Cancelled(log)) => {
                Self::give_back_all(frame, f, &mut callee, &borrowed)?;
                Err(Stop::Cancelled(log))
            }
            Err(stop) => Err(stop),
        }
    }

    /// `eq` или `cmp` у кортежа или массива: аргументы — два значения этого типа для чтения.
    #[inline(never)]
    fn compare(
        &mut self,
        frame: &mut Frame,
        of: (&Type, &IfaceRef, &'m str),
        args: &[Operand],
        awaited: bool,
    ) -> Result<Value, Stop> {
        let (t, i, method) = of;
        let what = || format!("({} as {}).{}", ir_text::ty(t), i.name, method);
        self.prog.check_type(t)?;
        let mut sides = Vec::new();
        for a in args {
            let v = match a {
                Operand::Borrow(place) => self.lend_read(frame, place)?.0,
                Operand::Copy(_) | Operand::Const(_) => self.operand(frame, a, t)?,
                _ => {
                    return invalid(format!(
                        "вызов {}: аргумент не подходит к режиму параметра",
                        what()
                    ))
                }
            };
            if !self.prog.conforms(&v, t) {
                return invalid(format!(
                    "вызов {}: аргумент {} не подходит к типу",
                    what(),
                    show(&v)
                ));
            }
            sides.push(v);
        }
        let sides: [Value; 2] = match sides.try_into() {
            Ok(sides) => sides,
            Err(sides) => {
                return invalid(format!(
                    "метод {} берёт аргументов: 2; дано: {}",
                    what(),
                    sides.len()
                ))
            }
        };
        if awaited && self.cancel_now() {
            // отмена в этом await: сравнение не начато, и уничтожать нечего
            return Err(Stop::Cancelled(Vec::new()));
        }
        self.compare_values(t, i, method, sides)
    }

    /// Сравнивает элементы по порядку их собственной реализацией — до первого различия, как
    /// `derive` в Rust; равны все — равны и целые.
    fn compare_values(
        &mut self,
        t: &Type,
        i: &IfaceRef,
        method: &'m str,
        sides: [Value; 2],
    ) -> Result<Value, Stop> {
        let (xs, ys) = match sides {
            [Value::Tuple(xs), Value::Tuple(ys)] | [Value::Array(xs), Value::Array(ys)] => (xs, ys),
            _ => return invalid(format!("сравнение {}: значения не те", ir_text::ty(t))),
        };
        for (k, pair) in xs.into_iter().zip(ys).enumerate() {
            self.tick()?;
            let part = match t {
                Type::Tuple(ts) => &ts[k],
                Type::Array(t, _) => t,
                t => t,
            };
            let sides = match pair {
                (Some(x), Some(y)) => [x, y],
                _ => return invalid("сравнение: часть значения перемещена".to_string()),
            };
            let order = if compared_by_parts(i, part) {
                self.compare_values(part, i, method, sides)?
            } else {
                self.compare_part(part, i, method, sides)?
            };
            if !self.is_equal(&order) {
                return Ok(order);
            }
        }
        self.equal(i)
    }

    /// Метод сравнения у элемента: реализация найдена по его типу, аргументы — готовые значения.
    #[inline(never)]
    fn compare_part(
        &mut self,
        t: &Type,
        i: &IfaceRef,
        method: &'m str,
        sides: [Value; 2],
    ) -> Result<Value, Stop> {
        let what = What::Part(Rc::new((t.clone(), i.clone())), method);
        let (f, s) = self.iface_method(t.clone(), i, method, Cow::Borrowed(&[]), &what)?;
        let read = |p: &Param| p.mode == Mode::Read;
        if f.params.len() != 2 || !f.params.iter().all(read) {
            return invalid(format!("{}: сравнение берёт два значения для чтения", what));
        }
        let mut vars = HashMap::new();
        for (p, v) in f.params.iter().zip(sides) {
            let var = Var {
                ty: self.subst_ty(&s, &p.ty)?.into_owned(),
                mode: Some(Mode::Read),
                slot: Some(v),
                seq: 0,
                forgotten: false,
            };
            vars.insert(p.name.clone(), var);
        }
        let target = Target {
            f,
            subst: Rc::new(s),
            what,
        };
        let mut callee = self.enter(target, vars)?;
        self.run(f, &mut callee)
    }

    /// Говорит ли итог сравнения, что элементы равны: `true` или `std.Order.Equal`.
    fn is_equal(&self, order: &Value) -> bool {
        match order {
            Value::Bool(b) => *b,
            Value::Enum(..) => self.prog.order_equal().as_ref() == Some(order),
            _ => false,
        }
    }

    /// Итог сравнения равных.
    fn equal(&self, i: &IfaceRef) -> Result<Value, Stop> {
        if i.name == "std.Eq" {
            return Ok(Value::Bool(true));
        }
        match self.prog.order_equal() {
            Some(v) => Ok(v),
            None => invalid("в прелюдии нет std.Order.Equal".to_string()),
        }
    }

    /// Считает исполненный `await`; `true` — на нём крючок отменяет задачу.
    fn cancel_now(&mut self) -> bool {
        self.awaits += 1;
        self.cancel_at == Some(self.awaits)
    }

    /// Значения параметров `mut` — обратно на места аргументов.
    fn give_back_all(
        frame: &mut Frame,
        f: &Func,
        callee: &mut Frame,
        borrowed: &[(&str, &Place, Loc)],
    ) -> Result<(), Stop> {
        for (pname, place, loc) in borrowed {
            let back = match callee.vars.get_mut(*pname) {
                Some(var) if var.mode == Some(Mode::Mut) => var.slot.take(),
                _ => continue,
            };
            let back = match back {
                Some(v) if is_complete(&v) => v,
                _ => {
                    return invalid(format!(
                        "функция {}: параметр mut {} к возврату не целиком",
                        f.name, pname
                    ))
                }
            };
            Self::give_back(frame, place, loc, back)?;
        }
        Ok(())
    }

    /// Результат `ref(a)`: заём аргумента `a` продолжается займом результата (правило 9).
    /// Ссылка вела внутрь параметра `a` вызываемой функции; теперь она ведёт на то же место
    /// внутри аргумента, в кадре вызывающего, и её заём называется по переменной `into`.
    fn reroot(
        frame: &mut Frame,
        f: &Func,
        callee: &Frame,
        value: Value,
        borrowed: &[(&str, &Place, Loc)],
        into: &str,
    ) -> Result<Value, Stop> {
        let (src, ptr) = match (&f.result, value) {
            (
                Type::Ref {
                    source: Some(src), ..
                },
                Value::Ref(ptr),
            ) => (src, ptr),
            (_, value) => return Ok(value),
        };
        let (place, arg) = match borrowed.iter().find(|(n, _, _)| *n == src.as_str()) {
            Some((_, place, loc)) => (*place, loc),
            None => {
                return invalid(format!(
                    "вызов {}: результат ведёт внутрь параметра {}, а аргумент передан не заимствованием",
                    f.name, src
                ))
            }
        };
        let mut steps = arg.steps.clone();
        steps.extend_from_slice(&callee.loans[ptr.loan].steps);
        let base = arg.base(&frame.loans, place).to_string();
        let id = frame.loans.len();
        frame.loans.push(LoanEntry {
            name: into.to_string(),
            mutable: ptr.mutable,
            base,
            steps,
            live: true,
            parent: arg.via,
        });
        Ok(Value::Ref(Ptr { loan: id, ..ptr }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Подстановка ведёт счёт того же, что получается у построенного: узлов и уровней столько же,
    /// где бы параметр ни стоял и что бы ни было рядом.
    #[test]
    fn substitution_measures_what_it_builds() {
        let named = |args: Vec<GenArg>| Type::Named("W".to_string(), args);
        let deep = |k: usize| (0..k).fold(Type::Unit, |t, _| named(vec![GenArg::Type(t)]));
        let method = |ty: Type, arg: Type| Req::Method {
            ty,
            iface: IfaceRef {
                name: "I".to_string(),
                args: vec![GenArg::Type(arg)],
            },
            method: "m".to_string(),
        };
        let s = Subst {
            types: HashMap::from([("T".to_string(), deep(5))]),
            reqs: HashMap::from([(
                "E".to_string(),
                vec![
                    Req::Crash,
                    method(deep(2), deep(7)),
                    method(deep(8), Type::Unit),
                ],
            )]),
            self_ty: Some(deep(3)),
        };
        let (t, unit) = (|| Type::Param("T".to_string()), || Type::Unit);
        let set = |r: Vec<Req>| named(vec![GenArg::Reqs(r), GenArg::Type(Type::Unit)]);
        let patterns = [
            t(),
            Type::SelfType,
            deep(4),
            Type::Tuple(vec![t(), unit(), Type::SelfType]),
            Type::Tuple(vec![unit(), t()]),
            Type::Tuple(vec![unit(), t(), unit()]),
            Type::Array(Box::new(t()), 2),
            Type::Ref {
                mutable: false,
                source: None,
                target: Box::new(t()),
            },
            named(vec![GenArg::Type(unit()), GenArg::Type(t())]),
            set(vec![Req::Var("E".to_string()), Req::Name("s".to_string())]),
            set(vec![Req::Var("F".to_string())]),
            set(vec![method(t(), unit())]),
            set(vec![method(unit(), t()), Req::Crash]),
        ];
        for p in &patterns {
            let mut room = Room::new(1000);
            let built = s.apply_in(p, 1, &mut room).expect("узлов хватает");
            let size = (1000 - room.left, room.deepest);
            assert_eq!(
                size,
                type_size(&built),
                "{} → {}",
                ir_text::ty(p),
                ir_text::ty(&built)
            );
            // узлов ровно столько, сколько построено: на один меньше — уже не хватает
            let exact = s.apply_in(p, 1, &mut Room::new(size.0));
            assert_eq!(exact.as_ref(), Some(&built));
            assert_eq!(s.apply_in(p, 1, &mut Room::new(size.0 - 1)), None);
        }
    }
}
