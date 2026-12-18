//! Проверщик IR: «проверять, а не выводить».
//!
//! Проходит каждую функцию и каждый тест один раз сверху вниз. Тип и состояние владения каждой
//! переменной ведёт сам по инструкциям, а записанные состояния `[held: …]` сравнивает со своими
//! и ничего не выводит. Отвергает IR при первом расхождении. Правила — `spec/ir-core.md`,
//! раздел 3, подраздел «Проверка». Проверщик не зависит ни от проверки исходника, ни от
//! интерпретатора; принятый им IR интерпретатор исполняет без «неверного IR».
//!
//! Ссылки опыта шага 3 проверяются по правилам `spec/ir-borrows.md`, раздел 4: для каждого
//! живого займа проверщик ведёт имя, место, вид и держателей, а записанные `[loans: …]` сверяет
//! со своими так же, как `[held: …]`.

use crate::ir::*;
use crate::ir_text;
use crate::pmap::PMap;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

/// Почему IR отвергнут.
#[derive(Debug, Clone, PartialEq)]
pub struct VerifyError {
    /// Где: модуль, объявление или функция и путь к инструкции — номера инструкций в блоках
    /// с единицы и имена веток.
    pub at: String,
    pub message: String,
}

type R<T> = Result<T, VerifyError>;

/// Где бывают ссылки опыта шага 3 (`spec/ir-borrows.md`, раздел 3).
const REF_PLACES: &str =
    "ссылки бывают только у переменных функции и в её результате (spec/ir-borrows.md, раздел 3)";

/// Окончание отказа для записей шага 4, которые проверщик ещё не умеет проверять: проверка
/// придёт в части 3 шага (`spec/core-interfaces.md`, раздел 8).
const STEP4: &str = "шаг 4 (spec/core-interfaces.md): проверщик пока не принимает";

/// Проверяет модуль целиком. Проверка рекурсивна по вложенности блоков и типов, поэтому
/// идёт на потоке с большим стеком (`stack::run_scoped`), как разбор и интерпретатор.
pub fn verify(m: &Module) -> R<()> {
    crate::stack::run_scoped(|| verify_module(m))
}

fn verify_module(m: &Module) -> R<()> {
    let d = Decls::new(m)?;
    for decl in &m.decls {
        match decl {
            Decl::Func(f) => {
                let mut b = Body::new(&d, format!("функция {}", f.name), f.result.clone());
                let mut st = St::default();
                for p in &f.params {
                    b.types.insert(p.name.clone(), p.ty.clone());
                    b.modes.insert(p.name.clone(), p.mode);
                    if b.ordered(&p.ty) {
                        st.site.insert(b.ids.name(&p.name), b.next_site());
                    }
                    if p.mode == Mode::Take {
                        b.fill(&mut st, &p.name);
                    }
                }
                b.body(st, &f.body)?;
            }
            Decl::Test(t) => {
                let b = Body::new(&d, format!("тест «{}»", t.name), Type::Unit);
                b.body(St::default(), &t.body)?;
            }
            // записи шага 4 отвергнуты в `Decls::new`
            Decl::Struct(_) | Decl::Enum(_) | Decl::Interface(_) | Decl::Impl(_) => {}
        }
    }
    Ok(())
}

// ───────── объявления ─────────

struct Decls<'m> {
    structs: HashMap<&'m str, &'m StructDecl>,
    enums: HashMap<&'m str, &'m EnumDecl>,
    funcs: HashMap<&'m str, &'m Func>,
    /// Номера по именам: поля каждой записи, варианты каждого перечисления и именованные поля
    /// каждого варианта (пустая таблица у варианта без них). Имена ищутся по таблицам, а не
    /// перебором: иначе запись или перечисление с N именами и N обращений к ним проверяются за
    /// квадрат от N. При повторе имени — первый номер, как у перебора; повтор и так отвергается.
    fields: HashMap<&'m str, HashMap<&'m str, usize>>,
    variants: HashMap<&'m str, HashMap<&'m str, usize>>,
    payload_fields: HashMap<&'m str, Vec<HashMap<&'m str, usize>>>,
    /// Сколько полей каждой записи и значений каждого варианта непростые: столько частей держат
    /// непростое у целого, расщеплённого на части. Считается один раз, а не при каждом
    /// расщеплении.
    owned_fields: HashMap<&'m str, usize>,
    owned_payloads: HashMap<&'m str, Vec<usize>>,
}

/// Номер по имени; при повторе — первый.
fn index_by_name<'a>(names: impl Iterator<Item = &'a str>) -> HashMap<&'a str, usize> {
    let mut index = HashMap::new();
    for (i, name) in names.enumerate() {
        index.entry(name).or_insert(i);
    }
    index
}

fn decl_err<T>(at: &str, message: String) -> R<T> {
    Err(VerifyError {
        at: at.to_string(),
        message,
    })
}

/// Имя записывается текстом IR: оно непусто, без обратной кавычки и управляющих символов.
fn name_ok(s: &str) -> bool {
    !s.is_empty() && !s.chars().any(|c| c == '`' || c.is_control())
}

/// Имя функции: части через точку, каждая — имя без точки.
fn func_name_ok(s: &str) -> bool {
    s.split('.').all(name_ok)
}

/// Имя объявления; ссылки на имена проверяются тем, что они ведут к объявленному.
fn check_name(at: &str, what: &str, name: &str) -> R<()> {
    if name_ok(name) {
        Ok(())
    } else {
        decl_err(
            at,
            format!(
                "{} {:?}: имя нельзя записать текстом IR — оно пустое или с обратной кавычкой или управляющим символом",
                what, name
            ),
        )
    }
}

fn payload_types(p: &Payload) -> Vec<&Type> {
    match p {
        Payload::None => Vec::new(),
        Payload::One(t) => vec![t],
        Payload::Fields(fs) => fs.iter().map(|f| &f.ty).collect(),
    }
}

impl<'m> Decls<'m> {
    fn new(m: &'m Module) -> R<Self> {
        if m.version != VERSION {
            return decl_err(
                "модуль",
                format!("версия IR {} не поддерживается", m.version),
            );
        }
        if let Some(what) = step4_feature(m) {
            return decl_err("модуль", format!("{} — {}", what, STEP4));
        }
        let mut d = Decls {
            structs: HashMap::new(),
            enums: HashMap::new(),
            funcs: HashMap::new(),
            fields: HashMap::new(),
            variants: HashMap::new(),
            payload_fields: HashMap::new(),
            owned_fields: HashMap::new(),
            owned_payloads: HashMap::new(),
        };
        for decl in &m.decls {
            match decl {
                Decl::Struct(s) => {
                    if d.is_type(&s.name) {
                        return decl_err("модуль", format!("тип {} объявлен дважды", s.name));
                    }
                    d.structs.insert(&s.name, s);
                    d.fields.insert(
                        &s.name,
                        index_by_name(s.fields.iter().map(|f| f.name.as_str())),
                    );
                }
                Decl::Enum(e) => {
                    if d.is_type(&e.name) {
                        return decl_err("модуль", format!("тип {} объявлен дважды", e.name));
                    }
                    d.enums.insert(&e.name, e);
                    d.variants.insert(
                        &e.name,
                        index_by_name(e.variants.iter().map(|v| v.name.as_str())),
                    );
                    let payload = e.variants.iter().map(|v| match &v.payload {
                        Payload::Fields(fs) => index_by_name(fs.iter().map(|f| f.name.as_str())),
                        _ => HashMap::new(),
                    });
                    d.payload_fields.insert(&e.name, payload.collect());
                }
                Decl::Func(f) => {
                    if d.funcs.insert(&f.name, f).is_some() {
                        return decl_err("модуль", format!("функция {} объявлена дважды", f.name));
                    }
                }
                Decl::Test(_) | Decl::Interface(_) | Decl::Impl(_) => {}
            }
        }
        for decl in &m.decls {
            match decl {
                Decl::Struct(s) => d.check_struct(s)?,
                Decl::Enum(e) => d.check_enum(e)?,
                Decl::Func(f) => d.check_signature(f)?,
                Decl::Test(_) | Decl::Interface(_) | Decl::Impl(_) => {}
            }
        }
        d.no_recursion()?;
        let owned_fields = d
            .structs
            .iter()
            .map(|(n, s)| (*n, s.fields.iter().filter(|f| !d.is_copy(&f.ty)).count()))
            .collect();
        let owned_payloads = d
            .enums
            .iter()
            .map(|(n, e)| {
                let counts = e.variants.iter().map(|v| match &v.payload {
                    Payload::None => 0,
                    Payload::One(t) => usize::from(!d.is_copy(t)),
                    Payload::Fields(fs) => fs.iter().filter(|f| !d.is_copy(&f.ty)).count(),
                });
                (*n, counts.collect())
            })
            .collect();
        d.owned_fields = owned_fields;
        d.owned_payloads = owned_payloads;
        Ok(d)
    }

    /// Сколько частей у записи или кортежа и сколько из них непростые; `None` — частей нет.
    fn parts_of(&self, t: &Type) -> Option<(usize, usize)> {
        match t {
            Type::Tuple(ts) => Some((ts.len(), ts.iter().filter(|t| !self.is_copy(t)).count())),
            Type::Named(n, _) => {
                let s = self.structs.get(n.as_str())?;
                let owned = self.owned_fields.get(n.as_str()).copied().unwrap_or(0);
                Some((s.fields.len(), owned))
            }
            _ => None,
        }
    }

    /// То же для значений варианта `vi`.
    fn payload_of(&self, t: &Type, vi: usize) -> Option<(usize, usize)> {
        let Type::Named(n, _) = t else {
            return None;
        };
        let v = self.enums.get(n.as_str())?.variants.get(vi)?;
        let count = match &v.payload {
            Payload::None => 0,
            Payload::One(_) => 1,
            Payload::Fields(fs) => fs.len(),
        };
        let owned = self
            .owned_payloads
            .get(n.as_str())
            .and_then(|c| c.get(vi))
            .copied()
            .unwrap_or(0);
        Some((count, owned))
    }

    fn field(&self, record: &str, name: &str) -> Option<usize> {
        self.fields.get(record)?.get(name).copied()
    }

    fn variant(&self, enumeration: &str, name: &str) -> Option<usize> {
        self.variants.get(enumeration)?.get(name).copied()
    }

    fn payload_field(&self, enumeration: &str, variant: usize, name: &str) -> Option<usize> {
        self.payload_fields
            .get(enumeration)?
            .get(variant)?
            .get(name)
            .copied()
    }

    fn is_type(&self, name: &str) -> bool {
        self.structs.contains_key(name) || self.enums.contains_key(name)
    }

    fn check_type(&self, t: &Type) -> Result<(), String> {
        match t {
            Type::Scalar(_) | Type::Unit => Ok(()),
            Type::Tuple(ts) if ts.len() < 2 => Err("в кортеже меньше двух элементов".to_string()),
            Type::Tuple(ts) => ts.iter().try_for_each(|t| self.check_type(t)),
            Type::Array(t, _) => self.check_type(t),
            Type::Named(n, args) if args.is_empty() && self.is_type(n) => Ok(()),
            Type::Named(n, args) if args.is_empty() => Err(format!("нет типа {}", n)),
            Type::Ref { .. } => Err(format!("тип {} — {}", ir_text::ty(t), REF_PLACES)),
            Type::Named(..) | Type::Param(_) | Type::SelfType => {
                Err(format!("тип {} — {}", ir_text::ty(t), STEP4))
            }
        }
    }

    /// Имена полей не повторяются, типы полей объявлены.
    fn check_fields(&self, at: &str, fields: &[Field]) -> R<()> {
        let mut seen = HashSet::new();
        for f in fields {
            check_name(at, "поле", &f.name)?;
            if !seen.insert(f.name.as_str()) {
                return decl_err(at, format!("поле {} повторено", f.name));
            }
            if let Err(e) = self.check_type(&f.ty) {
                return decl_err(at, format!("поле {}: {}", f.name, e));
            }
        }
        Ok(())
    }

    fn check_struct(&self, s: &StructDecl) -> R<()> {
        let at = format!("запись {}", s.name);
        check_name(&at, "запись", &s.name)?;
        self.check_fields(&at, &s.fields)?;
        if s.copy {
            if let Some(f) = s.fields.iter().find(|f| !self.is_copy(&f.ty)) {
                return decl_err(&at, format!("простая запись с непростым полем {}", f.name));
            }
        }
        Ok(())
    }

    fn check_enum(&self, e: &EnumDecl) -> R<()> {
        let at = format!("перечисление {}", e.name);
        check_name(&at, "перечисление", &e.name)?;
        let mut seen = HashSet::new();
        for v in &e.variants {
            check_name(&at, "вариант", &v.name)?;
            if !seen.insert(v.name.as_str()) {
                return decl_err(&at, format!("вариант {} повторён", v.name));
            }
            match &v.payload {
                Payload::None => {}
                Payload::One(t) => {
                    if let Err(e) = self.check_type(t) {
                        return decl_err(&at, format!("вариант {}: {}", v.name, e));
                    }
                }
                Payload::Fields(fs) if fs.is_empty() => {
                    return decl_err(&at, format!("у варианта {} пустой список полей", v.name))
                }
                Payload::Fields(fs) => {
                    self.check_fields(&format!("{}, вариант {}", at, v.name), fs)?
                }
            }
            if e.copy && !payload_types(&v.payload).iter().all(|t| self.is_copy(t)) {
                return decl_err(
                    &at,
                    format!(
                        "простое перечисление с непростым значением в варианте {}",
                        v.name
                    ),
                );
            }
        }
        Ok(())
    }

    fn check_signature(&self, f: &Func) -> R<()> {
        let at = format!("функция {}", f.name);
        if !func_name_ok(&f.name) {
            return decl_err(
                &at,
                format!(
                    "функция {:?}: имя нельзя записать текстом IR — каждая часть между точками должна быть непустой, без обратной кавычки и управляющих символов",
                    f.name
                ),
            );
        }
        let mut seen = HashSet::new();
        for p in &f.params {
            check_name(&at, "параметр", &p.name)?;
            if !seen.insert(p.name.as_str()) {
                return decl_err(&at, format!("параметр {} повторён", p.name));
            }
            if let Err(e) = self.check_type(&p.ty) {
                return decl_err(&at, format!("параметр {}: {}", p.name, e));
            }
        }
        let (mutable, source, target) = match &f.result {
            Type::Ref {
                mutable,
                source,
                target,
            } => (*mutable, source, target),
            _ => {
                if let Err(e) = self.check_type(&f.result) {
                    return decl_err(&at, format!("результат: {}", e));
                }
                return Ok(());
            }
        };
        // результат-ссылка ведёт внутрь параметра, названного в сигнатуре: ref(a) — параметра
        // для чтения, mut ref(a) — параметра mut (spec/ir-borrows.md, правило 9)
        let what = format!("результат {}", ir_text::ty(&f.result));
        let src = match source {
            Some(s) => s,
            None => {
                return decl_err(
                    &at,
                    format!("{}: не назван параметр, внутрь которого ведёт ссылка", what),
                )
            }
        };
        let (need, kind) = if mutable {
            (Mode::Mut, "mut")
        } else {
            (Mode::Read, "для чтения")
        };
        match f.params.iter().find(|p| p.name == *src) {
            None => return decl_err(&at, format!("{}: нет параметра {}", what, src)),
            Some(p) if p.mode != need => {
                return decl_err(&at, format!("{}: параметр {} не {}", what, src, kind))
            }
            Some(_) => {}
        }
        if let Err(e) = self.check_type(target) {
            return decl_err(&at, format!("результат: {}", e));
        }
        Ok(())
    }

