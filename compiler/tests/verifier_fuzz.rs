//! Дифференциальный фаззер проверщика IR. Из комплекта внешней оценки проверщика (20–21 ноября 2026).
//!
//! Идея: проверщик не вправе принять то, что интерпретатор находит неверным. Фаззер берёт
//! правильный IR из `tests/ir/{data,flow,order,runner,refs,borrows}.ir`, портит его случайно по строкам
//! (удалить, продублировать, поменять местами, заменить move/copy/borrow, подменить имя,
//! поправить список `[held: …]`, вставить строку из другого места, сменить константу, вставить
//! или убрать `drop`, вставить `swap` двух мест из операндов функции — в четверти случаев
//! одного и того же; вставку `swap` добавил комплект повторной проверки рецензента 28 ноября
//! 2026). Для ссылок опыта шага 3 (`spec/ir-borrows.md`) ещё: убрать или вставить `end`,
//! поправить список `[loans: …]`, поменять `ref` и `mut ref`, убрать или поставить `*` у места,
//! вставить запись через ссылку. Если порченый модуль читается и проверщик его ПРИНЯЛ, он
//! исполняется в интерпретаторе: все тесты модуля и каждая функция без параметров `mut` и без
//! результата-ссылки на трёх наборах значений аргументов. Любая остановка «неверный IR» у
//! принятого модуля — дыра в проверщике. Паника проверщика на разобранном модуле тоже считается
//! ошибкой.
//!
//! Запуск (из каталога `compiler/`):
//!     cargo test --release --test verifier_fuzz -- --nocapture
//! Переменные окружения: FUZZ_N — число порч (по умолчанию 3000 — так фаззер идёт
//! в общем `cargo test` и в проверке на GitHub), FUZZ_SEED — зерно (по
//! умолчанию 1). Прогон из оценки: FUZZ_N=150000 FUZZ_SEED=7. Прогон одинаков от запуска к
//! запуску: генератор псевдослучайных чисел свой, зависимостей нет.
//!
//! Предел метода: оракул — интерпретатор, он видит только исполненные пути и написан по тем же
//! правилам, что и проверщик.

use nulixc::interp::{self, Limits, Stop, Value};
use nulixc::ir::*;
use nulixc::ir_text::parse;
use nulixc::verify::verify;
use std::panic::{catch_unwind, AssertUnwindSafe};

const FILES: [(&str, &str); 6] = [
    ("data", include_str!("ir/data.ir")),
    ("flow", include_str!("ir/flow.ir")),
    ("order", include_str!("ir/order.ir")),
    ("runner", include_str!("ir/runner.ir")),
    ("refs", include_str!("ir/refs.ir")),
    ("borrows", include_str!("ir/borrows.ir")),
];

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % (n as u64)) as usize
        }
    }
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn has_braces(l: &str) -> bool {
    l.contains('{') || l.contains('}')
}

fn indent(l: &str) -> usize {
    l.len() - l.trim_start().len()
}

/// Переменные функции, в которой стоит строка `i`: параметры и объявленные имена.
fn vars_of(lines: &[String], i: usize) -> Vec<String> {
    let mut start = i;
    while start > 0 && !(lines[start].starts_with("func ") || lines[start].starts_with("test ")) {
        start -= 1;
    }
    let mut out: Vec<String> = Vec::new();
    // параметры
    let h = &lines[start];
    if let (Some(a), Some(b)) = (h.find('('), h.rfind(')')) {
        if a < b && h.starts_with("func ") {
            for part in h[a + 1..b].split(',') {
                if let Some(c) = part.find(':') {
                    let n = part[..c].trim();
                    if !n.is_empty() {
                        out.push(n.to_string());
                    }
                }
            }
        }
    }
    let mut j = start + 1;
    while j < lines.len() && !(lines[j].starts_with('}')) {
        let t = lines[j].trim_start();
        let t = t.strip_prefix("local ").unwrap_or(t);
        if let Some(c) = t.find(':') {
            let n = &t[..c];
            if !n.is_empty() && n.chars().all(is_ident_char) {
                out.push(n.to_string());
            }
        }
        j += 1;
    }
    out.sort();
    out.dedup();
    out
}

