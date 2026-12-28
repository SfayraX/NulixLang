#!/usr/bin/env python3
"""Сверка проверщика обобщённого IR с rustc на случайных программах (шаг 4, часть 3).

Правила интерфейсов, реализаций и ограничений (`spec/core-interfaces.md`, раздел 3) взяты такими
же, как в Rust, — поэтому rustc служит независимым оракулом: одна и та же программа пишется на IR
и на Rust, и вердикты обязаны совпасть в обе стороны.

Программа растёт по одному объявлению или инструкции. Принятое проверщиком остаётся, отвергнутое
откладывается вместе с тем, что было до него, и убирается: так у каждой отвергнутой программы ровно
одна ошибка, а принятая накапливает всё, что вошло. Затем rustc судит и отложенные, и итог.

Что сверяется: типы и интерфейсы с параметрами и ограничениями, требуемые интерфейсы, реализации —
общие, частичные и для любого типа, — пересечения (E0119, E0592), параметры (E0207, E0392), полнота
и сигнатуры (E0046, E0053), простота (E0204), ограничения в записанных типах и вызовах (E0277),
поиск реализаций, который не кончается (E0275), рекурсия типов (E0072).

Где проверщик строже по решению архитектора: реализации пересекаются по заголовкам, без учёта
ограничений. rustc принимает `impl<T: A> I for T` и `impl I for P`, если знает, что `P: A` не
выполнено. Такие программы считаются отдельно: без ограничений у реализаций rustc обязан дать
E0119 или E0592. Мягче — в одном: если `T: I` обещано ограничением, реализации проверщик не ищет, а
прежний решатель rustc ищет и на бесконечном поиске даёт E0275; тогда решает новый
(`-Znext-solver`). Сигнатуры метода интерфейса и реализации совпадают целиком, а rustc разрешает методу
реализации требовать от параметра меньше. Требований в Rust нет, и здесь они не сверяются: у всех
функций `uses (crash)`.

Запуск из корня репозитория, нужен rustc:
    python3 tools/verifier/cmp_rustc.py --n 200 --seed 1
    python3 tools/verifier/cmp_rustc.py --n 2000 --seed 2 --accepted
Собирает пример `verify_file`; расхождения печатает и сохраняет в --out.
"""
import argparse
import concurrent.futures
import os
import random
import re
import subprocess
import sys
import tempfile

# ── типы: ('i64',), ('u8',), ('()',), ('tup', …), ('arr', t, n), ('S', k, …), ('P', имя), ('Self',)


def ty(t, rust):
    k = t[0]
    if k in ('i64', 'u8', '()', 'bool'):
        return k
    if k == 'Order':
        return 'Order' if rust else 'std.Order'
    if k == 'tup':
        return '(' + ', '.join(ty(x, rust) for x in t[1:]) + ')'
    if k == 'arr':
        return f'[{ty(t[1], True)}; {t[2]}]' if rust else f'Array[{ty(t[1], False)}, {t[2]}]'
    if k == 'S':
        return f'S{t[1]}' + args(t[2:], rust)
    if k == 'P':
        return t[1]
    return 'Self'


def args(ts, rust):
    if not ts:
        return ''
    inner = ', '.join(ty(t, rust) for t in ts)
    return f'::<{inner}>' if rust == 'turbo' else f'<{inner}>' if rust else f'[{inner}]'


def iface(i, rust):
    """Интерфейс с аргументами: (имя, …); у интерфейса прелюдии имя — из `STD`."""
    name = i[0] if rust or i[0] not in STD else 'std.' + i[0]
    return name + args(i[1:], rust)


# Методы языковых интерфейсов: имя, параметры с режимами и результат; у `From` аргумент — `X`.
STD = {
    'Copy': [],
    'Eq': [('eq', [(('Self',), 'read'), (('Self',), 'read')], ('bool',))],
    'Ord': [('cmp', [(('Self',), 'read'), (('Self',), 'read')], ('Order',))],
    'From': [('from', [(('P', 'X'), 'take')], ('Self',))],
}

