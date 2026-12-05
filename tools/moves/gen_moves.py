#!/usr/bin/env python3
"""Генератор пар программ для сверки проверки владения Nulix (проверка исходника, `check`) с rustc.
Из комплекта повторной проверки внешнего рецензента (28 ноября 2026); флаг --tests добавлен при
переносе в репозиторий (30 ноября 2026), без него вывод тот же, что у рецензента.

Для каждого номера порождается одна функция `f` на общем подмножестве Nulix и Rust и два файла:
  $MV_ROOT/nx/pNNNNN.nx        программа на Nulix (прелюдия + функция)
  $MV_ROOT/rs/batchKKKK.rs     программы на Rust, по 40 функций в файле (строки функций — в ranges.json)

Подмножество: записи Token, Pair, Nest, перечисление Slot, массив из двух Token; параметры для чтения,
`mut` и `take`; перемещения, чтения, записи и заимствования `mut` мест и их частей; if/else, loop, while,
метки, break/continue/return; условия с перемещениями (`consume(x) > 0`, `c and consume(x) > 0`);
вызовы с двумя аргументами во всех сочетаниях режимов; match в режимах чтения, mut и take.
Простые (Copy) значения встречаются только как поле `count` и скаляры: вызовы с несколькими
аргументами не читают простое поле места, отданного как `mut` (там Nulix и Rust расходятся по замыслу
решения 30: Nulix копирует простое до вызова).

Запуск: python3 gen_moves.py ЧИСЛО_ПРОГРАММ ЗЕРНО [--tests]   (каталог — $MV_ROOT, по умолчанию /tmp/nulix_moves)
--tests — дописать к каждой программе на Nulix четыре теста, которые вызывают f при всех значениях c
и d: так программу исполняет сверка двух путей (compiler/tests/moves_paths.rs). Вердикты и строки ошибок
от этого не меняются: тесты стоят после f и проверяются после неё.
Версия генератора, из которой получены числа отчёта: зёрна 5 (8000 программ) и 6 (3000 программ).
"""
import json, os, random, shutil, sys