/// Заменяет k-е вхождение имени-идентификатора из `names` на `to`.
fn rename_one(line: &str, names: &[String], rng: &mut Rng, pool: &[String]) -> Option<String> {
    let chars: Vec<char> = line.chars().collect();
    let mut spots: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if is_ident_char(chars[i]) {
            let s = i;
            while i < chars.len() && is_ident_char(chars[i]) {
                i += 1;
            }
            let w: String = chars[s..i].iter().collect();
            if names.contains(&w) {
                spots.push((s, i));
            }
        } else {
            i += 1;
        }
    }
    if spots.is_empty() || pool.is_empty() {
        return None;
    }
    let (s, e) = spots[rng.below(spots.len())];
    let to = &pool[rng.below(pool.len())];
    let mut out: String = chars[..s].iter().collect();
    out.push_str(to);
    out.extend(chars[e..].iter());
    Some(out)
}

/// Места-операнды (после move/copy/borrow) в функции, где стоит строка `i`.
fn place_pool(lines: &[String], i: usize) -> Vec<String> {
    let mut start = i;
    while start > 0 && !(lines[start].starts_with("func ") || lines[start].starts_with("test ")) {
        start -= 1;
    }
    let mut out: Vec<String> = Vec::new();
    let mut j = start + 1;
    while j < lines.len() && !lines[j].starts_with('}') {
        for kw in ["move ", "copy ", "borrow mut ", "borrow "] {
            let mut rest = lines[j].as_str();
            while let Some(p) = rest.find(kw) {
                let after = &rest[p + kw.len()..];
                let end = after.find([',', ')', ' ']).unwrap_or(after.len());
                let place = after[..end].trim();
                if !place.is_empty() && !place.starts_with("const") {
                    out.push(place.to_string());
                }
                rest = &after[end..];
            }
        }
        j += 1;
    }
    out.sort();
    out.dedup();
    out
}

