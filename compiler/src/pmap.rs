//! Постоянное отображение номер → значение для проверщика IR (`verify.rs`). Копия — одна
//! ссылка, изменение копирует только путь к номеру. Так ветка `if` и `switch` и тело цикла
//! получают состояние, не копируя его: ветвление стоит столько, сколько в ветке изменилось, а не
//! сколько в состоянии имён и заёмов. Устроено, как дерево состояний проверки владения
//! (`moves.rs`): дерево по разрядам номера.

use std::rc::Rc;

/// Разрядов номера на уровень дерева.
const BITS: u32 = 4;
const FAN: usize = 1 << BITS;

#[derive(Debug, Clone)]
enum Node<V> {
    Inner([Option<Rc<Node<V>>>; FAN]),
    Leaf(V),
}

/// Отображение номер → значение. Дерево глубины `depth` покрывает номера меньше `FAN^depth`.
#[derive(Debug, Clone)]
pub struct PMap<V> {
    depth: u32,
    root: Option<Rc<Node<V>>>,
    len: usize,
}

impl<V> Default for PMap<V> {
    fn default() -> Self {
        PMap {
            depth: 0,
            root: None,
            len: 0,
        }
    }
}

/// Помещается ли номер в дерево глубины `depth`.
fn fits(key: usize, depth: u32) -> bool {
    let shift = depth * BITS;
    shift >= usize::BITS || key >> shift == 0
}

/// Разряд номера на уровне `level` (уровень 0 — листья).
fn digit(key: usize, level: u32) -> usize {
    (key >> (level * BITS)) & (FAN - 1)
}

impl<V: Clone> PMap<V> {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn get(&self, key: usize) -> Option<&V> {
        if !fits(key, self.depth) {
            return None;
        }
        let mut node = self.root.as_deref()?;
        for level in (0..self.depth).rev() {
            let Node::Inner(children) = node else {
                return None;
            };
            node = children[digit(key, level)].as_deref()?;
        }
        match node {
            Node::Leaf(v) => Some(v),
            Node::Inner(_) => None,
        }
    }

    /// Значение для изменения: путь к нему копируется, если его делят с другой копией.
    #[inline(never)]
    pub fn get_mut(&mut self, key: usize) -> Option<&mut V> {
        self.get(key)?;
        let mut slot = &mut self.root;
        for level in (0..self.depth).rev() {
            let Node::Inner(children) = Rc::make_mut(slot.as_mut()?) else {
                return None;
            };
            slot = &mut children[digit(key, level)];
        }
        match Rc::make_mut(slot.as_mut()?) {
            Node::Leaf(v) => Some(v),
            Node::Inner(_) => None,
        }
    }

    #[inline(never)]
    pub fn insert(&mut self, key: usize, value: V) {
        while !fits(key, self.depth) {
            if let Some(root) = self.root.take() {
                let mut children: [Option<Rc<Node<V>>>; FAN] = Default::default();
                children[0] = Some(root);
                self.root = Some(Rc::new(Node::Inner(children)));
            }
            self.depth += 1;
        }
        if !put(&mut self.root, key, self.depth, Some(value)) {
            self.len += 1;
        }
    }

    #[inline(never)]
    pub fn remove(&mut self, key: usize) {
        if fits(key, self.depth) && put(&mut self.root, key, self.depth, None) {
            self.len -= 1;
        }
    }

    /// Номера, по которым это отображение и `other` могут различаться, — не больше `limit`.
    /// Поддеревья, общие у двух копий одного отображения, пропускаются по `Rc::ptr_eq`, поэтому
    /// время — по тому, что изменилось с тех пор, как копии разошлись, а не по размеру
    /// отображений. Номер, значения по которому равны, но лежат в разных узлах, тоже попадает в
    /// итог: его лишь сверят ещё раз. `false` — различий больше `limit`: обход прерван, и время
    /// не больше, чем на `limit` номеров, — так сверка по различиям не дороже сверки целиком,
    /// когда копии разошлись далеко.
    pub fn diff_keys_within(&self, other: &PMap<V>, limit: usize, out: &mut Vec<usize>) -> bool {
        let (mut a, mut b) = (self.root.as_ref(), other.root.as_ref());
        let (mut da, mut db) = (self.depth, other.depth);
        // у более глубокого дерева номера вне ветви 0 корня есть только в нём
        while da > db {
            match descend(a, limit, out) {
                Some(next) => a = next,
                None => return false,
            }
            da -= 1;
        }
        while db > da {
            match descend(b, limit, out) {
                Some(next) => b = next,
                None => return false,
            }
            db -= 1;
        }
        diff_into(a, b, 0, limit, out)
    }