NX_PRE = '''@file(develop)

struct Token {
\tweight: i64
}

struct Pair {
\tleft: Token
\tright: Token
\tcount: i64
}

struct Nest {
\tpair: Pair
\tlast: Token
}

func token(w: i64) -> Token {
\tToken(weight: w)
}

func pair(a: i64, b: i64) -> Pair {
\tPair(left: token(a), right: token(b), count: 0)
}

func nest(a: i64) -> Nest {
\tNest(pair: pair(a, a), last: token(a))
}

func weight(t: Token) -> i64 {
\tt.weight
}

func total(p: Pair) -> i64 {
\tweight(p.left) + weight(p.right) + p.count
}

func total_nest(n: Nest) -> i64 {
\ttotal(n.pair) + weight(n.last)
}

func consume(take t: Token) -> i64 {
\tt.weight
}

func consume_pair(take p: Pair) -> i64 {
\ttotal(p)
}

func consume_nest(take n: Nest) -> i64 {
\ttotal_nest(n)
}

func grow(mut t: Token) {
\tt.weight += 1
}

func grow_pair(mut p: Pair) {
\tp.count += 1
}

func grow_nest(mut n: Nest) {
\tn.pair.count += 1
}

func use_i(n: i64) -> i64 {
\tn
}

enum Slot {
\tFull(Token)
\tEmpty
}

func inspect(s: Slot) -> i64 {
\tmatch s {
\t\tcase Full(t) { weight(t) }
\t\telse { 0 }
\t}
}

func consume_slot(take s: Slot) -> i64 {
\tmatch take s {
\t\tcase Full(t) { consume(t) }
\t\telse { 0 }
\t}
}

func consume_arr(take xs: Array[Token, 2]) -> i64 {
\tweight(xs[0]) + weight(xs[1])
}

func sum_arr(xs: Array[Token, 2]) -> i64 {
\tweight(xs[0]) + weight(xs[1])
}

func pt_mm(mut p: Pair, mut t: Token) {
\tp.count += 1
}

func pt_mr(mut p: Pair, t: Token) {
\tp.count += 1
}

func pt_rm(p: Pair, mut t: Token) {
\tt.weight += 1
}

func pt_rr(p: Pair, t: Token) -> i64 {
\ttotal(p) + weight(t)
}

func pt_tm(take p: Pair, mut t: Token) -> i64 {
\tt.weight += 1
\ttotal(p)
}

func pt_tr(take p: Pair, t: Token) -> i64 {
\ttotal(p) + weight(t)
}

func pt_rt(p: Pair, take t: Token) -> i64 {
\ttotal(p) + consume(t)
}

func pt_mt(mut p: Pair, take t: Token) -> i64 {
\tp.count += 1
\tconsume(t)
}

func pt_tt(take p: Pair, take t: Token) -> i64 {
\tconsume_pair(p) + consume(t)
}

'''
# Тесты для сверки двух путей (--tests): f при всех значениях c и d.
NX_TESTS = '''
test "tt" {
\tvar m = token(1)
\tlet r = f(true, true, token(2), mut m, token(3), pair(1, 2))
}

test "tf" {
\tvar m = token(1)
\tlet r = f(true, false, token(2), mut m, token(3), pair(1, 2))
}

test "ft" {
\tvar m = token(1)
\tlet r = f(false, true, token(2), mut m, token(3), pair(1, 2))
}

test "ff" {
\tvar m = token(1)
\tlet r = f(false, false, token(2), mut m, token(3), pair(1, 2))
}
'''
RS_PRE = '''#![allow(warnings)]
pub struct Token { pub weight: i64 }
pub struct Pair { pub left: Token, pub right: Token, pub count: i64 }
pub struct Nest { pub pair: Pair, pub last: Token }
fn token(w: i64) -> Token { Token { weight: w } }
fn pair(a: i64, b: i64) -> Pair { Pair { left: token(a), right: token(b), count: 0 } }
fn nest(a: i64) -> Nest { Nest { pair: pair(a, a), last: token(a) } }
fn weight(t: &Token) -> i64 { t.weight }
fn total(p: &Pair) -> i64 { weight(&p.left) + weight(&p.right) + p.count }
fn total_nest(n: &Nest) -> i64 { total(&n.pair) + weight(&n.last) }
fn consume(t: Token) -> i64 { t.weight }
fn consume_pair(p: Pair) -> i64 { total(&p) }
fn consume_nest(n: Nest) -> i64 { total_nest(&n) }
fn grow(t: &mut Token) { t.weight += 1 }
fn grow_pair(p: &mut Pair) { p.count += 1 }
fn grow_nest(n: &mut Nest) { n.pair.count += 1 }
fn use_i(n: i64) -> i64 { n }
pub enum Slot { Full(Token), Empty }
fn inspect(s: &Slot) -> i64 { match s { Slot::Full(t) => weight(t), _ => 0 } }
fn consume_slot(s: Slot) -> i64 { match s { Slot::Full(t) => consume(t), _ => 0 } }
fn consume_arr(xs: [Token; 2]) -> i64 { weight(&xs[0]) + weight(&xs[1]) }
fn sum_arr(xs: &[Token; 2]) -> i64 { weight(&xs[0]) + weight(&xs[1]) }
fn pt_mm(p: &mut Pair, t: &mut Token) { p.count += 1; }
fn pt_mr(p: &mut Pair, t: &Token) { p.count += 1; }
fn pt_rm(p: &Pair, t: &mut Token) { t.weight += 1; }
fn pt_rr(p: &Pair, t: &Token) -> i64 { total(p) + weight(t) }
fn pt_tm(p: Pair, t: &mut Token) -> i64 { t.weight += 1; total(&p) }
fn pt_tr(p: Pair, t: &Token) -> i64 { total(&p) + weight(t) }
fn pt_rt(p: &Pair, t: Token) -> i64 { total(p) + consume(t) }
fn pt_mt(p: &mut Pair, t: Token) -> i64 { p.count += 1; consume(t) }
fn pt_tt(p: Pair, t: Token) -> i64 { consume_pair(p) + consume(t) }
'''

TOKEN_PLACES = ['t', 's', 'w', 'tp', 'v.left', 'v.right', 'u.left', 'n.last', 'n.pair.left', 'n.pair.right', 'tq.left', 'tq.right', 'a[0]', 'a[1]']
PAIR_PLACES = ['v', 'u', 'n.pair', 'tq']
NEST_PLACES = ['n']
INT_PLACES = ['v.count', 'u.count', 'n.pair.count', 'tq.count']


