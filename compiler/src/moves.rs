//! Владение в проверенном дереве (`spec/core-check.md`, раздел 5): перемещения и копии,
//! частичные перемещения, ветви и циклы, что можно делать с каким местом, один вызов,
//! представления из `match` и условия ветвей.
//!
//! Тело проходится в порядке вычисления (9.27–9.29), и для каждого имени известно, что оно
//! держит: значение целиком, ничего — оно перемещено — или запись, из которой перемещены поля.
//! После ветвей состояния сливаются: место перемещено, если оно перемещено хоть в одной ветви,
//! которая доходит до слияния. Начало цикла — вход, слитый с концом тела и с `continue`; тело
//! проходится, пока это состояние не перестанет меняться, и только затем — с сообщением ошибок.
//! Пока состояние ищется, перемещение с нарушением не выполняется, а запись выполняется: так
//! нарушение не оставляет после себя перемещённых мест, и первой называется сама причина, а не
//! её след в следующем проходе. Каждое новое состояние в начале цикла вбирает прежнее, поэтому
//! поиск кончается.
//!
//! Цикл помнит, что пришло в его начало по обратной дуге, и следующий раз начинает с этого:
//! вложенный цикл не ищет своё состояние заново на каждом проходе внешнего.
//!
//! Попутно у каждого использования места и части временного значения ставится, что с ним
//! делается: копия, перемещение или заимствование (`core::Use`). Это читает перевод в IR.
//!
//! Для сверки с проверщиком IR тело можно пройти без остановки (`check_lenient`): нарушения
//! ведут себя как при поиске состояния цикла, первое запоминается, разметка стоит во всём теле.
//!
//! Рекурсия идёт по вложенности дерева, и её ограничивает предел вложенности разборщика.
//! Длину пути из полей разборщик не ограничивает (`spec/grammar.md`, раздел 3), поэтому путь,
//! слияние и сравнение состояний обходятся без рекурсии, а уничтожение спускается рекурсией
//! только внутри одного дерева номеров: стек не растёт с длиной пути.

use std::collections::HashMap;
use std::rc::Rc;

use crate::check::CheckError;
use crate::core::{
    Arg, Block, Body, Expr, ExprKind, FieldPath, FuncId, Local, LocalId, LocalKind, LoopId, Match,
    Pattern, PatternKind, Place, Program, Step, Stmt, StmtKind, TuplePattern, Type, TypeKind, Use,
    VariantValue,
};
use crate::ir::Mode;

type R<T> = Result<T, CheckError>;

/// Проверяет владение в теле и ставит у использований мест, что с ними делается.
pub fn check(p: &Program, body: &mut Body) -> R<()> {
    walk(p, body, false).map(|_| ())
}

/// То же, но без остановки на нарушениях: тело проходится целиком, как при поиске состояния
/// цикла, — перемещение с нарушением не выполняется, — и отдаётся первое нарушение. Разметка
/// использований стоит во всём теле. Только для сверки с проверщиком IR
/// (`check::check_lenient`): тело с нарушением не исполняют.
pub fn check_lenient(p: &Program, body: &mut Body) -> Option<CheckError> {
    walk(p, body, true).unwrap_or_else(Some)
}

fn walk(p: &Program, body: &mut Body, lenient: bool) -> R<Option<CheckError>> {
    let Body {
        locals,
        block,
        loops,
    } = body;
    let mut w = Walker::new(p, locals);
    w.lenient = lenient;
    w.block(block)?;
    // что тело каждого цикла может оставить пустым к следующему проходу — для перевода в IR
    for (id, emptied) in w.emptied {
        if let Some(info) = loops.get_mut(id) {
            info.emptied = emptied;
        }
    }
    Ok(w.first)
}

// ───────── состояние ─────────

/// Что держит имя или его поле.
#[derive(Debug, Clone)]
enum Node {
    /// Значение целиком.
    Full,
    /// Ничего: значение перемещено.
    Moved(Moved),
    /// Запись, из которой перемещена часть полей: состояния полей по номерам. Поля, которых
    /// здесь нет, целые, и хотя бы одно поле здесь есть.
    Parts(Map),
}

/// Где место перемещено.
#[derive(Debug, Clone, Copy)]
struct Moved {
    line: u32,
    /// Цикл, в начале прохода которого место пусто только потому, что его переместил прошлый
    /// проход. Сообщение говорит о прошлом проходе, только пока обход внутри этого цикла.
    pass: Option<LoopId>,
}

const FULL: Node = Node::Full;

#[derive(Debug, Clone)]
struct State {
    /// Точка достижима.
    live: bool,
    /// Имена, из которых перемещено всё или часть. Остальные держат значение целиком.
    moved: Map,
}

impl State {
    fn live() -> State {
        State {
            live: true,
            moved: Map::default(),
        }
    }

    fn dead() -> State {
        State {
            live: false,
            moved: Map::default(),
        }
    }

    fn node(&self, id: LocalId) -> &Node {
        self.moved.get(id)
    }
}

/// Разрядов номера на уровень дерева `Map`.
const BITS: u32 = 4;
/// Ветвей у узла дерева `Map`.
const FAN: usize = 1 << BITS;

#[derive(Debug)]
enum Trie {
    /// Состояние по одному номеру; `Node::Full` не хранится.
    Leaf(Node),
    /// Ветви по очередному разряду номера, от старшего, и сколько номеров ниже пусто.
    Inner([Option<Rc<Trie>>; FAN], usize),
}

/// Сколько номеров поддерева пусто: перемещено целиком или, у записи, пусто каждое поле
/// (решение 33) — в IR после слияния у такой записи не остаётся названных частей.
fn empty_in(t: &Option<Rc<Trie>>) -> usize {
    match t.as_deref() {
        Some(Trie::Leaf(Node::Moved(_))) => 1,
        Some(Trie::Leaf(Node::Parts(fields))) => usize::from(fields.all_empty()),
        Some(Trie::Inner(_, n)) => *n,
        _ => 0,
    }
}

/// Узел из ветвей: счёт пустого складывается из ветвей.
fn inner(children: [Option<Rc<Trie>>; FAN]) -> Rc<Trie> {
    let n = children.iter().map(empty_in).sum();
    Rc::new(Trie::Inner(children, n))
}

impl Trie {
    /// Отдаёт в `out` поддеревья, которые уничтожатся вместе с этим узлом и у которых самих есть
    /// поддеревья: их уничтожают без рекурсии. Общие поддеревья только теряют одну ссылку.
    fn take_children(&mut self, out: &mut Vec<Rc<Trie>>) {
        let last = |t: &Rc<Trie>| {
            Rc::strong_count(t) == 1 && !matches!(&**t, Trie::Leaf(Node::Full | Node::Moved(_)))
        };
        match self {
            Trie::Inner(children, _) => {
                for child in children.iter_mut() {
                    if child.as_ref().is_some_and(last) {
                        out.extend(child.take());
                    }
                }
            }
            Trie::Leaf(Node::Parts(fields)) => {
                if fields.root.as_ref().is_some_and(last) {
                    out.extend(fields.root.take());
                }
            }
            Trie::Leaf(_) => {}
        }
    }
}