# То же на Rust — своими трейтами, чтобы у чисел с точкой и `()` не было лишних реализаций.
# Правило для кортежей и массивов у проверщика встроено.
STD_RUST = """#![allow(warnings)]
fn mk<T>() -> T { loop {} }
fn cp<T: Copy>(x: &T) -> T { *x }
#[derive(Clone, Copy)] enum Order { Less, Equal, Greater }
trait Eq: Sized { fn eq(this: &Self, p1: &Self) -> bool; }
trait Ord: Eq + Sized { fn cmp(this: &Self, p1: &Self) -> Order; }
trait From<X>: Sized { fn from(this: X) -> Self; }
impl<X> From<X> for X { fn from(this: X) -> X { this } }
""" + ''.join(f"""impl{g} Eq for {t} {{ fn eq(this: &Self, p1: &Self) -> bool {{ loop {{}} }} }}
impl{g.replace('Eq', 'Ord')} Ord for {t} {{ fn cmp(this: &Self, p1: &Self) -> Order {{ loop {{}} }} }}
""" for g, t in [('', 'i64'), ('', 'u8'), ('<A: Eq, B: Eq>', '(A, B)'), ('<A: Eq, const N: usize>', '[A; N]')])


def generics(gs, rust, bounds=True):
    """Параметры: [(имя, [интерфейс, …]), …]."""
    if not gs:
        return ''
    sep = ' + ' if rust else ' and '
    out = [n + (': ' + sep.join(iface(b, rust) for b in bs) if bs and bounds else '')
           for n, bs in gs]
    return ('<%s>' if rust else '[%s]') % ', '.join(out)


def subst(t, s):
    if t[0] == 'P':
        return s.get(t[1], t)
    if t[0] == 'Self':
        return s.get('Self', t)
    return tuple(subst(x, s) if isinstance(x, tuple) else x for x in t)


def subst_iface(i, s):
    return (i[0],) + tuple(subst(a, s) for a in i[1:])


MODES = {'read': ('', '&'), 'take': (' take', '')}