class G:
    def __init__(self, rng):
        self.r = rng
        self.k = 0
        self.labels = []   # метки охватывающих циклов

    def fresh(self):
        self.k += 1
        return self.k

    def cond_expr(self):
        """Условие: (nx, rs)."""
        r = self.r
        roll = r.random()
        if roll < 0.55:
            c = r.choice(['c', 'd']); return c, c
        x = r.choice(TOKEN_PLACES)
        if roll < 0.70:   return f'weight({x}) > 0', f'weight(&{x}) > 0'
        if roll < 0.82:   return f'consume({x}) > 0', f'consume({x}) > 0'
        c = r.choice(['c', 'd'])
        if roll < 0.91:   return f'{c} and consume({x}) > 0', f'{c} && consume({x}) > 0'
        return f'{c} or consume({x}) > 0', f'{c} || consume({x}) > 0'

    def extra(self, k):
        r = self.r
        roll = r.random()
        if roll < 0.30:   # массив целиком
            op = r.choice(['take', 'read', 'write'])
            if op == 'take':  return (f'let r{k} = consume_arr(a)', f'let _r{k} = consume_arr(a);')
            if op == 'read':  return (f'let r{k} = sum_arr(a)', f'let _r{k} = sum_arr(&a);')
            return ('a = [token(1), token(2)]', 'a = [token(1), token(2)];')
        if roll < 0.50:   # слот целиком
            op = r.choice(['take', 'read', 'write', 'write'])
            if op == 'take':  return (f'let r{k} = consume_slot(o)', f'let _r{k} = consume_slot(o);')
            if op == 'read':  return (f'let r{k} = inspect(o)', f'let _r{k} = inspect(&o);')
            w = r.choice(['Slot.Empty', 'Slot.Full(token(1))'])
            return (f'o = {w}', 'o = ' + w.replace('.', '::') + ';')
        # вызов с двумя аргументами (запись, чтение, перемещение)
        fn = r.choice(['pt_mm', 'pt_mr', 'pt_rm', 'pt_rr', 'pt_tm', 'pt_tr', 'pt_rt', 'pt_mt', 'pt_tt'])
        P = r.choice(PAIR_PLACES)
        T = r.choice(TOKEN_PLACES)
        mode = {'m': ('mut ', '&mut '), 'r': ('', '&'), 't': ('', '')}
        a1, a2 = fn[3], fn[4]
        nx_args = f'{mode[a1][0]}{P}, {mode[a2][0]}{T}'
        rs_args = f'{mode[a1][1]}{P}, {mode[a2][1]}{T}'
        if fn in ('pt_mm', 'pt_mr', 'pt_rm'):
            return (f'{fn}({nx_args})', f'{fn}({rs_args});')
        return (f'let r{k} = {fn}({nx_args})', f'let _r{k} = {fn}({rs_args});')

    def prim(self):
        r = self.r
        k = self.fresh()
        roll = r.random()
        if roll < 0.22:
            return self.extra(k)
        roll = r.random()
        # особые параметры
        if roll < 0.10:
            op = r.choice(['read', 'take', 'write', 'mut', 'let'])
            if op == 'read':  return (f'let r{k} = weight(rp)', f'let _r{k} = weight(rp);')
            if op == 'take':  return (f'let r{k} = consume(rp)', f'let _r{k} = consume(*rp);')
            if op == 'write': return ('rp = token(1)', '*rp = token(1);')
            if op == 'mut':   return ('grow(mut rp)', 'grow(&mut *rp);')
            return (f'let m{k} = rp', f'let _m{k} = *rp;')
        if roll < 0.20:
            op = r.choice(['read', 'take', 'write', 'mut', 'let'])
            if op == 'read':  return (f'let r{k} = weight(mp)', f'let _r{k} = weight(mp);')
            if op == 'take':  return (f'let r{k} = consume(mp)', f'let _r{k} = consume(*mp);')
            if op == 'write': return ('mp = token(1)', '*mp = token(1);')
            if op == 'mut':   return ('grow(mut mp)', 'grow(&mut *mp);')
            return (f'let m{k} = mp', f'let _m{k} = *mp;')
        # обычные места
        tp = r.choice(['tok', 'tok', 'pair', 'nest', 'int'])
        op = r.choice(['take', 'take', 'read', 'read', 'write', 'write', 'mut', 'let', 'asg'])
        if tp == 'int':
            p = r.choice(INT_PLACES)
            return (f'let r{k} = use_i({p})', f'let _r{k} = use_i({p});')
        place = r.choice({'tok': TOKEN_PLACES, 'pair': PAIR_PLACES, 'nest': NEST_PLACES}[tp])
        cons = {'tok': 'consume', 'pair': 'consume_pair', 'nest': 'consume_nest'}[tp]
        rd = {'tok': 'weight', 'pair': 'total', 'nest': 'total_nest'}[tp]
        gr = {'tok': 'grow', 'pair': 'grow_pair', 'nest': 'grow_nest'}[tp]
        mk = {'tok': 'token(3)', 'pair': 'pair(1, 2)', 'nest': 'nest(5)'}[tp]
        if op == 'take':  return (f'let r{k} = {cons}({place})', f'let _r{k} = {cons}({place});')
        if op == 'read':  return (f'let r{k} = {rd}({place})', f'let _r{k} = {rd}(&{place});')
        if op == 'write': return (f'{place} = {mk}', f'{place} = {mk.replace("token", "token")};')
        if op == 'mut':   return (f'{gr}(mut {place})', f'{gr}(&mut {place});')
        if op == 'let':   return (f'let m{k} = {place}', f'let _m{k} = {place};')
        # asg: присвоить место места того же типа
        other = r.choice({'tok': TOKEN_PLACES, 'pair': PAIR_PLACES, 'nest': NEST_PLACES}[tp])
        return (f'{place} = {other}', f'{place} = {other};')

    def block(self, depth, budget, in_loop):
        r = self.r
        nx, rs = [], []
        n = r.randint(1, 3)
        for i in range(n):
            if budget[0] <= 0:
                break
            roll = r.random()
            if roll < 0.58 or depth >= 3:
                a, b = self.prim(); nx.append(a); rs.append(b); budget[0] -= 1
            elif roll < 0.76:   # if / if-else с условием
                cn, cr = self.cond_expr()
                tn, tr = self.block(depth + 1, budget, in_loop)
                diverge = r.choice(['none', 'none', 'ret', 'brk', 'cont', 'brkl', 'contl'] if in_loop else ['none', 'none', 'ret'])
                if diverge == 'ret':   tn.append('return 1');  tr.append('return 1;')
                elif diverge == 'brk': tn.append('break');      tr.append('break;')
                elif diverge == 'cont': tn.append('continue');  tr.append('continue;')
                elif diverge in ('brkl', 'contl') and self.labels:
                    l = r.choice(self.labels)
                    w = 'break' if diverge == 'brkl' else 'continue'
                    tn.append(f'{w} {l}'); tr.append(f"{w} '{l};")
                if r.random() < 0.5:
                    en, er = self.block(depth + 1, budget, in_loop)
                    nx += [f'if {cn} {{'] + ['\t' + x for x in tn] + ['} else {'] + ['\t' + x for x in en] + ['}']
                    rs += [f'if {cr} {{'] + ['    ' + x for x in tr] + ['} else {'] + ['    ' + x for x in er] + ['}']
                else:
                    nx += [f'if {cn} {{'] + ['\t' + x for x in tn] + ['}']
                    rs += [f'if {cr} {{'] + ['    ' + x for x in tr] + ['}']
                budget[0] -= 1
            elif roll < 0.84:   # match во всех трёх режимах
                mode = r.choice(['read', 'mut', 'take'])
                q = f'q{self.fresh()}'
                fn_, fr_ = self.block(depth + 1, budget, in_loop)
                if r.random() < 0.8:
                    k2 = self.fresh()
                    ops = {'read': ['weight', 'take', 'mut', 'write'], 'mut': ['weight', 'take', 'mut', 'write'], 'take': ['weight', 'take']}[mode]
                    op = r.choice(ops)
                    if op == 'weight':
                        a, b = f'let r{k2} = weight({q})', f'let _r{k2} = weight({"&" if mode == "take" else ""}{q});'
                    elif op == 'take':
                        a, b = f'let r{k2} = consume({q})', f'let _r{k2} = consume({"" if mode == "take" else "*"}{q});'
                    elif op == 'mut':
                        a, b = f'grow(mut {q})', f'grow(&mut *{q});'
                    else:
                        a, b = f'{q} = token(2)', f'*{q} = token(2);'
                    fn_.append(a); fr_.append(b)
                if r.random() < 0.25:
                    fn_.append('return 1'); fr_.append('return 1;')
                en, er = self.block(depth + 1, budget, in_loop)
                head_n = {'read': 'match o {', 'mut': 'match mut o {', 'take': 'match take o {'}[mode]
                head_r = {'read': 'match &o {', 'mut': 'match &mut o {', 'take': 'match o {'}[mode]
                nx += [head_n, f'\tcase Full({q}) {{'] + ['\t\t' + x for x in fn_] + ['\t}', '\telse {'] + ['\t\t' + x for x in en] + ['\t}', '}']
                rs += [head_r, f'    Slot::Full({q}) => {{'] + ['        ' + x for x in fr_] + ['    }', '    _ => {'] + ['        ' + x for x in er] + ['    }', '}']
                budget[0] -= 1
            else:   # цикл
                lab = None
                if r.random() < 0.35:
                    lab = f'l{self.fresh()}'
                    self.labels.append(lab)
                if r.random() < 0.6:   # loop с выходом
                    bn, br = self.block(depth + 1, budget, True)
                    if r.random() < 0.5:
                        bn = ['if d {', '\tbreak', '}'] + bn; br = ['if d {', '    break;', '}'] + br
                    else:
                        bn = bn + ['if d {', '\tbreak', '}']; br = br + ['if d {', '    break;', '}']
                    head_n = (f'{lab}: ' if lab else '') + 'loop {'
                    head_r = (f"'{lab}: " if lab else '') + 'loop {'
                else:   # while с условием
                    cn, cr = self.cond_expr()
                    bn, br = self.block(depth + 1, budget, True)
                    head_n = (f'{lab}: ' if lab else '') + f'while {cn} {{'
                    head_r = (f"'{lab}: " if lab else '') + f'while {cr} {{'
                nx += [head_n] + ['\t' + x for x in bn] + ['}']
                rs += [head_r] + ['    ' + x for x in br] + ['}']
                if lab:
                    self.labels.pop()
                budget[0] -= 1
        if not nx:
            a, b = self.prim(); nx.append(a); rs.append(b)
        return nx, rs

    def function(self, idx):
        budget = [self.r.randint(3, 11)]
        self.labels = []
        bn, br = self.block(0, budget, False)
        nx = ['func f(c: bool, d: bool, rp: Token, mut mp: Token, take tp: Token, take tq: Pair) -> i64 {',
              '\tvar v = pair(1, 2)', '\tvar u = pair(3, 4)', '\tvar n = nest(7)', '\tvar t = token(5)', '\tvar s = token(6)', '\tlet w = token(9)', '\tvar a: Array[Token, 2] = [token(1), token(2)]', '\tvar o = Slot.Full(token(8))']
        nx += ['\t' + x for x in bn] + ['\t0', '}']
        rs = [f'pub fn f{idx}(c: bool, d: bool, rp: &Token, mp: &mut Token, mut tp: Token, mut tq: Pair) -> i64 {{',
              '    let mut v = pair(1, 2);', '    let mut u = pair(3, 4);', '    let mut n = nest(7);', '    let mut t = token(5);', '    let mut s = token(6);', '    let w = token(9);', '    let mut a: [Token; 2] = [token(1), token(2)];', '    let mut o = Slot::Full(token(8));']
        rs += ['    ' + x for x in br] + ['    0', '}']
        return nx, rs


