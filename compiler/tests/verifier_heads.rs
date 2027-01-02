//! Сверка заголовков реализаций с наивной моделью (часть 3 шага 4).
//!
//! Проверщик раскладывает заголовки в дерево, а пересечение двух сверяет классами равных частей
//! (`verify/types.rs`). Здесь то же считается в лоб: каждая пара заголовков унифицируется
//! подстановкой в записанные типы, а искомое сопоставляется с каждой реализацией по очереди. Rust
//! сверил бы не всё: наборов требований в его типах нет (`tools/verifier/cmp_rustc.py`).
//!
//! Случайный модуль растёт по одной реализации — часто слегка изменённой копии прежней, чтобы
//! заголовки были похожи. Вердикт обязан совпасть, и названа обязана быть самая ранняя из тех, с кем
//! новая пересекается (E0119, E0592). У принятого модуля спрашивается, реализует ли тип интерфейс:
//! ответ проверщика, модели и интерпретатора — один.
//!
//! Переменные окружения: HEADS_N — число модулей (по умолчанию 150 — так тест идёт в общем
//! `cargo test`), HEADS_SEED — зерно (по умолчанию 1).

use nulixc::interp::{self, Limits, Stop};
use nulixc::ir::*;
use nulixc::ir_text::{parse, print};
use nulixc::verify::verify;
use std::collections::{BTreeSet, HashMap};

const TYPES: &str = "ir 1

struct S0 { x: i64 }

struct S1 { x: i64 }

struct W[T] { x: T }

struct P[A, B] { x: A, y: B }

struct R[uses E] { x: i64 }

struct Q[A, uses E] { x: A }

struct D[uses E, uses F] { x: i64 }

interface I0 { }

interface I1[A] { }

interface I2[A, uses E] { }

interface I3[A, B] { }
";

/// Параметры типов и интерфейсов из `TYPES`: `T` — тип, `E` — набор.
const NAMED: [(&str, &str); 5] = [
    ("W", "T"),
    ("P", "TT"),
    ("R", "E"),
    ("Q", "TE"),
    ("D", "EE"),
];
const IFACES: [(&str, &str); 4] = [("I0", ""), ("I1", "T"), ("I2", "TE"), ("I3", "TT")];

// ───────── модель ─────────

type Subst = HashMap<String, GenArg>;

/// Переменная — параметр реализации: их имена начинаются с `T` и `E`. Параметры вызывающей — `U` и
/// `G` — в искомом стоят как есть.
fn var(a: &GenArg) -> Option<&str> {
    let name = match a {
        GenArg::Type(Type::Param(n)) => n,
        GenArg::Reqs(r) => match r.first() {
            Some(q @ Req::Var(n)) if r.iter().all(|x| x == q) => n,
            _ => return None,
        },
        _ => return None,
    };
    name.starts_with(['T', 'E']).then_some(name)
}

/// Части типа по порядку.
fn parts(t: &Type) -> Vec<GenArg> {
    match t {
        Type::Tuple(ts) => ts.iter().cloned().map(GenArg::Type).collect(),
        Type::Array(t, _) => vec![GenArg::Type((**t).clone())],
        Type::Named(_, args) => args.clone(),
        _ => Vec::new(),
    }
}

/// Тот же тип с другими частями.
fn with_parts(t: &Type, parts: Vec<GenArg>) -> Type {
    let types = |parts: Vec<GenArg>| -> Vec<Type> {
        let ty = |p| match p {
            GenArg::Type(t) => t,
            GenArg::Reqs(_) => panic!("набор среди типов"),
        };
        parts.into_iter().map(ty).collect()
    };
    match t {
        Type::Tuple(_) => Type::Tuple(types(parts)),
        Type::Array(_, n) => Type::Array(Box::new(types(parts).remove(0)), *n),
        Type::Named(name, _) => Type::Named(name.clone(), parts),
        t => t.clone(),
    }
}

fn apply(a: &GenArg, s: &Subst) -> GenArg {
    if let Some(bound) = var(a).and_then(|v| s.get(v)) {
        return apply(bound, s);
    }
    match a {
        GenArg::Type(t) => GenArg::Type(with_parts(
            t,
            parts(t).iter().map(|p| apply(p, s)).collect(),
        )),
        GenArg::Reqs(_) => a.clone(),
    }
}

