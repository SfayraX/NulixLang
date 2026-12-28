//! Требования обобщённого кода: символическая проверка против раскрытия всех аргументов.
//!
//! Проверщик проверяет обобщённую функцию один раз — для всех типов и наборов требований, которые
//! допускают её ограничения (`spec/core-interfaces.md`, раздел 5). Интерпретатор требований не
//! смотрит, а в Rust их нет, поэтому здесь свой оракул — модель. Она написана отдельно от
//! проверщика и ничего не выводит символически: берёт каждую функцию и каждый метод принятого
//! модуля, подставляет вместо параметров все известные ей типы и наборы, раскрывает требования до
//! служб и свойств и обходит всё, что оттуда вызывается. У каждого вызова:
//!   * требования вызываемого есть у вызывающего (7.13) и не встречают запретов (7.19);
//!   * вызов с приостановкой помечен `await` (12.72), а метод языкового интерфейса не
//!     приостанавливается;
//!   * ограничения параметров выполнены — и границы требований у них, — а запреты переменных не
//!     нарушены.
//!
//! Проверщик принял модуль, а модель нашла нарушение — дыра.
//!
//! Модули растут случайно: к принятому добавляется реализация, интерфейс или функция. Чего не
//! хватает новой функции, подсказывает сам отказ проверщика — недостающее требование, `await` или
//! граница ограничения дописывается, поэтому тела получаются содержательными. Принятый модуль
//! потом портится по одному пункту: требование, запрет, пункт границы, она сама или `await` убраны
//! или добавлены.
//!
//! Переменные окружения: REQ_N — сколько модулей (по умолчанию 12), REQ_SEED — зерно.

use nulixc::ir::*;
use nulixc::ir_text::{self, parse};
use nulixc::verify::verify;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};

// ───────── модель ─────────

/// Требования без переменных и методов: имена служб и свойств.
type Reqs = BTreeSet<String>;

const CRASH: &str = "crash";
const SUSPEND: &str = "suspend";

/// Аргументы параметров, все — без параметров внутри.
#[derive(Clone, Default)]
struct Env {
    args: HashMap<String, GenArg>,
    this: Option<Type>,
}

struct Model<'m> {
    modules: [&'m Module; 2],
    /// Что ищется сейчас: вопрос, который требует сам себя, ответа не имеет.
    asked: RefCell<HashSet<String>>,
}

/// Функция или метод с аргументами.
#[derive(Clone)]
struct Instance<'m> {
    f: &'m Func,
    env: Env,
    what: String,
}

/// Вызываемое: его требования и тела, которые исполнятся.
struct Called<'m> {
    uses: Reqs,
    bodies: Vec<Instance<'m>>,
    /// Почему такой вызов не годится ни при каких требованиях.
    wrong: Option<String>,
    lang: bool,
}

fn name_of(g: &Generic) -> &str {
    match g {
        Generic::Type { name, .. } | Generic::Reqs { name, .. } => name,
    }
}

fn is_std(name: &str) -> bool {
    name.starts_with("std.")
}

impl<'m> Model<'m> {
    fn decls(&self) -> impl Iterator<Item = &'m Decl> + '_ {
        self.modules.iter().flat_map(|m| m.decls.iter())
    }

