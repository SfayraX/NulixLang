//! Перевод проверенного дерева явного ядра (`core.rs`) в IR (`ir.rs`): часть 5 шага 2.
//!
//! Правила — `spec/core-ir.md`. Программу уже приняла проверка исходника: имена разрешены, типы
//! записаны, у каждого использования места стоит копия, перемещение или заимствование, а владение
//! верно. Перевод выписывает это в IR так, чтобы проверщик (`verify.rs`) его принял: уничтожения
//! стоят явно, в точках слияния записаны состояния владения.
//!
//! Перевод идёт по телу один раз и ведёт то же, что проверщик: что держит каждая переменная. В
//! точке слияния непростое значение держится одинаково на всех путях, поэтому значение,
//! перемещённое лишь на части путей, уничтожается на остальных до слияния. Что тело цикла может
//! оставить пустым к следующему проходу, знает проверка владения (`Body::loops`): это
//! уничтожается до цикла. Состояние после цикла и после `match`, проверенного по ветвям, перевод
//! считает сам по всем выходам и дописывает уничтожения перед каждым `break`.
//!
//! Временные значения — переменные `t0`, `t1`, …, метки циклов — `L0`, `L1`, … Рекурсия идёт по
//! вложенности дерева и типов, как у проверщика, на потоке с большим стеком.

use crate::core::{
    Arg, BinOp, Block, Body, Case, Expr, ExprKind, FieldPath, Func, LocalId, LocalKind, LoopId,
    Match, Pattern, PatternKind, Payload, Place, Program, Step, Stmt, StmtKind, Test, TuplePattern,
    Type, TypeDecl, TypeKind, UnOp, Use, VariantValue,
};
use crate::ir::{self, Mode, Scalar};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Внутренняя ошибка перевода: проверенное дерево оказалось не таким, каким его обещает проверка
/// исходника.
#[derive(Debug, Clone, PartialEq)]
pub struct LowerError {
    pub message: String,
}

type R<T> = Result<T, LowerError>;

fn bug<T>(message: &str) -> R<T> {
    Err(LowerError {
        message: format!("внутренняя ошибка перевода: {}", message),
    })
}

/// Переводит проверенную программу в модуль IR. Перевод рекурсивен по вложенности дерева,
/// поэтому идёт на потоке с большим стеком (`stack::run_scoped`).
pub fn lower(p: &Program) -> R<ir::Module> {
    crate::stack::run_scoped(|| lower_module(p))
}

fn lower_module(p: &Program) -> R<ir::Module> {
    let mut never = false;
    let mut decls = Vec::new();
    for t in &p.types {
        decls.push(type_decl(p, t, &mut never));
        if t.copy {
            decls.push(copy_impl(&t.name));
        }
    }
    for f in &p.funcs {
        let mut l = FnLower::new(p, &f.body);
        let func = l.func(f)?;
        never |= l.never;
        decls.push(ir::Decl::Func(func));
    }
    for t in &p.tests {
        let mut l = FnLower::new(p, &t.body);
        let test = l.test(t)?;
        never |= l.never;
        decls.push(ir::Decl::Test(test));
    }
    if never {
        // встроенный `Never` в IR — обычное перечисление без вариантов (9.36); он простой
        let never = ir::Decl::Enum(ir::EnumDecl {
            name: "Never".to_string(),
            generics: Vec::new(),
            variants: Vec::new(),
        });
        decls.splice(0..0, [never, copy_impl("Never")]);
    }
    let mut m = ir::Module {
        version: ir::VERSION,
        decls,
    };
    infer_crash(&mut m);
    Ok(m)
}

/// `impl std.Copy for P { }`: простота типа в IR — реализация (`spec/core-interfaces.md`,
/// раздел 4).
fn copy_impl(name: &str) -> ir::Decl {
    ir::Decl::Impl(ir::ImplDecl {
        generics: Vec::new(),
        iface: Some(ir::IfaceRef {
            name: "std.Copy".to_string(),
            args: Vec::new(),
        }),
        for_type: ir::Type::Named(name.to_string(), Vec::new()),
        methods: Vec::new(),
    })
}

/// Дописывает `crash` в требования функций, где возможна авария (7.8, 12.76): в теле есть место
/// аварии — операция или преобразование, которые могут её дать, элемент массива, `crash` — или
/// вызов функции, у которой она возможна. Смотрит только вызовы функций по имени: других
/// перевод пока не даёт. Время линейно, обход без рекурсии.
pub fn infer_crash(m: &mut ir::Module) {
    let funcs = || {
        m.decls.iter().enumerate().filter_map(|(k, d)| match d {
            ir::Decl::Func(f) => Some((k, f)),
            _ => None,
        })
    };
    let mut callers: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut crashes = vec![false; m.decls.len()];
    let mut work = Vec::new();
    for (k, f) in funcs() {
        let mut called = Vec::new();
        let found = crash_places(&f.body, &mut called) || f.uses.contains(&ir::Req::Crash);
        for name in called {
            callers.entry(name).or_default().push(k);
        }
        if found {
            crashes[k] = true;
            work.push(f.name.as_str());
        }
    }
    let names: HashMap<usize, &str> = funcs().map(|(k, f)| (k, f.name.as_str())).collect();
    while let Some(name) = work.pop() {
        for k in callers.remove(name).unwrap_or_default() {
            if !crashes[k] {
                crashes[k] = true;
                work.extend(names.get(&k));
            }
        }
    }
    for (d, crash) in m.decls.iter_mut().zip(crashes) {
        if let (ir::Decl::Func(f), true) = (d, crash) {
            if !f.uses.contains(&ir::Req::Crash) {
                f.uses.push(ir::Req::Crash);
            }
        }
    }
}

/// Есть ли в теле место возможной аварии; имена функций, которые оно вызывает, — в `called`.
fn crash_places<'m>(body: &'m ir::Block, called: &mut Vec<&'m str>) -> bool {
    let elem = |p: &ir::Place| p.path.iter().any(|s| matches!(s, ir::Seg::Elem(_)));
    let used = |o: &ir::Operand| match o {
        ir::Operand::Copy(p)
        | ir::Operand::Move(p)
        | ir::Operand::Borrow(p)
        | ir::Operand::BorrowMut(p) => elem(p),
        ir::Operand::Const(_) => false,
    };
    let mut call = |callee: &'m ir::Callee, args: &[ir::Operand]| {
        if let ir::Callee::Func { name, .. } = callee {
            called.push(name);
        }
        args.iter().any(used)
    };
    let rhs = |r: &ir::Rhs| match r {
        ir::Rhs::Use(o) => used(o),
        ir::Rhs::Op { op, ty, args } => op.can_crash(*ty) || args.iter().any(used),
        ir::Rhs::Conv { from, to, arg } => ir::conv_can_crash(*from, *to) || used(arg),
        ir::Rhs::Call { .. } => false,
        ir::Rhs::Make { args, .. } => args.iter().flatten().any(|a| used(&a.value)),
        ir::Rhs::Tuple(items) | ir::Rhs::Array(items) => items.iter().any(used),
    };
    let mut found = false;
    let mut work = vec![body];
    while let Some(b) = work.pop() {
        for s in &b.stmts {
            found |= match s {
                ir::Stmt::Call { callee, args, .. }
                | ir::Stmt::Define {
                    value: ir::Rhs::Call { callee, args, .. },
                    ..
                } => call(callee, args),
                ir::Stmt::Assign {
                    place,
                    value: ir::Rhs::Call { callee, args, .. },
                } => call(callee, args) | elem(place),
                ir::Stmt::Local { .. }
                | ir::Stmt::End(_)
                | ir::Stmt::Break(_)
                | ir::Stmt::Continue(_)
                | ir::Stmt::Return(None) => false,
                ir::Stmt::Define { value, .. } => rhs(value),
                ir::Stmt::Assign { place, value } => rhs(value) | elem(place),
                ir::Stmt::Drop(p) => elem(p),
                ir::Stmt::Swap(a, b) => elem(a) || elem(b),
                ir::Stmt::If {
                    cond,
                    then,
                    otherwise,
                    ..
                } => {
                    work.extend([then, otherwise]);
                    elem(cond)
                }
                ir::Stmt::Switch {
                    on,
                    cases,
                    otherwise,
                    ..
                } => {
                    work.extend(cases.iter().map(|c| &c.body).chain(otherwise));
                    elem(on)
                }
                ir::Stmt::Loop { body, .. } => {
                    work.push(body);
                    false
                }
                ir::Stmt::Return(Some(o)) => used(o),
                ir::Stmt::Crash(_) => true,
            };
        }
    }
    found
}

fn ir_type(p: &Program, t: &Type, never: &mut bool) -> ir::Type {
    match t {
        Type::Scalar(s) => ir::Type::Scalar(*s),
        Type::Unit => ir::Type::Unit,
        Type::Tuple(items) => ir::Type::Tuple(items.iter().map(|i| ir_type(p, i, never)).collect()),
        Type::Array(item, n) => ir::Type::Array(Box::new(ir_type(p, item, never)), *n),
        Type::Named(id) => ir::Type::Named(p.types[*id].name.clone(), Vec::new()),
        Type::Never => {
            *never = true;
            ir::Type::Named("Never".to_string(), Vec::new())
        }
    }
}

fn type_decl(p: &Program, t: &TypeDecl, never: &mut bool) -> ir::Decl {
    let field = |f: &crate::core::Field, never: &mut bool| ir::Field {
        name: f.name.clone(),
        ty: ir_type(p, &f.ty, never),
    };
    match &t.kind {
        TypeKind::Struct(fields) => ir::Decl::Struct(ir::StructDecl {
            name: t.name.clone(),
            generics: Vec::new(),
            fields: fields.iter().map(|f| field(f, never)).collect(),
        }),
        TypeKind::Enum(variants) => ir::Decl::Enum(ir::EnumDecl {
            name: t.name.clone(),
            generics: Vec::new(),
            variants: variants
                .iter()
                .map(|v| ir::Variant {
                    name: v.name.clone(),
                    payload: match &v.payload {
                        Payload::None => ir::Payload::None,
                        Payload::One(ty) => ir::Payload::One(ir_type(p, ty, never)),
                        Payload::Fields(fs) => {
                            ir::Payload::Fields(fs.iter().map(|f| field(f, never)).collect())
                        }
                    },
                })
                .collect(),
        }),
    }
}

// ───────── что держат переменные ─────────

type VarId = usize;

/// Что держит место: ничего, значение целиком или части записи или кортежа. Запись, из которой
/// забрано всё, остаётся частями до слияния: в неё ещё можно дописать части (как в проверщике).
#[derive(Debug, Clone, PartialEq)]
enum Held {
    Empty,
    Full,
    Parts(Vec<Held>),
}

#[derive(Debug)]
struct Var {
    name: String,
    ty: Type,
    /// Переменной владеет функция: локальная, временная или забранный параметр. Параметры
    /// чтения и `mut` всегда целы, их не уничтожают и в состояниях не называют.
    owned: bool,
    /// Временная: пишется один раз, и её использование можно откладывать.
    temp: bool,
    /// Номер области и порядок, в котором переменная в неё попала: уход из областей
    /// просматривает только то, что держится, а не всё объявленное в них.
    at: Option<(usize, u64)>,
}

/// Что держат переменные: только те, где что-то есть.
type HeldMap = BTreeMap<VarId, Held>;

/// Изменённые переменные и что они держат теперь, по возрастанию номеров; `None` — ничего.
type Changes = Vec<(VarId, Option<Held>)>;

/// Что держат переменные, с журналом изменений. Снимок ветви стоит столько, сколько в ней
/// изменилось, возврат к началу ветвления — откат журнала, а слияние смотрит только на
/// изменённое: ветвление не перебирает всё, что держится (раздел 6 `core-ir.md`).
#[derive(Debug, Default)]
struct Holding {
    map: HeldMap,
    /// Прежнее значение у каждого изменения, по порядку.
    log: Vec<(VarId, Option<Held>)>,
    /// Положения журнала, к которым ещё вернутся или от которых считают изменения: начала
    /// ветвлений и циклов. Выше верхнего журнал можно сжимать.
    pins: Vec<usize>,
    /// Пометки переменных при просмотре журнала: номер просмотра, в котором переменная уже
    /// встретилась.
    seen: Vec<u32>,
    pass: u32,
}

impl Holding {
    fn get(&self, v: &VarId) -> Option<&Held> {
        self.map.get(v)
    }

    fn map(&self) -> &HeldMap {
        &self.map
    }

    fn insert(&mut self, v: VarId, h: Held) {
        self.set(v, Some(h));
    }

    fn remove(&mut self, v: &VarId) {
        self.set(*v, None);
    }

    fn set(&mut self, v: VarId, h: Option<Held>) {
        if self.map.get(&v) == h.as_ref() {
            return;
        }
        let old = match h {
            Some(h) => self.map.insert(v, h),
            None => self.map.remove(&v),
        };
        self.log.push((v, old));
    }

    /// Положение журнала сейчас.
    fn at(&self) -> usize {
        self.log.len()
    }

    /// Положение журнала, к которому вернутся: до `unpin` журнал ниже него не сжимается.
    fn pin(&mut self) -> usize {
        let at = self.log.len();
        self.pins.push(at);
        at
    }

    fn unpin(&mut self, at: usize) {
        if let Some(k) = self.pins.iter().rposition(|&p| p == at) {
            self.pins.truncate(k);
        }
    }

    /// Сжимает журнал с положения `from`, но не ниже закреплённого: остаётся по одному
    /// изменению у каждой переменной, чьё значение теперь не то, что было там. Возврат к `from`
    /// и раньше не меняется, а положений между ним и концом никто не ждёт.
    fn compact(&mut self, from: usize) {
        let from = from.max(self.pins.last().copied().unwrap_or(0));
        if from + 1 >= self.log.len() {
            return;
        }
        let tail = self.log.split_off(from);
        // первое изменение переменной хранит её значение в `from`
        let mut first: BTreeMap<VarId, Option<Held>> = BTreeMap::new();
        for (v, old) in tail {
            first.entry(v).or_insert(old);
        }
        for (v, old) in first {
            if self.map.get(&v) != old.as_ref() {
                self.log.push((v, old));
            }
        }
    }

    fn undo(&mut self, at: usize) {
        while self.log.len() > at {
            let Some((v, old)) = self.log.pop() else {
                break;
            };
            match old {
                Some(h) => {
                    self.map.insert(v, h);
                }
                None => {
                    self.map.remove(&v);
                }
            }
        }
    }

    /// Что держится теперь не так, как в положении `at`, и что держится там теперь; у
    /// переменных, для которых `gone` верно, теперь ничего. Просмотр линеен по журналу с `at`.
    fn changes(&mut self, at: usize, gone: impl Fn(VarId) -> bool) -> Changes {
        self.pass = self.pass.wrapping_add(1);
        if self.pass == 0 {
            self.seen.iter_mut().for_each(|p| *p = 0);
            self.pass = 1;
        }
        let mut out = Vec::new();
        for (v, old) in self.log.get(at..).unwrap_or_default() {
            if self.seen.len() <= *v {
                self.seen.resize(*v + 1, 0);
            }
            if self.seen[*v] == self.pass {
                continue;
            }
            self.seen[*v] = self.pass;
            // первое изменение переменной после `at` хранит её значение в `at`
            let now = if gone(*v) { None } else { self.map.get(v) };
            if now != old.as_ref() {
                out.push((*v, now.cloned()));
            }
        }
        out.sort_unstable_by_key(|e| e.0);
        out
    }
}

