//! Объявления проверщика: типы, интерфейсы, реализации и сигнатуры — и то, что из них следует.
//!
//! Имена сводятся к номерам один раз, дальше сравниваются номера (`types.rs`). Правила — план
//! шага 4 (`spec/core-interfaces.md`), раздел 4, пункты 1–5, и раздел 5; в скобках у проверок —
//! код такой же ошибки в Rust. Порядок такой: имена, затем всё записанное в объявлениях, затем
//! их строение и указатель реализаций, и только потом то, что требует искать реализации:
//! ограничения, полнота, сигнатуры, простота полей и граница требований.

use super::types::{
    Arg, Args, Ifc, Index, Item, Node, Rq, Set, Subst, Table, Ty, WORK, WORK_PER_NODE,
};
use super::{check_name, decl_err, func_name_ok, name_ok, Step, R, REF_PLACES};
use crate::ir::*;
use crate::ir_text;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::ops::Range;
use std::rc::Rc;

/// Сколько реализаций подряд применяет доказательство ограничения (план, раздел 3; так же Rust,
/// ошибка E0275).
const PROOF_DEPTH: usize = 128;

/// Сколько узлов типа и пунктов требований называет сообщение: типы, построенные подстановкой,
/// бывают огромными.
const SHOWN: usize = 200;

/// Приостановка: свойство, которое помечает `await`.
const SUSPEND: &str = "suspend";

/// `Drop` придёт в части 6 шага вместе с требованиями уничтожения.
const DROP_LATER: &str =
    "std.Drop — шаг 4, часть 6 (spec/core-interfaces.md): проверщик пока не принимает";

// ───────── объявления ─────────

/// Область параметров обобщения: свои у объявления, а у метода снаружи — ещё параметры его
/// интерфейса или реализации.
#[derive(Debug, Default)]
pub(super) struct Scope<'m> {
    outer: Option<Rc<Scope<'m>>>,
    names: HashMap<&'m str, usize>,
    /// Чем здесь служит `Self`: в интерфейсе — параметром, в реализации — её типом.
    self_ty: Option<Ty>,
    /// Есть ли параметры — свои или снаружи; `Self` интерфейса — тоже параметр.
    generic: bool,
}

impl Scope<'_> {
    fn param(&self, name: &str) -> Option<usize> {
        let own = self.names.get(name).copied();
        own.or_else(|| self.outer.as_ref().and_then(|o| o.param(name)))
    }
}

/// Чем служит параметр обобщения.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    /// `Self` интерфейса: его ограничение — сам интерфейс.
    SelfType,
    Type,
    /// Переменная требований.
    Reqs,
}

/// Ограничение: интерфейс и граница требований его методов — `T: std.Eq uses (…)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Bound {
    iface: Ifc,
    /// Граница, как она записана: пункты `(U as I).m` в ней не раскрыты. `None` — её нет.
    uses: Option<Set>,
}

/// Параметр обобщения. Номера — по всему модулю, у одного объявления — подряд.
#[derive(Debug)]
struct Param<'m> {
    name: &'m str,
    kind: Kind,
    /// Ограничения параметра типа.
    bounds: Vec<Bound>,
    /// Запреты переменной требований.
    without: HashSet<Rq>,
}

/// Чем записаны части: ничем, одним безымянным значением или полями.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Form {
    None,
    One,
    Fields,
}

/// Части записи или значения одного варианта.
#[derive(Debug)]
pub(super) struct Group<'m> {
    /// Имя варианта; у записи — пусто.
    pub(super) name: &'m str,
    pub(super) form: Form,
    names: Vec<&'m str>,
    pub(super) index: HashMap<&'m str, usize>,
    types: Vec<Ty>,
    /// Разные типы частей и сколько частей каждого: у кого параметров нет и у кого есть.
    /// Непростые части считают по ним, а не перебором частей у каждого типа с аргументами.
    closed: Vec<(Ty, usize)>,
    open: Vec<(Ty, usize)>,
    /// Сколько непростых частей среди тех, где параметров нет.
    closed_owned: OnceCell<usize>,
}

/// Запись или перечисление.
#[derive(Debug)]
struct TypeDecl<'m> {
    name: &'m str,
    generics: &'m [Generic],
    /// Объявлен в прелюдии.
    std: bool,
    is_enum: bool,
    /// Номер первого параметра обобщения.
    first: usize,
    /// Номера вариантов; у записи пусто.
    variants: HashMap<&'m str, usize>,
    /// У записи одна группа — поля, у перечисления — по группе на вариант.
    groups: Vec<Group<'m>>,
}

/// Заголовок функции или метода.
#[derive(Debug)]
pub(super) struct Sig<'m> {
    pub(super) func: &'m Func,
    /// Номер первого параметра обобщения; их столько, сколько записано.
    first: usize,
    pub(super) scope: Rc<Scope<'m>>,
    pub(super) params: Vec<Ty>,
    pub(super) result: Ty,
    /// Параметр, внутрь которого ведёт результат-ссылка опыта шага 3.
    pub(super) source: Option<&'m str>,
    uses: Vec<Rq>,
    without: Vec<Rq>,
    contract: OnceCell<Contract>,
}

impl Sig<'_> {
    fn generics(&self) -> Range<usize> {
        self.first..self.first + self.func.generics.len()
    }
}

#[derive(Debug)]
struct Iface<'m> {
    decl: &'m InterfaceDecl,
    std: bool,
    /// Номер параметра `Self`; за ним подряд — параметры интерфейса.
    self_param: usize,
    supers: Vec<Bound>,
    methods: Vec<Sig<'m>>,
    index: HashMap<&'m str, usize>,
    /// Методы без реализации по умолчанию: их определяет каждая реализация.
    required: Vec<&'m str>,
}

#[derive(Debug)]
struct Impl<'m> {
    decl: &'m ImplDecl,
    std: bool,
    /// Где — для сообщений: `реализация I для T` или `собственные методы T`.
    at: String,
    first: usize,
    iface: Option<Ifc>,
    for_type: Ty,
    /// Заголовок: тип и аргументы интерфейса.
    head: Args,
    methods: Vec<Sig<'m>>,
    index: HashMap<&'m str, usize>,
}

impl Impl<'_> {
    fn generics(&self) -> Range<usize> {
        self.first..self.first + self.decl.generics.len()
    }
}

/// Чем доказано, что тип реализует интерфейс.
#[derive(Debug, Clone)]
pub(super) enum Proof {
    /// Ограничением параметра — самим или требуемым его интерфейсом.
    Bound,
    /// Встроенным правилом: простота скаляров и ссылок для чтения; `Copy`, `Eq` и `Ord` у
    /// кортежей и массивов — по элементам.
    Builtin,
    /// Реализацией: её номер и аргументы её параметров.
    Impl(usize, Args),
}

/// Требования и запреты функции после сведения: переменные и методы параметров — пунктами, всё
/// известное — службами и свойствами.
#[derive(Debug, Default)]
pub(super) struct Contract {
    pub(super) uses: HashSet<Rq>,
    pub(super) without: HashSet<Rq>,
}

/// Вызываемое: сигнатура с аргументами этого вызова.
#[derive(Debug)]
pub(super) struct Target<'m> {
    /// `функция` или `метод` и имя — для сообщений.
    pub(super) kind: &'static str,
    pub(super) name: String,
    pub(super) func: &'m Func,
    pub(super) params: Vec<Ty>,
    pub(super) result: Ty,
    pub(super) source: Option<&'m str>,
    pub(super) uses: Set,
    pub(super) without: Set,
    /// Требование, из-за которого вызов помечают `await`.
    pub(super) suspends: Option<Rq>,
}

/// Ключ вызываемого: одно и то же с одними аргументами сводится один раз.
#[derive(Debug, PartialEq, Eq, Hash)]
enum Key<'m> {
    Func(usize, Args),
    Inherent(Ty, &'m str, Args),
    Iface(Ty, Ifc, &'m str, Args),
}

/// Запомненный итог и сколько реализаций подряд пришлось для него применить.
type Known<T> = (T, usize);

/// Чем доказано, что тип реализует интерфейс: внутри `None` — не реализует, снаружи — ищется
/// сейчас.
type Proofs = HashMap<(Ty, Ifc), Option<Known<Option<Proof>>>>;

/// Требования, собранные у пункта и у тех, кто ему нужен.
#[derive(Default)]
struct Gathered {
    /// Что остаётся пунктом — и что раскрыто раньше.
    out: Vec<Rq>,
    sets: Vec<Set>,
    /// Сколько реализаций подряд пришлось применить.
    depth: usize,
    /// Здесь не всё: часть собрана раньше у другого пункта и придёт вместе с ним.
    partial: bool,
}

impl Gathered {
    fn set(&mut self, set: Set, depth: usize) {
        self.sets.push(set);
        self.depth = self.depth.max(depth);
    }

    /// Меньшее дописывается к большему: у длинной цепочки собранное не копируется на каждом шаге.
    fn add(&mut self, mut other: Gathered) {
        if self.out.len() < other.out.len() {
            std::mem::swap(&mut self.out, &mut other.out);
        }
        if self.sets.len() < other.sets.len() {
            std::mem::swap(&mut self.sets, &mut other.sets);
        }
        self.out.append(&mut other.out);
        self.sets.append(&mut other.sets);
        self.depth = self.depth.max(other.depth);
        self.partial |= other.partial;
    }
}

/// Запомненные итоги: о чём спрашивали — что ответили.
type Memo<K, T> = RefCell<HashMap<K, Known<T>>>;

/// Что обещают ограничения параметра: интерфейсы — и те, которых они требуют, — и у каждого
/// границы, в которых лежат требования его методов.
type Promised = HashMap<Ifc, Vec<Set>>;

/// Требование и запрет, которые могут встретиться, — и все такие пары у набора требований и
/// набора запретов.
type Meeting = (Rq, Rq);
type Meetings = HashMap<(Set, Set), Rc<[Meeting]>>;

pub(super) struct Decls<'m> {
    t: RefCell<Table<'m>>,
    /// Читаются объявления прелюдии: имён программы они не видят.
    declaring_std: bool,
    params: Vec<Param<'m>>,
    types: Vec<TypeDecl<'m>>,
    type_ids: HashMap<&'m str, usize>,
    ifaces: Vec<Iface<'m>>,
    iface_ids: HashMap<&'m str, usize>,
    impls: Vec<Impl<'m>>,
    funcs: Vec<Sig<'m>>,
    func_ids: HashMap<&'m str, usize>,
    /// Реализации по заголовкам — на каждый интерфейс.
    heads: Vec<Index>,
    /// Собственные методы: по имени метода — реализации по типу.
    inherent: HashMap<&'m str, Index>,
    /// Языковые интерфейсы со встроенными правилами: `Copy`, `Eq` и `Ord`.
    copy: Ifc,
    eq: Ifc,
    ord: Ifc,
    suspend: Rq,
    pub(super) crash: Rq,
    proofs: RefCell<Proofs>,
    /// Сколько реализаций уже применено на пути к тому, что ищется сейчас, и докуда дошёл поиск.
    level: Cell<usize>,
    reach: Cell<usize>,
    /// Что обещают ограничения параметра.
    promised: RefCell<HashMap<usize, Rc<Promised>>>,
    /// Простой ли тип — по номеру типа.
    simple: RefCell<Vec<Option<bool>>>,
    /// Сколько непростых частей в группе у типа с аргументами и у кортежа.
    owned: RefCell<HashMap<(Ty, usize), usize>>,
    /// Типы частей у типов с аргументами.
    children: RefCell<HashMap<(Ty, usize, usize), Ty>>,
    /// Типы, у которых ограничения параметров выполнены.
    fit: RefCell<HashSet<Ty>>,
    targets: RefCell<HashMap<Key<'m>, Rc<Target<'m>>>>,
    meetings: RefCell<Meetings>,
    /// Требования пункта и готового набора — раскрытые.
    opened: Memo<Rq, Set>,
    raised: Memo<Set, Set>,
    /// Первое требование набора, которое не укладывается в другой набор.
    excess: Memo<(Set, Set), Option<Rq>>,
    /// Что требуют интерфейсы, реализованные типом, — уже доказанное у него (`check_impl`).
    implied: RefCell<HashSet<(Ty, Bound)>>,
    /// Поиск, который не кончился: требует сам себя или превысил предел. Ответа «не реализует»
    /// он не даёт, поэтому модуль отвергнут, кто бы ни спрашивал.
    trouble: RefCell<Option<String>>,
}

/// Имя и вид параметра обобщения.
fn param_of(g: &Generic) -> (&str, Kind) {
    match g {
        Generic::Type { name, .. } => (name, Kind::Type),
        Generic::Reqs { name, .. } => (name, Kind::Reqs),
    }
}

/// Аргументов обобщения столько, сколько параметров, и каждый своего вида: параметру типа — тип,
/// переменной требований — набор.
fn kinds_match(generics: &[Generic], args: &[GenArg]) -> Result<(), String> {
    if generics.len() != args.len() {
        return Err(format!(
            "аргументов обобщения {}, а параметров {}",
            args.len(),
            generics.len()
        ));
    }
    for (g, a) in generics.iter().zip(args) {
        match (param_of(g), a) {
            ((n, Kind::Reqs), GenArg::Type(_)) => {
                return Err(format!("{} — переменная требований, а аргумент — тип", n))
            }
            ((n, Kind::Type), GenArg::Reqs(_)) => {
                return Err(format!(
                    "{} — параметр типа, а аргумент — набор требований",
                    n
                ))
            }
            _ => {}
        }
    }
    Ok(())
}

/// Без повторов, в порядке первого появления. Повтор ничего не меняет, а стоил бы работы каждой
/// реализации и каждому вызову.
fn distinct<T: Copy + Eq + Hash>(items: Vec<T>) -> Vec<T> {
    let mut seen = HashSet::new();
    items.into_iter().filter(|x| seen.insert(*x)).collect()
}