    fn generics_of(&self, name: &str) -> &'m [Generic] {
        let found = self.decls().find_map(|d| match d {
            Decl::Struct(s) if s.name == name => Some(&s.generics[..]),
            Decl::Enum(e) if e.name == name => Some(&e.generics[..]),
            _ => None,
        });
        found.unwrap_or_else(|| panic!("нет типа {}", name))
    }

    fn iface(&self, name: &str) -> &'m InterfaceDecl {
        let found = self.decls().find_map(|d| match d {
            Decl::Interface(i) if i.name == name => Some(i),
            _ => None,
        });
        found.unwrap_or_else(|| panic!("нет интерфейса {}", name))
    }

    fn func(&self, name: &str) -> &'m Func {
        let found = self.decls().find_map(|d| match d {
            Decl::Func(f) if f.name == name => Some(f),
            _ => None,
        });
        found.unwrap_or_else(|| panic!("нет функции {}", name))
    }

    // ── подстановка ──

    fn ty(&self, t: &Type, env: &Env) -> Type {
        match t {
            Type::Param(n) => match env.args.get(n) {
                Some(GenArg::Type(t)) => t.clone(),
                _ => panic!("нет аргумента {}", n),
            },
            Type::SelfType => env.this.clone().expect("Self известен"),
            Type::Tuple(ts) => Type::Tuple(ts.iter().map(|t| self.ty(t, env)).collect()),
            Type::Array(t, n) => Type::Array(Box::new(self.ty(t, env)), *n),
            Type::Named(n, args) => Type::Named(n.clone(), self.args(args, env)),
            t => t.clone(),
        }
    }

    fn args(&self, args: &[GenArg], env: &Env) -> Vec<GenArg> {
        let one = |a: &GenArg| match a {
            GenArg::Type(t) => GenArg::Type(self.ty(t, env)),
            GenArg::Reqs(r) => GenArg::Reqs(self.set(&self.reqs(r, env))),
        };
        args.iter().map(one).collect()
    }

    fn iref(&self, i: &IfaceRef, env: &Env) -> IfaceRef {
        IfaceRef {
            name: i.name.clone(),
            args: self.args(&i.args, env),
        }
    }

    /// Набор как аргумент — по порядку имён: одинаковые наборы записаны одинаково.
    fn set(&self, r: &Reqs) -> Vec<Req> {
        let one = |n: &String| match n.as_str() {
            CRASH => Req::Crash,
            n => Req::Name(n.to_string()),
        };
        r.iter().map(one).collect()
    }

    /// Требования, раскрытые до служб и свойств: методы могут требовать друг друга по кругу,
    /// поэтому это всё достижимое.
    fn reqs(&self, items: &[Req], env: &Env) -> Reqs {
        let mut out = Reqs::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut work: Vec<(Req, Env)> = items.iter().map(|q| (q.clone(), env.clone())).collect();
        while let Some((q, env)) = work.pop() {
            match q {
                Req::Crash => {
                    out.insert(CRASH.to_string());
                }
                Req::Name(n) => {
                    out.insert(n);
                }
                Req::Var(v) => match env.args.get(&v) {
                    Some(GenArg::Reqs(r)) => {
                        work.extend(r.iter().map(|q| (q.clone(), Env::default())))
                    }
                    _ => panic!("нет аргумента {}", v),
                },
                Req::Method { ty, iface, method } => {
                    let (t, i) = (self.ty(&ty, &env), self.iref(&iface, &env));
                    let key = format!("{} {} {}", show(&t), show_iface(&i), method);
                    if seen.insert(key) {
                        for (f, env) in self.methods(&t, &i, &method, &[]).unwrap_or_default() {
                            work.extend(f.uses.iter().map(|q| (q.clone(), env.clone())));
                        }
                    }
                }
            }
        }
        out
    }

    // ── реализации ──

    fn matches(&self, pat: &GenArg, a: &GenArg, own: &[Generic], env: &mut Env) -> bool {
        let is_own = |n: &str| own.iter().any(|g| name_of(g) == n);
        let var = match pat {
            GenArg::Type(Type::Param(n)) if is_own(n) => Some(n),
            GenArg::Reqs(r) => match &r[..] {
                [Req::Var(n)] if is_own(n) => Some(n),
                _ => None,
            },
            _ => None,
        };
        if let Some(n) = var {
            return match env.args.get(n) {
                Some(old) => old == a,
                None => {
                    env.args.insert(n.clone(), a.clone());
                    true
                }
            };
        }
        let of = |t: &Type| GenArg::Type(t.clone());
        match (pat, a) {
            (GenArg::Reqs(r), GenArg::Reqs(_)) => {
                GenArg::Reqs(self.set(&self.reqs(r, &Env::default()))) == *a
            }
            (GenArg::Type(p), GenArg::Type(t)) => match (p, t) {
                (Type::SelfType, t) => env.this.as_ref() == Some(t),
                (Type::Tuple(ps), Type::Tuple(ts)) => {
                    ps.len() == ts.len()
                        && ps
                            .iter()
                            .zip(ts)
                            .all(|(p, t)| self.matches(&of(p), &of(t), own, env))
                }
                (Type::Array(p, n), Type::Array(t, m)) => {
                    n == m && self.matches(&of(p), &of(t), own, env)
                }
                (Type::Named(p, ps), Type::Named(t, ts)) => {
                    p == t && ps.iter().zip(ts).all(|(p, t)| self.matches(p, t, own, env))
                }
                (p, t) => p == t,
            },
            _ => false,
        }
    }

    fn find_impl(&self, t: &Type, i: &IfaceRef) -> Option<(&'m ImplDecl, Env)> {
        self.decls().find_map(|d| {
            let Decl::Impl(im) = d else {
                return None;
            };
            let head = im.iface.as_ref().filter(|h| h.name == i.name)?;
            let mut env = Env::default();
            let whole = GenArg::Type(t.clone());
            let own = &im.generics;
            if !self.matches(&GenArg::Type(im.for_type.clone()), &whole, own, &mut env) {
                return None;
            }
            env.this = Some(t.clone());
            let mut args = head.args.iter().zip(&i.args);
            let fits = args.all(|(p, a)| self.matches(p, a, own, &mut env));
            (fits && self.unmet(own, &env).is_none()).then_some((im, env))
        })
    }

    /// Реализует ли тип интерфейс. Модуль, где на такой вопрос нет ответа, проверщик отвергает, а
    /// модель спрашивает и о том, чего в модуле нет: тогда — не реализует.
    fn implements(&self, t: &Type, i: &IfaceRef) -> bool {
        let question = format!("{}: {}", show(t), show_iface(i));
        if !self.asked.borrow_mut().insert(question.clone()) {
            return false;
        }
        let yes = self.answer(t, i);
        self.asked.borrow_mut().remove(&question);
        yes
    }

    fn answer(&self, t: &Type, i: &IfaceRef) -> bool {
        let by_parts = matches!(i.name.as_str(), "std.Copy" | "std.Eq" | "std.Ord");
        match t {
            Type::Tuple(ts) if by_parts => ts.iter().all(|t| self.implements(t, i)),
            Type::Array(t, _) if by_parts => self.implements(t, i),
            Type::Scalar(_) | Type::Unit if i.name == "std.Copy" => true,
            t => self.find_impl(t, i).is_some(),
        }
    }

    /// Невыполненное ограничение параметра или нарушенный запрет переменной.
    fn unmet(&self, generics: &[Generic], env: &Env) -> Option<String> {
        generics
            .iter()
            .find_map(|g| match (g, env.args.get(name_of(g))) {
                (Generic::Type { name, bounds }, Some(GenArg::Type(t))) => bounds
                    .iter()
                    .find_map(|b| Some(format!("{}: {}", name, self.fails(b, t, env)?))),
                (Generic::Reqs { name, without }, Some(GenArg::Reqs(r))) => {
                    let (set, without) = (self.reqs(r, env), self.reqs(without, env));
                    let both = set.intersection(&without).next()?;
                    Some(format!("{}: {} под запретом", name, both))
                }
                _ => panic!("параметр {} без аргумента", name_of(g)),
            })
    }

    /// Чем тип не подходит к ограничению: не реализует интерфейс или его методам нужно больше,
    /// чем в границе.
    fn fails(&self, b: &Bound, t: &Type, env: &Env) -> Option<String> {
        let i = self.iref(&b.iface, env);
        if !self.implements(t, &i) {
            return Some(format!("{} у {}", i.name, show(t)));
        }
        let allowed = self.reqs(b.uses.as_ref()?, env);
        self.iface(&i.name).methods.iter().find_map(|m| {
            let method = Req::Method {
                ty: t.clone(),
                iface: i.clone(),
                method: m.func.name.clone(),
            };
            let uses = self.reqs(&[method], &Env::default());
            let q = uses.difference(&allowed).next()?;
            Some(format!("{} у {} требует {}", i.name, show(t), q))
        })
    }

    /// Правильно ли записан тип: ограничения и запреты его параметров выполнены на любой глубине.
    fn well_formed(&self, t: &Type) -> bool {
        match t {
            Type::Tuple(ts) => ts.iter().all(|t| self.well_formed(t)),
            Type::Array(t, _) => self.well_formed(t),
            Type::Named(n, args) => {
                let generics = self.generics_of(n);
                let parts = |a: &GenArg| match a {
                    GenArg::Type(t) => self.well_formed(t),
                    GenArg::Reqs(_) => true,
                };
                args.iter().all(parts)
                    && self
                        .unmet(generics, &bind(generics, args, Env::default()))
                        .is_none()
            }
            _ => true,
        }
    }

    /// Методы, которые исполнит `(t as i).method`: у кортежа и массива — у каждого элемента.
    /// `None` — тип интерфейса не реализует.
    fn methods(
        &self,
        t: &Type,
        i: &IfaceRef,
        method: &str,
        args: &[GenArg],
    ) -> Option<Vec<(&'m Func, Env)>> {
        let parts: Vec<&Type> = match t {
            Type::Tuple(ts) if is_std(&i.name) => ts.iter().collect(),
            Type::Array(t, _) if is_std(&i.name) => vec![t],
            _ => {
                let (im, env) = self.find_impl(t, i)?;
                if let Some(f) = im.methods.iter().find(|f| f.name == method) {
                    return Some(vec![(f, bind(&f.generics, args, env))]);
                }
                let decl = self.iface(&i.name);
                let env = Env {
                    this: Some(t.clone()),
                    ..bind(&decl.generics, &i.args, Env::default())
                };
                let mut found = decl.methods.iter().map(|m| &m.func);
                let f = found.find(|f| f.name == method)?;
                return Some(vec![(f, bind(&f.generics, args, env))]);
            }
        };
        let mut out = Vec::new();
        for t in parts {
            out.extend(self.methods(t, i, method, args)?);
        }
        Some(out)
    }

    // ── обход ──

    fn called(&self, callee: &Callee, env: &Env) -> Called<'m> {
        let text = show_callee(callee);
        let mut found = Vec::new();
        let mut without = Reqs::new();
        let mut wrong = None;
        let mut lang = false;
        match callee {
            Callee::Func { name, args } => {
                let f = self.func(name);
                found.push((f, bind(&f.generics, &self.args(args, env), Env::default())));
            }
            Callee::Inherent { ty, method, args } => {
                let t = self.ty(ty, env);
                let own = self.decls().find_map(|d| {
                    let Decl::Impl(im) = d else {
                        return None;
                    };
                    let f = im.methods.iter().find(|f| f.name == *method)?;
                    let mut env = Env::default();
                    let head = GenArg::Type(im.for_type.clone());
                    let whole = GenArg::Type(t.clone());
                    if im.iface.is_some() || !self.matches(&head, &whole, &im.generics, &mut env) {
                        return None;
                    }
                    env.this = Some(t.clone());
                    Some((f, env))
                });
                match own {
                    Some((f, own)) => {
                        found.push((f, bind(&f.generics, &self.args(args, env), own)))
                    }
                    None => wrong = Some("нет собственного метода".to_string()),
                }
            }
            Callee::Iface {
                ty,
                iface,
                method,
                args,
            } => {
                let (t, i, args) = (
                    self.ty(ty, env),
                    self.iref(iface, env),
                    self.args(args, env),
                );
                let decl = self.iface(&i.name);
                lang = is_std(&i.name);
                let env = Env {
                    this: Some(t.clone()),
                    ..bind(&decl.generics, &i.args, Env::default())
                };
                let mut all = decl.methods.iter().map(|m| &m.func);
                let theirs = all.find(|f| f.name == *method).expect("метод есть");
                // запреты метода интерфейса держатся у любой реализации
                without = self.reqs(&theirs.without, &bind(&theirs.generics, &args, env));
                match self.methods(&t, &i, method, &args) {
                    Some(methods) => found = methods,
                    None => wrong = Some(format!("{} не реализует {}", show(&t), i.name)),
                }
            }
        }
        // запрет — у своего метода: элементы кортежа сравнивают разные, и у каждого он свой
        let mut uses = Reqs::new();
        for (f, env) in &found {
            let own = self.reqs(&f.uses, env);
            let banned = &self.reqs(&f.without, env) | &without;
            wrong = wrong.or_else(|| self.unmet(&f.generics, env)).or_else(|| {
                let both = own.intersection(&banned).next()?;
                Some(format!("требование {} под запретом", both))
            });
            uses.extend(own);
        }
        let instance = |(f, env): (&'m Func, Env)| Instance {
            f,
            what: format!("{} в {}", f.name, text),
            env,
        };
        Called {
            uses,
            bodies: found.into_iter().map(instance).collect(),
            wrong,
            lang,
        }
    }

    /// Обходит тело: `own` — требования его функции, `None` — у теста. Встреченные вызываемые —
    /// в `next`.
    fn walk(
        &self,
        b: &Block,
        env: &Env,
        own: Option<&Reqs>,
        next: &mut Vec<Instance<'m>>,
    ) -> Result<(), String> {
        for s in &b.stmts {
            let call = match s {
                Stmt::Call {
                    callee, awaited, ..
                }
                | Stmt::Define {
                    value:
                        Rhs::Call {
                            callee, awaited, ..
                        },
                    ..
                }
                | Stmt::Assign {
                    value:
                        Rhs::Call {
                            callee, awaited, ..
                        },
                    ..
                } => Some((callee, *awaited)),
                Stmt::If {
                    then, otherwise, ..
                } => {
                    self.walk(then, env, own, next)?;
                    self.walk(otherwise, env, own, next)?;
                    None
                }
                Stmt::Loop { body, .. } => {
                    self.walk(body, env, own, next)?;
                    None
                }
                Stmt::Crash(_) if own.is_some_and(|o| !o.contains(CRASH)) => {
                    return Err("авария без crash в требованиях".to_string())
                }
                _ => None,
            };
            let Some((callee, awaited)) = call else {
                continue;
            };
            let c = self.called(callee, env);
            let text = show_callee(callee);
            if let Some(wrong) = c.wrong {
                return Err(format!("{}: {}", text, wrong));
            }
            if let Some(q) = own.and_then(|own| c.uses.difference(own).next()) {
                return Err(format!("{} требует {}, а у вызывающей его нет", text, q));
            }
            if c.uses.contains(SUSPEND) && (!awaited || c.lang) {
                return Err(format!("{} приостанавливается без await", text));
            }
            next.extend(c.bodies);
        }
        Ok(())
    }

    /// Всё, что исполнится, если начать с `root`: первая находка — с путём к ней.
    fn check(&self, root: Instance<'m>, seen: &mut HashSet<String>) -> Result<(), String> {
        let mut work = vec![root];
        while let Some(i) = work.pop() {
            let mut key: Vec<String> = i
                .env
                .args
                .iter()
                .map(|(n, a)| format!("{}={}", n, arg(a)))
                .collect();
            key.sort();
            let this = i.env.this.as_ref().map(show).unwrap_or_default();
            let key = format!("{:p} {} {}", i.f, this, key.join(" "));
            // полиморфной рекурсии хватает нескольких уровней
            if key.len() > 400 || !seen.insert(key.clone()) {
                continue;
            }
            let own = self.reqs(&i.f.uses, &i.env);
            let mut next = Vec::new();
            self.walk(&i.f.body, &i.env, Some(&own), &mut next)
                .map_err(|e| format!("{} [{}]: {}", i.what, key, e))?;
            work.extend(next);
        }
        Ok(())
    }

    /// Аргументы параметров `generics` из известных типов и наборов: все сочетания, но не больше
    /// `most`, — кроме тех, что нарушают ограничения.
    fn choices(&self, generics: &[Generic], from: Env, pool: &Pool, most: usize) -> Vec<Env> {
        let mut out = vec![from];
        for g in generics {
            let all: Vec<GenArg> = match g {
                Generic::Type { .. } => pool.types.iter().cloned().map(GenArg::Type).collect(),
                Generic::Reqs { .. } => pool.sets.iter().cloned().map(GenArg::Reqs).collect(),
            };
            let mut next = Vec::new();
            for env in &out {
                for a in &all {
                    let mut env = env.clone();
                    env.args.insert(name_of(g).to_string(), a.clone());
                    next.push(env);
                }
            }
            // прореживание — ровное, чтобы остались разные сочетания
            let step = next.len().div_ceil(most).max(1);
            out = next.into_iter().step_by(step).collect();
        }
        out.retain(|env| self.unmet(generics, env).is_none());
        out
    }

    /// Проверяет все функции, методы и тесты программы при всех аргументах из `pool`. Итог —
    /// сколько тел проверено, или первое нарушение.
    fn all(&self, pool: &Pool, most: usize) -> Result<usize, String> {
        let mut seen = HashSet::new();
        for d in &self.modules[1].decls {
            let mut roots: Vec<(&'m Func, Env)> = Vec::new();
            match d {
                Decl::Func(f) => roots.push((f, Env::default())),
                Decl::Impl(im) => {
                    for mut env in self.choices(&im.generics, Env::default(), pool, most) {
                        let t = self.ty(&im.for_type, &env);
                        if self.well_formed(&t) {
                            env.this = Some(t);
                            roots.extend(im.methods.iter().map(|f| (f, env.clone())));
                        }
                    }
                }
                Decl::Interface(i) => {
                    for t in &pool.types {
                        let from = Env {
                            this: Some(t.clone()),
                            ..Env::default()
                        };
                        for env in self.choices(&i.generics, from, pool, most) {
                            let args = i.generics.iter().map(|g| env.args[name_of(g)].clone());
                            let own = IfaceRef {
                                name: i.name.clone(),
                                args: args.collect(),
                            };
                            if self.implements(t, &own) {
                                let bodies = i.methods.iter().filter(|m| m.default);
                                roots.extend(bodies.map(|m| (&m.func, env.clone())));
                            }
                        }
                    }
                }
                Decl::Test(t) => {
                    let mut next = Vec::new();
                    self.walk(&t.body, &Env::default(), None, &mut next)
                        .map_err(|e| format!("тест: {}", e))?;
                    for i in next {
                        self.check(i, &mut seen)?;
                    }
                }
                Decl::Struct(_) | Decl::Enum(_) => {}
            }
            for (f, env) in roots {
                for env in self.choices(&f.generics, env, pool, most) {
                    // требование под запретом самой функции не пропустит тот, кто её зовёт
                    let (uses, without) = (self.reqs(&f.uses, &env), self.reqs(&f.without, &env));
                    if uses.is_disjoint(&without) {
                        let what = f.name.clone();
                        self.check(Instance { f, env, what }, &mut seen)?;
                    }
                }
            }
        }
        Ok(seen.len())
    }
}