/// Шаг пути внутри переменной: сегменты IR и номер части — у поля записи и элемента кортежа. У
/// значения варианта и элемента массива номера нет: они внутри значения, которое держится
/// целиком, и что держат части после них, не ведётся.
#[derive(Debug, Clone)]
struct PStep {
    segs: Vec<ir::Seg>,
    child: Option<usize>,
    /// Шаг элемента, чья проверка границ может не пройти: номер — переменная или число за
    /// концом массива. Чтение такого места — авария на своём месте в порядке вычисления.
    check: bool,
}

/// Операнды одной строящейся инструкции. Первые `settled` уже не ждут: это временные,
/// постоянные и места для представлений — повторно их не просматривают.
#[derive(Debug, Default)]
struct Frame {
    ops: Vec<Opnd>,
    settled: usize,
}

#[derive(Debug, Clone)]
struct PlaceRef {
    base: VarId,
    steps: Vec<PStep>,
    ty: Type,
}

#[derive(Debug, Clone)]
enum Opnd {
    Copy(PlaceRef),
    Move(PlaceRef),
    Borrow(PlaceRef),
    BorrowMut(PlaceRef),
    Const(ir::Const),
}

/// Правая часть, ещё не записанная инструкцией.
enum Val {
    Use(Opnd),
    Op(ir::Op, Scalar, Vec<Opnd>),
    Conv(Scalar, Scalar, Opnd),
    Call(String, Vec<Opnd>),
    Make(String, Option<String>, Option<Vec<(Option<String>, Opnd)>>),
    Tuple(Vec<Opnd>),
    Array(Vec<Opnd>),
}

/// Начало ветвления: положение журнала держания и достижима ли точка.
#[derive(Debug, Clone, Copy)]
struct Mark {
    at: usize,
    live: bool,
}

impl Mark {
    /// Ветвь, которая ничего не меняет.
    fn same(&self) -> Snap {
        Snap {
            changes: Vec::new(),
            live: self.live,
        }
    }
}

/// Конец ветви: что изменилось в держании с начала ветвления и достижима ли точка.
#[derive(Debug, Clone)]
struct Snap {
    changes: Changes,
    live: bool,
}

/// Чем стало локальное имя: переменной IR или представлением — местом внутри сравниваемого.
#[derive(Debug, Clone)]
enum Bind {
    None,
    Var(VarId),
    View(PlaceRef),
}

struct LoopFrame {
    label: String,
    /// Число открытых областей у цикла: при выходе уничтожается то, что объявлено глубже.
    depth: usize,
    /// Что держится в начале прохода; у блока, которым служит `match`, прохода нет.
    head: Option<HeldMap>,
    /// Положение журнала держания в начале прохода, у блока — у входа в него.
    at: usize,
    /// Что изменилось с `at` у каждого `break`, в порядке записи.
    breaks: Vec<Changes>,
    id: Option<LoopId>,
}

/// Вариант места, известный в ветке `case`, пока в ней есть представления: тогда место не
/// меняют (решение 29), и ветка вложенного `switch` по нему с другим вариантом недостижима.
/// В ветке без представлений место могут переписать — там факт молчит.
struct Fact {
    place: ir::Place,
    variant: String,
    active: bool,
}

/// Текст аварии в ветке, куда не дойти: вариант места уже известен.
const UNREACHABLE: &str = "недостижимо: вариант места известен из внешнего match";

/// Альтернатива `match`, которую проверяют по порядку: всё, что нужно её ветке.
struct Alt<'c> {
    case: &'c Case,
    alt: &'c Pattern,
    x: &'c PlaceRef,
    mode: Mode,
    dest: Option<&'c PlaceRef>,
    /// Кадр цикла, который служит блоком `match`.
    frame: usize,
    /// С какого факта начинаются факты этой альтернативы.
    mark: usize,
    hit: Hit,
}

/// Что делает подошедшая альтернатива.
#[derive(Clone, Copy)]
enum Hit {
    /// Привязки, тело ветви и выход из блока `match`.
    Body,
    /// Только привязки — в область `scope` — и выход из блока `to`, за которым общее тело
    /// альтернатив ветви.
    Bind { scope: usize, to: usize },
}

/// Проверка образца по одному месту: метка ветки `switch` и покрывает ли она все значения.
struct Check {
    place: PlaceRef,
    label: ir::CaseLabel,
    complete: bool,
}

struct FnLower<'a> {
    p: &'a Program,
    body: &'a Body,
    never: bool,
    vars: Vec<Var>,
    held: Holding,
    bind: Vec<Bind>,
    /// Переменная IR локального имени, если она уже заведена: одна на имя.
    lvar: Vec<Option<VarId>>,
    names: Vec<String>,
    taken: HashSet<String>,
    temps: usize,
    labels: usize,
    blocks: Vec<Vec<ir::Stmt>>,
    /// Операнды инструкций, которые ещё строятся. Копия или перемещение места ждёт своей
    /// инструкции, пока перед ней не понадобится другая; тогда значение сначала кладётся во
    /// временную, чтобы порядок вычисления остался как в исходнике.
    frames: Vec<Frame>,
    scopes: Vec<Vec<VarId>>,
    /// Положение журнала держания у открытия каждой области: при закрытии журнал с него
    /// сжимается.
    scope_at: Vec<usize>,
    /// Сколько раз переменные попадали в области: порядок для `Var::at`.
    entered: u64,
    loops: Vec<LoopFrame>,
    facts: Vec<Fact>,
    live: bool,
}

