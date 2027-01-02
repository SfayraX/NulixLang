//! Текстовая форма IR: запись и чтение.
//!
//! `print` даёт одну каноническую запись модуля, `parse` читает её обратно без потерь:
//! `parse(&print(m)) == Ok(m)`, а для канонического текста `print(&parse(t)?) == t`.
//! Шаг 4: параметры обобщения читаются по области видимости — имя параметра типа в месте типа
//! и имя переменной требований в требованиях. Поэтому без потерь записывается модуль, где
//! параметр назван только в своей области и не делит имя с типом, интерфейсом или службой,
//! которые названы в ней, а у метода интерфейса без реализации по умолчанию нет тела.
//! Чтение допускает любые пробелы и переводы строк и комментарии от `;` до конца строки.
//! Имя пишется в обратных кавычках, если оно не из букв, цифр и `_`, начинается с цифры или
//! совпадает со словом формы или с именем скаляра: `` `copy` ``. Описание формы —
//! `spec/ir-core.md`, раздел 3 «Текстовая форма».

use crate::ir::*;
use crate::lexer::{ident_cont, ident_start};
use std::collections::HashMap;
use std::sync::OnceLock;

/// Слова текстовой формы. Имена с таким написанием пишутся в обратных кавычках.
const WORDS: &[&str] = &[
    "ir",
    "struct",
    "enum",
    "copy",
    "func",
    "test",
    "uses",
    "mut",
    "take",
    "local",
    "drop",
    "swap",
    "call",
    "if",
    "else",
    "switch",
    "case",
    "loop",
    "break",
    "continue",
    "return",
    "crash",
    "move",
    "borrow",
    "const",
    "make",
    "tuple",
    "array",
    "conv",
    "held",
    "true",
    "false",
    "Array",
    // опыт шага 3 (spec/ir-borrows.md)
    "ref",
    "end",
    "await",
    "loans",
    // шаг 4 (spec/core-interfaces.md)
    "interface",
    "impl",
    "for",
    "as",
    "Self",
    "without",
    "std",
];

fn reserved(s: &str) -> bool {
    WORDS.contains(&s) || Scalar::from_name(s).is_some()
}

fn plain(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if ident_start(c) => {}
        _ => return false,
    }
    chars.all(ident_cont) && !reserved(s)
}

// ───────── запись ─────────

/// Каноническая запись модуля.
pub fn print(m: &Module) -> String {
    let mut out = format!("ir {}\n", m.version);
    for d in &m.decls {
        out.push('\n');
        out.push_str(&decl(d));
        out.push('\n');
    }
    out
}

pub(crate) fn name(s: &str) -> String {
    if plain(s) {
        s.to_string()
    } else {
        format!("`{}`", s)
    }
}

/// Имя функции может быть составным: `Point.norm`.
fn func_name(s: &str) -> String {
    s.split('.').map(name).collect::<Vec<_>>().join(".")
}

/// Имя записи, перечисления или интерфейса: своё или прелюдии — `std.Option`. `std` — слово
/// формы, поэтому после `std.` стоит ровно одно имя, и `make std.Order.Less` читается однозначно:
/// тип `std.Order`, вариант `Less`.
fn type_name(s: &str) -> String {
    match s.strip_prefix(STD_PREFIX) {
        Some(rest) if is_prelude_name(s) => format!("{}{}", STD_PREFIX, name(rest)),
        _ => name(s),
    }
}

fn join<T>(items: &[T], f: impl Fn(&T) -> String) -> String {
    items.iter().map(f).collect::<Vec<_>>().join(", ")
}

/// Содержимое фигурных скобок в одну строку: `{ a, b }` или `{ }`.
fn braces(inner: String) -> String {
    if inner.is_empty() {
        "{ }".to_string()
    } else {
        format!("{{ {} }}", inner)
    }
}

fn field(f: &Field) -> String {
    format!("{}: {}", name(&f.name), ty(&f.ty))
}

fn decl(d: &Decl) -> String {
    match d {
        Decl::Struct(s) => format!(
            "struct {}{} {}",
            type_name(&s.name),
            generics(&s.generics),
            braces(join(&s.fields, field))
        ),
        Decl::Enum(e) => format!(
            "enum {}{} {}",
            type_name(&e.name),
            generics(&e.generics),
            braces(join(&e.variants, variant))
        ),
        Decl::Func(f) => format!("{} {}", func_sig(f, false), block(&f.body, 0)),
        Decl::Test(t) => format!("test {} {}", string(&t.name), block(&t.body, 0)),
        Decl::Interface(i) => {
            let mut head = format!("interface {}{}", type_name(&i.name), generics(&i.generics));
            if !i.supers.is_empty() {
                head.push_str(&format!(": {}", and_list(&i.supers)));
            }
            members(
                head,
                i.methods
                    .iter()
                    .map(|m| {
                        if m.default {
                            format!("{} {}", func_sig(&m.func, true), block(&m.func.body, 1))
                        } else {
                            func_sig(&m.func, true)
                        }
                    })
                    .collect(),
            )
        }
        Decl::Impl(im) => {
            let mut head = format!("impl{}", generics(&im.generics));
            if let Some(i) = &im.iface {
                head.push_str(&format!(" {} for", iface_ref(i)));
            }
            head.push_str(&format!(" {}", ty(&im.for_type)));
            members(
                head,
                im.methods
                    .iter()
                    .map(|f| format!("{} {}", func_sig(f, true), block(&f.body, 1)))
                    .collect(),
            )
        }
    }
}

/// Заголовок функции: имя, параметры обобщения, параметры, результат, требования, запреты.
/// Имя метода интерфейса или реализации — одно имя, без частей через точку.
fn func_sig(f: &Func, method: bool) -> String {
    let mut head = format!(
        "func {}{}({})",
        if method {
            name(&f.name)
        } else {
            func_name(&f.name)
        },
        generics(&f.generics),
        join(&f.params, param)
    );
    if f.result != Type::Unit {
        head.push_str(&format!(" -> {}", ty(&f.result)));
    }
    if !f.uses.is_empty() {
        head.push_str(&format!(" uses ({})", join(&f.uses, req)));
    }
    if !f.without.is_empty() {
        head.push_str(&format!(" without ({})", join(&f.without, req)));
    }
    head
}

/// Объявление с членами — методами интерфейса или реализации — по одному на строке.
fn members(head: String, items: Vec<String>) -> String {
    if items.is_empty() {
        return format!("{} {{ }}", head);
    }
    let mut out = format!("{} {{\n", head);
    for item in items {
        out.push_str(&indent(1));
        out.push_str(&item);
        out.push('\n');
    }
    out.push('}');
    out
}

/// Параметры обобщения `[T: A and B, uses E without (…)]`; без параметров — ничего.
fn generics(g: &[Generic]) -> String {
    if g.is_empty() {
        String::new()
    } else {
        format!("[{}]", join(g, generic))
    }
}

fn generic(g: &Generic) -> String {
    match g {
        Generic::Type { name: n, bounds } if bounds.is_empty() => name(n),
        Generic::Type { name: n, bounds } => format!("{}: {}", name(n), and_list(bounds)),
        Generic::Reqs { name: n, without } if without.is_empty() => format!("uses {}", name(n)),
        Generic::Reqs { name: n, without } => {
            format!("uses {} without ({})", name(n), join(without, req))
        }
    }
}

/// Ограничения через `and`: у параметра типа и у интерфейса — тех, что он требует.
fn and_list(items: &[Bound]) -> String {
    items.iter().map(bound).collect::<Vec<_>>().join(" and ")
}