// ───────── запись для сообщений и ключей ─────────

fn show(t: &Type) -> String {
    match t {
        Type::Tuple(ts) => format!("({})", ts.iter().map(show).collect::<Vec<_>>().join(", ")),
        Type::Array(t, n) => format!("Array[{}, {}]", show(t), n),
        Type::Named(n, args) => format!("{}{}", n, show_args(args)),
        Type::Param(n) => n.clone(),
        t => format!("{:?}", t),
    }
}

fn arg(a: &GenArg) -> String {
    match a {
        GenArg::Type(t) => show(t),
        GenArg::Reqs(r) => format!(
            "uses ({})",
            r.iter().map(show_req).collect::<Vec<_>>().join(", ")
        ),
    }
}

fn show_args(args: &[GenArg]) -> String {
    match args {
        [] => String::new(),
        args => format!("[{}]", args.iter().map(arg).collect::<Vec<_>>().join(", ")),
    }
}

fn show_iface(i: &IfaceRef) -> String {
    format!("{}{}", i.name, show_args(&i.args))
}

fn show_req(q: &Req) -> String {
    match q {
        Req::Crash => CRASH.to_string(),
        Req::Name(n) | Req::Var(n) => n.clone(),
        Req::Method { ty, iface, method } => {
            format!("({} as {}).{}", show(ty), show_iface(iface), method)
        }
    }
}

