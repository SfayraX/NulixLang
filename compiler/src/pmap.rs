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
    }
}