/// Ограничение: интерфейс и граница требований, если она есть, — `std.Eq uses (crash)`.
fn bound(b: &Bound) -> String {
    match &b.uses {
        None => iface_ref(&b.iface),
        Some(uses) => format!("{} uses ({})", iface_ref(&b.iface), join(uses, req)),
    }
}

/// Запись типов и всего, что из них состоит. Пишется подряд в одну строку: тип бывает вложен
/// глубоко, и собирать его из строк частей на каждом уровне стоило бы квадрат от глубины.
struct Out {
    text: String,
    /// Сколько ещё знаков можно записать; у полной записи предела нет.
    room: usize,
    /// Запись не поместилась: дальше ничего не пишется.
    cut: bool,
}

/// Сколько знаков имени, типа или вызова называют слова о месте и сообщения проверщика: запись
/// бывает огромной, а место повторяется у каждого метода.
const SHOWN: usize = 200;

impl Out {
    fn text(room: usize, write: impl FnOnce(&mut Out)) -> String {
        let mut out = Out {
            text: String::new(),
            room,
            cut: false,
        };
        write(&mut out);
        if out.cut {
            out.text.push('…');
        }
        out.text
    }

    fn put(&mut self, s: &str) {
        if self.cut {
            return;
        }
        match s.char_indices().nth(self.room) {
            Some((end, _)) => {
                self.text.push_str(&s[..end]);
                self.cut = true;
            }
            None => {
                self.text.push_str(s);
                self.room -= s.chars().count();
            }
        }
    }

    fn list<T>(&mut self, items: &[T], write: impl Fn(&mut Out, &T)) {
        for (k, item) in items.iter().enumerate() {
            if self.cut {
                return;
            }
            if k > 0 {
                self.put(", ");
            }
            write(self, item);
        }
    }

    fn ty(&mut self, t: &Type) {
        if self.cut {
            return;
        }
        match t {
            Type::Scalar(s) => self.put(s.name()),
            Type::Unit => self.put("()"),
            Type::Tuple(items) => {
                self.put("(");
                self.list(items, Out::ty);
                self.put(")");
            }
            Type::Array(elem, n) => {
                self.put("Array[");
                self.ty(elem);
                self.put(&format!(", {}]", n));
            }
            Type::Named(n, args) => {
                self.put(&type_name(n));
                self.gen_args(args);
            }
            Type::Param(n) => self.put(&name(n)),
            Type::SelfType => self.put("Self"),
            Type::Ref {
                mutable,
                source,
                target,
            } => {
                self.put(if *mutable { "mut ref" } else { "ref" });
                if let Some(s) = source {
                    self.put(&format!("({})", name(s)));
                }
                self.put(" ");
                self.ty(target);
            }
        }
    }

    /// Аргументы обобщения `[i64, uses (fs)]`; без аргументов — ничего.
    fn gen_args(&mut self, args: &[GenArg]) {
        if args.is_empty() {
            return;
        }
        self.put("[");
        self.list(args, |out, a| match a {
            GenArg::Type(t) => out.ty(t),
            GenArg::Reqs(r) => {
                out.put("uses (");
                out.list(r, Out::req);
                out.put(")");
            }
        });
        self.put("]");
    }

    fn iface_ref(&mut self, r: &IfaceRef) {
        self.put(&type_name(&r.name));
        self.gen_args(&r.args);
    }

    fn req(&mut self, r: &Req) {
        match r {
            Req::Name(n) | Req::Var(n) => self.put(&name(n)),
            Req::Crash => self.put("crash"),
            Req::Method { ty, iface, method } => {
                self.put("(");
                self.ty(ty);
                self.put(" as ");
                self.iface_ref(iface);
                self.put(&format!(").{}", name(method)));
            }
        }
    }

    /// Кого вызывают: `f[…]`, `(T).m[…]` или `(T as I).m[…]`.
    fn callee(&mut self, c: &Callee) {
        let args = match c {
            Callee::Func { name: n, args } => {
                self.put(&func_name(n));
                args
            }
            Callee::Inherent { ty, method, args } => {
                self.put("(");
                self.ty(ty);
                self.put(&format!(").{}", name(method)));
                args
            }
            Callee::Iface {
                ty,
                iface,
                method,
                args,
            } => {
                self.put("(");
                self.ty(ty);
                self.put(" as ");
                self.iface_ref(iface);
                self.put(&format!(").{}", name(method)));
                args
            }
        };
        self.gen_args(args);
    }
}

pub(crate) fn iface_ref(r: &IfaceRef) -> String {
    Out::text(usize::MAX, |out| out.iface_ref(r))
}

pub(crate) fn gen_args(a: &[GenArg]) -> String {
    Out::text(usize::MAX, |out| out.gen_args(a))
}

pub(crate) fn req(r: &Req) -> String {
    Out::text(usize::MAX, |out| out.req(r))
}

fn variant(v: &Variant) -> String {
    match &v.payload {
        Payload::None => name(&v.name),
        Payload::One(t) => format!("{}({})", name(&v.name), ty(t)),
        Payload::Fields(fs) => format!("{}({})", name(&v.name), join(fs, field)),
    }
}

fn param(p: &Param) -> String {
    let mode = match p.mode {
        Mode::Read => "",
        Mode::Mut => " mut",
        Mode::Take => " take",
    };
    format!("{}: {}{}", name(&p.name), ty(&p.ty), mode)
}

/// Тип в текстовой форме.
pub(crate) fn ty(t: &Type) -> String {
    Out::text(usize::MAX, |out| out.ty(t))
}

/// Начало записи типа — для сообщений.
pub(crate) fn brief_ty(t: &Type) -> String {
    Out::text(SHOWN, |out| out.ty(t))
}

pub(crate) fn brief_iface(r: &IfaceRef) -> String {
    Out::text(SHOWN, |out| out.iface_ref(r))
}

pub(crate) fn brief_args(a: &[GenArg]) -> String {
    Out::text(SHOWN, |out| out.gen_args(a))
}

pub(crate) fn brief_req(r: &Req) -> String {
    Out::text(SHOWN, |out| out.req(r))
}

pub(crate) fn brief_callee(c: &Callee) -> String {
    Out::text(SHOWN, |out| out.callee(c))
}

/// Начало имени, как оно есть.
pub(crate) fn brief_name(n: &str) -> String {
    Out::text(SHOWN, |out| out.put(n))
}

fn indent(level: usize) -> String {
    "  ".repeat(level)
}

fn block(b: &Block, level: usize) -> String {
    if b.stmts.is_empty() {
        return "{ }".to_string();
    }
    let mut out = String::from("{\n");
    for s in &b.stmts {
        out.push_str(&indent(level + 1));
        out.push_str(&stmt(s, level + 1));
        out.push('\n');
    }
    out.push_str(&indent(level));
    out.push('}');
    out
}

fn after(s: &Option<State>) -> String {
    match s {
        Some(st) => format!(" {}", state(st)),
        None => String::new(),
    }
}

/// Состояние: `[held: …]`, а если есть живые заёмы — ещё `[loans: …]` (опыт шага 3).
fn state(s: &State) -> String {
    let mut out = if s.held.is_empty() {
        "[held:]".to_string()
    } else {
        format!("[held: {}]", join(&s.held, place))
    };
    if !s.loans.is_empty() {
        out.push_str(&format!(" [loans: {}]", join(&s.loans, loan)));
    }
    out
}

fn loan(l: &Loan) -> String {
    format!(
        "{} = {}{}",
        name(&l.name),
        if l.mutable { "mut " } else { "" },
        place(&l.place)
    )
}