fn show_callee(c: &Callee) -> String {
    match c {
        Callee::Func { name, args } => format!("{}{}", name, show_args(args)),
        Callee::Inherent { ty, method, args } => {
            format!("({}).{}{}", show(ty), method, show_args(args))
        }
        Callee::Iface {
            ty,
            iface,
            method,
            args,
        } => format!(
            "({} as {}).{}{}",
            show(ty),
            show_iface(iface),
            method,
            show_args(args)
        ),
    }
}

fn bind(generics: &[Generic], args: &[GenArg], mut env: Env) -> Env {
    for (g, a) in generics.iter().zip(args) {
        env.args.insert(name_of(g).to_string(), a.clone());
    }
    env
}

/// Чем заменяются параметры.
struct Pool {
    types: Vec<Type>,
    sets: Vec<Vec<Req>>,
}

/// Находка модели в модуле; `Ok` — сколько тел проверено.
fn model(m: &Module) -> Result<usize, String> {
    let model = Model {
        modules: [ir_text::prelude().expect("прелюдия читается"), m],
        asked: RefCell::default(),
    };
    let probe = "ir 1\n\nfunc probe(a: i64, b: P0, c: P1, d: W[P0], e: W[P1], f: R[uses ()], g: R[uses (a)], h: R[uses (suspend)], i: R[uses (b, crash)], j: (P0, i64), k: Q[uses (b)], l: W[R[uses (a)]]) { }\n";
    let probe = parse(probe).expect("пробные типы читаются");
    let Decl::Func(f) = &probe.decls[0] else {
        panic!("пробные типы — в функции")
    };
    let types = f.params.iter().map(|p| model.ty(&p.ty, &Env::default()));
    let sets = [
        "",
        "a",
        "b",
        "crash",
        "suspend",
        "a b",
        "a suspend",
        "b crash",
    ];
    let set = |s: &str| -> Reqs { s.split_whitespace().map(str::to_string).collect() };
    let pool = Pool {
        types: types.filter(|t| model.well_formed(t)).collect(),
        sets: sets.iter().map(|s| model.set(&set(s))).collect(),
    };
    model.all(&pool, 60)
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

    fn some(&mut self, all: &[&str], percent: usize) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for s in all {
            if self.chance(percent) {
                out.push(s.to_string());
            }
        }
        out
    }
}