def main():
    n = int(sys.argv[1]); seed = int(sys.argv[2])
    tests = '--tests' in sys.argv[3:]
    root = os.environ.get('MV_ROOT', '/tmp/nulix_moves')
    for d in ('nx', 'rs'):
        shutil.rmtree(f'{root}/{d}', ignore_errors=True); os.makedirs(f'{root}/{d}')
    rng = random.Random(seed)
    g = G(rng)
    progs = []
    for i in range(n):
        g.k = 0
        nx, rs = g.function(i)
        progs.append((nx, rs))
        open(f'{root}/nx/p{i:05d}.nx', 'w', encoding='utf-8').write(NX_PRE + '\n'.join(nx) + '\n' + (NX_TESTS if tests else ''))
    ranges = {}
    B = 40
    for b in range(0, n, B):
        text = RS_PRE
        line = text.count('\n') + 1
        for i in range(b, min(n, b + B)):
            body = '\n'.join(progs[i][1]) + '\n'
            ranges[i] = (f'batch{b // B:04d}', line, line + body.count('\n') - 1)
            text += body
            line += body.count('\n')
        open(f'{root}/rs/batch{b // B:04d}.rs', 'w', encoding='utf-8').write(text)
    json.dump(ranges, open(f'{root}/ranges.json', 'w'))
    print('сгенерировано', n)


main()