class Gen:
    """Состояние программы: объявления по порядку, каждое — словарь."""

    def __init__(self, rng):
        self.r = rng
        self.structs, self.traits, self.impls, self.inherent, self.funcs = [], [], [], [], []
        self.body = []
        self.n = 0

    def fresh(self, p):
        self.n += 1
        return f'{p}{self.n}'

    # ── случайные части ──

    def type(self, scope, depth=2):
        """Тип в области `scope` — имена параметров; 'Self' — если есть."""
        r = self.r
        leaf = [('i64',), ('u8',)] + [('P', n) if n != 'Self' else ('Self',) for n in scope] * 3
        k = r.random()
        if depth == 0 or k < 0.45:
            return r.choice(leaf)
        if k < 0.55:
            return ('tup', self.type(scope, depth - 1), self.type(scope, depth - 1))
        if k < 0.6:
            return ('arr', self.type(scope, depth - 1), r.choice([0, 2]))
        if k < 0.63:
            return ('()',)
        if not self.structs:
            return r.choice(leaf)
        s = r.choice(self.structs)
        return ('S', s['k']) + tuple(self.type(scope, depth - 1) for _ in s['gs'])

    def iface(self, scope, depth=1, among=None):
        r = self.r
        among = self.traits if among is None else among
        if not among or r.random() < 0.3:
            std = r.choice(['Copy', 'Copy', 'Eq', 'Eq', 'Ord', 'From'])
            return (std, self.type(scope, depth)) if std == 'From' else (std,)
        t = r.choice(among)
        return (t['name'],) + tuple(self.type(scope, depth) for _ in t['gs'])

    def params(self, prefix, most, outer=(), some=0.5):
        """Параметры с ограничениями; ограничение видит весь свой список."""
        names = [self.fresh(prefix) for _ in range(self.r.randint(0, most))]
        scope = list(outer) + names
        return [(n, [self.iface(scope) for _ in range(self.r.choice([1, 1, 2]))]
                 if self.r.random() < some else []) for n in names]

    # ── предложения ──

    def propose(self):
        r = self.r
        kind = r.choices(['struct', 'trait', 'impl', 'std', 'inherent', 'func', 'stmt'],
                         [2, 2, 6, 3, 2, 3, 6])[0]
        for _ in range(5):
            where, item = getattr(self, 'new_' + kind)()
            # параметр, которого нет в заголовке реализации (E0207), — изредка
            head = [item['for'], *(item['iface'] or ())[1:]] if where in ('impls', 'inherent') else []
            lost = head and any(not any(mentions(t, n) for t in head) for n, _ in item['gs'])
            if not lost or r.random() < 0.05:
                break
        return where, item

    def new_struct(self):
        gs = self.params('T', 2, some=0.3)
        scope = [n for n, _ in gs]
        fields = [self.type(scope) for _ in range(self.r.randint(0, 2))]
        # обычно каждый параметр назван в полях
        if self.r.random() < 0.9:
            fields += [('P', n) for n in scope if not any(mentions(f, n) for f in fields)]
        s = {'k': len(self.structs), 'gs': gs, 'fields': fields, 'enum': self.r.random() < 0.3}
        if self.structs and self.r.random() < 0.06:
            # поле ведёт к типу, который объявлен позже или к самому себе
            s['fields'] = fields + [('S', s['k']) + tuple(('P', n) for n in scope)]
        return ('structs', s)

    def new_trait(self):
        gs = self.params('X', 2, ['Self'], some=0.25)
        scope = ['Self'] + [n for n, _ in gs]
        supers = [self.iface(scope) for _ in range(self.r.choice([0, 0, 1, 1, 2]))]
        t = {'name': f'I{len(self.traits)}', 'gs': gs, 'supers': supers, 'methods': []}
        for _ in range(self.r.choice([0, 1, 1, 2])):
            m = self.method(self.fresh('m'), scope)
            m['default'] = self.r.random() < 0.4
            t['methods'].append(m)
        for m in t['methods']:
            if m['default']:
                m['body'] = self.stmts(scope, self.r.randint(0, 2), t)
        return ('traits', t)

    def method(self, name, scope):
        gs = self.params('Y', 1, scope, some=0.5)
        inner = scope + [n for n, _ in gs]
        ps = [(('Self',), self.r.choice(['read', 'take']))]
        ps += [(self.type(inner, 1), self.r.choice(['read', 'take']))
               for _ in range(self.r.randint(0, 1))]
        return {'name': name, 'gs': gs, 'params': ps, 'result': self.type(inner, 1), 'body': []}

    def head(self):
        """Параметры реализации и тип, для которого она пишется."""
        r = self.r
        gs = self.params('U', 2, some=0.5)
        scope = [n for n, _ in gs]
        k = r.random()
        if k < 0.15 and scope:
            return gs, ('P', scope[0])
        if k < 0.75 and self.structs:
            s = r.choice(self.structs)
            return gs, ('S', s['k']) + tuple(
                ('P', r.choice(scope)) if scope and r.random() < 0.7 else self.type(scope, 1)
                for _ in s['gs'])
        return gs, self.type(scope, 1)

    def new_impl(self):
        if not self.traits:
            return self.new_trait()
        gs, target = self.head()
        scope = [n for n, _ in gs]
        if gs and self.r.random() < 0.1:
            # `Self` в ограничении — сам тип реализации
            gs[self.r.randrange(len(gs))][1].append(self.iface(scope + ['Self']))
        t = self.r.choice(self.traits)
        if self.r.random() < 0.08:
            # требуемый интерфейс для всех, кто реализует тот, что его требует
            below = [(s, i) for s in self.traits for i in s['supers'] if i[0] not in STD]
            if below:
                s, i = self.r.choice(below)
                names = {n: ('P', self.fresh('U')) for n, _ in s['gs']}
                gs = [(u, [(s['name'],) + tuple(names.values())]) for u in [self.fresh('U')]]
                gs += [(u[1], []) for u in names.values()]
                target = ('P', gs[0][0])
                sub = {'Self': target, **names}
                t = next(t for t in self.traits if t['name'] == i[0])
                return ('impls', self.fill(gs, subst_iface(i, sub), target, t))
        i = (t['name'],) + tuple(
            ('P', self.r.choice(scope)) if scope and self.r.random() < 0.5 else self.type(scope, 1)
            for _ in t['gs'])
        return ('impls', self.fill(gs, i, target, t))

    def fill(self, gs, i, target, t):
        """Реализация интерфейса `t` с методами; изредка — с одной ошибкой в них."""
        scope = [n for n, _ in gs]
        s = {'Self': target, **{n: a for (n, _), a in zip(t['gs'], i[1:])}}
        methods = []
        for m in t['methods']:
            if m['default'] and self.r.random() < 0.6:
                continue
            fresh = {n: ('P', self.fresh('Z')) for n, _ in m['gs']}
            u = {**s, **fresh}
            methods.append({
                'name': m['name'],
                'gs': [(fresh[n][1], [subst_iface(b, u) for b in bs]) for n, bs in m['gs']],
                'params': [(subst(p, u), mode) for p, mode in m['params']],
                'result': subst(m['result'], u),
            })
        for m in methods:
            m['body'] = self.stmts(scope + [n for n, _ in m['gs']], self.r.choice([0, 0, 1]))
        im = {'gs': gs, 'iface': i, 'for': target, 'methods': methods}
        k = self.r.random()
        if methods and k < 0.08:
            methods.pop()
        elif methods and k < 0.14:
            m = self.r.choice(methods)
            j = self.r.randrange(len(m['params']))
            m['params'][j] = (self.type(scope, 1), m['params'][j][1])
        elif methods and k < 0.18:
            self.r.choice(methods)['result'] = self.type(scope, 1)
        elif methods and k < 0.22:
            m = self.r.choice(methods)
            j = self.r.randrange(len(m['params']))
            m['params'][j] = (m['params'][j][0], 'take' if m['params'][j][1] == 'read' else 'read')
        elif k < 0.3 and any(m['gs'] for m in methods):
            m = self.r.choice([m for m in methods if m['gs']])
            m['gs'] = [(n, bs[1:] if bs else [self.iface(scope)]) for n, bs in m['gs']]
            im['bounds'] = 'изменены'
        return im

    def new_std(self):
        """Реализация языкового интерфейса."""
        if not self.structs:
            return self.new_struct()
        std = self.r.choice(['Copy', 'Copy', 'Eq', 'Eq', 'Ord', 'From'])
        s = self.r.choice(self.structs)
        gs = [(self.fresh('U'), [(std if std != 'From' else 'Copy',)] if self.r.random() < 0.7 else
               [self.iface([])] if self.r.random() < 0.3 else []) for _ in s['gs']]
        target = ('S', s['k']) + tuple(('P', n) for n, _ in gs)
        if self.r.random() < 0.15:
            gs, target = [], ('S', s['k']) + tuple(self.type([], 1) for _ in s['gs'])
        scope = [n for n, _ in gs]
        i = (std, self.type(scope, 1)) if std == 'From' else (std,)
        sub = {'Self': target, 'X': i[-1]}
        methods = [{'name': name, 'gs': [], 'params': [(subst(p, sub), mode) for p, mode in ps],
                    'result': subst(result, sub), 'body': []} for name, ps, result in STD[std]]
        return ('impls', {'gs': gs, 'iface': i, 'for': target, 'methods': methods})

    def new_inherent(self):
        gs, target = self.head()
        if self.inherent and self.r.random() < 0.4:
            # тот же тип, что у прежних собственных методов: заголовки могут пересечься
            target = self.r.choice(self.inherent)['for']
            target = target[:2] + tuple(
                ('P', gs[0][0]) if gs and self.r.random() < 0.4 else self.type([n for n, _ in gs], 1)
                for _ in target[2:])
        if target[0] != 'S':
            return self.new_struct()
        scope = [n for n, _ in gs]
        m = self.method(f'own{self.r.randint(0, 2)}', scope + ['Self'])
        m['body'] = self.stmts(scope + ['Self'] + [n for n, _ in m['gs']], self.r.choice([0, 1]))
        return ('inherent', {'gs': gs, 'iface': None, 'for': target, 'methods': [m]})

    def new_func(self):
        gs = self.params('T', 2, some=0.8)
        scope = [n for n, _ in gs]
        ps = [(self.type(scope, 2), self.r.choice(['read', 'take']))
              for _ in range(self.r.randint(0, 2))]
        f = {'name': f'f{len(self.funcs)}', 'gs': gs, 'params': ps, 'result': ('()',), 'body': []}
        f['body'] = self.stmts(scope, self.r.randint(0, 3), bounds=dict(gs))
        return ('funcs', f)

    def new_stmt(self):
        return ('body', self.stmt([], None, {}))

    # ── инструкции: каждая берёт значения из `mk` и сама их отдаёт ──

    def stmts(self, scope, n, trait=None, bounds=None):
        return [self.stmt(scope, trait, bounds or {}) for _ in range(n)]

    def stmt(self, scope, trait, bounds):
        """Вызов функции, метода интерфейса или собственного метода, копия или запись типа."""
        r = self.r
        k = r.random()
        if k < 0.3 and self.funcs:
            f = r.choice(self.funcs)
            ts = [self.type(scope, 1) for _ in f['gs']]
            return ('call', f['name'], None, None, ts, f, {n: t for (n, _), t in zip(f['gs'], ts)})
        if k < 0.7 and (self.traits or trait):
            t = r.choice(self.traits + ([trait] * 3 if trait else []))
            among = [t]
            # у параметра чаще зовут метод того, что обещает его ограничение
            subject = self.type(scope, 1)
            promised = [(p, b) for p, bs in bounds.items() for b in bs if b[0] not in STD]
            i = None
            if promised and r.random() < 0.6:
                p, i = r.choice(promised)
                subject = ('P', p)
                t = next(t for t in self.traits if t['name'] == i[0])
            elif trait is not None and t is trait and r.random() < 0.8:
                subject, i = ('Self',), (t['name'],) + tuple(('P', n) for n, _ in t['gs'])
            elif self.impls and r.random() < 0.6:
                im = r.choice(self.impls)
                if im['iface'][0] not in STD:
                    s = {n: self.type(scope, 1) for n, _ in im['gs']}
                    subject, i = subst(im['for'], s), subst_iface(im['iface'], s)
                    t = next((t for t in self.traits if t['name'] == i[0]), t)
            if i is None or i[0] != t['name']:
                i = self.iface(scope, among=among)
                if i[0] in STD:
                    i = (t['name'],) + tuple(self.type(scope, 1) for _ in t['gs'])
            if t['methods']:
                m = r.choice(t['methods'])
                ts = [self.type(scope, 1) for _ in m['gs']]
                s = {'Self': subject, **{n: a for (n, _), a in zip(t['gs'], i[1:])},
                     **{n: a for (n, _), a in zip(m['gs'], ts)}}
                return ('call', m['name'], subject, i, ts, m, s)
        if k < 0.78 and self.inherent:
            im = r.choice(self.inherent)
            s = {n: self.type(scope, 1) for n, _ in im['gs']}
            target = subst(im['for'], s)
            m = im['methods'][0]
            ts = [self.type(scope, 1) for _ in m['gs']]
            s = {**s, 'Self': target, **{n: a for (n, _), a in zip(m['gs'], ts)}}
            return ('call', m['name'], target, None, ts, m, s)
        if k < 0.9:
            return ('copy', self.type(scope, 2))
        return ('local', self.type(scope, 2))

    # ── запись ──

    def show_body(self, body, rust, pad):
        out = []
        for j, s in enumerate(body):
            x = f'v{j}_'
            if s[0] == 'local':
                t = ty(s[1], rust)
                out += [f'let {x}0: {t} = mk::<{t}>();'] if rust else [
                    f'{x}0: {t} = call mk[{t}]()', f'drop {x}0']
            elif s[0] == 'copy':
                t = ty(s[1], rust)
                out += [f'let {x}0: {t} = mk::<{t}>();', f'let {x}1: {t} = cp::<{t}>(&{x}0);'] if rust else [
                    f'{x}0: {t} = call mk[{t}]()', f'{x}1: {t} = copy {x}0', f'drop {x}0', f'drop {x}1']
            else:
                _, name, subject, i, ts, f, sub = s
                given, after = [], []
                for a, (p, mode) in enumerate(f['params']):
                    t = ty(subst(p, sub), rust)
                    v = f'{x}{a}'
                    out.append(f'let {v}: {t} = mk::<{t}>();' if rust else f'{v}: {t} = call mk[{t}]()')
                    if rust:
                        given.append(('&' if mode == 'read' else '') + v)
                    else:
                        given.append(('borrow ' if mode == 'read' else 'move ') + v)
                        after += [f'drop {v}'] if mode == 'read' else []
                res = ty(subst(f['result'], sub), rust)
                if rust:
                    path = (f'<{ty(subject, True)} as {iface(i, True)}>::' if i else
                            f'<{ty(subject, True)}>::' if subject else '')
                    out.append(f'let {x}r: {res} = {path}{name}{args(ts, "turbo")}({", ".join(given)});')
                else:
                    path = (f'({ty(subject, False)} as {iface(i, False)}).' if i else
                            f'({ty(subject, False)}).' if subject else '')
                    out.append(f'{x}r: {res} = call {path}{name}{args(ts, False)}({", ".join(given)})')
                    out += after + [f'drop {x}r']
        return ''.join(pad + line + '\n' for line in out)

    def show_func(self, f, rust, pad, body=True, named=None, vis=''):
        """Функция или метод; первый параметр метода — self."""
        ps = []
        for j, (p, mode) in enumerate(f['params']):
            n = 'self' if named and j == 0 else f'p{j}'
            ps.append(f'{n}: {MODES[mode][1]}{ty(p, True)}' if rust else
                      f'{n}: {ty(p, False)}{MODES[mode][0]}')
        res = ty(f['result'], rust)
        if rust:
            # self в Rust бывает только своего типа, поэтому параметр назван иначе
            ps = [p.replace('self:', 'this:', 1) for p in ps]
            head = f'{pad}{vis}fn {f["name"]}{generics(f["gs"], True)}({", ".join(ps)}) -> {res}'
            if not body:
                return head + ';\n'
            return head + ' {\n' + self.show_body(f['body'], True, pad + '  ') + pad + '  loop {}\n' + pad + '}\n'
        arrow = '' if res == '()' else f' -> {res}'
        head = f'{pad}func {f["name"]}{generics(f["gs"], False)}({", ".join(ps)}){arrow}'
        if not body:
            return head + '\n'
        return (head + ' uses (crash) {\n' + self.show_body(f['body'], False, pad + '  ')
                + pad + '  crash "нет"\n' + pad + '}\n')

    def show(self, rust, bounds=True):
        out = []
        if rust:
            out.append(STD_RUST)
        else:
            out.append('ir 1\n\nfunc mk[T]() -> T uses (crash) {\n  crash "нет"\n}\n')
        for s in self.structs:
            fs = [ty(f, rust) for f in s['fields']]
            if s['enum']:
                # у последнего варианта значения с именами, если их два
                named = fs[-2:] if len(fs) > 2 else []
                vs = [f'V{j}({f})' for j, f in enumerate(fs[:len(fs) - len(named)])] + ['No']
                if named:
                    inner = ', '.join(f'x{j}: {f}' for j, f in enumerate(named))
                    vs.append(f'Two {{ {inner} }}' if rust else f'Two({inner})')
                word, fs = 'enum', ', '.join(vs)
            else:
                word, fs = 'struct', ', '.join(f'x{j}: {f}' for j, f in enumerate(fs))
            out.append(f'{word} S{s["k"]}{generics(s["gs"], rust)} {{ {fs} }}\n')
        for t in self.traits:
            sep = ' + ' if rust else ' and '
            supers = [iface(i, rust) for i in t['supers']] + (['Sized'] if rust else [])
            head = ('trait ' if rust else 'interface ') + t['name'] + generics(t['gs'], rust)
            head += (': ' + sep.join(supers)) if supers else ''
            ms = ''.join(self.show_func(m, rust, '  ', m['default'], True) for m in t['methods'])
            out.append(f'{head} {{\n{ms}}}\n')
        for im in self.impls + self.inherent:
            gs, target = generics(im['gs'], rust, bounds), ty(im['for'], rust)
            if im['iface'] == ('Copy',) and rust:
                out.append(f'impl{gs} Clone for {target} {{ fn clone(&self) -> Self {{ loop {{}} }} }}\n')
            of = iface(im['iface'], rust) + ' for ' if im['iface'] else ''
            ms = ''.join(self.show_func(m, rust, '  ', True, True) for m in im['methods'])
            out.append(f'impl{gs} {of}{target} {{\n{ms}}}\n')
        for f in self.funcs:
            out.append(self.show_func(f, rust, ''))
        test = {'name': 'main', 'gs': [], 'params': [], 'result': ('()',), 'body': self.body}
        out.append(self.show_func(test, rust, ''))
        return '\n'.join(out)