/// Тело одной функции или метода и то, что стоит в её требованиях; остальное — в `head` и `tail`.
#[derive(Clone)]
struct Piece {
    head: String,
    uses: Vec<String>,
    without: Vec<String>,
    /// Инструкции — группами: группа стоит или уходит целиком.
    body: Vec<Vec<String>>,
    tail: String,
}

impl Piece {
    fn show(&self, wrap: &str) -> String {
        let list = |word: &str, items: &[String]| match items {
            [] => String::new(),
            items => format!(" {} ({})", word, items.join(", ")),
        };
        let f = format!(
            "{}{}{} {{\n  {}\n}}",
            self.head,
            list("uses", &self.uses),
            list("without", &self.without),
            self.body
                .iter()
                .flatten()
                .chain([&self.tail])
                .cloned()
                .collect::<Vec<_>>()
                .join("\n  ")
        );
        wrap.replace("{}", &f)
    }
}

const TYPES: &str = "ir 1

struct P0 { x: i64 }

struct P1 { x: i64 }

struct W[T] { x: T }

struct R[uses E] { x: i64 }

struct Q[uses E without (suspend)] { x: i64 }

func mk[T]() -> T {
  loop L0 [held:] { }
}
";

/// Метод интерфейса программы.
#[derive(Clone)]
struct Method {
    iface: String,
    name: String,
    /// Есть ли у интерфейса параметр типа.
    takes_type: bool,
    /// Запреты каждой переменной требований метода — как записаны.
    vars: Vec<String>,
}

/// Функция или собственный метод: имя и вид каждого параметра — тип или переменная. У метода —
/// ещё и тип, чей он: `W` или `R`.
#[derive(Clone)]
struct Callable {
    of: Option<&'static str>,
    name: String,
    kinds: Vec<bool>,
}

/// Что известно о сделанных объявлениях — чтобы звать их.
struct Made {
    text: String,
    calls: Vec<Callable>,
    methods: Vec<Method>,
    n: usize,
}

fn square(items: &[String]) -> String {
    match items {
        [] => String::new(),
        items => format!("[{}]", items.join(", ")),
    }
}

struct Scope {
    types: Vec<String>,
    vars: Vec<String>,
}

impl Made {
    fn fresh(&mut self, p: &str) -> String {
        self.n += 1;
        format!("{}{}", p, self.n)
    }

    fn set(&self, r: &mut Rng, s: &Scope) -> String {
        let mut all: Vec<&str> = vec!["a", "b", "crash"];
        if r.chance(25) {
            all.push("suspend");
        }
        let mut items = r.some(&all, 25);
        for v in &s.vars {
            if r.chance(45) {
                items.push(v.clone());
            }
        }
        format!("uses ({})", items.join(", "))
    }

    /// `std.Eq` — изредка с границей: службы, `crash`, переменные и методы других параметров.
    fn eq(&self, r: &mut Rng, s: &Scope) -> String {
        if !r.chance(40) {
            return "std.Eq".to_string();
        }
        let mut items = r.some(&["a", "b", "crash"], 35);
        items.extend(s.vars.iter().filter(|_| r.chance(25)).cloned());
        for t in s.types.iter().filter(|t| t.starts_with('T')) {
            if r.chance(15) {
                items.push(format!("({} as std.Eq).eq", t));
            }
        }
        format!("std.Eq uses ({})", items.join(", "))
    }

    fn ty(&self, r: &mut Rng, s: &Scope, depth: usize) -> String {
        if !s.types.is_empty() && r.chance(50) {
            return r.pick(&s.types).clone();
        }
        match r.below(if depth == 0 { 3 } else { 7 }) {
            0 => "i64".to_string(),
            1 => "P0".to_string(),
            2 => "P1".to_string(),
            3 => format!("W[{}]", self.ty(r, s, depth - 1)),
            4 => format!(
                "({}, {})",
                self.ty(r, s, depth - 1),
                self.ty(r, s, depth - 1)
            ),
            5 => format!("Q[{}]", self.set(r, s)),
            _ => format!("R[{}]", self.set(r, s)),
        }
    }

    /// Параметры обобщения: текст и область.
    fn params(&mut self, r: &mut Rng, most: usize, outer: &Scope) -> (String, Scope, Vec<bool>) {
        let mut scope = Scope {
            types: outer.types.clone(),
            vars: outer.vars.clone(),
        };
        let (mut text, mut kinds) = (Vec::new(), Vec::new());
        for _ in 0..r.below(most + 1) {
            if r.chance(50) {
                let name = self.fresh("T");
                let mut bounds = Vec::new();
                if r.chance(70) {
                    bounds.push(self.eq(r, &scope));
                }
                if !self.methods.is_empty() && r.chance(60) {
                    let m = r.pick(&self.methods).clone();
                    bounds.push(self.evidence(r, &m));
                }
                text.push(match &bounds[..] {
                    [] => name.clone(),
                    b => format!("{}: {}", name, b.join(" and ")),
                });
                scope.types.push(name);
                kinds.push(true);
            } else {
                let name = self.fresh("E");
                let without = r.some(&["a", "b", "crash", "suspend"], 25);
                text.push(match &without[..] {
                    [] => format!("uses {}", name),
                    w => format!("uses {} without ({})", name, w.join(", ")),
                });
                scope.vars.push(name);
                kinds.push(false);
            }
        }
        (square(&text), scope, kinds)
    }

