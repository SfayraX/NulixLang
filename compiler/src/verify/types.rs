//! Типы проверщика: у каждого типа — номер.
//!
//! Одинаковые типы получают один номер, поэтому сравнить два типа — сравнить два числа, а тип,
//! построенный подстановкой, делит части с уже известными: `(T, T)` при большом `T` — один новый
//! узел, а не две копии. Так же хранятся пункты требований, их наборы и интерфейсы с
//! аргументами. Наборы — множества: порядок и повторы пунктов в записи не важны.
//!
//! Работа подстановки и поиска реализаций ограничена: каждый узел записанного текста даёт
//! `WORK_PER_NODE` шагов, и ещё `WORK` есть у модуля сразу. Построенный узел стоит столько шагов,
//! сколько у него частей, а новый — ещё `NEW_TYPE`. Поэтому время проверки и память линейны по
//! размеру модуля, что бы в нём ни было, — а поиск реализаций сам по себе бывает
//! экспоненциальным.

use crate::ir::Scalar;
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;
use std::rc::Rc;

/// Шаги подстановки и поиска, которые есть у любого модуля.
pub(super) const WORK: u64 = 1 << 20;

/// Шаги, которые добавляет каждый узел записанного текста.
pub(super) const WORK_PER_NODE: u64 = 16;

/// Шаги, которых стоит новый тип сверх обхода: он остаётся в памяти.
const NEW_TYPE: usize = 2;

/// Номер типа.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct Ty(u32);

/// Тип `()` — первый в таблице.
pub(super) const UNIT: Ty = Ty(0);

impl Ty {
    pub(super) fn index(self) -> usize {
        self.0 as usize
    }
}

/// Номер пункта требований.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct Rq(u32);

/// Номер набора требований.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct Set(u32);

/// Номер интерфейса с аргументами.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct Ifc(u32);

/// Аргумент обобщения: тип или набор требований.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Arg {
    Ty(Ty),
    Reqs(Set),
}

pub(super) type Args = Rc<[Arg]>;

/// Тип: чем он построен и из каких частей.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Node {
    Scalar(Scalar),
    Unit,
    Tuple(Rc<[Ty]>),
    Array(Ty, u64),
    /// Запись или перечисление: номер объявления и аргументы.
    Named(usize, Args),
    /// Параметр типа: номер среди всех параметров обобщения модуля. `Self` интерфейса — тоже
    /// параметр, а `Self` реализации — сам её тип.
    Param(usize),
    /// Ссылка опыта шага 3: изменяемая ли и на что ведёт.
    Ref(bool, Ty),
}

/// Пункт требований.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Item<'m> {
    Name(&'m str),
    Crash,
    /// Переменная требований: номер среди параметров обобщения.
    Var(usize),
    /// Требования метода языкового интерфейса у типа.
    Method {
        ty: Ty,
        iface: Ifc,
        method: &'m str,
    },
}

/// Подстановка: аргументы вместо параметров, номера которых идут подряд с названного.
#[derive(Debug, Clone, Default)]
pub(super) struct Subst {
    parts: Vec<(usize, Args)>,
}

impl Subst {
    pub(super) fn one(first: usize, args: Args) -> Self {
        Subst::default().with(first, args)
    }

    pub(super) fn with(mut self, first: usize, args: Args) -> Self {
        if !args.is_empty() {
            self.parts.push((first, args));
        }
        self
    }

    pub(super) fn get(&self, param: usize) -> Option<Arg> {
        self.parts
            .iter()
            .find_map(|(first, args)| args.get(param.checked_sub(*first)?).copied())
    }
}

/// Нумерация значений: одинаковые — один номер.
#[derive(Debug)]
struct Numbered<T> {
    all: Vec<T>,
    index: HashMap<T, u32>,
}

impl<T: Clone + Eq + Hash> Numbered<T> {
    fn new() -> Self {
        Numbered {
            all: Vec::new(),
            index: HashMap::new(),
        }
    }

    fn number(&mut self, v: T) -> u32 {
        if let Some(&n) = self.index.get(&v) {
            return n;
        }
        let n = self.all.len() as u32;
        self.all.push(v.clone());
        self.index.insert(v, n);
        n
    }