/// Первый узел, с которого обход возвращается к самому себе; `next` — куда ведёт узел.
fn find_cycle(n: usize, next: &dyn Fn(usize) -> Vec<usize>) -> Option<usize> {
    // 1 — узел в обходе, 2 — пройден
    let mut mark = vec![0u8; n];
    for start in 0..n {
        if mark[start] != 0 {
            continue;
        }
        mark[start] = 1;
        let mut stack = vec![(start, next(start))];
        while let Some((node, rest)) = stack.last_mut() {
            match rest.pop() {
                Some(to) if mark[to] == 1 => return Some(to),
                Some(to) if mark[to] == 0 => {
                    mark[to] = 1;
                    stack.push((to, next(to)));
                }
                Some(_) => {}
                None => {
                    mark[*node] = 2;
                    stack.pop();
                }
            }
        }
    }
    None
}

impl<'m> Decls<'m> {
    /// Объявления модуля `m`. `std` — модуль прелюдии, на объявления которого он ссылается; у
    /// самой прелюдии его нет. `steps` — число шагов работы вместо обычного бюджета.
    pub(super) fn new(std: Option<&'m Module>, m: &'m Module, steps: Option<u64>) -> R<Self> {
        let modules: Vec<(&'m Module, bool)> = match std {
            Some(s) => vec![(s, true), (m, false)],
            None => vec![(m, true)],
        };
        let mut table = Table::new(steps);
        let none: Args = Rc::new([]);
        let suspend = table.rq(Item::Name(SUSPEND));
        let crash = table.rq(Item::Crash);
        let nowhere = table.ifc(usize::MAX, none.clone());
        let mut d = Decls {
            t: RefCell::new(table),
            declaring_std: false,
            params: Vec::new(),
            types: Vec::new(),
            type_ids: HashMap::new(),
            ifaces: Vec::new(),
            iface_ids: HashMap::new(),
            impls: Vec::new(),
            funcs: Vec::new(),
            func_ids: HashMap::new(),
            heads: Vec::new(),
            inherent: HashMap::new(),
            copy: nowhere,
            eq: nowhere,
            ord: nowhere,
            suspend,
            crash,
            proofs: RefCell::new(HashMap::new()),
            level: Cell::new(0),
            reach: Cell::new(0),
            promised: RefCell::new(HashMap::new()),
            simple: RefCell::new(Vec::new()),
            owned: RefCell::new(HashMap::new()),
            children: RefCell::new(HashMap::new()),
            fit: RefCell::new(HashSet::new()),
            targets: RefCell::new(HashMap::new()),
            meetings: RefCell::new(HashMap::new()),
            opened: Memo::default(),
            raised: Memo::default(),
            excess: Memo::default(),
            implied: RefCell::new(HashSet::new()),
            trouble: RefCell::new(None),
        };
        for (module, std) in &modules {
            d.names(module, *std)?;
        }
        let lang = |name: &str| match d.iface_ids.get(name) {
            Some(&id) => Ok(d.t.borrow_mut().ifc(id, none.clone())),
            None => decl_err("модуль", format!("в прелюдии нет интерфейса {}", name)),
        };
        let (copy, eq, ord) = (lang("std.Copy")?, lang("std.Eq")?, lang("std.Ord")?);
        (d.copy, d.eq, d.ord) = (copy, eq, ord);
        for (module, std) in &modules {
            d.declaring_std = *std;
            for decl in &module.decls {
                d.declare(decl)?;
            }
        }
        d.check_shape()?;
        d.check_rules(std.is_none())?;
        Ok(d)
    }

    // ── имена ──

    /// Имена типов, интерфейсов и функций модуля. Имена `std.…` объявляет только прелюдия, и
    /// только такие.
    fn names(&mut self, m: &'m Module, std: bool) -> R<()> {
        if m.version != VERSION {
            return decl_err(
                "модуль",
                format!("версия IR {} не поддерживается", m.version),
            );
        }
        for decl in &m.decls {
            let (what, name): (&str, &'m str) = match decl {
                Decl::Struct(s) => ("тип", &s.name),
                Decl::Enum(e) => ("тип", &e.name),
                Decl::Interface(i) => ("интерфейс", &i.name),
                Decl::Func(_) | Decl::Test(_) | Decl::Impl(_) => continue,
            };
            if is_prelude_name(name) != std {
                return decl_err(
                    "модуль",
                    if std {
                        format!("{} {}: в прелюдии имена начинаются с std.", what, name)
                    } else {
                        format!("{} {}: имя прелюдии объявляет только прелюдия", what, name)
                    },
                );
            }
            let (is_type, is_iface) = (
                self.type_ids.contains_key(name),
                self.iface_ids.contains_key(name),
            );
            if is_type || is_iface {
                let twice = is_type == (what == "тип");
                return decl_err(
                    "модуль",
                    if twice {
                        format!("{} {} объявлен дважды", what, name)
                    } else {
                        format!("{} — имя и типа, и интерфейса", name)
                    },
                );
            }
            match decl {
                Decl::Struct(s) => self.add_type(name, &s.generics, std, false),
                Decl::Enum(e) => self.add_type(name, &e.generics, std, true),
                Decl::Interface(i) => {
                    self.iface_ids.insert(name, self.ifaces.len());
                    self.ifaces.push(Iface {
                        decl: i,
                        std,
                        self_param: 0,
                        supers: Vec::new(),
                        methods: Vec::new(),
                        index: HashMap::new(),
                        required: Vec::new(),
                    });
                    self.heads.push(Index::default());
                }
                Decl::Func(_) | Decl::Test(_) | Decl::Impl(_) => {}
            }
        }
        Ok(())
    }

    fn add_type(&mut self, name: &'m str, generics: &'m [Generic], std: bool, is_enum: bool) {
        self.type_ids.insert(name, self.types.len());
        self.types.push(TypeDecl {
            name,
            generics,
            std,
            is_enum,
            first: 0,
            variants: HashMap::new(),
            groups: Vec::new(),
        });
    }

    // ── записанное в объявлениях ──

    fn declare(&mut self, decl: &'m Decl) -> R<()> {
        match decl {
            Decl::Struct(s) => {
                let at = format!("запись {}", s.name);
                self.check_type_name(&at, "запись", &s.name)?;
                let (first, scope) = self.declare_params(&at, &s.generics, None)?;
                let fields = self.fields(&at, &scope, "", &s.fields)?;
                let id = self.type_ids[s.name.as_str()];
                self.types[id].first = first;
                self.types[id].groups = vec![fields];
                Ok(())
            }
            Decl::Enum(e) => self.declare_enum(e),
            Decl::Func(f) => {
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
                if self.func_ids.insert(&f.name, self.funcs.len()).is_some() {
                    return decl_err("модуль", format!("функция {} объявлена дважды", f.name));
                }
                let sig = self.sig(&at, f, None)?;
                self.funcs.push(sig);
                Ok(())
            }
            Decl::Interface(i) => self.declare_iface(i),
            Decl::Impl(im) => self.declare_impl(im),
            Decl::Test(_) => Ok(()),
        }
    }

    /// Имя типа или интерфейса; у прелюдии проверяется то, что после `std.`.
    fn check_type_name(&self, at: &str, what: &str, name: &str) -> R<()> {
        let own = match name.strip_prefix(STD_PREFIX) {
            Some(rest) if is_prelude_name(name) => rest,
            _ => name,
        };
        check_name(at, what, own)
    }

    fn declare_enum(&mut self, e: &'m EnumDecl) -> R<()> {
        let at = format!("перечисление {}", ir_text::brief_name(&e.name));
        self.check_type_name(&at, "перечисление", &e.name)?;
        let (first, scope) = self.declare_params(&at, &e.generics, None)?;
        let mut variants = HashMap::new();
        let mut groups = Vec::new();
        for (k, v) in e.variants.iter().enumerate() {
            check_name(&at, "вариант", &v.name)?;
            if variants.insert(v.name.as_str(), k).is_some() {
                return decl_err(&at, format!("вариант {} повторён", v.name));
            }
            groups.push(match &v.payload {
                Payload::None => self.group(&v.name, Form::None, Vec::new(), Vec::new()),
                Payload::One(t) => match self.resolve(&scope, t) {
                    Ok(t) => self.group(&v.name, Form::One, Vec::new(), vec![t]),
                    Err(e) => return decl_err(&at, format!("вариант {}: {}", v.name, e)),
                },
                Payload::Fields(fs) if fs.is_empty() => {
                    return decl_err(&at, format!("у варианта {} пустой список полей", v.name))
                }
                Payload::Fields(fs) => {
                    let at = format!("{}, вариант {}", at, v.name);
                    self.fields(&at, &scope, &v.name, fs)?
                }
            });
        }
        let id = self.type_ids[e.name.as_str()];
        self.types[id].first = first;
        self.types[id].variants = variants;
        self.types[id].groups = groups;
        Ok(())
    }