fn call(callee: &Callee, args: &[Operand], awaited: bool) -> String {
    format!(
        "{}call {}({})",
        if awaited { "await " } else { "" },
        callee_text(callee),
        join(args, operand)
    )
}

pub(crate) fn callee_text(c: &Callee) -> String {
    Out::text(usize::MAX, |out| out.callee(c))
}

fn stmt(s: &Stmt, level: usize) -> String {
    match s {
        Stmt::Local { name: n, ty: t } => format!("local {}: {}", name(n), ty(t)),
        Stmt::Define {
            name: n,
            ty: t,
            value,
        } => format!("{}: {} = {}", name(n), ty(t), rhs(value)),
        Stmt::Assign { place: p, value } => format!("{} = {}", place(p), rhs(value)),
        Stmt::Drop(p) => format!("drop {}", place(p)),
        Stmt::Swap(a, b) => format!("swap {}, {}", place(a), place(b)),
        Stmt::Call {
            callee,
            args,
            awaited,
        } => call(callee, args, *awaited),
        Stmt::End(r) => format!("end {}", name(r)),
        Stmt::If {
            cond,
            then,
            otherwise,
            after: a,
        } => format!(
            "if {} {} else {}{}",
            place(cond),
            block(then, level),
            block(otherwise, level),
            after(a)
        ),
        Stmt::Switch {
            on,
            cases,
            otherwise,
            after: a,
        } => {
            let mut out = format!("switch {} ", place(on));
            if cases.is_empty() && otherwise.is_none() {
                out.push_str("{ }");
            } else {
                out.push_str("{\n");
                for c in cases {
                    out.push_str(&format!(
                        "{}case {} {}\n",
                        indent(level + 1),
                        case_label(&c.label),
                        block(&c.body, level + 1)
                    ));
                }
                if let Some(b) = otherwise {
                    out.push_str(&format!(
                        "{}else {}\n",
                        indent(level + 1),
                        block(b, level + 1)
                    ));
                }
                out.push_str(&indent(level));
                out.push('}');
            }
            out.push_str(&after(a));
            out
        }
        Stmt::Loop {
            label,
            head,
            body,
            after: a,
        } => format!(
            "loop {} {} {}{}",
            name(label),
            state(head),
            block(body, level),
            after(a)
        ),
        Stmt::Break(l) => format!("break {}", name(l)),
        Stmt::Continue(l) => format!("continue {}", name(l)),
        Stmt::Return(None) => "return".to_string(),
        Stmt::Return(Some(v)) => format!("return {}", operand(v)),
        Stmt::Crash(msg) => format!("crash {}", string(msg)),
    }
}

fn case_label(l: &CaseLabel) -> String {
    match l {
        CaseLabel::Variant(v) => name(v),
        CaseLabel::Value(c) => constant(c),
    }
}

fn rhs(r: &Rhs) -> String {
    match r {
        Rhs::Use(v) => operand(v),
        Rhs::Op { op, ty, args } => format!("{}.{}({})", op.name(), ty.name(), join(args, operand)),
        Rhs::Conv { from, to, arg } => {
            format!("conv.{}.{}({})", from.name(), to.name(), operand(arg))
        }
        Rhs::Call {
            callee,
            args,
            awaited,
        } => call(callee, args, *awaited),
        Rhs::Make {
            ty,
            targs,
            variant,
            args,
        } => {
            let mut out = format!("make {}{}", type_name(ty), gen_args(targs));
            if let Some(v) = variant {
                out.push('.');
                out.push_str(&name(v));
            }
            if let Some(a) = args {
                out.push_str(&format!("({})", join(a, arg)));
            }
            out
        }
        Rhs::Tuple(items) => format!("tuple({})", join(items, operand)),
        Rhs::Array(items) => format!("array({})", join(items, operand)),
    }
}

fn arg(a: &Arg) -> String {
    match &a.name {
        Some(n) => format!("{}: {}", name(n), operand(&a.value)),
        None => operand(&a.value),
    }
}

fn operand(v: &Operand) -> String {
    match v {
        Operand::Copy(p) => format!("copy {}", place(p)),
        Operand::Move(p) => format!("move {}", place(p)),
        Operand::Borrow(p) => format!("borrow {}", place(p)),
        Operand::BorrowMut(p) => format!("borrow mut {}", place(p)),
        Operand::Const(c) => format!("const {}", constant(c)),
    }
}

/// Место в текстовой форме — для сообщений.
pub(crate) fn place(p: &Place) -> String {
    let mut out = if p.deref {
        format!("*{}", name(&p.base))
    } else {
        name(&p.base)
    };
    for s in &p.path {
        match s {
            Seg::Field(f) => {
                out.push('.');
                out.push_str(&name(f));
            }
            Seg::Pos(i) => out.push_str(&format!(".{}", i)),
            Seg::Elem(Index::Var(v)) => out.push_str(&format!("[{}]", name(v))),
            Seg::Elem(Index::Lit(n)) => out.push_str(&format!("[{}]", n)),
        }
    }
    out
}

fn constant(c: &Const) -> String {
    match c {
        Const::Int(n) => n.to_string(),
        Const::Float(bits) => format!("{:?}", f64::from_bits(*bits)),
        Const::Bool(b) => b.to_string(),
        Const::Char(ch) => format!("'{}'", escape(&ch.to_string(), '\'')),
        Const::Unit => "()".to_string(),
    }
}

fn string(s: &str) -> String {
    format!("\"{}\"", escape(s, '"'))
}

fn escape(s: &str, quote: char) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\0"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

// ───────── чтение ─────────

/// Ошибка чтения: строка и что не так.
#[derive(Debug, Clone, PartialEq)]
pub struct IrError {
    pub line: u32,
    pub message: String,
}

type Res<T> = Result<T, IrError>;

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    /// Слово без кавычек: имя или слово текстовой формы.
    Word(String),
    /// Имя в обратных кавычках.
    Quoted(String),
    Int(i128),
    Float(u64),
    Char(char),
    Str(String),
    Punct(&'static str),
    End,
}

struct Lexed {
    tok: Tok,
    line: u32,
}

fn err<T>(line: u32, message: String) -> Res<T> {
    Err(IrError { line, message })
}