    fn get(&self, n: u32) -> &T {
        &self.all[n as usize]
    }
}

/// Чем построен верх аргумента — шаг указателя реализаций. У записи и перечисления рядом число
/// аргументов: по нему указатель знает, сколько частей пропустить. Набор требований — одно целое.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Head {
    Scalar(Scalar),
    Unit,
    Tuple(usize),
    Array(u64),
    Named(usize, usize),
    Ref(bool),
    Reqs(Set),
}

impl Head {
    fn arity(self) -> usize {
        match self {
            Head::Scalar(_) | Head::Unit | Head::Reqs(_) => 0,
            Head::Tuple(n) | Head::Named(_, n) => n,
            Head::Array(_) | Head::Ref(_) => 1,
        }
    }
}

#[derive(Debug)]
pub(super) struct Table<'m> {
    types: Numbered<Node>,
    /// Есть ли в типе параметры обобщения — по номеру типа.
    open: Vec<bool>,
    items: Numbered<Item<'m>>,
    sets: Numbered<Rc<[Rq]>>,
    /// То же у набора требований: есть ли в нём переменные и методы параметров.
    open_sets: Vec<bool>,
    ifaces: Numbered<(usize, Args)>,
    /// Сколько шагов работы осталось и сколько даёт узел записи.
    left: Cell<u64>,
    per_node: u64,
}

impl<'m> Table<'m> {
    /// `steps` — сколько всего шагов работы вместо обычного бюджета (`verify_with_steps`).
    pub(super) fn new(steps: Option<u64>) -> Self {
        let mut table = Table {
            types: Numbered::new(),
            open: Vec::new(),
            items: Numbered::new(),
            sets: Numbered::new(),
            open_sets: Vec::new(),
            ifaces: Numbered::new(),
            left: Cell::new(steps.unwrap_or(WORK)),
            per_node: if steps.is_some() { 0 } else { WORK_PER_NODE },
        };
        let unit = table.ty(Node::Unit);
        debug_assert_eq!(unit, UNIT);
        table
    }

    // ── работа ──

    /// Записанный текст из `n` узлов прочитан: за него — шаги работы.
    pub(super) fn earn(&self, n: usize) {
        let more = self.per_node.saturating_mul(n as u64);
        if self.left.get() > 0 {
            self.left.set(self.left.get().saturating_add(more));
        }
    }

    /// Списывает `n` шагов; `false` — шагов больше нет, и дальше работать незачем: модуль
    /// отвергнут (`exhausted`).
    pub(super) fn spend(&self, n: usize) -> bool {
        self.left.set(self.left.get().saturating_sub(n as u64));
        self.left.get() > 0
    }

    pub(super) fn exhausted(&self) -> bool {
        self.left.get() == 0
    }

    // ── узлы ──

    pub(super) fn ty(&mut self, node: Node) -> Ty {
        let open = match &node {
            Node::Scalar(_) | Node::Unit => false,
            Node::Param(_) => true,
            Node::Tuple(ts) => ts.iter().any(|t| self.is_open(*t)),
            Node::Array(t, _) | Node::Ref(_, t) => self.is_open(*t),
            Node::Named(_, args) => self.args_open(args),
        };
        let n = self.types.number(node);
        if n as usize == self.open.len() {
            self.open.push(open);
            self.spend(NEW_TYPE);
        }
        Ty(n)
    }

    pub(super) fn node(&self, t: Ty) -> &Node {
        self.types.get(t.0)
    }

    /// Есть ли в типе что подставлять.
    pub(super) fn is_open(&self, t: Ty) -> bool {
        self.open[t.index()]
    }

    fn args_open(&self, args: &[Arg]) -> bool {
        args.iter().any(|a| match a {
            Arg::Ty(t) => self.is_open(*t),
            Arg::Reqs(s) => self.set_open(*s),
        })
    }

    fn set_open(&self, s: Set) -> bool {
        self.open_sets[s.0 as usize]
    }

    pub(super) fn rq(&mut self, item: Item<'m>) -> Rq {
        Rq(self.items.number(item))
    }