impl<'a> FnLower<'a> {
    fn new(p: &'a Program, body: &'a Body) -> FnLower<'a> {
        let mut l = FnLower {
            p,
            body,
            never: false,
            vars: Vec::new(),
            held: Holding::default(),
            bind: vec![Bind::None; body.locals.len()],
            lvar: vec![None; body.locals.len()],
            names: Vec::new(),
            taken: HashSet::new(),
            temps: 0,
            labels: 0,
            blocks: Vec::new(),
            frames: Vec::new(),
            scopes: Vec::new(),
            scope_at: Vec::new(),
            entered: 0,
            loops: Vec::new(),
            facts: Vec::new(),
            live: true,
        };
        // имена в теле могут повторяться в разных блоках, а у переменной IR один тип на всю
        // функцию: у каждого локального имени своя переменная
        for local in &body.locals {
            let name = l.unique(&local.name);
            l.names.push(name);
        }
        l
    }

    fn unique(&mut self, base: &str) -> String {
        let mut name = base.to_string();
        let mut k = 2;
        while self.taken.contains(&name) {
            name = format!("{}_{}", base, k);
            k += 1;
        }
        self.taken.insert(name.clone());
        name
    }

    fn temp_name(&mut self) -> String {
        loop {
            let name = format!("t{}", self.temps);
            self.temps += 1;
            if self.taken.insert(name.clone()) {
                return name;
            }
        }
    }

    fn label(&mut self) -> String {
        let name = format!("L{}", self.labels);
        self.labels += 1;
        name
    }

    fn ir_ty(&mut self, t: &Type) -> ir::Type {
        ir_type(self.p, t, &mut self.never)
    }

    fn simple(&self, t: &Type) -> bool {
        self.p.is_simple(t)
    }

    // ───────── объявления ─────────

    fn func(&mut self, f: &Func) -> R<ir::Func> {
        self.push_scope();
        let mut params = Vec::new();
        for (k, param) in f.params.iter().enumerate() {
            let v = self.local_var(k);
            self.vars[v].owned = param.mode == Mode::Take;
            // параметр для чтения и `mut` держится целиком всегда: его не ведут, и снимки
            // состояния не растут с числом параметров
            if self.vars[v].owned {
                self.held.insert(v, Held::Full);
            }
            self.add_to_scope(v, 0);
            params.push(ir::Param {
                name: self.vars[v].name.clone(),
                ty: self.ir_ty(&param.ty),
                mode: param.mode,
            });
        }
        self.blocks.push(Vec::new());
        self.body_block(f.result == Type::Unit)?;
        let body = self.blocks.pop().unwrap_or_default();
        let result = self.ir_ty(&f.result);
        Ok(ir::Func {
            name: f.name.clone(),
            generics: Vec::new(),
            params,
            result,
            uses: Vec::new(),
            without: Vec::new(),
            body: ir::Block { stmts: body },
        })
    }

    fn test(&mut self, t: &Test) -> R<ir::Test> {
        self.push_scope();
        self.blocks.push(Vec::new());
        self.body_block(true)?;
        let body = self.blocks.pop().unwrap_or_default();
        Ok(ir::Test {
            name: t.name.clone(),
            body: ir::Block { stmts: body },
        })
    }

    /// Блок тела: его значение — результат, как у `return` (12.15). Конец тела функции с
    /// результатом `()` — возврат: всё, что держится, уничтожается.
    fn body_block(&mut self, unit: bool) -> R<()> {
        let b = &self.body.block;
        self.push_scope();
        for s in &b.stmts {
            if !self.live {
                break;
            }
            self.stmt(s)?;
        }
        if self.live {
            if let Some(v) = &b.value {
                if unit || self.p.is_never(&v.ty) {
                    self.effect(v)?;
                } else {
                    self.ret(Some(v))?;
                }
            }
        }
        if self.live {
            self.leave_scopes(0);
        }
        self.scopes.clear();
        self.scope_at.clear();
        Ok(())
    }

    // ───────── переменные и места ─────────

    /// Переменная локального имени: одна на имя, заводится при первом объявлении. Имя теперь
    /// ведёт к ней, а не к представлению.
    fn local_var(&mut self, id: LocalId) -> VarId {
        if let Some(Some(v)) = self.lvar.get(id) {
            let v = *v;
            self.bind[id] = Bind::Var(v);
            return v;
        }
        let local = &self.body.locals[id];
        let owned = !matches!(local.kind, LocalKind::Param(Mode::Read | Mode::Mut));
        let v = self.vars.len();
        self.vars.push(Var {
            name: self.names[id].clone(),
            ty: local.ty.clone(),
            owned,
            temp: false,
            at: None,
        });
        self.lvar[id] = Some(v);
        self.bind[id] = Bind::Var(v);
        v
    }

    fn add_to_scope(&mut self, v: VarId, from_top: usize) {
        if let Some(k) = self.scopes.len().checked_sub(1 + from_top) {
            self.enter(v, k);
        }
    }

    /// Кладёт переменную в область `k`.
    fn enter(&mut self, v: VarId, k: usize) {
        if let Some(scope) = self.scopes.get_mut(k) {
            scope.push(v);
            self.vars[v].at = Some((k, self.entered));
            self.entered += 1;
        }
    }

    /// Временная во внутренней области.
    fn temp(&mut self, ty: &Type) -> VarId {
        let k = self.scopes.len().checked_sub(1);
        self.new_temp(ty, k)
    }

    /// Временная в области с номером `scope`; без номера — ни в какой: её значение отдаст
    /// инструкция, ради которой она заведена.
    fn new_temp(&mut self, ty: &Type, scope: Option<usize>) -> VarId {
        let name = self.temp_name();
        let v = self.vars.len();
        self.vars.push(Var {
            name,
            ty: ty.clone(),
            owned: true,
            temp: true,
            at: None,
        });
        if let Some(k) = scope {
            self.enter(v, k);
        }
        v
    }

    fn var_place(&self, v: VarId) -> PlaceRef {
        PlaceRef {
            base: v,
            steps: Vec::new(),
            ty: self.vars[v].ty.clone(),
        }
    }

    /// Часть записи или кортежа по номеру.
    fn child(&self, pl: &PlaceRef, k: usize) -> R<PlaceRef> {
        let (step, ty) = self.child_step(&pl.ty, k)?;
        Ok(self.step(pl, step, ty))
    }

    /// Шаг к части `k` записи или кортежа типа `ty` и тип части.
    fn child_step(&self, ty: &Type, k: usize) -> R<(PStep, Type)> {
        let (seg, ty) = match ty {
            Type::Named(id) => match &self.p.types[*id].kind {
                TypeKind::Struct(fields) => match fields.get(k) {
                    Some(f) => (ir::Seg::Field(f.name.clone()), f.ty.clone()),
                    None => return bug("нет поля записи"),
                },
                TypeKind::Enum(_) => return bug("у перечисления нет полей"),
            },
            Type::Tuple(items) => match items.get(k) {
                Some(t) => (ir::Seg::Pos(k as u32), t.clone()),
                None => return bug("нет элемента кортежа"),
            },
            _ => return bug("часть не у записи и не у кортежа"),
        };
        // номер части после шага варианта или элемента не читается: `tracked` там кончается
        Ok((
            PStep {
                segs: vec![seg],
                child: Some(k),
                check: false,
            },
            ty,
        ))
    }

    /// Шаг к части `k` на месте: путь не копируется, и место из n шагов строится за O(n).
    fn push_child(&self, pl: &mut PlaceRef, k: usize) -> R<()> {
        let (step, ty) = self.child_step(&pl.ty, k)?;
        pl.steps.push(step);
        pl.ty = ty;
        Ok(())
    }

    /// Шаг к элементу на месте.
    fn push_elem(&self, pl: &mut PlaceRef, index: ir::Index) -> R<()> {
        let (step, ty) = self.elem_step(&pl.ty, index)?;
        pl.steps.push(step);
        pl.ty = ty;
        Ok(())
    }

    /// Место на шаг глубже. Тип места выше не копируется: у кортежа на много частей он велик.
    fn step(&self, pl: &PlaceRef, step: PStep, ty: Type) -> PlaceRef {
        let mut steps = Vec::with_capacity(pl.steps.len() + 1);
        steps.extend(pl.steps.iter().cloned());
        steps.push(step);
        PlaceRef {
            base: pl.base,
            steps,
            ty,
        }
    }

    /// Значение варианта `k` с номером части `j`: безымянное значение или поле.
    fn variant_part(&self, pl: &PlaceRef, k: usize, j: usize) -> R<PlaceRef> {
        let (step, ty) = self.variant_step(&pl.ty, k, j)?;
        Ok(self.step(pl, step, ty))
    }

    /// Шаг к части `j` значения варианта `k` перечисления типа `ty` и тип части.
    fn variant_step(&self, ty: &Type, k: usize, j: usize) -> R<(PStep, Type)> {
        let Type::Named(id) = ty else {
            return bug("вариант не у перечисления");
        };
        let TypeKind::Enum(variants) = &self.p.types[*id].kind else {
            return bug("вариант не у перечисления");
        };
        let Some(v) = variants.get(k) else {
            return bug("нет варианта");
        };
        let (seg, ty) = match &v.payload {
            Payload::One(t) if j == 0 => (ir::Seg::Pos(0), t.clone()),
            Payload::Fields(fs) => match fs.get(j) {
                Some(f) => (ir::Seg::Field(f.name.clone()), f.ty.clone()),
                None => return bug("нет поля варианта"),
            },
            _ => return bug("у варианта нет такой части"),
        };
        Ok((
            PStep {
                segs: vec![ir::Seg::Field(v.name.clone()), seg],
                child: None,
                check: false,
            },
            ty,
        ))
    }

    /// Шаг к элементу массива типа `ty` и тип элемента.
    fn elem_step(&self, ty: &Type, index: ir::Index) -> R<(PStep, Type)> {
        let Type::Array(item, n) = ty else {
            return bug("элемент не у массива");
        };
        let check = match &index {
            ir::Index::Lit(k) => *k >= *n,
            ir::Index::Var(_) => true,
        };
        Ok((
            PStep {
                segs: vec![ir::Seg::Elem(index)],
                child: None,
                check,
            },
            (**item).clone(),
        ))
    }

    fn ir_place(&self, pl: &PlaceRef) -> ir::Place {
        ir::Place {
            base: self.vars[pl.base].name.clone(),
            deref: false,
            path: pl
                .steps
                .iter()
                .flat_map(|s| s.segs.iter().cloned())
                .collect(),
        }
    }

    /// Место исходника: номера элементов вычисляются здесь, по порядку, во временные.
    fn place(&mut self, place: &Place) -> R<PlaceRef> {
        let mut pl = match self.bind.get(place.base).cloned() {
            Some(Bind::Var(v)) => self.var_place(v),
            Some(Bind::View(view)) => view,
            _ => return bug("имя без переменной"),
        };
        for step in &place.path {
            match step {
                Step::Field(k) => self.push_child(&mut pl, *k)?,
                Step::Elem(e) => {
                    let index = self.index(e)?;
                    self.push_elem(&mut pl, index)?
                }
            }
        }
        Ok(pl)
    }

    /// Номер элемента: число или временная `i64` — переменная, которую дальше никто не меняет.
    fn index(&mut self, e: &Expr) -> R<ir::Index> {
        if let ExprKind::Int(n) = e.kind {
            if let Ok(n) = u64::try_from(n) {
                return Ok(ir::Index::Lit(n));
            }
        }
        let o = self.operand(e)?;
        let t = self.in_temp(o, &e.ty)?;
        Ok(ir::Index::Var(self.vars[t].name.clone()))
    }

    // ───────── что держит место ─────────

    /// Номера частей на пути к месту, пока держание ведётся.
    fn tracked(pl: &PlaceRef) -> Vec<usize> {
        pl.steps.iter().map_while(|s| s.child).collect()
    }

    /// Тип части `k` записи или кортежа.
    fn part_type<'t>(&'t self, ty: &'t Type, k: usize) -> Option<&'t Type> {
        match ty {
            Type::Named(id) => match &self.p.types[*id].kind {
                TypeKind::Struct(fields) => fields.get(k).map(|f| &f.ty),
                TypeKind::Enum(_) => None,
            },
            Type::Tuple(items) => items.get(k),
            _ => None,
        }
    }

    /// Сколько частей у записи или кортежа.
    fn part_count(&self, ty: &Type) -> usize {
        match ty {
            Type::Named(id) => match &self.p.types[*id].kind {
                TypeKind::Struct(fields) => fields.len(),
                TypeKind::Enum(_) => 0,
            },
            Type::Tuple(items) => items.len(),
            _ => 0,
        }
    }

    /// В том, что держится, есть непростое значение.
    fn owns(&self, h: &Held, ty: &Type) -> bool {
        match h {
            Held::Empty => false,
            Held::Full => !self.simple(ty),
            Held::Parts(cs) => cs
                .iter()
                .enumerate()
                .any(|(k, c)| self.part_type(ty, k).is_some_and(|t| self.owns(c, t))),
        }
    }

    fn held_at(&self, pl: &PlaceRef) -> Held {
        if !self.vars[pl.base].owned {
            return Held::Full;
        }
        let mut h = match self.held.get(&pl.base) {
            Some(h) => h,
            None => return Held::Empty,
        };
        for k in Self::tracked(pl) {
            h = match h {
                Held::Parts(cs) => match cs.get(k) {
                    Some(c) => c,
                    None => return Held::Empty,
                },
                other => return other.clone(),
            };
        }
        h.clone()
    }

    fn set_held(&mut self, pl: &PlaceRef, new: Held) {
        let path = Self::tracked(pl);
        if !self.vars[pl.base].owned || path.len() < pl.steps.len() {
            // параметр не для `take` держится целиком всегда; внутри варианта или элемента
            // массива значение держится целиком, а перемещение оттуда — только у `match take`,
            // который сразу уничтожает остаток
            return;
        }
        let mut counts = Vec::new();
        let mut ty = &self.vars[pl.base].ty;
        for &k in &path {
            counts.push(self.part_count(ty));
            ty = match self.part_type(ty, k) {
                Some(t) => t,
                None => break,
            };
        }
        let mut h = self.held.get(&pl.base).cloned().unwrap_or(Held::Empty);
        set_in(&mut h, &path, &counts, new);
        self.put(pl.base, h);
    }

    /// Что держит переменная.
    fn get(&self, v: VarId) -> Held {
        if !self.vars[v].owned {
            return Held::Full;
        }
        self.held.get(&v).cloned().unwrap_or(Held::Empty)
    }

    fn put(&mut self, v: VarId, h: Held) {
        if !self.vars[v].owned {
            return;
        }
        if h == Held::Empty {
            self.held.remove(&v);
        } else {
            self.held.insert(v, h);
        }
    }

    /// Начало ветвления; его закрывает `join`.
    fn mark(&mut self) -> Mark {
        Mark {
            at: self.held.pin(),
            live: self.live,
        }
    }

    /// Конец ветви, начатой в `m`. Что держит недостижимая точка, слиянию не нужно.
    fn snap(&mut self, m: &Mark) -> Snap {
        let changes = if self.live {
            self.held.changes(m.at, |_| false)
        } else {
            Vec::new()
        };
        Snap {
            changes,
            live: self.live,
        }
    }

    /// Назад к началу ветвления.
    fn restore(&mut self, m: &Mark) {
        self.held.undo(m.at);
        self.live = m.live;
    }

    /// Что держится на всех путях, там, где это не то, что держится сейчас; путь задан тем, что
    /// в нём изменилось с этого состояния. После слияния держится ровно записанное: запись без
    /// названных частей — пустое место.
    fn meet(&self, paths: &[&[(VarId, Option<Held>)]]) -> Changes {
        let mut all: Vec<(VarId, Option<&Held>)> = paths
            .iter()
            .flat_map(|c| c.iter().map(|(v, h)| (*v, h.as_ref())))
            .collect();
        // устойчиво: внутри переменной — в порядке путей
        all.sort_by_key(|e| e.0);
        let mut out = Vec::new();
        for group in all.chunk_by(|a, b| a.0 == b.0) {
            let v = group[0].0;
            let ty = &self.vars[v].ty;
            let now = self.held.get(&v);
            // пути, где переменная не менялась, держат то же, что сейчас
            let same = (group.len() < paths.len()).then_some(now);
            let mut values = group.iter().map(|e| e.1).chain(same);
            let mut acc = values.next().flatten().cloned().unwrap_or(Held::Empty);
            for h in values {
                if acc == Held::Empty {
                    break;
                }
                acc = match h {
                    Some(g) => self.meet_held(&acc, g, ty),
                    None => Held::Empty,
                };
            }
            let acc = self.after_merge(acc, ty);
            let acc = (acc != Held::Empty).then_some(acc);
            if acc.as_ref() != now {
                out.push((v, acc));
            }
        }
        out
    }

    /// Записывает итог слияния.
    fn apply(&mut self, merged: Changes) {
        for (v, h) in merged {
            self.held.set(v, h);
        }
    }

    fn meet_held(&self, a: &Held, b: &Held, ty: &Type) -> Held {
        match (a, b) {
            (Held::Empty, _) | (_, Held::Empty) => Held::Empty,
            (Held::Full, Held::Full) => Held::Full,
            (Held::Full, Held::Parts(cs)) | (Held::Parts(cs), Held::Full) => {
                Held::Parts(cs.clone())
            }
            (Held::Parts(xs), Held::Parts(ys)) => Held::Parts(
                xs.iter()
                    .zip(ys)
                    .enumerate()
                    .map(|(k, (x, y))| match self.part_type(ty, k) {
                        Some(t) => self.meet_held(x, y, t),
                        None => Held::Empty,
                    })
                    .collect(),
            ),
        }
    }

    /// Запись после слияния: где все части целы — целая, где ничего не названо — пустая.
    fn after_merge(&self, h: Held, ty: &Type) -> Held {
        match h {
            Held::Parts(cs) => {
                let cs: Vec<Held> = cs
                    .into_iter()
                    .enumerate()
                    .map(|(k, c)| match self.part_type(ty, k) {
                        Some(t) => self.after_merge(c, t),
                        None => Held::Empty,
                    })
                    .collect();
                if cs.iter().all(|c| *c == Held::Full) {
                    Held::Full
                } else if cs.iter().all(|c| *c == Held::Empty) {
                    Held::Empty
                } else {
                    Held::Parts(cs)
                }
            }
            other => other,
        }
    }

    /// Места, которые держит путь, а итог слияния — нет: их уничтожают в конце пути. Путь и
    /// итог заданы тем, что в них не так, как держится сейчас, а `common` — лишнее у того, что
    /// путь не менял. Порядок — по номерам переменных.
    fn surplus(
        &self,
        path: &[(VarId, Option<Held>)],
        merged: &[(VarId, Option<Held>)],
        common: &[(VarId, Vec<PlaceRef>)],
    ) -> Vec<PlaceRef> {
        let empty = Held::Empty;
        let mut out = Vec::new();
        let (mut i, mut j) = (0, 0);
        loop {
            let a = path.get(i).map(|e| e.0);
            let b = common.get(j).map(|e| e.0);
            let changed = match (a, b) {
                (None, None) => break,
                (Some(x), Some(y)) => x <= y,
                (Some(_), None) => true,
                (None, Some(_)) => false,
            };
            if !changed {
                out.extend(common[j].1.iter().cloned());
                j += 1;
                continue;
            }
            let (v, h) = &path[i];
            i += 1;
            if b == Some(*v) {
                j += 1;
            }
            if !self.vars[*v].owned {
                continue;
            }
            let keep = match merged.binary_search_by_key(v, |e| e.0) {
                Ok(k) => merged[k].1.as_ref(),
                Err(_) => self.held.get(v),
            };
            self.surplus_in(
                h.as_ref().unwrap_or(&empty),
                keep.unwrap_or(&empty),
                &mut self.var_place(*v),
                &mut out,
            );
        }
        out
    }

    /// Лишнее у переменных, чьё держание слияние меняет, на путях, которые их не меняли: то,
    /// что держится сейчас, а после слияния — нет.
    fn common_surplus(&self, merged: &[(VarId, Option<Held>)]) -> Vec<(VarId, Vec<PlaceRef>)> {
        let empty = Held::Empty;
        let mut out = Vec::new();
        for (v, m) in merged {
            let Some(now) = self.held.get(v) else {
                continue;
            };
            if !self.vars[*v].owned {
                continue;
            }
            let mut pls = Vec::new();
            self.surplus_in(
                now,
                m.as_ref().unwrap_or(&empty),
                &mut self.var_place(*v),
                &mut pls,
            );
            if !pls.is_empty() {
                out.push((*v, pls));
            }
        }
        out
    }

    /// Места, которые держатся сейчас, а в `head` — нет; изменилось только то, что изменено с
    /// положения журнала `at`, где держалось `head`. Имена областей с номера `depth` уже ушли.
    fn surplus_since(&mut self, at: usize, depth: usize, head: &HeldMap) -> Vec<PlaceRef> {
        let empty = Held::Empty;
        let mut out = Vec::new();
        let gone = gone_from(&self.vars, depth, self.scopes.len());
        for (v, h) in self.held.changes(at, gone) {
            let Some(h) = h else {
                continue;
            };
            if !self.vars[v].owned {
                continue;
            }
            let keep = head.get(&v).unwrap_or(&empty);
            self.surplus_in(&h, keep, &mut self.var_place(v), &mut out);
        }
        out
    }

    /// Обход частей идёт по одному месту: шаг добавляется перед частью и снимается после неё.
    fn surplus_in(&self, have: &Held, keep: &Held, pl: &mut PlaceRef, out: &mut Vec<PlaceRef>) {
        match (have, keep) {
            (_, Held::Full) | (Held::Empty, _) => {}
            (h, Held::Empty) => {
                if self.owns(h, &pl.ty) {
                    out.push(pl.clone());
                }
            }
            (h, Held::Parts(ks)) => {
                for (j, kj) in ks.iter().enumerate() {
                    let full = Held::Full;
                    let empty = Held::Empty;
                    let hj = match h {
                        Held::Full => &full,
                        Held::Parts(hs) => hs.get(j).unwrap_or(&empty),
                        Held::Empty => &empty,
                    };
                    if let Ok((step, ty)) = self.child_step(&pl.ty, j) {
                        let up = std::mem::replace(&mut pl.ty, ty);
                        pl.steps.push(step);
                        self.surplus_in(hj, kj, pl, out);
                        pl.steps.pop();
                        pl.ty = up;
                    }
                }
            }
        }
    }

    /// Записанное состояние: места, которыми функция владеет и в которых есть значение.
    fn state(&self, held: &HeldMap) -> ir::State {
        let mut out = Vec::new();
        for (&v, h) in held {
            if self.vars[v].owned {
                self.list(h, &mut self.var_place(v), &mut out);
            }
        }
        ir::State {
            held: out,
            loans: Vec::new(),
        }
    }

    /// Обход частей идёт по одному месту: шаг добавляется перед частью и снимается после неё.
    fn list(&self, h: &Held, pl: &mut PlaceRef, out: &mut Vec<ir::Place>) {
        match h {
            Held::Empty => {}
            Held::Full => out.push(self.ir_place(pl)),
            Held::Parts(cs) => {
                for (j, c) in cs.iter().enumerate() {
                    if let Ok((step, ty)) = self.child_step(&pl.ty, j) {
                        let up = std::mem::replace(&mut pl.ty, ty);
                        pl.steps.push(step);
                        self.list(c, pl, out);
                        pl.steps.pop();
                        pl.ty = up;
                    }
                }
            }
        }
    }

    // ───────── инструкции ─────────

    fn push(&mut self, s: ir::Stmt) {
        if let Some(b) = self.blocks.last_mut() {
            b.push(s);
        }
    }

    /// Инструкция после всех отложенных операндов: копии и перемещения мест, ждущие своей
    /// инструкции, сначала кладутся во временные.
    fn emit(&mut self, s: ir::Stmt) {
        self.flush();
        self.push(s);
    }

    /// Чтение места ждёт своей инструкции, только если позже его не изменит ничто, в том числе
    /// авария: временную читает одна её инструкция, но элемент с непроверенным номером может
    /// упасть, и тогда — раньше того, что вычисляется после него (9.27).
    fn waits(&self, pl: &PlaceRef) -> bool {
        self.vars[pl.base].temp && !pl.steps.iter().any(|s| s.check)
    }

    fn flush(&mut self) {
        for f in 0..self.frames.len() {
            for k in self.frames[f].settled..self.frames[f].ops.len() {
                let pl = match &self.frames[f].ops[k] {
                    Opnd::Copy(pl) | Opnd::Move(pl) if !self.waits(pl) => pl.clone(),
                    _ => continue,
                };
                let o = self.frames[f].ops[k].clone();
                let t = self.temp(&pl.ty);
                let ty = self.ir_ty(&pl.ty);
                let value = ir::Rhs::Use(self.ir_operand(&o));
                self.consume(&o);
                self.push(ir::Stmt::Define {
                    name: self.vars[t].name.clone(),
                    ty,
                    value,
                });
                self.held.insert(t, Held::Full);
                let tp = self.var_place(t);
                self.frames[f].ops[k] = if self.simple(&pl.ty) {
                    Opnd::Copy(tp)
                } else {
                    Opnd::Move(tp)
                };
            }
            self.frames[f].settled = self.frames[f].ops.len();
        }
    }

    fn pop_frame(&mut self) -> Vec<Opnd> {
        self.frames.pop().map(|f| f.ops).unwrap_or_default()
    }

    fn ir_operand(&self, o: &Opnd) -> ir::Operand {
        match o {
            Opnd::Copy(pl) => ir::Operand::Copy(self.ir_place(pl)),
            Opnd::Move(pl) => ir::Operand::Move(self.ir_place(pl)),
            Opnd::Borrow(pl) => ir::Operand::Borrow(self.ir_place(pl)),
            Opnd::BorrowMut(pl) => ir::Operand::BorrowMut(self.ir_place(pl)),
            Opnd::Const(c) => ir::Operand::Const(c.clone()),
        }
    }

    fn consume(&mut self, o: &Opnd) {
        if let Opnd::Move(pl) = o {
            self.set_held(pl, Held::Empty);
        }
    }

    fn ir_val(&mut self, v: &Val) -> ir::Rhs {
        match v {
            Val::Use(o) => ir::Rhs::Use(self.ir_operand(o)),
            Val::Op(op, ty, args) => ir::Rhs::Op {
                op: *op,
                ty: *ty,
                args: args.iter().map(|a| self.ir_operand(a)).collect(),
            },
            Val::Conv(from, to, arg) => ir::Rhs::Conv {
                from: *from,
                to: *to,
                arg: self.ir_operand(arg),
            },
            Val::Call(func, args) => ir::Rhs::Call {
                callee: ir::Callee::func(func),
                args: args.iter().map(|a| self.ir_operand(a)).collect(),
                awaited: false,
            },
            Val::Make(ty, variant, args) => ir::Rhs::Make {
                ty: ty.clone(),
                targs: Vec::new(),
                variant: variant.clone(),
                args: args.as_ref().map(|args| {
                    args.iter()
                        .map(|(name, o)| ir::Arg {
                            name: name.clone(),
                            value: self.ir_operand(o),
                        })
                        .collect()
                }),
            },
            Val::Tuple(items) => ir::Rhs::Tuple(items.iter().map(|o| self.ir_operand(o)).collect()),
            Val::Array(items) => ir::Rhs::Array(items.iter().map(|o| self.ir_operand(o)).collect()),
        }
    }

    fn consume_val(&mut self, v: &Val) {
        let ops: Vec<Opnd> = match v {
            Val::Use(o) | Val::Conv(_, _, o) => vec![o.clone()],
            Val::Op(_, _, args) | Val::Call(_, args) | Val::Tuple(args) | Val::Array(args) => {
                args.clone()
            }
            Val::Make(_, _, args) => args.iter().flatten().map(|(_, o)| o.clone()).collect(),
        };
        for o in &ops {
            self.consume(o);
        }
    }

    /// `x: T = п`.
    fn define(&mut self, v: VarId, val: Val) {
        self.flush();
        self.define_now(v, val);
    }

    /// `x: T = п` без сброса отложенных операндов: правая часть уже их вобрала.
    fn define_now(&mut self, v: VarId, val: Val) {
        let ty = self.vars[v].ty.clone();
        let ty = self.ir_ty(&ty);
        let value = self.ir_val(&val);
        self.consume_val(&val);
        self.push(ir::Stmt::Define {
            name: self.vars[v].name.clone(),
            ty,
            value,
        });
        self.held.insert(v, Held::Full);
    }

    /// `место = п` в место, где нет непростого значения.
    fn assign_val(&mut self, pl: &PlaceRef, val: Val) {
        self.flush();
        let value = self.ir_val(&val);
        self.consume_val(&val);
        self.push(ir::Stmt::Assign {
            place: self.ir_place(pl),
            value,
        });
        self.set_held(pl, Held::Full);
    }

    /// `drop место`. Отложенных операндов, которые читали бы это место, здесь нет: уничтожение
    /// идёт после инструкции, которая всё прочитала, а результат тела и `return` выводит из
    /// областей `keep_result`.
    fn drop_place(&mut self, pl: &PlaceRef) {
        self.push(ir::Stmt::Drop(self.ir_place(pl)));
        self.set_held(pl, Held::Empty);
    }

    /// Значение операнда — во временной: та же временная, если операнд — она сама целиком.
    fn in_temp(&mut self, o: Opnd, ty: &Type) -> R<VarId> {
        if let Opnd::Copy(pl) | Opnd::Move(pl) = &o {
            if self.vars[pl.base].temp && pl.steps.is_empty() {
                return Ok(pl.base);
            }
        }
        let t = self.temp(ty);
        self.define(t, Val::Use(o));
        Ok(t)
    }

    fn value_of(&self, pl: PlaceRef) -> Opnd {
        if self.simple(&pl.ty) {
            Opnd::Copy(pl)
        } else {
            Opnd::Move(pl)
        }
    }

    // ───────── области ─────────

    /// Закрывает внутреннюю область: непростое, что в ней ещё держится, уничтожается, простое
    /// забывается. Отложенных операндов из неё к этому времени нет: значение блока уже лежит в
    /// своём месте, а результат тела и `return` берёт `keep_result`.
    fn pop_scope(&mut self) {
        let vars = self.scopes.pop().unwrap_or_default();
        if self.live {
            for &v in vars.iter().rev() {
                let pl = self.var_place(v);
                if self.vars[v].owned && self.owns(&self.get(v), &pl.ty) {
                    self.drop_place(&pl);
                }
            }
        }
        for &v in &vars {
            self.held.remove(&v);
        }
        // временные и имена области пришли и ушли: в журнале остаётся то, что она изменила
        if let Some(at) = self.scope_at.pop() {
            self.held.compact(at);
        }
    }

    fn push_scope(&mut self) {
        self.scopes.push(Vec::new());
        self.scope_at.push(self.held.at());
    }

    /// Уходит из областей от `depth` и глубже — `break`, `continue`, `return`: непростое, что в
    /// них держится, уничтожается. Простое не забывается: путь здесь кончается, а `break`
    /// записывает имена этих областей ушедшими (`gone_from`). Сами области закроются, когда
    /// перевод дойдёт до их конца.
    fn leave_scopes(&mut self, depth: usize) {
        // уходит то, что держится и заведено в покидаемых областях; просматривается меньшее из
        // двух — имена этих областей или всё, что держится
        let len = self.scopes.len();
        let named: usize = self.scopes.iter().skip(depth).map(Vec::len).sum();
        let pick = |v: VarId, h: Option<&Held>| match (self.vars[v].at, h) {
            (Some(at), Some(h)) if at.0 >= depth && at.0 < len => {
                let var = &self.vars[v];
                (var.owned && self.owns(h, &var.ty)).then_some((at, v))
            }
            _ => None,
        };
        let mut drops: Vec<((usize, u64), VarId)> = if named < self.held.map().len() {
            self.scopes
                .iter()
                .skip(depth)
                .flatten()
                .filter_map(|&v| pick(v, self.held.get(&v)))
                .collect()
        } else {
            self.held
                .map()
                .iter()
                .filter_map(|(&v, h)| pick(v, Some(h)))
                .collect()
        };
        // в порядке, обратном объявлению: области изнутри наружу, в области — с конца; имя,
        // заведённое в область не раз, уходит один раз
        drops.sort_unstable_by_key(|x| std::cmp::Reverse(x.0));
        drops.dedup();
        for (_, v) in drops {
            let pl = self.var_place(v);
            self.drop_place(&pl);
        }
    }

    /// Уничтожает то, что держится сейчас, а в начале прохода цикла с кадром `k` — нет.
    fn drop_to_head(&mut self, k: usize) {
        let Some(f) = self.loops.get_mut(k) else {
            return;
        };
        let (at, depth) = (f.at, f.depth);
        let Some(head) = f.head.take() else {
            return;
        };
        let pls = self.surplus_since(at, depth, &head);
        if let Some(f) = self.loops.get_mut(k) {
            f.head = Some(head);
        }
        for pl in pls {
            self.drop_place(&pl);
        }
    }

    /// Слияние ветвей, начатых в `entry`: у каждой достижимой — уничтожение того, чего нет на
    /// остальных; итог — блоки и состояние после слияния, если оно достижимо.
    fn join(
        &mut self,
        entry: &Mark,
        branches: Vec<(Vec<ir::Stmt>, Snap)>,
    ) -> (Vec<Vec<ir::Stmt>>, Option<ir::State>) {
        self.restore(entry);
        self.held.unpin(entry.at);
        let live: Vec<&[(VarId, Option<Held>)]> = branches
            .iter()
            .filter(|b| b.1.live)
            .map(|b| b.1.changes.as_slice())
            .collect();
        if live.is_empty() {
            self.live = false;
            let blocks = branches.into_iter().map(|b| b.0).collect();
            return (blocks, None);
        }
        let merged = self.meet(&live);
        let common = self.common_surplus(&merged);
        let mut blocks = Vec::new();
        for (mut block, snap) in branches {
            if snap.live {
                for pl in self.surplus(&snap.changes, &merged, &common) {
                    block.push(ir::Stmt::Drop(self.ir_place(&pl)));
                }
            }
            blocks.push(block);
        }
        self.apply(merged);
        self.live = true;
        let state = self.state(self.held.map());
        (blocks, Some(state))
    }

    // ───────── блоки и инструкции ─────────

    fn block(&mut self, b: &Block, dest: Option<&PlaceRef>) -> R<()> {
        self.push_scope();
        for s in &b.stmts {
            if !self.live {
                break;
            }
            self.stmt(s)?;
        }
        if self.live {
            if let Some(v) = &b.value {
                match dest {
                    Some(d) => self.fill(d, v)?,
                    None => self.effect(v)?,
                }
            }
        }
        self.pop_scope();
        Ok(())
    }

    fn stmt(&mut self, s: &Stmt) -> R<()> {
        // временные инструкции — в её области
        self.push_scope();
        match &s.kind {
            StmtKind::Let(id, e) => self.let_(*id, e)?,
            StmtKind::LetTuple(pattern, e) => self.let_tuple(pattern, e)?,
            StmtKind::Assign(place, op, e) => self.assign(place, *op, e)?,
            StmtKind::Expr(e) => self.effect(e)?,
            StmtKind::While(id, cond, body) => self.repeat(*id, Some(cond), body)?,
            StmtKind::Loop(id, body) => self.repeat(*id, None, body)?,
            StmtKind::Return(e) => self.ret(e.as_ref())?,
            StmtKind::Break(id) => self.leave(*id, true)?,
            StmtKind::Continue(id) => self.leave(*id, false)?,
            StmtKind::Assert(cond, message) => self.assert(cond, message.as_deref(), s.line)?,
        }
        self.pop_scope();
        Ok(())
    }

    fn let_(&mut self, id: LocalId, e: &Expr) -> R<()> {
        let v = self.local_var(id);
        self.held.remove(&v);
        // имя живёт в блоке, а не в инструкции
        self.add_to_scope(v, 1);
        if is_flow(e) {
            let ty = self.vars[v].ty.clone();
            let ty = self.ir_ty(&ty);
            self.emit(ir::Stmt::Local {
                name: self.vars[v].name.clone(),
                ty,
            });
            let pl = self.var_place(v);
            self.fill(&pl, e)
        } else {
            let val = self.rhs(e)?;
            if self.live {
                self.define(v, val);
            }
            Ok(())
        }
    }

    fn let_tuple(&mut self, pattern: &TuplePattern, e: &Expr) -> R<()> {
        let src = match &e.kind {
            ExprKind::Place(place, _) => self.place(place)?,
            _ => {
                let o = self.operand(e)?;
                let t = self.in_temp(o, &e.ty)?;
                self.var_place(t)
            }
        };
        let mut binds = Vec::new();
        self.tuple_binds(pattern, &src, &mut binds)?;
        for (id, pl) in binds {
            let v = self.local_var(id);
            self.held.remove(&v);
            self.add_to_scope(v, 1);
            let o = self.value_of(pl);
            self.define(v, Val::Use(o));
        }
        // пропущенные непростые части уходят вместе с остатком
        if self.vars[src.base].owned && self.owns(&self.held_at(&src), &src.ty) {
            self.drop_place(&src);
        }
        Ok(())
    }

    fn tuple_binds(
        &self,
        pattern: &TuplePattern,
        pl: &PlaceRef,
        out: &mut Vec<(LocalId, PlaceRef)>,
    ) -> R<()> {
        match pattern {
            TuplePattern::Bind(id) => out.push((*id, pl.clone())),
            TuplePattern::Skip => {}
            TuplePattern::Tuple(items) => {
                for (j, item) in items.iter().enumerate() {
                    let c = self.child(pl, j)?;
                    self.tuple_binds(item, &c, out)?;
                }
            }
        }
        Ok(())
    }

    /// `место = значение` и `место op= значение`: номера места, затем значение, затем запись
    /// (9.28); у составного место читается после значения.
    fn assign(&mut self, place: &Place, op: Option<BinOp>, e: &Expr) -> R<()> {
        let target = self.place(place)?;
        if let Some(op) = op {
            let mut o = self.operand(e)?;
            // значение читается раньше места (решение 6 `core-ir.md`), а в одной инструкции
            // операнды читаются слева направо — элемент, который может упасть, читается заранее
            if let Opnd::Copy(pl) = &o {
                if pl.steps.iter().any(|s| s.check) {
                    let t = self.in_temp(o, &e.ty)?;
                    o = Opnd::Copy(self.var_place(t));
                }
            }
            let ty = scalar(&target.ty)?;
            let val = Val::Op(bin_op(op), ty, vec![Opnd::Copy(target.clone()), o]);
            self.assign_val(&target, val);
            return Ok(());
        }
        if self.simple(&target.ty) {
            let val = self.rhs(e)?;
            self.assign_val(&target, val);
            return Ok(());
        }
        let base_owned = self.vars[target.base].owned;
        let in_array = target
            .steps
            .iter()
            .any(|s| matches!(s.segs.first(), Some(ir::Seg::Elem(_))));
        if !base_owned || in_array {
            // элемент массива и часть параметра `mut` отдельно не уничтожают: старое значение
            // уходит во временную обменом и уничтожается там
            let o = self.operand(e)?;
            let t = self.in_temp(o, &e.ty)?;
            let tp = self.var_place(t);
            self.emit(ir::Stmt::Swap(self.ir_place(&target), self.ir_place(&tp)));
            self.drop_place(&tp);
            return Ok(());
        }
        let val = self.rhs(e)?;
        if !self.owns(&self.held_at(&target), &target.ty) {
            // старого значения нет: запись прямо
            self.assign_val(&target, val);
            return Ok(());
        }
        // старое уничтожается после правой части: она могла его читать или забрать
        let t = self.temp(&e.ty);
        self.define(t, val);
        if self.owns(&self.held_at(&target), &target.ty) {
            self.drop_place(&target);
        }
        let tp = self.var_place(t);
        self.assign_val(&target, Val::Use(Opnd::Move(tp)));
        Ok(())
    }

    /// Выражение ради действия: вызов с результатом `()` или без значений — инструкцией `call`,
    /// остальное — как операнд, и непростой результат уходит вместе с временными инструкции.
    fn effect(&mut self, e: &Expr) -> R<()> {
        match &e.kind {
            ExprKind::Call(f, args) => {
                let func = &self.p.funcs[*f];
                let never = self.p.is_never(&func.result);
                if func.result == Type::Unit || never {
                    let name = func.name.clone();
                    let ops = self.call_args(args)?;
                    self.flush();
                    let args: Vec<ir::Operand> = ops.iter().map(|o| self.ir_operand(o)).collect();
                    for o in &ops {
                        self.consume(o);
                    }
                    self.push(ir::Stmt::Call {
                        callee: ir::Callee::func(&name),
                        args,
                        awaited: false,
                    });
                    if never {
                        self.live = false;
                    }
                    return Ok(());
                }
                self.operand(e)?;
                Ok(())
            }
            ExprKind::If(branches, otherwise) => self.if_expr(branches, otherwise.as_ref(), None),
            ExprKind::Match(m) => self.match_expr(m, None),
            _ => {
                let o = self.operand(e)?;
                // место типа без вариантов значением (решения 14 и 28 `core-check.md`): значения
                // в нём не бывает, и `switch` без веток по нему кончает путь
                if self.live && self.p.is_never(&e.ty) {
                    match o {
                        Opnd::Copy(pl) | Opnd::Move(pl) | Opnd::Borrow(pl) => self.absurd(&pl)?,
                        _ => return bug("значение типа без вариантов не место"),
                    }
                }
                Ok(())
            }
        }
    }

    /// `return` и значение тела: всё, что держится, уходит, кроме самого результата.
    fn ret(&mut self, e: Option<&Expr>) -> R<()> {
        let value = match e {
            None => None,
            Some(e) => {
                let o = self.operand(e)?;
                Some(self.keep_result(o))
            }
        };
        self.leave_scopes(0);
        let value = value.map(|o| {
            let op = self.ir_operand(&o);
            self.consume(&o);
            op
        });
        self.push(ir::Stmt::Return(value));
        self.live = false;
        Ok(())
    }

    /// Результат переживает уничтожение всего остального: переменную, которую он забирает
    /// целиком, уход из областей на этом пути уже не видит, а часть значения или копия из
    /// непростого сначала кладётся во временную вне областей. Области не меняются: они общие
    /// для всех путей, а держание — у каждого пути своё.
    fn keep_result(&mut self, o: Opnd) -> Opnd {
        let (pl, whole) = match &o {
            Opnd::Copy(pl) => (pl.clone(), false),
            Opnd::Move(pl) => (pl.clone(), pl.steps.is_empty()),
            _ => return o,
        };
        let v = pl.base;
        if !self.vars[v].owned || self.simple(&self.vars[v].ty) {
            return o;
        }
        if whole {
            self.held.remove(&v);
            return o;
        }
        let t = self.new_temp(&pl.ty, None);
        self.define_now(t, Val::Use(o));
        self.value_of(self.var_place(t))
    }

    fn assert(&mut self, cond: &Expr, message: Option<&str>, line: u32) -> R<()> {
        let c = self.cond_place(cond)?;
        let text = match message {
            Some(m) => m.to_string(),
            None => format!("assert в строке {}", line),
        };
        self.flush();
        let entry = self.mark();
        let then = (Vec::new(), entry.same());
        let otherwise = (
            vec![ir::Stmt::Crash(text)],
            Snap {
                changes: Vec::new(),
                live: false,
            },
        );
        let (mut blocks, after) = self.join(&entry, vec![then, otherwise]);
        let otherwise = blocks.pop().unwrap_or_default();
        let then = blocks.pop().unwrap_or_default();
        self.push(ir::Stmt::If {
            cond: c,
            then: ir::Block { stmts: then },
            otherwise: ir::Block { stmts: otherwise },
            after,
        });
        Ok(())
    }

    /// Логическое условие местом: само место, если условие — его копия, иначе временная.
    /// Между вычислением условия и ветвлением инструкций, которые меняли бы место, нет.
    fn cond_place(&mut self, cond: &Expr) -> R<ir::Place> {
        let o = self.operand(cond)?;
        let pl = match o {
            Opnd::Copy(pl) => pl,
            o => {
                let t = self.in_temp(o, &cond.ty)?;
                self.var_place(t)
            }
        };
        // временную условия читает только сам `if`, раньше обеих ветвей: дальше её не держат,
        // и состояния её не называют — простое значение забывается
        if self.vars[pl.base].temp && pl.steps.is_empty() {
            self.held.remove(&pl.base);
        }
        Ok(self.ir_place(&pl))
    }

    // ───────── циклы ─────────

    fn repeat(&mut self, id: LoopId, cond: Option<&Expr>, body: &Block) -> R<()> {
        self.flush();
        // что тело может оставить пустым к следующему проходу, уходит до цикла
        let emptied: Vec<FieldPath> = self
            .body
            .loops
            .get(id)
            .map(|info| info.emptied.clone())
            .unwrap_or_default();
        for fp in &emptied {
            let pl = self.field_place(fp)?;
            if self.owns(&self.held_at(&pl), &pl.ty) {
                self.drop_place(&pl);
            } else {
                self.set_held(&pl, Held::Empty);
            }
        }
        let head = self.merge_point();
        let label = self.label();
        self.loops.push(LoopFrame {
            label: label.clone(),
            depth: self.scopes.len(),
            head: Some(head.clone()),
            at: self.held.pin(),
            breaks: Vec::new(),
            id: Some(id),
        });
        let frame = self.loops.len() - 1;
        self.blocks.push(Vec::new());
        if let Some(c) = cond {
            // условие `while` — в начале прохода; ложное — выход
            self.push_scope();
            let place = self.cond_place(c)?;
            self.flush();
            let entry = self.mark();
            self.blocks.push(Vec::new());
            self.break_to(frame);
            let exit = (self.blocks.pop().unwrap_or_default(), self.snap(&entry));
            let (mut blocks, after) = self.join(&entry, vec![(Vec::new(), entry.same()), exit]);
            let otherwise = blocks.pop().unwrap_or_default();
            let then = blocks.pop().unwrap_or_default();
            self.push(ir::Stmt::If {
                cond: place,
                then: ir::Block { stmts: then },
                otherwise: ir::Block { stmts: otherwise },
                after,
            });
            self.pop_scope();
        }
        self.block(body, None)?;
        if self.live {
            // конец тела — следующий проход
            self.drop_to_head(frame);
            self.live = false;
        }
        let body = self.blocks.pop().unwrap_or_default();
        self.finish_loop(&head, body)
    }

    /// Точка слияния — начало прохода цикла: держится ровно то, что будет записано, а запись,
    /// из которой забрано всё, пуста.
    fn merge_point(&mut self) -> HeldMap {
        let fix: Changes = self
            .held
            .map()
            .iter()
            .filter_map(|(&v, h)| {
                let n = self.after_merge(h.clone(), &self.vars[v].ty);
                (n != *h).then(|| (v, (n != Held::Empty).then_some(n)))
            })
            .collect();
        self.apply(fix);
        self.held.map().clone()
    }

    /// Закрывает цикл с верхнего кадра. Состояние после цикла — то, что держится у всех
    /// `break`; перед каждым дописываются уничтожения лишнего.
    fn finish_loop(&mut self, head: &HeldMap, mut body: Vec<ir::Stmt>) -> R<()> {
        let frame = match self.loops.pop() {
            Some(f) => f,
            None => return bug("нет цикла"),
        };
        let head_state = self.state(head);
        // назад к началу прохода: `break` помнят, что изменилось с него
        self.held.undo(frame.at);
        self.held.unpin(frame.at);
        let breaks: Vec<&[(VarId, Option<Held>)]> =
            frame.breaks.iter().map(|b| b.as_slice()).collect();
        let after = if breaks.is_empty() {
            None
        } else {
            let merged = self.meet(&breaks);
            let common = self.common_surplus(&merged);
            let drops: Vec<Vec<ir::Stmt>> = frame
                .breaks
                .iter()
                .map(|b| {
                    self.surplus(b, &merged, &common)
                        .iter()
                        .map(|pl| ir::Stmt::Drop(self.ir_place(pl)))
                        .collect()
                })
                .collect();
            let mut k = 0;
            patch_breaks(&mut body, &frame.label, &drops, &mut k);
            self.apply(merged);
            Some(self.state(self.held.map()))
        };
        self.live = after.is_some();
        self.push(ir::Stmt::Loop {
            label: frame.label,
            head: head_state,
            body: ir::Block { stmts: body },
            after,
        });
        Ok(())
    }

    fn field_place(&self, fp: &FieldPath) -> R<PlaceRef> {
        let mut pl = match self.bind.get(fp.base) {
            Some(Bind::Var(v)) => self.var_place(*v),
            _ => return bug("перемещённое в цикле имя без переменной"),
        };
        for &k in &fp.fields {
            self.push_child(&mut pl, k)?;
        }
        Ok(pl)
    }

    /// `break` к циклу с номером кадра `k`: уходит то, что объявлено внутри, состояние
    /// запоминается для слияния после цикла.
    fn break_to(&mut self, k: usize) {
        let (depth, label) = match self.loops.get(k) {
            Some(f) => (f.depth, f.label.clone()),
            None => return,
        };
        self.leave_scopes(depth);
        if let Some(at) = self.loops.get(k).map(|f| f.at) {
            let gone = gone_from(&self.vars, depth, self.scopes.len());
            let changes = self.held.changes(at, gone);
            if let Some(f) = self.loops.get_mut(k) {
                f.breaks.push(changes);
            }
        }
        self.emit(ir::Stmt::Break(label));
        self.live = false;
    }

    fn leave(&mut self, id: LoopId, is_break: bool) -> R<()> {
        let Some(k) = self.loops.iter().rposition(|f| f.id == Some(id)) else {
            return bug("нет цикла для break или continue");
        };
        if is_break {
            self.break_to(k);
            return Ok(());
        }
        let (depth, label) = {
            let f = &self.loops[k];
            (f.depth, f.label.clone())
        };
        self.leave_scopes(depth);
        self.drop_to_head(k);
        self.emit(ir::Stmt::Continue(label));
        self.live = false;
        Ok(())
    }

    // ───────── выражения ─────────

    /// Значение выражения операндом; копия или перемещение места откладывается до инструкции.
    fn operand(&mut self, e: &Expr) -> R<Opnd> {
        match &e.kind {
            ExprKind::Int(n) => Ok(Opnd::Const(ir::Const::Int(*n))),
            ExprKind::Float(x) => Ok(Opnd::Const(ir::Const::Float(x.to_bits()))),
            ExprKind::Bool(b) => Ok(Opnd::Const(ir::Const::Bool(*b))),
            ExprKind::Char(c) => Ok(Opnd::Const(ir::Const::Char(*c))),
            ExprKind::Unit => Ok(Opnd::Const(ir::Const::Unit)),
            ExprKind::Place(place, u) => {
                let pl = self.place(place)?;
                Ok(use_of(*u, pl))
            }
            ExprKind::Part(base, steps, u) => {
                let o = self.operand(base)?;
                let t = self.in_temp(o, &base.ty)?;
                let mut pl = self.var_place(t);
                for step in steps {
                    match step {
                        Step::Field(k) => self.push_child(&mut pl, *k)?,
                        Step::Elem(i) => {
                            let index = self.index(i)?;
                            self.push_elem(&mut pl, index)?
                        }
                    }
                }
                Ok(use_of(*u, pl))
            }
            _ if is_flow(e) => {
                let t = self.temp(&e.ty);
                let ty = self.ir_ty(&e.ty);
                self.emit(ir::Stmt::Local {
                    name: self.vars[t].name.clone(),
                    ty,
                });
                let pl = self.var_place(t);
                self.fill(&pl, e)?;
                Ok(self.value_of(pl))
            }
            _ => {
                let val = self.rhs(e)?;
                if let Val::Use(o) = val {
                    return Ok(o);
                }
                let t = self.temp(&e.ty);
                self.define(t, val);
                Ok(self.value_of(self.var_place(t)))
            }
        }
    }

    /// Правая часть последней инструкции выражения; её операнды уже вычислены.
    fn rhs(&mut self, e: &Expr) -> R<Val> {
        match &e.kind {
            ExprKind::Unary(op, x) => {
                let ty = scalar(&x.ty)?;
                let o = self.operand(x)?;
                let op = match op {
                    UnOp::Neg => ir::Op::Neg,
                    UnOp::BitNot | UnOp::Not => ir::Op::Not,
                };
                Ok(Val::Op(op, ty, vec![o]))
            }
            ExprKind::Binary(first, rest) => {
                let ty = match rest.first().map(|r| r.0) {
                    Some(BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) => {
                        scalar(&first.ty)?
                    }
                    _ => scalar(&e.ty)?,
                };
                self.frames.push(Frame::default());
                let o = self.operand(first)?;
                self.push_opnd(o);
                for (k, (op, x)) in rest.iter().enumerate() {
                    let o = self.operand(x)?;
                    self.push_opnd(o);
                    if k + 1 < rest.len() {
                        let args = self.take_frame_tail(2)?;
                        let t = self.temp(&e.ty);
                        self.define(t, Val::Op(bin_op(*op), ty, args));
                        let tp = self.var_place(t);
                        self.push_opnd(Opnd::Copy(tp));
                    }
                }
                let args = self.pop_frame();
                match rest.last() {
                    Some((op, _)) => Ok(Val::Op(bin_op(*op), ty, args)),
                    None => match args.into_iter().next() {
                        Some(o) => Ok(Val::Use(o)),
                        None => bug("пустая цепочка операций"),
                    },
                }
            }
            ExprKind::Convert(to, x) => {
                let from = scalar(&x.ty)?;
                let o = self.operand(x)?;
                Ok(Val::Conv(from, *to, o))
            }
            ExprKind::Call(f, args) => {
                let name = self.p.funcs[*f].name.clone();
                let ops = self.call_args(args)?;
                Ok(Val::Call(name, ops))
            }
            ExprKind::Record(ty, fields) => {
                let decl = &self.p.types[*ty];
                let TypeKind::Struct(fs) = &decl.kind else {
                    return bug("запись не того вида");
                };
                let names: Vec<String> = fields.iter().map(|(k, _)| fs[*k].name.clone()).collect();
                let tyname = decl.name.clone();
                let values: Vec<&Expr> = fields.iter().map(|(_, v)| v).collect();
                let ops = self.operands(&values)?;
                Ok(Val::Make(
                    tyname,
                    None,
                    Some(names.into_iter().map(Some).zip(ops).collect()),
                ))
            }
            ExprKind::Variant(ty, k, value) => {
                let decl = &self.p.types[*ty];
                let TypeKind::Enum(vs) = &decl.kind else {
                    return bug("вариант не того вида");
                };
                let tyname = decl.name.clone();
                let variant = vs[*k].name.clone();
                let args = match value {
                    VariantValue::None => None,
                    VariantValue::One(x) => {
                        let ops = self.operands(&[&**x])?;
                        Some(ops.into_iter().map(|o| (None, o)).collect())
                    }
                    VariantValue::Fields(fields) => {
                        let Payload::Fields(fs) = &vs[*k].payload else {
                            return bug("поля варианта не того вида");
                        };
                        let names: Vec<String> =
                            fields.iter().map(|(j, _)| fs[*j].name.clone()).collect();
                        let values: Vec<&Expr> = fields.iter().map(|(_, v)| v).collect();
                        let ops = self.operands(&values)?;
                        Some(names.into_iter().map(Some).zip(ops).collect())
                    }
                };
                Ok(Val::Make(tyname, Some(variant), args))
            }
            ExprKind::Tuple(items) => {
                let values: Vec<&Expr> = items.iter().collect();
                Ok(Val::Tuple(self.operands(&values)?))
            }
            ExprKind::Array(items) => {
                let values: Vec<&Expr> = items.iter().collect();
                Ok(Val::Array(self.operands(&values)?))
            }
            _ => Ok(Val::Use(self.operand(e)?)),
        }
    }

    fn push_opnd(&mut self, o: Opnd) {
        if let Some(f) = self.frames.last_mut() {
            f.ops.push(o);
        }
    }

    fn take_frame_tail(&mut self, n: usize) -> R<Vec<Opnd>> {
        let Some(f) = self.frames.last_mut() else {
            return bug("нет списка операндов");
        };
        if f.ops.len() < n {
            return bug("мало операндов");
        }
        let at = f.ops.len() - n;
        f.settled = f.settled.min(at);
        Ok(f.ops.split_off(at))
    }

    /// Операнды по порядку записи.
    fn operands(&mut self, values: &[&Expr]) -> R<Vec<Opnd>> {
        self.frames.push(Frame::default());
        for v in values {
            let o = self.operand(v)?;
            self.push_opnd(o);
        }
        Ok(self.pop_frame())
    }

    /// Аргументы вызова по режимам параметров. Место, отданное как `mut`, дальше в вызове не
    /// читается (правило 6 проверщика), поэтому при `borrow mut` копии в том же вызове
    /// кладутся во временные до него. Перемещения перед последней такой копией кладутся туда
    /// же: иначе копия читала бы место раньше, чем его забирает аргумент левее, и порядок
    /// чтения разошёлся бы с исходником.
    fn call_args(&mut self, args: &[Arg]) -> R<Vec<Opnd>> {
        self.frames.push(Frame::default());
        for a in args {
            let o = self.arg(a)?;
            self.push_opnd(o);
        }
        let mut ops = self.pop_frame();
        if ops.iter().any(|o| matches!(o, Opnd::BorrowMut(_))) {
            let last = ops
                .iter()
                .rposition(|o| matches!(o, Opnd::Copy(pl) if !self.vars[pl.base].temp));
            for o in ops.iter_mut().take(last.map_or(0, |k| k + 1)) {
                let pl = match o {
                    Opnd::Copy(pl) | Opnd::Move(pl) if !self.vars[pl.base].temp => pl.clone(),
                    _ => continue,
                };
                let t = self.temp(&pl.ty);
                let moved = matches!(o, Opnd::Move(_));
                self.define(t, Val::Use(o.clone()));
                *o = if moved {
                    Opnd::Move(self.var_place(t))
                } else {
                    Opnd::Copy(self.var_place(t))
                };
            }
        }
        Ok(ops)
    }

    fn arg(&mut self, a: &Arg) -> R<Opnd> {
        match a.mode {
            Mode::Mut => match &a.value.kind {
                ExprKind::Place(place, _) => Ok(Opnd::BorrowMut(self.place(place)?)),
                _ => bug("аргумент mut — не место"),
            },
            Mode::Read if !self.simple(&a.value.ty) => match &a.value.kind {
                ExprKind::Place(place, _) => Ok(Opnd::Borrow(self.place(place)?)),
                _ => {
                    let o = self.operand(&a.value)?;
                    let pl = match o {
                        Opnd::Borrow(pl) => pl,
                        o => {
                            let t = self.in_temp(o, &a.value.ty)?;
                            self.var_place(t)
                        }
                    };
                    Ok(Opnd::Borrow(pl))
                }
            },
            _ => self.operand(&a.value),
        }
    }

    /// Значение выражения — в пустое место `dest`.
    fn fill(&mut self, dest: &PlaceRef, e: &Expr) -> R<()> {
        if self.p.is_never(&e.ty) {
            return self.effect(e);
        }
        match &e.kind {
            ExprKind::If(branches, otherwise) => {
                self.if_expr(branches, otherwise.as_ref(), Some(dest))
            }
            ExprKind::Match(m) => self.match_expr(m, Some(dest)),
            ExprKind::And(parts) => self.and_or(parts, true, dest),
            ExprKind::Or(parts) => self.and_or(parts, false, dest),
            _ => {
                let val = self.rhs(e)?;
                if self.live {
                    self.assign_val(dest, val);
                }
                Ok(())
            }
        }
    }

    /// `a and b and …` и `a or b or …`: следующая часть — только если она нужна (9.29).
    fn and_or(&mut self, parts: &[Expr], is_and: bool, dest: &PlaceRef) -> R<()> {
        let Some((first, rest)) = parts.split_first() else {
            return bug("пустая цепочка and/or");
        };
        let val = self.rhs(first)?;
        self.assign_val(dest, val);
        for part in rest {
            self.flush();
            let entry = self.mark();
            self.blocks.push(Vec::new());
            if is_and {
                let val = self.rhs(part)?;
                self.assign_val(dest, val);
            }
            let then = (self.blocks.pop().unwrap_or_default(), self.snap(&entry));
            self.restore(&entry);
            self.blocks.push(Vec::new());
            if !is_and {
                let val = self.rhs(part)?;
                self.assign_val(dest, val);
            }
            let otherwise = (self.blocks.pop().unwrap_or_default(), self.snap(&entry));
            let (mut blocks, after) = self.join(&entry, vec![then, otherwise]);
            let otherwise = blocks.pop().unwrap_or_default();
            let then = blocks.pop().unwrap_or_default();
            self.push(ir::Stmt::If {
                cond: self.ir_place(dest),
                then: ir::Block { stmts: then },
                otherwise: ir::Block { stmts: otherwise },
                after,
            });
        }
        Ok(())
    }

    fn if_expr(
        &mut self,
        branches: &[(Expr, Block)],
        otherwise: Option<&Block>,
        dest: Option<&PlaceRef>,
    ) -> R<()> {
        self.flush();
        // цепочка `else if` в исходнике плоская; вложенными `if` её глубина в IR росла бы с
        // длиной, а предел вложенности IR зависит от того, насколько перевод углубляет исходник
        if branches.len() > 2 {
            return self.if_chain(branches, otherwise, dest);
        }
        self.if_from(branches, 0, otherwise, dest)
    }

    /// Длинная цепочка `else if` — `loop`, который служит блоком: ветви подряд, каждая
    /// выходит из блока, а ложное условие ведёт к следующей (решение 10 `core-ir.md`).
    fn if_chain(
        &mut self,
        branches: &[(Expr, Block)],
        otherwise: Option<&Block>,
        dest: Option<&PlaceRef>,
    ) -> R<()> {
        let head = self.merge_point();
        let frame = self.block_frame();
        self.blocks.push(Vec::new());
        for (cond, block) in branches {
            if !self.live {
                break;
            }
            // временные условия — до конца проверки ветви
            self.push_scope();
            let c = self.cond_place(cond)?;
            self.flush();
            let entry = self.mark();
            self.blocks.push(Vec::new());
            self.block(block, dest)?;
            if self.live {
                self.break_to(frame);
            }
            let then = (self.blocks.pop().unwrap_or_default(), self.snap(&entry));
            self.restore(&entry);
            let (mut blocks, after) = self.join(&entry, vec![then, (Vec::new(), entry.same())]);
            let rest = blocks.pop().unwrap_or_default();
            let then = blocks.pop().unwrap_or_default();
            self.push(ir::Stmt::If {
                cond: c,
                then: ir::Block { stmts: then },
                otherwise: ir::Block { stmts: rest },
                after,
            });
            self.pop_scope();
        }
        if self.live {
            if let Some(o) = otherwise {
                self.block(o, dest)?;
            }
            if self.live {
                self.break_to(frame);
            }
        }
        let body = self.blocks.pop().unwrap_or_default();
        self.finish_loop(&head, body)
    }

    /// Кадр `loop`, который служит блоком: из него только выходят.
    fn block_frame(&mut self) -> usize {
        let label = self.label();
        self.loops.push(LoopFrame {
            label,
            depth: self.scopes.len(),
            head: None,
            at: self.held.pin(),
            breaks: Vec::new(),
            id: None,
        });
        self.loops.len() - 1
    }

    fn if_from(
        &mut self,
        branches: &[(Expr, Block)],
        k: usize,
        otherwise: Option<&Block>,
        dest: Option<&PlaceRef>,
    ) -> R<()> {
        let Some((cond, block)) = branches.get(k) else {
            return bug("нет ветви if");
        };
        let c = self.cond_place(cond)?;
        self.flush();
        let entry = self.mark();
        self.blocks.push(Vec::new());
        self.block(block, dest)?;
        let then = (self.blocks.pop().unwrap_or_default(), self.snap(&entry));
        self.restore(&entry);
        self.blocks.push(Vec::new());
        if k + 1 < branches.len() {
            self.if_from(branches, k + 1, otherwise, dest)?;
        } else if let Some(o) = otherwise {
            self.block(o, dest)?;
        }
        let other = (self.blocks.pop().unwrap_or_default(), self.snap(&entry));
        let (mut blocks, after) = self.join(&entry, vec![then, other]);
        let otherwise = blocks.pop().unwrap_or_default();
        let then = blocks.pop().unwrap_or_default();
        self.push(ir::Stmt::If {
            cond: c,
            then: ir::Block { stmts: then },
            otherwise: ir::Block { stmts: otherwise },
            after,
        });
        Ok(())
    }

    // ───────── match ─────────

    fn match_expr(&mut self, m: &Match, dest: Option<&PlaceRef>) -> R<()> {
        self.flush();
        let x = match &m.value.kind {
            ExprKind::Place(place, _) => self.place(place)?,
            _ => {
                let o = self.operand(&m.value)?;
                let t = self.in_temp(o, &m.value.ty)?;
                self.var_place(t)
            }
        };
        self.flush();
        // временное значение без слова сравнивается как `match take` (12.62), а `match take`
        // простого — копия (решение 32)
        let mode = if m.mode == Mode::Take && self.simple(&x.ty) {
            Mode::Read
        } else {
            m.mode
        };
        let Some(first) = m.cases.first() else {
            return match &m.otherwise {
                Some(o) => self.else_body(o, &x, mode, dest),
                None => self.absurd(&x),
            };
        };
        if first.guard.is_none() && first.patterns.first().is_some_and(irrefutable) {
            // подходит всё: ветвь одна, ветвления нет
            let mark = self.facts.len();
            return self.case_body(first, &first.patterns[0], &x, mode, dest, mark);
        }
        if self.flat(m) && !self.shares_nested(m, &x, mode)? {
            self.match_switch(m, &x, mode, dest)
        } else {
            self.match_seq(m, &x, mode, dest)
        }
    }

    /// Привязки ветви — не представления: тело можно дать альтернативам одно на всех. Имена
    /// и их типы у альтернатив одни (12.43), поэтому хватает первой.
    fn shareable(&self, case: &Case, x: &PlaceRef, mode: Mode) -> R<bool> {
        let Some(first) = case.patterns.first() else {
            return Ok(false);
        };
        let mut binds = Vec::new();
        self.bindings(first, x, &mut binds)?;
        Ok(binds.iter().all(|(_, pl)| match mode {
            Mode::Mut => false,
            Mode::Read => self.simple(&pl.ty),
            Mode::Take => true,
        }))
    }

    /// В одном `switch` альтернативы получают по копии тела. Копия тела, где есть свои
    /// альтернативы, множилась бы с каждым уровнем — такую ветвь переводят с общим телом,
    /// и `match` проверяется по порядку.
    fn shares_nested(&self, m: &Match, x: &PlaceRef, mode: Mode) -> R<bool> {
        for case in &m.cases {
            if case.patterns.len() > 1
                && block_has_alternatives(&case.body)
                && self.shareable(case, x, mode)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Без условий, и каждый образец — неопровержимый или метка с неопровержимыми частями:
    /// тогда это один `switch`.
    fn flat(&self, m: &Match) -> bool {
        m.cases.iter().all(|c| {
            c.guard.is_none()
                && c.patterns.iter().all(|p| match &p.kind {
                    PatternKind::Variant(_, _, subs) => subs.iter().all(irrefutable),
                    PatternKind::Int(_) | PatternKind::Char(_) | PatternKind::Bool(_) => true,
                    _ => irrefutable(p),
                })
        })
    }

    fn label_of(&self, p: &Pattern) -> R<Option<ir::CaseLabel>> {
        Ok(match &p.kind {
            PatternKind::Variant(ty, k, _) => match &self.p.types[*ty].kind {
                TypeKind::Enum(vs) => Some(ir::CaseLabel::Variant(vs[*k].name.clone())),
                TypeKind::Struct(_) => return bug("вариант у записи"),
            },
            PatternKind::Int(n) => Some(ir::CaseLabel::Value(ir::Const::Int(*n))),
            PatternKind::Char(c) => Some(ir::CaseLabel::Value(ir::Const::Char(*c))),
            PatternKind::Bool(b) => Some(ir::CaseLabel::Value(ir::Const::Bool(*b))),
            _ => None,
        })
    }

    fn match_switch(
        &mut self,
        m: &Match,
        x: &PlaceRef,
        mode: Mode,
        dest: Option<&PlaceRef>,
    ) -> R<()> {
        let entry = self.mark();
        let mut labels = Vec::new();
        let mut branches = Vec::new();
        let mut otherwise: Option<(Vec<ir::Stmt>, Snap)> = None;
        let on = self.ir_place(x);
        for case in &m.cases {
            for alt in &case.patterns {
                self.restore(&entry);
                self.blocks.push(Vec::new());
                let label = self.label_of(alt)?;
                let mark = self.facts.len();
                match &label {
                    Some(ir::CaseLabel::Variant(v)) if self.contradicts(&on, v) => {
                        self.push(ir::Stmt::Crash(UNREACHABLE.to_string()));
                        self.live = false;
                    }
                    _ => {
                        if let Some(ir::CaseLabel::Variant(v)) = &label {
                            self.facts.push(Fact {
                                place: on.clone(),
                                variant: v.clone(),
                                active: true,
                            });
                        }
                        self.case_body(case, alt, x, mode, dest, mark)?;
                        self.facts.truncate(mark);
                    }
                }
                let b = (self.blocks.pop().unwrap_or_default(), self.snap(&entry));
                match label {
                    Some(label) => {
                        labels.push(label);
                        branches.push(b);
                    }
                    None => otherwise = Some(b),
                }
            }
        }
        if let Some(o) = &m.otherwise {
            self.restore(&entry);
            self.blocks.push(Vec::new());
            self.else_body(o, x, mode, dest)?;
            otherwise = Some((self.blocks.pop().unwrap_or_default(), self.snap(&entry)));
        }
        // варианты без значений в исходнике не пишут, а switch покрывает все
        if otherwise.is_none() {
            if let Type::Named(id) = &x.ty {
                if let TypeKind::Enum(vs) = &self.p.types[*id].kind {
                    let covered: HashSet<&str> = labels
                        .iter()
                        .filter_map(|l| match l {
                            ir::CaseLabel::Variant(n) => Some(n.as_str()),
                            ir::CaseLabel::Value(_) => None,
                        })
                        .collect();
                    let missing: Vec<usize> = (0..vs.len())
                        .filter(|&k| !covered.contains(vs[k].name.as_str()))
                        .collect();
                    for k in missing {
                        self.restore(&entry);
                        self.blocks.push(Vec::new());
                        let part = self.uninhabited_part(x, k)?;
                        self.absurd(&part)?;
                        labels.push(ir::CaseLabel::Variant(vs[k].name.clone()));
                        branches.push((self.blocks.pop().unwrap_or_default(), self.snap(&entry)));
                    }
                }
            }
        }
        let has_else = otherwise.is_some();
        let mut all = branches;
        if let Some(o) = otherwise {
            all.push(o);
        }
        let (mut blocks, after) = self.join(&entry, all);
        let else_block = if has_else { blocks.pop() } else { None };
        let cases = labels
            .into_iter()
            .zip(blocks)
            .map(|(label, b)| ir::Case {
                label,
                body: ir::Block { stmts: b },
            })
            .collect();
        self.push(ir::Stmt::Switch {
            on: self.ir_place(x),
            cases,
            otherwise: else_block.map(|b| ir::Block { stmts: b }),
            after,
        });
        Ok(())
    }

    /// Часть варианта `k` без значений: по ней `switch` без веток доказывает, что сюда не дойти.
    fn uninhabited_part(&self, x: &PlaceRef, k: usize) -> R<PlaceRef> {
        let (step, ty) = self.uninhabited_step(&x.ty, k)?;
        Ok(self.step(x, step, ty))
    }

    /// Шаг к части без значений у варианта `k` перечисления типа `ty` и тип части.
    fn uninhabited_step(&self, ty: &Type, k: usize) -> R<(PStep, Type)> {
        let Type::Named(id) = ty else {
            return bug("вариант не у перечисления");
        };
        let TypeKind::Enum(vs) = &self.p.types[*id].kind else {
            return bug("вариант не у перечисления");
        };
        match &vs[k].payload {
            Payload::None => bug("у варианта без значения значения есть"),
            Payload::One(_) => self.variant_step(ty, k, 0),
            Payload::Fields(fs) => match fs.iter().position(|f| !self.p.has_values(&f.ty)) {
                Some(j) => self.variant_step(ty, k, j),
                None => bug("у варианта значения есть"),
            },
        }
    }

    /// Сюда не дойти: у значения в месте нет значений. Это доказывает `switch` без веток по
    /// перечислению без вариантов внутри.
    fn absurd(&mut self, pl: &PlaceRef) -> R<()> {
        let mut pl = pl.clone();
        self.absurd_in(&mut pl)
    }

    /// Обход идёт по одному месту: шаг добавляется перед частью и снимается после неё, и место
    /// из n шагов не строится заново на каждом. Спуск к единственной части без значений идёт
    /// циклом: цепочка типов длиной не ограничена, и стека на неё не хватило бы.
    fn absurd_in(&mut self, pl: &mut PlaceRef) -> R<()> {
        self.flush();
        enum Way {
            Never,
            Variants(Vec<String>),
            Part(PStep, Type),
        }
        let mut ups: Vec<Type> = Vec::new();
        let done = loop {
            let way = match &pl.ty {
                Type::Never => Way::Never,
                Type::Named(id) => match &self.p.types[*id].kind {
                    TypeKind::Enum(vs) => {
                        Way::Variants(vs.iter().map(|v| v.name.clone()).collect())
                    }
                    TypeKind::Struct(fields) => {
                        match fields.iter().position(|f| !self.p.has_values(&f.ty)) {
                            Some(k) => match self.child_step(&pl.ty, k) {
                                Ok((step, ty)) => Way::Part(step, ty),
                                Err(e) => break Err(e),
                            },
                            None => break bug("у записи значения есть"),
                        }
                    }
                },
                Type::Tuple(items) => match items.iter().position(|t| !self.p.has_values(t)) {
                    Some(k) => match self.child_step(&pl.ty, k) {
                        Ok((step, ty)) => Way::Part(step, ty),
                        Err(e) => break Err(e),
                    },
                    None => break bug("у кортежа значения есть"),
                },
                Type::Array(_, n) if *n > 0 => match self.elem_step(&pl.ty, ir::Index::Lit(0)) {
                    Ok((step, ty)) => Way::Part(step, ty),
                    Err(e) => break Err(e),
                },
                _ => break bug("у типа значения есть"),
            };
            match way {
                Way::Part(step, ty) => {
                    ups.push(std::mem::replace(&mut pl.ty, ty));
                    pl.steps.push(step);
                }
                Way::Never => {
                    self.push(ir::Stmt::Switch {
                        on: self.ir_place(pl),
                        cases: Vec::new(),
                        otherwise: None,
                        after: None,
                    });
                    break Ok(());
                }
                Way::Variants(names) => break self.absurd_variants(pl, names),
            }
        };
        while let Some(up) = ups.pop() {
            pl.steps.pop();
            pl.ty = up;
        }
        done?;
        self.live = false;
        Ok(())
    }

    /// `switch` по перечислению, у каждого варианта которого значений нет.
    fn absurd_variants(&mut self, pl: &mut PlaceRef, names: Vec<String>) -> R<()> {
        let mut cases = Vec::new();
        for (k, name) in names.into_iter().enumerate() {
            let (step, ty) = self.uninhabited_step(&pl.ty, k)?;
            self.blocks.push(Vec::new());
            self.absurd_at(pl, step, ty)?;
            cases.push(ir::Case {
                label: ir::CaseLabel::Variant(name),
                body: ir::Block {
                    stmts: self.blocks.pop().unwrap_or_default(),
                },
            });
        }
        self.push(ir::Stmt::Switch {
            on: self.ir_place(pl),
            cases,
            otherwise: None,
            after: None,
        });
        Ok(())
    }

    /// `absurd_in` у части места на шаг глубже; место возвращается к себе.
    fn absurd_at(&mut self, pl: &mut PlaceRef, step: PStep, ty: Type) -> R<()> {
        let up = std::mem::replace(&mut pl.ty, ty);
        pl.steps.push(step);
        let r = self.absurd_in(pl);
        pl.steps.pop();
        pl.ty = up;
        r
    }

    /// Ветвь `match` по одной альтернативе: привязки, тело и значение в `dest`.
    /// Ветвь `case` по одной альтернативе: привязки, тело и значение в `dest`. Факты с номера
    /// `mark` — варианты, проверенные для этой ветви.
    #[allow(clippy::too_many_arguments)]
    fn case_body(
        &mut self,
        case: &Case,
        alt: &Pattern,
        x: &PlaceRef,
        mode: Mode,
        dest: Option<&PlaceRef>,
        mark: usize,
    ) -> R<()> {
        let mut binds = Vec::new();
        self.bindings(alt, x, &mut binds)?;
        self.push_scope();
        let views = self.establish(&binds, x, mode, self.scopes.len() - 1)?;
        let saved = self.quiet_facts(mark, views);
        self.block(&case.body, dest)?;
        self.restore_facts(mark, saved);
        self.pop_scope();
        Ok(())
    }

    /// Вариант места известен иначе: ветка `case variant` по нему недостижима.
    fn contradicts(&self, place: &ir::Place, variant: &str) -> bool {
        self.facts
            .iter()
            .rev()
            .find(|f| f.active && f.place == *place)
            .is_some_and(|f| f.variant != variant)
    }

    /// Без представлений в теле ветви место могут переписать: её факты молчат до конца тела.
    fn quiet_facts(&mut self, mark: usize, views: bool) -> Vec<bool> {
        let saved: Vec<bool> = self.facts.iter().skip(mark).map(|f| f.active).collect();
        if !views {
            for f in self.facts.iter_mut().skip(mark) {
                f.active = false;
            }
        }
        saved
    }

    fn restore_facts(&mut self, mark: usize, saved: Vec<bool>) {
        for (f, a) in self.facts.iter_mut().skip(mark).zip(saved) {
            f.active = a;
        }
    }

    fn else_body(&mut self, b: &Block, x: &PlaceRef, mode: Mode, dest: Option<&PlaceRef>) -> R<()> {
        self.push_scope();
        // `match take` забирает сравниваемое целиком и в ветви else (решение 9)
        if mode == Mode::Take && self.owns(&self.held_at(x), &x.ty) {
            self.drop_place(x);
        }
        self.block(b, dest)?;
        self.pop_scope();
        Ok(())
    }

    fn bindings(&self, p: &Pattern, pl: &PlaceRef, out: &mut Vec<(LocalId, PlaceRef)>) -> R<()> {
        match &p.kind {
            PatternKind::Skip
            | PatternKind::Int(_)
            | PatternKind::Char(_)
            | PatternKind::Bool(_) => {}
            PatternKind::Bind(id) => out.push((*id, pl.clone())),
            PatternKind::Variant(_, k, subs) => {
                for (j, sub) in subs.iter().enumerate() {
                    let part = self.variant_part(pl, *k, j)?;
                    self.bindings(sub, &part, out)?;
                }
            }
            PatternKind::Tuple(subs) => {
                for (j, sub) in subs.iter().enumerate() {
                    let part = self.child(pl, j)?;
                    self.bindings(sub, &part, out)?;
                }
            }
        }
        Ok(())
    }

    /// Привязки по режиму (12.62, решение 16): у `match` без слова простое копируется, а
    /// непростое — представление; у `match mut` всё — представления; у `match take` части
    /// забираются, остаток уничтожается (решение 9). Итог — есть ли представления.
    /// Привязки по режиму: представления — именами мест, остальное — в переменные области
    /// `scope`.
    fn establish(
        &mut self,
        binds: &[(LocalId, PlaceRef)],
        x: &PlaceRef,
        mode: Mode,
        scope: usize,
    ) -> R<bool> {
        let take = mode == Mode::Take;
        let mut views = false;
        for (id, pl) in binds {
            let view = match mode {
                Mode::Mut => true,
                Mode::Read => !self.simple(&pl.ty),
                Mode::Take => false,
            };
            if view {
                self.bind[*id] = Bind::View(pl.clone());
                views = true;
                continue;
            }
            self.bind[*id] = Bind::None;
            let v = self.local_var(*id);
            self.held.remove(&v);
            self.enter(v, scope);
            let o = if take {
                self.value_of(pl.clone())
            } else {
                Opnd::Copy(pl.clone())
            };
            self.define(v, Val::Use(o));
        }
        // остаток уничтожается; забранное целиком привязкой уже пусто, а простые части и запись
        // без частей держать незачем
        if take && self.owns(&self.held_at(x), &x.ty) {
            self.drop_place(x);
        } else if take {
            self.set_held(x, Held::Empty);
        }
        Ok(views)
    }

    /// `match` с условиями или вложенными образцами: ветви проверяются по порядку, удачная
    /// выходит из `loop`, который служит блоком.
    fn match_seq(&mut self, m: &Match, x: &PlaceRef, mode: Mode, dest: Option<&PlaceRef>) -> R<()> {
        let head = self.merge_point();
        let frame = self.block_frame();
        self.blocks.push(Vec::new());
        'cases: for case in &m.cases {
            if case.patterns.len() > 1 && self.shareable(case, x, mode)? {
                if !self.live {
                    break;
                }
                self.shared_case(case, x, mode, dest, frame)?;
                continue;
            }
            for alt in &case.patterns {
                if !self.live {
                    break 'cases;
                }
                let a = Alt {
                    case,
                    alt,
                    x,
                    mode,
                    dest,
                    frame,
                    mark: self.facts.len(),
                    hit: Hit::Body,
                };
                self.alternative(&a)?;
                self.facts.truncate(a.mark);
            }
        }
        if self.live {
            match &m.otherwise {
                Some(o) => {
                    self.else_body(o, x, mode, dest)?;
                    if self.live {
                        self.break_to(frame);
                    }
                }
                None => {
                    // по полноте сюда не дойти, а IR этого не видит
                    self.emit(ir::Stmt::Crash(
                        "внутренняя ошибка перевода: ни одна ветвь match не подошла".to_string(),
                    ));
                    self.live = false;
                }
            }
        }
        let body = self.blocks.pop().unwrap_or_default();
        self.finish_loop(&head, body)
    }

    /// Ветвь из нескольких альтернатив с одним телом. Подошедшая альтернатива кладёт привязки в
    /// область ветви и выходит из внутреннего блока к телу; если не подошла ни одна — выход из
    /// внешнего блока к следующей ветви.
    fn shared_case(
        &mut self,
        case: &Case,
        x: &PlaceRef,
        mode: Mode,
        dest: Option<&PlaceRef>,
        frame: usize,
    ) -> R<()> {
        let skip_head = self.merge_point();
        let skip = self.block_frame();
        self.blocks.push(Vec::new());
        self.push_scope();
        let scope = self.scopes.len() - 1;
        let hit_head = self.merge_point();
        let to = self.block_frame();
        self.blocks.push(Vec::new());
        for alt in &case.patterns {
            if !self.live {
                break;
            }
            let a = Alt {
                case,
                alt,
                x,
                mode,
                dest,
                frame,
                mark: self.facts.len(),
                hit: Hit::Bind { scope, to },
            };
            self.alternative(&a)?;
            self.facts.truncate(a.mark);
        }
        if self.live {
            self.break_to(skip);
        }
        let body = self.blocks.pop().unwrap_or_default();
        self.finish_loop(&hit_head, body)?;
        if self.live {
            self.block(&case.body, dest)?;
            if self.live {
                self.break_to(frame);
            }
        }
        self.pop_scope();
        let body = self.blocks.pop().unwrap_or_default();
        self.finish_loop(&skip_head, body)
    }

    /// Альтернатива по порядку: проверки образца, условие ветви и то, что делает удача.
    fn alternative(&mut self, a: &Alt) -> R<()> {
        let mut checks = Vec::new();
        self.checks(a.alt, a.x, &mut checks)?;
        // вариант места уже известен иначе: альтернатива не подойдёт, и проверять её незачем
        let impossible = checks.iter().any(|c| match &c.label {
            ir::CaseLabel::Variant(v) => self.contradicts(&self.ir_place(&c.place), v),
            ir::CaseLabel::Value(_) => false,
        });
        if impossible {
            return Ok(());
        }
        if checks.len() < 2 {
            return self.with_checks(&checks, 0, a);
        }
        // проверки подряд в блоке альтернативы: неудача выходит из блока, а вариант, проверенный
        // `switch`, известен и после него (`ir-core.md`, «Известный вариант») — глубина IR не
        // растёт с шириной и глубиной образца
        let head = self.merge_point();
        let fail = self.block_frame();
        self.blocks.push(Vec::new());
        for c in &checks {
            self.check_or_leave(c, fail);
        }
        let mut binds = Vec::new();
        self.bindings(a.alt, a.x, &mut binds)?;
        if let Some(g) = &a.case.guard {
            for (id, pl) in &binds {
                self.bind[*id] = Bind::View(pl.clone());
            }
            self.push_scope();
            let gp = self.cond_place(g)?;
            self.flush();
            let entry = self.mark();
            self.blocks.push(Vec::new());
            self.break_to(fail);
            let miss = (self.blocks.pop().unwrap_or_default(), self.snap(&entry));
            let (mut blocks, after) = self.join(&entry, vec![(Vec::new(), entry.same()), miss]);
            let otherwise = blocks.pop().unwrap_or_default();
            let then = blocks.pop().unwrap_or_default();
            self.push(ir::Stmt::If {
                cond: gp,
                then: ir::Block { stmts: then },
                otherwise: ir::Block { stmts: otherwise },
                after,
            });
            self.pop_scope();
        }
        if self.live {
            self.seq_body(a, &binds)?;
        }
        let body = self.blocks.pop().unwrap_or_default();
        self.finish_loop(&head, body)
    }

    /// Проверка образца, неудача которой выходит из блока `fail`.
    fn check_or_leave(&mut self, c: &Check, fail: usize) {
        self.flush();
        let on = self.ir_place(&c.place);
        let entry = self.mark();
        let mut all = vec![(Vec::new(), entry.same())];
        if !c.complete {
            self.blocks.push(Vec::new());
            self.break_to(fail);
            all.push((self.blocks.pop().unwrap_or_default(), self.snap(&entry)));
        }
        let (mut blocks, after) = self.join(&entry, all);
        let otherwise = if c.complete { None } else { blocks.pop() };
        let hit = blocks.pop().unwrap_or_default();
        self.push(ir::Stmt::Switch {
            on: on.clone(),
            cases: vec![ir::Case {
                label: c.label.clone(),
                body: ir::Block { stmts: hit },
            }],
            otherwise: otherwise.map(|b| ir::Block { stmts: b }),
            after,
        });
        if let ir::CaseLabel::Variant(v) = &c.label {
            self.facts.push(Fact {
                place: on,
                variant: v.clone(),
                active: true,
            });
        }
    }

    fn checks(&self, p: &Pattern, pl: &PlaceRef, out: &mut Vec<Check>) -> R<()> {
        match &p.kind {
            PatternKind::Skip | PatternKind::Bind(_) => {}
            PatternKind::Int(_) | PatternKind::Char(_) | PatternKind::Bool(_) => {
                if let Some(label) = self.label_of(p)? {
                    out.push(Check {
                        place: pl.clone(),
                        label,
                        complete: false,
                    });
                }
            }
            PatternKind::Variant(ty, k, subs) => {
                let n = match &self.p.types[*ty].kind {
                    TypeKind::Enum(vs) => vs.len(),
                    TypeKind::Struct(_) => return bug("вариант у записи"),
                };
                if let Some(label) = self.label_of(p)? {
                    out.push(Check {
                        place: pl.clone(),
                        label,
                        complete: n == 1,
                    });
                }
                for (j, sub) in subs.iter().enumerate() {
                    let part = self.variant_part(pl, *k, j)?;
                    self.checks(sub, &part, out)?;
                }
            }
            PatternKind::Tuple(subs) => {
                for (j, sub) in subs.iter().enumerate() {
                    let part = self.child(pl, j)?;
                    self.checks(sub, &part, out)?;
                }
            }
        }
        Ok(())
    }

    /// Не больше одной проверки образца — вложенный `switch`; без совпадения проверка идёт
    /// дальше, к следующей альтернативе.
    fn with_checks(&mut self, checks: &[Check], k: usize, a: &Alt) -> R<()> {
        let Some(c) = checks.get(k) else {
            return self.seq_case(a);
        };
        self.flush();
        let entry = self.mark();
        let on = self.ir_place(&c.place);
        self.blocks.push(Vec::new());
        let n = self.facts.len();
        if let ir::CaseLabel::Variant(v) = &c.label {
            self.facts.push(Fact {
                place: on.clone(),
                variant: v.clone(),
                active: true,
            });
        }
        self.with_checks(checks, k + 1, a)?;
        self.facts.truncate(n);
        let hit = (self.blocks.pop().unwrap_or_default(), self.snap(&entry));
        let mut all = vec![hit];
        if !c.complete {
            all.push((Vec::new(), entry.same()));
        }
        let (mut blocks, after) = self.join(&entry, all);
        let otherwise = if c.complete { None } else { blocks.pop() };
        let hit = blocks.pop().unwrap_or_default();
        self.push(ir::Stmt::Switch {
            on,
            cases: vec![ir::Case {
                label: c.label.clone(),
                body: ir::Block { stmts: hit },
            }],
            otherwise: otherwise.map(|b| ir::Block { stmts: b }),
            after,
        });
        Ok(())
    }

    /// Образец подошёл: условие с привязками-представлениями, затем привязки по режиму и тело.
    /// Условие сравниваемое не меняет (решение 15), поэтому факты альтернативы в нём верны.
    fn seq_case(&mut self, a: &Alt) -> R<()> {
        let mut binds = Vec::new();
        self.bindings(a.alt, a.x, &mut binds)?;
        let Some(g) = &a.case.guard else {
            return self.seq_body(a, &binds);
        };
        for (id, pl) in &binds {
            self.bind[*id] = Bind::View(pl.clone());
        }
        // имена и временные условия
        self.push_scope();
        let gp = self.cond_place(g)?;
        self.flush();
        let entry = self.mark();
        self.blocks.push(Vec::new());
        self.seq_body(a, &binds)?;
        let hit = (self.blocks.pop().unwrap_or_default(), self.snap(&entry));
        let (mut blocks, after) = self.join(&entry, vec![hit, (Vec::new(), entry.same())]);
        let otherwise = blocks.pop().unwrap_or_default();
        let hit = blocks.pop().unwrap_or_default();
        self.push(ir::Stmt::If {
            cond: gp,
            then: ir::Block { stmts: hit },
            otherwise: ir::Block { stmts: otherwise },
            after,
        });
        self.pop_scope();
        Ok(())
    }

    /// Удача альтернативы: привязки и тело ветви с выходом из блока `match` или, у общего тела,
    /// только привязки с выходом к нему.
    fn seq_body(&mut self, a: &Alt, binds: &[(LocalId, PlaceRef)]) -> R<()> {
        if let Hit::Bind { scope, to } = a.hit {
            self.establish(binds, a.x, a.mode, scope)?;
            self.break_to(to);
            return Ok(());
        }
        self.push_scope();
        let views = self.establish(binds, a.x, a.mode, self.scopes.len() - 1)?;
        let saved = self.quiet_facts(a.mark, views);
        self.block(&a.case.body, a.dest)?;
        self.restore_facts(a.mark, saved);
        self.pop_scope();
        if self.live {
            self.break_to(a.frame);
        }
        Ok(())
    }
}