    /// Имена типов, которые тип содержит прямо, без косвенности.
    fn contained<'t>(t: &'t Type, out: &mut Vec<&'t str>) {
        match t {
            Type::Named(n, _) => out.push(n),
            Type::Tuple(ts) => ts.iter().for_each(|t| Self::contained(t, out)),
            Type::Array(t, _) => Self::contained(t, out),
            Type::Scalar(_) | Type::Unit | Type::Ref { .. } | Type::Param(_) | Type::SelfType => {}
        }
    }

    fn parts(&self, name: &str) -> Vec<&'m str> {
        let mut out = Vec::new();
        if let Some(s) = self.structs.get(name) {
            s.fields
                .iter()
                .for_each(|f| Self::contained(&f.ty, &mut out));
        } else if let Some(e) = self.enums.get(name) {
            for v in &e.variants {
                payload_types(&v.payload)
                    .into_iter()
                    .for_each(|t| Self::contained(t, &mut out));
            }
        }
        out
    }

    /// Тип не содержит сам себя без косвенности: кучи на шаге 2 нет.
    fn no_recursion(&self) -> R<()> {
        // 1 — тип в обходе, 2 — проверен
        let mut mark: HashMap<&str, u8> = HashMap::new();
        let mut names: Vec<&str> = self
            .structs
            .keys()
            .chain(self.enums.keys())
            .copied()
            .collect();
        names.sort();
        for start in names {
            if mark.contains_key(start) {
                continue;
            }
            mark.insert(start, 1);
            let mut stack: Vec<(&str, Vec<&str>)> = vec![(start, self.parts(start))];
            while let Some((name, rest)) = stack.last_mut() {
                let name: &str = name;
                match rest.pop() {
                    Some(next) => match mark.get(next) {
                        Some(1) => {
                            return decl_err(
                                &format!("тип {}", next),
                                format!("тип {} содержит сам себя без косвенности", next),
                            )
                        }
                        Some(_) => {}
                        None => {
                            mark.insert(next, 1);
                            let parts = self.parts(next);
                            stack.push((next, parts));
                        }
                    },
                    None => {
                        mark.insert(name, 2);
                        stack.pop();
                    }
                }
            }
        }
        Ok(())
    }

    fn is_copy(&self, t: &Type) -> bool {
        match t {
            Type::Scalar(_) | Type::Unit => true,
            Type::Tuple(ts) => ts.iter().all(|t| self.is_copy(t)),
            Type::Array(t, _) => self.is_copy(t),
            Type::Named(n, _) => match (self.structs.get(n.as_str()), self.enums.get(n.as_str())) {
                (Some(s), _) => s.copy,
                (_, Some(e)) => e.copy,
                _ => false,
            },
            Type::Ref { mutable, .. } => !mutable,
            // записи шага 4 отвергнуты в `Decls::new`
            Type::Param(_) | Type::SelfType => false,
        }
    }

    /// Тип без значений: перечисление без вариантов.
    fn is_never(&self, t: &Type) -> bool {
        match t {
            Type::Named(n, _) => self
                .enums
                .get(n.as_str())
                .is_some_and(|e| e.variants.is_empty()),
            _ => false,
        }
    }

    /// Тип части по шагу пути — без строк и копий: поле записи или элемент кортежа (`Field`,
    /// `Pos`), значение варианта, элемент массива.
    fn child_type<'t>(&self, t: &'t Type, step: &Step) -> Option<&'t Type>
    where
        'm: 't,
    {
        match (step, t) {
            (Step::Field(k) | Step::Pos(k), Type::Tuple(ts)) => ts.get(*k),
            (Step::Field(k) | Step::Pos(k), Type::Named(n, _)) => self
                .structs
                .get(n.as_str())
                .copied()
                .and_then(|s| s.fields.get(*k))
                .map(|f| &f.ty),
            (Step::Variant(vi, k), Type::Named(n, _)) => {
                let e: &'m EnumDecl = self.enums.get(n.as_str()).copied()?;
                match &e.variants.get(*vi)?.payload {
                    Payload::None => None,
                    Payload::One(t) => (*k == 0).then_some(t),
                    Payload::Fields(fs) => fs.get(*k).map(|f| &f.ty),
                }
            }
            (Step::Elem, Type::Array(t, _)) => Some(t),
            _ => None,
        }
    }

    /// Части записи или кортежа: тип и то, как часть дописывается к месту.
    fn child_types(&self, t: &Type) -> Vec<(Type, String)> {
        match t {
            Type::Tuple(ts) => ts
                .iter()
                .enumerate()
                .map(|(k, t)| (t.clone(), format!(".{}", k)))
                .collect(),
            Type::Named(n, _) => match self.structs.get(n.as_str()) {
                Some(s) => s
                    .fields
                    .iter()
                    .map(|f| (f.ty.clone(), format!(".{}", f.name)))
                    .collect(),
                None => Vec::new(),
            },
            _ => Vec::new(),
        }
    }

    /// Значения варианта: тип и то, как значение дописывается к месту.
    fn variant_types(&self, t: &Type, vi: usize) -> Vec<(Type, String)> {
        let var = match t {
            Type::Named(n, _) => self.enums.get(n.as_str()).and_then(|e| e.variants.get(vi)),
            _ => None,
        };
        match var {
            Some(v) => match &v.payload {
                Payload::None => Vec::new(),
                Payload::One(t) => vec![(t.clone(), format!(".{}.0", v.name))],
                Payload::Fields(fs) => fs
                    .iter()
                    .map(|f| (f.ty.clone(), format!(".{}.{}", v.name, f.name)))
                    .collect(),
            },
            None => Vec::new(),
        }
    }
}

// ───────── места ─────────

/// Может ли место `a` содержать место `b`, то есть быть его началом. Элементы массива, номера
/// которых могут совпасть, считаются одним местом: не совпадают только два разных числа. Место
/// через ссылку `*r…` и место в самой переменной `r` — разные места; что ссылка ведёт к месту
/// под займом, проверяют заёмы.
fn may_contain(a: &Place, b: &Place) -> bool {
    a.base == b.base
        && a.deref == b.deref
        && a.path.len() <= b.path.len()
        && a.path.iter().zip(&b.path).all(|pair| match pair {
            (Seg::Elem(Index::Lit(m)), Seg::Elem(Index::Lit(n))) => m == n,
            (Seg::Elem(_), Seg::Elem(_)) => true,
            (x, y) => x == y,
        })
}

/// Пересекаются ли места: одно может содержать другое.
fn overlaps(a: &Place, b: &Place) -> bool {
    may_contain(a, b) || may_contain(b, a)
}

/// Переменные, которые дают номера элементов на пути к месту.
fn index_vars(p: &Place) -> impl Iterator<Item = &str> {
    p.path.iter().filter_map(|s| match s {
        Seg::Elem(Index::Var(v)) => Some(v.as_str()),
        _ => None,
    })
}

/// Переменные, запись в которые может сделать вариант места неизвестным: его основание и
/// переменные-номера элементов на пути к нему.
fn fact_vars(p: &Place) -> Vec<String> {
    let mut vars = vec![p.base.clone()];
    for v in index_vars(p) {
        if !vars.iter().any(|x| x == v) {
            vars.push(v.to_string());
        }
    }
    vars
}

/// Места, которые блок может переписать: записи, определения, оба места `swap` и места, отданные
/// вызову для изменения. Опустошение — `move`, `drop`, `local` — вариант не меняет: пустое место не
/// читается, а наполнить его снова можно только записью или определением.
fn written(b: &Block, out: &mut Vec<Place>) {
    fn lent(r: &Rhs, out: &mut Vec<Place>) {
        match r {
            Rhs::Call { args, .. } => lent_args(args, out),
            // изменяемый заём опыта шага 3: через его ссылку место могут переписать
            Rhs::Use(Operand::BorrowMut(p)) => out.push(p.clone()),
            _ => {}
        }
    }
    fn lent_args(args: &[Operand], out: &mut Vec<Place>) {
        for o in args {
            if let Operand::BorrowMut(p) = o {
                out.push(p.clone());
            }
        }
    }
    for s in &b.stmts {
        match s {
            Stmt::Define { name, value, .. } => {
                lent(value, out);
                out.push(Place {
                    base: name.clone(),
                    deref: false,
                    path: Vec::new(),
                });
            }
            Stmt::Assign { place, value } => {
                lent(value, out);
                out.push(place.clone());
            }
            Stmt::Swap(a, b) => {
                out.push(a.clone());
                out.push(b.clone());
            }
            Stmt::Call { args, .. } => lent_args(args, out),
            Stmt::If {
                then, otherwise, ..
            } => {
                written(then, out);
                written(otherwise, out);
            }
            Stmt::Switch {
                cases, otherwise, ..
            } => {
                cases.iter().for_each(|c| written(&c.body, out));
                if let Some(b) = otherwise {
                    written(b, out);
                }
            }
            Stmt::Loop { body, .. } => written(body, out),
            Stmt::Local { .. }
            | Stmt::Drop(_)
            | Stmt::End(_)
            | Stmt::Return(_)
            | Stmt::Break(_)
            | Stmt::Continue(_)
            | Stmt::Crash(_) => {}
        }
    }
}

// ───────── состояние владения ─────────

/// Что держит место: ничего, всё значение, части записи или кортежа, значения известного
/// варианта. Части, из которых всё перемещено, остаются частями: значение без них — не то же,
/// что пустое место, его можно уничтожить или дописать.
#[derive(Debug, Clone, PartialEq)]
enum Held {
    Empty,
    Full,
    Parts(Parts),
    Variant(usize, Parts),
}

/// Части значения. Хранятся только части, отличные от заполнения: целое расщепляется на части
/// и собирается обратно за постоянное время, сколько бы частей ни было. Счётчики говорят,
/// сколько частей целы и сколько держат непростое, — без обхода частей.
#[derive(Debug, Clone)]
struct Parts {
    /// Сколько частей.
    n: usize,
    /// Части, которых нет в `odd`, целы (`true`) или пусты (`false`).
    fill: bool,
    /// Части, отличные от заполнения, по номеру.
    odd: PMap<Held>,
    /// Сколько частей целы.
    full: usize,
    /// Сколько частей держат непростое.
    owned: usize,
}

impl Parts {
    /// Части целого (`fill`) или пустого значения; `owned` — сколько частей целого непростые.
    fn new(n: usize, fill: bool, owned: usize) -> Self {
        Parts {
            n,
            fill,
            odd: PMap::default(),
            full: if fill { n } else { 0 },
            owned: if fill { owned } else { 0 },
        }
    }

    fn filler(&self) -> Held {
        if self.fill {
            Held::Full
        } else {
            Held::Empty
        }
    }

    /// Что держит часть `k`; за пределами частей — ничего.
    fn get(&self, k: usize) -> Held {
        if k >= self.n {
            return Held::Empty;
        }
        match self.odd.get(k) {
            Some(h) => h.clone(),
            None => self.filler(),
        }
    }

    /// Часть `k` держит `h`; счётчики правит тот, кто знает типы.
    fn put(&mut self, k: usize, h: Held) {
        if h == self.filler() {
            self.odd.remove(k);
        } else {
            self.odd.insert(k, h);
        }
    }
}

/// Части равны, если равна каждая часть.
impl PartialEq for Parts {
    fn eq(&self, other: &Self) -> bool {
        self.n == other.n && (0..self.n).all(|k| self.get(k) == other.get(k))
    }
}

/// Части, все целые, — это целое значение.
fn normalize(h: &mut Held) {
    if let Held::Parts(p) | Held::Variant(_, p) = h {
        if p.n > 0 && p.full == p.n {
            *h = Held::Full;
        }
    }
}

/// Живой заём (`spec/ir-borrows.md`, раздел 4). Имя — переменная, которая его получила.
/// Место — прямое (`x.f`) или через родителя (`*p.f`, где `p` — имя родительского займа);
/// элемент массива заимствуется как весь массив, поэтому путь обрывается перед ним (правило 6).
#[derive(Debug, Clone, PartialEq)]
struct Live {
    name: String,
    place: Place,
    mutable: bool,
    /// Номер начала: из нескольких заёмов сообщение называет начатый раньше.
    seq: u64,
    /// Сколько переменных держат его ссылку; кто они — в `St::refs`.
    holders: usize,
    /// Сколько живых перезаёмов идёт через него.
    children: usize,
}

impl Live {
    /// Родительский заём перезайма.
    fn parent(&self) -> Option<&str> {
        self.place.deref.then_some(self.place.base.as_str())
    }

    fn kind(&self) -> &'static str {
        if self.mutable {
            "изменяемый"
        } else {
            "для чтения"
        }
    }
}

/// Заём, который держит или держала переменная-ссылка: номер имени займа и номер его начала.
/// Если живого займа с этим именем и номером начала нет, заём кончился.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Hold {
    loan: usize,
    seq: u64,
}

/// Сколько живых заёмов стоит на месте и под ним — изменяемых и для чтения.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Count {
    here_mut: usize,
    here_read: usize,
    under_mut: usize,
    under_read: usize,
}

/// Держатели ссылок и живые заёмы одного пути в слиянии — для сообщения о забытой копии.
type PathRefs = (PMap<Hold>, PMap<Live>);

/// Тип неизвестного имени — для `ty_of`.
static UNIT: Type = Type::Unit;

/// Простой ли тип переменной и сколько у значения частей и непростых частей (`root_info`).
type RootInfo = (bool, Option<(usize, usize)>);

/// Что держат переменные функции и какие заёмы живы. Всё — постоянные деревья по номерам
/// имён и путей (`pmap.rs`, `Ids`): ветка получает копию за одну ссылку, а слияние сверяет
/// записанное, не обходя всего, что держится.
#[derive(Debug, Clone, Default)]
struct St {
    /// Только переменные, которыми функция владеет: локальные и забранные параметры, кроме
    /// ссылок — их ведут заёмы. Параметры чтения и `mut` всегда целы.
    held: PMap<Held>,
    /// Переменные из `held`, которые держат непростое значение.
    owning: PMap<()>,
    /// Живые заёмы по имени.
    loans: PMap<Live>,
    /// Переменные-ссылки: какой заём держат — или держали, пока он не кончился. Держатели
    /// кончившихся займов нужны только для сообщений.
    refs: PMap<Hold>,
    /// Живые заёмы по местам: по номеру пути — от переменной или займа-родителя к месту.
    places: PMap<Count>,
    /// Где объявлена переменная на этом пути: номер места объявления — инструкции `local` или
    /// определения, по порядку текста; у параметров — заголовок функции. При отмене в `await`
    /// переменные уничтожаются в порядке, обратном объявлению (10.4), и правила ниже делают его
    /// порядком этих мест на любом пути.
    site: PMap<u64>,
    /// Держатели ссылок и живые заёмы на путях, которые пришли в последнее слияние, — только
    /// для сообщения о копии ссылки, забытой при слиянии. Копируется одной ссылкой.
    merged: Option<Rc<Vec<PathRefs>>>,
    /// Переменные, объявленные или привязанные к займу после этого слияния.
    rebound: PMap<()>,
}

/// Номера имён функции и путей внутри переменных — ключи деревьев `St`. Номер дают при первой
/// встрече и больше не меняют.
#[derive(Default)]
struct Ids {
    names: RefCell<HashMap<String, usize>>,
    texts: RefCell<Vec<String>>,
    /// Начало пути: номер имени и `*` — через ссылку или в самой переменной.
    roots: RefCell<HashMap<(usize, bool), usize>>,
    /// Шаг пути: номер пути до него и поле или номер.
    steps: RefCell<HashMap<(usize, Seg), usize>>,
    paths: Cell<usize>,
}

impl Ids {
    fn name(&self, s: &str) -> usize {
        let found = self.names.borrow().get(s).copied();
        if let Some(id) = found {
            return id;
        }
        let mut texts = self.texts.borrow_mut();
        let id = texts.len();
        texts.push(s.to_string());
        self.names.borrow_mut().insert(s.to_string(), id);
        id
    }

    fn find(&self, s: &str) -> Option<usize> {
        self.names.borrow().get(s).copied()
    }

    fn text(&self, id: usize) -> String {
        self.texts.borrow().get(id).cloned().unwrap_or_default()
    }

    fn new_path(&self) -> usize {
        let id = self.paths.get();
        self.paths.set(id + 1);
        id
    }

    fn root(&self, base: usize, deref: bool) -> usize {
        let found = self.roots.borrow().get(&(base, deref)).copied();
        match found {
            Some(id) => id,
            None => {
                let id = self.new_path();
                self.roots.borrow_mut().insert((base, deref), id);
                id
            }
        }
    }

    fn find_root(&self, base: usize, deref: bool) -> Option<usize> {
        self.roots.borrow().get(&(base, deref)).copied()
    }

    fn step(&self, path: usize, seg: &Seg) -> usize {
        let key = (path, seg.clone());
        let found = self.steps.borrow().get(&key).copied();
        match found {
            Some(id) => id,
            None => {
                let id = self.new_path();
                self.steps.borrow_mut().insert(key, id);
                id
            }
        }
    }

    fn find_step(&self, path: usize, seg: &Seg) -> Option<usize> {
        self.steps.borrow().get(&(path, seg.clone())).copied()
    }

    /// Номера пути к месту и всех его начал — от переменной к самому месту.
    fn path(&self, p: &Place) -> Vec<usize> {
        let mut id = self.root(self.name(&p.base), p.deref);
        let mut out = Vec::with_capacity(p.path.len() + 1);
        out.push(id);
        for seg in &p.path {
            id = self.step(id, seg);
            out.push(id);
        }
        out
    }
}

/// Как обращаются к месту при живых заёмах: читают (и заимствуют для чтения), пишут (и
/// заимствуют для изменения) или забирают — `move`, `drop`, объявление заново.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Use {
    Read,
    Write,
    Take,
}

/// Шаг пути к месту, сверенный с типами.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    Field(usize),
    Pos(usize),
    /// Значение варианта: номер варианта и номер значения.
    Variant(usize, usize),
    /// Элемент массива: массив держится только целиком.
    Elem,
}

fn get_in(h: &Held, steps: &[Step]) -> Held {
    let mut cur = h.clone();
    for s in steps {
        cur = match (&cur, s) {
            (Held::Full, _) => return Held::Full,
            (Held::Empty, _) => return Held::Empty,
            (Held::Parts(p), Step::Field(k) | Step::Pos(k)) if *k < p.n => p.get(*k),
            (Held::Variant(vi, p), Step::Variant(vj, k)) if vi == vj && *k < p.n => p.get(*k),
            _ => return Held::Empty,
        };
    }
    cur
}

/// Какие операции есть у какого скаляра (решения 19 и 20 ноября 2026).
fn op_allowed(op: Op, ty: Scalar) -> bool {
    let int = ty.int_range().is_some();
    let float = matches!(ty, Scalar::F32 | Scalar::F64);
    match op {
        Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Rem => int || float,
        Op::Neg => ty.is_signed() || float,
        Op::And | Op::Or | Op::Xor | Op::Not => int || ty == Scalar::Bool,
        Op::Shl | Op::Shr => int,
        Op::Eq | Op::Ne => true,
        Op::Lt | Op::Le | Op::Gt | Op::Ge => int || float || ty == Scalar::Char,
    }
}

/// `bool` ни во что не преобразуется; символ и дробное друг в друга — тоже.
fn conv_allowed(from: Scalar, to: Scalar) -> bool {
    let kind = |s: Scalar| match s {
        Scalar::Bool => 0,
        Scalar::Char => 1,
        Scalar::F32 | Scalar::F64 => 2,
        _ => 3,
    };
    let (a, b) = (kind(from), kind(to));
    a != 0 && b != 0 && !matches!((a, b), (1, 2) | (2, 1))
}

// ───────── тело функции ─────────