/// Уничтожение без рекурсии по полям: у состояния записи с длинным путём из полей дерево
/// глубокое. Узлы одного дерева уничтожаются как обычно — уровней в нём не больше, чем разрядов
/// в номере, — а дерево полей записи, которое уходит вместе с ней, разбирается в цикле.
impl Drop for Trie {
    fn drop(&mut self) {
        let Trie::Leaf(Node::Parts(fields)) = self else {
            return;
        };
        let Some(root) = fields.root.take() else {
            return;
        };
        if Rc::strong_count(&root) > 1 {
            return;
        }
        let mut stack = vec![root];
        while let Some(t) = stack.pop() {
            if let Ok(mut t) = Rc::try_unwrap(t) {
                t.take_children(&mut stack);
            }
        }
    }
}

/// Состояния по номерам — имён в теле или полей записи, — постоянное дерево по разрядам номера.
/// Копия — одна ссылка, изменение копирует путь к номеру, а слияние обходит только те части,
/// которыми два дерева различаются: общие поддеревья у них одни и те же. Так ветвление стоит
/// столько, сколько в ветвях изменилось, а не сколько имён или полей перемещено.
#[derive(Debug, Clone, Default)]
struct Map {
    /// Разрядов в номере: дерево покрывает номера меньше `FAN^depth`.
    depth: u32,
    root: Option<Rc<Trie>>,
    /// Сколько полей у записи, чьи поля здесь; у дерева имён — 0.
    fields: usize,
}

impl Map {
    fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    fn get(&self, id: usize) -> &Node {
        if id >> (self.depth * BITS) != 0 {
            return &FULL;
        }
        let mut t = match &self.root {
            Some(t) => t,
            None => return &FULL,
        };
        for level in (0..self.depth).rev() {
            let digit = (id >> (level * BITS)) & (FAN - 1);
            t = match &**t {
                Trie::Inner(children, _) => match &children[digit] {
                    Some(c) => c,
                    None => return &FULL,
                },
                Trie::Leaf(_) => return &FULL,
            };
        }
        match &**t {
            Trie::Leaf(node) => node,
            Trie::Inner(..) => &FULL,
        }
    }

    /// Пусто каждое поле записи (решение 33).
    fn all_empty(&self) -> bool {
        self.fields > 0 && empty_in(&self.root) == self.fields
    }

    /// Наименьший номер с состоянием и это состояние.
    fn first(&self) -> Option<(usize, &Node)> {
        let mut t = self.root.as_ref()?;
        let mut id = 0;
        for _ in 0..self.depth {
            let Trie::Inner(children, _) = &**t else {
                return None;
            };
            let (digit, child) = children
                .iter()
                .enumerate()
                .find_map(|(d, c)| c.as_ref().map(|c| (d, c)))?;
            id = (id << BITS) | digit;
            t = child;
        }
        match &**t {
            Trie::Leaf(node) => Some((id, node)),
            Trie::Inner(..) => None,
        }
    }

    /// Дерево покрывает номера меньше `FAN^depth`; прежние номера уходят в ветвь 0.
    fn grow(&mut self, depth: u32) {
        while self.depth < depth {
            if let Some(root) = self.root.take() {
                let mut children: [Option<Rc<Trie>>; FAN] = Default::default();
                children[0] = Some(root);
                self.root = Some(inner(children));
            }
            self.depth += 1;
        }
    }

    fn set(&mut self, id: usize, node: Node) {
        let full = matches!(node, Node::Full);
        if full && matches!(self.get(id), Node::Full) {
            return;
        }
        let mut need = self.depth.max(1);
        while id >> (need * BITS) != 0 {
            need += 1;
        }
        self.grow(need);
        self.root = put(self.root.as_ref(), id, self.depth, node);
    }

    fn remove(&mut self, id: usize) {
        self.set(id, Node::Full);
    }
}

fn put(t: Option<&Rc<Trie>>, id: usize, level: u32, node: Node) -> Option<Rc<Trie>> {
    if level == 0 {
        return match node {
            Node::Full => None,
            node => Some(Rc::new(Trie::Leaf(node))),
        };
    }
    let digit = (id >> ((level - 1) * BITS)) & (FAN - 1);
    let mut children: [Option<Rc<Trie>>; FAN] = match t.map(|t| &**t) {
        Some(Trie::Inner(c, _)) => c.clone(),
        _ => Default::default(),
    };
    children[digit] = put(children[digit].as_ref(), id, level - 1, node);
    if children.iter().all(Option::is_none) {
        None
    } else {
        Some(inner(children))
    }
}

/// Деревья одной глубины: меньшее дорастает до большего.
fn aligned(a: &Map, b: &Map) -> (Map, Map) {
    let depth = a.depth.max(b.depth);
    let (mut a, mut b) = (a.clone(), b.clone());
    a.grow(depth);
    b.grow(depth);
    (a, b)
}

/// Как сливаются состояния.
#[derive(Debug, Clone, Copy)]
enum Join {
    /// Двух путей: перемещённое хоть на одном — перемещено.
    Paths,
    /// В начале цикла: слева вход, справа то, что пришло по обратной дуге. Место, пустое только
    /// из-за обратной дуги, перемещено в прошлом проходе этого цикла.
    Head(LoopId),
}

/// Отложенная работа слияния. Слияние идёт без рекурсии: у состояния записи с длинным путём из
/// полей дерево глубокое.
enum Task {
    /// Слить два поддерева одной глубины и положить итог в стек итогов.
    Join(Option<Rc<Trie>>, Rc<Trie>),
    /// Собрать верхний узел из стека узлов: отмеченные в нём ветви берутся из стека итогов.
    Inner,
    /// Собрать состояние записи из итога с вершины стека — дерева полей глубины `depth` у записи
    /// с `fields` полями.
    Parts(u32, usize),
}

/// Узел, который собирается: ветви, известные сразу, и отметки ветвей, чьи итоги ещё считаются.
struct Building {
    children: [Option<Rc<Trie>>; FAN],
    wait: u32,
}

/// Итог слияния двух поддеревьев одной глубины, если он известен без обхода, а иначе — работа.
fn known(p: Option<&Rc<Trie>>, q: Option<&Rc<Trie>>, how: Join) -> Result<Option<Rc<Trie>>, Task> {
    match (p, q) {
        // номер только слева держит то же, что держал
        (x, None) => Ok(x.cloned()),
        // одно и то же поддерево сливается само с собой в себя
        (Some(x), Some(y)) if Rc::ptr_eq(x, y) => Ok(Some(x.clone())),
        // номер только справа после ветвей держит то же, а в начале цикла его места помечаются
        // прошлым проходом
        (None, Some(y)) if matches!(how, Join::Paths) => Ok(Some(y.clone())),
        (x, Some(y)) => Err(Task::Join(x.cloned(), y.clone())),
    }
}

fn parts_leaf(depth: u32, fields: usize, root: Option<Rc<Trie>>) -> Option<Rc<Trie>> {
    root.map(|root| {
        Rc::new(Trie::Leaf(Node::Parts(Map {
            depth,
            root: Some(root),
            fields,
        })))
    })
}

/// Слияние обходит только те части, которыми деревья различаются.
fn join_maps(a: &Map, b: &Map, how: Join) -> Map {
    let (x, y) = aligned(a, b);
    let mut tasks = match known(x.root.as_ref(), y.root.as_ref(), how) {
        Ok(root) => {
            return Map {
                depth: x.depth,
                root,
                fields: x.fields,
            }
        }
        Err(task) => {
            let mut tasks = Vec::with_capacity(2 * FAN);
            tasks.push(task);
            tasks
        }
    };
    let mut nodes: Vec<Building> = Vec::with_capacity(4);
    let mut done: Vec<Option<Rc<Trie>>> = Vec::with_capacity(2 * FAN);
    while let Some(task) = tasks.pop() {
        match task {
            Task::Join(p, q) => join_step(p, q, how, &mut tasks, &mut nodes, &mut done),
            Task::Inner => {
                if let Some(mut node) = nodes.pop() {
                    for k in (0..FAN).rev() {
                        if node.wait & (1 << k) != 0 {
                            node.children[k] = done.pop().flatten();
                        }
                    }
                    done.push(Some(inner(node.children)));
                }
            }
            Task::Parts(depth, fields) => {
                let root = done.pop().flatten();
                done.push(parts_leaf(depth, fields, root));
            }
        }
    }
    Map {
        depth: x.depth,
        root: done.pop().flatten(),
        fields: x.fields,
    }
}