/// Ушли ли имена областей с номера `depth` из `len` открытых: те, что заведены в них
/// последними. После `break`, `continue` и `return` их нет, хотя они и не забыты.
fn gone_from(vars: &[Var], depth: usize, len: usize) -> impl Fn(VarId) -> bool + '_ {
    move |v| matches!(vars[v].at, Some(at) if at.0 >= depth && at.0 < len)
}

/// Меняет держание по пути из номеров частей; `counts` — сколько частей у каждого уровня пути.
fn set_in(h: &mut Held, path: &[usize], counts: &[usize], new: Held) {
    let Some((&k, rest)) = path.split_first() else {
        *h = new;
        return;
    };
    let n = counts.first().copied().unwrap_or(0);
    if !matches!(h, Held::Parts(_)) {
        let fill = h.clone();
        *h = Held::Parts(vec![fill; n]);
    }
    if let Held::Parts(cs) = h {
        if let Some(c) = cs.get_mut(k) {
            set_in(c, rest, &counts[1.min(counts.len())..], new);
        }
        if cs.iter().all(|c| *c == Held::Full) {
            *h = Held::Full;
        }
    }
}

/// Вставляет уничтожения перед каждым `break` к метке, в порядке записи.
fn patch_breaks(stmts: &mut Vec<ir::Stmt>, label: &str, drops: &[Vec<ir::Stmt>], k: &mut usize) {
    let mut i = 0;
    while i < stmts.len() {
        match &mut stmts[i] {
            ir::Stmt::Break(l) if l == label => {
                if let Some(d) = drops.get(*k) {
                    let n = d.len();
                    for (j, s) in d.iter().enumerate() {
                        stmts.insert(i + j, s.clone());
                    }
                    i += n;
                }
                *k += 1;
            }
            ir::Stmt::If {
                then, otherwise, ..
            } => {
                patch_breaks(&mut then.stmts, label, drops, k);
                patch_breaks(&mut otherwise.stmts, label, drops, k);
            }
            ir::Stmt::Switch {
                cases, otherwise, ..
            } => {
                for c in cases.iter_mut() {
                    patch_breaks(&mut c.body.stmts, label, drops, k);
                }
                if let Some(o) = otherwise {
                    patch_breaks(&mut o.stmts, label, drops, k);
                }
            }
            ir::Stmt::Loop { body, .. } => patch_breaks(&mut body.stmts, label, drops, k),
            _ => {}
        }
        i += 1;
    }
}