fn mutate(lines: &mut Vec<String>, rng: &mut Rng) -> bool {
    let body: Vec<usize> = (0..lines.len())
        .filter(|&i| {
            indent(&lines[i]) >= 2
                && !lines[i].trim().is_empty()
                && !lines[i].trim_start().starts_with(';')
        })
        .collect();
    if body.is_empty() {
        return false;
    }
    let i = body[rng.below(body.len())];
    let vars = vars_of(lines, i);
    let kind = rng.below(20);
    match kind {
        0 => {
            if has_braces(&lines[i]) {
                return false;
            }
            lines.remove(i);
        }
        1 => {
            if has_braces(&lines[i]) {
                return false;
            }
            let l = lines[i].clone();
            lines.insert(i, l);
        }
        2 => {
            if i + 1 >= lines.len()
                || has_braces(&lines[i])
                || has_braces(&lines[i + 1])
                || indent(&lines[i + 1]) < 2
            {
                return false;
            }
            lines.swap(i, i + 1);
        }
        3 => {
            let l = lines[i].clone();
            let (from, to): (&str, Vec<&str>) = if l.contains("move ") {
                ("move ", vec!["copy ", "borrow ", "borrow mut "])
            } else if l.contains("borrow mut ") {
                ("borrow mut ", vec!["borrow ", "copy ", "move "])
            } else if l.contains("borrow ") {
                ("borrow ", vec!["borrow mut ", "copy ", "move "])
            } else if l.contains("copy ") {
                ("copy ", vec!["move ", "borrow ", "borrow mut "])
            } else {
                return false;
            };
            let t = to[rng.below(to.len())];
            lines[i] = l.replacen(from, t, 1);
        }
        4 => {
            let l = lines[i].clone();
            match rename_one(&l, &vars, rng, &vars) {
                Some(n) => lines[i] = n,
                None => return false,
            }
        }
        5 => {
            // список held
            let l = lines[i].clone();
            if let Some(a) = l.find("[held:") {
                if let Some(b) = l[a..].find(']') {
                    let inner = &l[a + 6..a + b];
                    let mut items: Vec<String> = inner
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                    match rng.below(3) {
                        0 => {
                            if !items.is_empty() {
                                let k = rng.below(items.len());
                                items.remove(k);
                            } else {
                                return false;
                            }
                        }
                        1 => {
                            if vars.is_empty() {
                                return false;
                            }
                            items.push(vars[rng.below(vars.len())].clone());
                        }
                        _ => {
                            if items.is_empty() {
                                return false;
                            }
                            let k = rng.below(items.len());
                            let d = items[k].clone();
                            items.push(d);
                        }
                    }
                    let new_inner = if items.is_empty() {
                        String::new()
                    } else {
                        format!(" {}", items.join(", "))
                    };
                    lines[i] = format!("{}[held:{}{}", &l[..a], new_inner, &l[a + b..]);
                } else {
                    return false;
                }
            } else {
                return false;
            }
        }
        6 => {
            // вставка простой строки из того же модуля
            let simple: Vec<usize> = (0..lines.len())
                .filter(|&k| {
                    indent(&lines[k]) >= 2
                        && !has_braces(&lines[k])
                        && !lines[k].trim_start().starts_with(';')
                })
                .collect();
            if simple.is_empty() {
                return false;
            }
            let src = lines[simple[rng.below(simple.len())]].clone();
            let ind = " ".repeat(indent(&lines[i]));
            lines.insert(i, format!("{}{}", ind, src.trim_start()));
        }
        7 => {
            // числовая константа
            let l = lines[i].clone();
            if let Some(a) = l.find("const ") {
                let rest = &l[a + 6..];
                let end = rest
                    .find(|c: char| !(c.is_ascii_digit() || c == '-' || c == '.'))
                    .unwrap_or(rest.len());
                if end == 0 {
                    return false;
                }
                let pool = ["0", "1", "2", "-1", "100", "255", "256", "0.5"];
                let rep = pool[rng.below(pool.len())];
                lines[i] = format!("{}const {}{}", &l[..a], rep, &rest[end..]);
            } else {
                return false;
            }
        }
        8 => {
            // вставить drop переменной
            if vars.is_empty() {
                return false;
            }
            let ind = " ".repeat(indent(&lines[i]));
            let v = vars[rng.below(vars.len())].clone();
            lines.insert(i, format!("{}drop {}", ind, v));
        }
        14 => {
            // убрать end
            let ends: Vec<usize> = (0..lines.len())
                .filter(|&k| lines[k].trim_start().starts_with("end "))
                .collect();
            if ends.is_empty() {
                return false;
            }
            let k = ends[rng.below(ends.len())];
            lines.remove(k);
        }
        15 => {
            // вставить end переменной
            if vars.is_empty() {
                return false;
            }
            let ind = " ".repeat(indent(&lines[i]));
            let v = vars[rng.below(vars.len())].clone();
            lines.insert(i, format!("{}end {}", ind, v));
        }
        16 => {
            // список заёмов [loans: …]: убрать, повторить, поменять вид, добавить чужой
            let l = lines[i].clone();
            let a = match l.find("[loans:") {
                Some(a) => a,
                None => return false,
            };
            let b = match l[a..].find(']') {
                Some(b) => a + b,
                None => return false,
            };
            let mut items: Vec<String> = l[a + 7..b]
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if items.is_empty() {
                return false;
            }
            let k = rng.below(items.len());
            match rng.below(4) {
                0 => {
                    items.remove(k);
                }
                1 => {
                    let d = items[k].clone();
                    items.push(d);
                }
                2 => {
                    items[k] = match items[k].split_once("= ") {
                        Some((n, p)) => match p.strip_prefix("mut ") {
                            Some(q) => format!("{}= {}", n, q),
                            None => format!("{}= mut {}", n, p),
                        },
                        None => return false,
                    };
                }
                _ => {
                    if vars.len() < 2 {
                        return false;
                    }
                    let n = vars[rng.below(vars.len())].clone();
                    let p = vars[rng.below(vars.len())].clone();
                    items.push(format!("{} = {}", n, p));
                }
            }
            let inner = if items.is_empty() {
                String::new()
            } else {
                format!(" {}", items.join(", "))
            };
            lines[i] = if inner.is_empty() {
                format!("{}{}", l[..a].trim_end(), &l[b + 1..])
            } else {
                format!("{}[loans:{}{}", &l[..a], inner, &l[b..])
            };
        }
        17 => {
            // ref и mut ref
            let l = lines[i].clone();
            if l.contains("mut ref ") {
                lines[i] = l.replacen("mut ref ", "ref ", 1);
            } else if l.contains("ref ") {
                lines[i] = l.replacen("ref ", "mut ref ", 1);
            } else {
                return false;
            }
        }
        18 => {
            // убрать или поставить * у места
            let l = lines[i].clone();
            if let Some(p) = l.find('*') {
                let mut t = l.clone();
                t.remove(p);
                lines[i] = t;
            } else {
                let mut spots = Vec::new();
                for kw in ["copy ", "move ", "borrow mut ", "borrow "] {
                    if let Some(p) = l.find(kw) {
                        spots.push(p + kw.len());
                    }
                }
                if spots.is_empty() {
                    return false;
                }
                let p = spots[rng.below(spots.len())];
                let mut t = l.clone();
                t.insert(p, '*');
                lines[i] = t;
            }
        }
        19 => {
            // запись через ссылку
            if vars.is_empty() {
                return false;
            }
            let ind = " ".repeat(indent(&lines[i]));
            let v = vars[rng.below(vars.len())].clone();
            lines.insert(i, format!("{}*{} = const 0", ind, v));
        }
        10..=12 => {
            // вставить swap двух мест функции
            let pool = place_pool(lines, i);
            if pool.is_empty() {
                return false;
            }
            let a = pool[rng.below(pool.len())].clone();
            let b = if rng.below(4) == 0 {
                a.clone()
            } else {
                pool[rng.below(pool.len())].clone()
            };
            let ind = " ".repeat(indent(&lines[i]));
            lines.insert(i, format!("{}swap {}, {}", ind, a, b));
        }
        _ => {
            // удалить именно drop
            let drops: Vec<usize> = (0..lines.len())
                .filter(|&k| lines[k].trim_start().starts_with("drop "))
                .collect();
            if drops.is_empty() {
                return false;
            }
            let k = drops[rng.below(drops.len())];
            lines.remove(k);
        }
    }
    true
}