fn join_step(
    p: Option<Rc<Trie>>,
    q: Rc<Trie>,
    how: Join,
    tasks: &mut Vec<Task>,
    nodes: &mut Vec<Building>,
    done: &mut Vec<Option<Rc<Trie>>>,
) {
    let (a, b) = match (p.as_deref(), &*q) {
        (Some(Trie::Leaf(a)), Trie::Leaf(b)) => return join_node(a, b, how, tasks, done),
        (None, Trie::Leaf(b)) => return join_node(&FULL, b, how, tasks, done),
        (Some(Trie::Inner(a, _)), Trie::Inner(b, _)) => (Some(a), b),
        (None, Trie::Inner(b, _)) => (None, b),
        // у деревьев одной глубины листья на одном уровне
        _ => return done.push(p.clone()),
    };
    // узел собирается после своих ветвей: его задача ложится под их задачи
    tasks.push(Task::Inner);
    let mut children: [Option<Rc<Trie>>; FAN] = Default::default();
    let mut wait = 0;
    for k in (0..FAN).rev() {
        match known(a.and_then(|a| a[k].as_ref()), b[k].as_ref(), how) {
            Ok(r) => children[k] = r,
            Err(task) => {
                wait |= 1 << k;
                tasks.push(task);
            }
        }
    }
    nodes.push(Building { children, wait });
}

fn join_node(
    a: &Node,
    b: &Node,
    how: Join,
    tasks: &mut Vec<Task>,
    done: &mut Vec<Option<Rc<Trie>>>,
) {
    let node = match (how, a, b) {
        (Join::Paths, Node::Moved(m), _) | (Join::Paths, _, Node::Moved(m)) => Node::Moved(*m),
        // место пусто и на входе — от прошлого прохода внешнего цикла, — и после тела этого
        // цикла, которое само его переместило: ближе причина в этом цикле
        (Join::Head(id), Node::Moved(e), Node::Moved(m))
            if e.pass.is_some() && m.pass.is_none() =>
        {
            Node::Moved(Moved {
                line: m.line,
                pass: Some(id),
            })
        }
        (Join::Head(_), Node::Moved(m), _) => Node::Moved(*m),
        (Join::Head(id), _, Node::Moved(m)) => Node::Moved(Moved {
            line: m.line,
            pass: Some(id),
        }),
        (_, Node::Full, Node::Full) => Node::Full,
        (_, Node::Parts(xs), Node::Full) | (Join::Paths, Node::Full, Node::Parts(xs)) => {
            Node::Parts(xs.clone())
        }
        (Join::Head(_), Node::Full, Node::Parts(ys)) => {
            return descend(None, ys, how, tasks, done);
        }
        (_, Node::Parts(xs), Node::Parts(ys)) => {
            let (xs, ys) = aligned(xs, ys);
            return descend(Some(&xs), &ys, how, tasks, done);
        }
    };
    done.push(Some(Rc::new(Trie::Leaf(node))));
}

/// Слияние деревьев полей одной глубины в состояние записи.
fn descend(
    xs: Option<&Map>,
    ys: &Map,
    how: Join,
    tasks: &mut Vec<Task>,
    done: &mut Vec<Option<Rc<Trie>>>,
) {
    match known(xs.and_then(|xs| xs.root.as_ref()), ys.root.as_ref(), how) {
        Ok(root) => done.push(parts_leaf(ys.depth, ys.fields, root)),
        Err(task) => {
            tasks.push(Task::Parts(ys.depth, ys.fields));
            tasks.push(task);
        }
    }
}

/// Слияние двух путей: перемещённое хоть на одном — перемещено.
fn merge(a: &State, b: &State) -> State {
    if !a.live {
        return b.clone();
    }
    if !b.live {
        return a.clone();
    }
    State {
        live: true,
        moved: join_maps(&a.moved, &b.moved, Join::Paths),
    }
}

fn merge_all(states: &[State]) -> State {
    states.iter().fold(State::dead(), |acc, s| merge(&acc, s))
}

/// Начало цикла `id`: вход, слитый с тем, что пришло по обратной дуге.
fn merge_head(entry: &State, back: &State, id: LoopId) -> State {
    if !back.live {
        return entry.clone();
    }
    if !entry.live {
        return back.clone();
    }
    State {
        live: true,
        moved: join_maps(&entry.moved, &back.moved, Join::Head(id)),
    }
}

/// Состояния совпадают в том, что где держится; строки перемещений не сравниваются.
fn same(a: &State, b: &State) -> bool {
    a.live == b.live && same_maps(&a.moved, &b.moved)
}