/// Есть ли внутри блока ветвь `match` из нескольких альтернатив — в телах, условиях,
/// операндах и номерах элементов.
fn block_has_alternatives(b: &Block) -> bool {
    b.stmts.iter().any(stmt_has_alternatives)
        || b.value.as_deref().is_some_and(expr_has_alternatives)
}

fn stmt_has_alternatives(s: &Stmt) -> bool {
    match &s.kind {
        StmtKind::Let(_, e) | StmtKind::LetTuple(_, e) | StmtKind::Expr(e) => {
            expr_has_alternatives(e)
        }
        StmtKind::Assign(place, _, e) => place_has_alternatives(place) || expr_has_alternatives(e),
        StmtKind::While(_, c, body) => expr_has_alternatives(c) || block_has_alternatives(body),
        StmtKind::Loop(_, body) => block_has_alternatives(body),
        StmtKind::Return(e) => e.as_ref().is_some_and(expr_has_alternatives),
        StmtKind::Break(_) | StmtKind::Continue(_) => false,
        StmtKind::Assert(e, _) => expr_has_alternatives(e),
    }
}

fn steps_have_alternatives(steps: &[Step]) -> bool {
    steps.iter().any(|s| match s {
        Step::Elem(i) => expr_has_alternatives(i),
        Step::Field(_) => false,
    })
}