fn lex(text: &str) -> Res<Vec<Lexed>> {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<Lexed> = Vec::new();
    let mut i = 0;
    let mut line = 1u32;
    while i < chars.len() {
        let c = chars[i];
        if c == '\n' {
            line += 1;
            i += 1;
        } else if c.is_whitespace() {
            i += 1;
        } else if c == ';' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if ident_start(c) {
            let start = i;
            while i < chars.len() && ident_cont(chars[i]) {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            out.push(Lexed {
                tok: Tok::Word(word),
                line,
            });
        } else if c == '`' {
            let start = i + 1;
            i += 1;
            while i < chars.len() && chars[i] != '`' && !chars[i].is_control() {
                i += 1;
            }
            if i >= chars.len() || chars[i] != '`' {
                return err(
                    line,
                    "имя в обратных кавычках не закрыто до конца строки или содержит управляющий символ"
                        .to_string(),
                );
            }
            if i == start {
                return err(line, "пустое имя в обратных кавычках".to_string());
            }
            let word: String = chars[start..i].iter().collect();
            i += 1;
            out.push(Lexed {
                tok: Tok::Quoted(word),
                line,
            });
        } else if c.is_ascii_digit()
            || (c == '-' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit())
        {
            // после точки — только целое: `t.0.1` — это два номера, а не дробь
            let after_dot = matches!(
                out.last(),
                Some(Lexed {
                    tok: Tok::Punct("."),
                    ..
                })
            );
            let start = i;
            i += 1;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            let mut float = false;
            if !after_dot {
                if i + 1 < chars.len() && chars[i] == '.' && chars[i + 1].is_ascii_digit() {
                    float = true;
                    i += 1;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                    let mut j = i + 1;
                    if j < chars.len() && (chars[j] == '+' || chars[j] == '-') {
                        j += 1;
                    }
                    if j < chars.len() && chars[j].is_ascii_digit() {
                        float = true;
                        i = j;
                        while i < chars.len() && chars[i].is_ascii_digit() {
                            i += 1;
                        }
                    }
                }
            }
            let digits: String = chars[start..i].iter().collect();
            if i < chars.len() && ident_cont(chars[i]) {
                return err(line, format!("число {} слито со словом", digits));
            }
            let tok = if float {
                match digits.parse::<f64>() {
                    Ok(v) if v.is_finite() => Tok::Float(v.to_bits()),
                    _ => return err(line, format!("число {} не помещается в f64", digits)),
                }
            } else {
                match digits.parse::<i128>() {
                    Ok(v) => Tok::Int(v),
                    Err(_) => return err(line, format!("целое {} слишком велико", digits)),
                }
            };
            out.push(Lexed { tok, line });
        } else if c == '\'' {
            let (text, next) = quoted(&chars, i, '\'', line)?;
            let mut it = text.chars();
            let ch = match (it.next(), it.next()) {
                (Some(ch), None) => ch,
                _ => {
                    return err(
                        line,
                        "в символьной константе должен быть ровно один символ".to_string(),
                    )
                }
            };
            out.push(Lexed {
                tok: Tok::Char(ch),
                line,
            });
            i = next;
        } else if c == '"' {
            let (text, next) = quoted(&chars, i, '"', line)?;
            out.push(Lexed {
                tok: Tok::Str(text),
                line,
            });
            i = next;
        } else {
            let two: String = chars[i..chars.len().min(i + 2)].iter().collect();
            let p: &'static str = if two == "->" {
                "->"
            } else {
                match c {
                    '{' => "{",
                    '}' => "}",
                    '(' => "(",
                    ')' => ")",
                    '[' => "[",
                    ']' => "]",
                    ',' => ",",
                    ':' => ":",
                    '=' => "=",
                    '.' => ".",
                    '*' => "*",
                    _ => return err(line, format!("неожиданный знак «{}»", c)),
                }
            };
            i += p.chars().count();
            out.push(Lexed {
                tok: Tok::Punct(p),
                line,
            });
        }
    }
    out.push(Lexed {
        tok: Tok::End,
        line,
    });
    Ok(out)
}

/// Строка или символ в кавычках с экранированием; возвращает текст и позицию за кавычкой.
fn quoted(chars: &[char], start: usize, q: char, line: u32) -> Res<(String, usize)> {
    let mut out = String::new();
    let mut i = start + 1;
    loop {
        if i >= chars.len() || chars[i] == '\n' {
            return err(line, "кавычка не закрыта до конца строки".to_string());
        }
        let c = chars[i];
        if c == q {
            return Ok((out, i + 1));
        }
        if c != '\\' {
            out.push(c);
            i += 1;
            continue;
        }
        let e = match chars.get(i + 1) {
            Some(e) => *e,
            None => return err(line, "экранирование оборвано".to_string()),
        };
        i += 2;
        match e {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            '0' => out.push('\0'),
            '\\' => out.push('\\'),
            '\'' => out.push('\''),
            '"' => out.push('"'),
            'u' => {
                if chars.get(i) != Some(&'{') {
                    return err(line, "после \\u нужна фигурная скобка".to_string());
                }
                let from = i + 1;
                let mut j = from;
                while j < chars.len() && chars[j].is_ascii_hexdigit() {
                    j += 1;
                }
                if j == from || chars.get(j) != Some(&'}') {
                    return err(line, "неверная запись \\u{…}".to_string());
                }
                let hex: String = chars[from..j].iter().collect();
                let code = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32);
                match code {
                    Some(ch) => out.push(ch),
                    None => return err(line, format!("\\u{{{}}} — не символ Unicode", hex)),
                }
                i = j + 1;
            }
            other => return err(line, format!("неизвестное экранирование \\{}", other)),
        }
    }
}

/// Модуль прелюдии (`ir::PRELUDE`): читается один раз на весь процесс. Ошибка — словами.
pub fn prelude() -> Result<&'static Module, String> {
    static MODULE: OnceLock<Result<Module, String>> = OnceLock::new();
    let m = MODULE.get_or_init(|| {
        parse(PRELUDE).map_err(|e| {
            format!(
                "модуль прелюдии не читается: строка {}: {}",
                e.line, e.message
            )
        })
    });
    m.as_ref().map_err(Clone::clone)
}

/// Читает модуль из текстовой формы.
pub fn parse(text: &str) -> Res<Module> {
    let mut p = Parser {
        toks: lex(text)?,
        pos: 0,
        types: Scope::default(),
        reqs: Scope::default(),
    };
    p.module()
}

struct Parser {
    toks: Vec<Lexed>,
    pos: usize,
    /// Шаг 4: параметры типов, видимые в этом месте, — имя среди них читается как параметр,
    /// а не как объявленный тип. Параметр виден во всём объявлении, где объявлен.
    types: Scope,
    /// Шаг 4: видимые переменные требований — имя среди них в требованиях читается как
    /// переменная, а не как служба.
    reqs: Scope,
}

/// Шаг 4: имена, видимые в этом месте, в порядке объявления. Имя ищется по таблице, а не
/// перебором: иначе объявление с N параметрами и N обращениями к ним читалось бы за квадрат
/// от N. Одно имя может быть объявлено дважды — таблица считает повторы.
#[derive(Default)]
struct Scope {
    names: Vec<String>,
    count: HashMap<String, usize>,
}

impl Scope {
    fn len(&self) -> usize {
        self.names.len()
    }

    fn push(&mut self, name: String) {
        *self.count.entry(name.clone()).or_insert(0) += 1;
        self.names.push(name);
    }

    fn contains(&self, name: &str) -> bool {
        self.count.contains_key(name)
    }

    /// Снимает имена, объявленные после первых `len`.
    fn truncate(&mut self, len: usize) {
        while self.names.len() > len {
            if let Some(name) = self.names.pop() {
                match self.count.get_mut(&name) {
                    Some(n) if *n > 1 => *n -= 1,
                    _ => {
                        self.count.remove(&name);
                    }
                }
            }
        }
    }
}

/// Где стоит функция: в модуле, в интерфейсе — там у метода может не быть тела — или
/// в реализации.
#[derive(Clone, Copy, PartialEq)]
enum FuncAt {
    Module,
    Interface,
    Impl,
}