// ───────── значения аргументов ─────────

fn gen(m: &Module, t: &Type, rng: &mut Rng, depth: usize) -> Option<Value> {
    if depth > 4 {
        return None;
    }
    match t {
        Type::Unit => Some(Value::Unit),
        Type::Scalar(s) => Some(match s {
            Scalar::F32 => Value::F32([0.0f32, 1.5, -2.0][rng.below(3)]),
            Scalar::F64 => Value::F64([0.0f64, 1.5, -2.0][rng.below(3)]),
            Scalar::Bool => Value::Bool(rng.below(2) == 0),
            Scalar::Char => Value::Char('a'),
            _ => {
                let (lo, hi) = s.int_range()?;
                let pool: [i128; 7] = [0, 1, 2, 3, -1, lo, hi];
                let mut v = pool[rng.below(pool.len())];
                if v < lo || v > hi {
                    v = 1;
                }
                Value::Int(*s, v)
            }
        }),
        Type::Tuple(ts) => {
            let mut out = Vec::new();
            for t in ts {
                out.push(Some(gen(m, t, rng, depth + 1)?));
            }
            Some(Value::Tuple(out))
        }
        Type::Array(e, n) => {
            if *n > 8 {
                return None;
            }
            let mut out = Vec::new();
            for _ in 0..*n {
                out.push(Some(gen(m, e, rng, depth + 1)?));
            }
            Some(Value::Array(out))
        }
        // опыт шага 3: значений-ссылок для аргументов фаззер не строит
        Type::Ref { .. } => None,
        // шаг 4: обобщений фаззер не строит
        Type::Param(_) | Type::SelfType => None,
        Type::Named(name, _) => {
            for d in &m.decls {
                match d {
                    Decl::Struct(s) if &s.name == name => {
                        let mut out = Vec::new();
                        for f in &s.fields {
                            out.push(Some(gen(m, &f.ty, rng, depth + 1)?));
                        }
                        return Some(Value::Struct(name.clone(), out));
                    }
                    Decl::Enum(e) if &e.name == name => {
                        if e.variants.is_empty() {
                            return None;
                        }
                        let vi = rng.below(e.variants.len());
                        let tys: Vec<&Type> = match &e.variants[vi].payload {
                            Payload::None => vec![],
                            Payload::One(t) => vec![t],
                            Payload::Fields(fs) => fs.iter().map(|f| &f.ty).collect(),
                        };
                        let mut out = Vec::new();
                        for t in tys {
                            out.push(Some(gen(m, t, rng, depth + 1)?));
                        }
                        return Some(Value::Enum(name.clone(), vi, out));
                    }
                    _ => {}
                }
            }
            None
        }
    }
}

#[derive(Default)]
struct Stats {
    total: usize,
    mutated: usize,
    parsed: usize,
    verified: usize,
    verify_panics: usize,
    parse_panics: usize,
    run_ok: usize,
    run_crash: usize,
    run_steps: usize,
    invalid_hits: usize,
}