fn place_has_alternatives(p: &Place) -> bool {
    steps_have_alternatives(&p.path)
}

fn expr_has_alternatives(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Char(_)
        | ExprKind::Unit => false,
        ExprKind::Place(p, _) => place_has_alternatives(p),
        ExprKind::Part(base, steps, _) => {
            expr_has_alternatives(base) || steps_have_alternatives(steps)
        }
        ExprKind::Unary(_, x) | ExprKind::Convert(_, x) => expr_has_alternatives(x),
        ExprKind::Binary(first, rest) => {
            expr_has_alternatives(first) || rest.iter().any(|(_, x)| expr_has_alternatives(x))
        }
        ExprKind::And(xs) | ExprKind::Or(xs) | ExprKind::Tuple(xs) | ExprKind::Array(xs) => {
            xs.iter().any(expr_has_alternatives)
        }
        ExprKind::Call(_, args) => args.iter().any(|a| expr_has_alternatives(&a.value)),
        ExprKind::Record(_, fields) => fields.iter().any(|(_, v)| expr_has_alternatives(v)),
        ExprKind::Variant(_, _, value) => match value {
            VariantValue::None => false,
            VariantValue::One(x) => expr_has_alternatives(x),
            VariantValue::Fields(fs) => fs.iter().any(|(_, v)| expr_has_alternatives(v)),
        },
        ExprKind::If(branches, otherwise) => {
            branches
                .iter()
                .any(|(c, b)| expr_has_alternatives(c) || block_has_alternatives(b))
                || otherwise.as_ref().is_some_and(block_has_alternatives)
        }
        ExprKind::Match(m) => {
            expr_has_alternatives(&m.value)
                || m.otherwise.as_ref().is_some_and(block_has_alternatives)
                || m.cases.iter().any(|c| {
                    c.patterns.len() > 1
                        || c.guard.as_ref().is_some_and(expr_has_alternatives)
                        || block_has_alternatives(&c.body)
                })
        }
    }
}

