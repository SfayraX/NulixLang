//! Дифференциальный фаззер проверщика IR. Из комплекта внешней оценки проверщика (20–21 ноября 2026).
//!
//! Идея: проверщик не вправе принять то, что интерпретатор находит неверным. Фаззер берёт
//! правильный IR из `tests/ir/{data,flow,order,runner,refs,borrows,generics}.ir`, портит его случайно по строкам
//! (удалить, продублировать, поменять местами, заменить move/copy/borrow, подменить имя,
//! поправить список `[held: …]`, вставить строку из другого места, сменить константу, вставить
//! или убрать `drop`, вставить `swap` двух мест из операндов функции — в четверти случаев
//! одного и того же; вставку `swap` добавил комплект повторной проверки рецензента 28 ноября
//! 2026). Для ссылок опыта шага 3 (`spec/ir-borrows.md`) ещё: убрать или вставить `end`,
//! поправить список `[loans: …]`, поменять `ref` и `mut ref`, убрать или поставить `*` у места,
//! вставить запись через ссылку. Для обобщений шага 4 (`spec/core-interfaces.md`) — порчи типов
//! и заголовков, их получает и прежний корпус: другой тип, интерфейс или метод, лишнее или
//! недостающее ограничение, требование, запрет и `await`, объявление убрано или повторено с
//! другим типом. Если порченый модуль читается и проверщик его ПРИНЯЛ, он исполняется в
//! интерпретаторе: все тесты модуля и каждая функция без параметров `mut`, без обобщений и без
//! результата-ссылки на трёх наборах значений аргументов. Любая остановка «неверный IR» у
//! принятого модуля — дыра в проверщике. Дыра и авария функции, в чьих требованиях нет `crash`,
//! — кроме переполнения стека. Паника проверщика на разобранном модуле тоже считается ошибкой.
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