    /// Поля записи или варианта: имена не повторяются, типы объявлены.
    fn fields(
        &self,
        at: &str,
        scope: &Scope<'m>,
        name: &'m str,
        fields: &'m [Field],
    ) -> R<Group<'m>> {
        let mut seen = HashSet::new();
        let mut types = Vec::new();
        for f in fields {
            check_name(at, "поле", &f.name)?;
            if !seen.insert(f.name.as_str()) {
                return decl_err(at, format!("поле {} повторено", f.name));
            }
            match self.resolve(scope, &f.ty) {
                Ok(t) => types.push(t),
                Err(e) => return decl_err(at, format!("поле {}: {}", f.name, e)),
            }
        }
        let names = fields.iter().map(|f| f.name.as_str()).collect();
        Ok(self.group(name, Form::Fields, names, types))
    }

    fn group(&self, name: &'m str, form: Form, names: Vec<&'m str>, types: Vec<Ty>) -> Group<'m> {
        let mut counts: HashMap<Ty, usize> = HashMap::new();
        for t in &types {
            *counts.entry(*t).or_insert(0) += 1;
        }
        let mut kinds: Vec<(Ty, usize)> = counts.into_iter().collect();
        kinds.sort_unstable();
        let table = self.t.borrow();
        let (open, closed) = kinds.into_iter().partition(|(t, _)| table.is_open(*t));
        Group {
            name,
            form,
            index: names.iter().enumerate().map(|(k, n)| (*n, k)).collect(),
            names,
            types,
            closed,
            open,
            closed_owned: OnceCell::new(),
        }
    }

    /// Параметры обобщения объявления вместе с ограничениями.
    fn declare_params(
        &mut self,
        at: &str,
        generics: &'m [Generic],
        outer: Option<&Rc<Scope<'m>>>,
    ) -> R<(usize, Rc<Scope<'m>>)> {
        let (first, scope) = self.name_params(at, generics, outer)?;
        self.bound_params(at, first, generics, &scope)?;
        Ok((first, scope))
    }

    /// Параметры обобщения объявления: номера подряд, имена в новой области. Имена не
    /// повторяются — и среди параметров снаружи, — а параметр типа не назван как тип или
    /// интерфейс своего модуля: иначе это имя в его области не записать текстом (план, раздел 4,
    /// правило 1). Имена прелюдии начинаются с `std.`, и параметром такое имя не бывает.
    fn name_params(
        &mut self,
        at: &str,
        generics: &'m [Generic],
        outer: Option<&Rc<Scope<'m>>>,
    ) -> R<(usize, Rc<Scope<'m>>)> {
        let first = self.params.len();
        let mut names: HashMap<&'m str, usize> = HashMap::new();
        for g in generics {
            let (name, kind) = param_of(g);
            check_name(at, "параметр обобщения", name)?;
            if names.contains_key(name) || outer.is_some_and(|o| o.param(name).is_some()) {
                return decl_err(at, format!("параметр обобщения {} повторён", name));
            }
            if is_prelude_name(name) {
                return decl_err(
                    at,
                    format!("параметр обобщения {} назван именем прелюдии", name),
                );
            }
            let taken = self.type_ids.contains_key(name) || self.iface_ids.contains_key(name);
            if kind == Kind::Type && taken && !self.declaring_std {
                return decl_err(
                    at,
                    format!(
                        "параметр типа {} назван как объявленный тип или интерфейс",
                        name
                    ),
                );
            }
            names.insert(name, self.params.len());
            self.params.push(Param {
                name,
                kind,
                bounds: Vec::new(),
                without: HashSet::new(),
            });
        }
        let scope = Scope {
            generic: !generics.is_empty() || outer.is_some_and(|o| o.generic),
            self_ty: outer.and_then(|o| o.self_ty),
            outer: outer.cloned(),
            names,
        };
        Ok((first, Rc::new(scope)))
    }

    /// Ограничения параметров: они могут назвать параметр правее, поэтому читаются после имён.
    fn bound_params(
        &mut self,
        at: &str,
        first: usize,
        generics: &'m [Generic],
        scope: &Scope<'m>,
    ) -> R<()> {
        for (k, g) in generics.iter().enumerate() {
            let read = match g {
                Generic::Type { bounds, .. } => bounds
                    .iter()
                    .map(|b| self.resolve_bound(scope, b))
                    .collect::<Result<Vec<_>, _>>()
                    .map(|b| self.params[first + k].bounds = distinct(b)),
                Generic::Reqs { without, .. } => self
                    .resolve_reqs(scope, without, false)
                    .map(|w| self.params[first + k].without = w.into_iter().collect()),
            };
            if let Err(e) = read {
                return decl_err(at, format!("параметр {}: {}", param_of(g).0, e));
            }
        }
        Ok(())
    }

    /// Заголовок функции или метода.
    fn sig(&mut self, at: &str, f: &'m Func, outer: Option<&Rc<Scope<'m>>>) -> R<Sig<'m>> {
        let (first, scope) = self.declare_params(at, &f.generics, outer)?;
        let mut seen = HashSet::new();
        let mut params = Vec::new();
        for p in &f.params {
            check_name(at, "параметр", &p.name)?;
            if !seen.insert(p.name.as_str()) {
                return decl_err(at, format!("параметр {} повторён", p.name));
            }
            match self.resolve(&scope, &p.ty) {
                Ok(t) => params.push(t),
                Err(e) => return decl_err(at, format!("параметр {}: {}", p.name, e)),
            }
        }
        let (result, source) = self.result(at, f, &scope)?;
        let read = |list: &'m [Req], word: &str| {
            self.resolve_reqs(&scope, list, true)
                .map(distinct)
                .or_else(|e| decl_err(at, format!("{}: {}", word, e)))
        };
        let uses = read(&f.uses, "uses")?;
        let without = read(&f.without, "without")?;
        Ok(Sig {
            func: f,
            first,
            scope,
            params,
            result,
            source,
            uses,
            without,
            contract: OnceCell::new(),
        })
    }

    /// Результат функции. Результат-ссылка ведёт внутрь параметра, названного в сигнатуре:
    /// `ref(a)` — параметра для чтения, `mut ref(a)` — параметра `mut` (`spec/ir-borrows.md`,
    /// правило 9).
    fn result(&self, at: &str, f: &'m Func, scope: &Scope<'m>) -> R<(Ty, Option<&'m str>)> {
        let resolved = |t: &'m Type| {
            self.resolve(scope, t)
                .or_else(|e| decl_err(at, format!("результат: {}", e)))
        };
        let (mutable, source, target) = match &f.result {
            Type::Ref {
                mutable,
                source,
                target,
            } => (*mutable, source, target),
            t => return Ok((resolved(t)?, None)),
        };
        let what = format!("результат {}", ir_text::brief_ty(&f.result));
        if scope.generic {
            return decl_err(at, format!("{} — {}", what, NO_REFS));
        }
        let Some(src) = source else {
            return decl_err(
                at,
                format!("{}: не назван параметр, внутрь которого ведёт ссылка", what),
            );
        };
        let (need, kind) = if mutable {
            (Mode::Mut, "mut")
        } else {
            (Mode::Read, "для чтения")
        };
        match f.params.iter().find(|p| p.name == *src) {
            None => return decl_err(at, format!("{}: нет параметра {}", what, src)),
            Some(p) if p.mode != need => {
                return decl_err(at, format!("{}: параметр {} не {}", what, src, kind))
            }
            Some(_) => {}
        }
        let target = resolved(target)?;
        let ty = self.t.borrow_mut().ty(Node::Ref(mutable, target));
        Ok((ty, Some(src)))
    }

    fn declare_iface(&mut self, i: &'m InterfaceDecl) -> R<()> {
        let at = format!("интерфейс {}", ir_text::brief_name(&i.name));
        self.check_type_name(&at, "интерфейс", &i.name)?;
        let id = self.iface_ids[i.name.as_str()];
        // `Self` — параметр, чьё ограничение — сам интерфейс; за ним подряд параметры интерфейса
        let self_param = self.params.len();
        self.params.push(Param {
            name: "Self",
            kind: Kind::SelfType,
            bounds: Vec::new(),
            without: HashSet::new(),
        });
        let self_ty = self.t.borrow_mut().ty(Node::Param(self_param));
        self.ifaces[id].self_param = self_param;
        let outer = Rc::new(Scope {
            generic: true,
            self_ty: Some(self_ty),
            ..Scope::default()
        });
        let (_, scope) = self.declare_params(&at, &i.generics, Some(&outer))?;
        let own: Args = (self_param + 1..self.params.len())
            .map(|p| self.own_arg(p))
            .collect();
        let iface = self.t.borrow_mut().ifc(id, own);
        self.params[self_param].bounds = vec![Bound { iface, uses: None }];
        let supers: Result<Vec<Bound>, String> = i
            .supers
            .iter()
            .map(|s| self.resolve_bound(&scope, s))
            .collect();
        match supers {
            Ok(supers) => self.ifaces[id].supers = distinct(supers),
            Err(e) => return decl_err(&at, format!("требуемый интерфейс: {}", e)),
        }
        let (methods, index) = self.methods(&at, i.methods.iter().map(|m| &m.func), &scope)?;
        for m in &i.methods {
            if !m.default && !m.func.body.stmts.is_empty() {
                return decl_err(
                    &format!("{}, метод {}", at, m.func.name),
                    "у метода без реализации по умолчанию есть тело: текстом IR такой метод не записать"
                        .to_string(),
                );
            }
        }
        let required = i.methods.iter().filter(|m| !m.default);
        self.ifaces[id].required = required.map(|m| m.func.name.as_str()).collect();
        self.ifaces[id].methods = methods;
        self.ifaces[id].index = index;
        Ok(())
    }

    fn declare_impl(&mut self, im: &'m ImplDecl) -> R<()> {
        let for_type = ir_text::brief_ty(&im.for_type);
        let at = match &im.iface {
            Some(i) => format!("реализация {} для {}", ir_text::brief_iface(i), for_type),
            None => format!("собственные методы {}", for_type),
        };
        let (first, scope) = self.name_params(&at, &im.generics, None)?;
        // в самом типе, для которого написана реализация, `Self` нет; дальше — и в ограничениях
        // её параметров — это он и есть
        let for_type = match self.resolve(&scope, &im.for_type) {
            Ok(t) => t,
            Err(e) => return decl_err(&at, e),
        };
        let inner = Rc::new(Scope {
            generic: scope.generic,
            self_ty: Some(for_type),
            outer: Some(scope),
            names: HashMap::new(),
        });
        self.bound_params(&at, first, &im.generics, &inner)?;
        let iface = match &im.iface {
            Some(i) => match self.resolve_iface(&inner, i) {
                Ok(i) => Some(i),
                Err(e) => return decl_err(&at, e),
            },
            None => None,
        };
        let (methods, index) = self.methods(&at, im.methods.iter(), &inner)?;
        let head = self.head(for_type, iface).into();
        self.impls.push(Impl {
            decl: im,
            std: self.declaring_std,
            at,
            first,
            iface,
            for_type,
            head,
            methods,
            index,
        });
        Ok(())
    }

    /// Методы интерфейса или реализации: имена не повторяются.
    #[allow(clippy::type_complexity)]
    fn methods(
        &mut self,
        at: &str,
        methods: impl Iterator<Item = &'m Func>,
        scope: &Rc<Scope<'m>>,
    ) -> R<(Vec<Sig<'m>>, HashMap<&'m str, usize>)> {
        let mut sigs = Vec::new();
        let mut index = HashMap::new();
        for f in methods {
            let at = format!("{}, метод {}", at, f.name);
            check_name(&at, "метод", &f.name)?;
            if index.insert(f.name.as_str(), sigs.len()).is_some() {
                return decl_err(&at, format!("метод {} повторён", f.name));
            }
            sigs.push(self.sig(&at, f, Some(scope))?);
        }
        Ok((sigs, index))
    }

    // ── от записи к номерам ──

    /// Тип по записи: имена ведут к объявленному, аргументов столько, сколько параметров, и
    /// каждый своего вида. Ограничения параметров проверяет `well_formed`.
    fn resolve(&self, scope: &Scope<'m>, t: &'m Type) -> Result<Ty, String> {
        self.t.borrow().earn(1);
        let node = match t {
            Type::Scalar(s) => Node::Scalar(*s),
            Type::Unit => Node::Unit,
            Type::Tuple(ts) if ts.len() < 2 => {
                return Err("в кортеже меньше двух элементов".to_string())
            }
            Type::Tuple(ts) => Node::Tuple(
                ts.iter()
                    .map(|t| self.resolve(scope, t))
                    .collect::<Result<_, _>>()?,
            ),
            Type::Array(t, n) => Node::Array(self.resolve(scope, t)?, *n),
            Type::Named(n, args) => {
                let Some(&id) = self.type_ids.get(n.as_str()) else {
                    return Err(format!("нет типа {}", n));
                };
                kinds_match(self.types[id].generics, args)
                    .map_err(|e| format!("тип {}: {}", ir_text::brief_ty(t), e))?;
                Node::Named(id, self.resolve_args(scope, args)?)
            }
            Type::Param(n) => match scope.param(n) {
                Some(p) if self.params[p].kind == Kind::Type => Node::Param(p),
                _ => return Err(format!("параметр типа {} вне своего обобщения", n)),
            },
            Type::SelfType => {
                return scope
                    .self_ty
                    .ok_or_else(|| "Self вне интерфейса и реализации".to_string())
            }
            Type::Ref { .. } => {
                return Err(format!("тип {} — {}", ir_text::brief_ty(t), REF_PLACES))
            }
        };
        Ok(self.t.borrow_mut().ty(node))
    }

    /// Аргументы обобщения — своего вида каждый (`kinds_match`).
    fn resolve_args(&self, scope: &Scope<'m>, args: &'m [GenArg]) -> Result<Args, String> {
        args.iter()
            .map(|a| match a {
                GenArg::Type(t) => Ok(Arg::Ty(self.resolve(scope, t)?)),
                GenArg::Reqs(r) => {
                    let r = self.resolve_reqs(scope, r, false)?;
                    Ok(Arg::Reqs(self.t.borrow_mut().set_of(r)))
                }
            })
            .collect()
    }

    fn resolve_iface(&self, scope: &Scope<'m>, r: &'m IfaceRef) -> Result<Ifc, String> {
        self.t.borrow().earn(1);
        let Some(&id) = self.iface_ids.get(r.name.as_str()) else {
            return Err(format!("нет интерфейса {}", r.name));
        };
        if r.name == "std.Drop" {
            return Err(DROP_LATER.to_string());
        }
        kinds_match(&self.ifaces[id].decl.generics, &r.args)
            .map_err(|e| format!("интерфейс {}: {}", ir_text::brief_iface(r), e))?;
        let args = self.resolve_args(scope, &r.args)?;
        Ok(self.t.borrow_mut().ifc(id, args))
    }

    /// Ограничение. Граница бывает только у языкового интерфейса с методами: у интерфейса
    /// программы требования записаны у самого метода (раздел 5 плана).
    fn resolve_bound(&self, scope: &Scope<'m>, b: &'m crate::ir::Bound) -> Result<Bound, String> {
        let iface = self.resolve_iface(scope, &b.iface)?;
        let Some(uses) = &b.uses else {
            return Ok(Bound { iface, uses: None });
        };
        let decl = &self.ifaces[self.t.borrow().iface(iface).0];
        if !decl.std || decl.decl.methods.is_empty() {
            return Err(format!(
                "{}: граница требований бывает только у языкового интерфейса с методами",
                ir_text::brief_iface(&b.iface)
            ));
        }
        let uses = self
            .resolve_reqs(scope, uses, true)
            .map_err(|e| format!("граница {}: {}", ir_text::brief_iface(&b.iface), e))?;
        Ok(Bound {
            iface,
            uses: Some(self.t.borrow_mut().set_of(uses)),
        })
    }

    /// Требования или запреты. Пункт `(T as I).m` (`methods`) бывает в `uses` и `without`
    /// функции и в границе ограничения и только у параметра: у известного типа вместо него пишут
    /// требования найденного метода, а у интерфейса программы требования записаны у самого метода
    /// (раздел 5 плана).
    fn resolve_reqs(
        &self,
        scope: &Scope<'m>,
        reqs: &'m [Req],
        methods: bool,
    ) -> Result<Vec<Rq>, String> {
        self.t.borrow().earn(reqs.len());
        let is_var = |n: &str| {
            scope
                .param(n)
                .filter(|p| self.params[*p].kind == Kind::Reqs)
        };
        let item = |q: &'m Req| {
            let (ty, iface, method) = match q {
                Req::Crash => return Ok(Item::Crash),
                Req::Name(n) if !name_ok(n) => {
                    return Err(format!("требование {:?}: имя нельзя записать текстом IR", n))
                }
                Req::Name(n) if is_var(n).is_some() => {
                    return Err(format!(
                        "{} — и служба, и переменная требований: в области переменной службу с её именем текстом IR не записать",
                        n
                    ))
                }
                Req::Name(n) => return Ok(Item::Name(n)),
                Req::Var(n) => {
                    return is_var(n)
                        .map(Item::Var)
                        .ok_or_else(|| format!("нет переменной требований {}", n))
                }
                Req::Method { ty, iface, method } => (ty, iface, method),
            };
            let text = || ir_text::brief_req(q);
            if !methods {
                return Err(format!(
                    "{}: требования метода пишут только в uses и without функции и в границе ограничения",
                    text()
                ));
            }
            let ty = self.resolve(scope, ty)?;
            let iface = self.resolve_iface(scope, iface)?;
            let decl = &self.ifaces[self.t.borrow().iface(iface).0];
            if !matches!(self.t.borrow().node(ty), Node::Param(_)) {
                return Err(format!(
                    "{}: тип известен, и вместо пункта пишут требования найденного метода",
                    text()
                ));
            }
            if !decl.std {
                return Err(format!(
                    "{}: так пишут только требования языкового интерфейса — у своего они записаны у метода",
                    text()
                ));
            }
            // имя метода — из объявления: одинаковые пункты получают один номер
            match decl.decl.methods.iter().find(|m| m.func.name == *method) {
                Some(m) => Ok(Item::Method {
                    ty,
                    iface,
                    method: &m.func.name,
                }),
                None => Err(format!(
                    "{}: у интерфейса {} нет метода {}",
                    text(),
                    decl.decl.name,
                    method
                )),
            }
        };
        reqs.iter()
            .map(|q| item(q).map(|q| self.t.borrow_mut().rq(q)))
            .collect()
    }

    /// Параметр как аргумент самого себя.
    fn own_arg(&self, p: usize) -> Arg {
        let is_type = self.params[p].kind != Kind::Reqs;
        self.t.borrow_mut().own_arg(p, is_type)
    }

    /// Тип переменной функции: ссылка бывает только сверху и без источника — источник `ref(a)`
    /// пишется у результата функции.
    pub(super) fn var_type(&self, scope: &Scope<'m>, t: &'m Type) -> Result<Ty, String> {
        let ty = match t {
            Type::Ref {
                source: Some(s), ..
            } => {
                return Err(format!(
                    "тип {}: источник ({}) пишется только у результата функции",
                    ir_text::brief_ty(t),
                    s
                ))
            }
            Type::Ref { .. } if scope.generic => {
                return Err(format!("тип {} — {}", ir_text::brief_ty(t), NO_REFS))
            }
            Type::Ref {
                mutable, target, ..
            } => {
                let target = self.resolve(scope, target)?;
                self.t.borrow_mut().ty(Node::Ref(*mutable, target))
            }
            _ => self.resolve(scope, t)?,
        };
        self.well_formed(ty)?;
        Ok(ty)
    }

    /// Тип `make` по имени и аргументам; `None` — такого типа нет.
    pub(super) fn made(
        &self,
        scope: &Scope<'m>,
        name: &str,
        args: &'m [GenArg],
    ) -> Result<Option<Ty>, String> {
        let Some(&id) = self.type_ids.get(name) else {
            return Ok(None);
        };
        kinds_match(self.types[id].generics, args)?;
        let args = self.resolve_args(scope, args)?;
        Ok(Some(self.t.borrow_mut().ty(Node::Named(id, args))))
    }

    // ── слова для сообщений ──

    /// Тип словами; у очень большого — только начало.
    pub(super) fn show(&self, t: Ty) -> String {
        ir_text::ty(&self.type_ir(t, &Cell::new(SHOWN)))
    }

    pub(super) fn show_iface(&self, i: Ifc) -> String {
        ir_text::iface_ref(&self.iface_ir(i, &Cell::new(SHOWN)))
    }

    pub(super) fn show_req(&self, q: Rq) -> String {
        ir_text::req(&self.req_ir(q, &Cell::new(SHOWN)))
    }

    fn type_ir(&self, t: Ty, left: &Cell<usize>) -> Type {
        let more = || Type::Named("…".to_string(), Vec::new());
        if left.get() == 0 {
            return more();
        }
        left.set(left.get() - 1);
        let node = self.t.borrow().node(t).clone();
        match node {
            Node::Scalar(s) => Type::Scalar(s),
            Node::Unit => Type::Unit,
            Node::Tuple(ts) => {
                let mut out = Vec::new();
                for t in ts.iter() {
                    if left.get() == 0 {
                        out.push(more());
                        break;
                    }
                    out.push(self.type_ir(*t, left));
                }
                Type::Tuple(out)
            }
            Node::Array(t, n) => Type::Array(Box::new(self.type_ir(t, left)), n),
            Node::Named(d, args) => Type::Named(
                ir_text::brief_name(self.types[d].name),
                self.args_ir(&args, left),
            ),
            Node::Param(p) if self.params[p].kind == Kind::SelfType => Type::SelfType,
            Node::Param(p) => Type::Param(ir_text::brief_name(self.params[p].name)),
            Node::Ref(mutable, t) => Type::Ref {
                mutable,
                source: None,
                target: Box::new(self.type_ir(t, left)),
            },
        }
    }

    fn args_ir(&self, args: &[Arg], left: &Cell<usize>) -> Vec<GenArg> {
        let mut out = Vec::new();
        for a in args {
            if left.get() == 0 {
                out.push(GenArg::Type(Type::Named("…".to_string(), Vec::new())));
                break;
            }
            out.push(match a {
                Arg::Ty(t) => GenArg::Type(self.type_ir(*t, left)),
                Arg::Reqs(s) => {
                    let set = self.t.borrow().set(*s).clone();
                    GenArg::Reqs(self.reqs_ir(&set, left))
                }
            });
        }
        out
    }

    fn reqs_ir(&self, set: &[Rq], left: &Cell<usize>) -> Vec<Req> {
        let mut out = Vec::new();
        for q in set {
            if left.get() == 0 {
                out.push(Req::Name("…".to_string()));
                break;
            }
            out.push(self.req_ir(*q, left));
        }
        out
    }

    fn iface_ir(&self, i: Ifc, left: &Cell<usize>) -> IfaceRef {
        let (id, args) = self.t.borrow().iface(i);
        IfaceRef {
            name: ir_text::brief_name(&self.ifaces[id].decl.name),
            args: self.args_ir(&args, left),
        }
    }

    fn req_ir(&self, q: Rq, left: &Cell<usize>) -> Req {
        left.set(left.get().saturating_sub(1));
        let item = self.t.borrow().item(q);
        match item {
            Item::Name(n) => Req::Name(ir_text::brief_name(n)),
            Item::Crash => Req::Crash,
            Item::Var(p) => Req::Var(ir_text::brief_name(self.params[p].name)),
            Item::Method { ty, iface, method } => Req::Method {
                ty: self.type_ir(ty, left),
                iface: self.iface_ir(iface, left),
                method: method.to_string(),
            },
        }
    }

    // ── строение объявлений ──

    /// Что видно без поиска реализаций: круги, неиспользованные параметры, кто вправе писать
    /// реализацию и пересечения. Здесь же заполняется указатель реализаций.
    fn check_shape(&mut self) -> R<()> {
        // интерфейсы не требуют друг друга по кругу
        let supers = |i: usize| -> Vec<usize> {
            let table = self.t.borrow();
            let supers = self.ifaces[i].supers.iter();
            supers.map(|s| table.iface(s.iface).0).collect()
        };
        if let Some(i) = find_cycle(self.ifaces.len(), &supers) {
            let name = &self.ifaces[i].decl.name;
            return decl_err(
                &format!("интерфейс {}", name),
                format!("интерфейс {} требует сам себя", name),
            );
        }
        self.no_recursion()?;
        for d in &self.types {
            let used = self.mentioned(d.groups.iter().flat_map(|g| &g.types).map(|t| Arg::Ty(*t)));
            for (k, g) in d.generics.iter().enumerate() {
                let (name, kind) = param_of(g);
                if kind == Kind::Type && !used.params.contains(&(d.first + k)) {
                    let what = if d.is_enum {
                        "перечисление"
                    } else {
                        "запись"
                    };
                    return decl_err(
                        &format!("{} {}", what, d.name),
                        format!("параметр {} не встречается в полях (E0392)", name),
                    );
                }
            }
        }
        for k in 0..self.impls.len() {
            let verdict = self.check_head(k);
            self.settle(&self.impls[k].at, verdict)?;
        }
        Ok(())
    }

    /// Тип не содержит сам себя без косвенности — ни прямо, ни через кортежи, массивы и
    /// аргументы других типов (правило 5; E0072): кучи в IR пока нет. Каждый параметр типа
    /// встречается в полях (E0392), поэтому аргумент действительно лежит внутри.
    fn no_recursion(&self) -> R<()> {
        let parts = |d: usize| -> Vec<usize> {
            let types = self.types[d].groups.iter().flat_map(|g| &g.types);
            let mut inside = self.mentioned(types.map(|t| Arg::Ty(*t))).types;
            inside.sort_unstable();
            inside
        };
        match find_cycle(self.types.len(), &parts) {
            Some(d) => {
                let name = self.types[d].name;
                decl_err(
                    &format!("тип {}", name),
                    format!("тип {} содержит сам себя без косвенности", name),
                )
            }
            None => Ok(()),
        }
    }

    /// Параметры и объявленные типы, названные в этих аргументах на любой глубине. Одинаковые
    /// части проходятся один раз.
    fn mentioned(&self, args: impl Iterator<Item = Arg>) -> Mentioned {
        let table = self.t.borrow();
        let mut out = Mentioned::default();
        let mut seen: HashSet<Arg> = HashSet::new();
        let mut types: HashSet<usize> = HashSet::new();
        let mut work: Vec<Arg> = args.collect();
        while let Some(a) = work.pop() {
            if !seen.insert(a) {
                continue;
            }
            match a {
                Arg::Ty(t) => {
                    match table.node(t) {
                        Node::Param(p) => {
                            out.params.insert(*p);
                        }
                        Node::Named(d, _) if types.insert(*d) => out.types.push(*d),
                        _ => {}
                    }
                    table.push_parts(t, &mut work);
                }
                Arg::Reqs(s) => {
                    for q in table.set(s).iter() {
                        if let Item::Var(p) = table.item(*q) {
                            out.params.insert(p);
                        }
                    }
                    out.sets.push(s);
                }
            }
        }
        out
    }

    /// Заголовок: тип и аргументы интерфейса.
    fn head(&self, for_type: Ty, iface: Option<Ifc>) -> Vec<Arg> {
        let mut head = vec![Arg::Ty(for_type)];
        if let Some(i) = iface {
            head.extend(self.t.borrow().iface(i).1.iter());
        }
        head
    }

    /// Заголовок реализации: её пишет пакет интерфейса или пакет типа (решение 2 плана; E0117,
    /// E0210), собственные методы — пакет типа; каждый её параметр в заголовке встречается
    /// (E0207), и заголовок не пересекается с прежними — по строению, без учёта ограничений
    /// (E0119; у собственных методов — с методом того же имени, E0592).
    fn check_head(&mut self, k: usize) -> R<()> {
        let im = &self.impls[k];
        let own_type = match self.t.borrow().node(im.for_type) {
            Node::Named(d, _) => self.types[*d].std == im.std,
            _ => false,
        };
        let iface = im.iface.map(|i| self.t.borrow().iface(i).0);
        let own_iface = iface.is_some_and(|i| self.ifaces[i].std == im.std);
        if !own_type && !own_iface {
            return decl_err(
                &im.at,
                match iface {
                    Some(_) => "реализацию пишет пакет интерфейса или пакет типа, а здесь оба чужие (решение 2 плана, E0117)",
                    None => "собственные методы пишут только у типов своего пакета",
                }
                .to_string(),
            );
        }
        // встроенные правила: реализация здесь дала бы второй ответ
        let builtin = {
            let table = self.t.borrow();
            let node = table.node(im.for_type);
            let is = |i: Ifc| im.iface == Some(i);
            (is(self.copy) && !matches!(node, Node::Named(..)))
                || ((is(self.eq) || is(self.ord))
                    && !matches!(node, Node::Named(..) | Node::Scalar(_)))
        };
        if builtin {
            return decl_err(
                &im.at,
                "у этого типа правило встроено: скаляры, кортежи и массивы".to_string(),
            );
        }
        let head = im.head.clone();
        let used = self.mentioned(head.iter().copied());
        for (p, g) in im.generics().zip(&im.decl.generics) {
            if !used.params.contains(&p) {
                return decl_err(
                    &im.at,
                    format!(
                        "параметр {} не встречается ни в интерфейсе, ни в типе (E0207)",
                        param_of(g).0
                    ),
                );
            }
        }
        if let Some(s) = used.sets.iter().find(|s| self.t.borrow().mixed_set(**s)) {
            return decl_err(
                &im.at,
                format!(
                    "набор uses ({}) в заголовке не сопоставить однозначно: переменная в нём стоит одна",
                    self.show_set(*s)
                ),
            );
        }
        self.no_overlap(im, &head)?;
        let table = self.t.borrow();
        match iface {
            Some(i) => self.heads[i].add(&table, &head, k),
            None => {
                for f in &im.decl.methods {
                    let index = self.inherent.entry(&f.name).or_default();
                    index.add(&table, &head, k);
                }
            }
        }
        Ok(())
    }

    /// Заголовок не совпадает с прежними ни при каких аргументах.
    fn no_overlap(&self, im: &Impl<'m>, head: &[Arg]) -> R<()> {
        let table = self.t.borrow();
        let hit = |other: usize| table.unify(head, &self.impls[other].head);
        if let Some(i) = im.iface {
            let index = &self.heads[table.iface(i).0];
            return match index.clash(&table, head, &hit) {
                Some(other) => decl_err(
                    &im.at,
                    format!("пересекается с прежней: {} (E0119)", self.impls[other].at),
                ),
                None => Ok(()),
            };
        }
        for f in &im.decl.methods {
            let index = self.inherent.get(f.name.as_str());
            if let Some(other) = index.and_then(|i| i.clash(&table, head, &hit)) {
                return decl_err(
                    &im.at,
                    format!(
                        "метод {} уже есть: {} (E0592)",
                        f.name, self.impls[other].at
                    ),
                );
            }
        }
        Ok(())
    }

    fn show_set(&self, s: Set) -> String {
        let items = self.reqs_ir(&self.items(s), &Cell::new(SHOWN));
        items
            .iter()
            .map(ir_text::req)
            .collect::<Vec<_>>()
            .join(", ")
    }

    // ── поиск реализаций ──

    /// Поиск не дал ответа: модуль отвергается, кто бы ни спрашивал. Первая причина и остаётся.
    fn no_answer(&self, why: String) {
        self.trouble.borrow_mut().get_or_insert(why);
    }

    /// Почему модуль отвергнут, если поиск реализаций или подстановка не кончились.
    pub(super) fn trouble(&self) -> Option<String> {
        if self.t.borrow().exhausted() {
            return Some(format!(
                "подстановке и поиску реализаций не хватило шагов: их {} у модуля и ещё {} на каждый узел записи",
                WORK, WORK_PER_NODE
            ));
        }
        self.trouble.borrow().clone()
    }

    /// Итог проверки объявления или тела `at` — через него проходят все. Если поиск реализаций
    /// или подстановка не кончились ответом, причина отказа — это, что бы проверка ни решила:
    /// найденная ошибка могла следовать из «не реализует», а ненайденная — остаться за обрывом.
    pub(super) fn settle(&self, at: &str, verdict: R<()>) -> R<()> {
        match self.trouble() {
            Some(why) => decl_err(verdict.as_ref().err().map_or(at, |e| &e.at), why),
            None => verdict,
        }
    }

    pub(super) fn earn(&self, n: usize) {
        self.t.borrow().earn(n);
    }

    /// Реализует ли тип интерфейс и чем это доказано. Сначала — обещанное ограничениями
    /// параметра, затем встроенные правила, затем реализации: подошедшая одна (решение 2), и её
    /// ограничения выполнены. Итог не зависит от того, что искали раньше: вместе с ним
    /// запоминается его глубина.
    pub(super) fn prove(&self, t: Ty, i: Ifc) -> Option<Proof> {
        if !self.t.borrow().spend(1) {
            return None;
        }
        let known = self.proofs.borrow().get(&(t, i)).cloned();
        match known {
            Some(Some((proof, depth))) if self.reached(depth) => return proof,
            Some(Some(_)) => {
                self.too_deep(t, i);
                return None;
            }
            Some(None) => {
                self.no_answer(format!(
                    "поиск реализации {} для {} требует сам себя (E0275)",
                    self.show_iface(i),
                    self.show(t)
                ));
                return None;
            }
            None => {}
        }
        self.proofs.borrow_mut().insert((t, i), None);
        let found = self.measured(|| self.search(t, i));
        self.proofs.borrow_mut().insert((t, i), Some(found.clone()));
        // внутри могло пригодиться запомненное, которому отсюда нужно больше, чем осталось
        if !self.reached(found.1) {
            self.too_deep(t, i);
            return None;
        }
        found.0
    }

    fn too_deep(&self, t: Ty, i: Ifc) {
        self.no_answer(format!(
            "поиск реализации {} для {} глубже {} реализаций (E0275)",
            self.show_iface(i),
            self.show(t),
            PROOF_DEPTH
        ));
    }

    /// Ещё `depth` реализаций подряд от этого места; `false` — это глубже предела.
    fn reached(&self, depth: usize) -> bool {
        let depth = self.level.get() + depth;
        self.reach.set(self.reach.get().max(depth));
        depth <= PROOF_DEPTH
    }

    /// Итог вместе с числом реализаций, которые пришлось применить подряд, считая от этого места.
    fn measured<T>(&self, find: impl FnOnce() -> T) -> Known<T> {
        let level = self.level.get();
        let outer = self.reach.replace(level);
        let found = find();
        let reach = self.reach.get();
        self.reach.set(reach.max(outer));
        (found, reach - level)
    }

    /// Итог из `memo`, а если его там нет — найденный сейчас. Глубина та же, как если бы искали
    /// заново; слишком большую заметит поиск, внутри которого спросили.
    fn remembered<K: Copy + Eq + Hash, T: Copy>(
        &self,
        memo: &Memo<K, T>,
        key: K,
        find: impl FnOnce() -> T,
    ) -> T {
        let known = memo.borrow().get(&key).copied();
        if let Some((found, depth)) = known {
            self.reached(depth);
            return found;
        }
        let found = self.measured(find);
        memo.borrow_mut().insert(key, found);
        found.0
    }

    fn search(&self, t: Ty, i: Ifc) -> Option<Proof> {
        let node = self.t.borrow().node(t).clone();
        let is_copy = i == self.copy;
        match node {
            Node::Param(p) if self.promised(p).contains_key(&i) => return Some(Proof::Bound),
            Node::Scalar(_) | Node::Unit if is_copy => return Some(Proof::Builtin),
            Node::Ref(mutable, _) => return (is_copy && !mutable).then_some(Proof::Builtin),
            Node::Tuple(_) | Node::Array(..) if is_copy || i == self.eq || i == self.ord => {
                return self.by_parts(t, i)
            }
            _ => {}
        }
        let (iface, _) = self.t.borrow().iface(i);
        let sought = self.head(t, Some(i));
        let near = self.heads[iface].find(&self.t.borrow(), &sought);
        for k in near {
            let im = &self.impls[k];
            let count = im.decl.generics.len();
            let args = self
                .t
                .borrow()
                .match_head(&im.head, &sought, im.first, count);
            let Some(args) = args else {
                continue;
            };
            if !self.reached(1) {
                self.too_deep(t, i);
                return None;
            }
            self.level.set(self.level.get() + 1);
            let fits = self.bounds_hold(im.generics(), &args);
            self.level.set(self.level.get() - 1);
            if fits {
                return Some(Proof::Impl(k, args));
            }
        }
        None
    }

    /// Выполнены ли ограничения параметров реализации при этих аргументах — и запреты её
    /// переменных требований.
    fn bounds_hold(&self, params: Range<usize>, args: &Args) -> bool {
        let s = Subst::one(params.start, args.clone());
        params.zip(args.iter()).all(|(p, a)| match a {
            Arg::Ty(t) => self.params[p].bounds.iter().all(|b| {
                let b = self.subst_bound(*b, &s);
                self.prove(*t, b.iface).is_some() && self.outside(*t, b).is_none()
            }),
            Arg::Reqs(r) => self.banned(p, *r, &s).is_none(),
        })
    }

    /// Ограничение после подстановки.
    fn subst_bound(&self, b: Bound, s: &Subst) -> Bound {
        let mut table = self.t.borrow_mut();
        Bound {
            iface: table.subst_ifc(b.iface, s),
            uses: b.uses.map(|r| table.subst_set(r, s)),
        }
    }

    /// Метод интерфейса у типа `t`, который его реализует, и требование этого метода за границей
    /// ограничения.
    fn outside(&self, t: Ty, b: Bound) -> Option<(Rq, Rq)> {
        let allowed = self.raised(b.uses?);
        let (id, _) = self.t.borrow().iface(b.iface);
        self.ifaces[id].decl.methods.iter().find_map(|m| {
            let item = Item::Method {
                ty: t,
                iface: b.iface,
                method: &m.func.name,
            };
            let method = self.t.borrow_mut().rq(item);
            let found = self.beyond(self.open(vec![method]), allowed);
            found.map(|q| (method, q))
        })
    }

    /// Требование из набора — аргумента переменной `p` — и её запрет, который оно нарушает.
    fn banned(&self, p: usize, r: Set, s: &Subst) -> Option<Meeting> {
        let without: Vec<Rq> = self.params[p].without.iter().copied().collect();
        let without = self.needs(&without, s);
        self.conflict(r, without, &Contract::default())
    }

    /// Элементы кортежа или массива.
    fn elements(&self, t: Ty) -> Option<Rc<[Ty]>> {
        match self.t.borrow().node(t) {
            Node::Tuple(ts) => Some(ts.clone()),
            Node::Array(t, _) => Some(Rc::new([*t])),
            _ => None,
        }
    }

    /// `Copy`, `Eq` и `Ord` у кортежа и массива — если интерфейс реализуют элементы (10.2; план,
    /// раздел 3). Вложенные кортежи обходятся со своей стопкой: тип, построенный подстановкой,
    /// бывает вложен глубже, чем позволяет стек.
    fn by_parts(&self, t: Ty, i: Ifc) -> Option<Proof> {
        struct Frame {
            t: Ty,
            parts: Rc<[Ty]>,
            next: usize,
            /// Докуда дошёл поиск до этого кортежа: его собственная глубина считается отдельно.
            outer: usize,
        }
        let level = self.level.get();
        let frame = |t: Ty, parts: Rc<[Ty]>| Frame {
            t,
            parts,
            next: 0,
            outer: self.reach.replace(level),
        };
        let mut stack: Vec<Frame> = Vec::new();
        stack.extend(self.elements(t).map(|parts| frame(t, parts)));
        let mut last = None;
        // `true` — в `last` итог очередной части верхнего кортежа
        let mut done = false;
        while let Some(top) = stack.last_mut() {
            if done {
                done = false;
                top.next += 1;
                if last.is_none() {
                    top.next = usize::MAX;
                }
            }
            let Some(&part) = top.parts.get(top.next) else {
                // все части пройдены или одна из них интерфейс не реализует
                last = (top.next != usize::MAX).then_some(Proof::Builtin);
                let (whole, reach) = ((top.t, i), self.reach.get());
                let known = (last.clone(), reach - level);
                self.proofs.borrow_mut().insert(whole, Some(known));
                self.reach.set(reach.max(top.outer));
                done = true;
                stack.pop();
                continue;
            };
            let fresh = !self.proofs.borrow().contains_key(&(part, i));
            match self.elements(part).filter(|_| fresh) {
                Some(parts) => stack.push(frame(part, parts)),
                None => {
                    last = self.prove(part, i);
                    done = true;
                }
            }
        }
        last
    }

    /// Ограничения параметра и все интерфейсы, которые они требуют, — с их границами.
    fn promised(&self, p: usize) -> Rc<Promised> {
        if let Some(known) = self.promised.borrow().get(&p) {
            return known.clone();
        }
        let subject = self.t.borrow_mut().ty(Node::Param(p));
        let bounds = self.params[p].bounds.clone();
        let mut all = Promised::new();
        for b in self.with_required(subject, bounds, &mut HashSet::new()) {
            all.entry(b.iface).or_default().extend(b.uses);
        }
        let all = Rc::new(all);
        self.promised.borrow_mut().insert(p, all.clone());
        all
    }

    /// Эти ограничения типа `t` и все, которые из них следуют: интерфейсы, которых они требуют, —
    /// и через другие. Уже пройденное (`seen`) не повторяется.
    fn with_required(
        &self,
        t: Ty,
        mut work: Vec<Bound>,
        seen: &mut HashSet<(Ty, Bound)>,
    ) -> Vec<Bound> {
        let mut all = Vec::new();
        while let Some(b) = work.pop() {
            if !self.t.borrow().spend(1) || !seen.insert((t, b)) {
                continue;
            }
            all.push(b);
            // чего интерфейс требует, от границы при нём не зависит: это проходится один раз
            if b.uses.is_some() && !seen.insert((t, Bound { uses: None, ..b })) {
                continue;
            }
            let (id, args) = self.t.borrow().iface(b.iface);
            let s = self.iface_subst(id, t, &args);
            for sup in &self.ifaces[id].supers {
                work.push(self.subst_bound(*sup, &s));
            }
        }
        all
    }

    /// Подстановка интерфейса: `Self` — это `t`, параметры — аргументы.
    fn iface_subst(&self, id: usize, t: Ty, args: &Args) -> Subst {
        let all: Args = std::iter::once(Arg::Ty(t))
            .chain(args.iter().copied())
            .collect();
        Subst::one(self.ifaces[id].self_param, all)
    }

    // ── что известно о типе ──

    pub(super) fn node(&self, t: Ty) -> Node {
        self.t.borrow().node(t).clone()
    }

    pub(super) fn scalar(&self, s: Scalar) -> Ty {
        self.t.borrow_mut().ty(Node::Scalar(s))
    }

    /// Ссылка опыта шага 3: изменяемая ли и на что ведёт.
    pub(super) fn reference(&self, t: Ty) -> Option<(bool, Ty)> {
        match self.t.borrow().node(t) {
            Node::Ref(mutable, target) => Some((*mutable, *target)),
            _ => None,
        }
    }

    /// Простой ли тип: реализует ли он `std.Copy`.
    pub(super) fn is_copy(&self, t: Ty) -> bool {
        if let Some(Some(known)) = self.simple.borrow().get(t.index()) {
            return *known;
        }
        let copy = self.prove(t, self.copy).is_some();
        let mut simple = self.simple.borrow_mut();
        if simple.len() <= t.index() {
            simple.resize(t.index() + 1, None);
        }
        simple[t.index()] = Some(copy);
        copy
    }

    /// Тип без значений: перечисление без вариантов.
    pub(super) fn is_never(&self, t: Ty) -> bool {
        self.variants(t).is_some_and(|n| n == 0)
    }

    /// Сколько вариантов у перечисления; `None` — это не перечисление.
    pub(super) fn variants(&self, t: Ty) -> Option<usize> {
        match self.t.borrow().node(t) {
            Node::Named(d, _) if self.types[*d].is_enum => Some(self.types[*d].groups.len()),
            _ => None,
        }
    }

    /// Номер варианта по имени.
    pub(super) fn variant(&self, t: Ty, name: &str) -> Option<usize> {
        match self.t.borrow().node(t) {
            Node::Named(d, _) => self.types[*d].variants.get(name).copied(),
            _ => None,
        }
    }

    /// Поля записи (`g` — 0) или значения варианта номер `g`.
    pub(super) fn parts(&self, t: Ty, g: usize) -> Option<&Group<'m>> {
        match self.t.borrow().node(t) {
            Node::Named(d, _) => self.types[*d].groups.get(g),
            _ => None,
        }
    }

    pub(super) fn is_struct(&self, t: Ty) -> bool {
        matches!(self.t.borrow().node(t), Node::Named(d, _) if !self.types[*d].is_enum)
    }

    /// Тип части `k` группы `g` записи или перечисления — после подстановки аргументов.
    pub(super) fn part(&self, t: Ty, g: usize, k: usize) -> Option<Ty> {
        let (d, args) = match self.t.borrow().node(t) {
            Node::Named(d, args) => (*d, args.clone()),
            _ => return None,
        };
        let declared = *self.types[d].groups.get(g)?.types.get(k)?;
        if !self.t.borrow().is_open(declared) {
            return Some(declared);
        }
        let key = (t, g, k);
        if let Some(&known) = self.children.borrow().get(&key) {
            return Some(known);
        }
        let s = Subst::one(self.types[d].first, args);
        let part = self.t.borrow_mut().subst(declared, &s);
        self.children.borrow_mut().insert(key, part);
        Some(part)
    }

    /// Тип части по шагу пути: поле записи или элемент кортежа (`Field`, `Pos`), значение
    /// варианта, элемент массива.
    pub(super) fn child(&self, t: Ty, step: &Step) -> Option<Ty> {
        let tuple = match (step, self.t.borrow().node(t)) {
            (Step::Field(k) | Step::Pos(k), Node::Tuple(ts)) => return ts.get(*k).copied(),
            (Step::Elem, Node::Array(t, _)) => return Some(*t),
            (_, Node::Named(d, _)) => self.types[*d].is_enum,
            _ => return None,
        };
        match (step, tuple) {
            (Step::Field(k) | Step::Pos(k), false) => self.part(t, 0, *k),
            (Step::Variant(vi, k), true) => self.part(t, *vi, *k),
            _ => None,
        }
    }

    /// Сколько частей у записи или кортежа и сколько из них непростые; `None` — частей нет.
    pub(super) fn parts_of(&self, t: Ty) -> Option<(usize, usize)> {
        let tuple = match self.t.borrow().node(t) {
            Node::Tuple(ts) => Some(ts.clone()),
            Node::Named(d, _) if !self.types[*d].is_enum => None,
            _ => return None,
        };
        let Some(ts) = tuple else {
            return self.payload_of(t, 0);
        };
        let known = self.owned.borrow().get(&(t, 0)).copied();
        let owned = known.unwrap_or_else(|| {
            let owned = ts.iter().filter(|t| !self.is_copy(**t)).count();
            self.owned.borrow_mut().insert((t, 0), owned);
            owned
        });
        Some((ts.len(), owned))
    }

    /// То же для группы `g`: полей записи или значений варианта.
    pub(super) fn payload_of(&self, t: Ty, g: usize) -> Option<(usize, usize)> {
        let (d, args) = match self.t.borrow().node(t) {
            Node::Named(d, args) => (*d, args.clone()),
            _ => return None,
        };
        let group = self.types[d].groups.get(g)?;
        let owned = |kinds: &[(Ty, usize)], s: &Subst| -> usize {
            let kinds = kinds.iter();
            kinds
                .filter(|(t, _)| {
                    let t = self.t.borrow_mut().subst(*t, s);
                    !self.is_copy(t)
                })
                .map(|(_, n)| n)
                .sum()
        };
        let closed = *group
            .closed_owned
            .get_or_init(|| owned(&group.closed, &Subst::default()));
        if group.open.is_empty() {
            return Some((group.types.len(), closed));
        }
        let known = self.owned.borrow().get(&(t, g)).copied();
        let all = known.unwrap_or_else(|| {
            let s = Subst::one(self.types[d].first, args);
            let all = closed + owned(&group.open, &s);
            self.owned.borrow_mut().insert((t, g), all);
            all
        });
        Some((group.types.len(), all))
    }

    /// Части записи или кортежа: тип и то, как часть дописывается к месту.
    pub(super) fn child_types(&self, t: Ty) -> Vec<(Ty, String)> {
        if let Node::Tuple(ts) = self.node(t) {
            let parts = ts.iter().enumerate();
            return parts.map(|(k, t)| (*t, format!(".{}", k))).collect();
        }
        if self.is_struct(t) {
            return self.group_types(t, 0);
        }
        Vec::new()
    }

    /// Значения варианта: тип и то, как значение дописывается к месту.
    pub(super) fn variant_types(&self, t: Ty, vi: usize) -> Vec<(Ty, String)> {
        match self.variants(t) {
            Some(_) => self.group_types(t, vi),
            None => Vec::new(),
        }
    }

    fn group_types(&self, t: Ty, g: usize) -> Vec<(Ty, String)> {
        let Some(group) = self.parts(t, g) else {
            return Vec::new();
        };
        let prefix = match group.name {
            "" => String::new(),
            v => format!(".{}", v),
        };
        (0..group.types.len())
            .filter_map(|k| {
                let suffix = match group.names.get(k) {
                    Some(n) => format!("{}.{}", prefix, n),
                    None => format!("{}.{}", prefix, k),
                };
                Some((self.part(t, g, k)?, suffix))
            })
            .collect()
    }

    // ── ограничения ──

    /// Ограничения параметров выполнены у каждого записанного в типе аргумента (E0277). Типы
    /// частей объявленного типа отдельно не проверяются: его объявление проверено при любых
    /// аргументах, которые допускают ограничения.
    fn well_formed(&self, t: Ty) -> Result<(), String> {
        let mut work = vec![Arg::Ty(t)];
        while let Some(a) = work.pop() {
            let Arg::Ty(t) = a else {
                continue;
            };
            if !self.fit.borrow_mut().insert(t) {
                continue;
            }
            if let Node::Named(d, args) = self.node(t) {
                let first = self.types[d].first;
                self.args_fit(first, &args, &Subst::one(first, args.clone()))
                    .map_err(|e| format!("тип {}: {}", self.show(t), e))?;
            }
            self.t.borrow().push_parts(t, &mut work);
        }
        Ok(())
    }

    /// Аргументы подходят к параметрам с номерами от `first`: тип реализует интерфейсы, которых
    /// требуют ограничения, а набор требований не нарушает запретов переменной.
    fn args_fit(&self, first: usize, args: &[Arg], s: &Subst) -> Result<(), String> {
        for (p, a) in (first..).zip(args) {
            let param = &self.params[p];
            match a {
                Arg::Ty(t) => {
                    for b in &param.bounds {
                        let b = self.subst_bound(*b, s);
                        self.holds(*t, b)
                            .map_err(|e| format!("ограничение {}: {}", param.name, e))?;
                    }
                }
                Arg::Reqs(r) => {
                    if let Some((q, without)) = self.banned(p, *r, s) {
                        return Err(format!(
                            "uses ({}) для {}: {} встречает запрет {}",
                            self.show_set(*r),
                            param.name,
                            self.show_req(q),
                            self.show_req(without)
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Ограничение выполнено у типа `t`: он реализует интерфейс (E0277), и требования его
    /// методов — в границе.
    fn holds(&self, t: Ty, b: Bound) -> Result<(), String> {
        if self.prove(t, b.iface).is_none() {
            return Err(format!(
                "{} не выполнено для {} (E0277)",
                self.show_iface(b.iface),
                self.show(t)
            ));
        }
        match (b.uses, self.outside(t, b)) {
            (Some(uses), Some((method, q))) => Err(format!(
                "{} требует {}, а граница — uses ({})",
                self.show_req(method),
                self.show_req(q),
                self.show_set(uses)
            )),
            _ => Ok(()),
        }
    }

    /// Интерфейс с аргументами у типа `t`: ограничения параметров интерфейса выполнены.
    fn iface_fits(&self, t: Ty, i: Ifc) -> Result<(), String> {
        let (id, args) = self.t.borrow().iface(i);
        for a in args.iter() {
            if let Arg::Ty(t) = a {
                self.well_formed(*t)?;
            }
        }
        let s = self.iface_subst(id, t, &args);
        self.args_fit(self.ifaces[id].self_param + 1, &args, &s)
            .map_err(|e| format!("интерфейс {}: {}", self.show_iface(i), e))
    }

    /// Ограничение типа `t` записано правильно: и интерфейс, и граница.
    fn bound_fits(&self, t: Ty, b: Bound) -> Result<(), String> {
        self.iface_fits(t, b.iface)?;
        match b.uses {
            Some(uses) => self
                .reqs_fit(&self.items(uses))
                .map_err(|e| format!("граница {}: {}", self.show_iface(b.iface), e)),
            None => Ok(()),
        }
    }

    // ── требования ──

    /// У пунктов `(T as I).m` тип реализует интерфейс.
    fn reqs_fit(&self, reqs: &[Rq]) -> Result<(), String> {
        for &q in reqs {
            let item = self.t.borrow().item(q);
            let Item::Method { ty, iface, .. } = item else {
                continue;
            };
            self.iface_fits(ty, iface)
                .map_err(|e| format!("{}: {}", self.show_req(q), e))?;
            if self.prove(ty, iface).is_none() {
                return Err(format!(
                    "{}: из ограничений не следует, что {} реализует {} (E0277)",
                    self.show_req(q),
                    self.show(ty),
                    self.show_iface(iface)
                ));
            }
        }
        Ok(())
    }

    /// Требования после подстановки — множеством. Переменная раскрывается в свой набор, а пункт
    /// `(X as I).m` у известного `X` заменяется требованиями найденного метода (раздел 5
    /// плана).
    fn needs(&self, items: &[Rq], s: &Subst) -> Set {
        let mut work = Vec::new();
        self.expand(items, s, &mut work);
        self.open(work)
    }

    /// Требования готового набора.
    fn raised(&self, set: Set) -> Set {
        self.remembered(&self.raised, set, || self.open(self.items(set).to_vec()))
    }

    /// Раскрывает пункты. Раскрытое запоминается и у тех, которые понадобились по дороге: о `W[X]`
    /// спрашивают то же, что уже спросили об `X`. Методы могут требовать друг друга по кругу; у
    /// всех на круге требования одни — всё, чего круг достигает (алгоритм Тарьяна). Набор больше
    /// своей записи по дороге не строится: у длинной цепочки методов, где у каждого своя служба,
    /// такие наборы складывались бы в квадрат.
    fn open(&self, items: Vec<Rq>) -> Set {
        struct Node {
            /// Пункт, который раскрывается; у начального набора его нет.
            q: Option<Rq>,
            /// Чего требует его метод, сколько этого и что из этого уже собрано.
            work: Vec<Rq>,
            size: usize,
            found: Gathered,
            /// Самый ранний из `nodes`, которого он достигает.
            low: usize,
        }
        let node = |q, work: Vec<Rq>, depth, low| Node {
            q,
            size: work.len(),
            work,
            found: Gathered {
                depth,
                ..Gathered::default()
            },
            low,
        };
        let only = match items[..] {
            [q] => Some(q),
            _ => None,
        };
        // раскрываемые и те, чей круг ещё не пройден; `path` — от начального набора к последнему
        let mut nodes = vec![node(None, items, 0, 0)];
        let mut path = vec![0];
        let mut places: HashMap<Rq, usize> = HashMap::new();
        // пройденные, у которых набор не построен
        let mut passed: HashSet<Rq> = HashSet::new();
        loop {
            let at = path[path.len() - 1];
            let top = &mut nodes[at];
            if let Some(q) = top.work.pop() {
                if !self.t.borrow().spend(1) {
                    continue;
                }
                if let Some(&place) = places.get(&q) {
                    top.low = top.low.min(place);
                    continue;
                }
                let known = self.opened.borrow().get(&q).copied();
                if let Some((set, depth)) = known {
                    self.reached(depth);
                    top.found.set(set, depth);
                    continue;
                }
                if passed.contains(&q) {
                    top.found.partial = true;
                    continue;
                }
                match self.measured(|| self.direct(q)) {
                    (Some(work), depth) => {
                        let place = nodes.len();
                        nodes.push(node(Some(q), work, depth, place));
                        places.insert(q, place);
                        path.push(place);
                    }
                    (None, _) => top.found.out.push(q),
                }
                continue;
            }
            path.pop();
            let low = top.low;
            let Some(&up) = path.last() else {
                let set = self.union(&top.found, usize::MAX);
                // без шагов ответа нет, и набор уже ничего не решает
                let set = set.unwrap_or_else(|| self.t.borrow_mut().set_of(Vec::new()));
                if let Some(q) = only {
                    let known = (set, top.found.depth);
                    self.opened.borrow_mut().insert(q, known);
                }
                return set;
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
            let set = match found.partial {
                true => None,
                false => self.union(&found, 32 + 2 * size),
            };
            match set {
                Some(set) => {
                    let depth = found.depth;
                    let mut opened = self.opened.borrow_mut();
                    opened.extend(circle.into_iter().map(|q| (q, (set, depth))));
                    nodes[up].found.set(set, depth);
                }
                None => {
                    passed.extend(circle);
                    nodes[up].found.add(found);
                }
            }
        }
    }

    /// Собранное одним набором; `None` — ради него пришлось бы копировать больше `most` пунктов.
    /// Обычно всё уже есть в одном из наборов, и копировать нечего.
    fn union(&self, found: &Gathered, most: usize) -> Option<Set> {
        if found.out.len() + found.sets.len() > most {
            return None;
        }
        let mut sets = found.sets.clone();
        sets.sort_unstable_by_key(|s| (self.items(*s).len(), *s));
        sets.dedup();
        let largest = sets.pop().map(|set| (set, self.items(set)));
        let sets: Vec<Rc<[Rq]>> = sets.into_iter().map(|set| self.items(set)).collect();
        let mut copied = found.out.len() + sets.iter().map(|set| set.len()).sum::<usize>();
        if copied > most || !self.t.borrow().spend(copied) {
            return None;
        }
        let mut out = found.out.clone();
        out.extend(sets.iter().flat_map(|set| set.iter().copied()));
        if let Some((set, all)) = largest {
            if out.iter().all(|q| all.binary_search(q).is_ok()) {
                return Some(set);
            }
            copied += all.len();
            if copied > most || !self.t.borrow().spend(all.len()) {
                return None;
            }
            out.extend(all.iter().copied());
        }
        Some(self.t.borrow_mut().set_of(out))
    }

    /// Что требует метод пункта `(X as I).m`, а у `eq` и `cmp` кортежа и массива — тех же методов
    /// у элементов. `None` — раскрывать нечего: служба, переменная, метод параметра.
    fn direct(&self, q: Rq) -> Option<Vec<Rq>> {
        let item = self.t.borrow().item(q);
        let Item::Method { ty, iface, method } = item else {
            return None;
        };
        let mut out = Vec::new();
        match self.prove(ty, iface) {
            Some(Proof::Bound) => return None,
            Some(Proof::Builtin) => {
                for ty in self.elements(ty).unwrap_or_else(|| Rc::new([])).iter() {
                    let part = Item::Method {
                        ty: *ty,
                        iface,
                        method,
                    };
                    out.push(self.t.borrow_mut().rq(part));
                }
            }
            Some(Proof::Impl(k, args)) => {
                let (sig, s) = self.method_of(k, args, ty, iface, method);
                if let Some(sig) = sig {
                    self.expand(&sig.uses, &s, &mut out);
                }
            }
            // о том, что тип интерфейса не реализует, скажет проверка места, где он назван
            None => {}
        }
        Some(out)
    }

    /// Требование набора, которое в `allowed` не укладывается: его там нет, и границы ограничений
    /// этого не обещают.
    fn beyond(&self, uses: Set, allowed: Set) -> Option<Rq> {
        self.remembered(&self.excess, (uses, allowed), || {
            let (all, allowed) = (self.items(uses), self.items(allowed));
            self.t.borrow().spend(all.len());
            let inside = |q: Rq| allowed.binary_search(&q).is_ok();
            all.iter().copied().find(|q| !self.lies_within(*q, &inside))
        })
    }

    /// Все ли требования пункта — из тех, для кого верно `inside`. Так, если верно и для него
    /// самого или если это метод параметра, и все пункты какой-нибудь его границы такие — сами
    /// или по своим границам. Круг границ не доказывает ничего, поэтому известное идёт снизу.
    fn lies_within(&self, q: Rq, inside: &dyn Fn(Rq) -> bool) -> bool {
        if inside(q) {
            return true;
        }
        if self.limits(q).is_empty() {
            return false;
        }
        // встреченные границы: чья это и скольких её пунктов ещё не хватает; а у пункта — границы,
        // которым не хватает его
        let mut met: Vec<(Rq, usize)> = Vec::new();
        let mut waiting: HashMap<Rq, Vec<usize>> = HashMap::new();
        let mut proven = Vec::new();
        let mut seen = HashSet::from([q]);
        let mut work = vec![q];
        while let Some(at) = work.pop() {
            for limit in self.limits(at) {
                let items = self.items(self.raised(limit));
                if !self.t.borrow().spend(items.len() + 1) {
                    return false;
                }
                let mut lacking = 0;
                for &r in items.iter().filter(|r| !inside(**r)) {
                    lacking += 1;
                    waiting.entry(r).or_default().push(met.len());
                    if seen.insert(r) {
                        work.push(r);
                    }
                }
                if lacking == 0 {
                    proven.push(at);
                }
                met.push((at, lacking));
            }
        }
        while let Some(at) = proven.pop() {
            if at == q {
                return true;
            }
            for k in waiting.remove(&at).unwrap_or_default() {
                met[k].1 -= 1;
                if met[k].1 == 0 {
                    proven.push(met[k].0);
                }
            }
        }
        false
    }

    /// Границы, в которых лежат требования пункта: они есть у метода параметра.
    fn limits(&self, q: Rq) -> Vec<Set> {
        let item = self.t.borrow().item(q);
        let Item::Method { ty, iface, .. } = item else {
            return Vec::new();
        };
        match self.node(ty) {
            Node::Param(p) => self.promised(p).get(&iface).cloned().unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    fn expand(&self, items: &[Rq], s: &Subst, out: &mut Vec<Rq>) {
        self.t.borrow_mut().subst_reqs(items, s, out);
    }

    /// Метод реализации `k`, найденной для `t: i`, а если его в ней нет — тело по умолчанию, и
    /// подстановка параметров того, чей это метод.
    fn method_of(
        &self,
        k: usize,
        args: Args,
        t: Ty,
        i: Ifc,
        method: &str,
    ) -> (Option<&Sig<'m>>, Subst) {
        let im = &self.impls[k];
        if let Some(&m) = im.index.get(method) {
            return (im.methods.get(m), Subst::one(im.first, args));
        }
        let (id, args) = self.t.borrow().iface(i);
        let iface = &self.ifaces[id];
        let sig = iface.index.get(method).and_then(|m| iface.methods.get(*m));
        (sig, self.iface_subst(id, t, &args))
    }

    /// Требования и запреты самой функции.
    pub(super) fn contract<'s>(&self, sig: &'s Sig<'m>) -> &'s Contract {
        sig.contract.get_or_init(|| {
            let own = Subst::default();
            let (uses, without) = (self.needs(&sig.uses, &own), self.needs(&sig.without, &own));
            let table = self.t.borrow();
            Contract {
                uses: table.set(uses).iter().copied().collect(),
                without: table.set(without).iter().copied().collect(),
            }
        })
    }

    pub(super) fn items(&self, s: Set) -> Rc<[Rq]> {
        self.t.borrow().set(s).clone()
    }

    /// Требование набора, которого у вызывающей нет. Одного вызываемого зовут из многих тел, и
    /// перебор у каждого свой.
    pub(super) fn missing(&self, uses: Set, caller: &Contract) -> Option<Rq> {
        let uses = self.items(uses);
        self.t.borrow().spend(uses.len());
        uses.iter().find(|q| !caller.uses.contains(q)).copied()
    }

    /// Требование и запрет, которые могут встретиться: запреты идут вниз (7.19). Если это
    /// требование и этот запрет есть и у самой вызывающей, их сверят её вызовы.
    pub(super) fn conflict(&self, uses: Set, without: Set, caller: &Contract) -> Option<Meeting> {
        let meet = self.meet(uses, without);
        let deferred = |(q, p): &Meeting| caller.uses.contains(q) && caller.without.contains(p);
        meet.iter().find(|pair| !deferred(pair)).copied()
    }

    /// Все такие пары. Не встречаются разные службы и свойства; переменная и то, что запрещено ей
    /// самой; методы языковых интерфейсов и приостановка: у `==` нет места для `await`, как у
    /// очистки (10.5); метод параметра и то, чего нет в границе его ограничения.
    fn meet(&self, uses: Set, without: Set) -> Rc<[Meeting]> {
        if let Some(known) = self.meetings.borrow().get(&(uses, without)) {
            self.t.borrow().spend(known.len());
            return known.clone();
        }
        let apart = |(q, p): &Meeting| self.lies_within(*q, &|q| self.apart(q, *p));
        let close = self.may_meet(uses, without).into_iter();
        let out: Rc<[Meeting]> = close.filter(|pair| !apart(pair)).collect();
        self.meetings
            .borrow_mut()
            .insert((uses, without), out.clone());
        out
    }

    /// Не встречаются при любых аргументах — без границ ограничений.
    fn apart(&self, q: Rq, p: Rq) -> bool {
        let table = self.t.borrow();
        let banned = |v: usize, q: &Rq| self.params[v].without.contains(q);
        match (table.item(q), table.item(p)) {
            (Item::Var(v), _) if banned(v, &p) => true,
            (_, Item::Var(v)) if banned(v, &q) => true,
            (Item::Method { .. }, Item::Name(SUSPEND))
            | (Item::Name(SUSPEND), Item::Method { .. }) => true,
            (Item::Name(_) | Item::Crash, Item::Name(_) | Item::Crash) => q != p,
            _ => false,
        }
    }

    /// Пары, которые не разводит `apart`.
    fn may_meet(&self, uses: Set, without: Set) -> Vec<Meeting> {
        let table = self.t.borrow();
        let (all, bans) = (table.set(uses), table.set(without));
        table.spend(all.len());
        // служба или свойство встречает только само себя и то, что ещё раскроется
        let opens = |q: &&Rq| matches!(table.item(**q), Item::Var(_) | Item::Method { .. });
        let open: Vec<Rq> = all.iter().filter(opens).copied().collect();
        let mut out = Vec::new();
        for &p in bans.iter() {
            let near: [&[Rq]; 2] = match all.binary_search(&p) {
                _ if opens(&&p) => [all, &[]],
                Ok(k) => [&open, &all[k..=k]],
                Err(_) => [&open, &[]],
            };
            if !table.spend(near[0].len() + 1) {
                break;
            }
            let near = near.into_iter().flatten().copied();
            out.extend(near.filter(|q| !self.apart(*q, p)).map(|q| (q, p)));
        }
        out
    }

    /// Требование, из-за которого вызов помечают `await`: приостановка или переменная, которой
    /// она не запрещена (12.72).
    fn may_suspend(&self, uses: Set) -> Option<Rq> {
        let table = self.t.borrow();
        let found = table.set(uses).iter().find(|q| match table.item(**q) {
            Item::Name(n) => n == SUSPEND,
            Item::Var(v) => !self.params[v].without.contains(&self.suspend),
            Item::Crash | Item::Method { .. } => false,
        });
        found.copied()
    }

    // ── что требует поиска реализаций ──

    /// Правила, для которых нужен поиск реализаций: ограничения во всём записанном, требуемые
    /// интерфейсы, полнота и сигнатуры реализаций, простота полей, граница требований. Прелюдию
    /// проверяют один раз, отдельно (`std`).
    fn check_rules(&self, std: bool) -> R<()> {
        for d in self.types.iter().filter(|d| d.std == std) {
            let what = if d.is_enum {
                "перечисление"
            } else {
                "запись"
            };
            let at = format!("{} {}", what, d.name);
            self.settle(&at, self.check_type(&at, d))?;
        }
        for i in self.ifaces.iter().filter(|i| i.std == std) {
            let at = format!("интерфейс {}", ir_text::brief_name(&i.decl.name));
            self.settle(&at, self.check_iface(&at, i))?;
        }
        for f in &self.funcs {
            self.check_sig(&format!("функция {}", f.func.name), f)?;
        }
        for im in self.impls.iter().filter(|im| im.std == std) {
            self.settle(&im.at, self.check_impl(im))?;
        }
        Ok(())
    }

    /// Ограничения выполнены в типах полей и значений вариантов.
    fn check_type(&self, at: &str, d: &TypeDecl<'m>) -> R<()> {
        self.check_bounds(at, d.first..d.first + d.generics.len())?;
        for g in &d.groups {
            for (k, t) in g.types.iter().enumerate() {
                if let Err(e) = self.well_formed(*t) {
                    let part = match (g.name, g.names.get(k)) {
                        ("", Some(n)) => format!("поле {}", n),
                        (v, Some(n)) => format!("вариант {}, поле {}", v, n),
                        (v, None) => format!("вариант {}", v),
                    };
                    return decl_err(at, format!("{}: {}", part, e));
                }
            }
        }
        Ok(())
    }

    /// Ограничения параметров сами записаны правильно.
    fn check_bounds(&self, at: &str, params: Range<usize>) -> R<()> {
        for p in params {
            let param = &self.params[p];
            if param.bounds.is_empty() {
                continue;
            }
            let t = self.t.borrow_mut().ty(Node::Param(p));
            for b in &param.bounds {
                if let Err(e) = self.bound_fits(t, *b) {
                    return decl_err(at, format!("параметр {}: {}", param.name, e));
                }
            }
        }
        Ok(())
    }

    /// Заголовок функции или метода `at`.
    fn check_sig(&self, at: &str, sig: &Sig<'m>) -> R<()> {
        self.settle(at, self.sig_holds(at, sig))
    }

    /// Ограничения выполнены во всех типах заголовка, у пунктов `(T as I).m` тип реализует
    /// интерфейс, и ничто не стоит и в требованиях, и в запретах (7.19).
    fn sig_holds(&self, at: &str, sig: &Sig<'m>) -> R<()> {
        self.check_bounds(at, sig.generics())?;
        for (p, t) in sig.func.params.iter().zip(&sig.params) {
            if let Err(e) = self.well_formed(*t) {
                return decl_err(at, format!("параметр {}: {}", p.name, e));
            }
        }
        if let Err(e) = self.well_formed(sig.result) {
            return decl_err(at, format!("результат: {}", e));
        }
        for list in [&sig.uses, &sig.without] {
            if let Err(e) = self.reqs_fit(list) {
                return decl_err(at, e);
            }
        }
        let own = self.contract(sig);
        let mut both: Vec<Rq> = own.uses.intersection(&own.without).copied().collect();
        both.sort_unstable();
        match both.first() {
            Some(q) => decl_err(
                at,
                format!(
                    "{} и в требованиях uses, и в запретах without",
                    self.show_req(*q)
                ),
            ),
            None => Ok(()),
        }
    }

    fn check_iface(&self, at: &str, i: &Iface<'m>) -> R<()> {
        let first = i.self_param + 1;
        self.check_bounds(at, first..first + i.decl.generics.len())?;
        let self_ty = self.t.borrow_mut().ty(Node::Param(i.self_param));
        for s in &i.supers {
            if let Err(e) = self.bound_fits(self_ty, *s) {
                return decl_err(at, format!("требуемый интерфейс: {}", e));
            }
        }
        for m in &i.methods {
            let at = format!("{}, метод {}", at, m.func.name);
            // пункт `(T as I).m` аргументов обобщения метода не несёт
            if i.std && !m.func.generics.is_empty() {
                return decl_err(
                    &at,
                    "у метода языкового интерфейса нет параметров обобщения".to_string(),
                );
            }
            self.check_sig(&at, m)?;
        }
        Ok(())
    }

    fn check_impl(&self, im: &Impl<'m>) -> R<()> {
        self.check_bounds(&im.at, im.generics())?;
        if let Err(e) = self.well_formed(im.for_type) {
            return decl_err(&im.at, e);
        }
        for m in &im.methods {
            self.check_sig(&format!("{}, метод {}", im.at, m.func.name), m)?;
        }
        let Some(i) = im.iface else {
            return Ok(());
        };
        if let Err(e) = self.iface_fits(im.for_type, i) {
            return decl_err(&im.at, e);
        }
        let (id, args) = self.t.borrow().iface(i);
        let iface = &self.ifaces[id];
        let s = self.iface_subst(id, im.for_type, &args);
        // требуемые — все, и через другие интерфейсы: ограничение обещает их сразу, а
        // `impl[T: I] J for T` доказывает требуемый `J` самой этой реализацией, и чего требует
        // уже `J`, без этого не проверил бы никто (так же rustc)
        let direct = iface
            .supers
            .iter()
            .map(|sup| self.subst_bound(*sup, &s))
            .collect();
        let required = self.with_required(im.for_type, direct, &mut self.implied.borrow_mut());
        for sup in required {
            if self.prove(im.for_type, sup.iface).is_none() {
                return decl_err(
                    &im.at,
                    format!(
                        "{} не реализует {}, а его требует {} (E0277)",
                        self.show(im.for_type),
                        self.show_iface(sup.iface),
                        self.show_iface(i)
                    ),
                );
            }
            if let Err(e) = self.holds(im.for_type, sup) {
                return decl_err(&im.at, format!("{}; её требует {}", e, self.show_iface(i)));
            }
        }
        for mine in &im.methods {
            let name = mine.func.name.as_str();
            let Some(theirs) = iface.index.get(name).map(|k| &iface.methods[*k]) else {
                return decl_err(
                    &im.at,
                    format!(
                        "метода {} у интерфейса {} нет (E0407)",
                        name, iface.decl.name
                    ),
                );
            };
            let at = format!("{}, метод {}", im.at, name);
            self.same_sig(&at, iface.std, theirs, mine, &s)?;
        }
        if let Some(m) = iface.required.iter().find(|m| !im.index.contains_key(*m)) {
            return decl_err(&im.at, format!("нет метода {} (E0046)", m));
        }
        if i == self.copy {
            self.copy_parts(im)?;
        }
        Ok(())
    }

    /// Части типа, который реализует `Copy`, сами простые — при ограничениях реализации (E0204).
    fn copy_parts(&self, im: &Impl<'m>) -> R<()> {
        let groups = match self.t.borrow().node(im.for_type) {
            Node::Named(d, _) => &self.types[*d].groups,
            _ => return Ok(()),
        };
        self.t.borrow().spend(groups.len());
        for (g, group) in groups.iter().enumerate() {
            // сначала — по счёту: перебор только для сообщения
            if self.payload_of(im.for_type, g).is_some_and(|c| c.1 == 0) {
                continue;
            }
            for k in 0..group.types.len() {
                let Some(t) = self.part(im.for_type, g, k).filter(|t| !self.is_copy(*t)) else {
                    continue;
                };
                let part = match (group.name, group.names.get(k)) {
                    ("", Some(n)) => format!("поле {}", n),
                    (v, _) => format!("значение варианта {}", v),
                };
                return decl_err(
                    &im.at,
                    format!("{} типа {} не простое (E0204)", part, self.show(t)),
                );
            }
        }
        Ok(())
    }

    /// Метод реализации совпадает с методом интерфейса, где `Self` — тип реализации: параметры
    /// обобщения, параметры, режимы и типы (E0050, E0053). Требования — в границе интерфейса
    /// (7.17): `crash` ею не ограничен, пока его не запрещает сам метод интерфейса. У языковых
    /// интерфейсов границы нет (7.18), но приостановиться их метод не может.
    fn same_sig(&self, at: &str, lang: bool, theirs: &Sig<'m>, mine: &Sig<'m>, s: &Subst) -> R<()> {
        let (tf, mf) = (theirs.func, mine.func);
        let kinds = |f: &'m Func| f.generics.iter().map(|g| param_of(g).1);
        if !kinds(tf).eq(kinds(mf)) {
            return decl_err(
                at,
                "параметры обобщения не те, что у интерфейса".to_string(),
            );
        }
        let own: Args = mine.generics().map(|p| self.own_arg(p)).collect();
        let s = s.clone().with(theirs.first, own);
        for (t, m) in theirs.generics().zip(mine.generics()) {
            let (t, m) = (&self.params[t], &self.params[m]);
            let banned: Vec<Rq> = t.without.iter().copied().collect();
            let mut theirs = Vec::new();
            self.expand(&banned, &s, &mut theirs);
            let same = self.bound_set(&t.bounds, &s)
                == self.bound_set(&m.bounds, &Subst::default())
                && theirs.into_iter().collect::<HashSet<_>>() == m.without;
            if !same {
                return decl_err(
                    at,
                    format!("ограничения параметра {} не те, что у интерфейса", m.name),
                );
            }
        }
        if tf.params.len() != mf.params.len() {
            return decl_err(
                at,
                format!(
                    "параметров {}, а у интерфейса {} (E0050)",
                    mf.params.len(),
                    tf.params.len()
                ),
            );
        }
        let same = |t: Ty, m: Ty, what: &str| {
            let t = self.t.borrow_mut().subst(t, &s);
            if t == m {
                return Ok(());
            }
            let (m, t) = (self.show(m), self.show(t));
            decl_err(
                at,
                format!("{} типа {}, а у интерфейса {} (E0053)", what, m, t),
            )
        };
        for (k, p) in mf.params.iter().enumerate() {
            let what = format!("параметр {}", p.name);
            if p.mode != tf.params[k].mode {
                return decl_err(
                    at,
                    format!("{}: режим не тот, что у интерфейса (E0053)", what),
                );
            }
            same(theirs.params[k], mine.params[k], &what)?;
        }
        same(theirs.result, mine.result, "результат")?;
        self.within_boundary(at, lang, theirs, mine, &s)
    }

    /// Ограничения после подстановки, с раскрытыми границами.
    fn bound_set(&self, bounds: &[Bound], s: &Subst) -> HashSet<Bound> {
        let raised = |b: &Bound| {
            let uses = b.uses.map(|r| self.needs(&self.items(r), s));
            let iface = self.t.borrow_mut().subst_ifc(b.iface, s);
            Bound { iface, uses }
        };
        bounds.iter().map(raised).collect()
    }

    /// Требования метода реализации — в границе метода интерфейса, а его запреты держатся при
    /// любых аргументах: в обобщённом коде вызов видит только метод интерфейса.
    fn within_boundary(
        &self,
        at: &str,
        lang: bool,
        theirs: &Sig<'m>,
        mine: &Sig<'m>,
        s: &Subst,
    ) -> R<()> {
        let own = self.needs(&mine.uses, &Subst::default());
        let declared = Contract {
            uses: self
                .items(self.needs(&theirs.uses, s))
                .iter()
                .copied()
                .collect(),
            without: self
                .items(self.needs(&theirs.without, s))
                .iter()
                .copied()
                .collect(),
        };
        if !lang {
            let promised = declared.uses.iter().copied();
            let allowed: Vec<Rq> = promised.chain([self.crash]).collect();
            let allowed = self.t.borrow_mut().set_of(allowed);
            if let Some(q) = self.beyond(own, allowed) {
                return decl_err(
                    at,
                    format!(
                        "требование {} за границей интерфейса: у его метода такого требования нет (7.17)",
                        self.show_req(q)
                    ),
                );
            }
        }
        let mut banned: Vec<Rq> = self
            .items(self.needs(&mine.without, &Subst::default()))
            .iter()
            .copied()
            .collect();
        banned.extend(declared.without.iter().copied());
        if lang {
            banned.push(self.suspend);
        }
        let banned = self.t.borrow_mut().set_of(banned);
        match self.conflict(own, banned, &declared) {
            Some((q, p)) if p == self.suspend && lang => decl_err(
                at,
                format!(
                    "требование {}: метод языкового интерфейса не приостанавливается — у ==, try и очистки нет места для await",
                    self.show_req(q)
                ),
            ),
            Some((q, p)) => decl_err(
                at,
                format!(
                    "требование {} встречает запрет {} при каких-то аргументах, а вызов через интерфейс этого не увидит",
                    self.show_req(q),
                    self.show_req(p)
                ),
            ),
            None => Ok(()),
        }
    }

    // ── вызываемое ──

    /// Что вызывает `call`: сигнатура с аргументами этого вызова. Аргументов столько, сколько
    /// параметров, и ограничения выполнены (правило 4); у `(X as I).m` тип реализует интерфейс,
    /// и `m` — его метод (правило 5).
    pub(super) fn target(
        &self,
        scope: &Scope<'m>,
        callee: &'m Callee,
    ) -> Result<Rc<Target<'m>>, String> {
        let text = || ir_text::brief_callee(callee);
        match callee {
            Callee::Func { name, args } => {
                let Some(&id) = self.func_ids.get(name.as_str()) else {
                    return Err(format!("нет функции {}", name));
                };
                let sig = &self.funcs[id];
                let args = self.call_args(scope, sig, args, &text)?;
                self.cached(Key::Func(id, args.clone()), || {
                    let s = Subst::one(sig.first, args.clone());
                    self.args_fit(sig.first, &args, &s)
                        .map_err(|e| format!("вызов {}: {}", text(), e))?;
                    let uses = self.needs(&sig.uses, &s);
                    Ok(self.instance("функция", text(), sig, &s, uses))
                })
            }
            Callee::Inherent { ty, method, args } => {
                let t = self.resolve(scope, ty)?;
                self.well_formed(t)?;
                let sought = [Arg::Ty(t)];
                let near = match self.inherent.get(method.as_str()) {
                    Some(index) => index.find(&self.t.borrow(), &sought),
                    None => Vec::new(),
                };
                let found = near.into_iter().find_map(|k| {
                    let im = &self.impls[k];
                    let count = im.decl.generics.len();
                    let table = self.t.borrow();
                    let bound = table.match_head(&im.head, &sought, im.first, count)?;
                    Some((im, bound))
                });
                let Some((im, bound)) = found else {
                    return Err(format!(
                        "у {} нет собственного метода {}",
                        self.show(t),
                        method
                    ));
                };
                let sig = &im.methods[im.index[method.as_str()]];
                let args = self.call_args(scope, sig, args, &text)?;
                self.cached(Key::Inherent(t, method, args.clone()), || {
                    let s = Subst::one(im.first, bound.clone()).with(sig.first, args.clone());
                    self.args_fit(im.first, &bound, &s)
                        .and_then(|_| self.args_fit(sig.first, &args, &s))
                        .map_err(|e| format!("вызов {}: {}", text(), e))?;
                    let uses = self.needs(&sig.uses, &s);
                    Ok(self.instance("метод", text(), sig, &s, uses))
                })
            }
            Callee::Iface {
                ty,
                iface,
                method,
                args,
            } => {
                let t = self.resolve(scope, ty)?;
                self.well_formed(t)?;
                let i = self.resolve_iface(scope, iface)?;
                self.iface_fits(t, i)?;
                let (id, iargs) = self.t.borrow().iface(i);
                let decl = &self.ifaces[id];
                let Some(sig) = decl.index.get(method.as_str()).map(|m| &decl.methods[*m]) else {
                    return Err(format!(
                        "у интерфейса {} нет метода {}",
                        self.show_iface(i),
                        method
                    ));
                };
                let args = self.call_args(scope, sig, args, &text)?;
                self.cached(Key::Iface(t, i, &sig.func.name, args.clone()), || {
                    let Some(proof) = self.prove(t, i) else {
                        return Err(format!(
                            "вызов {}: {} не реализует {} (E0277)",
                            text(),
                            self.show(t),
                            self.show_iface(i)
                        ));
                    };
                    let s = self
                        .iface_subst(id, t, &iargs)
                        .with(sig.first, args.clone());
                    self.args_fit(sig.first, &args, &s)
                        .map_err(|e| format!("вызов {}: {}", text(), e))?;
                    let uses = self.method_uses(decl.std, proof, t, i, sig, &args, &s);
                    Ok(self.instance("метод", text(), sig, &s, uses))
                })
            }
        }
    }

    /// Требования метода интерфейса у типа. У языкового интерфейса это пункт `(X as I).m`: у
    /// параметра он остаётся, у известного типа раскрывается. У интерфейса программы — то, что
    /// записано у найденного метода, а у параметра — граница, и `crash`, если метод его себе не
    /// запретил.
    #[allow(clippy::too_many_arguments)]
    fn method_uses(
        &self,
        lang: bool,
        proof: Proof,
        t: Ty,
        i: Ifc,
        sig: &Sig<'m>,
        args: &Args,
        s: &Subst,
    ) -> Set {
        if lang {
            let item = self.t.borrow_mut().rq(Item::Method {
                ty: t,
                iface: i,
                method: &sig.func.name,
            });
            return self.open(vec![item]);
        }
        if let Proof::Impl(k, bound) = proof {
            let (found, own) = self.method_of(k, bound, t, i, &sig.func.name);
            if let Some(found) = found {
                return self.needs(&found.uses, &own.with(found.first, args.clone()));
            }
        }
        let mut uses = sig.uses.clone();
        if !sig.without.contains(&self.crash) {
            uses.push(self.crash);
        }
        self.needs(&uses, s)
    }

    /// Аргументы обобщения вызова.
    fn call_args(
        &self,
        scope: &Scope<'m>,
        sig: &Sig<'m>,
        args: &'m [GenArg],
        text: &dyn Fn() -> String,
    ) -> Result<Args, String> {
        let args = kinds_match(&sig.func.generics, args)
            .and_then(|_| self.resolve_args(scope, args))
            .map_err(|e| format!("вызов {}: {}", text(), e))?;
        for a in args.iter() {
            if let Arg::Ty(t) = a {
                self.well_formed(*t)?;
            }
        }
        Ok(args)
    }

    fn cached(
        &self,
        key: Key<'m>,
        make: impl FnOnce() -> Result<Target<'m>, String>,
    ) -> Result<Rc<Target<'m>>, String> {
        if let Some(known) = self.targets.borrow().get(&key) {
            return Ok(known.clone());
        }
        let target = Rc::new(make()?);
        self.targets.borrow_mut().insert(key, target.clone());
        Ok(target)
    }

    fn instance(
        &self,
        kind: &'static str,
        name: String,
        sig: &Sig<'m>,
        s: &Subst,
        uses: Set,
    ) -> Target<'m> {
        let without = self.needs(&sig.without, s);
        let suspends = self.may_suspend(uses);
        let mut table = self.t.borrow_mut();
        Target {
            kind,
            name,
            func: sig.func,
            params: sig.params.iter().map(|t| table.subst(*t, s)).collect(),
            result: table.subst(sig.result, s),
            source: sig.source,
            uses,
            without,
            suspends,
        }
    }

    // ── тела ──

    /// Функция по имени.
    pub(super) fn func(&self, name: &str) -> Option<&Sig<'m>> {
        self.func_ids.get(name).map(|id| &self.funcs[*id])
    }

    /// Методы с телами, объявленные в модуле (`std` — в прелюдии): у реализаций — все, у
    /// интерфейсов — реализации по умолчанию. Вместе с заголовком — имя для сообщений.
    pub(super) fn bodies(&self, std: bool) -> Vec<(String, &Sig<'m>)> {
        let mut out = Vec::new();
        for i in self.ifaces.iter().filter(|i| i.std == std) {
            let name = ir_text::brief_name(&i.decl.name);
            for (sig, m) in i.methods.iter().zip(&i.decl.methods) {
                if m.default {
                    out.push((format!("метод (Self as {}).{}", name, m.func.name), sig));
                }
            }
        }
        for im in self.impls.iter().filter(|im| im.std == std) {
            let t = ir_text::brief_ty(&im.decl.for_type);
            let of = match &im.decl.iface {
                Some(i) => format!("({} as {})", t, ir_text::brief_iface(i)),
                None => format!("({})", t),
            };
            for sig in &im.methods {
                out.push((format!("метод {}.{}", of, sig.func.name), sig));
            }
        }
        out
    }
}

/// Что названо в аргументах: параметры, объявленные типы и наборы требований.
#[derive(Default)]
struct Mentioned {
    params: HashSet<usize>,
    types: Vec<usize>,
    sets: Vec<Set>,
}

/// Ссылок опыта шага 3 в обобщённом коде нет (план, раздел 3, «Не входит»).
const NO_REFS: &str = "ссылки опыта шага 3 в обобщённом коде и в интерфейсах — шаг 5";