fn irrefutable(p: &Pattern) -> bool {
    match &p.kind {
        PatternKind::Skip | PatternKind::Bind(_) => true,
        PatternKind::Tuple(subs) => subs.iter().all(irrefutable),
        _ => false,
    }
}

/// Выражение со своими ветвями: значение кладётся в место ветвями.
fn is_flow(e: &Expr) -> bool {
    matches!(
        e.kind,
        ExprKind::If(..) | ExprKind::Match(..) | ExprKind::And(..) | ExprKind::Or(..)
    )
}

fn use_of(u: Use, pl: PlaceRef) -> Opnd {
    match u {
        Use::Copy => Opnd::Copy(pl),
        Use::Move => Opnd::Move(pl),
        Use::Borrow => Opnd::Borrow(pl),
        Use::BorrowMut => Opnd::BorrowMut(pl),
    }
}

fn scalar(t: &Type) -> R<Scalar> {
    match t {
        Type::Scalar(s) => Ok(*s),
        _ => bug("операция не над числом"),
    }
}

fn bin_op(op: BinOp) -> ir::Op {
    match op {
        BinOp::Add => ir::Op::Add,
        BinOp::Sub => ir::Op::Sub,
        BinOp::Mul => ir::Op::Mul,
        BinOp::Div => ir::Op::Div,
        BinOp::Rem => ir::Op::Rem,
        BinOp::BitAnd => ir::Op::And,
        BinOp::BitOr => ir::Op::Or,
        BinOp::BitXor => ir::Op::Xor,
        BinOp::Shl => ir::Op::Shl,
        BinOp::Shr => ir::Op::Shr,
        BinOp::Eq => ir::Op::Eq,
        BinOp::Ne => ir::Op::Ne,
        BinOp::Lt => ir::Op::Lt,
        BinOp::Le => ir::Op::Le,
        BinOp::Gt => ir::Op::Gt,
        BinOp::Ge => ir::Op::Ge,
    }
}