    /// Интерфейс с аргументом: немного разных, чтобы ограничения и вызовы сходились.
    fn evidence(&self, r: &mut Rng, m: &Method) -> String {
        match m.takes_type {
            true => format!("{}[{}]", m.iface, r.pick(&["P0", "P0", "P1", "i64"])),
            false => m.iface.clone(),
        }
    }

    fn args(&self, r: &mut Rng, s: &Scope, kinds: &[bool]) -> String {
        let one = |t: &bool| if *t { self.ty(r, s, 1) } else { self.set(r, s) };
        square(&kinds.iter().map(one).collect::<Vec<_>>())
    }

    /// Инструкции одного случайного вызова.
    fn stmt(&mut self, r: &mut Rng, s: &Scope) -> Vec<String> {
        let v = self.fresh("v");
        let wait = if r.chance(20) { "await " } else { "" };
        if !self.calls.is_empty() && r.chance(45) {
            let c = r.pick(&self.calls).clone();
            let args = self.args(r, s, &c.kinds);
            let t = match c.of {
                None => return vec![format!("{}call {}{}()", wait, c.name, args)],
                Some("W") => format!("W[{}]", self.ty(r, s, 1)),
                Some(_) => format!("R[{}]", self.set(r, s)),
            };
            return vec![
                format!("{}: {} = call mk[{}]()", v, t, t),
                format!("{}call ({}).{}{}(borrow {})", wait, t, c.name, args, v),
                format!("drop {}", v),
            ];
        }
        let t = self.ty(r, s, 2);
        let make = format!("{}: {} = call mk[{}]()", v, t, t);
        let drop = format!("drop {}", v);
        if self.methods.is_empty() || r.chance(50) {
            let eq = format!(
                "{}t: bool = {}call ({} as std.Eq).eq(borrow {}, borrow {})",
                v, wait, t, v, v
            );
            return vec![make, eq, drop];
        }
        let m = r.pick(&self.methods).clone();
        let args = self.args(r, s, &vec![false; m.vars.len()]);
        let call = format!(
            "{}call ({} as {}).{}{}(borrow {})",
            wait,
            t,
            self.evidence(r, &m),
            m.name,
            args,
            v
        );
        vec![make, call, drop]
    }

    fn body(&mut self, r: &mut Rng, s: &Scope, most: usize) -> Vec<Vec<String>> {
        (0..r.below(most + 1)).map(|_| self.stmt(r, s)).collect()
    }
}

/// Новое объявление: его текст с `{}` на месте функции, сама функция и то, чем её потом зовут.
struct Proposal {
    wrap: String,
    piece: Piece,
    call: Option<Callable>,
    method: Option<Method>,
}

const ALL: [&str; 4] = ["a", "b", "crash", "suspend"];