    pub(super) fn item(&self, q: Rq) -> Item<'m> {
        *self.items.get(q.0)
    }

    /// Набор из этих пунктов: по возрастанию номеров, без повторов.
    pub(super) fn set_of(&mut self, mut items: Vec<Rq>) -> Set {
        items.sort_unstable();
        items.dedup();
        let opens = |q: &Rq| matches!(self.item(*q), Item::Var(_) | Item::Method { .. });
        let open = items.iter().any(opens);
        let n = self.sets.number(items.into());
        if n as usize == self.open_sets.len() {
            self.open_sets.push(open);
        }
        Set(n)
    }

    pub(super) fn set(&self, s: Set) -> &Rc<[Rq]> {
        self.sets.get(s.0)
    }

    pub(super) fn ifc(&mut self, iface: usize, args: Args) -> Ifc {
        Ifc(self.ifaces.number((iface, args)))
    }

    pub(super) fn iface(&self, i: Ifc) -> (usize, Args) {
        self.ifaces.get(i.0).clone()
    }

    /// Параметр как аргумент самого себя: `T` или `uses (E)`.
    pub(super) fn own_arg(&mut self, param: usize, is_type: bool) -> Arg {
        if is_type {
            Arg::Ty(self.ty(Node::Param(param)))
        } else {
            let q = self.rq(Item::Var(param));
            Arg::Reqs(self.set_of(vec![q]))
        }
    }

    // ── подстановка ──

    /// Тип после подстановки. Обходится запись типа из объявления; подставленное не обходится —
    /// оно уже с номером. Построенный узел стоит столько шагов, сколько у него частей.
    pub(super) fn subst(&mut self, t: Ty, s: &Subst) -> Ty {
        if !self.is_open(t) || !self.spend(1) {
            return t;
        }
        let node = match self.node(t).clone() {
            Node::Param(p) => {
                return match s.get(p) {
                    Some(Arg::Ty(u)) => u,
                    _ => t,
                }
            }
            Node::Tuple(ts) => {
                self.spend(ts.len());
                Node::Tuple(ts.iter().map(|t| self.subst(*t, s)).collect())
            }
            Node::Array(t, n) => Node::Array(self.subst(t, s), n),
            Node::Ref(m, t) => Node::Ref(m, self.subst(t, s)),
            Node::Named(d, args) => Node::Named(d, self.subst_args(&args, s)),
            node @ (Node::Scalar(_) | Node::Unit) => node,
        };
        self.ty(node)
    }

    pub(super) fn subst_args(&mut self, args: &Args, s: &Subst) -> Args {
        self.spend(args.len());
        if !self.args_open(args) {
            return args.clone();
        }
        args.iter()
            .map(|a| match a {
                Arg::Ty(t) => Arg::Ty(self.subst(*t, s)),
                Arg::Reqs(r) => Arg::Reqs(self.subst_set(*r, s)),
            })
            .collect()
    }

    /// Набор после подстановки.
    pub(super) fn subst_set(&mut self, set: Set, s: &Subst) -> Set {
        if !self.set_open(set) || !self.spend(self.set(set).len()) {
            return set;
        }
        let mut out = Vec::new();
        self.subst_reqs(&self.set(set).clone(), s, &mut out);
        self.set_of(out)
    }

    /// Пункты после подстановки: переменная раскрывается в свой набор, а у пункта `(T as I).m`
    /// подставляются тип и интерфейс — что нужно самому методу, находит `Decls::needs`.
    pub(super) fn subst_reqs(&mut self, items: &[Rq], s: &Subst, out: &mut Vec<Rq>) {
        for &q in items {
            match self.item(q) {
                Item::Var(v) => self.expand_var(q, v, s, out),
                Item::Method { ty, iface, method } => {
                    let ty = self.subst(ty, s);
                    let iface = self.subst_ifc(iface, s);
                    out.push(self.rq(Item::Method { ty, iface, method }));
                }
                Item::Name(_) | Item::Crash => out.push(q),
            }
        }
    }

    /// Пункты, в которые подстановка раскрывает переменную требований.
    fn expand_var(&self, q: Rq, var: usize, s: &Subst, out: &mut Vec<Rq>) {
        match s.get(var) {
            Some(Arg::Reqs(r)) => {
                let r = self.set(r);
                if self.spend(r.len() + 1) {
                    out.extend(r.iter().copied());
                }
            }
            _ => out.push(q),
        }
    }

    pub(super) fn subst_ifc(&mut self, i: Ifc, s: &Subst) -> Ifc {
        let (iface, args) = self.iface(i);
        let args = self.subst_args(&args, s);
        self.ifc(iface, args)
    }

    // ── сопоставление ──

    /// Аргументы параметров заголовка — их номера идут подряд с `first`, — при которых он
    /// совпадает с искомым. Каждый параметр в заголовке встречается (E0207), поэтому у
    /// подошедшего аргументы есть у всех.
    pub(super) fn match_head(
        &self,
        head: &[Arg],
        sought: &[Arg],
        first: usize,
        count: usize,
    ) -> Option<Args> {
        self.spend(head.len() + count);
        let mut bound = vec![None; count];
        let fits = head.len() == sought.len()
            && head
                .iter()
                .zip(sought)
                .all(|(p, a)| self.matches(*p, *a, first, &mut bound));
        if !fits {
            return None;
        }
        bound.into_iter().collect()
    }

    /// Сопоставляет образец с типом: параметры образца с номерами от `first` — переменные, и
    /// `bound` получает их аргументы; всё остальное совпадает. Обходится только образец.
    fn matches(&self, pat: Arg, arg: Arg, first: usize, bound: &mut [Option<Arg>]) -> bool {
        let (pat, t) = match (pat, arg) {
            (Arg::Ty(p), Arg::Ty(t)) => (p, t),
            (Arg::Reqs(p), Arg::Reqs(r)) => {
                return match self.only_var(p) {
                    Some(v) => Self::bind(v, arg, first, bound),
                    None => p == r,
                }
            }
            _ => return false,
        };
        if !self.is_open(pat) {
            return pat == t;
        }
        // шаг — у каждой части, и у той, где подставлять нечего: сверить нужно и её
        if !self.spend(self.head(pat).map_or(1, Head::arity)) {
            return false;
        }
        match (self.node(pat), self.node(t)) {
            (Node::Param(p), _) => Self::bind(*p, arg, first, bound),
            (Node::Tuple(ps), Node::Tuple(ts)) => {
                ps.len() == ts.len()
                    && ps
                        .iter()
                        .zip(ts.iter())
                        .all(|(p, t)| self.matches(Arg::Ty(*p), Arg::Ty(*t), first, bound))
            }
            (Node::Array(p, n), Node::Array(t, m)) => {
                n == m && self.matches(Arg::Ty(*p), Arg::Ty(*t), first, bound)
            }
            (Node::Named(a, ps), Node::Named(b, ts)) => {
                a == b
                    && ps.len() == ts.len()
                    && ps
                        .iter()
                        .zip(ts.iter())
                        .all(|(p, t)| self.matches(*p, *t, first, bound))
            }
            _ => false,
        }
    }

    /// Привязывает параметр образца; уже привязанный обязан совпасть. Других параметров в
    /// заголовке реализации не бывает.
    fn bind(param: usize, arg: Arg, first: usize, bound: &mut [Option<Arg>]) -> bool {
        let slot = param.checked_sub(first).and_then(|k| bound.get_mut(k));
        match slot {
            Some(Some(old)) => *old == arg,
            Some(slot) => {
                *slot = Some(arg);
                true
            }
            None => false,
        }
    }

    /// Переменная, если набор — она одна.
    fn only_var(&self, s: Set) -> Option<usize> {
        match self.set(s).as_ref() {
            [q] => match self.item(*q) {
                Item::Var(v) => Some(v),
                _ => None,
            },
            _ => None,
        }
    }

    /// Стоит ли в наборе переменная вместе с другими пунктами: в заголовке реализации такой
    /// набор сопоставлялся бы неоднозначно.
    pub(super) fn mixed_set(&self, s: Set) -> bool {
        self.set_open(s) && self.only_var(s).is_none()
    }

    fn head(&self, t: Ty) -> Option<Head> {
        Some(match self.node(t) {
            Node::Scalar(s) => Head::Scalar(*s),
            Node::Unit => Head::Unit,
            Node::Tuple(ts) => Head::Tuple(ts.len()),
            Node::Array(_, n) => Head::Array(*n),
            Node::Named(d, args) => Head::Named(*d, args.len()),
            Node::Ref(m, _) => Head::Ref(*m),
            Node::Param(_) => return None,
        })
    }

    /// Верх части заголовка; `None` — переменная. Набор требований — переменная или одно целое:
    /// смешанных в заголовках реализаций не бывает (`mixed_set`), а в искомом смешанный с целым
    /// из заголовка не совпадёт.
    fn arg_head(&self, a: Arg) -> Option<Head> {
        match a {
            Arg::Ty(t) => self.head(t),
            Arg::Reqs(s) => match self.only_var(s) {
                Some(_) => None,
                None => Some(Head::Reqs(s)),
            },
        }
    }

    /// Части аргумента — в обратном порядке, на стопку. Каждая — шаг: стопка длиннее записанного,
    /// когда в заголовке повторяется `Self`.
    fn push_args(&self, a: Arg, out: &mut Vec<Arg>) {
        if let Arg::Ty(t) = a {
            let before = out.len();
            self.push_parts(t, out);
            self.spend(out.len() - before);
        }
    }

    /// Части типа — в обратном порядке, на стопку.
    pub(super) fn push_parts(&self, t: Ty, out: &mut Vec<Arg>) {
        match self.node(t) {
            Node::Scalar(_) | Node::Unit | Node::Param(_) => {}
            Node::Tuple(ts) => out.extend(ts.iter().rev().map(|t| Arg::Ty(*t))),
            Node::Array(t, _) | Node::Ref(_, t) => out.push(Arg::Ty(*t)),
            Node::Named(_, args) => out.extend(args.iter().rev()),
        }
    }

    /// Есть ли в аргументе параметры.
    fn arg_open(&self, a: Arg) -> bool {
        match a {
            Arg::Ty(t) => self.is_open(t),
            Arg::Reqs(s) => self.set_open(s),
        }
    }

    /// Параметр, если аргумент — он сам.
    fn is_var(&self, a: Arg) -> bool {
        match a {
            Arg::Ty(t) => matches!(self.node(t), Node::Param(_)),
            Arg::Reqs(s) => self.only_var(s).is_some(),
        }
    }

    /// Могут ли два заголовка совпасть при каких-то аргументах своих параметров.
    pub(super) fn unify(&self, a: &[Arg], b: &[Arg]) -> bool {
        let mut u = Unify {
            table: self,
            same: HashMap::new(),
        };
        u.run(a, b) && u.finite(a)
    }
}