struct LoopFrame {
    label: String,
    head: St,
    /// Состояние после цикла: как записано и разобранное — при первом выходе.
    after_text: Option<State>,
    after: Option<St>,
    /// Сколько было известных вариантов при входе в цикл.
    facts: usize,
    /// Переменные, объявленные в теле и держащие значение после цикла, — в порядке объявления
    /// на пути первого выхода.
    exit: Option<Vec<usize>>,
    /// Держатели ссылок и живые заёмы на путях выхода — для сообщений после цикла.
    exits: Vec<PathRefs>,
    /// Для времени по различиям: прошлый выход через `break` и прошлый переход к следующему
    /// проходу — уже сверенные состояния; переменные, живые после цикла, из них объявленные в
    /// теле и порядок первого выхода как места — один раз на цикл.
    last_exit: Option<St>,
    last_next: Option<St>,
    exit_live: Option<Rc<(Vec<usize>, Vec<usize>)>>,
    exit_sites: Option<PMap<u64>>,
}

/// Известный вариант места: внутри ветки `case` и после `switch`, к слиянию которого дошла
/// одна эта ветка, — до конца блока, пока место не могло быть переписано.
struct Fact {
    place: Place,
    variant: usize,
    live: bool,
}

/// Места, уже отданные вызову заимствованием, по порядку — и по переменным: все и отданные
/// для изменения.
#[derive(Default)]
struct Lent {
    active: Vec<(Place, bool)>,
    all: HashMap<String, Vec<usize>>,
    writers: HashMap<String, Vec<usize>>,
}

impl Lent {
    fn push(&mut self, p: &Place, for_mut: bool) {
        let k = self.active.len();
        self.all.entry(p.base.clone()).or_default().push(k);
        if for_mut {
            self.writers.entry(p.base.clone()).or_default().push(k);
        }
        self.active.push((p.clone(), for_mut));
    }
}

struct Body<'d, 'm> {
    d: &'d Decls<'m>,
    what: String,
    result: Type,
    /// Типы параметров и переменных, объявленных выше по тексту.
    types: HashMap<String, Type>,
    /// `root_info` по номеру имени переменной.
    roots: RefCell<HashMap<usize, RootInfo>>,
    modes: HashMap<String, Mode>,
    loops: Vec<LoopFrame>,
    /// Номер цикла в `loops` по метке: метки вложенных циклов не повторяются.
    labels: HashMap<String, usize>,
    /// Известные варианты — стопкой: варианты блока уходят в его конце.
    facts: Vec<Fact>,
    /// Номера известных вариантов по переменным: по основанию места и по переменным-номерам
    /// элементов на пути — кого может сделать неизвестным запись в переменную.
    facts_by_var: HashMap<String, Vec<usize>>,
    /// Номера известных вариантов по месту, последний сверху.
    facts_by_place: HashMap<Place, Vec<usize>>,
    /// Какие известные варианты стали неизвестны, по порядку: ветка начинается с того, что было
    /// до неё, — журнал отматывается, а не копируются флаги.
    killed: Vec<usize>,
    /// Номера имён и путей для `St`.
    ids: Ids,
    /// Номер начала следующего займа.
    seq: Cell<u64>,
    /// Номер следующего места объявления.
    sites: Cell<u64>,
    /// Номера мест объявления на входе в объемлющие `if`, `switch` и циклы — изнутри наружу.
    constructs: Vec<u64>,
    /// Путь к текущей инструкции — для сообщений.
    path: Vec<String>,
}

impl<'d, 'm> Body<'d, 'm> {
    fn new(d: &'d Decls<'m>, what: String, result: Type) -> Self {
        Body {
            d,
            what,
            result,
            types: HashMap::new(),
            roots: RefCell::new(HashMap::new()),
            modes: HashMap::new(),
            loops: Vec::new(),
            labels: HashMap::new(),
            facts: Vec::new(),
            facts_by_var: HashMap::new(),
            facts_by_place: HashMap::new(),
            killed: Vec::new(),
            ids: Ids::default(),
            seq: Cell::new(0),
            sites: Cell::new(0),
            constructs: Vec::new(),
            path: Vec::new(),
        }
    }

    fn fail<T>(&self, message: String) -> R<T> {
        let mut at = self.what.clone();
        for p in &self.path {
            at.push_str(" › ");
            at.push_str(p);
        }
        Err(VerifyError { at, message })
    }

    /// Тело целиком: если конец достижим, это возврат `()`.
    fn body(mut self, mut st: St, b: &Block) -> R<()> {
        if self.block(&mut st, b)? {
            if self.result != Type::Unit {
                return self.fail(format!(
                    "конец тела достижим, а результат {}",
                    ir_text::ty(&self.result)
                ));
            }
            self.no_owned(&st)?;
            self.no_loans(&st, None, "концу тела")?;
        }
        Ok(())
    }

    /// `end r`: кончает заём, который держит `r`, вместе со всеми его держателями. Заём жив, а
    /// его перезаёмы уже кончились (правило 7).
    fn end(&self, st: &mut St, r: &str) -> R<()> {
        let l = match self.holder(st, r) {
            Some(l) => l.clone(),
            None => {
                return match self.ended(st, r) {
                    Some(name) => self.fail(format!("end {}: заём {} уже кончился", r, name)),
                    None => self.fail(format!(
                        "end {}: {} не держит ссылки{}",
                        r,
                        r,
                        self.forgotten(st, r)
                    )),
                }
            }
        };
        if l.children > 0 || cfg!(debug_assertions) {
            let child = self
                .loans_in_order(st)
                .into_iter()
                .find(|c| c.parent() == Some(l.name.as_str()));
            debug_assert_eq!(l.children > 0, child.is_some(), "перезаёмы {}", l.name);
            if let Some(c) = child {
                return self.fail(format!(
                    "end {}: жив перезаём {} — дочерний заём кончается раньше родителя",
                    r, c.name
                ));
            }
        }
        self.drop_loan(st, &l);
        Ok(())
    }

    // ── состояние по номерам ──