fn occurs(v: &str, a: &GenArg) -> bool {
    var(a) == Some(v) || matches!(a, GenArg::Type(t) if parts(t).iter().any(|p| occurs(v, p)))
}

/// Одинаков ли верх двух типов: то, что останется без частей.
fn same_top(a: &Type, b: &Type) -> bool {
    match (a, b) {
        (Type::Tuple(x), Type::Tuple(y)) => x.len() == y.len(),
        (Type::Array(_, n), Type::Array(_, m)) => n == m,
        (Type::Named(x, _), Type::Named(y, _)) => x == y,
        _ => a == b,
    }
}

/// Набор без порядка и повторов.
fn set(r: &[Req]) -> BTreeSet<String> {
    r.iter().map(|q| format!("{:?}", q)).collect()
}

fn unify(a: &GenArg, b: &GenArg, s: &mut Subst) -> bool {
    let (a, b) = (apply(a, s), apply(b, s));
    match (var(&a), var(&b)) {
        (Some(x), Some(y)) if x == y => true,
        (Some(v), _) => !occurs(v, &b) && s.insert(v.to_string(), b.clone()).is_none(),
        (None, Some(_)) => unify(&b, &a, s),
        (None, None) => match (&a, &b) {
            (GenArg::Type(x), GenArg::Type(y)) => {
                same_top(x, y) && parts(x).iter().zip(&parts(y)).all(|(x, y)| unify(x, y, s))
            }
            (GenArg::Reqs(x), GenArg::Reqs(y)) => set(x) == set(y),
            _ => false,
        },
    }
}

/// Аргумент, где `Self` — это `me`.
fn known(a: &GenArg, me: &Type) -> GenArg {
    match a {
        GenArg::Type(Type::SelfType) => GenArg::Type(me.clone()),
        GenArg::Type(t) => GenArg::Type(with_parts(
            t,
            parts(t).iter().map(|p| known(p, me)).collect(),
        )),
        GenArg::Reqs(_) => a.clone(),
    }
}

/// Заголовок: тип и аргументы интерфейса.
fn head(im: &ImplDecl) -> Vec<GenArg> {
    let args = im.iface.iter().flat_map(|i| &i.args);
    let mut out = vec![GenArg::Type(im.for_type.clone())];
    out.extend(args.map(|a| known(a, &im.for_type)));
    out
}

fn iface(im: &ImplDecl) -> Option<&str> {
    im.iface.as_ref().map(|i| i.name.as_str())
}

/// Что проверщик обязан сказать о новой реализации рядом с прежними: код и слова сообщения.
fn verdict(old: &[ImplDecl], new: &ImplDecl) -> Option<(&'static str, String)> {
    let head_of_new = head(new);
    for g in &new.generics {
        let (Generic::Type { name, .. } | Generic::Reqs { name, .. }) = g;
        if !head_of_new.iter().any(|a| occurs(name, a)) {
            return Some(("E0207", format!("параметр {} не встречается", name)));
        }
    }
    let meets = |other: &&ImplDecl| {
        let mut s = Subst::new();
        iface(other) == iface(new)
            && head(other)
                .iter()
                .zip(&head_of_new)
                .all(|(a, b)| unify(a, b, &mut s))
    };
    if new.iface.is_some() {
        let first = old.iter().find(meets)?;
        return Some(("E0119", format!("с прежней: {} (", place(first))));
    }
    new.methods.iter().find_map(|m| {
        let same = |other: &&ImplDecl| other.methods.iter().any(|f| f.name == m.name);
        let first = old.iter().filter(same).find(meets)?;
        Some((
            "E0592",
            format!("метод {} уже есть: {} (", m.name, place(first)),
        ))
    })
}

/// Как сообщение называет реализацию: её заголовок из записи текстом.
fn place(im: &ImplDecl) -> String {
    let mut im = im.clone();
    im.generics.clear();
    im.methods.clear();
    let text = print(&Module {
        version: VERSION,
        decls: vec![Decl::Impl(im)],
    });
    let line = text.lines().last().unwrap_or_default();
    let line = line.trim_start_matches("impl ").trim_end_matches(" { }");
    match line.split_once(" for ") {
        Some((iface, ty)) => format!("реализация {} для {}", iface, ty),
        None => format!("собственные методы {}", line),
    }
}

// ───────── генератор ─────────

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n.max(1)
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn pick<'a, T>(&mut self, all: &'a [T]) -> &'a T {
        &all[self.below(all.len())]
    }
}

