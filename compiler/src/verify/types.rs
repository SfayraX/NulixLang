//! Типы проверщика: у каждого типа — номер.
//!
//! Одинаковые типы получают один номер, поэтому сравнить два типа — сравнить два числа, а тип,
//! построенный подстановкой, делит части с уже известными: `(T, T)` при большом `T` — один новый
//! узел, а не две копии. Так же хранятся пункты требований, их наборы и интерфейсы с
//! аргументами. Наборы — множества: порядок и повторы пунктов в записи не важны.
//!
//! Работа подстановки и поиска реализаций ограничена: каждый узел записанного текста даёт
//! `WORK_PER_NODE` шагов, и ещё `WORK` есть у модуля сразу. Построенный узел стоит столько шагов,
//! сколько у него частей. Поэтому время проверки и память линейны по размеру модуля, что бы в нём
//! ни было, — а поиск реализаций сам по себе бывает экспоненциальным.

use crate::ir::Scalar;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::rc::Rc;

/// Шаги подстановки и поиска, которые есть у любого модуля.
pub(super) const WORK: u64 = 1 << 22;

/// Шаги, которые добавляет каждый узел записанного текста.
pub(super) const WORK_PER_NODE: u64 = 256;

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
    ifaces: Numbered<(usize, Args)>,
    /// Сколько шагов работы осталось.
    left: Cell<u64>,
}

impl<'m> Table<'m> {
    pub(super) fn new() -> Self {
        let mut table = Table {
            types: Numbered::new(),
            open: Vec::new(),
            items: Numbered::new(),
            sets: Numbered::new(),
            ifaces: Numbered::new(),
            left: Cell::new(WORK),
        };
        let unit = table.ty(Node::Unit);
        debug_assert_eq!(unit, UNIT);
        table
    }

    // ── работа ──