fn describe(t: &Tok) -> String {
    match t {
        Tok::Word(w) => format!("«{}»", w),
        Tok::Quoted(w) => format!("«`{}`»", w),
        Tok::Int(n) => format!("число {}", n),
        Tok::Float(b) => format!("число {:?}", f64::from_bits(*b)),
        Tok::Char(_) => "символьная константа".to_string(),
        Tok::Str(_) => "строка".to_string(),
        Tok::Punct(p) => format!("«{}»", p),
        Tok::End => "конец текста".to_string(),
    }
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].tok
    }

    fn peek_at(&self, k: usize) -> &Tok {
        let i = (self.pos + k).min(self.toks.len() - 1);
        &self.toks[i].tok
    }

    fn line(&self) -> u32 {
        self.toks[self.pos].line
    }

    fn advance(&mut self) -> Tok {
        let t = self.toks[self.pos].tok.clone();
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        t
    }

    fn fail<T>(&self, what: &str) -> Res<T> {
        err(
            self.line(),
            format!("ожидалось: {}; стоит {}", what, describe(self.peek())),
        )
    }

    fn at_word(&self, w: &str) -> bool {
        matches!(self.peek(), Tok::Word(x) if x == w)
    }

    fn eat_word(&mut self, w: &str) -> bool {
        if self.at_word(w) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect_word(&mut self, w: &str) -> Res<()> {
        if self.eat_word(w) {
            Ok(())
        } else {
            self.fail(&format!("«{}»", w))
        }
    }

    fn at_punct(&self, p: &str) -> bool {
        matches!(self.peek(), Tok::Punct(x) if *x == p)
    }

    fn eat_punct(&mut self, p: &str) -> bool {
        if self.at_punct(p) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect_punct(&mut self, p: &str) -> Res<()> {
        if self.eat_punct(p) {
            Ok(())
        } else {
            self.fail(&format!("«{}»", p))
        }
    }

    fn at_name(&self) -> bool {
        Self::is_name(self.peek())
    }

    fn is_name(t: &Tok) -> bool {
        match t {
            Tok::Word(w) => !reserved(w),
            Tok::Quoted(_) => true,
            _ => false,
        }
    }

    fn name(&mut self) -> Res<String> {
        match self.peek().clone() {
            Tok::Word(w) if !reserved(&w) => {
                self.advance();
                Ok(w)
            }
            Tok::Word(w) => err(
                self.line(),
                format!(
                    "«{}» — слово текстовой формы; такое имя пишут в обратных кавычках",
                    w
                ),
            ),
            Tok::Quoted(w) => {
                self.advance();
                Ok(w)
            }
            _ => self.fail("имя"),
        }
    }

    /// Имя записи, перечисления или интерфейса: своё или прелюдии — `std.Option`.
    fn type_name(&mut self) -> Res<String> {
        if self.eat_word("std") {
            self.expect_punct(".")?;
            return Ok(format!("{}{}", STD_PREFIX, self.name()?));
        }
        self.name()
    }

    /// Составное имя функции: части через точку, сами части точек не содержат.
    fn func_name(&mut self) -> Res<String> {
        let mut out = self.segment()?;
        while self.eat_punct(".") {
            out.push('.');
            out.push_str(&self.segment()?);
        }
        Ok(out)
    }

    fn segment(&mut self) -> Res<String> {
        let line = self.line();
        let part = self.name()?;
        if part.contains('.') {
            return err(
                line,
                format!("«{}»: часть имени функции не может содержать точку", part),
            );
        }
        Ok(part)
    }

    fn int(&mut self) -> Res<i128> {
        match self.peek().clone() {
            Tok::Int(n) => {
                self.advance();
                Ok(n)
            }
            _ => self.fail("целое число"),
        }
    }

    fn unsigned(&mut self, max: u64) -> Res<u64> {
        let line = self.line();
        let n = self.int()?;
        if n < 0 || n > max as i128 {
            return err(
                line,
                format!("число {} вне допустимых пределов 0…{}", n, max),
            );
        }
        Ok(n as u64)
    }

    fn string(&mut self) -> Res<String> {
        match self.peek().clone() {
            Tok::Str(s) => {
                self.advance();
                Ok(s)
            }
            _ => self.fail("строка"),
        }
    }

    // ── модуль и объявления ──

    fn module(&mut self) -> Res<Module> {
        self.expect_word("ir")?;
        let line = self.line();
        let version = self.int()?;
        if version != VERSION as i128 {
            return err(
                line,
                format!(
                    "версия IR {} не поддерживается; поддерживается {}",
                    version, VERSION
                ),
            );
        }
        let version = VERSION;
        let mut decls = Vec::new();
        while self.peek() != &Tok::End {
            decls.push(self.decl()?);
        }
        Ok(Module { version, decls })
    }

    fn decl(&mut self) -> Res<Decl> {
        let mark = (self.types.len(), self.reqs.len());
        let d = self.decl_inner();
        self.types.truncate(mark.0);
        self.reqs.truncate(mark.1);
        d
    }

    fn decl_inner(&mut self) -> Res<Decl> {
        if self.eat_word("struct") {
            let name = self.type_name()?;
            let generics = self.generics()?;
            self.expect_punct("{")?;
            let fields = self.fields("}")?;
            self.expect_punct("}")?;
            return Ok(Decl::Struct(StructDecl {
                name,
                generics,
                fields,
            }));
        }
        if self.eat_word("enum") {
            let name = self.type_name()?;
            let generics = self.generics()?;
            self.expect_punct("{")?;
            let mut variants = Vec::new();
            if !self.at_punct("}") {
                variants.push(self.variant()?);
                while self.eat_punct(",") {
                    variants.push(self.variant()?);
                }
            }
            self.expect_punct("}")?;
            return Ok(Decl::Enum(EnumDecl {
                name,
                generics,
                variants,
            }));
        }
        if self.at_word("func") {
            let (f, _) = self.func(FuncAt::Module)?;
            return Ok(Decl::Func(f));
        }
        if self.eat_word("test") {
            let name = self.string()?;
            let body = self.block()?;
            return Ok(Decl::Test(Test { name, body }));
        }
        if self.eat_word("interface") {
            let name = self.type_name()?;
            let generics = self.generics()?;
            let supers = self.bounds()?;
            self.expect_punct("{")?;
            let mut methods = Vec::new();
            while self.at_word("func") {
                let (func, default) = self.func(FuncAt::Interface)?;
                methods.push(IfaceMethod { func, default });
            }
            self.expect_punct("}")?;
            return Ok(Decl::Interface(InterfaceDecl {
                name,
                generics,
                supers,
                methods,
            }));
        }
        if self.eat_word("impl") {
            let generics = self.generics()?;
            let line = self.line();
            let first = self.ty()?;
            let (iface, for_type) = if self.eat_word("for") {
                match first {
                    Type::Named(name, args) => (Some(IfaceRef { name, args }), self.ty()?),
                    _ => return err(line, "перед «for» стоит интерфейс — имя".to_string()),
                }
            } else {
                (None, first)
            };
            self.expect_punct("{")?;
            let mut methods = Vec::new();
            while self.at_word("func") {
                methods.push(self.func(FuncAt::Impl)?.0);
            }
            self.expect_punct("}")?;
            return Ok(Decl::Impl(ImplDecl {
                generics,
                iface,
                for_type,
                methods,
            }));
        }
        self.fail("объявление: struct, enum, func, test, interface или impl")
    }

    /// Функция: заголовок и тело. Метод интерфейса может быть без тела — тогда второе значение
    /// `false`, а тело пусто. У метода одно имя, без частей через точку.
    fn func(&mut self, at: FuncAt) -> Res<(Func, bool)> {
        let mark = (self.types.len(), self.reqs.len());
        let f = self.func_inner(at);
        self.types.truncate(mark.0);
        self.reqs.truncate(mark.1);
        f
    }

    fn func_inner(&mut self, at: FuncAt) -> Res<(Func, bool)> {
        self.expect_word("func")?;
        let name = if at == FuncAt::Module {
            self.func_name()?
        } else {
            self.name()?
        };
        let generics = self.generics()?;
        self.expect_punct("(")?;
        let mut params = Vec::new();
        if !self.at_punct(")") {
            params.push(self.param()?);
            while self.eat_punct(",") {
                params.push(self.param()?);
            }
        }
        self.expect_punct(")")?;
        let result = if self.eat_punct("->") {
            self.ty()?
        } else {
            Type::Unit
        };
        let uses = if self.eat_word("uses") {
            self.reqs_list()?
        } else {
            Vec::new()
        };
        let without = if self.eat_word("without") {
            self.reqs_list()?
        } else {
            Vec::new()
        };
        let (body, has_body) = if at == FuncAt::Interface && !self.at_punct("{") {
            (Block::default(), false)
        } else {
            (self.block()?, true)
        };
        Ok((
            Func {
                name,
                generics,
                params,
                result,
                uses,
                without,
                body,
            },
            has_body,
        ))
    }

    /// Шаг 4: параметры обобщения в квадратных скобках, если они есть. Их имена становятся
    /// видимыми сразу для всего списка — ограничение может назвать параметр правее — и до конца
    /// объявления: снимает их `decl` или `func`.
    fn generics(&mut self) -> Res<Vec<Generic>> {
        if !self.at_punct("[") {
            return Ok(Vec::new());
        }
        self.declare_generics();
        self.advance();
        if self.at_punct("]") {
            return err(
                self.line(),
                "пустые скобки параметров обобщения: без параметров скобок не пишут".to_string(),
            );
        }
        let mut out = vec![self.generic()?];
        while self.eat_punct(",") {
            out.push(self.generic()?);
        }
        self.expect_punct("]")?;
        Ok(out)
    }

    /// Просматривает список параметров обобщения вперёд и делает видимыми их имена: первое имя
    /// каждого пункта верхнего уровня, а после `uses` — следующее.
    fn declare_generics(&mut self) {
        let mut depth = 0usize;
        let mut item_start = true;
        let mut i = self.pos;
        loop {
            let t = &self.toks[i].tok;
            match t {
                Tok::End => return,
                Tok::Punct("[") | Tok::Punct("(") => {
                    depth += 1;
                    item_start = depth == 1;
                }
                Tok::Punct("]") | Tok::Punct(")") => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return;
                    }
                }
                Tok::Punct(",") if depth == 1 => item_start = true,
                _ if depth == 1 && item_start => {
                    item_start = false;
                    if matches!(t, Tok::Word(w) if w == "uses") {
                        if let Some(n) = Self::name_of(&self.toks[i + 1].tok) {
                            self.reqs.push(n);
                        }
                    } else if let Some(n) = Self::name_of(t) {
                        self.types.push(n);
                    }
                }
                _ => {}
            }
            if i + 1 >= self.toks.len() {
                return;
            }
            i += 1;
        }
    }

    fn name_of(t: &Tok) -> Option<String> {
        match t {
            Tok::Word(w) if !reserved(w) => Some(w.clone()),
            Tok::Quoted(w) => Some(w.clone()),
            _ => None,
        }
    }

    fn generic(&mut self) -> Res<Generic> {
        if self.eat_word("uses") {
            let name = self.name()?;
            let without = if self.eat_word("without") {
                self.reqs_list()?
            } else {
                Vec::new()
            };
            return Ok(Generic::Reqs { name, without });
        }
        let name = self.name()?;
        let bounds = self.bounds()?;
        Ok(Generic::Type { name, bounds })
    }

    /// Ограничения после двоеточия, если они есть: `: A and B uses (crash)`. Граница после `uses`
    /// — у последнего названного интерфейса.
    fn bounds(&mut self) -> Res<Vec<Bound>> {
        let mut out = Vec::new();
        if !self.eat_punct(":") {
            return Ok(out);
        }
        loop {
            let iface = self.iface_ref()?;
            let uses = if self.eat_word("uses") {
                Some(self.reqs_list()?)
            } else {
                None
            };
            out.push(Bound { iface, uses });
            if !self.eat_word("and") {
                return Ok(out);
            }
        }
    }

    fn iface_ref(&mut self) -> Res<IfaceRef> {
        let line = self.line();
        let std = self.at_word("std");
        let name = self.type_name()?;
        if !std && self.types.contains(&name) {
            return err(
                line,
                format!("{} — параметр типа, а здесь нужен интерфейс", name),
            );
        }
        let args = self.gen_args()?;
        Ok(IfaceRef { name, args })
    }

    /// Шаг 4: аргументы обобщения в квадратных скобках, если они есть.
    fn gen_args(&mut self) -> Res<Vec<GenArg>> {
        if !self.eat_punct("[") {
            return Ok(Vec::new());
        }
        if self.at_punct("]") {
            return err(
                self.line(),
                "пустые скобки аргументов обобщения: без аргументов скобок не пишут".to_string(),
            );
        }
        let mut out = vec![self.gen_arg()?];
        while self.eat_punct(",") {
            out.push(self.gen_arg()?);
        }
        self.expect_punct("]")?;
        Ok(out)
    }

    fn gen_arg(&mut self) -> Res<GenArg> {
        if self.eat_word("uses") {
            return Ok(GenArg::Reqs(self.reqs_list()?));
        }
        Ok(GenArg::Type(self.ty()?))
    }

    /// Требования или запреты в скобках: `(crash, fs, E, (T as Eq).eq)`; пустой набор — `()`.
    fn reqs_list(&mut self) -> Res<Vec<Req>> {
        self.expect_punct("(")?;
        let mut out = Vec::new();
        if !self.at_punct(")") {
            out.push(self.req()?);
            while self.eat_punct(",") {
                out.push(self.req()?);
            }
        }
        self.expect_punct(")")?;
        Ok(out)
    }

    fn req(&mut self) -> Res<Req> {
        if self.eat_word("crash") {
            return Ok(Req::Crash);
        }
        if self.eat_punct("(") {
            let ty = self.ty()?;
            self.expect_word("as")?;
            let iface = self.iface_ref()?;
            self.expect_punct(")")?;
            self.expect_punct(".")?;
            let method = self.name()?;
            return Ok(Req::Method { ty, iface, method });
        }
        let name = self.name()?;
        if self.reqs.contains(&name) {
            Ok(Req::Var(name))
        } else {
            Ok(Req::Name(name))
        }
    }

    /// Поля `имя: тип` через запятую до закрывающего знака (сам знак остаётся).
    fn fields(&mut self, close: &str) -> Res<Vec<Field>> {
        let mut fields = Vec::new();
        if self.at_punct(close) {
            return Ok(fields);
        }
        loop {
            let name = self.name()?;
            self.expect_punct(":")?;
            let ty = self.ty()?;
            fields.push(Field { name, ty });
            if !self.eat_punct(",") {
                return Ok(fields);
            }
        }
    }

    fn variant(&mut self) -> Res<Variant> {
        let name = self.name()?;
        if !self.eat_punct("(") {
            return Ok(Variant {
                name,
                payload: Payload::None,
            });
        }
        let named = self.at_name() && matches!(self.peek_at(1), Tok::Punct(":"));
        let payload = if named {
            Payload::Fields(self.fields(")")?)
        } else {
            Payload::One(self.ty()?)
        };
        self.expect_punct(")")?;
        Ok(Variant { name, payload })
    }

    fn param(&mut self) -> Res<Param> {
        let name = self.name()?;
        self.expect_punct(":")?;
        let ty = self.ty()?;
        let mode = if self.eat_word("mut") {
            Mode::Mut
        } else if self.eat_word("take") {
            Mode::Take
        } else {
            Mode::Read
        };
        Ok(Param { name, ty, mode })
    }

    fn ty(&mut self) -> Res<Type> {
        if let Tok::Word(w) = self.peek().clone() {
            if let Some(s) = Scalar::from_name(&w) {
                self.advance();
                return Ok(Type::Scalar(s));
            }
        }
        let line = self.line();
        if self.eat_punct("(") {
            if self.eat_punct(")") {
                return Ok(Type::Unit);
            }
            let mut items = vec![self.ty()?];
            while self.eat_punct(",") {
                items.push(self.ty()?);
            }
            self.expect_punct(")")?;
            if items.len() < 2 {
                return err(line, "у кортежа не меньше двух элементов".to_string());
            }
            return Ok(Type::Tuple(items));
        }
        if self.eat_word("Array") {
            self.expect_punct("[")?;
            let elem = self.ty()?;
            self.expect_punct(",")?;
            let n = self.unsigned(u64::MAX)?;
            self.expect_punct("]")?;
            return Ok(Type::Array(Box::new(elem), n));
        }
        // опыт шага 3: `ref T`, `mut ref T`, у результата функции — `ref(a) T`
        let mutable = self.at_word("mut") && matches!(self.peek_at(1), Tok::Word(w) if w == "ref");
        if mutable {
            self.advance();
        }
        if self.eat_word("ref") {
            // `ref(a) T` — источник; `ref (T, U)` и `ref ()` — ссылка на кортеж и на `()`.
            // В скобках одно имя типом быть не может, поэтому `(имя)` — всегда источник.
            let source = if self.at_punct("(")
                && Self::is_name(self.peek_at(1))
                && matches!(self.peek_at(2), Tok::Punct(")"))
            {
                self.advance();
                let s = self.name()?;
                self.advance();
                Some(s)
            } else {
                None
            };
            let target = Box::new(self.ty()?);
            return Ok(Type::Ref {
                mutable,
                source,
                target,
            });
        }
        if self.eat_word("Self") {
            return Ok(Type::SelfType);
        }
        let std = self.at_word("std");
        if std || self.at_name() {
            let name = self.type_name()?;
            // имя прелюдии параметром не бывает
            if !std && self.types.contains(&name) {
                if self.at_punct("[") {
                    return err(
                        self.line(),
                        format!("у параметра типа {} нет аргументов обобщения", name),
                    );
                }
                return Ok(Type::Param(name));
            }
            let args = self.gen_args()?;
            return Ok(Type::Named(name, args));
        }
        self.fail("тип")
    }

    // ── инструкции ──

    fn block(&mut self) -> Res<Block> {
        self.expect_punct("{")?;
        let mut stmts = Vec::new();
        while !self.at_punct("}") {
            if self.peek() == &Tok::End {
                return self.fail("«}»");
            }
            stmts.push(self.stmt()?);
        }
        self.advance();
        Ok(Block { stmts })
    }

    fn state(&mut self) -> Res<State> {
        self.expect_punct("[")?;
        self.expect_word("held")?;
        self.expect_punct(":")?;
        let mut held = Vec::new();
        if !self.at_punct("]") {
            held.push(self.place()?);
            while self.eat_punct(",") {
                held.push(self.place()?);
            }
        }
        self.expect_punct("]")?;
        // опыт шага 3: живые заёмы — `[loans: r = x.f, m = mut y]`, только непустые
        let mut loans = Vec::new();
        if self.at_punct("[") && matches!(self.peek_at(1), Tok::Word(w) if w == "loans") {
            self.advance();
            self.advance();
            self.expect_punct(":")?;
            loans.push(self.loan()?);
            while self.eat_punct(",") {
                loans.push(self.loan()?);
            }
            self.expect_punct("]")?;
        }
        Ok(State { held, loans })
    }

    fn loan(&mut self) -> Res<Loan> {
        let name = self.name()?;
        self.expect_punct("=")?;
        let mutable = self.eat_word("mut");
        let place = self.place()?;
        Ok(Loan {
            name,
            place,
            mutable,
        })
    }

    fn after(&mut self) -> Res<Option<State>> {
        if self.at_punct("[") {
            Ok(Some(self.state()?))
        } else {
            Ok(None)
        }
    }

    fn stmt(&mut self) -> Res<Stmt> {
        if self.eat_word("local") {
            let name = self.name()?;
            self.expect_punct(":")?;
            let ty = self.ty()?;
            return Ok(Stmt::Local { name, ty });
        }
        if self.eat_word("drop") {
            return Ok(Stmt::Drop(self.place()?));
        }
        if self.eat_word("swap") {
            let a = self.place()?;
            self.expect_punct(",")?;
            let b = self.place()?;
            return Ok(Stmt::Swap(a, b));
        }
        if self.eat_word("call") {
            let (callee, args) = self.call_tail()?;
            return Ok(Stmt::Call {
                callee,
                args,
                awaited: false,
            });
        }
        if self.eat_word("await") {
            self.expect_word("call")?;
            let (callee, args) = self.call_tail()?;
            return Ok(Stmt::Call {
                callee,
                args,
                awaited: true,
            });
        }
        if self.eat_word("end") {
            return Ok(Stmt::End(self.name()?));
        }
        if self.eat_word("if") {
            let cond = self.place()?;
            let then = self.block()?;
            self.expect_word("else")?;
            let otherwise = self.block()?;
            let after = self.after()?;
            return Ok(Stmt::If {
                cond,
                then,
                otherwise,
                after,
            });
        }
        if self.eat_word("switch") {
            let on = self.place()?;
            self.expect_punct("{")?;
            let mut cases = Vec::new();
            while self.eat_word("case") {
                let label = self.case_label()?;
                let body = self.block()?;
                cases.push(Case { label, body });
            }
            let otherwise = if self.eat_word("else") {
                Some(self.block()?)
            } else {
                None
            };
            self.expect_punct("}")?;
            let after = self.after()?;
            return Ok(Stmt::Switch {
                on,
                cases,
                otherwise,
                after,
            });
        }
        if self.eat_word("loop") {
            let label = self.name()?;
            let head = self.state()?;
            let body = self.block()?;
            let after = self.after()?;
            return Ok(Stmt::Loop {
                label,
                head,
                body,
                after,
            });
        }
        if self.eat_word("break") {
            return Ok(Stmt::Break(self.name()?));
        }
        if self.eat_word("continue") {
            return Ok(Stmt::Continue(self.name()?));
        }
        if self.eat_word("return") {
            if self.at_operand() {
                return Ok(Stmt::Return(Some(self.operand()?)));
            }
            return Ok(Stmt::Return(None));
        }
        if self.eat_word("crash") {
            return Ok(Stmt::Crash(self.string()?));
        }
        if !self.at_name() && !self.at_punct("*") {
            return self.fail("инструкция");
        }
        if self.at_name() && matches!(self.peek_at(1), Tok::Punct(":")) {
            let name = self.name()?;
            self.advance();
            let ty = self.ty()?;
            self.expect_punct("=")?;
            let value = self.rhs()?;
            return Ok(Stmt::Define { name, ty, value });
        }
        let place = self.place()?;
        self.expect_punct("=")?;
        let value = self.rhs()?;
        Ok(Stmt::Assign { place, value })
    }

    fn case_label(&mut self) -> Res<CaseLabel> {
        match self.peek().clone() {
            Tok::Int(n) => {
                self.advance();
                Ok(CaseLabel::Value(Const::Int(n)))
            }
            Tok::Char(c) => {
                self.advance();
                Ok(CaseLabel::Value(Const::Char(c)))
            }
            Tok::Word(w) if w == "true" || w == "false" => {
                self.advance();
                Ok(CaseLabel::Value(Const::Bool(w == "true")))
            }
            _ if self.at_name() => Ok(CaseLabel::Variant(self.name()?)),
            _ => self.fail("вариант, целое, символ или логическое значение"),
        }
    }

    fn call_tail(&mut self) -> Res<(Callee, Vec<Operand>)> {
        let callee = self.callee()?;
        self.expect_punct("(")?;
        let args = self.operands()?;
        self.expect_punct(")")?;
        Ok((callee, args))
    }

    /// Кого вызывают: функцию по имени `f[…]` или, шаг 4, метод у типа — собственный `(T).m[…]`
    /// или интерфейса `(T as I).m[…]`.
    fn callee(&mut self) -> Res<Callee> {
        if self.eat_punct("(") {
            let ty = self.ty()?;
            let iface = if self.eat_word("as") {
                Some(self.iface_ref()?)
            } else {
                None
            };
            self.expect_punct(")")?;
            self.expect_punct(".")?;
            let method = self.name()?;
            let args = self.gen_args()?;
            return Ok(match iface {
                Some(iface) => Callee::Iface {
                    ty,
                    iface,
                    method,
                    args,
                },
                None => Callee::Inherent { ty, method, args },
            });
        }
        let name = self.func_name()?;
        let args = self.gen_args()?;
        Ok(Callee::Func { name, args })
    }

    /// Операнды через запятую до `)` (сама скобка остаётся).
    fn operands(&mut self) -> Res<Vec<Operand>> {
        let mut items = Vec::new();
        if self.at_punct(")") {
            return Ok(items);
        }
        items.push(self.operand()?);
        while self.eat_punct(",") {
            items.push(self.operand()?);
        }
        Ok(items)
    }

    fn rhs(&mut self) -> Res<Rhs> {
        if self.at_operand() {
            return Ok(Rhs::Use(self.operand()?));
        }
        if self.eat_word("call") {
            let (callee, args) = self.call_tail()?;
            return Ok(Rhs::Call {
                callee,
                args,
                awaited: false,
            });
        }
        if self.eat_word("await") {
            self.expect_word("call")?;
            let (callee, args) = self.call_tail()?;
            return Ok(Rhs::Call {
                callee,
                args,
                awaited: true,
            });
        }
        if self.eat_word("make") {
            let line = self.line();
            let ty = self.type_name()?;
            let targs = self.gen_args()?;
            let variant = if self.eat_punct(".") {
                Some(self.name()?)
            } else {
                None
            };
            let args = if self.eat_punct("(") {
                let mut items = Vec::new();
                if !self.at_punct(")") {
                    items.push(self.arg()?);
                    while self.eat_punct(",") {
                        items.push(self.arg()?);
                    }
                }
                self.expect_punct(")")?;
                Some(items)
            } else {
                None
            };
            if variant.is_none() && args.is_none() {
                return err(
                    line,
                    "запись создаётся с полями в скобках: make T(…)".to_string(),
                );
            }
            return Ok(Rhs::Make {
                ty,
                targs,
                variant,
                args,
            });
        }
        if self.eat_word("tuple") {
            let line = self.line();
            self.expect_punct("(")?;
            let items = self.operands()?;
            self.expect_punct(")")?;
            if items.len() < 2 {
                return err(line, "у кортежа не меньше двух элементов".to_string());
            }
            return Ok(Rhs::Tuple(items));
        }
        if self.eat_word("array") {
            self.expect_punct("(")?;
            let items = self.operands()?;
            self.expect_punct(")")?;
            return Ok(Rhs::Array(items));
        }
        if self.eat_word("conv") {
            self.expect_punct(".")?;
            let from = self.scalar()?;
            self.expect_punct(".")?;
            let to = self.scalar()?;
            self.expect_punct("(")?;
            let arg = self.operand()?;
            self.expect_punct(")")?;
            return Ok(Rhs::Conv { from, to, arg });
        }
        if let Tok::Word(w) = self.peek().clone() {
            if let Some(op) = Op::from_name(&w) {
                let line = self.line();
                self.advance();
                self.expect_punct(".")?;
                let ty = self.scalar()?;
                self.expect_punct("(")?;
                let args = self.operands()?;
                self.expect_punct(")")?;
                if args.len() != op.arity() {
                    return err(
                        line,
                        format!(
                            "операция {} берёт операндов: {}; дано: {}",
                            op.name(),
                            op.arity(),
                            args.len()
                        ),
                    );
                }
                return Ok(Rhs::Op { op, ty, args });
            }
        }
        self.fail(
            "значение: copy, move, borrow, const, call, await call, make, tuple, array, conv или операция",
        )
    }

    fn scalar(&mut self) -> Res<Scalar> {
        if let Tok::Word(w) = self.peek().clone() {
            if let Some(s) = Scalar::from_name(&w) {
                self.advance();
                return Ok(s);
            }
        }
        self.fail("скаляр")
    }

    fn arg(&mut self) -> Res<Arg> {
        if self.at_name() && matches!(self.peek_at(1), Tok::Punct(":")) {
            let name = self.name()?;
            self.advance();
            let value = self.operand()?;
            return Ok(Arg {
                name: Some(name),
                value,
            });
        }
        Ok(Arg {
            name: None,
            value: self.operand()?,
        })
    }

    fn at_operand(&self) -> bool {
        ["copy", "move", "borrow", "const"]
            .iter()
            .any(|w| self.at_word(w))
    }

    fn operand(&mut self) -> Res<Operand> {
        if self.eat_word("copy") {
            return Ok(Operand::Copy(self.place()?));
        }
        if self.eat_word("move") {
            return Ok(Operand::Move(self.place()?));
        }
        if self.eat_word("borrow") {
            if self.eat_word("mut") {
                return Ok(Operand::BorrowMut(self.place()?));
            }
            return Ok(Operand::Borrow(self.place()?));
        }
        if self.eat_word("const") {
            return Ok(Operand::Const(self.constant()?));
        }
        self.fail("операнд: copy, move, borrow или const")
    }

    fn constant(&mut self) -> Res<Const> {
        match self.peek().clone() {
            Tok::Int(n) => {
                self.advance();
                Ok(Const::Int(n))
            }
            Tok::Float(b) => {
                self.advance();
                Ok(Const::Float(b))
            }
            Tok::Char(c) => {
                self.advance();
                Ok(Const::Char(c))
            }
            Tok::Word(w) if w == "true" || w == "false" => {
                self.advance();
                Ok(Const::Bool(w == "true"))
            }
            Tok::Punct("(") => {
                self.advance();
                self.expect_punct(")")?;
                Ok(Const::Unit)
            }
            _ => self.fail("константа"),
        }
    }

    fn place(&mut self) -> Res<Place> {
        // опыт шага 3: `*r` — то, на что ведёт ссылка; `*` стоит только перед переменной
        let deref = self.eat_punct("*");
        let base = self.name()?;
        let mut path = Vec::new();
        loop {
            if self.eat_punct(".") {
                if let Tok::Int(_) = self.peek() {
                    path.push(Seg::Pos(self.unsigned(u32::MAX as u64)? as u32));
                } else {
                    path.push(Seg::Field(self.name()?));
                }
            } else if self.eat_punct("[") {
                if let Tok::Int(_) = self.peek() {
                    path.push(Seg::Elem(Index::Lit(self.unsigned(u64::MAX)?)));
                } else {
                    path.push(Seg::Elem(Index::Var(self.name()?)));
                }
                self.expect_punct("]")?;
            } else {
                return Ok(Place { base, deref, path });
            }
        }
    }
}