/// Что видно в типе: параметры и `Self`.
#[derive(Default)]
struct Seen {
    types: Vec<String>,
    sets: Vec<String>,
    me: bool,
}

fn random_set(rng: &mut Rng, seen: &Seen) -> Vec<Req> {
    if !seen.sets.is_empty() && rng.chance(60) {
        let v = Req::Var(rng.pick(&seen.sets).clone());
        let twice = 1 + usize::from(rng.chance(15));
        return vec![v; twice];
    }
    let name = |n: &str| Req::Name(n.to_string());
    let mut out: Vec<Req> = [name("a"), name("b"), Req::Crash]
        .into_iter()
        .filter(|_| rng.chance(35))
        .collect();
    if !out.is_empty() && rng.chance(20) {
        out.push(rng.pick(&out).clone());
        out.reverse();
    }
    out
}

fn random_type(rng: &mut Rng, seen: &Seen, depth: usize) -> Type {
    if !seen.types.is_empty() && rng.chance(45) {
        return Type::Param(rng.pick(&seen.types).clone());
    }
    if seen.me && rng.chance(20) {
        return Type::SelfType;
    }
    let plain = |n: &str| Type::Named(n.to_string(), Vec::new());
    match rng.below(if depth == 0 { 5 } else { 10 }) {
        0 => Type::Scalar(Scalar::I64),
        1 => Type::Scalar(Scalar::U8),
        2 => plain("S0"),
        3 => plain("S1"),
        4 => Type::Unit,
        5 => {
            let n = 2 + rng.below(2);
            Type::Tuple((0..n).map(|_| random_type(rng, seen, depth - 1)).collect())
        }
        6 => {
            let n = 1 + rng.below(2) as u64;
            Type::Array(Box::new(random_type(rng, seen, depth - 1)), n)
        }
        _ => {
            let (name, kinds) = *rng.pick(&NAMED);
            Type::Named(name.to_string(), random_args(rng, seen, kinds, depth - 1))
        }
    }
}

fn random_args(rng: &mut Rng, seen: &Seen, kinds: &str, depth: usize) -> Vec<GenArg> {
    let arg = |k| match k {
        'T' => GenArg::Type(random_type(rng, seen, depth)),
        _ => GenArg::Reqs(random_set(rng, seen)),
    };
    kinds.chars().map(arg).collect()
}

/// Та же запись, где переменные — уже свои, а некоторые части другие.
fn vary(rng: &mut Rng, a: &GenArg, seen: &Seen, percent: usize) -> GenArg {
    let other = rng.chance(percent);
    match a {
        GenArg::Reqs(_) if other || var(a).is_some() => GenArg::Reqs(random_set(rng, seen)),
        GenArg::Reqs(_) => a.clone(),
        GenArg::Type(Type::SelfType) if seen.me => a.clone(),
        GenArg::Type(t) if other || var(a).is_some() || *t == Type::SelfType => {
            GenArg::Type(random_type(rng, seen, 1))
        }
        GenArg::Type(t) => {
            let parts = parts(t);
            let parts = parts.iter().map(|p| vary(rng, p, seen, percent)).collect();
            GenArg::Type(with_parts(t, parts))
        }
    }
}

fn empty_func(name: &str, generics: Vec<Generic>) -> Func {
    Func {
        name: name.to_string(),
        generics,
        params: Vec::new(),
        result: Type::Unit,
        uses: Vec::new(),
        without: Vec::new(),
        body: Block { stmts: Vec::new() },
    }
}

fn generics(seen: &Seen) -> Vec<Generic> {
    let types = seen.types.iter().map(|n| Generic::Type {
        name: n.clone(),
        bounds: Vec::new(),
    });
    let sets = seen.sets.iter().map(|n| Generic::Reqs {
        name: n.clone(),
        without: Vec::new(),
    });
    types.chain(sets).collect()
}