/// Может ли что-то подойти к обоим образцам: параметры обоих — переменные. То, что должно
/// совпасть, собирается в классы: сравнение либо сливает два класса, либо уже не нужно, поэтому
/// время — по размеру образцов, даже когда переменные ведут друг в друга по кругу.
struct Unify<'t, 'm> {
    table: &'t Table<'m>,
    /// Что с чем в одном классе — ближе к его представителю. Представитель — не переменная,
    /// если в классе есть что-то ещё.
    same: HashMap<Arg, Arg>,
}

impl Unify<'_, '_> {
    /// Представитель класса.
    fn find(&mut self, mut a: Arg) -> Arg {
        let mut top = a;
        while let Some(&up) = self.same.get(&top) {
            self.table.spend(1);
            top = up;
        }
        // пройденное ведёт теперь прямо к нему
        while a != top {
            a = self.same.insert(a, top).unwrap_or(top);
        }
        top
    }

    fn run(&mut self, a: &[Arg], b: &[Arg]) -> bool {
        debug_assert_eq!(a.len(), b.len(), "заголовки одного интерфейса");
        self.table.spend(a.len() + b.len());
        let (mut xs, mut ys) = (a.to_vec(), b.to_vec());
        while let (Some(x), Some(y)) = (xs.pop(), ys.pop()) {
            let (x, y) = (self.find(x), self.find(y));
            if x == y {
                continue;
            }
            if self.table.is_var(x) {
                self.same.insert(x, y);
                continue;
            }
            self.same.insert(y, x);
            if self.table.is_var(y) {
                continue;
            }
            // разный верх или два разных набора
            if self.table.arg_head(x) != self.table.arg_head(y) {
                return false;
            }
            self.table.push_args(x, &mut xs);
            self.table.push_args(y, &mut ys);
        }
        true
    }