/// Случайное объявление номер `step`. Модуль начинается с реализаций `Eq`: у известных типов,
/// чтобы ограничения чаще выполнялись, и случайных, — чтобы было что звать.
fn propose(made: &mut Made, r: &mut Rng, step: usize) -> Proposal {
    let nothing = Scope {
        types: Vec::new(),
        vars: Vec::new(),
    };
    // тип, для которого пишется реализация: из её параметра, если он есть
    let subject =
        |r: &mut Rng, s: &Scope, sets: &[&str], own: &[&str]| match (&s.types[..], &s.vars[..]) {
            ([t], _) => format!("W[{}]", t),
            (_, [e]) => format!("{}[uses ({})]", r.pick(sets), e),
            _ => r.pick(own).to_string(),
        };
    let plain = |wrap: String, piece: Piece| Proposal {
        wrap,
        piece,
        call: None,
        method: None,
    };
    if step < 3 && r.chance(80) {
        let (g, t) = [("", "P0"), ("", "P1"), ("[T: std.Eq]", "W[T]")][step];
        let mut uses = r.some(&ALL[..3], 30);
        let mut body = Vec::new();
        if step == 2 {
            uses.push("(T as std.Eq).eq".to_string());
            body.push(vec![
                "t: bool = call (T as std.Eq).eq(borrow self.x, borrow other.x)".to_string(),
            ]);
        }
        let piece = Piece {
            head: format!("func eq(self: {}, other: {}) -> bool", t, t),
            uses,
            without: Vec::new(),
            body,
            tail: "return const true".to_string(),
        };
        return plain(format!("impl{} std.Eq for {} {{\n{{}}\n}}", g, t), piece);
    }
    match if step < 8 { 0 } else { r.below(12) } {
        // реализация Eq
        0 | 1 => {
            let (g, mut scope, _) = made.params(r, 1, &nothing);
            let t = subject(r, &scope, &["R", "Q"], &["P0", "P1"]);
            scope.types.push(t.clone());
            let mut uses = r.some(&ALL[..3], 25);
            uses.extend(scope.vars.iter().filter(|_| r.chance(60)).cloned());
            let piece = Piece {
                head: format!("func eq(self: {}, other: {}) -> bool", t, t),
                uses,
                without: r.some(&ALL, 15),
                body: made.body(r, &scope, 1),
                tail: "return const true".to_string(),
            };
            plain(format!("impl{} std.Eq for {} {{\n{{}}\n}}", g, t), piece)
        }
        // интерфейс с одним методом; тело — у половины
        2 => {
            let (iface, name) = (made.fresh("I"), made.fresh("m"));
            let mut scope = Scope {
                types: vec!["Self".to_string()],
                vars: Vec::new(),
            };
            let takes_type = r.chance(40);
            let mut uses = r.some(&["a", "b", "suspend"], 35);
            let mut g = String::new();
            if takes_type {
                let x = made.fresh("X");
                g = format!("[{}: {}]", x, made.eq(r, &nothing));
                if r.chance(60) {
                    uses.push(format!("({} as std.Eq).eq", x));
                }
                scope.types.push(x);
            }
            let (mut mg, mut vars) = (Vec::new(), Vec::new());
            for _ in 0..r.below(2) {
                let e = made.fresh("E");
                let without = match &r.some(&ALL, 25)[..] {
                    [] => String::new(),
                    w => format!(" without ({})", w.join(", ")),
                };
                mg.push(format!("uses {}{}", e, without));
                vars.push(without);
                scope.vars.push(e);
            }
            uses.extend(scope.vars.iter().filter(|_| r.chance(80)).cloned());
            let mut piece = Piece {
                head: format!("func {}{}(self: Self)", name, square(&mg)),
                uses,
                without: r.some(&ALL, 20),
                body: Vec::new(),
                tail: "return".to_string(),
            };
            if r.chance(50) {
                piece.body = made.body(r, &scope, 2);
            } else {
                piece.tail = "БЕЗ ТЕЛА".to_string();
            }
            let sup = match r.below(5) {
                0 | 1 => format!(": {}", made.eq(r, &nothing)),
                2 if !made.methods.is_empty() => {
                    let m = r.pick(&made.methods).clone();
                    format!(": {}", made.evidence(r, &m))
                }
                _ => String::new(),
            };
            Proposal {
                wrap: format!("interface {}{}{} {{\n{{}}\n}}", iface, g, sup),
                piece,
                call: None,
                method: Some(Method {
                    iface,
                    name,
                    takes_type,
                    vars,
                }),
            }
        }
        // реализация интерфейса программы
        3..=5 if !made.methods.is_empty() => {
            let m = r.pick(&made.methods).clone();
            let (g, mut scope, _) = made.params(r, 1, &nothing);
            // изредка — для любого типа с этим ограничением
            let t = match &scope.types[..] {
                [t] if r.chance(20) => t.clone(),
                _ => subject(r, &scope, &["R"], &["P0", "P1", "i64"]),
            };
            scope.types.push(t.clone());
            let (mut mg, mut own) = (Vec::new(), Vec::new());
            for without in &m.vars {
                let f = made.fresh("F");
                mg.push(format!("uses {}{}", f, without));
                own.push(f);
            }
            scope.vars.extend(own.iter().cloned());
            let mut uses = r.some(&ALL, 20);
            uses.extend(own.iter().filter(|_| r.chance(60)).cloned());
            let piece = Piece {
                head: format!("func {}{}(self: {})", m.name, square(&mg), t),
                uses,
                without: r.some(&ALL, 10),
                body: made.body(r, &scope, 2),
                tail: "return".to_string(),
            };
            let iface = made.evidence(r, &m);
            plain(format!("impl{} {} for {} {{\n{{}}\n}}", g, iface, t), piece)
        }
        // собственный метод
        6 => {
            let (g, scope, _) = made.params(r, 1, &nothing);
            let t = subject(r, &scope, &["R"], &["W[P0]"]);
            let name = made.fresh("own");
            let (mg, scope, kinds) = made.params(r, 1, &scope);
            let mut uses = r.some(&ALL[..3], 15);
            uses.extend(scope.vars.iter().filter(|_| r.chance(40)).cloned());
            let piece = Piece {
                head: format!("func {}{}(self: {})", name, mg, t),
                uses,
                without: r.some(&ALL, 15),
                body: made.body(r, &scope, 2),
                tail: "return".to_string(),
            };
            Proposal {
                wrap: format!("impl{} {} {{\n{{}}\n}}", g, t),
                piece,
                call: Some(Callable {
                    of: Some(if t.starts_with('W') { "W" } else { "R" }),
                    name,
                    kinds,
                }),
                method: None,
            }
        }
        _ => {
            let name = made.fresh("fn");
            let (g, scope, kinds) = made.params(r, 3, &nothing);
            let mut uses = r.some(&ALL[..3], 15);
            uses.extend(scope.vars.iter().filter(|_| r.chance(40)).cloned());
            let mut without = r.some(&ALL, 15);
            for t in &scope.types {
                if r.chance(10) {
                    without.push(format!("({} as std.Eq).eq", t));
                }
            }
            let piece = Piece {
                head: format!("func {}{}()", name, g),
                uses,
                without,
                body: made.body(r, &scope, 3),
                tail: "return".to_string(),
            };
            Proposal {
                wrap: "{}".to_string(),
                piece,
                call: Some(Callable {
                    of: None,
                    name,
                    kinds,
                }),
                method: None,
            }
        }
    }
}

/// Текст модуля с новым объявлением.
fn with(made: &Made, wrap: &str, piece: &Piece) -> String {
    let mut text = piece.show(wrap);
    if piece.tail == "БЕЗ ТЕЛА" {
        text = text.replace(" {\n  БЕЗ ТЕЛА\n}", "");
    }
    format!("{}\n{}\n", made.text, text)
}

/// Дописывает то, на что жалуется отказ: требование, `await` или границу у ограничения параметра.
/// `false` — помочь нечем.
fn repair(wrap: &mut String, piece: &mut Piece, error: &str) -> bool {
    // методу параметра здесь нельзя требовать больше: это условие на его аргументы
    let limit = if let Some((_, rest)) = error.split_once(", а граница — uses (") {
        rest.rsplit_once(')').map(|(set, _)| set)
    } else if error.contains(" за границей интерфейса") {
        Some(CRASH)
    } else if error.contains(" встречает запрет crash") {
        Some("")
    } else {
        None
    };
    let asked = [" требует ", "требование "];
    let method = asked.iter().find_map(|w| error.split_once(w));
    let param = method.and_then(|(_, q)| q.strip_prefix('(')?.split_once(" as std.Eq).eq"));
    if let (Some(limit), Some((param, _))) = (limit, param) {
        let own = match param {
            "Self" => ": std.Eq".to_string(),
            param => format!("{}: std.Eq", param),
        };
        let limit = format!(" uses ({})", limit);
        for text in [&mut piece.head, wrap] {
            let Some(k) = text.find(&own).map(|k| k + own.len()) else {
                continue;
            };
            // границ у одного ограничения бывает несколько: выполнены должны быть все
            let more = match text[k..].starts_with(" uses") {
                true => format!("{} and std.Eq", limit),
                false => limit,
            };
            if text.contains(&more) {
                return false;
            }
            text.insert_str(k, &more);
            return true;
        }
        return false;
    }
    if let Some(rest) = error.strip_prefix("вызов ") {
        if let Some((call, _)) = rest.split_once(" без await") {
            let call = format!("call {}(", call);
            for s in piece.body.iter_mut().flatten() {
                if s.contains(&call) && !s.contains("await") {
                    *s = s.replace("call ", "await call ");
                    return true;
                }
            }
            return false;
        }
        if let Some((_, q)) = rest.split_once(" требует ") {
            if let Some((q, _)) = q.split_once(", а в требованиях функции этого нет")
            {
                piece.uses.push(q.to_string());
                return true;
            }
        }
    }
    false
}