def mentions(t, name):
    return t == ('P', name) or any(isinstance(x, tuple) and mentions(x, name) for x in t)


# ── вердикты ──

# предел для одного запуска rustc: байты и секунды
RUSTC_MEMORY = 1_500_000_000
RUSTC_TIME = 15


def verify(exe, path, text):
    """Почему проверщик отверг модуль; `None` — принял. Упавший проверщик ничего не отверг: сверка
    останавливается, а модуль остаётся рядом с временными файлами."""
    with open(path, 'w', encoding='utf-8') as f:
        f.write(text)
    r = subprocess.run([exe, path], capture_output=True, text=True)
    if 'verify: принято' in r.stdout:
        return None
    m = re.search(r'verify: отвергнуто «(.*)» за', r.stdout, re.S)
    if m:
        return m[1]
    kept = os.path.join(tempfile.gettempdir(), 'cmp_rustc_no_verdict.ir')
    with open(kept, 'w', encoding='utf-8') as f:
        f.write(text)
    raise RuntimeError(f'проверщик не дал вердикта, код {r.returncode}, модуль — {kept}\n{r.stdout[-300:]}{r.stderr[-700:]}')


def rustc(path, text, solver=()):
    """Коды ошибок rustc; пусто — принято; `None` — не ответил: не хватило памяти или времени."""
    with open(path, 'w', encoding='utf-8') as f:
        f.write(text)
    # на растущих без конца типах rustc съедает всю память
    r = subprocess.run(['prlimit', f'--as={RUSTC_MEMORY}', 'timeout', str(RUSTC_TIME),
                        'rustc', *solver, '--edition', '2021', '--crate-type', 'lib', '--emit=metadata',
                        '-o', path + '.rmeta', path], capture_output=True, text=True,
                       env={**os.environ, 'RUSTC_BOOTSTRAP': '1'} if solver else None)
    if r.returncode == 0:
        return []
    codes = sorted(set(re.findall(r'^error\[(E\d+)\]', r.stderr, re.M)))
    if codes:
        return codes
    if r.returncode != 1:
        return None
    return ['без кода: ' + r.stderr.strip().split('\n')[0]]