/// Сравнение без рекурсии, как и слияние.
fn same_maps(a: &Map, b: &Map) -> bool {
    let (x, y) = aligned(a, b);
    let mut pairs = Vec::new();
    if !same_step(x.root.as_ref(), y.root.as_ref(), &mut pairs) {
        return false;
    }
    while let Some((x, y)) = pairs.pop() {
        match (&*x, &*y) {
            (Trie::Inner(a, _), Trie::Inner(b, _)) => {
                for (u, v) in a.iter().zip(b) {
                    if !same_step(u.as_ref(), v.as_ref(), &mut pairs) {
                        return false;
                    }
                }
            }
            (Trie::Leaf(Node::Full), Trie::Leaf(Node::Full))
            | (Trie::Leaf(Node::Moved(_)), Trie::Leaf(Node::Moved(_))) => {}
            (Trie::Leaf(Node::Parts(xs)), Trie::Leaf(Node::Parts(ys))) => {
                let (xs, ys) = aligned(xs, ys);
                if !same_step(xs.root.as_ref(), ys.root.as_ref(), &mut pairs) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

/// Пара поддеревьев одной глубины: одно и то же поддерево совпадает с собой, поддерево с пустым —
/// нет, а остальные пары откладываются для обхода.
fn same_step(
    x: Option<&Rc<Trie>>,
    y: Option<&Rc<Trie>>,
    pairs: &mut Vec<(Rc<Trie>, Rc<Trie>)>,
) -> bool {
    match (x, y) {
        (None, None) => true,
        (Some(x), Some(y)) => {
            if !Rc::ptr_eq(x, y) {
                pairs.push((x.clone(), y.clone()));
            }
            true
        }
        _ => false,
    }
}

/// Места, перемещённые в `head`, но не в `entry`, и места, перемещённые и там, и там, которые тело
/// забирает (а забрать может, только прежде записав): каждое — имя и номера полей. Второе нужно,
/// когда перевод знает больше проверки: ветвь, которую решение 5 `core-ir.md` заменяет аварией,
/// для проверки владения достижима, и место, которое она забирает, перевод на входе в цикл
/// держит. Тело забирает место, когда его лист в `head` новый: нетронутое поддерево у `entry` и
/// `head` общее, а у места, которое тело только пишет, в `head` остаётся лист входа. Обход идёт
/// без рекурсии и пропускает общие поддеревья. Пути копятся в одном списке шагов, где у каждого
/// шага есть номер шага выше, и собираются только у найденных мест.
fn emptied(entry: &Map, head: &Map) -> Vec<FieldPath> {
    // шаг пути и номер шага выше; у имени шага выше нет
    let mut trail: Vec<(usize, Option<usize>)> = Vec::new();
    let path = |trail: &[(usize, Option<usize>)], at: usize| {
        let mut steps = Vec::new();
        let mut cur = Some(at);
        while let Some(k) = cur {
            steps.push(trail[k].0);
            cur = trail[k].1;
        }
        steps.reverse();
        FieldPath {
            base: steps[0],
            fields: steps[1..].to_vec(),
        }
    };
    let mut out = Vec::new();
    let mut maps = vec![(entry.clone(), head.clone(), None::<usize>)];
    while let Some((e, h, up)) = maps.pop() {
        let (e, h) = aligned(&e, &h);
        let mut nodes = vec![(e.root, h.root, 0usize)];
        while let Some((x, y, id)) = nodes.pop() {
            let Some(y) = y else {
                continue;
            };
            if x.as_ref().is_some_and(|x| Rc::ptr_eq(x, &y)) {
                continue;
            }
            match &*y {
                Trie::Inner(ys, _) => {
                    for (k, c) in ys.iter().enumerate() {
                        let xk = match x.as_deref() {
                            Some(Trie::Inner(xs, _)) => xs[k].clone(),
                            _ => None,
                        };
                        nodes.push((xk, c.clone(), (id << BITS) | k));
                    }
                }
                Trie::Leaf(now) => {
                    let before = match x.as_deref() {
                        Some(Trie::Leaf(n)) => n,
                        _ => &FULL,
                    };
                    if matches!(now, Node::Full) {
                        continue;
                    }
                    trail.push((id, up));
                    let at = trail.len() - 1;
                    match (before, now) {
                        (_, Node::Parts(ys)) => {
                            let xs = match before {
                                Node::Parts(xs) => xs.clone(),
                                _ => Map::default(),
                            };
                            maps.push((xs, ys.clone(), Some(at)));
                        }
                        _ => out.push(path(&trail, at)),
                    }
                }
            }
        }
    }
    out
}

/// Первое по номеру перемещённое поле в записи, из которой перемещены поля, — путь к нему.
fn first_moved(node: &Node) -> Option<(Vec<usize>, Moved)> {
    let mut path = Vec::new();
    let mut node = node;
    loop {
        match node {
            Node::Full => return None,
            Node::Moved(m) => return Some((path, *m)),
            Node::Parts(fields) => {
                let (k, child) = fields.first()?;
                path.push(k);
                node = child;
            }
        }
    }
}

// ───────── обход ─────────

/// Куда идёт значение.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ctx {
    /// В переменную, поле, кортеж, массив, вариант, параметр `take`, `return`, значение блока
    /// или операнд: непростое перемещается, простое копируется.
    Value,
    /// Параметру чтения или в `match` без слова: непростое читается на месте, простое
    /// копируется.
    Read,
    /// Параметру `mut` или в `match mut`: место меняется на месте.
    Mut,
}

/// Что делается с местом — для проверок, которые смотрят, не помешает ли это кому-то.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Access {
    /// Копия или чтение на месте.
    Read,
    /// Запись в место.
    Write,
    /// Отдача как `mut`: параметру `mut` или в `match mut`.
    Lend,
    /// Перемещение.
    Take,
}

fn access(u: Use) -> Access {
    match u {
        Use::Copy | Use::Borrow => Access::Read,
        Use::BorrowMut => Access::Lend,
        Use::Move => Access::Take,
    }
}

/// Цикл, внутри которого идёт обход: что пришло к его `break` и `continue`.
struct LoopFrame {
    id: LoopId,
    /// Сколько областей имён открыто снаружи тела: имена из областей глубже за пределами
    /// прохода не видны.
    depth: usize,
    breaks: State,
    continues: State,
}

/// Вызов, чьи аргументы сейчас вычисляются: места, которые уже отданы ему для чтения или как
/// `mut` (решение 30).
struct CallFrame {
    func: FuncId,
    lent: Vec<(Place, Use)>,
}

/// Тело ветви с представлениями частей места (раздел 5, «Образцы»; решение 29).
struct Freeze {
    place: Place,
    /// `match mut`: к месту не обращаются вовсе; иначе его не меняют и не забирают.
    exclusive: bool,
}

/// Условие ветви: оно не меняет сравниваемое и привязки ветви (решение 15) и не забирает мест,
/// объявленных вне его (решение 31).
struct Guard {
    place: Option<Place>,
    bindings: Vec<LocalId>,
    /// Имена, объявленные в самом условии: они создаются заново при каждом его вычислении.
    inner: Vec<LocalId>,
}

struct Walker<'a> {
    p: &'a Program,
    locals: &'a [Local],
    state: State,
    /// Имена, объявленные в каждом открытом блоке и ветви `match`. Когда область кончается, её
    /// имена уходят из состояния: дальше они не видны, а состояния остаются маленькими.
    scopes: Vec<Vec<LocalId>>,
    loops: Vec<LoopFrame>,
    /// Циклы, проход которых сейчас обходится, вместе с условием `while`.
    passes: Vec<LoopId>,
    /// Что пришло в начало цикла по обратной дуге в прошлый раз.
    back: HashMap<LoopId, State>,
    calls: Vec<CallFrame>,
    freezes: Vec<Freeze>,
    guards: Vec<Guard>,
    /// Идёт поиск состояния в начале цикла: нарушения не сообщаются, перемещение с нарушением
    /// не выполняется.
    quiet: bool,
    /// Обход без остановки на нарушениях (`check_lenient`): нарушение запоминается в `first`,
    /// и обход идёт дальше, как при поиске состояния цикла.
    lenient: bool,
    first: Option<CheckError>,
    /// Для каждого цикла — места, которые есть при входе, а в начале прохода могут быть пусты.
    emptied: HashMap<LoopId, Vec<FieldPath>>,
}

impl<'a> Walker<'a> {
    fn new(p: &'a Program, locals: &'a [Local]) -> Walker<'a> {
        Walker {
            p,
            locals,
            state: State::live(),
            scopes: Vec::new(),
            loops: Vec::new(),
            passes: Vec::new(),
            back: HashMap::new(),
            calls: Vec::new(),
            freezes: Vec::new(),
            guards: Vec::new(),
            quiet: false,
            lenient: false,
            first: None,
            emptied: HashMap::new(),
        }
    }

    /// Место перемещено в прошлом проходе цикла, внутри которого идёт обход.
    fn earlier(&self, m: Moved) -> bool {
        m.pass.is_some_and(|id| self.passes.contains(&id))
    }

    /// Нарушение: ошибка, а пока ищется состояние цикла — ничего; без остановки — первое
    /// запоминается. Перемещение с нарушением вызвавший после этого не выполняет.
    fn violation(&mut self, line: u32, message: String) -> R<()> {
        if self.quiet {
            Ok(())
        } else if self.lenient {
            if self.first.is_none() {
                self.first = Some(CheckError { line, message });
            }
            Ok(())
        } else {
            Err(CheckError { line, message })
        }
    }

    fn use_of(&self, ctx: Ctx, ty: &Type) -> Use {
        match (ctx, self.p.is_simple(ty)) {
            (Ctx::Mut, _) => Use::BorrowMut,
            (_, true) => Use::Copy,
            (Ctx::Value, false) => Use::Move,
            (Ctx::Read, false) => Use::Borrow,
        }
    }

    // ───────── блоки и инструкции ─────────

    fn block(&mut self, b: &mut Block) -> R<()> {
        self.scopes.push(Vec::new());
        for s in &mut b.stmts {
            self.stmt(s)?;
        }
        if let Some(v) = &mut b.value {
            self.expr(v, Ctx::Value)?;
        }
        self.close_scope();
        Ok(())
    }

    fn declare(&mut self, id: LocalId) {
        self.state.moved.remove(id);
        if let Some(scope) = self.scopes.last_mut() {
            scope.push(id);
        }
        // имя из условия живёт только в нём: отдать его может само условие, но не условия внутри
        if let Some(g) = self.guards.last_mut() {
            g.inner.push(id);
        }
    }

    /// Область имён кончилась: её имена уходят из состояния.
    fn close_scope(&mut self) {
        for id in self.scopes.pop().unwrap_or_default() {
            self.state.moved.remove(id);
        }
    }

    /// Состояние, которое уходит по `break` или `continue` из областей глубже `depth`: имён из
    /// них после перехода не видно.
    fn leaving(&mut self, depth: usize) -> State {
        let mut state = std::mem::replace(&mut self.state, State::dead());
        for scope in self.scopes.iter().skip(depth) {
            for &id in scope {
                state.moved.remove(id);
            }
        }
        state
    }

    fn stmt(&mut self, s: &mut Stmt) -> R<()> {
        let line = s.line;
        match &mut s.kind {
            StmtKind::Let(id, e) => {
                self.expr(e, Ctx::Value)?;
                self.declare(*id);
            }
            StmtKind::LetTuple(pattern, e) => {
                self.expr(e, Ctx::Value)?;
                self.declare_tuple(pattern);
            }
            StmtKind::Assign(place, op, e) => self.assign(place, op.is_some(), e, line)?,
            StmtKind::Expr(e) => self.expr(e, Ctx::Value)?,
            StmtKind::While(id, cond, body) => self.repeat(*id, Some(cond), body)?,
            StmtKind::Loop(id, body) => self.repeat(*id, None, body)?,
            StmtKind::Return(e) => {
                if let Some(e) = e {
                    self.expr(e, Ctx::Value)?;
                }
                self.state = State::dead();
            }
            StmtKind::Break(id) => {
                let Some(k) = self.loops.iter().rposition(|f| f.id == *id) else {
                    self.state = State::dead();
                    return Ok(());
                };
                let state = self.leaving(self.loops[k].depth);
                let f = &mut self.loops[k];
                f.breaks = merge(&f.breaks, &state);
            }
            StmtKind::Continue(id) => {
                let Some(k) = self.loops.iter().rposition(|f| f.id == *id) else {
                    self.state = State::dead();
                    return Ok(());
                };
                let state = self.leaving(self.loops[k].depth);
                let f = &mut self.loops[k];
                f.continues = merge(&f.continues, &state);
            }
            StmtKind::Assert(cond, _) => self.expr(cond, Ctx::Value)?,
        }
        Ok(())
    }

    fn declare_tuple(&mut self, pattern: &TuplePattern) {
        match pattern {
            TuplePattern::Bind(id) => self.declare(*id),
            TuplePattern::Skip => {}
            TuplePattern::Tuple(items) => {
                for item in items {
                    self.declare_tuple(item);
                }
            }
        }
    }

    /// `while` и `loop`. Сначала молча ищется состояние в начале прохода: тело проходится, пока
    /// оно не перестанет меняться. Затем тело проходится с этим состоянием и сообщением ошибок.
    /// Выход из `while` — по ложному условию и по `break`, из `loop` — только по `break`.
    fn repeat(&mut self, id: LoopId, mut cond: Option<&mut Expr>, body: &mut Block) -> R<()> {
        let entry = self.state.clone();
        let loud = !self.quiet;
        self.quiet = true;
        let mut head = match self.back.get(&id) {
            Some(back) => merge_head(&entry, back, id),
            None => entry.clone(),
        };
        let exit = loop {
            let (back, exit) = self.pass(id, cond.as_deref_mut(), body, &head)?;
            // новое начало вбирает прежнее: так оно только растёт и поиск кончается, хотя
            // пропущенное перемещение делает проход немонотонным
            let next = merge(&head, &merge_head(&entry, &back, id));
            self.back.insert(id, back);
            let done = same(&next, &head);
            head = next;
            if done {
                break exit;
            }
        };
        self.quiet = !loud;
        self.state = if loud {
            if entry.live && head.live {
                self.emptied.insert(id, emptied(&entry.moved, &head.moved));
            }
            self.pass(id, cond, body, &head)?.1
        } else {
            exit
        };
        Ok(())
    }

    /// Один проход цикла от состояния `head`: что приходит обратно в начало и что выходит.
    fn pass(
        &mut self,
        id: LoopId,
        cond: Option<&mut Expr>,
        body: &mut Block,
        head: &State,
    ) -> R<(State, State)> {
        self.state = head.clone();
        self.passes.push(id);
        let r = self.pass_body(id, cond, body);
        self.passes.pop();
        r
    }

    fn pass_body(
        &mut self,
        id: LoopId,
        cond: Option<&mut Expr>,
        body: &mut Block,
    ) -> R<(State, State)> {
        let mut exit = State::dead();
        if let Some(cond) = cond {
            self.expr(cond, Ctx::Value)?;
            exit = self.state.clone();
        }
        self.loops.push(LoopFrame {
            id,
            depth: self.scopes.len(),
            breaks: State::dead(),
            continues: State::dead(),
        });
        let inner = self.block(body);
        let frame = self.loops.pop();
        inner?;
        let (breaks, continues) = match frame {
            Some(f) => (f.breaks, f.continues),
            None => (State::dead(), State::dead()),
        };
        let back = merge(&self.state, &continues);
        Ok((back, merge(&exit, &breaks)))
    }

    /// `место = значение` и составное присваивание: номера элементов, затем значение, затем
    /// запись (раздел 5, «Порядок»).
    fn assign(&mut self, place: &mut Place, compound: bool, e: &mut Expr, line: u32) -> R<()> {
        self.indices(place)?;
        self.expr(e, Ctx::Value)?;
        let problem = if compound {
            // составное присваивание читает простое значение и пишет его обратно
            self.availability(place)
        } else {
            self.write_problem(place)
        };
        let problem = problem.or_else(|| self.context_problem(place, Access::Write));
        // запись выполняется и с нарушением: иначе место осталось бы перемещённым, и в следующем
        // проходе цикла появилась бы ошибка, которой нет ни на одном пути
        if !compound {
            self.fill(place);
        }
        match problem {
            Some(message) => self.violation(line, message),
            None => Ok(()),
        }
    }

    // ───────── выражения ─────────

    fn expr(&mut self, e: &mut Expr, ctx: Ctx) -> R<()> {
        let line = e.line;
        let u = self.use_of(ctx, &e.ty);
        match &mut e.kind {
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Bool(_)
            | ExprKind::Char(_)
            | ExprKind::Unit => Ok(()),
            ExprKind::Place(place, mark) => {
                *mark = u;
                self.indices(place)?;
                self.use_place(place, u, line)
            }
            ExprKind::Part(base, steps, mark) => {
                *mark = u;
                self.expr(base, Ctx::Value)?;
                for step in steps.iter_mut() {
                    if let Step::Elem(i) = step {
                        self.expr(i, Ctx::Value)?;
                    }
                }
                if u == Use::Move && steps.iter().any(|s| matches!(s, Step::Elem(_))) {
                    return self.violation(
                        line,
                        "из временного массива не забирают: массив держится только целиком (E0508)"
                            .to_string(),
                    );
                }
                Ok(())
            }
            ExprKind::Unary(_, x) | ExprKind::Convert(_, x) => self.expr(x, Ctx::Value),
            ExprKind::Binary(first, rest) => {
                self.expr(first, Ctx::Value)?;
                for (_, x) in rest {
                    self.expr(x, Ctx::Value)?;
                }
                Ok(())
            }
            ExprKind::And(items) | ExprKind::Or(items) => {
                // следующая часть вычисляется не всегда: выходы после каждой части сливаются
                let mut outs = Vec::new();
                for x in items.iter_mut() {
                    self.expr(x, Ctx::Value)?;
                    outs.push(self.state.clone());
                }
                self.state = merge_all(&outs);
                Ok(())
            }
            ExprKind::Call(id, args) => self.call(*id, args),
            ExprKind::Record(_, fields) => {
                for (_, x) in fields {
                    self.expr(x, Ctx::Value)?;
                }
                Ok(())
            }
            ExprKind::Variant(_, _, value) => match value {
                VariantValue::None => Ok(()),
                VariantValue::One(x) => self.expr(x, Ctx::Value),
                VariantValue::Fields(fields) => {
                    for (_, x) in fields {
                        self.expr(x, Ctx::Value)?;
                    }
                    Ok(())
                }
            },
            ExprKind::Tuple(items) | ExprKind::Array(items) => {
                for x in items {
                    self.expr(x, Ctx::Value)?;
                }
                Ok(())
            }
            ExprKind::If(branches, otherwise) => {
                let mut outs = Vec::new();
                for (cond, block) in branches.iter_mut() {
                    self.expr(cond, Ctx::Value)?;
                    let after = self.state.clone();
                    self.block(block)?;
                    outs.push(std::mem::replace(&mut self.state, after));
                }
                if let Some(b) = otherwise {
                    self.block(b)?;
                }
                outs.push(self.state.clone());
                self.state = merge_all(&outs);
                Ok(())
            }
            ExprKind::Match(m) => self.match_expr(m),
        }
    }

    /// Номера элементов на пути к месту вычисляются раньше обращения к нему.
    fn indices(&mut self, place: &mut Place) -> R<()> {
        for step in place.path.iter_mut() {
            if let Step::Elem(i) = step {
                self.expr(i, Ctx::Value)?;
            }
        }
        Ok(())
    }

    /// Использование места; перемещение опустошает его.
    fn use_place(&mut self, place: &Place, u: Use, line: u32) -> R<()> {
        if let Some(message) = self.use_problem(place, u) {
            return self.violation(line, message);
        }
        if u == Use::Move {
            self.mark_moved(place, line);
        }
        Ok(())
    }

    /// Почему так обращаться к месту здесь нельзя: в нём нет значения целиком, его нельзя
    /// забрать, или это помешало бы условию ветви, представлениям или вызову.
    fn use_problem(&self, place: &Place, u: Use) -> Option<String> {
        self.availability(place)
            .or_else(|| {
                if u == Use::Move {
                    self.take_problem(place)
                } else {
                    None
                }
            })
            .or_else(|| self.context_problem(place, access(u)))
    }

    fn context_problem(&self, place: &Place, a: Access) -> Option<String> {
        self.guard_problem(place, a)
            .or_else(|| self.freeze_problem(place, a))
            .or_else(|| self.lent_problem(place, a))
    }

    /// В месте значение целиком: ни оно, ни путь к нему не перемещены, и из него ничего не
    /// забрано (E0382).
    fn availability(&self, place: &Place) -> Option<String> {
        let mut node = self.state.node(place.base);
        let mut k = 0;
        loop {
            match node {
                Node::Full => return None,
                Node::Moved(m) => {
                    let text = self.place_text(place.base, &place.path[..k]);
                    return Some(moved_message(&text, self.earlier(*m), m.line));
                }
                Node::Parts(fields) => match place.path.get(k) {
                    Some(Step::Field(f)) => {
                        node = fields.get(*f);
                        k += 1;
                    }
                    _ => {
                        let (sub, m) = first_moved(node)?;
                        let whole = self.place_text(place.base, &place.path[..k]);
                        let mut steps: Vec<Step> = place.path[..k].to_vec();
                        steps.extend(sub.into_iter().map(Step::Field));
                        let part = self.place_text(place.base, &steps);
                        return Some(partial_message(&whole, &part, self.earlier(m), m.line));
                    }
                },
            }
        }
    }

    /// Почему это место нельзя забрать (раздел 5, таблица; решение 32 — у простого места
    /// сюда не доходят: оно копируется).
    fn take_problem(&self, place: &Place) -> Option<String> {
        let l = &self.locals[place.base];
        let what = if place.path.is_empty() {
            "его".to_string()
        } else {
            self.place_text(place.base, &place.path)
        };
        match l.kind {
            LocalKind::Param(Mode::Read) => {
                return Some(format!(
                    "{} — параметр для чтения: {} не забирают (E0507); забирает параметр take",
                    l.name, what
                ))
            }
            LocalKind::Param(Mode::Mut) => {
                return Some(format!(
                    "{} — параметр mut: {} не забирают, к концу функции он цел (раздел 5; E0507)",
                    l.name, what
                ))
            }
            LocalKind::Bound(Mode::Read) => {
                return Some(format!(
                    "{} — представление из match: {} не забирают, не возвращают и не кладут в переменную (12.62; E0507)",
                    l.name, what
                ))
            }
            LocalKind::Bound(Mode::Mut) => {
                return Some(format!(
                    "{} — представление из match mut: {} не забирают, не возвращают и не кладут в переменную (12.62; E0507)",
                    l.name, what
                ))
            }
            LocalKind::Let | LocalKind::Var | LocalKind::Param(Mode::Take) => {}
            LocalKind::Bound(Mode::Take) => {}
        }
        if place.path.iter().any(|s| matches!(s, Step::Elem(_))) {
            return Some(format!(
                "{}: из массива не забирают, массив держится только целиком (E0508); элемент читают на месте, заменяют записью или отдают как mut",
                self.place_text(place.base, &place.path)
            ));
        }
        None
    }

    /// Запись в часть — только если значение, которому она принадлежит, не перемещено целиком:
    /// частями наполняют то, из чего забраны части (раздел 5, «Использование»).
    fn write_problem(&self, place: &Place) -> Option<String> {
        let mut node = self.state.node(place.base);
        for (k, step) in place.path.iter().enumerate() {
            match node {
                Node::Full => return None,
                Node::Moved(m) => {
                    let text = self.place_text(place.base, &place.path[..k]);
                    return Some(whole_write_message(&text, self.earlier(*m), m.line));
                }
                Node::Parts(fields) if fields.all_empty() => {
                    let text = self.place_text(place.base, &place.path[..k]);
                    return Some(format!(
                        "у {} перемещены все поля: его наполняют только записью целиком (решение 33)",
                        text
                    ));
                }
                Node::Parts(fields) => match step {
                    Step::Field(f) => node = fields.get(*f),
                    Step::Elem(_) => return None,
                },
            }
        }
        None
    }

    /// Сколько полей у записи типа `ty`; поля забирают только у записей.
    fn field_count(&self, ty: &Type) -> usize {
        match ty {
            Type::Named(id) => match &self.p.types[*id].kind {
                TypeKind::Struct(fs) => fs.len(),
                TypeKind::Enum(_) => 0,
            },
            _ => 0,
        }
    }

    /// Условие ветви не забирает мест, объявленных вне его (решение 31), и не меняет
    /// сравниваемое, пересекающиеся с ним места и привязки ветви (решение 15). Забирать
    /// проверяется по самому внутреннему условию — имена внешнего для него объявлены вне его, —
    /// а менять — по всем.
    fn guard_problem(&self, place: &Place, a: Access) -> Option<String> {
        match a {
            Access::Read => None,
            Access::Take => self
                .guards
                .last()
                .filter(|g| !g.inner.contains(&place.base))
                .map(|_| {
                    format!(
                        "условие ветви не забирает мест, объявленных вне его, а здесь забирается {} (решение 31)",
                        self.place_text(place.base, &place.path)
                    )
                }),
            Access::Write | Access::Lend => self.guards.iter().rev().find_map(|g| {
                // менять привязки можно только у match mut, а у него сравнивается место
                if g.bindings.contains(&place.base) {
                    let x = g.place.as_ref()?;
                    return Some(format!(
                        "{} — привязка этой ветви, часть сравниваемого {}: условие ветви её не меняет (решение 15; E0510)",
                        self.locals[place.base].name,
                        self.place_text(x.base, &x.path)
                    ));
                }
                let x = g.place.as_ref().filter(|x| overlaps(place, x))?;
                Some(format!(
                    "условие ветви не меняет сравниваемое {} и пересекающиеся с ним места (решение 15; E0510)",
                    self.place_text(x.base, &x.path)
                ))
            }),
        }
    }

    /// Пока в теле ветви есть представления частей места, его и пересекающиеся с ним места не
    /// меняют и не забирают, а у `match mut` к ним не обращаются вовсе (раздел 5, решение 29).
    fn freeze_problem(&self, place: &Place, a: Access) -> Option<String> {
        self.freezes.iter().rev().find_map(|f| {
            if !overlaps(place, &f.place) {
                return None;
            }
            let x = self.place_text(f.place.base, &f.place.path);
            if f.exclusive {
                Some(format!(
                    "в ветви match mut {} с привязками к {} и пересекающимся с ним местам не обращаются: значение доступно через привязки (решение 29)",
                    x, x
                ))
            } else if a != Access::Read {
                Some(format!(
                    "пока в ветви есть представления частей {}, {} и пересекающиеся с ним места не меняют и не забирают (раздел 5)",
                    x, x
                ))
            } else {
                None
            }
        })
    }

    /// Место, уже отданное вызову для чтения или как `mut`, до начала вызова не меняют и не
    /// забирают — ни следующие аргументы, ни то, что в них (решение 30).
    fn lent_problem(&self, place: &Place, a: Access) -> Option<String> {
        if a == Access::Read {
            return None;
        }
        for frame in self.calls.iter().rev() {
            for (q, u) in &frame.lent {
                if !overlaps(place, q) {
                    continue;
                }
                let code = match (u, a) {
                    (_, Access::Take) => "E0505",
                    (_, Access::Write) => "E0506",
                    (Use::BorrowMut, _) => "E0499",
                    _ => "E0502",
                };
                return Some(self.lent_message(frame.func, q, *u, place, a, code));
            }
        }
        None
    }

    /// Непростое место, отданное аргументом для чтения, не пересекается с местом, отданным
    /// этому же вызову как `mut` (решение 30).
    fn aliased_read(&self, place: &Place) -> Option<String> {
        let frame = self.calls.last()?;
        frame
            .lent
            .iter()
            .find(|(q, u)| *u == Use::BorrowMut && overlaps(place, q))
            .map(|(q, u)| self.lent_message(frame.func, q, *u, place, Access::Read, "E0502"))
    }

    fn lent_message(
        &self,
        func: FuncId,
        q: &Place,
        u: Use,
        place: &Place,
        a: Access,
        code: &str,
    ) -> String {
        let how = if u == Use::BorrowMut {
            "как mut"
        } else {
            "для чтения"
        };
        let what = match a {
            Access::Read => "отдано для чтения",
            Access::Write => "записывается",
            Access::Lend => "отдано как mut",
            Access::Take => "забирается",
        };
        format!(
            "{} отдано вызову {} {}, а дальше в аргументах {} {}: места пересекаются (решение 30; {})",
            self.place_text(q.base, &q.path),
            self.p.funcs[func].name,
            how,
            self.place_text(place.base, &place.path),
            what,
            code
        )
    }

    /// Место перемещено. Перемещают только поля записей, без элементов массивов. Путь
    /// проходится без рекурсии: он бывает длинным.
    fn mark_moved(&mut self, place: &Place, line: u32) {
        let mut chain: Vec<(Map, usize)> = Vec::new();
        let mut node = self.state.node(place.base).clone();
        let mut ty = self.locals[place.base].ty.clone();
        for step in &place.path {
            let Step::Field(f) = step else {
                return;
            };
            let fields = match node {
                Node::Full => Map {
                    fields: self.field_count(&ty),
                    ..Map::default()
                },
                Node::Parts(fields) => fields,
                // путь уже перемещён: перемещать нечего
                Node::Moved(_) => return,
            };
            node = fields.get(*f).clone();
            chain.push((fields, *f));
            ty = self.step_type(&ty, step);
        }
        let mut cur = Node::Moved(Moved { line, pass: None });
        while let Some((mut fields, f)) = chain.pop() {
            fields.set(f, cur);
            cur = Node::Parts(fields);
        }
        self.state.moved.set(place.base, cur);
    }

    /// Место наполнено записью целиком; запись, где не осталось перемещённых полей, целая.
    /// Запись с нарушением — в часть значения, перемещённого целиком, — наполняет это значение
    /// целиком: так нарушение не оставляет после себя перемещённых мест (раздел 7).
    fn fill(&mut self, place: &Place) {
        let mut chain: Vec<(Map, usize)> = Vec::new();
        let mut node = self.state.node(place.base).clone();
        for step in &place.path {
            match (node, step) {
                // запись с нарушением: перемещённое целиком, как и запись без всех полей,
                // наполняется целиком
                (Node::Moved(_), _) => break,
                (Node::Parts(fields), _) if fields.all_empty() => break,
                (Node::Parts(fields), Step::Field(f)) => {
                    node = fields.get(*f).clone();
                    chain.push((fields, *f));
                }
                // ниже целого всё цело; массив держится только целиком
                (Node::Full, _) | (Node::Parts(_), Step::Elem(_)) => return,
            }
        }
        let mut cur = Node::Full;
        while let Some((mut fields, f)) = chain.pop() {
            fields.set(f, cur);
            cur = if fields.is_empty() {
                Node::Full
            } else {
                Node::Parts(fields)
            };
        }
        self.state.moved.set(place.base, cur);
    }

    fn call(&mut self, id: FuncId, args: &mut [Arg]) -> R<()> {
        self.calls.push(CallFrame {
            func: id,
            lent: Vec::new(),
        });
        let r = self.args(args);
        self.calls.pop();
        r?;
        if self.p.is_never(&self.p.funcs[id].result) {
            self.state = State::dead();
        }
        Ok(())
    }

    /// Аргументы по порядку, каждый по режиму своего параметра. Отданное для чтения или как
    /// `mut` место запоминается: до вызова его не меняют и не забирают (решение 30).
    fn args(&mut self, args: &mut [Arg]) -> R<()> {
        for arg in args.iter_mut() {
            let ctx = match arg.mode {
                Mode::Read => Ctx::Read,
                Mode::Mut => Ctx::Mut,
                Mode::Take => Ctx::Value,
            };
            let line = arg.value.line;
            self.expr(&mut arg.value, ctx)?;
            let ExprKind::Place(place, u) = &arg.value.kind else {
                continue;
            };
            if !matches!(u, Use::Borrow | Use::BorrowMut) {
                continue;
            }
            if *u == Use::Borrow {
                if let Some(message) = self.aliased_read(place) {
                    self.violation(line, message)?;
                }
            }
            let lent = (place.clone(), *u);
            if let Some(frame) = self.calls.last_mut() {
                frame.lent.push(lent);
            }
        }
        Ok(())
    }

    // ───────── match ─────────

    /// `match`: значение, затем ветви — каждая с того же состояния. Условие ветви ничего не
    /// забирает, поэтому ветви ниже начинаются с того же, с чего ветвь с условием.
    fn match_expr(&mut self, m: &mut Match) -> R<()> {
        let line = m.value.line;
        // сравниваемое место; у временного значения его нет
        let place = match &m.value.kind {
            ExprKind::Place(place, _) => Some(place.clone()),
            _ => None,
        };
        // match take непростого места забирает его в начале каждого тела (решение 9)
        let takes = m.mode == Mode::Take && place.is_some() && !self.p.is_simple(&m.value.ty);
        let mut taken = false;
        if takes {
            if let ExprKind::Place(place, mark) = &mut m.value.kind {
                *mark = Use::Move;
                self.indices(place)?;
                match self.use_problem(place, Use::Move) {
                    Some(message) => self.violation(line, message)?,
                    None => taken = true,
                }
            }
        } else {
            let ctx = match m.mode {
                Mode::Read => Ctx::Read,
                Mode::Mut => Ctx::Mut,
                Mode::Take => Ctx::Value,
            };
            self.expr(&mut m.value, ctx)?;
        }
        let entry = self.state.clone();
        let mut outs = Vec::new();
        for case in &mut m.cases {
            self.state = entry.clone();
            let mut bindings = Vec::new();
            if let Some(first) = case.patterns.first() {
                bound(first, &mut bindings);
            }
            self.scopes.push(Vec::new());
            for &b in &bindings {
                self.declare(b);
            }
            if let Some(g) = &mut case.guard {
                self.guards.push(Guard {
                    place: place.clone(),
                    bindings: bindings.clone(),
                    inner: Vec::new(),
                });
                let r = self.expr(g, Ctx::Value);
                self.guards.pop();
                r?;
            }
            if taken {
                if let Some(place) = &place {
                    self.mark_moved(place, line);
                }
            }
            // представления: у match mut — все привязки, у match без слова — непростые
            let views = match m.mode {
                Mode::Mut => !bindings.is_empty(),
                Mode::Read => bindings
                    .iter()
                    .any(|&b| !self.p.is_simple(&self.locals[b].ty)),
                Mode::Take => false,
            };
            let freeze = match (&place, views) {
                (Some(place), true) => Some(Freeze {
                    place: place.clone(),
                    exclusive: m.mode == Mode::Mut,
                }),
                _ => None,
            };
            let frozen = freeze.is_some();
            if let Some(f) = freeze {
                self.freezes.push(f);
            }
            let r = self.block(&mut case.body);
            if frozen {
                self.freezes.pop();
            }
            r?;
            self.close_scope();
            outs.push(std::mem::replace(&mut self.state, State::dead()));
        }
        if let Some(b) = &mut m.otherwise {
            self.state = entry.clone();
            if taken {
                if let Some(place) = &place {
                    self.mark_moved(place, line);
                }
            }
            self.block(b)?;
            outs.push(std::mem::replace(&mut self.state, State::dead()));
        }
        self.state = merge_all(&outs);
        Ok(())
    }

    // ───────── типы и текст ─────────

    fn step_type(&self, ty: &Type, step: &Step) -> Type {
        match (ty, step) {
            (Type::Named(id), Step::Field(f)) => match &self.p.types[*id].kind {
                TypeKind::Struct(fields) => fields[*f].ty.clone(),
                TypeKind::Enum(_) => Type::Unit,
            },
            (Type::Array(item, _), Step::Elem(_)) => (**item).clone(),
            _ => Type::Unit,
        }
    }

    /// Место текстом: `p.a.b`, `xs[i]`, `xs[2]`; номер сложнее имени — `xs[…]`.
    fn place_text(&self, base: LocalId, steps: &[Step]) -> String {
        let mut out = self.locals[base].name.clone();
        let mut ty = self.locals[base].ty.clone();
        for step in steps {
            match step {
                Step::Field(f) => {
                    if let Type::Named(id) = &ty {
                        if let TypeKind::Struct(fields) = &self.p.types[*id].kind {
                            out.push('.');
                            out.push_str(&fields[*f].name);
                        }
                    }
                }
                Step::Elem(i) => {
                    let index = match &i.kind {
                        ExprKind::Int(v) => v.to_string(),
                        ExprKind::Place(p, _) if p.path.is_empty() => {
                            self.locals[p.base].name.clone()
                        }
                        _ => "…".to_string(),
                    };
                    out.push('[');
                    out.push_str(&index);
                    out.push(']');
                }
            }
            ty = self.step_type(&ty, step);
        }
        out
    }
}