    /// Записанный текст из `n` узлов прочитан: за него — шаги работы.
    pub(super) fn earn(&self, n: usize) {
        let more = WORK_PER_NODE.saturating_mul(n as u64);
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
        self.set(s)
            .iter()
            .any(|q| matches!(self.item(*q), Item::Var(_) | Item::Method { .. }))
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
        Set(self.sets.number(items.into()))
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
        if s.parts.is_empty() || !self.is_open(t) || !self.spend(1) {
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
        if s.parts.is_empty() || !self.args_open(args) {
            return args.clone();
        }
        args.iter()
            .map(|a| match a {
                Arg::Ty(t) => Arg::Ty(self.subst(*t, s)),
                Arg::Reqs(r) => Arg::Reqs(self.subst_set(*r, s)),
            })
            .collect()
    }

    /// Набор после подстановки: переменная раскрывается в свой набор. Требований методов в
    /// аргументах обобщения не бывает, а в требованиях функций их раскрывает `Decls::needs`.
    fn subst_set(&mut self, set: Set, s: &Subst) -> Set {
        self.spend(self.set(set).len());
        if !self.set_open(set) {
            return set;
        }
        let mut out = Vec::new();
        for &q in self.set(set).clone().iter() {
            match self.item(q) {
                Item::Var(v) => self.expand_var(q, v, s, &mut out),
                _ => out.push(q),
            }
        }
        self.set_of(out)
    }

    /// Пункты, в которые подстановка раскрывает переменную требований.
    pub(super) fn expand_var(&self, q: Rq, var: usize, s: &Subst, out: &mut Vec<Rq>) {
        match s.get(var) {
            Some(Arg::Reqs(r)) => {
                let r = self.set(r);
                self.spend(r.len() + 1);
                out.extend(r.iter().copied());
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
                    Some(v) => Self::bind(v, arg, first, bound).unwrap_or(p == r),
                    None => p == r,
                }
            }
            _ => return false,
        };
        if !self.is_open(pat) {
            return pat == t;
        }
        self.spend(1);
        match (self.node(pat), self.node(t)) {
            (Node::Param(p), _) => Self::bind(*p, arg, first, bound).unwrap_or(pat == t),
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

    /// Привязывает параметр образца; уже привязанный обязан совпасть. `None` — параметр не из
    /// образца.
    fn bind(param: usize, arg: Arg, first: usize, bound: &mut [Option<Arg>]) -> Option<bool> {
        let slot = bound.get_mut(param.checked_sub(first)?)?;
        match slot {
            Some(old) => Some(*old == arg),
            None => {
                *slot = Some(arg);
                Some(true)
            }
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

    /// Части аргумента — в обратном порядке, на стопку.
    fn push_args(&self, a: Arg, out: &mut Vec<Arg>) {
        if let Arg::Ty(t) = a {
            self.push_parts(t, out);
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

    /// Могут ли два заголовка совпасть при каких-то аргументах своих параметров.
    pub(super) fn unify(&self, a: &[Arg], b: &[Arg]) -> bool {
        let mut u = Unify {
            table: self,
            bound: HashMap::new(),
        };
        u.run(a, b) && u.finite()
    }
}

/// Может ли что-то подойти к обоим образцам: параметры обоих — переменные.
struct Unify<'t, 'm> {
    table: &'t Table<'m>,
    bound: HashMap<usize, Arg>,
}

impl Unify<'_, '_> {
    /// Переменная, если аргумент — она.
    fn var(&self, a: Arg) -> Option<usize> {
        match a {
            Arg::Ty(t) => match self.table.node(t) {
                Node::Param(p) => Some(*p),
                _ => None,
            },
            Arg::Reqs(s) => self.table.only_var(s),
        }
    }

    fn resolve(&self, mut a: Arg) -> Arg {
        while let Some(b) = self.var(a).and_then(|v| self.bound.get(&v)) {
            a = *b;
        }
        a
    }

    /// Сравнивает части парами; одна пара — один раз, поэтому время — по размеру образцов, а не
    /// по числу путей в них.
    fn run(&mut self, a: &[Arg], b: &[Arg]) -> bool {
        if a.len() != b.len() {
            return false;
        }
        let mut done: HashSet<(Arg, Arg)> = HashSet::new();
        let (mut xs, mut ys) = (a.to_vec(), b.to_vec());
        while let (Some(x), Some(y)) = (xs.pop(), ys.pop()) {
            let (x, y) = (self.resolve(x), self.resolve(y));
            self.table.spend(1);
            if x == y || !done.insert((x, y)) {
                continue;
            }
            if let Some(v) = self.var(x) {
                self.bound.insert(v, y);
                continue;
            }
            if let Some(v) = self.var(y) {
                self.bound.insert(v, x);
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

    /// Ни одна переменная не входит в своё же значение: конечного типа, который содержит сам
    /// себя, нет. Проверяется один раз, в конце.
    fn finite(&self) -> bool {
        // переменные в обходе и пройденные
        let mut open: HashSet<usize> = HashSet::new();
        let mut done: HashSet<usize> = HashSet::new();
        for &start in self.bound.keys() {
            let mut stack = vec![(start, false)];
            while let Some((v, leave)) = stack.pop() {
                if leave {
                    open.remove(&v);
                    done.insert(v);
                    continue;
                }
                if done.contains(&v) {
                    continue;
                }
                if !open.insert(v) {
                    return false;
                }
                stack.push((v, true));
                let mut seen = HashSet::new();
                let mut work: Vec<Arg> = self.bound.get(&v).copied().into_iter().collect();
                while let Some(a) = work.pop() {
                    self.table.spend(1);
                    if let Some(w) = self.var(a) {
                        if open.contains(&w) {
                            return false;
                        }
                        if !done.contains(&w) && seen.insert(a) {
                            stack.push((w, false));
                        }
                    } else if let Arg::Ty(t) = a {
                        if self.table.is_open(t) && seen.insert(a) {
                            self.table.push_parts(t, &mut work);
                        }
                    }
                }
            }
        }
        true
    }
}

/// Указатель реализаций: заголовки, разложенные по строению. Поиск проходит только по строению
/// заголовков, похожих на искомое, — сколько бы реализаций ни было.
#[derive(Debug)]
pub(super) struct Index {
    /// Узлы; первый — начало.
    nodes: Vec<Branch>,
}

#[derive(Debug, Default)]
struct Branch {
    /// Реализации, чей заголовок кончился здесь.
    here: Vec<usize>,
    /// Дальше — часть, которая в заголовке переменная.
    any: Option<usize>,
    by_head: HashMap<Head, usize>,
}

impl Default for Index {
    fn default() -> Self {
        Index {
            nodes: vec![Branch::default()],
        }
    }
}

impl Index {
    /// Добавляет заголовок — его аргументы по порядку.
    pub(super) fn add(&mut self, table: &Table, head: &[Arg], id: usize) {
        let mut rest: Vec<Arg> = head.iter().rev().copied().collect();
        let mut at = 0;
        while let Some(a) = rest.pop() {
            let fresh = self.nodes.len();
            let branch = &mut self.nodes[at];
            at = match table.arg_head(a) {
                Some(h) => {
                    table.push_args(a, &mut rest);
                    *branch.by_head.entry(h).or_insert(fresh)
                }
                None => *branch.any.get_or_insert(fresh),
            };
            if at == fresh {
                self.nodes.push(Branch::default());
            }
        }
        self.nodes[at].here.push(id);
    }

    /// Реализации, которые могут подойти к искомому: параметры в искомом — не переменные.
    pub(super) fn find(&self, table: &Table, sought: &[Arg]) -> Vec<usize> {
        let mut out = Vec::new();
        let mut work = vec![(0, sought.iter().rev().copied().collect::<Vec<Arg>>())];
        while let Some((at, mut rest)) = work.pop() {
            let branch = &self.nodes[at];
            table.spend(1);
            let Some(a) = rest.pop() else {
                table.spend(branch.here.len());
                out.extend(&branch.here);
                continue;
            };
            let known = table.arg_head(a).and_then(|h| branch.by_head.get(&h));
            if let Some(any) = branch.any {
                if known.is_none() {
                    work.push((any, rest));
                    continue;
                }
                table.spend(rest.len());
                work.push((any, rest.clone()));
            }
            if let Some(next) = known {
                table.push_args(a, &mut rest);
                work.push((*next, rest));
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
        // узел, что осталось от заголовка и сколько частей под узлом пропустить: они стоят на
        // месте переменной заголовка
        let mut work = vec![(0, head.iter().rev().copied().collect::<Vec<Arg>>(), 0)];
        while let Some((at, mut rest, skip)) = work.pop() {
            let branch = &self.nodes[at];
            if !table.spend(1) {
                break;
            }
            if skip > 0 {
                table.spend(rest.len());
                if let Some(any) = branch.any {
                    work.push((any, rest.clone(), skip - 1));
                }
                for (h, next) in &branch.by_head {
                    work.push((*next, rest.clone(), skip - 1 + h.arity()));
                }
                continue;
            }
            let Some(a) = rest.pop() else {
                table.spend(branch.here.len());
                let here = branch.here.iter().copied().filter(|id| hit(*id)).min();
                first = match (first, here) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
                continue;
            };
            match table.arg_head(a) {
                Some(h) => {
                    if let Some(any) = branch.any {
                        table.spend(rest.len());
                        work.push((any, rest.clone(), 0));
                    }
                    if let Some(next) = branch.by_head.get(&h) {
                        table.push_args(a, &mut rest);
                        work.push((*next, rest, 0));
                    }
                }
                None => work.push((at, rest, 1)),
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
        let mut t = Table::new();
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
}