/// Реализация номер `k`: имена её параметров не повторяют чужих.
fn random_impl(rng: &mut Rng, k: usize, old: &[ImplDecl]) -> ImplDecl {
    let names = |letter: char, n: usize| -> Vec<String> {
        (0..n).map(|i| format!("{}{}x{}", letter, k, i)).collect()
    };
    let mut seen = Seen {
        types: names('T', [0, 1, 1, 2, 3][rng.below(5)]),
        sets: names('E', [0, 0, 1, 2][rng.below(4)]),
        me: false,
    };
    let like = (!old.is_empty() && rng.chance(60)).then(|| rng.pick(old).clone());
    let percent = [5, 15, 30][rng.below(3)];
    let (own, for_type) = match &like {
        Some(o) => {
            let t = GenArg::Type(o.for_type.clone());
            (o.iface.is_none(), vary(rng, &t, &seen, percent))
        }
        None => {
            let depth = rng.below(3);
            (rng.chance(25), GenArg::Type(random_type(rng, &seen, depth)))
        }
    };
    let GenArg::Type(mut for_type) = for_type else {
        panic!("тип остаётся типом")
    };
    if own && !matches!(for_type, Type::Named(..)) {
        for_type = Type::Named("W".to_string(), vec![GenArg::Type(for_type)]);
    }
    seen.me = true;
    let iface = match &like {
        _ if own => None,
        Some(ImplDecl { iface: Some(i), .. }) => Some(IfaceRef {
            name: i.name.clone(),
            args: i
                .args
                .iter()
                .map(|a| vary(rng, a, &seen, percent))
                .collect(),
        }),
        _ => {
            let (name, kinds) = *rng.pick(&IFACES);
            Some(IfaceRef {
                name: name.to_string(),
                args: random_args(rng, &seen, kinds, 2),
            })
        }
    };
    let first = rng.below(3);
    let methods = (first..first + 1 + rng.below(2)).map(|m| format!("m{}", m % 3));
    let mut im = ImplDecl {
        generics: generics(&seen),
        iface,
        for_type,
        methods: if own {
            methods.map(|m| empty_func(&m, Vec::new())).collect()
        } else {
            Vec::new()
        },
    };
    // лишний параметр — ошибка E0207, но изредка: иначе она заслонила бы остальное
    if !rng.chance(3) {
        let used = head(&im);
        im.generics.retain(|g| {
            let (Generic::Type { name, .. } | Generic::Reqs { name, .. }) = g;
            used.iter().any(|a| occurs(name, a))
        });
    }
    im
}

/// Искомое для заголовка: переменные заменены известными типами и параметрами вызывающей.
fn sought(rng: &mut Rng, head: &[GenArg], caller: &Seen) -> Vec<GenArg> {
    let mut s = Subst::new();
    let mut names = Vec::new();
    head.iter().for_each(|a| all_vars(a, &mut names));
    for (name, is_type) in names {
        s.entry(name).or_insert_with(|| match is_type {
            true => GenArg::Type(random_type(rng, caller, 1)),
            false => GenArg::Reqs(random_set(rng, caller)),
        });
    }
    let mut out: Vec<GenArg> = head.iter().map(|a| apply(a, &s)).collect();
    if rng.chance(50) {
        let k = rng.below(out.len());
        out[k] = vary(rng, &out[k], caller, 30);
    }
    out
}

fn all_vars(a: &GenArg, out: &mut Vec<(String, bool)>) {
    if let Some(v) = var(a) {
        out.push((v.to_string(), matches!(a, GenArg::Type(_))));
    }
    if let GenArg::Type(t) = a {
        parts(t).iter().for_each(|p| all_vars(p, out));
    }
}

/// Функция, которая требует интерфейс, и вызов её для искомого — из теста или обобщённой функции.
fn question(iface: &str, sought: &[GenArg], caller: &Seen) -> Vec<Decl> {
    let need = Generic::Type {
        name: "N".to_string(),
        bounds: vec![Bound {
            iface: IfaceRef {
                name: iface.to_string(),
                args: sought[1..].to_vec(),
            },
            uses: None,
        }],
    };
    let mut gs = generics(caller);
    let callers: Vec<GenArg> = gs
        .iter()
        .map(|g| match g {
            Generic::Type { name, .. } => GenArg::Type(Type::Param(name.clone())),
            Generic::Reqs { name, .. } => GenArg::Reqs(vec![Req::Var(name.clone())]),
        })
        .collect();
    let call = |name: &str, args: Vec<GenArg>| Block {
        stmts: vec![Stmt::Call {
            callee: Callee::Func {
                name: name.to_string(),
                args,
            },
            args: Vec::new(),
            awaited: false,
        }],
    };
    let mut asks = empty_func("asks", gs.clone());
    asks.body = call("need", [callers, vec![sought[0].clone()]].concat());
    gs.push(need);
    let known = |g: &Generic| match g {
        Generic::Type { .. } => GenArg::Type(Type::Scalar(Scalar::Bool)),
        Generic::Reqs { .. } => GenArg::Reqs(vec![Req::Name("net".to_string())]),
    };
    let args = asks.generics.iter().map(known).collect();
    vec![
        Decl::Func(empty_func("need", gs)),
        Decl::Func(asks),
        Decl::Test(Test {
            name: "t".to_string(),
            body: call("asks", args),
        }),
    ]
}