    /// Все различия — для тестов.
    #[cfg(test)]
    pub fn diff_keys(&self, other: &PMap<V>) -> Vec<usize> {
        let mut out = Vec::new();
        self.diff_keys_within(other, usize::MAX, &mut out);
        out
    }

    /// Все пары по возрастанию номера.
    pub fn entries(&self) -> Vec<(usize, &V)> {
        let mut out = Vec::with_capacity(self.len);
        if let Some(root) = &self.root {
            collect(root, 0, &mut out);
        }
        out
    }
}

/// Ставит значение по номеру (`Some`) или убирает его (`None`); итог — было ли оно там. Пустые
/// узлы уходят, чтобы обход шёл только по тому, что есть.
fn put<V: Clone>(slot: &mut Option<Rc<Node<V>>>, key: usize, level: u32, value: Option<V>) -> bool {
    if level == 0 {
        let existed = matches!(slot.as_deref(), Some(Node::Leaf(_)));
        *slot = value.map(|v| Rc::new(Node::Leaf(v)));
        return existed;
    }
    if slot.is_none() {
        if value.is_none() {
            return false;
        }
        *slot = Some(Rc::new(Node::Inner(Default::default())));
    }
    let Some(rc) = slot.as_mut() else {
        return false;
    };
    let Node::Inner(children) = Rc::make_mut(rc) else {
        return false;
    };
    let existed = put(&mut children[digit(key, level - 1)], key, level - 1, value);
    if children.iter().all(Option::is_none) {
        *slot = None;
    }
    existed
}

/// Спуск по ветви 0 корня: номера остальных ветвей — в итог (`diff_keys_within`). Внешнее
/// `None` — номеров больше `limit`.
#[allow(clippy::type_complexity)]
fn descend<'a, V>(
    node: Option<&'a Rc<Node<V>>>,
    limit: usize,
    out: &mut Vec<usize>,
) -> Option<Option<&'a Rc<Node<V>>>> {
    match node.map(|n| &**n) {
        Some(Node::Inner(children)) => {
            for (d, c) in children.iter().enumerate().skip(1) {
                if let Some(c) = c {
                    if !keys_into(c, d, limit, out) {
                        return None;
                    }
                }
            }
            Some(children[0].as_ref())
        }
        _ => Some(None),
    }
}

/// Номера двух поддеревьев одного уровня, которые могут различаться (`diff_keys_within`);
/// `false` — их больше `limit`.
fn diff_into<V>(
    a: Option<&Rc<Node<V>>>,
    b: Option<&Rc<Node<V>>>,
    prefix: usize,
    limit: usize,
    out: &mut Vec<usize>,
) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) if Rc::ptr_eq(x, y) => true,
        (Some(x), None) | (None, Some(x)) => keys_into(x, prefix, limit, out),
        (Some(x), Some(y)) => match (&**x, &**y) {
            (Node::Inner(cx), Node::Inner(cy)) => (0..FAN).all(|d| {
                diff_into(
                    cx[d].as_ref(),
                    cy[d].as_ref(),
                    (prefix << BITS) | d,
                    limit,
                    out,
                )
            }),
            _ => {
                out.push(prefix);
                out.len() <= limit
            }
        },
    }
}

/// Все номера поддерева; `false` — их больше `limit`.
fn keys_into<V>(node: &Node<V>, prefix: usize, limit: usize, out: &mut Vec<usize>) -> bool {
    match node {
        Node::Leaf(_) => {
            out.push(prefix);
            out.len() <= limit
        }
        Node::Inner(children) => children.iter().enumerate().all(|(d, c)| match c {
            Some(c) => keys_into(c, (prefix << BITS) | d, limit, out),
            None => true,
        }),
    }
}