    fn loan<'s>(&self, st: &'s St, name: &str) -> Option<&'s Live> {
        st.loans.get(self.ids.find(name)?)
    }

    /// Живой заём, который держит переменная.
    fn holder<'s>(&self, st: &'s St, var: &str) -> Option<&'s Live> {
        let h = st.refs.get(self.ids.find(var)?)?;
        st.loans.get(h.loan).filter(|l| l.seq == h.seq)
    }

    /// Кончившийся заём, который держала переменная, — для сообщений.
    fn ended(&self, st: &St, var: &str) -> Option<String> {
        let h = st.refs.get(self.ids.find(var)?)?;
        match st.loans.get(h.loan) {
            Some(l) if l.seq == h.seq => None,
            _ => Some(self.ids.text(h.loan)),
        }
    }

    /// Живые заёмы в порядке начала. Заёмы записанного состояния начинаются в порядке записи,
    /// поэтому после слияния перезаём может идти раньше родителя. Порядок выбирает только, какой
    /// заём назвать в сообщении.
    fn loans_in_order<'s>(&self, st: &'s St) -> Vec<&'s Live> {
        let mut all: Vec<&Live> = st.loans.entries().into_iter().map(|(_, l)| l).collect();
        all.sort_unstable_by_key(|l| l.seq);
        all
    }

    fn next_seq(&self) -> u64 {
        let seq = self.seq.get();
        self.seq.set(seq + 1);
        seq
    }

    fn next_site(&self) -> u64 {
        let site = self.sites.get();
        self.sites.set(site + 1);
        site
    }

    /// Важен ли для отмены порядок объявления: переменная держит непростое значение или заём.
    fn ordered(&self, ty: &Type) -> bool {
        matches!(ty, Type::Ref { .. }) || !self.d.is_copy(ty)
    }

    /// То же по номеру имени переменной.
    fn ordered_id(&self, id: usize) -> bool {
        self.ordered(self.ty_by_id(id))
    }

    /// Непростое значение или ссылку пишут только в переменную с местом объявления на этом
    /// пути: иначе при отмене в `await` её уничтожали бы на одних путях и не уничтожали на
    /// других, а у переменных, объявленных в ветках в разном порядке, порядок зависел бы от
    /// пути. Место даёт объявление; после слияния оно остаётся у переменной, объявленной до
    /// ветвления или державшей в слиянии значение.
    fn declared_here(&self, st: &St, base: &str, what: &str) -> R<()> {
        match self.ids.find(base).and_then(|id| st.site.get(id)) {
            Some(_) => Ok(()),
            None => self.fail(format!(
                "{}: у {} нет места объявления на этом пути — значение непростого типа или ссылку пишут только в переменную, объявленную на пути; после слияния место остаётся у объявленной до ветвления или державшей в слиянии значение — объявите {} заново",
                what, base, base
            )),
        }
    }

    /// Переменные, которые после слияния держат значение непростого типа — целиком или частью —
    /// или заём. Частью — тоже: если простые части записать обратно, значение снова станет
    /// целым и непростым, а записи простой части правило «пишут только в объявленную на пути
    /// переменную» не касается.
    fn live_after(&self, r: &St) -> Vec<usize> {
        let mut live: Vec<usize> = r
            .held
            .entries()
            .into_iter()
            .map(|(id, _)| id)
            .filter(|&id| self.ordered_id(id))
            .collect();
        live.extend(r.loans.entries().into_iter().map(|(id, _)| id));
        live.sort_unstable();
        live.dedup();
        live
    }

    /// Порядок объявления в слиянии. Переменная, которая держит после него значение непростого
    /// типа — целиком или частью — или заём, объявлена до ветвления — её место одно на всех
    /// путях — или на каждом пути внутри ветвей, и тогда такие переменные объявлены на всех
    /// путях в одном порядке. Итог — они в этом порядке: после слияния они получают новые места.
    fn settle_sites(
        &self,
        before: &PMap<u64>,
        ends: &[(&str, &PMap<u64>)],
        live: &[usize],
        context: &str,
    ) -> R<Vec<usize>> {
        let inside: Vec<usize> = live
            .iter()
            .copied()
            .filter(|v| before.get(*v).is_none())
            .collect();
        let mut first: Option<Vec<usize>> = None;
        let mut prev: Option<&PMap<u64>> = None;
        for (from, sites) in ends {
            // места переменных изнутри те же, что на прошлом выходе, — и порядок тот же
            if let (Some(p), Some(_)) = (prev, &first) {
                if Self::same_sites(p, sites, &inside) {
                    prev = Some(sites);
                    continue;
                }
            }
            prev = Some(sites);
            let mut order: Vec<(u64, usize)> = Vec::with_capacity(inside.len());
            for &v in &inside {
                match sites.get(v) {
                    Some(&s) => order.push((s, v)),
                    None => {
                        return self.fail(format!(
                            "{} {}: {} держит значение после слияния, а на этом пути не объявлена",
                            context,
                            from,
                            self.ids.text(v)
                        ))
                    }
                }
            }
            order.sort_unstable();
            let order: Vec<usize> = order.into_iter().map(|(_, v)| v).collect();
            match &first {
                None => first = Some(order),
                Some(f) => {
                    if let Some(k) = (0..order.len()).find(|&k| order[k] != f[k]) {
                        return self.fail(format!(
                            "{} {}: {} и {} объявлены не в том порядке, что на другом пути в слияние — при отмене в await порядок уничтожения зависел бы от пути",
                            context,
                            from,
                            self.ids.text(f[k]),
                            self.ids.text(order[k])
                        ));
                    }
                }
            }
        }
        Ok(first.unwrap_or_default())
    }

    /// Одни ли места объявления у переменных `inside` (по возрастанию номера) в двух копиях
    /// мест: время — по различиям копий, но не больше, чем на сами `inside`.
    fn same_sites(a: &PMap<u64>, b: &PMap<u64>, inside: &[usize]) -> bool {
        let mut keys = Vec::new();
        a.diff_keys_within(b, inside.len() + 16, &mut keys)
            && keys.into_iter().all(|k| inside.binary_search(&k).is_err())
    }

    /// Новый живой заём: у родителя — ещё один перезаём, у места — ещё один заём.
    fn add_loan(&self, st: &mut St, l: Live) {
        if let Some(parent) = l.parent() {
            if let Some(p) = st.loans.get_mut(self.ids.name(parent)) {
                p.children += 1;
            }
        }
        self.index_loan(st, &l, true);
        st.loans.insert(self.ids.name(&l.name), l);
    }

    /// Заём кончился. Его держатели остаются в `refs`: так сообщение назовёт кончившийся заём.
    fn drop_loan(&self, st: &mut St, l: &Live) {
        if let Some(parent) = l.parent() {
            if let Some(p) = st.loans.get_mut(self.ids.name(parent)) {
                p.children -= 1;
            }
        }
        self.index_loan(st, l, false);
        st.loans.remove(self.ids.name(&l.name));
    }

    /// Заём на месте и под каждым началом места — в указателе мест.
    fn index_loan(&self, st: &mut St, l: &Live, add: bool) {
        let path = self.ids.path(&l.place);
        let last = path.len() - 1;
        for (k, id) in path.into_iter().enumerate() {
            let mut c = st.places.get(id).copied().unwrap_or_default();
            let n = match (k == last, l.mutable) {
                (true, true) => &mut c.here_mut,
                (true, false) => &mut c.here_read,
                (false, true) => &mut c.under_mut,
                (false, false) => &mut c.under_read,
            };
            if add {
                *n += 1;
            } else {
                *n -= 1;
            }
            if c == Count::default() {
                st.places.remove(id);
            } else {
                st.places.insert(id, c);
            }
        }
    }

    /// Переменная держит всё значение: объявление с значением или забранный параметр.
    fn fill(&self, st: &mut St, name: &str) {
        self.put_held(st, name, Held::Full);
    }

    /// Что держит переменная — целиком; множество держащих непростое идёт следом.
    fn put_held(&self, st: &mut St, name: &str, h: Held) {
        let ty = self.ty_of(name);
        let id = self.ids.name(name);
        if self.has_owned(&h, ty) {
            st.owning.insert(id, ());
        } else {
            st.owning.remove(id);
        }
        if h == Held::Empty {
            st.held.remove(id);
        } else {
            st.held.insert(id, h);
        }
    }

    /// Есть ли в значении непростая часть — как `first_owned`, без строк и обхода: у частей
    /// это счётчик.
    fn has_owned(&self, h: &Held, ty: &Type) -> bool {
        match h {
            Held::Empty => false,
            Held::Full => !self.d.is_copy(ty),
            Held::Parts(p) | Held::Variant(_, p) => p.owned > 0,
        }
    }

    /// Счётчики частей сходятся с самими частями — сверка отладочной сборки.
    fn parts_consistent(&self, h: &Held, ty: &Type) -> bool {
        let (p, kids): (&Parts, Vec<(Type, String)>) = match h {
            Held::Parts(p) => (p, self.d.child_types(ty)),
            Held::Variant(vi, p) => (p, self.d.variant_types(ty, *vi)),
            _ => return true,
        };
        let (mut full, mut owned) = (0, 0);
        for (k, (t, _)) in kids.iter().enumerate().take(p.n) {
            let c = p.get(k);
            if !self.parts_consistent(&c, t) {
                return false;
            }
            full += usize::from(c == Held::Full);
            owned += usize::from(self.has_owned(&c, t));
        }
        p.n == kids.len()
            && p.full == full
            && p.owned == owned
            && p.odd.entries().iter().all(|(_, c)| **c != p.filler())
    }

    /// Тип переменной — ссылкой, без копии: у широкого кортежа копия стоила бы обхода.
    fn ty_of(&self, name: &str) -> &Type {
        self.types.get(name).unwrap_or(&UNIT)
    }

    /// То же по номеру имени — без строки имени.
    fn ty_by_id(&self, id: usize) -> &Type {
        let texts = self.ids.texts.borrow();
        match texts.get(id) {
            Some(name) => self.types.get(name.as_str()).unwrap_or(&UNIT),
            None => &UNIT,
        }
    }

    /// Простой ли тип переменной и сколько у её значения частей и непростых частей — один раз
    /// на переменную: у широкого кортежа это обход всех элементов, а тип переменной один на всю
    /// функцию.
    fn root_info(&self, id: usize, ty: &Type) -> RootInfo {
        if let Some(&v) = self.roots.borrow().get(&id) {
            return v;
        }
        let v = (self.d.is_copy(ty), self.d.parts_of(ty));
        self.roots.borrow_mut().insert(id, v);
        v
    }

    /// Функция, которую вызывают. Вызовы шага 4 — с аргументами обобщения и методы у типа —
    /// сюда не доходят: их отвергает `Decls::new`.
    fn func(&self, callee: &Callee) -> R<&'m Func> {
        let Some(name) = callee.plain() else {
            return self.fail(format!(
                "вызов {} — {}",
                ir_text::callee_text(callee),
                STEP4
            ));
        };
        match self.d.funcs.get(name) {
            Some(f) => Ok(*f),
            None => self.fail(format!("нет функции {}", name)),
        }
    }

    fn check_type(&self, t: &Type) -> R<()> {
        match self.d.check_type(t) {
            Ok(()) => Ok(()),
            Err(e) => self.fail(e),
        }
    }

    /// Тип переменной функции: ссылка бывает только сверху и без источника — источник
    /// `ref(a)` пишется у результата функции.
    fn check_var_type(&self, t: &Type) -> R<()> {
        match t {
            Type::Ref {
                source: Some(s), ..
            } => self.fail(format!(
                "тип {}: источник ({}) пишется только у результата функции",
                ir_text::ty(t),
                s
            )),
            Type::Ref { target, .. } => self.check_type(target),
            _ => self.check_type(t),
        }
    }

    fn same_type(&self, got: &Type, expected: &Type) -> R<()> {
        if got == expected {
            Ok(())
        } else {
            self.fail(format!(
                "значение типа {} там, где ждут {}",
                ir_text::ty(got),
                ir_text::ty(expected)
            ))
        }
    }

    // ── владение ──

    /// Что держит место: у места через ссылку значение всегда целиком — его держит заём.
    fn held_at(&self, st: &St, p: &Place, steps: &[Step]) -> Held {
        if p.deref {
            Held::Full
        } else {
            self.get(st, &p.base, steps)
        }
    }

    fn get(&self, st: &St, base: &str, steps: &[Step]) -> Held {
        match self.modes.get(base) {
            Some(Mode::Read) | Some(Mode::Mut) => Held::Full,
            _ => get_in(self.held_of(st, base).unwrap_or(&Held::Empty), steps),
        }
    }

    fn held_of<'s>(&self, st: &'s St, name: &str) -> Option<&'s Held> {
        st.held.get(self.ids.find(name)?)
    }

    /// Первое место внутри, где держится непростое значение, — если оно есть: есть ли, говорит
    /// счётчик, а место ищется обходом только для сообщения.
    fn owned_in(&self, h: &Held, ty: &Type, at: &str) -> Option<String> {
        let fast = self.has_owned(h, ty);
        if !fast && !cfg!(debug_assertions) {
            return None;
        }
        let first = self.first_owned(h, ty, at.to_string());
        debug_assert_eq!(fast, first.is_some(), "непростое в {}", at);
        first
    }

    /// Первое место внутри, где держится непростое значение.
    fn first_owned(&self, h: &Held, ty: &Type, at: String) -> Option<String> {
        let inner = |p: &Parts, ts: Vec<(Type, String)>| {
            ts.into_iter()
                .take(p.n)
                .enumerate()
                .find_map(|(k, (t, s))| self.first_owned(&p.get(k), &t, format!("{}{}", at, s)))
        };
        match h {
            Held::Empty => None,
            Held::Full if self.d.is_copy(ty) => None,
            Held::Full => Some(at),
            Held::Parts(p) => inner(p, self.d.child_types(ty)),
            Held::Variant(vi, p) => inner(p, self.d.variant_types(ty, *vi)),
        }
    }

    /// Меняет то, что держит место по пути; целое или пустое расщепляется на части. Счётчики
    /// частей правятся по изменившейся части — без обхода остальных.
    fn set_at(&self, h: &mut Held, ty: &Type, steps: &[Step], new: Held) -> R<()> {
        let (first, rest) = match steps.split_first() {
            Some(x) => x,
            None => {
                *h = new;
                return Ok(());
            }
        };
        let (p, k) = match *first {
            Step::Field(k) | Step::Pos(k) => {
                if matches!(h, Held::Full | Held::Empty) {
                    let Some((n, owned)) = self.d.parts_of(ty) else {
                        return self.fail("путь не подходит к значению".to_string());
                    };
                    *h = Held::Parts(Parts::new(n, *h == Held::Full, owned));
                }
                match h {
                    Held::Parts(p) if k < p.n => (p, k),
                    _ => return self.fail("путь не подходит к значению".to_string()),
                }
            }
            Step::Variant(vi, k) => {
                let Some((n, owned)) = self.d.payload_of(ty, vi) else {
                    return self.fail("в месте другой вариант".to_string());
                };
                if matches!(h, Held::Full | Held::Empty) {
                    *h = Held::Variant(vi, Parts::new(n, *h == Held::Full, owned));
                }
                match h {
                    Held::Variant(vj, p) if *vj == vi && k < p.n => (p, k),
                    _ => return self.fail("в месте другой вариант".to_string()),
                }
            }
            Step::Elem => {
                return self.fail(
                    "элемент массива отдельно не забирают и не уничтожают: массив держится только целиком"
                        .to_string(),
                )
            }
        };
        let Some(t) = self.d.child_type(ty, first) else {
            return self.fail("путь не подходит к значению".to_string());
        };
        let mut c = p.get(k);
        let (was_full, was_owned) = (c == Held::Full, self.has_owned(&c, t));
        self.set_at(&mut c, t, rest, new)?;
        let (is_full, is_owned) = (c == Held::Full, self.has_owned(&c, t));
        p.full = p.full + usize::from(is_full) - usize::from(was_full);
        p.owned = p.owned + usize::from(is_owned) - usize::from(was_owned);
        p.put(k, c);
        normalize(h);
        Ok(())
    }

    fn set(&self, st: &mut St, base: &str, steps: &[Step], new: Held) -> R<()> {
        let ty = self.ty_of(base);
        let id = self.ids.name(base);
        let (copy, parts) = self.root_info(id, ty);
        if st.held.get(id).is_none() {
            st.held.insert(id, Held::Empty);
        }
        let h = match st.held.get_mut(id) {
            Some(h) => h,
            None => return self.fail("состояние переменной потеряно".to_string()),
        };
        // целое или пустое значение делится на части по счётчикам корня, без обхода типа
        if let (Some(Step::Field(_) | Step::Pos(_)), Some((n, owned))) = (steps.first(), parts) {
            if matches!(h, Held::Full | Held::Empty) {
                *h = Held::Parts(Parts::new(n, *h == Held::Full, owned));
            }
        }
        self.set_at(h, ty, steps, new)?;
        debug_assert!(self.parts_consistent(h, ty), "счётчики частей {}", base);
        // непростое ли значение — по корню: у частей это счётчик
        let after = match h {
            Held::Full => !copy,
            _ => self.has_owned(h, ty),
        };
        let empty = *h == Held::Empty;
        if after {
            st.owning.insert(id, ());
        } else {
            st.owning.remove(id);
        }
        if empty {
            st.held.remove(id);
        }
        Ok(())
    }

    /// Место принадлежит функции: локальная переменная или забранный параметр.
    fn owned(&self, p: &Place, what: &str) -> R<()> {
        match self.modes.get(&p.base) {
            Some(Mode::Read) | Some(Mode::Mut) => self.fail(format!(
                "{} {}: параметр {} функции не принадлежит",
                what,
                ir_text::place(p),
                p.base
            )),
            _ => Ok(()),
        }
    }

    fn no_owned(&self, st: &St) -> R<()> {
        if st.owning.len() > 0 || cfg!(debug_assertions) {
            // по счётчику непростое значение есть; сообщение называет первое по имени
            let mut first = None;
            for (name, h) in self.held_by_name(st) {
                if let Some(at) = self.first_owned(h, self.ty_of(&name), name.clone()) {
                    first = Some(at);
                    break;
                }
            }
            debug_assert_eq!(st.owning.len() > 0, first.is_some(), "непростые значения");
            if let Some(at) = first {
                return self.fail(format!("значение в {} не отдано и не уничтожено", at));
            }
        }
        Ok(())
    }

    /// Всё, что держат переменные, по порядку имён — для сообщений, как раньше.
    fn held_by_name<'s>(&self, st: &'s St) -> Vec<(String, &'s Held)> {
        let mut all: Vec<(String, &Held)> = st
            .held
            .entries()
            .into_iter()
            .map(|(id, h)| (self.ids.text(id), h))
            .collect();
        all.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        all
    }

    /// Сходится ли то, что держит место здесь, с записанным: записанное держится, а сверх
    /// него — только простое, которое забывается.
    fn fits(&self, s: &Held, r: &Held, ty: &Type, at: &str) -> Result<(), String> {
        match r {
            Held::Empty => match self.first_owned(s, ty, at.to_string()) {
                None => Ok(()),
                Some(inner) => Err(format!(
                    "в {} непростое значение, а записанное состояние его не называет",
                    inner
                )),
            },
            Held::Full if *s == Held::Full => Ok(()),
            Held::Full if *s == Held::Empty => Err(format!(
                "записанное состояние называет {}, а значения там нет",
                at
            )),
            Held::Full => Err(format!(
                "записанное состояние называет {} целиком, а часть значения перемещена",
                at
            )),
            // простую часть целого непростого значения не забывают: иначе после слияния оно
            // выглядело бы частично перемещённым и ушло бы без drop
            Held::Parts(_) if *s == Held::Full && !self.d.is_copy(ty) => Err(format!(
                "в {} целое непростое значение, а записанное состояние называет только его части: его называют целиком",
                at
            )),
            Held::Parts(rs) => {
                let ts = self.d.child_types(ty);
                for k in 0..rs.n {
                    let rk = rs.get(k);
                    let sk = match s {
                        Held::Full => Held::Full,
                        Held::Empty => Held::Empty,
                        Held::Parts(ss) => ss.get(k),
                        Held::Variant(..) => return Err(format!("{}: значение не того вида", at)),
                    };
                    match ts.get(k) {
                        Some((t, suffix)) => {
                            self.fits(&sk, &rk, t, &format!("{}{}", at, suffix))?
                        }
                        None => return Err(format!("{}: значение не того вида", at)),
                    }
                }
                Ok(())
            }
            Held::Variant(..) => {
                Err("записанное состояние не называет значений вариантов".to_string())
            }
        }
    }

    /// То же, что `fits`, без сообщений и по счётчикам частей: записанные части сверяются по
    /// одной, а про остальные хватает счётчика. Время — по записанному, а не по ширине записи.
    fn fits_ok(&self, s: &Held, r: &Held, ty: &Type) -> bool {
        let rp = match r {
            Held::Empty => return !self.has_owned(s, ty),
            Held::Full => return *s == Held::Full,
            Held::Parts(_) if *s == Held::Full && !self.d.is_copy(ty) => return false,
            Held::Parts(rp) => rp,
            Held::Variant(..) => return false,
        };
        // сколько частей в s целы и сколько держат непростое
        let (full, owned) = match s {
            Held::Full => (rp.n, 0),
            Held::Empty => (0, 0),
            Held::Parts(sp) => (sp.full, sp.owned),
            Held::Variant(..) => return rp.n == 0,
        };
        let (mut named_full, mut named_owned) = (0, 0);
        for (k, rk) in rp.odd.entries() {
            let Some(t) = self.d.child_type(ty, &Step::Pos(k)) else {
                return false;
            };
            let sk = match s {
                Held::Parts(sp) => sp.get(k),
                other => other.clone(),
            };
            if !self.fits_ok(&sk, rk, t) {
                return false;
            }
            named_full += usize::from(sk == Held::Full);
            named_owned += usize::from(self.has_owned(&sk, t));
        }
        if rp.fill {
            // остальные записаны целыми — целы и здесь
            full - named_full == rp.n - rp.odd.len()
        } else {
            // остальные не названы — непростого в них нет
            owned == named_owned
        }
    }

    /// Сверка своего состояния с записанным. Живые заёмы — имена, места, виды — совпадают
    /// точно (правило 10). После слияния заём держит переменная с его именем, поэтому здесь
    /// она его и держит; другие копии ссылки забываются, как простые значения.
    #[inline(never)]
    fn fits_state(&self, s: &St, r: &St, context: &str) -> R<()> {
        let fast = self.fits_quickly(s, r);
        if !fast || cfg!(debug_assertions) {
            let slow = self.fits_fully(s, r, context);
            debug_assert_eq!(fast, slow.is_ok(), "сверка состояний: {:?}", slow);
            slow?;
        }
        Ok(())
    }

    /// Сверка выхода в слияние, если прошлый выход в него уже сошёлся с записанным: сверяются
    /// только номера, по которым выход отличается от прошлого (`PMap::diff_keys`), — остальное
    /// у них общее и сходится так же. Выходы — копии одного состояния, поэтому время — по тому,
    /// что изменилось на путях, а не по записанному состоянию на каждом выходе. Иначе — сверка
    /// целиком.
    fn fits_state_after(&self, prev: Option<&St>, s: &St, r: &St, context: &str) -> R<()> {
        if let Some(p) = prev {
            if self.fits_like(p, s, r) == Some(true) {
                debug_assert!(self.fits_quickly(s, r), "сверка по различиям: {}", context);
                return Ok(());
            }
        }
        self.fits_state(s, r, context)
    }

    /// Сходятся ли с записанным номера, по которым `s` отличается от `prev`; `prev` с ним уже
    /// сошёлся. Место сверяется по одному (`fits_ok`; неназванное — как пустое); заём — по
    /// своему номеру: он жив и там, и там, того же вида, на том же месте, и держит его
    /// переменная с его именем, — или не жив нигде. `None` — различий больше, чем в записанном
    /// состоянии: тогда дешевле сверить целиком.
    fn fits_like(&self, prev: &St, s: &St, r: &St) -> Option<bool> {
        let limit = r.held.len() + r.loans.len() + 16;
        let mut held = Vec::new();
        if !prev.held.diff_keys_within(&s.held, limit, &mut held) {
            return None;
        }
        for id in held {
            let sh = s.held.get(id).unwrap_or(&Held::Empty);
            let rh = r.held.get(id).unwrap_or(&Held::Empty);
            if !self.fits_ok(sh, rh, self.ty_by_id(id)) {
                return Some(false);
            }
        }
        // держатель меняется вместе с записью займа (`holders`), так что различия `refs` —
        // запас: без них сверка та же
        let mut ids = Vec::new();
        if !prev.loans.diff_keys_within(&s.loans, limit, &mut ids)
            || !prev.refs.diff_keys_within(&s.refs, 2 * limit, &mut ids)
        {
            return None;
        }
        Some(ids.into_iter().all(|id| {
            match (r.loans.get(id), s.loans.get(id)) {
                (Some(rl), Some(sl)) => {
                    sl.mutable == rl.mutable
                        && sl.place == rl.place
                        && s.refs
                            .get(id)
                            .is_some_and(|h| h.loan == id && h.seq == sl.seq)
                }
                (None, None) => true,
                _ => false,
            }
        }))
    }

    /// Сверка по записанному: каждое записанное место и каждый записанный заём сходятся, а
    /// непростых значений и живых заёмов не больше, чем записано. Время — по записанному, а не
    /// по всему, что держится.
    fn fits_quickly(&self, s: &St, r: &St) -> bool {
        let mut named = 0;
        for (id, rh) in r.held.entries() {
            let sh = s.held.get(id).unwrap_or(&Held::Empty);
            let ty = self.ty_by_id(id);
            if !self.fits_ok(sh, rh, ty) {
                return false;
            }
            if self.has_owned(sh, ty) {
                named += 1;
            }
        }
        if named != s.owning.len() || s.loans.len() != r.loans.len() {
            return false;
        }
        r.loans
            .entries()
            .into_iter()
            .all(|(id, rl)| match s.loans.get(id) {
                Some(sl) => {
                    sl.mutable == rl.mutable
                        && sl.place == rl.place
                        && s.refs
                            .get(id)
                            .is_some_and(|h| h.loan == id && h.seq == sl.seq)
                }
                None => false,
            })
    }

    /// Сверка целиком, по порядку имён и начала заёмов: её сообщение называет первое
    /// расхождение.
    fn fits_fully(&self, s: &St, r: &St, context: &str) -> R<()> {
        let mut names: BTreeSet<String> = BTreeSet::new();
        for (id, _) in s.held.entries().into_iter().chain(r.held.entries()) {
            names.insert(self.ids.text(id));
        }
        for name in &names {
            let sh = self.held_of(s, name).unwrap_or(&Held::Empty);
            let rh = self.held_of(r, name).unwrap_or(&Held::Empty);
            if let Err(e) = self.fits(sh, rh, self.ty_of(name), name) {
                return self.fail(format!("{}: {}", context, e));
            }
        }
        for rl in self.loans_in_order(r) {
            let sl = match self.loan(s, &rl.name) {
                Some(l) => l,
                None => {
                    return self.fail(format!(
                        "{}: записанное состояние называет заём {}, а он не жив",
                        context, rl.name
                    ))
                }
            };
            if sl.mutable != rl.mutable {
                return self.fail(format!(
                    "{}: заём {} {}, а записан {}",
                    context,
                    rl.name,
                    sl.kind(),
                    rl.kind()
                ));
            }
            if sl.place != rl.place {
                return self.fail(format!(
                    "{}: заём {} — на {}, а записан на {}",
                    context,
                    rl.name,
                    ir_text::place(&sl.place),
                    ir_text::place(&rl.place)
                ));
            }
            if self.holder(s, &rl.name).is_none_or(|h| h.seq != sl.seq) {
                return self.fail(format!(
                    "{}: заём {} держит не {}, а после слияния его держит переменная с именем займа",
                    context, rl.name, rl.name
                ));
            }
        }
        if let Some(sl) = self
            .loans_in_order(s)
            .into_iter()
            .find(|l| self.loan(r, &l.name).is_none())
        {
            return self.fail(format!(
                "{}: заём {} жив, а записанное состояние его не называет",
                context, sl.name
            ));
        }
        Ok(())
    }

    /// Записанное состояние: переменные, которыми функция владеет, их поля и элементы
    /// кортежей — без повторов и пересечений; место, у которого названы все части, пишется
    /// целиком. Ссылки здесь не называются: их ведут заёмы `[loans: …]`. Заёмы не повторяются,
    /// место перезайма идёт через заём того же состояния, а элемент массива не называется:
    /// заимствуется весь массив (правило 6). После слияния заём держит переменная с его именем.
    fn record(&self, rec: &State) -> R<St> {
        let mut st = St::default();
        let mut listed: Vec<(&Place, Vec<Step>)> = Vec::new();
        // номера путей названных мест и их начал: два места пересекаются, если одно — начало
        // другого (элементов массива и ссылок здесь нет)
        let mut named: HashSet<usize> = HashSet::new();
        let mut starts: HashSet<usize> = HashSet::new();
        for p in &rec.held {
            let text = ir_text::place(p);
            if p.deref || matches!(self.types.get(&p.base), Some(Type::Ref { .. })) {
                return self.fail(format!(
                    "в записанном состоянии {}: ссылки называются заёмами в [loans: …]",
                    text
                ));
            }
            if matches!(self.modes.get(&p.base), Some(Mode::Read) | Some(Mode::Mut)) {
                return self.fail(format!(
                    "в записанном состоянии {}: параметры чтения и mut не называются",
                    text
                ));
            }
            let mut ty = match self.types.get(&p.base) {
                Some(t) => t.clone(),
                None => {
                    return self.fail(format!(
                        "в записанном состоянии {}: нет переменной {}",
                        text, p.base
                    ))
                }
            };
            let mut steps = Vec::new();
            for seg in &p.path {
                let next = match (seg, &ty) {
                    (Seg::Field(f), Type::Named(n, _)) => self
                        .d
                        .structs
                        .get(n.as_str())
                        .zip(self.d.field(n, f))
                        .map(|(s, k)| (Step::Field(k), s.fields[k].ty.clone())),
                    (Seg::Pos(k), Type::Tuple(ts)) => ts
                        .get(*k as usize)
                        .map(|t| (Step::Pos(*k as usize), t.clone())),
                    _ => None,
                };
                match next {
                    Some((step, t)) => {
                        steps.push(step);
                        ty = t;
                    }
                    None => {
                        return self.fail(format!(
                            "в записанном состоянии {}: называются переменные, поля записей и элементы кортежей",
                            text
                        ))
                    }
                }
            }
            let path = self.ids.path(p);
            let Some((&own, above)) = path.split_last() else {
                return self.fail("путь места потерян".to_string());
            };
            let fast = above.iter().any(|id| named.contains(id))
                || named.contains(&own)
                || starts.contains(&own);
            if fast || cfg!(debug_assertions) {
                let first = listed.iter().find(|(q, _)| overlaps(p, q));
                debug_assert_eq!(fast, first.is_some(), "пересечение в записи {}", text);
                if let Some((q, _)) = first {
                    return self.fail(format!(
                        "в записанном состоянии места {} и {} повторяются или пересекаются",
                        ir_text::place(q),
                        text
                    ));
                }
            }
            named.insert(own);
            starts.extend(above.iter().copied());
            self.set(&mut st, &p.base, &steps, Held::Full)?;
            listed.push((p, steps));
        }
        for (p, steps) in &listed {
            if let Some((_, parent)) = steps.split_last() {
                if self.get(&st, &p.base, parent) == Held::Full {
                    let mut whole = (*p).clone();
                    whole.path.truncate(parent.len());
                    return self.fail(format!(
                        "в записанном состоянии названы все части {}: пишется само место",
                        ir_text::place(&whole)
                    ));
                }
            }
        }
        for l in &rec.loans {
            if self.loan(&st, &l.name).is_some() {
                return self.fail(format!("в записанном состоянии заём {} повторён", l.name));
            }
            if l.place.path.iter().any(|s| matches!(s, Seg::Elem(_))) {
                let mut whole = l.place.clone();
                if let Some(k) = whole.path.iter().position(|s| matches!(s, Seg::Elem(_))) {
                    whole.path.truncate(k);
                }
                return self.fail(format!(
                    "в записанном состоянии заём {}: элемент массива заимствуется как весь массив — пишется {}",
                    l.name,
                    ir_text::place(&whole)
                ));
            }
            // после слияния заём держит переменная с его именем
            let id = self.ids.name(&l.name);
            let seq = self.next_seq();
            st.loans.insert(
                id,
                Live {
                    name: l.name.clone(),
                    place: l.place.clone(),
                    mutable: l.mutable,
                    seq,
                    holders: 1,
                    children: 0,
                },
            );
            st.refs.insert(id, Hold { loan: id, seq });
        }
        for l in &rec.loans {
            if let Some(p) = l.place.deref.then_some(l.place.base.as_str()) {
                if self.loan(&st, p).is_none() {
                    return self.fail(format!(
                        "в записанном состоянии заём {}: место {} — через заём {}, а его в состоянии нет",
                        l.name,
                        ir_text::place(&l.place),
                        p
                    ));
                }
            }
        }
        // перезаёмы у родителей и заёмы по местам
        for l in &rec.loans {
            if let Some(live) = self.loan(&st, &l.name).cloned() {
                if let Some(parent) = live.parent() {
                    if let Some(p) = st.loans.get_mut(self.ids.name(parent)) {
                        p.children += 1;
                    }
                }
                self.index_loan(&mut st, &live, true);
            }
        }
        Ok(st)
    }

    // ── известные варианты ──

    /// Вариант места известен, начиная отсюда.
    #[inline(never)]
    fn push_fact(&mut self, place: Place, variant: usize) {
        let k = self.facts.len();
        for v in fact_vars(&place) {
            self.facts_by_var.entry(v).or_default().push(k);
        }
        self.facts_by_place
            .entry(place.clone())
            .or_default()
            .push(k);
        self.facts.push(Fact {
            place,
            variant,
            live: true,
        });
    }

    /// Варианты, ставшие известными после `mark`, уходят: кончился их блок.
    #[inline(never)]
    fn truncate_facts(&mut self, mark: usize) {
        while self.facts.len() > mark {
            let Some(f) = self.facts.pop() else {
                break;
            };
            let k = self.facts.len();
            for v in fact_vars(&f.place) {
                if let Some(list) = self.facts_by_var.get_mut(&v) {
                    if list.last() == Some(&k) {
                        list.pop();
                    }
                    if list.is_empty() {
                        self.facts_by_var.remove(&v);
                    }
                }
            }
            if let Some(list) = self.facts_by_place.get_mut(&f.place) {
                if list.last() == Some(&k) {
                    list.pop();
                }
                if list.is_empty() {
                    self.facts_by_place.remove(&f.place);
                }
            }
        }
    }

    /// Последний известный вариант места. Запись делает неизвестными сразу все варианты одного
    /// места, поэтому известные лежат у места сверху: если верхний неизвестен, неизвестны все.
    fn known_variant(&self, p: &Place) -> Option<usize> {
        let fast = self
            .facts_by_place
            .get(p)
            .and_then(|list| list.last())
            .and_then(|&k| self.facts.get(k))
            .filter(|f| f.live)
            .map(|f| f.variant);
        if cfg!(debug_assertions) {
            let slow = self
                .facts
                .iter()
                .rev()
                .find(|f| f.live && f.place == *p)
                .map(|f| f.variant);
            debug_assert_eq!(fast, slow, "известный вариант {:?}", p);
        }
        fast
    }

    /// После записи в место или его отдачи вызову для изменения неизвестны варианты мест,
    /// которые оно может содержать, и мест, номера элементов в которых берутся из него. Если
    /// переписана сама переменная, неизвестны и варианты мест через её ссылку. Такие места
    /// начинаются с этой переменной или берут из неё номер — их и смотрит указатель.
    #[inline(never)]
    fn kill_facts(&mut self, written: &Place) {
        let var = !written.deref && written.path.is_empty();
        let hits = |f: &Fact| {
            f.live
                && (may_contain(written, &f.place)
                    || index_vars(&f.place).any(|v| v == written.base)
                    || (var && f.place.deref && f.place.base == written.base))
        };
        let mut dead: Vec<usize> = match self.facts_by_var.get(&written.base) {
            Some(list) => list
                .iter()
                .copied()
                .filter(|&k| self.facts.get(k).is_some_and(hits))
                .collect(),
            None => Vec::new(),
        };
        dead.sort_unstable();
        dead.dedup();
        if cfg!(debug_assertions) {
            let slow: Vec<usize> = (0..self.facts.len())
                .filter(|&k| hits(&self.facts[k]))
                .collect();
            debug_assert_eq!(
                dead, slow,
                "неизвестные варианты после записи в {:?}",
                written
            );
        }
        self.kill(&dead);
    }

    #[inline(never)]
    fn kill(&mut self, dead: &[usize]) {
        for &k in dead {
            if let Some(f) = self.facts.get_mut(k) {
                if f.live {
                    f.live = false;
                    self.killed.push(k);
                }
            }
        }
    }

    /// Какие варианты, известные до отметки журнала, стали с неё неизвестны.
    #[inline(never)]
    fn killed_since(&self, mark: usize) -> Vec<usize> {
        let n = self.facts.len();
        self.killed[mark..]
            .iter()
            .copied()
            .filter(|&k| k < n)
            .collect()
    }

    /// Варианты, ставшие неизвестными после отметки журнала, снова известны: следующая ветка
    /// начинается с того же, что и эта. Варианты, ставшие известными в ветке, уже ушли с её
    /// блоком, так что номера меньше длины стопки — это варианты, известные до отметки.
    #[inline(never)]
    fn undo_kills(&mut self, mark: usize) {
        while self.killed.len() > mark {
            if let Some(k) = self.killed.pop() {
                if let Some(f) = self.facts.get_mut(k) {
                    f.live = true;
                }
            }
        }
    }

    // ── заёмы ──

    /// Живой заём, который держит переменная. Держатель кончившегося займа не используется
    /// (правило 4).
    fn holding<'s>(&self, st: &'s St, var: &str) -> R<&'s Live> {
        if let Some(l) = self.holder(st, var) {
            return Ok(l);
        }
        match self.ended(st, var) {
            Some(name) => self.fail(format!("заём {} кончился, {} больше не годится", name, var)),
            None => self.fail(format!(
                "{} не держит ссылки{}",
                var,
                self.forgotten(st, var)
            )),
        }
    }

    /// Пояснение, если переменная держала копию ссылки на пути в последнее слияние и с тех пор
    /// её не объявляли и не привязывали: после слияния заём держит переменная с его именем, а
    /// копии забываются (решение 1).
    fn forgotten(&self, st: &St, var: &str) -> String {
        let Some(id) = self.ids.find(var) else {
            return String::new();
        };
        if st.rebound.get(id).is_some() {
            return String::new();
        }
        // копия займа, живого на своём пути в слиянии и живого сейчас; копии займов, которые
        // кончились до слияния, этого объяснения не дают
        let held = st.merged.as_ref().and_then(|maps| {
            maps.iter().find_map(|(refs, loans)| {
                let h = refs.get(id)?;
                let at_merge = loans.get(h.loan).is_some_and(|l| l.seq == h.seq);
                (at_merge && st.loans.get(h.loan).is_some()).then(|| self.ids.text(h.loan))
            })
        });
        match held {
            Some(loan) if loan != var => format!(
                ": копию ссылки займа {} забыли при слиянии — после слияния заём держит {}",
                loan, loan
            ),
            _ => String::new(),
        }
    }

    /// Обращение к месту при живых заёмах (правила 2–5). Через ссылку для чтения только
    /// читают, через изменяемую ещё пишут, а забирать и уничтожать через ссылку нельзя; при
    /// живом перезайме через родителя обращаются, как к месту под займом. Мимо ссылок: место
    /// под заёмом для чтения только читают, а к месту под изменяемым заёмом обращаются только
    /// через его ссылку.
    #[inline(never)]
    fn access(&self, st: &St, p: &Place, kind: Use, what: &str) -> R<()> {
        let (base, under): (&str, bool) = if p.deref {
            let l = self.holding(st, &p.base)?;
            match kind {
                Use::Take => {
                    return self.fail(format!(
                        "{}: через ссылку значение не забирают и не уничтожают",
                        what
                    ))
                }
                Use::Write if !l.mutable => {
                    return self.fail(format!("{}: {} — ссылка для чтения", what, p.base))
                }
                _ => {}
            }
            (&l.name, true)
        } else {
            (&p.base, false)
        };
        let fast = self.blocked(st, base, under, &p.path, kind);
        if !fast && !cfg!(debug_assertions) {
            return Ok(());
        }
        // мешает живой заём: сообщение называет начатый раньше, как и прежний перебор
        let at = Place {
            base: base.to_string(),
            deref: under,
            path: p.path.clone(),
        };
        let first = self
            .loans_in_order(st)
            .into_iter()
            .find(|l| overlaps(&l.place, &at) && (l.mutable || kind != Use::Read));
        debug_assert_eq!(fast, first.is_some(), "обращение к {:?}", at);
        let Some(l) = first else {
            return Ok(());
        };
        let whose = if under {
            "перезаём"
        } else {
            "заём"
        };
        if l.mutable {
            return self.fail(format!(
                "{}: место под живым изменяемым займом {} — к нему обращаются только через его ссылку ({})",
                what, l.name, whose
            ));
        }
        self.fail(format!(
            "{}: место под живым займом для чтения {} — его только читают ({})",
            what, l.name, whose
        ))
    }

    /// Мешает ли обращению живой заём — по указателю мест. Заём пересекается с местом, если
    /// стоит на одном из его начал или, когда в пути нет элемента массива, под ним: место займа
    /// обрывается перед элементом массива (правило 6). Время — по длине пути, а не по числу
    /// живых заёмов.
    fn blocked(&self, st: &St, base: &str, deref: bool, path: &[Seg], kind: Use) -> bool {
        let Some(mut node) = self
            .ids
            .find(base)
            .and_then(|b| self.ids.find_root(b, deref))
        else {
            return false;
        };
        let (mut writers, mut all) = (0, 0);
        let mut k = 0;
        loop {
            let c = st.places.get(node).copied().unwrap_or_default();
            writers += c.here_mut;
            all += c.here_mut + c.here_read;
            if k == path.len() {
                writers += c.under_mut;
                all += c.under_mut + c.under_read;
                break;
            }
            if matches!(path[k], Seg::Elem(_)) {
                break;
            }
            match self.ids.find_step(node, &path[k]) {
                Some(next) => node = next,
                None => break,
            }
            k += 1;
        }
        writers > 0 || (kind != Use::Read && all > 0)
    }

    /// Место займа: прямое или через имя родительского займа; путь обрывается перед элементом
    /// массива — заимствуется весь массив (правило 6).
    fn loan_place(&self, st: &St, p: &Place) -> R<Place> {
        let mut path = p.path.clone();
        if let Some(k) = path.iter().position(|s| matches!(s, Seg::Elem(_))) {
            path.truncate(k);
        }
        let base = if p.deref {
            self.holding(st, &p.base)?.name.clone()
        } else {
            p.base.clone()
        };
        Ok(Place {
            base,
            deref: p.deref,
            path,
        })
    }

    /// Начало займа `dest`: `borrow место` или `borrow mut место`. Место целиком на месте,
    /// изменяемый заём — не у параметра для чтения (правило 1), и обращение к месту не мешает
    /// живым заёмам. Имена живых заёмов не повторяются. Держателя добавляет `bind`.
    fn start_loan(
        &mut self,
        st: &mut St,
        dest: &str,
        p: &Place,
        mutable: bool,
        target: &Type,
    ) -> R<String> {
        let what = format!(
            "{} {}",
            if mutable { "borrow mut" } else { "borrow" },
            ir_text::place(p)
        );
        let (steps, ty) = self.resolve(st, p)?;
        self.same_type(&ty, target)?;
        if mutable && !p.deref && self.modes.get(&p.base) == Some(&Mode::Read) {
            return self.fail(format!("{}: {} — параметр для чтения", what, p.base));
        }
        if self.held_at(st, p, &steps) != Held::Full {
            return self.fail(format!("{}: значения нет или часть его перемещена", what));
        }
        let kind = if mutable { Use::Write } else { Use::Read };
        self.access(st, p, kind, &what)?;
        self.new_loan(st, dest, p, mutable)
    }

    /// Заём с именем `dest` на месте `p`; держателей пока нет.
    fn new_loan(&mut self, st: &mut St, dest: &str, p: &Place, mutable: bool) -> R<String> {
        if self.loan(st, dest).is_some() {
            return self.fail(format!(
                "заём {} ещё жив: новый заём с тем же именем — после end {}",
                dest, dest
            ));
        }
        let place = self.loan_place(st, p)?;
        if mutable {
            // через изменяемую ссылку вариант в месте могут переписать
            self.kill_facts(p);
        }
        let seq = self.next_seq();
        self.add_loan(
            st,
            Live {
                name: dest.to_string(),
                place,
                mutable,
                seq,
                holders: 0,
                children: 0,
            },
        );
        Ok(dest.to_string())
    }

    /// Переменная-ссылка перестаёт держать свой заём: её переписывают или объявляют заново.
    /// Последнего держателя живого займа так не теряют: заём кончает `end`.
    fn unhold(&self, st: &mut St, var: &str) -> R<()> {
        let live = self.holder(st, var).map(|l| self.ids.name(&l.name));
        st.refs.remove(self.ids.name(var));
        st.rebound.insert(self.ids.name(var), ());
        let Some(l) = live.and_then(|id| st.loans.get_mut(id)) else {
            return Ok(());
        };
        l.holders -= 1;
        if l.holders == 0 {
            let name = l.name.clone();
            return self.fail(format!(
                "в {} ссылка живого займа {}, и других держателей у него нет: сначала end {}",
                var, name, var
            ));
        }
        Ok(())
    }

    /// Переменная-ссылка `var` держит заём `loan`.
    fn bind(&self, st: &mut St, var: &str, loan: &str) -> R<()> {
        if self.holder(st, var).is_some_and(|l| l.name == loan) {
            return Ok(());
        }
        self.unhold(st, var)?;
        let id = self.ids.name(loan);
        if let Some(l) = st.loans.get_mut(id) {
            l.holders += 1;
            let seq = l.seq;
            st.refs.insert(self.ids.name(var), Hold { loan: id, seq });
        }
        Ok(())
    }

    /// Значение для переменной-ссылки `dest` типа `ty`: начало займа, копия или перенос ссылки
    /// из другой переменной или результат `ref(a)` вызова. Итог — имя займа, который она будет
    /// держать.
    fn ref_rhs(&mut self, st: &mut St, r: &Rhs, ty: &Type, dest: &str) -> R<String> {
        let (mutable, target) = match ty {
            Type::Ref {
                mutable, target, ..
            } => (*mutable, target.as_ref()),
            _ => return self.fail("ожидалась ссылка".to_string()),
        };
        match r {
            Rhs::Use(Operand::Borrow(p)) if !mutable => self.start_loan(st, dest, p, false, target),
            Rhs::Use(Operand::BorrowMut(p)) if mutable => {
                self.start_loan(st, dest, p, true, target)
            }
            Rhs::Use(Operand::Borrow(p) | Operand::BorrowMut(p)) => self.fail(format!(
                "{} {}: заимствование даёт {}, а тип — {}",
                if mutable { "borrow" } else { "borrow mut" },
                ir_text::place(p),
                if mutable { "ref" } else { "mut ref" },
                ir_text::ty(ty)
            )),
            Rhs::Use(o @ (Operand::Copy(h) | Operand::Move(h))) => {
                let moved = matches!(o, Operand::Move(_));
                let what = format!(
                    "{} {}",
                    if moved { "move" } else { "copy" },
                    ir_text::place(h)
                );
                if h.deref || !h.path.is_empty() {
                    return self.fail(format!("{}: ссылку берут из переменной-ссылки", what));
                }
                match self.types.get(&h.base) {
                    Some(t) => self.same_type(t, ty)?,
                    None => return self.fail(format!("нет переменной {}", h.base)),
                }
                if !moved && !self.d.is_copy(ty) {
                    return self.fail(format!("{}: тип {} не простой", what, ir_text::ty(ty)));
                }
                let name = self.holding(st, &h.base)?.name.clone();
                if moved {
                    if let Some(l) = st.loans.get_mut(self.ids.name(&name)) {
                        l.holders -= 1;
                    }
                    st.refs.remove(self.ids.name(&h.base));
                }
                Ok(name)
            }
            Rhs::Call { callee, args, .. } => {
                let f = self.func(callee)?;
                match &f.result {
                    Type::Ref {
                        mutable: m,
                        source: Some(_),
                        target: t,
                    } if *m == mutable && t.as_ref() == target => {}
                    other => {
                        return self.fail(format!(
                            "значение типа {} там, где ждут {}",
                            ir_text::ty(other),
                            ir_text::ty(ty)
                        ))
                    }
                }
                self.ref_call(st, f, args, dest)
            }
            _ => {
                self.rhs(st, r, ty)?;
                self.fail(format!("значение не подходит к типу {}", ir_text::ty(ty)))
            }
        }
    }

    /// Вызов с результатом `ref(a)`: заём аргумента параметра `a` продолжается займом
    /// результата `dest` — для чтения у параметра для чтения, изменяемым у параметра `mut`
    /// (правило 9).
    fn ref_call(&mut self, st: &mut St, f: &'m Func, args: &[Operand], dest: &str) -> R<String> {
        self.call(st, f, args)?;
        let (mutable, src) = match &f.result {
            Type::Ref {
                mutable,
                source: Some(src),
                ..
            } => (*mutable, src),
            _ => return self.fail("ожидался результат-ссылка".to_string()),
        };
        let k = f.params.iter().position(|p| p.name == *src);
        let place = match (k.and_then(|k| args.get(k)), mutable) {
            (Some(Operand::Borrow(p)), false) | (Some(Operand::BorrowMut(p)), true) => p,
            _ => {
                return self.fail(format!(
                    "вызов {}: результат {} ведёт внутрь параметра {}, а аргумент передан не заимствованием",
                    f.name,
                    ir_text::ty(&f.result),
                    src
                ))
            }
        };
        self.new_loan(st, dest, place, mutable)
    }

    /// К `return` и к концу тела все заёмы кончились, кроме займа возвращаемой ссылки
    /// (правило 8).
    fn no_loans(&self, st: &St, kept: Option<&str>, at: &str) -> R<()> {
        let n = st.loans.len();
        let fast = n == 0 || (n == 1 && kept.is_some_and(|k| self.loan(st, k).is_some()));
        if !fast || cfg!(debug_assertions) {
            let first = self
                .loans_in_order(st)
                .into_iter()
                .find(|l| Some(l.name.as_str()) != kept);
            debug_assert_eq!(fast, first.is_none(), "заёмы к {}", at);
            if let Some(l) = first {
                return self.fail(format!("заём {} не кончен к {}", l.name, at));
            }
        }
        Ok(())
    }

    /// `return` ссылки: держатель отдаёт заём, который стоит на параметре, названном в
    /// сигнатуре, или внутри него и того же вида. Ссылку на локальную переменную и перезаём
    /// вернуть нельзя (правило 8). Итог — имя этого займа.
    fn return_ref(&mut self, st: &mut St, o: &Operand) -> R<String> {
        let ty = self.result.clone();
        let (mutable, src, target) = match &ty {
            Type::Ref {
                mutable,
                source: Some(src),
                target,
            } => (*mutable, src.clone(), target.clone()),
            _ => return self.fail("ожидался результат-ссылка".to_string()),
        };
        let var_ty = Type::Ref {
            mutable,
            source: None,
            target,
        };
        let (h, moved) = match o {
            Operand::Copy(p) => (p, false),
            Operand::Move(p) => (p, true),
            _ => {
                return self.fail(format!(
                    "return: результат {} — copy или move переменной-ссылки",
                    ir_text::ty(&ty)
                ))
            }
        };
        if h.deref || !h.path.is_empty() {
            return self.fail(format!(
                "return: результат {} — copy или move переменной-ссылки",
                ir_text::ty(&ty)
            ));
        }
        match self.types.get(&h.base) {
            Some(t) => self.same_type(t, &var_ty)?,
            None => return self.fail(format!("нет переменной {}", h.base)),
        }
        if !moved && mutable {
            return self.fail(format!(
                "copy {}: тип {} не простой",
                h.base,
                ir_text::ty(&var_ty)
            ));
        }
        let l = self.holding(st, &h.base)?;
        if let Some(parent) = l.parent() {
            return self.fail(format!(
                "return: {} — перезаём через {}, а вернуть можно заём на параметре {} или внутри него",
                l.name, parent, src
            ));
        }
        if l.place.base != src {
            return match self.modes.get(&l.place.base) {
                Some(_) => self.fail(format!(
                    "return: ссылка ведёт внутрь параметра {}, а в сигнатуре — ref({})",
                    l.place.base, src
                )),
                None => self.fail(format!(
                    "return: ссылку на локальную переменную {} вернуть нельзя",
                    l.place.base
                )),
            };
        }
        Ok(l.name.clone())
    }

    // ── места ──

    fn resolve(&self, st: &St, p: &Place) -> R<(Vec<Step>, Type)> {
        self.place_path(st, p, true)
    }

    /// Путь к месту, сверенный с типами, и тип места. Значение варианта берут только там, где
    /// вариант известен. Номер элемента — переменная `i64` или число; если `indices`, у
    /// переменной-номера проверяется значение.
    fn place_path(&self, st: &St, p: &Place, indices: bool) -> R<(Vec<Step>, Type)> {
        let text = ir_text::place(p);
        // тип идёт ссылкой по пути, копируется только итог: у широкого кортежа копия на каждом
        // обращении стоила бы обхода
        let mut ty: &Type = match self.types.get(&p.base) {
            Some(t) => t,
            None => return self.fail(format!("нет переменной {}", p.base)),
        };
        if p.deref {
            // место через ссылку: держатель живого займа, путь — от места, на которое она ведёт
            ty = match ty {
                Type::Ref { target, .. } => target,
                _ => return self.fail(format!("{} — не ссылка, места {} нет", p.base, text)),
            };
            self.holding(st, &p.base)?;
        }
        let bad = || self.fail(format!("путь {} не подходит к типу", text));
        let mut steps = Vec::new();
        let mut i = 0;
        while i < p.path.len() {
            let (step, next): (Step, &Type) = match (&p.path[i], ty) {
                (Seg::Field(f), Type::Named(n, _)) if self.d.structs.contains_key(n.as_str()) => {
                    let s = self.d.structs[n.as_str()];
                    match self.d.field(n, f) {
                        Some(k) => (Step::Field(k), &s.fields[k].ty),
                        None => return bad(),
                    }
                }
                (Seg::Field(v), Type::Named(n, _)) if self.d.enums.contains_key(n.as_str()) => {
                    let e = self.d.enums[n.as_str()];
                    let vi = match self.d.variant(n, v) {
                        Some(vi) => vi,
                        None => return bad(),
                    };
                    let prefix = Place {
                        base: p.base.clone(),
                        deref: p.deref,
                        path: p.path[..i].to_vec(),
                    };
                    match self.known_variant(&prefix) {
                        Some(known) if known == vi => {}
                        Some(known) => {
                            return self.fail(format!(
                                "{}: в {} вариант {}",
                                text,
                                ir_text::place(&prefix),
                                e.variants[known].name
                            ))
                        }
                        None => {
                            return self.fail(format!(
                                "{}: вариант в {} здесь неизвестен — значение варианта берут в его ветке case или после switch, к слиянию которого дошла одна она, пока место не переписано",
                                text,
                                ir_text::place(&prefix)
                            ))
                        }
                    }
                    i += 1;
                    match (&e.variants[vi].payload, p.path.get(i)) {
                        (Payload::One(t), Some(Seg::Pos(0))) => (Step::Variant(vi, 0), t),
                        (Payload::Fields(fs), Some(Seg::Field(name))) => {
                            match self.d.payload_field(n, vi, name) {
                                Some(k) => (Step::Variant(vi, k), &fs[k].ty),
                                None => return bad(),
                            }
                        }
                        _ => return bad(),
                    }
                }
                (Seg::Pos(k), Type::Tuple(ts)) if (*k as usize) < ts.len() => {
                    (Step::Pos(*k as usize), &ts[*k as usize])
                }
                (Seg::Elem(index), Type::Array(t, _)) => {
                    if let Index::Var(v) = index {
                        if self.types.get(v) != Some(&Type::Scalar(Scalar::I64)) {
                            return self.fail(format!("номер элемента {} — не переменная i64", v));
                        }
                        if indices && self.get(st, v, &[]) != Held::Full {
                            return self.fail(format!("в номере элемента {} нет значения", v));
                        }
                        if indices {
                            let var = Place {
                                base: v.clone(),
                                deref: false,
                                path: Vec::new(),
                            };
                            self.access(st, &var, Use::Read, &format!("номер элемента {}", v))?;
                        }
                    }
                    (Step::Elem, &**t)
                }
                _ => return bad(),
            };
            steps.push(step);
            ty = next;
            i += 1;
        }
        Ok((steps, ty.clone()))
    }

    /// Объявление: у переменной один тип на всю функцию, параметр заново не объявляется.
    /// В переменной не должно остаться непростого значения.
    fn declare(&mut self, st: &mut St, name: &str, ty: &Type) -> R<()> {
        if !name_ok(name) {
            return self.fail(format!(
                "переменная {:?}: имя нельзя записать текстом IR — оно пустое или с обратной кавычкой или управляющим символом",
                name
            ));
        }
        self.check_var_type(ty)?;
        if self.modes.contains_key(name) {
            return self.fail(format!("{} — параметр, объявить его заново нельзя", name));
        }
        match self.types.get(name) {
            Some(t) if t != ty => {
                return self.fail(format!(
                    "{} уже объявлена с типом {}, а здесь {}",
                    name,
                    ir_text::ty(t),
                    ir_text::ty(ty)
                ))
            }
            Some(_) => {}
            None => {
                self.types.insert(name.to_string(), ty.clone());
            }
        }
        if let Some(at) = self
            .held_of(st, name)
            .and_then(|h| self.owned_in(h, ty, name))
        {
            return self.fail(format!(
                "в {} ещё есть непростое значение: сначала drop",
                at
            ));
        }
        // объявление заново уничтожает прежнее место: при живом заёме на нём нельзя (правило 2)
        let var = Place {
            base: name.to_string(),
            deref: false,
            path: Vec::new(),
        };
        self.access(st, &var, Use::Take, &format!("объявление {}", name))?;
        self.put_held(st, name, Held::Empty);
        // переменную непростого типа или ссылку, объявленную до if, switch или цикла, внутри
        // него заново не объявляют: иначе её место объявления зависело бы от пути
        let id = self.ids.name(name);
        if self.ordered(ty) {
            if let (Some(&was), Some(&inside)) = (st.site.get(id), self.constructs.last()) {
                if was < inside {
                    return self.fail(format!(
                        "{} объявлена до ветвления или цикла и заново внутри него — при отмене в await порядок уничтожения зависел бы от пути",
                        name
                    ));
                }
            }
        }
        if self.ordered(ty) {
            st.site.insert(id, self.next_site());
        }
        if let Type::Ref { .. } = ty {
            st.rebound.insert(id, ());
        }
        Ok(())
    }

    // ── значения ──

    fn constant(&self, c: &Const, expected: &Type) -> R<()> {
        match (c, expected) {
            (Const::Int(n), Type::Scalar(s)) if s.int_range().is_some() => match s.int_range() {
                Some((lo, hi)) if lo <= *n && *n <= hi => Ok(()),
                _ => self.fail(format!("константа {} не помещается в {}", n, s.name())),
            },
            (Const::Float(bits), Type::Scalar(s @ (Scalar::F32 | Scalar::F64))) => {
                let x = f64::from_bits(*bits);
                if !x.is_finite() {
                    return self.fail("дробная константа должна быть конечной".to_string());
                }
                if *s == Scalar::F32 && ((x as f32) as f64).to_bits() != *bits {
                    return self.fail(format!("константа {:?} — не точное значение f32", x));
                }
                Ok(())
            }
            (Const::Bool(_), Type::Scalar(Scalar::Bool))
            | (Const::Char(_), Type::Scalar(Scalar::Char))
            | (Const::Unit, Type::Unit) => Ok(()),
            _ => self.fail(format!(
                "константа не подходит к типу {}",
                ir_text::ty(expected)
            )),
        }
    }

    fn copy_of(&self, st: &St, p: &Place, expected: Option<&Type>) -> R<Type> {
        let (steps, ty) = self.resolve(st, p)?;
        if let Some(e) = expected {
            self.same_type(&ty, e)?;
        }
        if !self.d.is_copy(&ty) {
            return self.fail(format!(
                "copy {}: тип {} не простой",
                ir_text::place(p),
                ir_text::ty(&ty)
            ));
        }
        if self.held_at(st, p, &steps) != Held::Full {
            return self.fail(format!(
                "copy {}: значения нет или часть его перемещена",
                ir_text::place(p)
            ));
        }
        self.access(st, p, Use::Read, &format!("copy {}", ir_text::place(p)))?;
        Ok(ty)
    }

    fn take(&mut self, st: &mut St, p: &Place, expected: Option<&Type>) -> R<Type> {
        let (steps, ty) = self.resolve(st, p)?;
        if let Some(e) = expected {
            self.same_type(&ty, e)?;
        }
        let what = format!("move {}", ir_text::place(p));
        if p.deref {
            // через ссылку не забирают (правило 4)
            self.access(st, p, Use::Take, &what)?;
        }
        self.owned(p, "move")?;
        if steps.contains(&Step::Elem) {
            return self.fail(format!(
                "move {}: элемент массива отдельно не забирают — массив держится только целиком",
                ir_text::place(p)
            ));
        }
        if self.get(st, &p.base, &steps) != Held::Full {
            return self.fail(format!(
                "move {}: значения нет или часть его перемещена",
                ir_text::place(p)
            ));
        }
        self.access(st, p, Use::Take, &what)?;
        self.set(st, &p.base, &steps, Held::Empty)?;
        Ok(ty)
    }

    fn operand(&mut self, st: &mut St, o: &Operand, expected: &Type) -> R<()> {
        match o {
            Operand::Const(c) => self.constant(c, expected),
            Operand::Copy(p) => self.copy_of(st, p, Some(expected)).map(|_| ()),
            Operand::Move(p) => self.take(st, p, Some(expected)).map(|_| ()),
            Operand::Borrow(p) => self.fail(format!(
                "borrow {}: заимствование даёт ref, а тип — {}",
                ir_text::place(p),
                ir_text::ty(expected)
            )),
            Operand::BorrowMut(p) => self.fail(format!(
                "borrow mut {}: заимствование даёт mut ref, а тип — {}",
                ir_text::place(p),
                ir_text::ty(expected)
            )),
        }
    }

    /// Величина сдвига: целое любого типа.
    fn shift_count(&mut self, st: &mut St, o: &Operand) -> R<()> {
        let ty = match o {
            Operand::Const(Const::Int(_)) => return Ok(()),
            Operand::Copy(p) => self.copy_of(st, p, None)?,
            Operand::Move(p) => self.take(st, p, None)?,
            _ => return self.fail("величина сдвига — целое".to_string()),
        };
        match ty {
            Type::Scalar(s) if s.int_range().is_some() => Ok(()),
            _ => self.fail(format!(
                "величина сдвига типа {} — не целое",
                ir_text::ty(&ty)
            )),
        }
    }

    fn rhs(&mut self, st: &mut St, r: &Rhs, expected: &Type) -> R<()> {
        match r {
            Rhs::Use(o) => self.operand(st, o, expected),
            Rhs::Op { op, ty, args } => {
                if !op_allowed(*op, *ty) {
                    return self.fail(format!("у типа {} нет операции {}", ty.name(), op.name()));
                }
                if args.len() != op.arity() {
                    return self.fail(format!(
                        "операция {} берёт операндов: {}; дано: {}",
                        op.name(),
                        op.arity(),
                        args.len()
                    ));
                }
                for (i, a) in args.iter().enumerate() {
                    if i == 1 && matches!(op, Op::Shl | Op::Shr) {
                        self.shift_count(st, a)?;
                    } else {
                        self.operand(st, a, &Type::Scalar(*ty))?;
                    }
                }
                let result = match op {
                    Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge => Scalar::Bool,
                    _ => *ty,
                };
                self.same_type(&Type::Scalar(result), expected)
            }
            Rhs::Conv { from, to, arg } => {
                if !conv_allowed(*from, *to) {
                    return self.fail(format!(
                        "преобразования conv.{}.{} нет",
                        from.name(),
                        to.name()
                    ));
                }
                self.operand(st, arg, &Type::Scalar(*from))?;
                self.same_type(&Type::Scalar(*to), expected)
            }
            // await проверяется как обычный вызов (правило 11)
            Rhs::Call { callee, args, .. } => {
                let f = self.func(callee)?;
                if self.d.is_never(&f.result) {
                    return self.fail(format!(
                        "функцию {} с результатом — перечислением без вариантов — вызывают только инструкцией call",
                        f.name
                    ));
                }
                self.call(st, f, args)?;
                self.same_type(&f.result, expected)
            }
            Rhs::Make {
                ty, variant, args, ..
            } => {
                self.same_type(&Type::Named(ty.clone(), Vec::new()), expected)?;
                self.make(st, ty, variant.as_deref(), args.as_deref())
            }
            Rhs::Tuple(items) => match expected {
                Type::Tuple(ts) if ts.len() == items.len() => {
                    for (o, t) in items.iter().zip(ts) {
                        self.operand(st, o, t)?;
                    }
                    Ok(())
                }
                _ => self.fail(format!(
                    "кортеж не подходит к типу {}",
                    ir_text::ty(expected)
                )),
            },
            Rhs::Array(items) => match expected {
                Type::Array(t, n) if *n == items.len() as u64 => {
                    for o in items {
                        self.operand(st, o, t)?;
                    }
                    Ok(())
                }
                _ => self.fail(format!(
                    "массив не подходит к типу {}",
                    ir_text::ty(expected)
                )),
            },
        }
    }

    /// Поля по именам в порядке записи; каждое ровно один раз.
    fn named_fields(
        &mut self,
        st: &mut St,
        fields: &[Field],
        index: &HashMap<&str, usize>,
        args: &[Arg],
        what: &str,
    ) -> R<()> {
        let mut seen = vec![false; fields.len()];
        for a in args {
            let k = a
                .name
                .as_ref()
                .and_then(|name| index.get(name.as_str()).copied());
            match k {
                Some(k) if !seen[k] => {
                    seen[k] = true;
                    self.operand(st, &a.value, &fields[k].ty)?;
                }
                _ => return self.fail(format!("{}: поля указаны не так, как объявлены", what)),
            }
        }
        if seen.iter().any(|s| !s) {
            return self.fail(format!("{}: указаны не все поля", what));
        }
        Ok(())
    }

    fn make(
        &mut self,
        st: &mut St,
        ty: &str,
        variant: Option<&str>,
        args: Option<&[Arg]>,
    ) -> R<()> {
        let vname = match variant {
            None => {
                let what = format!("make {}", ty);
                let s: &'m StructDecl = match self.d.structs.get(ty) {
                    Some(s) => s,
                    None => return self.fail(format!("{}: нет такой записи", what)),
                };
                return match args {
                    Some(args) => {
                        let d = self.d;
                        self.named_fields(st, &s.fields, &d.fields[ty], args, &what)
                    }
                    None => self.fail(format!("{}: поля записи — в скобках", what)),
                };
            }
            Some(v) => v,
        };
        let what = format!("make {}.{}", ty, vname);
        let e: &'m EnumDecl = match self.d.enums.get(ty) {
            Some(e) => e,
            None => return self.fail(format!("{}: нет такого перечисления", what)),
        };
        let vi = match self.d.variant(ty, vname) {
            Some(vi) => vi,
            None => return self.fail(format!("{}: нет такого варианта", what)),
        };
        let var = &e.variants[vi];
        match (&var.payload, args) {
            (Payload::None, None) => Ok(()),
            (Payload::One(t), Some([a])) if a.name.is_none() => self.operand(st, &a.value, t),
            (Payload::Fields(fs), Some(args)) => {
                let d = self.d;
                self.named_fields(st, fs, &d.payload_fields[ty][vi], args, &what)
            }
            _ => self.fail(format!(
                "{}: значения не подходят к объявлению варианта",
                what
            )),
        }
    }

    /// Обращение к месту, пока предыдущие аргументы вызова держат заимствования: место для
    /// изменения или забираемое не пересекается ни с каким из них, место для чтения — с
    /// заимствованием для изменения. Номера элементов места читаются, поэтому и их переменные
    /// не отданы для изменения.
    /// Место аргумента не пересекается с местами, уже отданными этому вызову (правило 6
    /// шага 2). Пересечься могут только места одной переменной, а номер элемента — только с
    /// переменной, отданной для изменения: их и смотрит указатель `lent`.
    fn lent_check(&self, lent: &Lent, p: &Place, exclusive: bool) -> R<()> {
        let same = if exclusive {
            lent.all.get(&p.base)
        } else {
            lent.writers.get(&p.base)
        };
        let fast = same.is_some_and(|ks| ks.iter().any(|&k| overlaps(p, &lent.active[k].0)))
            || index_vars(p).any(|v| lent.writers.contains_key(v));
        if fast || cfg!(debug_assertions) {
            let slow = self.lent_conflict(&lent.active, p, exclusive);
            debug_assert_eq!(fast, slow.is_err(), "аргумент {:?}", p);
            slow?;
        }
        Ok(())
    }

    fn lent_conflict(&self, active: &[(Place, bool)], p: &Place, exclusive: bool) -> R<()> {
        for (q, for_mut) in active {
            if (exclusive || *for_mut) && overlaps(p, q) {
                return self.fail(format!(
                    "{} пересекается с {}, уже отданным заимствованием в этом вызове",
                    ir_text::place(p),
                    ir_text::place(q)
                ));
            }
            if *for_mut && index_vars(p).any(|v| v == q.base) {
                return self.fail(format!(
                    "номер элемента в {} берётся из {}, уже отданного для изменения в этом вызове",
                    ir_text::place(p),
                    ir_text::place(q)
                ));
            }
        }
        Ok(())
    }

    fn call(&mut self, st: &mut St, f: &'m Func, args: &[Operand]) -> R<()> {
        if args.len() != f.params.len() {
            return self.fail(format!(
                "функция {} берёт аргументов: {}; дано: {}",
                f.name,
                f.params.len(),
                args.len()
            ));
        }
        let mut lent = Lent::default();
        for (p, a) in f.params.iter().zip(args) {
            match (p.mode, a) {
                (Mode::Read, Operand::Borrow(place)) => {
                    self.lent_check(&lent, place, false)?;
                    let (steps, ty) = self.resolve(st, place)?;
                    self.same_type(&ty, &p.ty)?;
                    if self.held_at(st, place, &steps) != Held::Full {
                        return self.fail(format!(
                            "borrow {}: значения нет или часть его перемещена",
                            ir_text::place(place)
                        ));
                    }
                    let what = format!("borrow {}", ir_text::place(place));
                    self.access(st, place, Use::Read, &what)?;
                    lent.push(place, false);
                }
                (Mode::Read | Mode::Take, Operand::Copy(place)) => {
                    self.lent_check(&lent, place, false)?;
                    self.operand(st, a, &p.ty)?;
                }
                (Mode::Read | Mode::Take, Operand::Const(_)) => self.operand(st, a, &p.ty)?,
                (Mode::Mut, Operand::BorrowMut(place)) => {
                    self.lent_check(&lent, place, true)?;
                    let (steps, ty) = self.resolve(st, place)?;
                    self.same_type(&ty, &p.ty)?;
                    if !place.deref && self.modes.get(&place.base) == Some(&Mode::Read) {
                        return self.fail(format!(
                            "borrow mut {}: {} — параметр для чтения",
                            ir_text::place(place),
                            place.base
                        ));
                    }
                    if self.held_at(st, place, &steps) != Held::Full {
                        return self.fail(format!(
                            "borrow mut {}: значения нет или часть его перемещена",
                            ir_text::place(place)
                        ));
                    }
                    let what = format!("borrow mut {}", ir_text::place(place));
                    self.access(st, place, Use::Write, &what)?;
                    // вызов может поменять вариант в месте
                    self.kill_facts(place);
                    lent.push(place, true);
                }
                (Mode::Take, Operand::Move(place)) => {
                    self.lent_check(&lent, place, true)?;
                    self.operand(st, a, &p.ty)?;
                }
                _ => {
                    return self.fail(format!(
                        "вызов {}: аргумент не подходит к режиму параметра {}",
                        f.name, p.name
                    ))
                }
            }
        }
        Ok(())
    }

    // ── инструкции ──

    /// Блок; результат — достижим ли его конец. После безусловного выхода инструкций нет.
    fn block(&mut self, st: &mut St, b: &Block) -> R<bool> {
        // варианты, ставшие известными после switch в этом блоке, известны до его конца
        let mark = self.facts.len();
        let n = b.stmts.len();
        for (i, s) in b.stmts.iter().enumerate() {
            self.path.push((i + 1).to_string());
            let reach = self.stmt(st, s)?;
            self.path.pop();
            if !reach {
                if i + 1 < n {
                    self.path.push((i + 2).to_string());
                    return self.fail(
                        "инструкция недостижима: перед ней выход из блока — return, break, continue, crash, вызов функции с результатом — перечислением без вариантов — или конструкция, из которой нет выхода"
                            .to_string(),
                    );
                }
                self.truncate_facts(mark);
                return Ok(false);
            }
        }
        self.truncate_facts(mark);
        Ok(true)
    }

    #[inline(always)]
    fn nested(&mut self, label: String, st: &mut St, b: &Block) -> R<bool> {
        self.path.push(label);
        let r = self.block(st, b)?;
        self.path.pop();
        Ok(r)
    }

    /// Слияние после `if` и `switch`: состояние записано ровно тогда, когда конец достижим,
    /// и каждая дошедшая до конца ветка с ним сходится.
    #[inline(never)]
    fn join(
        &self,
        st: &mut St,
        after: &Option<State>,
        ends: Vec<(String, St)>,
        what: &str,
    ) -> R<bool> {
        match (after, ends.is_empty()) {
            (None, true) => Ok(false),
            (Some(_), true) => self.fail(format!(
                "после {} записано состояние, а ни одна ветка до конца не доходит",
                what
            )),
            (None, false) => self.fail(format!(
                "ветки {} доходят до конца, а состояние после не записано",
                what
            )),
            (Some(rec), false) => {
                let mut r = self.record(rec)?;
                let mut prev: Option<&St> = None;
                for (from, s) in &ends {
                    self.fits_state_after(prev, s, &r, &format!("в конце ветки {}", from))?;
                    prev = Some(s);
                }
                let sites: Vec<(&str, &PMap<u64>)> = ends
                    .iter()
                    .map(|(from, s)| (from.as_str(), &s.site))
                    .collect();
                let fresh =
                    self.settle_sites(&st.site, &sites, &self.live_after(&r), "в конце ветки")?;
                r.site = st.site.clone();
                for v in fresh {
                    r.site.insert(v, self.next_site());
                }
                // копии ссылок до слияния — только для сообщения о забытой копии
                if ends.iter().any(|(_, s)| s.refs.len() > 0) {
                    r.merged = Some(Rc::new(
                        ends.iter()
                            .map(|(_, s)| (s.refs.clone(), s.loans.clone()))
                            .collect(),
                    ));
                }
                *st = r;
                Ok(true)
            }
        }
    }

    /// Инструкция. Рекурсия по вложенности блоков идёт через `if`, `switch` и `loop`, и в их
    /// кадрах — только состояние ветки: проверки до веток и слияние после них, как и прочие
    /// инструкции, — в своих функциях. Так кадр на уровень вложенности не растёт.
    fn stmt(&mut self, st: &mut St, s: &Stmt) -> R<bool> {
        match s {
            Stmt::If {
                cond,
                then,
                otherwise,
                after,
            } => self.if_stmt(st, cond, then, otherwise, after),
            Stmt::Switch {
                on,
                cases,
                otherwise,
                after,
            } => self.switch(st, on, cases, otherwise.as_ref(), after),
            Stmt::Loop {
                label,
                head,
                body,
                after,
            } => self.lp(st, label, head, body, after),
            _ => self.plain(st, s),
        }
    }

    #[inline(always)]
    fn if_stmt(
        &mut self,
        st: &mut St,
        cond: &Place,
        then: &Block,
        otherwise: &Block,
        after: &Option<State>,
    ) -> R<bool> {
        self.if_cond(st, cond)?;
        self.constructs.push(self.sites.get());
        // известен после if только вариант, известный в конце каждой дошедшей ветки
        let saved = self.killed.len();
        let mut known: Option<Vec<usize>> = None;
        let mut ends = Vec::new();
        for (label, b) in [("then", then), ("else", otherwise)] {
            let mut s = st.clone();
            if self.nested(label.to_string(), &mut s, b)? {
                ends.push((label.to_string(), s));
                known
                    .get_or_insert_with(Vec::new)
                    .extend(self.killed_since(saved));
            }
            self.undo_kills(saved);
        }
        self.constructs.pop();
        self.if_end(st, after, ends, known)
    }

    /// Условие `if`: переменная `bool` со значением, читать которую не мешает заём.
    #[inline(never)]
    fn if_cond(&mut self, st: &St, cond: &Place) -> R<()> {
        let (steps, ty) = self.resolve(st, cond)?;
        self.same_type(&ty, &Type::Scalar(Scalar::Bool))?;
        if self.held_at(st, cond, &steps) != Held::Full {
            return self.fail(format!("в условии {} нет значения", ir_text::place(cond)));
        }
        let what = format!("условие {}", ir_text::place(cond));
        self.access(st, cond, Use::Read, &what)
    }

    /// Слияние после `if`.
    #[inline(never)]
    fn if_end(
        &mut self,
        st: &mut St,
        after: &Option<State>,
        ends: Vec<(String, St)>,
        known: Option<Vec<usize>>,
    ) -> R<bool> {
        if let Some(dead) = known {
            self.kill(&dead);
        }
        self.join(st, after, ends, "if")
    }

    /// Инструкции без вложенных блоков.
    #[inline(never)]
    fn plain(&mut self, st: &mut St, s: &Stmt) -> R<bool> {
        match s {
            Stmt::Local { name, ty } => {
                self.declare(st, name, ty)?;
                if let Type::Ref { .. } = ty {
                    self.unhold(st, name)?;
                }
                self.kill_facts(&Place {
                    base: name.clone(),
                    deref: false,
                    path: Vec::new(),
                });
            }
            Stmt::Define { name, ty, value } => {
                self.check_var_type(ty)?;
                if let Type::Ref { .. } = ty {
                    let loan = self.ref_rhs(st, value, ty, name)?;
                    self.declare(st, name, ty)?;
                    self.bind(st, name, &loan)?;
                } else {
                    self.rhs(st, value, ty)?;
                    self.declare(st, name, ty)?;
                    self.fill(st, name);
                }
                self.kill_facts(&Place {
                    base: name.clone(),
                    deref: false,
                    path: Vec::new(),
                });
            }
            Stmt::Assign { place, value } => self.assign(st, place, value)?,
            Stmt::Swap(a, b) => self.swap(st, a, b)?,
            Stmt::Drop(place) => {
                let what = format!("drop {}", ir_text::place(place));
                if !place.deref
                    && place.path.is_empty()
                    && matches!(self.types.get(&place.base), Some(Type::Ref { .. }))
                {
                    return self.fail(format!(
                        "{}: ссылку не уничтожают — заём кончает end {}",
                        what, place.base
                    ));
                }
                let (steps, _) = self.resolve(st, place)?;
                if place.deref {
                    // через ссылку не уничтожают (правило 4)
                    self.access(st, place, Use::Take, &what)?;
                }
                self.owned(place, "drop")?;
                if steps.contains(&Step::Elem) {
                    return self.fail(format!(
                        "drop {}: элемент массива отдельно не уничтожают — массив держится только целиком",
                        ir_text::place(place)
                    ));
                }
                if self.get(st, &place.base, &steps) == Held::Empty {
                    return self.fail(format!("drop {}: значения нет", ir_text::place(place)));
                }
                self.access(st, place, Use::Take, &what)?;
                self.set(st, &place.base, &steps, Held::Empty)?;
            }
            // await проверяется как обычный вызов (правило 11)
            Stmt::Call { callee, args, .. } => {
                let f = self.func(callee)?;
                let never = self.d.is_never(&f.result);
                if f.result != Type::Unit && !never {
                    return self.fail(format!(
                        "результат вызова {} не используется: инструкция call — для функций с результатом () или перечислением без вариантов",
                        f.name
                    ));
                }
                self.call(st, f, args)?;
                return Ok(!never);
            }
            // вложенные блоки разбирает `stmt`
            Stmt::If { .. } | Stmt::Switch { .. } | Stmt::Loop { .. } => return self.stmt(st, s),
            Stmt::Break(l) => {
                let i = match self.labels.get(l) {
                    Some(&i) => i,
                    None => return self.fail(format!("нет цикла {}", l)),
                };
                let after = match (&self.loops[i].after, &self.loops[i].after_text) {
                    (Some(a), _) => a.clone(),
                    (None, Some(text)) => self.record(text)?,
                    (None, None) => {
                        return self.fail(format!(
                            "у цикла {} не записано состояние после: выхода из него нет",
                            l
                        ))
                    }
                };
                let context = format!("на выходе из цикла {}", l);
                let prev = self.loops[i].last_exit.take();
                self.fits_state_after(prev.as_ref(), st, &after, &context)?;
                // порядок объявления переменных тела, которые держат значение после цикла, один на
                // всех выходах; какие это переменные — один раз на цикл
                let live = match &self.loops[i].exit_live {
                    Some(live) => live.clone(),
                    None => {
                        let all = self.live_after(&after);
                        let head = &self.loops[i].head.site;
                        let inside: Vec<usize> = all
                            .iter()
                            .copied()
                            .filter(|v| head.get(*v).is_none())
                            .collect();
                        let live = Rc::new((all, inside));
                        self.loops[i].exit_live = Some(live.clone());
                        live
                    }
                };
                // места переменных тела те же, что на прошлом выходе, — и порядок тот же
                let same = prev
                    .as_ref()
                    .is_some_and(|p| Self::same_sites(&p.site, &st.site, &live.1));
                if !same {
                    let head = self.loops[i].head.site.clone();
                    let first = self.loops[i].exit_sites.clone();
                    let mut ends: Vec<(&str, &PMap<u64>)> = Vec::new();
                    if let Some(f) = &first {
                        ends.push(("первый выход", f));
                    }
                    ends.push(("через break", &st.site));
                    let order = self.settle_sites(&head, &ends, &live.0, &context)?;
                    if self.loops[i].exit.is_none() {
                        let mut m = PMap::default();
                        for (k, v) in order.iter().enumerate() {
                            m.insert(*v, k as u64);
                        }
                        self.loops[i].exit_sites = Some(m);
                        self.loops[i].exit = Some(order);
                    }
                }
                self.loops[i]
                    .exits
                    .push((st.refs.clone(), st.loans.clone()));
                self.loops[i].after = Some(after);
                self.loops[i].last_exit = Some(st.clone());
                return Ok(false);
            }
            Stmt::Continue(l) => {
                let i = match self.labels.get(l) {
                    Some(&i) if i < self.loops.len() => i,
                    _ => return self.fail(format!("нет цикла {}", l)),
                };
                let head = self.loops[i].head.clone();
                let prev = self.loops[i].last_next.take();
                self.fits_state_after(
                    prev.as_ref(),
                    st,
                    &head,
                    &format!("при переходе к следующему проходу цикла {}", l),
                )?;
                self.loops[i].last_next = Some(st.clone());
                return Ok(false);
            }
            Stmt::Return(value) => {
                match value {
                    None if self.result != Type::Unit => {
                        return self.fail(format!(
                            "return без значения, а результат {}",
                            ir_text::ty(&self.result)
                        ))
                    }
                    None => {}
                    Some(o) if matches!(self.result, Type::Ref { .. }) => {
                        let kept = self.return_ref(st, o)?;
                        self.no_owned(st)?;
                        self.no_loans(st, Some(&kept), "return")?;
                        return Ok(false);
                    }
                    Some(o) => {
                        let r = self.result.clone();
                        self.operand(st, o, &r)?;
                    }
                }
                self.no_owned(st)?;
                self.no_loans(st, None, "return")?;
                return Ok(false);
            }
            Stmt::Crash(_) => return Ok(false),
            Stmt::End(r) => self.end(st, r)?,
        }
        Ok(true)
    }

    fn assign(&mut self, st: &mut St, place: &Place, value: &Rhs) -> R<()> {
        let text = ir_text::place(place);
        // номера элементов места читаются до правой части
        let (steps, ty) = self.resolve(st, place)?;
        if let Type::Ref { .. } = ty {
            // переменная-ссылка получает другой заём; прежний теряет держателя
            let loan = self.ref_rhs(st, value, &ty, &place.base)?;
            self.declared_here(st, &place.base, &format!("запись в {}", text))?;
            self.bind(st, &place.base, &loan)?;
            self.kill_facts(place);
            return Ok(());
        }
        if !place.deref && self.modes.get(&place.base) == Some(&Mode::Read) {
            return self.fail(format!(
                "запись в {}: {} — параметр для чтения",
                text, place.base
            ));
        }
        self.rhs(st, value, &ty)?;
        // правая часть могла сделать вариант на пути неизвестным: сверка ещё раз, номера уже прочитаны
        self.place_path(st, place, false)?;
        self.access(st, place, Use::Write, &format!("запись в {}", text))?;
        match steps.iter().position(|s| *s == Step::Elem) {
            Some(first) => {
                if self.held_at(st, place, &steps[..first]) != Held::Full {
                    return self.fail(format!(
                        "запись в {}: массива нет или часть пути к нему перемещена",
                        text
                    ));
                }
                if !self.d.is_copy(&ty) {
                    return self.fail(format!(
                        "запись в {}: непростое значение в элементе массива не заменить — его нельзя отдельно забрать или уничтожить",
                        text
                    ));
                }
            }
            None => {
                for j in 0..steps.len() {
                    if self.held_at(st, place, &steps[..j]) == Held::Empty {
                        return self.fail(format!(
                            "запись в {}: нет значения, частью которого оно было бы",
                            text
                        ));
                    }
                }
                let old = self.held_at(st, place, &steps);
                if let Some(at) = self.owned_in(&old, &ty, &text) {
                    return self.fail(format!(
                        "в {} ещё есть непростое значение: сначала drop",
                        at
                    ));
                }
                if !place.deref && !self.d.is_copy(&ty) {
                    self.declared_here(st, &place.base, &format!("запись в {}", text))?;
                }
                if !place.deref && self.modes.get(&place.base) != Some(&Mode::Mut) {
                    self.set(st, &place.base, &steps, Held::Full)?;
                }
            }
        }
        self.kill_facts(place);
        Ok(())
    }

    /// `swap a, b`: значения двух мест одного типа меняются местами, и ни одно место не пустеет,
    /// поэтому так заменяют непростой элемент массива и непростую часть параметра `mut`.
    /// Состояние владения не меняется; варианты обоих мест становятся неизвестны.
    fn swap(&mut self, st: &mut St, a: &Place, b: &Place) -> R<()> {
        let text = format!("swap {}, {}", ir_text::place(a), ir_text::place(b));
        // номера элементов обоих мест читаются слева направо
        let (sa, ta) = self.resolve(st, a)?;
        let (sb, tb) = self.resolve(st, b)?;
        if ta != tb {
            return self.fail(format!(
                "{}: типы {} и {} разные",
                text,
                ir_text::ty(&ta),
                ir_text::ty(&tb)
            ));
        }
        if let Type::Ref { .. } = ta {
            return self.fail(format!(
                "{}: ссылки местами не меняют — в опыте шага 3 их переносят move",
                text
            ));
        }
        for (p, steps) in [(a, &sa), (b, &sb)] {
            if !p.deref && self.modes.get(&p.base) == Some(&Mode::Read) {
                return self.fail(format!("{}: {} — параметр для чтения", text, p.base));
            }
            // элемент массива держится вместе с массивом: на месте весь путь до массива
            let upto = steps
                .iter()
                .position(|s| *s == Step::Elem)
                .unwrap_or(steps.len());
            if self.held_at(st, p, &steps[..upto]) != Held::Full {
                return self.fail(format!(
                    "{}: в {} нет значения целиком",
                    text,
                    ir_text::place(p)
                ));
            }
            self.access(st, p, Use::Write, &format!("swap {}", ir_text::place(p)))?;
        }
        self.kill_facts(a);
        self.kill_facts(b);
        Ok(())
    }

    /// `switch`. Рекурсия идёт через `block`, поэтому здесь — только ветки, а проверка меток и
    /// слияние — в своих функциях: кадр на уровень вложенности не растёт.
    #[inline(always)]
    fn switch(
        &mut self,
        st: &mut St,
        on: &Place,
        cases: &[Case],
        otherwise: Option<&Block>,
        after: &Option<State>,
    ) -> R<bool> {
        let labels = self.switch_labels(st, on, cases, otherwise)?;
        self.constructs.push(self.sites.get());
        // известен после switch только вариант, известный в конце каждой дошедшей ветки
        let saved = self.killed.len();
        let mut known: Option<Vec<usize>> = None;
        let mut ends = Vec::new();
        // у каждой дошедшей до слияния ветки — её вариант, если он известен и в её конце
        let mut kept: Vec<Option<usize>> = Vec::new();
        for (c, (label, vi)) in cases.iter().zip(labels) {
            let mark = self.facts.len();
            if let Some(vi) = vi {
                self.push_fact(on.clone(), vi);
            }
            let mut s = st.clone();
            let reach = self.nested(label.clone(), &mut s, &c.body)?;
            let own = vi.filter(|_| self.facts.get(mark).is_some_and(|f| f.live));
            self.truncate_facts(mark);
            if reach {
                ends.push((label, s));
                kept.push(own);
                known
                    .get_or_insert_with(Vec::new)
                    .extend(self.killed_since(saved));
            }
            self.undo_kills(saved);
        }
        if let Some(b) = otherwise {
            let mut s = st.clone();
            if self.nested("else".to_string(), &mut s, b)? {
                ends.push(("else".to_string(), s));
                kept.push(None);
                known
                    .get_or_insert_with(Vec::new)
                    .extend(self.killed_since(saved));
            }
            self.undo_kills(saved);
        }
        self.constructs.pop();
        self.switch_end(st, on, after, ends, kept, known)
    }

    /// Слияние после `switch`: что стало неизвестным в дошедших ветках, сверка с записанным и
    /// вариант, известный после него.
    #[inline(never)]
    fn switch_end(
        &mut self,
        st: &mut St,
        on: &Place,
        after: &Option<State>,
        ends: Vec<(String, St)>,
        kept: Vec<Option<usize>>,
        known: Option<Vec<usize>>,
    ) -> R<bool> {
        if let Some(dead) = known {
            self.kill(&dead);
        }
        let reach = self.join(st, after, ends, "switch")?;
        // до слияния дошла одна ветка `case V`, и место в ней не переписано: вариант известен
        // и после switch, до конца блока
        if let [Some(vi)] = kept.as_slice() {
            self.push_fact(on.clone(), *vi);
        }
        Ok(reach)
    }

    /// Проверки `switch` до веток: место, тип, метки и полнота. Итог — имя каждой ветки для
    /// сообщений и её вариант.
    #[inline(never)]
    fn switch_labels(
        &mut self,
        st: &St,
        on: &Place,
        cases: &[Case],
        otherwise: Option<&Block>,
    ) -> R<Vec<(String, Option<usize>)>> {
        let text = ir_text::place(on);
        let (steps, ty) = self.resolve(st, on)?;
        let held = self.held_at(st, on, &steps);
        if held != Held::Empty {
            self.access(st, on, Use::Read, &format!("switch {}", text))?;
        }
        let e: Option<&'m EnumDecl> = match &ty {
            Type::Named(n, _) => self.d.enums.get(n.as_str()).copied(),
            _ => None,
        };
        // сколько значений у типа
        let total: i128 = match (&ty, e) {
            (_, Some(e)) => e.variants.len() as i128,
            (Type::Scalar(Scalar::Bool), _) => 2,
            // скалярные значения Unicode: все кодовые точки без суррогатов
            (Type::Scalar(Scalar::Char), _) => 0x11_0000 - 0x800,
            (Type::Scalar(s), _) => match s.int_range() {
                Some((lo, hi)) => hi - lo + 1,
                None => return self.fail(format!("switch по {} типа {} нельзя", text, s.name())),
            },
            _ => {
                return self.fail(format!(
                    "switch по {} типа {} нельзя",
                    text,
                    ir_text::ty(&ty)
                ))
            }
        };
        // у варианта части могут быть перемещены: switch смотрит только вариант
        if held == Held::Empty || (e.is_none() && held != Held::Full) {
            return self.fail(format!("в switch {} нет значения", text));
        }
        let mut labels: Vec<(String, Option<usize>)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for c in cases {
            let (key, vi) = match (&c.label, e, &ty) {
                (CaseLabel::Variant(v), Some(e), _) => match self.d.variant(&e.name, v) {
                    Some(vi) => (v.clone(), Some(vi)),
                    None => return self.fail(format!("case {}: такого варианта нет", v)),
                },
                (CaseLabel::Value(Const::Int(n)), None, Type::Scalar(s))
                    if s.int_range().is_some() =>
                {
                    match s.int_range() {
                        Some((lo, hi)) if lo <= *n && *n <= hi => (n.to_string(), None),
                        _ => {
                            return self.fail(format!(
                                "case {}: значение не помещается в {}",
                                n,
                                s.name()
                            ))
                        }
                    }
                }
                (CaseLabel::Value(Const::Char(ch)), None, Type::Scalar(Scalar::Char)) => {
                    (format!("{:?}", ch), None)
                }
                (CaseLabel::Value(Const::Bool(b)), None, Type::Scalar(Scalar::Bool)) => {
                    (b.to_string(), None)
                }
                _ => return self.fail(format!("метка case не подходит к switch {}", text)),
            };
            if !seen.insert(key.clone()) {
                return self.fail(format!("case {} повторён", key));
            }
            labels.push((format!("case {}", key), vi));
        }
        let complete = labels.len() as i128 == total;
        match (otherwise.is_some(), complete) {
            (true, true) => {
                return self.fail(format!(
                    "else в switch {} недостижим: ветки покрывают все значения",
                    text
                ))
            }
            (false, false) => {
                return self.fail(format!(
                    "switch {} неполон: ветки покрывают не все значения, а else нет",
                    text
                ))
            }
            _ => {}
        }
        Ok(labels)
    }

    /// Цикл. Рекурсия идёт через `block`, поэтому здесь — только состояние тела, а сверки до
    /// и после него — в своих функциях: кадр на уровень вложенности не растёт.
    #[inline(always)]
    fn lp(
        &mut self,
        st: &mut St,
        label: &str,
        head: &State,
        body: &Block,
        after: &Option<State>,
    ) -> R<bool> {
        let mut sb = self.enter_loop(st, label, head, body, after)?;
        let reach = self.nested(format!("loop {}", label), &mut sb, body)?;
        self.leave_loop(st, label, sb, reach)
    }

    /// Вход в цикл: метка, записанный заголовок и то, что тело делает неизвестным. Итог —
    /// состояние в начале прохода.
    #[inline(never)]
    fn enter_loop(
        &mut self,
        st: &St,
        label: &str,
        head: &State,
        body: &Block,
        after: &Option<State>,
    ) -> R<St> {
        if !name_ok(label) {
            return self.fail(format!(
                "метка цикла {:?}: имя нельзя записать текстом IR — оно пустое или с обратной кавычкой или управляющим символом",
                label
            ));
        }
        if self.labels.contains_key(label) {
            return self.fail(format!("цикл {} вложен в цикл с той же меткой", label));
        }
        let mut h = self.record(head)?;
        self.fits_state(st, &h, &format!("на входе в цикл {}", label))?;
        // в начале прохода объявлено то, что объявлено до цикла: тело не объявляет заново
        // переменные непростого типа и ссылки, объявленные до него
        h.site = st.site.clone();
        if st.refs.len() > 0 {
            h.merged = Some(Rc::new(vec![(st.refs.clone(), st.loans.clone())]));
        }
        let context = format!("на входе в цикл {}:", label);
        for v in self.live_after(&h) {
            if st.site.get(v).is_none() {
                return self.fail(format!(
                    "{} {} держит значение, а не объявлена",
                    context,
                    self.ids.text(v)
                ));
            }
        }
        // варианты, которые тело может сделать неизвестными, неизвестны уже в начале прохода.
        // Варианты, известные при входе во внешний цикл, он уже проверил по своему телу, а оно
        // включает и это: тело обходят, только если с тех пор стал известен новый вариант
        let from = self.loops.last().map_or(0, |f| f.facts);
        let fresh = self
            .facts
            .get(from..)
            .is_some_and(|fs| fs.iter().any(|f| f.live));
        if fresh || cfg!(debug_assertions) {
            let mut ws = Vec::new();
            written(body, &mut ws);
            let before = self.killed.len();
            for w in &ws {
                self.kill_facts(w);
            }
            debug_assert!(
                fresh || self.killed.len() == before,
                "цикл {}: тело делает неизвестным вариант, известный до внешнего цикла",
                label
            );
        }
        self.constructs.push(self.sites.get());
        self.labels.insert(label.to_string(), self.loops.len());
        self.loops.push(LoopFrame {
            label: label.to_string(),
            head: h.clone(),
            after_text: after.clone(),
            after: None,
            facts: self.facts.len(),
            exit: None,
            exits: Vec::new(),
            last_exit: None,
            last_next: None,
            exit_live: None,
            exit_sites: None,
        });
        Ok(h)
    }

    /// Выход из цикла: конец тела сходится с заголовком, а после цикла — состояние первого
    /// выхода.
    #[inline(never)]
    fn leave_loop(&mut self, st: &mut St, label: &str, sb: St, reach: bool) -> R<bool> {
        if reach {
            let (head, prev) = match self.loops.last_mut() {
                Some(f) => (f.head.clone(), f.last_next.take()),
                None => return self.fail("цикл потерян".to_string()),
            };
            self.path.push(format!("loop {}", label));
            self.fits_state_after(
                prev.as_ref(),
                &sb,
                &head,
                &format!("в конце тела цикла {} — перед следующим проходом", label),
            )?;
            self.path.pop();
        }
        let frame = match self.loops.pop() {
            Some(f) => f,
            None => return self.fail("цикл потерян".to_string()),
        };
        self.labels.remove(&frame.label);
        self.constructs.pop();
        match (frame.after, frame.after_text.is_some()) {
            (Some(mut a), _) => {
                // после цикла объявлено то, что до него, и переменные тела, которые держат
                // значение после цикла, — в порядке объявления
                a.site = frame.head.site.clone();
                for v in frame.exit.unwrap_or_default() {
                    a.site.insert(v, self.next_site());
                }
                if frame.exits.iter().any(|(r, _)| r.len() > 0) {
                    a.merged = Some(Rc::new(frame.exits));
                }
                *st = a;
                Ok(true)
            }
            (None, true) => self.fail(format!(
                "после цикла {} записано состояние, а выхода из него нет",
                label
            )),
            (None, false) => Ok(false),
        }
    }
}