    /// Ни один тип не содержит сам себя: конечного такого типа нет. Проверяется один раз, в
    /// конце; всё, что совпало, видно из любого из двух заголовков.
    fn finite(&mut self, head: &[Arg]) -> bool {
        // пройден ли класс; `false` — он в обходе
        let mut passed: HashMap<Arg, bool> = HashMap::new();
        let mut work: Vec<(Arg, bool)> = head.iter().map(|a| (*a, false)).collect();
        let mut parts = Vec::new();
        while let Some((a, leave)) = work.pop() {
            if leave {
                passed.insert(a, true);
                continue;
            }
            let a = self.find(a);
            match passed.get(&a) {
                Some(true) => continue,
                Some(false) => return false,
                None if !self.table.arg_open(a) => continue,
                None => {}
            }
            passed.insert(a, false);
            work.push((a, true));
            self.table.push_args(a, &mut parts);
            work.extend(parts.drain(..).map(|p| (p, false)));
        }
        true
    }
}

/// Указатель реализаций: заголовки, разложенные по строению в дерево. Поиск проходит только по
/// строению заголовков, похожих на искомое, — сколько бы реализаций ни было, — и каждый узел
/// дерева не больше раза.
#[derive(Debug, Default)]
pub(super) struct Index {
    /// Сколько узлов добавлено к началу — узлу 0.
    size: u32,
    /// Куда ведёт из узла часть заголовка с таким верхом; `None` — часть, которая в заголовке
    /// переменная.
    next: BTreeMap<(u32, Option<Head>), u32>,
    /// Реализация, чей заголовок кончился в узле. Она одна: заголовки, у которых всё, кроме имён
    /// переменных, совпадает, пересекаются, а такая пара отвергнута.
    here: HashMap<u32, usize>,
}