/// Имена, которые связывает образец.
fn bound(p: &Pattern, out: &mut Vec<LocalId>) {
    match &p.kind {
        PatternKind::Bind(id) => out.push(*id),
        PatternKind::Variant(_, _, items) | PatternKind::Tuple(items) => {
            for item in items {
                bound(item, out);
            }
        }
        PatternKind::Skip | PatternKind::Int(_) | PatternKind::Char(_) | PatternKind::Bool(_) => {}
    }
}

/// Места пересекаются, если путь одного продолжает путь другого. Элементы — если номера могут
/// совпасть: не совпадают только два разных числа (раздел 5, «Места»).
fn overlaps(a: &Place, b: &Place) -> bool {
    if a.base != b.base {
        return false;
    }
    for (x, y) in a.path.iter().zip(&b.path) {
        match (x, y) {
            (Step::Field(f), Step::Field(g)) if f != g => return false,
            (Step::Elem(i), Step::Elem(j)) => {
                if let (ExprKind::Int(u), ExprKind::Int(v)) = (&i.kind, &j.kind) {
                    if u != v {
                        return false;
                    }
                }
            }
            _ => {}
        }
    }
    true
}

fn when(earlier: bool, line: u32) -> String {
    if earlier {
        format!("в прошлом проходе цикла, в строке {}", line)
    } else {
        format!("в строке {}", line)
    }
}

fn moved_message(place: &str, earlier: bool, line: u32) -> String {
    if earlier {
        format!(
            "{} перемещено {}: к следующему проходу его записывают заново (E0382)",
            place,
            when(earlier, line)
        )
    } else {
        format!(
            "{} перемещено {}: перемещённое не читают и не отдают, пока не запишут заново (E0382)",
            place,
            when(earlier, line)
        )
    }
}

fn partial_message(whole: &str, part: &str, earlier: bool, line: u32) -> String {
    format!(
        "из {} перемещено {} {}: целиком {} не используют, пока {} не записано заново (E0382)",
        whole,
        part,
        when(earlier, line),
        whole,
        part
    )
}

fn whole_write_message(place: &str, earlier: bool, line: u32) -> String {
    format!(
        "{} перемещено целиком {}: его наполняют только записью целиком (E0382)",
        place,
        when(earlier, line)
    )
}