// ───────── сверка ─────────

#[derive(Debug, Default)]
struct Tally {
    unused: usize,
    overlaps: usize,
    methods: usize,
    found: usize,
    missing: usize,
}

fn setting(name: &str, default: u64) -> u64 {
    let value = std::env::var(name).ok();
    value.and_then(|v| v.parse().ok()).unwrap_or(default)
}

#[test]
fn heads_agree_with_the_naive_model() {
    let (n, seed) = (setting("HEADS_N", 150), setting("HEADS_SEED", 1));
    let types = parse(TYPES).expect("объявления читаются");
    let mut tally = Tally::default();
    for k in 0..n {
        let mut rng = Rng((seed << 32) + k * 2 + 1);
        (0..8).for_each(|_| {
            rng.below(2);
        });
        grow(&mut rng, &types, &mut tally);
    }
    println!("{:?}", tally);
    let all = [
        tally.unused,
        tally.overlaps,
        tally.methods,
        tally.found,
        tally.missing,
    ];
    assert!(all.iter().all(|c| *c > 0), "{:?}", tally);
}

fn grow(rng: &mut Rng, types: &Module, tally: &mut Tally) {
    let mut impls: Vec<ImplDecl> = Vec::new();
    let module = |impls: &[ImplDecl], more: Vec<Decl>| {
        let mut m = types.clone();
        m.decls.extend(impls.iter().cloned().map(Decl::Impl));
        m.decls.extend(more);
        m
    };
    for k in 0..2 + rng.below(9) {
        let im = random_impl(rng, k, &impls);
        let m = module(&impls, vec![Decl::Impl(im.clone())]);
        match (verdict(&impls, &im), verify(&m)) {
            (None, Ok(())) => impls.push(im),
            (Some((code, words)), Err(e))
                if e.message.contains(code) && e.message.contains(&words) =>
            {
                match code {
                    "E0207" => tally.unused += 1,
                    "E0119" => tally.overlaps += 1,
                    _ => tally.methods += 1,
                }
            }
            (model, other) => panic!("модель: {:?}\nпроверщик: {:?}\n{}", model, other, print(&m)),
        }
    }
    for _ in 0..4 {
        let caller = match rng.below(2) {
            0 => Seen::default(),
            _ => Seen {
                types: vec!["U".to_string()],
                sets: vec!["G".to_string()],
                me: false,
            },
        };
        let asked: Vec<&ImplDecl> = impls.iter().filter(|im| im.iface.is_some()).collect();
        if asked.is_empty() {
            return;
        }
        let im = *rng.pick(&asked);
        let sought = sought(rng, &head(im), &caller);
        let fits = |other: &&&ImplDecl| {
            let mut s = Subst::new();
            iface(other) == iface(im)
                && head(other)
                    .iter()
                    .zip(&sought)
                    .all(|(a, b)| unify(a, b, &mut s))
        };
        let found = asked.iter().filter(fits).count();
        let m = module(
            &impls,
            question(iface(im).unwrap_or_default(), &sought, &caller),
        );
        assert!(found < 2, "заголовки пересекаются\n{}", print(&m));
        let stop = interp::run_tests(&m, Limits::default()).expect("исполняется")[0]
            .stop
            .clone();
        match (found, verify(&m)) {
            (1, Ok(())) => {
                assert_eq!(stop, None, "{}", print(&m));
                tally.found += 1;
            }
            (0, Err(e)) if e.message.contains("(E0277)") && e.at.contains("asks") => {
                // у известных аргументов вызывающей ответ бывает другим: `U = bool`
                if caller.types.is_empty() {
                    assert!(matches!(stop, Some(Stop::InvalidIr(_))), "{}", print(&m));
                }
                tally.missing += 1;
            }
            (found, other) => panic!("модель: {}\nпроверщик: {:?}\n{}", found, other, print(&m)),
        }
    }
}