def grow(exe, seed, steps, tmp, rejected=True):
    """Одна программа: отвергнутые шаги и итог — (что ждём, отказ проверщика, IR, Rust, (Rust без
    ограничений у реализаций, изменены ли ограничения метода реализации))."""
    g = Gen(random.Random(seed))
    path = os.path.join(tmp, f'{seed}.ir')
    out = []
    for _ in range(steps):
        where, item = g.propose()
        getattr(g, where).append(item)
        why = verify(exe, path, g.show(False))
        if why is not None:
            changed = where == 'impls' and 'bounds' in item
            if rejected:
                out.append((False, why, g.show(False), g.show(True), (g.show(True, bounds=False), changed)))
            getattr(g, where).pop()
    out.append((True, None, g.show(False), g.show(True), None))
    return out


def judge(case, path):
    accepted, why, _, rust, more = case
    codes = rustc(path, rust)
    if codes is None:
        # отказ проверщика это не подтверждает и не опровергает, а принятая программа подозрительна
        return 'РАСХОЖДЕНИЕ: rustc не ответил на принятое' if accepted else 'rustc не ответил на отвергнутое'
    if accepted and codes == ['E0275'] and rustc(path, rust, ['-Znext-solver=globally']) == []:
        # прежний решатель rustc ищет и среди реализаций, когда хватает ограничения параметра
        return 'мягче: прежний решатель rustc переполняется (E0275), новый принимает'
    if accepted:
        return 'совпало: принято' if not codes else f'РАСХОЖДЕНИЕ: rustc отвергает {codes}'
    if codes:
        return 'совпало: отвергнуто'
    bare, changed = more
    if re.search(r'\((E0119|E0592)\)', why):
        # решение: пересечение — по заголовкам; без ограничений его видит и rustc
        if {'E0119', 'E0592'} & set(rustc(path, bare) or []):
            return 'строже по решению: заголовки пересекаются'
    if changed and 'не те, что у интерфейса' in why:
        # решение: сигнатуры совпадают; Rust разрешает методу реализации требовать меньше
        return 'строже по решению: у метода реализации меньше ограничений'
    return 'РАСХОЖДЕНИЕ: rustc принимает'


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--n', type=int, default=100, help='сколько программ')
    ap.add_argument('--seed', type=int, default=1)
    ap.add_argument('--steps', type=int, default=40, help='сколько шагов растёт программа')
    ap.add_argument('--jobs', type=int, default=os.cpu_count())
    ap.add_argument('--repo', default='.')
    ap.add_argument('--out', default=None, help='куда сохранить расхождения')
    ap.add_argument('--accepted', action='store_true',
                    help='судить только итоговые программы: дыра — в принятом, а отказов в 30 раз больше')
    ap.add_argument('--exe', help='готовый `verify_file`: ничего не собирать')
    a = ap.parse_args()
    crate = os.path.join(a.repo, 'compiler')
    if not a.exe:
        r = subprocess.run(['cargo', 'build', '-q', '--release', '--offline', '--example', 'verify_file'], cwd=crate)
        if r.returncode:
            sys.exit('пример не собрался')
    exe = a.exe or os.path.join(crate, 'target', 'release', 'examples', 'verify_file')
    tally, reasons, bad = {}, {}, 0
    with tempfile.TemporaryDirectory() as tmp, concurrent.futures.ThreadPoolExecutor(a.jobs) as pool:
        seeds = [a.seed * 1_000_003 + k for k in range(a.n)]
        for k, cases in enumerate(pool.map(lambda s: grow(exe, s, a.steps, tmp, not a.accepted), seeds)):
            paths = [os.path.join(tmp, f'{k}_{j}.rs') for j in range(len(cases))]
            for j, (case, verdict) in enumerate(zip(cases, pool.map(judge, cases, paths))):
                tally[verdict.split(' [')[0]] = tally.get(verdict.split(' [')[0], 0) + 1
                if case[1]:
                    code = re.findall(r'\((E\d+)\)', case[1])
                    key = code[-1] if code else re.sub(r'«.*|:.*', '', case[1])[:60]
                    reasons[key] = reasons.get(key, 0) + 1
                if verdict.startswith(('РАСХОЖДЕНИЕ', 'rustc не ответил')):
                    bad += verdict.startswith('РАСХОЖДЕНИЕ')
                    print(f'{verdict} — программа {seeds[k]}, случай {j}: {case[1]}')
                    if a.out:
                        os.makedirs(a.out, exist_ok=True)
                        for ext, text in (('ir', case[2]), ('rs', case[3])):
                            with open(os.path.join(a.out, f'{seeds[k]}_{j}.{ext}'), 'w') as f:
                                f.write(text)
    for k, v in sorted(tally.items()):
        print(f'{v:7}  {k}')
    print('отказы проверщика:', ', '.join(f'{k} {v}' for k, v in sorted(reasons.items(), key=lambda x: -x[1])))
    sys.exit(1 if bad else 0)


if __name__ == '__main__':
    main()