#[test]
fn verifier_accepts_nothing_the_interpreter_finds_invalid() {
    let n: usize = std::env::var("FUZZ_N")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3000);
    let seed: u64 = std::env::var("FUZZ_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let mut rng = Rng(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1);
    let lim = Limits {
        steps: 20_000,
        depth: 60,
    };
    let mut st = Stats::default();
    let _ = std::fs::create_dir_all("/tmp/fuzz_hits");
    let mut seen_msgs: Vec<String> = Vec::new();

    for it in 0..n {
        st.total += 1;
        let (name, text) = FILES[rng.below(FILES.len())];
        let mut lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
        let k = 1 + rng.below(3);
        let mut did = 0;
        for _ in 0..k {
            if mutate(&mut lines, &mut rng) {
                did += 1;
            }
        }
        if did == 0 {
            continue;
        }
        st.mutated += 1;
        let mut mtext = lines.join("\n");
        mtext.push('\n');
        let parsed = match catch_unwind(AssertUnwindSafe(|| parse(&mtext))) {
            Ok(p) => p,
            Err(_) => {
                st.parse_panics += 1;
                continue;
            }
        };
        let m = match parsed {
            Ok(m) => m,
            Err(_) => continue,
        };
        st.parsed += 1;
        let v = catch_unwind(AssertUnwindSafe(|| verify(&m)));
        match v {
            Err(_) => {
                st.verify_panics += 1;
                let _ = std::fs::write(format!("/tmp/fuzz_hits/panic_{}_{}.ir", it, name), &mtext);
                continue;
            }
            Ok(Err(_)) => continue,
            Ok(Ok(())) => {}
        }
        st.verified += 1;
        // исполнение
        let mut report = |what: String, msg: String| {
            st.invalid_hits += 1;
            let key = msg.clone();
            if !seen_msgs.contains(&key) {
                seen_msgs.push(key);
                let path = format!("/tmp/fuzz_hits/invalid_{}_{}.ir", it, name);
                let _ = std::fs::write(&path, &mtext);
                println!("ДЫРА: {} -> {} (сохранено {})", what, msg, path);
            }
        };
        match interp::run_tests(&m, lim) {
            Ok(rs) => {
                for r in rs {
                    match r.stop {
                        Some(Stop::InvalidIr(msg)) => report(format!("тест «{}»", r.name), msg),
                        Some(Stop::Crash(_)) => st.run_crash += 1,
                        Some(Stop::OutOfSteps) => st.run_steps += 1,
                        // крючка отмены фаззер не ставит: отмена здесь — ошибка интерпретатора
                        Some(Stop::Cancelled(log)) => report(
                            format!("тест «{}»", r.name),
                            format!("отмена без крючка: {:?}", log),
                        ),
                        None => st.run_ok += 1,
                    }
                }
            }
            Err(Stop::InvalidIr(msg)) => report("модуль".to_string(), msg),
            Err(_) => {}
        }
        for d in &m.decls {
            if let Decl::Func(f) = d {
                // ссылку-результат из интерпретатора вернуть некуда: такие функции вызывает IR
                if f.params.iter().any(|p| p.mode == Mode::Mut)
                    || matches!(f.result, Type::Ref { .. })
                {
                    continue;
                }
                for _ in 0..3 {
                    let mut args = Vec::new();
                    let mut okargs = true;
                    for p in &f.params {
                        match gen(&m, &p.ty, &mut rng, 0) {
                            Some(v) => args.push(v),
                            None => {
                                okargs = false;
                                break;
                            }
                        }
                    }
                    if !okargs {
                        break;
                    }
                    match interp::call(&m, &f.name, args, lim) {
                        Err(Stop::InvalidIr(msg)) => report(format!("функция {}", f.name), msg),
                        Err(Stop::Crash(_)) => st.run_crash += 1,
                        Err(Stop::OutOfSteps) => st.run_steps += 1,
                        Err(Stop::Cancelled(log)) => report(
                            format!("функция {}", f.name),
                            format!("отмена без крючка: {:?}", log),
                        ),
                        Ok(_) => st.run_ok += 1,
                    }
                }
            }
        }
    }
    println!(
        "ИТОГ: всего {} | испорчено {} | разобрано {} | принято проверщиком {} | паник проверщика {} | паник чтения {} | исполнено ok {} crash {} шаги {} | ДЫР {}",
        st.total, st.mutated, st.parsed, st.verified, st.verify_panics, st.parse_panics, st.run_ok, st.run_crash, st.run_steps, st.invalid_hits
    );
    assert_eq!(
        st.invalid_hits, 0,
        "проверщик принял IR, который интерпретатор находит неверным"
    );
    assert_eq!(st.verify_panics, 0, "проверщик упал на разобранном модуле");
}