const FILES: [(&str, &str); 7] = [
    ("data", include_str!("ir/data.ir")),
    ("flow", include_str!("ir/flow.ir")),
    ("order", include_str!("ir/order.ir")),
    ("runner", include_str!("ir/runner.ir")),
    ("refs", include_str!("ir/refs.ir")),
    ("borrows", include_str!("ir/borrows.ir")),
    ("generics", include_str!("ir/generics.ir")),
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

/// Начало и конец функции, метода или теста, где стоит строка `i`.
fn func_of(lines: &[String], i: usize) -> (usize, usize) {
    let head = |l: &str| {
        let t = l.trim_start();
        (t.starts_with("func ") && indent(l) <= 2) || l.starts_with("test ")
    };
    let mut start = i;
    while start > 0 && !head(&lines[start]) {
        start -= 1;
    }
    let close = |l: &String| indent(l) == indent(&lines[start]) && l.trim_start().starts_with('}');
    let end = (start + 1..lines.len()).find(|&j| close(&lines[j]));
    (start, end.unwrap_or(lines.len()))
}

/// Переменные функции, в которой стоит строка `i`: параметры и объявленные имена.
fn vars_of(lines: &[String], i: usize) -> Vec<String> {
    let (start, end) = func_of(lines, i);
    let mut out: Vec<String> = Vec::new();
    // параметры
    let h = &lines[start];
    if let (Some(a), Some(b)) = (h.find('('), h.rfind(')')) {
        if a < b && h.trim_start().starts_with("func ") {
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
    for l in &lines[(start + 1).min(end)..end] {
        let t = l.trim_start();
        let t = t.strip_prefix("local ").unwrap_or(t);
        if let Some(c) = t.find(':') {
            let n = &t[..c];
            if !n.is_empty() && n.chars().all(is_ident_char) {
                out.push(n.to_string());
            }
        }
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
    let (start, end) = func_of(lines, i);
    let mut out: Vec<String> = Vec::new();
    for l in &lines[(start + 1).min(end)..end] {
        for kw in ["move ", "copy ", "borrow mut ", "borrow "] {
            let mut rest = l.as_str();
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
    }
    out.sort();
    out.dedup();
    out
}

// ───────── порчи типов и заголовков ─────────

const TYPES: [&str; 26] = [
    "i64",
    "u8",
    "u64",
    "bool",
    "char",
    "f64",
    "()",
    "T",
    "U",
    "Self",
    "Point",
    "Tok",
    "Flag",
    "Pair[i64]",
    "Pair[T]",
    "Wrap[T]",
    "Wrap[i64]",
    "std.Option[i64]",
    "std.Option[T]",
    "std.Order",
    "(i64, i64)",
    "(T, T)",
    "Array[i64, 2]",
    "AppErr",
    "ParseErr",
    "Router[uses (fs)]",
];

const IFACES: [&str; 11] = [
    "std.Copy",
    "std.Eq",
    "std.Ord",
    "std.From[i64]",
    "std.From[T]",
    "Shape",
    "Same",
    "Into[i64]",
    "Holds[Self]",
    "Twins",
    "Even",
];

const NEEDS: [&str; 9] = [
    "crash",
    "fs",
    "net",
    "suspend",
    "E",
    "(T as std.Eq).eq",
    "(T as std.Ord).cmp",
    "(U as std.From[T]).from",
    "(U as std.Eq).eq",
];

/// Слова строки: имена, в том числе с приставкой `std.`, вместе с аргументами в скобках.
fn words(line: &str) -> Vec<(usize, usize)> {
    let b: Vec<(usize, char)> = line.char_indices().collect();
    let at = |k: usize| b.get(k).map_or(line.len(), |x| x.0);
    let mut out = Vec::new();
    let mut k = 0;
    while k < b.len() {
        if !is_ident_char(b[k].1) {
            k += 1;
            continue;
        }
        let start = k;
        while k < b.len() && is_ident_char(b[k].1) {
            k += 1;
        }
        if line[at(start)..at(k)] == *"std" && b.get(k).is_some_and(|x| x.1 == '.') {
            k += 1;
            while k < b.len() && is_ident_char(b[k].1) {
                k += 1;
            }
        }
        let mut end = k;
        if b.get(k).is_some_and(|x| x.1 == '[') {
            let mut depth = 0;
            for (j, (_, c)) in b.iter().enumerate().skip(k) {
                match c {
                    '[' => depth += 1,
                    ']' => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    end = j + 1;
                    break;
                }
            }
        }
        out.push((at(start), at(end)));
    }
    out
}

/// Заменяет в строке одно слово из `pool` — по голове, вместе с аргументами — другим.
fn replace_word(line: &str, pool: &[&str], rng: &mut Rng) -> Option<String> {
    fn head(w: &str) -> &str {
        w.split('[').next().unwrap_or(w)
    }
    let spots: Vec<(usize, usize)> = words(line)
        .into_iter()
        .filter(|&(a, b)| pool.iter().any(|t| head(t) == head(&line[a..b])))
        .collect();
    if spots.is_empty() {
        return None;
    }
    let (a, b) = spots[rng.below(spots.len())];
    let to = pool[rng.below(pool.len())];
    Some(format!("{}{}{}", &line[..a], to, &line[b..]))
}

/// Какой-нибудь список в скобках после слова: `uses (…)`, `without (…)`. Границы того, что
/// внутри скобок.
fn list_after(line: &str, word: &str, rng: &mut Rng) -> Option<(usize, usize)> {
    let all: Vec<usize> = line.match_indices(word).map(|(a, _)| a).collect();
    if all.is_empty() {
        return None;
    }
    let a = all[rng.below(all.len())] + word.len();
    Some((a, closing(line, a)?))
}

/// Где закрывается скобка, открытая перед `a`.
fn closing(line: &str, a: usize) -> Option<usize> {
    let mut depth = 1;
    for (j, c) in line[a..].char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return Some(a + j);
        }
    }
    None
}

/// Граница у ограничения: убрать или поставить — у какого-нибудь интерфейса прелюдии в
/// заголовке.
fn mutate_limit(l: &str, rng: &mut Rng) -> Option<String> {
    let spots: Vec<usize> = ["std.Eq", "std.Ord", "std.From["]
        .iter()
        .flat_map(|w| l.match_indices(w).map(|(a, w)| (a, a + w.len())))
        .filter(|&(a, _)| l[..a].ends_with(": ") || l[..a].ends_with(" and "))
        .filter_map(|(_, b)| match l[..b].ends_with('[') {
            true => closing(l, b).map(|end| end + 1),
            false => Some(b),
        })
        .collect();
    if spots.is_empty() {
        return None;
    }
    let at = spots[rng.below(spots.len())];
    let limit = " uses (";
    if l[at..].starts_with(limit) {
        let end = closing(l, at + limit.len())?;
        return Some(format!("{}{}", &l[..at], &l[end + 1..]));
    }
    let mut needs = Vec::new();
    for _ in 0..rng.below(3) {
        needs.push(NEEDS[rng.below(NEEDS.len())]);
    }
    Some(format!(
        "{}{}{}){}",
        &l[..at],
        limit,
        needs.join(", "),
        &l[at..]
    ))
}

/// Пункты списка через запятую верхнего уровня.
fn list_items(inner: &str) -> Vec<String> {
    let (mut out, mut depth, mut cur) = (Vec::new(), 0, String::new());
    for c in inner.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            _ => {}
        }
        if c == ',' && depth == 0 {
            out.push(std::mem::take(&mut cur).trim().to_string());
        } else {
            cur.push(c);
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// Объявление, которое начинается строкой `i`: до закрывающей скобки в начале строки.
fn decl_end(lines: &[String], i: usize) -> usize {
    if lines[i].trim_end().ends_with('}') {
        return i;
    }
    let end = (i + 1..lines.len()).find(|&j| lines[j].starts_with('}'));
    end.unwrap_or(i)
}

/// Порчи шага 4: типы, интерфейсы, методы, ограничения и их границы, требования, `await` и
/// объявления.
fn mutate_types(lines: &mut Vec<String>, rng: &mut Rng) -> bool {
    let is_head = |l: &str| {
        let t = l.trim_start();
        ["func ", "impl", "interface ", "struct ", "enum "]
            .iter()
            .any(|w| t.starts_with(w))
    };
    let heads: Vec<usize> = (0..lines.len()).filter(|&i| is_head(&lines[i])).collect();
    let i = match rng.below(2) {
        0 => heads[rng.below(heads.len())],
        _ => rng.below(lines.len()),
    };
    let l = lines[i].clone();
    if l.trim().is_empty() || l.trim_start().starts_with(';') {
        return false;
    }
    match rng.below(10) {
        0..=2 => match replace_word(&l, &TYPES, rng) {
            Some(n) => lines[i] = n,
            None => return false,
        },
        3 => match replace_word(&l, &IFACES, rng) {
            Some(n) => lines[i] = n,
            None => return false,
        },
        4 => {
            // метод: другое имя после точки
            let pool = [
                "eq",
                "cmp",
                "from",
                "area",
                "double_area",
                "into",
                "both",
                "first",
                "sum",
            ];
            let spots: Vec<(usize, usize)> = pool
                .iter()
                .flat_map(|m| {
                    let dotted = format!(".{}", m);
                    l.match_indices(&dotted)
                        .map(|(a, w)| (a + 1, a + w.len()))
                        .collect::<Vec<_>>()
                })
                .collect();
            if spots.is_empty() {
                return false;
            }
            let (a, b) = spots[rng.below(spots.len())];
            lines[i] = format!("{}{}{}", &l[..a], pool[rng.below(pool.len())], &l[b..]);
        }
        5 => {
            // ограничение: убрать или добавить — у параметра в первых скобках заголовка
            if !is_head(&l) {
                return false;
            }
            if rng.below(2) == 0 {
                return match mutate_limit(&l, rng) {
                    Some(n) => {
                        lines[i] = n;
                        true
                    }
                    None => false,
                };
            }
            let Some(a) = l.find('[') else {
                return false;
            };
            let Some(b) = l[a..].find([']', ',', ':']).map(|k| a + k) else {
                return false;
            };
            if l[b..].starts_with(':') {
                let end = l[b..].find([']', ',']).map_or(l.len(), |k| b + k);
                // у ограничения с аргументами скобка своя
                let end = if l[b..end].contains('[') {
                    end + 1
                } else {
                    end
                };
                lines[i] = format!("{}{}", &l[..b], &l[end..]);
            } else {
                let bound = IFACES[rng.below(IFACES.len())];
                lines[i] = format!("{}: {}{}", &l[..b], bound, &l[b..]);
            }
        }
        6 | 7 => {
            // требования и запреты: убрать пункт, добавить пункт, добавить список
            let word = ["uses (", "without ("][rng.below(2)];
            match list_after(&l, word, rng) {
                Some((a, b)) => {
                    let mut items = list_items(&l[a..b]);
                    if items.is_empty() || rng.below(2) == 0 {
                        items.push(NEEDS[rng.below(NEEDS.len())].to_string());
                    } else {
                        items.remove(rng.below(items.len()));
                    }
                    lines[i] = format!("{}{}{}", &l[..a], items.join(", "), &l[b..]);
                }
                None if l.trim_start().starts_with("func ") => {
                    let Some(at) = l.rfind(" {") else {
                        return false;
                    };
                    let need = NEEDS[rng.below(NEEDS.len())];
                    lines[i] = format!("{} {}{}){}", &l[..at], word, need, &l[at..]);
                }
                None => return false,
            }
        }
        8 => {
            if l.contains("await call ") {
                lines[i] = l.replacen("await call ", "call ", 1);
            } else if l.contains("call ") {
                lines[i] = l.replacen("call ", "await call ", 1);
            } else {
                return false;
            }
        }
        _ => {
            // объявление убрать или повторить с другим типом в заголовке
            let tops: Vec<usize> = heads
                .into_iter()
                .filter(|&k| indent(&lines[k]) == 0)
                .collect();
            let k = tops[rng.below(tops.len())];
            let end = decl_end(lines, k);
            if rng.below(2) == 0 {
                lines.drain(k..=end);
            } else {
                let mut copy: Vec<String> = lines[k..=end].to_vec();
                match replace_word(&copy[0], &TYPES, rng) {
                    Some(n) => copy[0] = n,
                    None => return false,
                }
                copy.push(String::new());
                lines.splice(k..k, copy);
            }
        }
    }
    true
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
    cancelled: usize,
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
    let mut generic = 0;
    let _ = std::fs::create_dir_all("/tmp/fuzz_hits");
    let mut seen_msgs: Vec<String> = Vec::new();

    for it in 0..n {
        st.total += 1;
        let (name, text) = FILES[rng.below(FILES.len())];
        let mut lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
        let k = 1 + rng.below(3);
        let mut did = 0;
        for _ in 0..k {
            // обобщённому корпусу — чаще порчи типов и заголовков
            let types = rng.below(10) < if name == "generics" { 7 } else { 1 };
            let done = match types {
                true => mutate_types(&mut lines, &mut rng),
                false => mutate(&mut lines, &mut rng),
            };
            if done {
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
        generic += usize::from(name == "generics");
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
                        Some(Stop::OutOfSteps | Stop::Limit(_)) => st.run_steps += 1,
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
        let awaits = mtext.contains("await ");
        for d in &m.decls {
            if let Decl::Func(f) = d {
                // ссылку-результат из интерпретатора вернуть некуда: такие функции вызывает IR
                if f.params.iter().any(|p| p.mode == Mode::Mut)
                    || matches!(f.result, Type::Ref { .. })
                    || !f.generics.is_empty()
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
                    // отмена уничтожает то, что держат кадры, и спрашивает о типах значений
                    for at in 1..=3 {
                        if !awaits {
                            break;
                        }
                        match interp::call_cancelled_at(&m, &f.name, args.clone(), at, lim) {
                            Err(Stop::Cancelled(_)) => st.cancelled += 1,
                            Err(Stop::InvalidIr(msg)) => {
                                report(format!("функция {}, отмена {}", f.name, at), msg)
                            }
                            _ => break,
                        }
                    }
                    match interp::call(&m, &f.name, args, lim) {
                        Err(Stop::InvalidIr(msg)) => report(format!("функция {}", f.name), msg),
                        Err(Stop::Crash(msg)) => {
                            st.run_crash += 1;
                            if !f.uses.contains(&Req::Crash) && !msg.contains("переполнение стека")
                            {
                                report(
                                    format!("функция {}", f.name),
                                    format!("авария без crash в требованиях: {}", msg),
                                );
                            }
                        }
                        Err(Stop::OutOfSteps | Stop::Limit(_)) => st.run_steps += 1,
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
        "ИТОГ: всего {} | испорчено {} | разобрано {} | принято проверщиком {}, из них обобщённых {} | паник проверщика {} | паник чтения {} | исполнено ok {} crash {} шаги {} отмен {} | ДЫР {}",
        st.total, st.mutated, st.parsed, st.verified, generic, st.verify_panics, st.parse_panics, st.run_ok, st.run_crash, st.run_steps, st.cancelled, st.invalid_hits
    );
    assert_eq!(
        st.invalid_hits, 0,
        "проверщик принял IR, который интерпретатор находит неверным"
    );
    assert_eq!(st.verify_panics, 0, "проверщик упал на разобранном модуле");
}