fn collect<'a, V>(node: &'a Node<V>, prefix: usize, out: &mut Vec<(usize, &'a V)>) {
    match node {
        Node::Leaf(v) => out.push((prefix, v)),
        Node::Inner(children) => {
            for (d, c) in children.iter().enumerate() {
                if let Some(c) = c {
                    collect(c, (prefix << BITS) | d, out);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PMap;
    use std::collections::BTreeMap;

    /// Отображение ведёт себя как `BTreeMap`, а копия не меняется вместе с оригиналом.
    #[test]
    fn behaves_like_a_map_and_copies_stay_apart() {
        let mut m: PMap<u64> = PMap::default();
        let mut model: BTreeMap<usize, u64> = BTreeMap::new();
        let mut copies: Vec<(PMap<u64>, BTreeMap<usize, u64>)> = Vec::new();
        let mut x: u64 = 12345;
        for step in 0..20_000u64 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let key = match x % 4 {
                0 => (x >> 8) as usize % 50,
                1 => (x >> 8) as usize % 5000,
                2 => (x >> 8) as usize,
                _ => 0,
            };
            match (x >> 3) % 3 {
                0 | 1 => {
                    m.insert(key, step);
                    model.insert(key, step);
                }
                _ => {
                    m.remove(key);
                    model.remove(&key);
                }
            }
            if let Some(v) = m.get_mut(key) {
                *v += 1;
            }
            if let Some(v) = model.get_mut(&key) {
                *v += 1;
            }
            if step % 997 == 0 {
                copies.push((m.clone(), model.clone()));
            }
            assert_eq!(m.len(), model.len());
            assert_eq!(m.get(key), model.get(&key));
        }
        copies.push((m, model));
        for (m, model) in &copies {
            let got: Vec<(usize, u64)> = m.entries().into_iter().map(|(k, v)| (k, *v)).collect();
            let want: Vec<(usize, u64)> = model.iter().map(|(k, v)| (*k, *v)).collect();
            assert_eq!(got, want);
        }
        // различия копий: каждый номер, где копии расходятся, есть в итоге, а у одной и той
        // же копии итог пуст
        for (i, (a, ma)) in copies.iter().enumerate() {
            assert!(a.diff_keys(a).is_empty());
            for (b, mb) in &copies[i + 1..] {
                let d: std::collections::BTreeSet<usize> = a.diff_keys(b).into_iter().collect();
                let keys: std::collections::BTreeSet<usize> =
                    ma.keys().chain(mb.keys()).copied().collect();
                for k in keys {
                    if ma.get(&k) != mb.get(&k) {
                        assert!(
                            d.contains(&k),
                            "номер {} расходится, а в различиях его нет",
                            k
                        );
                    }
                }
                assert_eq!(d, b.diff_keys(a).into_iter().collect());
            }
        }
    }

    /// Копия, изменённая в нескольких местах, отличается от исходной только там, сколько бы
    /// номеров ни было в отображении.
    #[test]
    fn differences_cost_what_changed() {
        let mut a: PMap<u64> = PMap::default();
        for k in 0..100_000 {
            a.insert(k, k as u64);
        }
        let mut b = a.clone();
        b.insert(7, 0);
        b.remove(70_000);
        b.insert(250_000, 1);
        let d = a.diff_keys(&b);
        assert!(d.contains(&7) && d.contains(&70_000) && d.contains(&250_000));
        assert!(d.len() <= 3 * super::FAN, "различий {}", d.len());
        // далеко разошедшиеся копии: обход прерывается на пределе
        let fresh: PMap<u64> = PMap::default();
        let mut out = Vec::new();
        assert!(!a.diff_keys_within(&fresh, 10, &mut out));
        assert!(out.len() <= 11);
        let mut out = Vec::new();
        assert!(a.diff_keys_within(&b, 10, &mut out));
    }
}