/// Начало границы у ограничения.
const LIMIT: &str = "std.Eq uses (";

/// Убирает группу инструкций, на которую указывает отказ: остальное тело ещё может пригодиться.
fn cut(piece: &mut Piece, at: &str) -> bool {
    let Some((_, line)) = at.rsplit_once(" › ") else {
        return false;
    };
    let line: usize = line.parse().unwrap_or(0);
    let mut last = 0;
    let found = piece.body.iter().position(|group| {
        last += group.len();
        line <= last
    });
    found.map(|k| piece.body.remove(k)).is_some()
}

#[derive(Default, Debug)]
struct Tally {
    accepted: usize,
    rejected: usize,
    spoiled: usize,
    spoils_accepted: usize,
    bodies: usize,
    /// Сколько границ у ограничений — в принятых модулях — и сколько из них дописала починка.
    limits: usize,
    raised: usize,
}

fn holes(t: &mut Tally, text: &str) -> bool {
    let m = match parse(text) {
        Ok(m) => m,
        Err(e) => panic!("строка {}: {}\n{}", e.line, e.message, text),
    };
    let said = verify(&m);
    match (&said, said.is_ok().then(|| model(&m))) {
        (Ok(()), Some(Err(found))) => panic!("принят модуль с нарушением — {}\n{}", found, text),
        (Ok(()), Some(Ok(n))) => {
            t.bodies += n;
            true
        }
        _ => false,
    }
}

/// Порчи одного принятого модуля: пункт требований, запретов или границы и `await` убран или
/// добавлен, граница убрана.
fn spoils(text: &str, r: &mut Rng) -> Vec<String> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(k) = text[from..].find("await ") {
        let at = from + k;
        out.push(format!("{}{}", &text[..at], &text[at + 6..]));
        from = at + 6;
    }
    for word in ["uses (", "without ("] {
        let mut from = 0;
        while let Some(k) = text[from..].find(word) {
            let open = from + k + word.len();
            let mut level = 1;
            let mut cuts = vec![open];
            let mut end = open;
            for (j, c) in text[open..].char_indices() {
                match c {
                    '(' | '[' => level += 1,
                    ')' | ']' => level -= 1,
                    ',' if level == 1 => cuts.push(open + j),
                    _ => {}
                }
                if level == 0 {
                    end = open + j;
                    break;
                }
            }
            cuts.push(end);
            // граница ограничения — ещё и целиком
            let whole = from + k;
            if text[..whole].ends_with("std.Eq ") {
                out.push(format!("{}{}", &text[..whole - 1], &text[end + 1..]));
            }
            for w in cuts.windows(2) {
                let (a, b) = if w[0] == open && w[1] != end {
                    (w[0], w[1] + 2)
                } else {
                    (w[0], w[1])
                };
                if a < b {
                    out.push(format!("{}{}", &text[..a], &text[b..]).replace(" without ()", ""));
                }
            }
            let item = r.pick(&["a", "b", "crash", "suspend"]);
            if !text[open..end].contains(item) {
                let comma = if open == end { "" } else { ", " };
                out.push(format!("{}{}{}{}", &text[..end], comma, item, &text[end..]));
            }
            from = end;
        }
    }
    out
}

#[test]
fn requirements_hold_for_every_argument() {
    let env = |n: &str, d: u64| {
        std::env::var(n)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(d)
    };
    let (n, seed) = (env("REQ_N", 12), env("REQ_SEED", 1));
    let mut t = Tally::default();
    // отказы проверщика, где модель нарушений не нашла: проверщик строже — или модели не хватило
    // типов и наборов
    let mut stricter: HashMap<String, usize> = HashMap::new();
    for k in 0..n {
        let mut r = Rng((seed * 1_000_003 + k).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let mut made = Made {
            text: TYPES.to_string(),
            calls: Vec::new(),
            methods: Vec::new(),
            n: 0,
        };
        for step in 0..45 {
            let Proposal {
                mut wrap,
                mut piece,
                call,
                method,
            } = propose(&mut made, &mut r, step);
            let mut raised = 0;
            for _ in 0..16 {
                let text = with(&made, &wrap, &piece);
                if holes(&mut t, &text) {
                    t.accepted += 1;
                    t.raised += raised;
                    made.text = text.trim_end().to_string() + "\n";
                    made.calls.extend(call);
                    made.methods.extend(method);
                    break;
                }
                t.rejected += 1;
                let m = parse(&text).expect("читается");
                let e = verify(&m).expect_err("отвергнут");
                let limits = |w: &str, p: &Piece| (w.to_string() + &p.head).matches(LIMIT).count();
                let before = limits(&wrap, &piece);
                let repaired = repair(&mut wrap, &mut piece, &e.message);
                raised += limits(&wrap, &piece) - before;
                if !repaired {
                    // невыполненное ограничение и пересечение сверяет rustc (`cmp_rustc.py`)
                    let known = ["(E0", " и в запретах without"];
                    if !known.iter().any(|k| e.message.contains(k)) && model(&m).is_ok() {
                        let words = e.message.split(' ');
                        let word = |w: &str| {
                            if w.contains(|c: char| c.is_ascii_digit()) {
                                "…".to_string()
                            } else {
                                w.to_string()
                            }
                        };
                        let shape = words.map(word).collect::<Vec<_>>().join(" ");
                        *stricter.entry(shape).or_insert(0) += 1;
                    }
                    if !cut(&mut piece, &e.at) {
                        break;
                    }
                }
            }
        }
        t.limits += made.text.matches(LIMIT).count();
        for text in spoils(&made.text, &mut r) {
            if parse(&text).is_ok() {
                t.spoiled += 1;
                t.spoils_accepted += holes(&mut t, &text) as usize;
            }
        }
    }
    let mut stricter: Vec<(String, usize)> = stricter.into_iter().collect();
    stricter.sort_by_key(|(m, n)| (std::cmp::Reverse(*n), m.clone()));
    println!("{:?}", t);
    for (m, n) in stricter.iter().take(40) {
        println!("  строже {:4}  {}", n, m);
    }
    assert!(t.accepted as u64 >= 8 * n, "принято мало: {:?}", t);
    assert!(
        t.spoils_accepted > 0 && t.spoils_accepted < t.spoiled,
        "{:?}",
        t
    );
    assert!(t.limits as u64 >= n && t.raised > 0, "границ мало: {:?}", t);
}