/// Что осталось сопоставить у каждой ветки обхода. Конец у веток общий, и ветка его не копирует.
#[derive(Default)]
struct Rest {
    /// Часть и номер того, что за ней; номера с единицы, 0 — ничего.
    cells: Vec<(Arg, usize)>,
}

impl Rest {
    /// Заголовок целиком.
    fn whole(&mut self, head: &[Arg]) -> usize {
        head.iter().rev().fold(0, |rest, a| self.before(*a, rest))
    }

    /// Часть, а за ней — то, что уже осталось.
    fn before(&mut self, a: Arg, rest: usize) -> usize {
        self.cells.push((a, rest));
        self.cells.len()
    }

    /// То же для всех частей аргумента.
    fn parts(&mut self, table: &Table, a: Arg, rest: usize) -> usize {
        let mut parts = Vec::new();
        table.push_args(a, &mut parts);
        parts.into_iter().fold(rest, |rest, a| self.before(a, rest))
    }

    fn first(&self, rest: usize) -> Option<(Arg, usize)> {
        self.cells.get(rest.checked_sub(1)?).copied()
    }
}

impl Index {
    /// Добавляет заголовок — его аргументы по порядку.
    pub(super) fn add(&mut self, table: &Table, head: &[Arg], id: usize) {
        let mut rest: Vec<Arg> = head.iter().rev().copied().collect();
        let mut at = 0;
        while let Some(a) = rest.pop() {
            // дерево тоже бывает больше записанного: `Self` в аргументах, много методов у типа
            if !table.spend(1) {
                return;
            }
            let top = table.arg_head(a);
            table.push_args(a, &mut rest);
            let fresh = self.size + 1;
            at = *self.next.entry((at, top)).or_insert(fresh);
            self.size = self.size.max(at);
        }
        let other = self.here.insert(at, id);
        debug_assert_eq!(other, None, "заголовки пересекаются");
    }

    /// Реализации, которые могут подойти к искомому: параметры в искомом — не переменные.
    pub(super) fn find(&self, table: &Table, sought: &[Arg]) -> Vec<usize> {
        let mut out = Vec::new();
        let mut rest = Rest::default();
        let mut work = vec![(0, rest.whole(sought))];
        while let Some((at, left)) = work.pop() {
            if !table.spend(1) {
                break;
            }
            let Some((a, left)) = rest.first(left) else {
                out.extend(self.here.get(&at));
                continue;
            };
            if let Some(any) = self.next.get(&(at, None)) {
                work.push((*any, left));
            }
            let top = table.arg_head(a);
            if let Some(next) = top.and_then(|_| self.next.get(&(at, top))) {
                work.push((*next, rest.parts(table, a, left)));
            }
        }
        out
    }

    /// Самая ранняя реализация, для которой верно `hit`, среди тех, чей заголовок может
    /// совпасть с этим: параметры обоих — переменные.
    pub(super) fn clash(
        &self,
        table: &Table,
        head: &[Arg],
        hit: &dyn Fn(usize) -> bool,
    ) -> Option<usize> {
        let mut first: Option<usize> = None;
        let mut rest = Rest::default();
        // узел, что осталось от заголовка и сколько частей под узлом пропустить: они стоят на
        // месте переменной заголовка
        let mut work = vec![(0, rest.whole(head), 0)];
        while let Some((at, left, skip)) = work.pop() {
            // без шагов сверять дальше нельзя: `hit` проходит заголовок целиком
            if !table.spend(1) {
                break;
            }
            if skip > 0 {
                for ((_, top), next) in self.next.range((at, None)..(at + 1, None)) {
                    let under = top.map_or(0, Head::arity);
                    work.push((*next, left, skip - 1 + under));
                }
                continue;
            }
            let Some((a, left)) = rest.first(left) else {
                let here = self.here.get(&at).copied().filter(|id| hit(*id));
                first = match (first, here) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
                continue;
            };
            let top = table.arg_head(a);
            if top.is_none() {
                work.push((at, left, 1));
                continue;
            }
            if let Some(any) = self.next.get(&(at, None)) {
                work.push((*any, left, 0));
            }
            if let Some(next) = self.next.get(&(at, top)) {
                work.push((*next, rest.parts(table, a, left), 0));
            }
        }
        first
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Построенный узел стоит столько шагов, сколько у него частей: иначе подстановка в широкий
    /// тип заняла бы память без счёта.
    #[test]
    fn built_types_cost_their_width() {
        const WIDTH: usize = 1000;
        let mut t = Table::new(None);
        let byte = t.ty(Node::Scalar(Scalar::U8));
        let param = t.ty(Node::Param(0));
        let mut parts = vec![byte; WIDTH];
        parts.push(param);
        let args: Args = parts.iter().map(|t| Arg::Ty(*t)).collect();
        let wide = [Node::Tuple(parts.into()), Node::Named(0, args)];
        for node in wide {
            let ty = t.ty(node);
            let before = t.left.get();
            let built = t.subst(ty, &Subst::one(0, Rc::new([Arg::Ty(UNIT)])));
            assert!(built != ty && !t.is_open(built));
            assert!(before - t.left.get() >= WIDTH as u64);
        }
    }

    /// Новый тип стоит памяти, поэтому дороже уже построенного.
    #[test]
    fn a_new_type_costs_more_than_a_known_one() {
        let mut t = Table::new(None);
        let param = t.ty(Node::Param(0));
        let pair = t.ty(Node::Tuple([param, param].into()));
        let s = Subst::one(0, Rc::new([Arg::Ty(UNIT)]));
        let mut cost = || {
            let before = t.left.get();
            t.subst(pair, &s);
            before - t.left.get()
        };
        let (new, known) = (cost(), cost());
        assert_eq!(new, known + NEW_TYPE as u64);
        assert_eq!(known, cost());
    }

    /// Шаги кончились — указатель больше ни с чем не сверяет: каждая сверка проходит заголовок
    /// целиком, а похожих заголовков бывает много.
    #[test]
    fn no_head_is_compared_without_steps() {
        let mut t = Table::new(None);
        let var = Arg::Ty(t.ty(Node::Param(0)));
        let mut index = Index::default();
        for n in 0..20 {
            let head = [Arg::Ty(t.ty(Node::Array(UNIT, n)))];
            index.add(&t, &head, n as usize);
        }
        let asked = Cell::new(0);
        let hit = |_| {
            asked.set(asked.get() + 1);
            false
        };
        assert_eq!((index.clash(&t, &[var], &hit), asked.take()), (None, 20));
        t.spend(usize::MAX);
        assert_eq!((index.clash(&t, &[var], &hit), asked.take()), (None, 0));
    }
}
