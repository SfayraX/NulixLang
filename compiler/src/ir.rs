//! Переносимый IR ядра: данные.
//!
//! Устройство описано в `spec/ir-core.md`; текстовая форма — в `ir_text.rs`. Здесь то, что нужно
//! шагу 2: явное ядро без ссылок как значений, обобщений, требований и расширений, — записи
//! опыта шага 3 со ссылками (`spec/ir-borrows.md`): тип `Type::Ref`, место через ссылку
//! (`Place::deref`), `Stmt::End`, заёмы в состояниях, вызов с `await`, — и записи шага 4
//! (`spec/core-interfaces.md`): параметры обобщения, интерфейсы и реализации, аргументы типов,
//! вызов метода у типа и требования (`Generic`, `InterfaceDecl`, `ImplDecl`, `GenArg`, `Callee`,
//! `Req`).
//!
//! Тело функции — инструкции в порядке выполнения; ветвления и циклы — вложенные блоки.
//! Всё выведенное записано: тип каждой переменной, способ каждого использования (копия,
//! перемещение, заимствование), уничтожения и состояние владения в точках слияния.
//! Имена переменных хранятся для чтения: в хеш и двоичную запись они не войдут.
//!
//! Имена непусты и не содержат обратной кавычки и управляющих символов. Имя функции может быть
//! составным, `Point.norm`: части разделены точкой и сами точек не содержат. Шаг 4: имена
//! объявлений прелюдии — с приставкой пакета, `std.Option` (`PRELUDE`).

/// Версия IR, которую читает и пишет эта реализация.
pub const VERSION: u32 = 1;

/// Модуль прелюдии шага 4 в текстовой форме IR — отдельный модуль пакета `std`
/// (`spec/core-interfaces.md`, разделы 3, 4 и 6): языковые интерфейсы `std.Copy`, `std.From`,
/// `std.Eq`, `std.Ord` и `std.Drop`, перечисления `std.Option`, `std.Result` и `std.Order` и
/// реализации из плана. Это `Copy` у `Option[T]` и `Result[T, E]` при простых аргументах,
/// `From`, приводящий тип к самому себе, `Eq` у целых, `char` и `bool` и `Ord` у целых и
/// `char`, а также `Copy` у `Order`: её требует пример `max` из раздела 4 плана, где значение
/// `Order` не уничтожается. Пока модуль написан вручную; в части 5 шага его даст перевод
/// прелюдии на Nulix.
pub const PRELUDE: &str = include_str!("prelude.ir");

/// Приставка имён прелюдии: программа называет её объявления `std.Option`, `std.Ord`
/// (`spec/core-interfaces.md`, раздел 4).
pub const STD_PREFIX: &str = "std.";

/// Имя записи, перечисления или интерфейса прелюдии — `std.Option`. Имя функции `std.x` — не
/// имя прелюдии, а составное имя функции шага 2: метод `x` типа `std`.
pub fn is_prelude_name(name: &str) -> bool {
    name.strip_prefix(STD_PREFIX)
        .is_some_and(|rest| !rest.is_empty())
}

/// Модуль: версия IR и объявления по порядку.
#[derive(Debug, Clone, PartialEq)]
pub struct Module {
    pub version: u32,
    pub decls: Vec<Decl>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Decl {
    Struct(StructDecl),
    Enum(EnumDecl),
    Func(Func),
    Test(Test),
    /// Шаг 4: `interface I[…]: A and B { … }`.
    Interface(InterfaceDecl),
    /// Шаг 4: `impl[…] I for T { … }` или собственные методы `impl[…] T { … }`.
    Impl(ImplDecl),
}

/// Запись. Простая — копируется, а не перемещается — та, что реализует `std.Copy`: у одного
/// смысла одна запись (`spec/core-interfaces.md`, раздел 4).
#[derive(Debug, Clone, PartialEq)]
pub struct StructDecl {
    pub name: String,
    /// Шаг 4: параметры обобщения `[T, uses E]`; у записи шага 2 их нет.
    pub generics: Vec<Generic>,
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub name: String,
    pub ty: Type,
}

/// Перечисление с вариантами. Перечисление без вариантов, например `Never`, значений не имеет.
#[derive(Debug, Clone, PartialEq)]
pub struct EnumDecl {
    pub name: String,
    /// Шаг 4: параметры обобщения.
    pub generics: Vec<Generic>,
    pub variants: Vec<Variant>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Variant {
    pub name: String,
    pub payload: Payload,
}

/// Что несёт вариант: ничего, одно безымянное значение или именованные поля — не меньше одного.
#[derive(Debug, Clone, PartialEq)]
pub enum Payload {
    None,
    One(Type),
    Fields(Vec<Field>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Func {
    pub name: String,
    /// Шаг 4: параметры обобщения — типы с ограничениями и переменные требований.
    pub generics: Vec<Generic>,
    pub params: Vec<Param>,
    /// Тип результата; у функции без результата — `Type::Unit`.
    pub result: Type,
    /// Требования `uses`: службы, свойства и переменные. `crash` стоит у каждой функции, где
    /// возможна авария, — в теле или у той, которую она вызывает.
    pub uses: Vec<Req>,
    /// Шаг 4: запреты `without`.
    pub without: Vec<Req>,
    pub body: Block,
}

/// Шаг 4: параметр обобщения.
#[derive(Debug, Clone, PartialEq)]
pub enum Generic {
    /// Параметр типа с ограничениями: `T: Eq and Ord`.
    Type { name: String, bounds: Vec<Bound> },
    /// Переменная требований с запретами: `uses E without (suspend)`.
    Reqs { name: String, without: Vec<Req> },
}

/// Шаг 4: ограничение параметра типа или требуемый интерфейс.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Bound {
    pub iface: IfaceRef,
    /// Граница требований, `T: Eq uses (crash)`: методам этого интерфейса у типа нужно не больше
    /// записанного в ней. Бывает у языкового интерфейса с методами — у своего интерфейса
    /// требования записаны у самого метода; без границы — `None`.
    pub uses: Option<Vec<Req>>,
}

/// Шаг 4: интерфейс с аргументами — в ограничении, среди требуемых интерфейсов, у реализации и у
/// вызова метода: `From[i64]`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IfaceRef {
    pub name: String,
    pub args: Vec<GenArg>,
}

/// Шаг 4: аргумент обобщения — тип или набор требований `uses (…)`, по порядку параметров.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GenArg {
    Type(Type),
    Reqs(Vec<Req>),
}

/// Пункт требований или запретов (`spec/core-interfaces.md`, раздел 5).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Req {
    /// Служба или свойство по имени: `fs`, `suspend` из опыта шага 3.
    Name(String),
    /// Свойство «может аварийно завершиться» — `crash`.
    Crash,
    /// Переменная требований из параметров обобщения.
    Var(String),
    /// Требования метода интерфейса у типа: `(T as Eq).eq`.
    Method {
        ty: Type,
        iface: IfaceRef,
        method: String,
    },
}

/// Шаг 4: интерфейс. `Self` в нём — тип, который его реализует.
#[derive(Debug, Clone, PartialEq)]
pub struct InterfaceDecl {
    pub name: String,
    pub generics: Vec<Generic>,
    /// Требуемые интерфейсы: `interface Ord: Eq`.
    pub supers: Vec<Bound>,
    pub methods: Vec<IfaceMethod>,
}

/// Метод интерфейса. С реализацией по умолчанию (`default`) её тело — `func.body`; без неё у
/// метода только заголовок, а `func.body` пусто. Текстовая форма тела у такого метода не пишет,
/// поэтому метод без реализации по умолчанию, но с телом, текстом не записать.
#[derive(Debug, Clone, PartialEq)]
pub struct IfaceMethod {
    pub func: Func,
    pub default: bool,
}

/// Шаг 4: реализация интерфейса `impl[…] I for T { … }` (`iface` есть) или собственные методы
/// типа `impl[…] T { … }` (`iface` нет).
#[derive(Debug, Clone, PartialEq)]
pub struct ImplDecl {
    pub generics: Vec<Generic>,
    pub iface: Option<IfaceRef>,
    pub for_type: Type,
    pub methods: Vec<Func>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: String,
    pub ty: Type,
    pub mode: Mode,
}

/// Режим параметра: только чтение, изменение на месте или передача владения.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Read,
    Mut,
    Take,
}

/// Тест `test "имя" { … }`: функция без параметров и результата.
#[derive(Debug, Clone, PartialEq)]
pub struct Test {
    pub name: String,
    pub body: Block,
}

/// Встроенные типы-скаляры.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Scalar {
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
    Bool,
    Char,
}

pub const SCALARS: [Scalar; 12] = [
    Scalar::I8,
    Scalar::I16,
    Scalar::I32,
    Scalar::I64,
    Scalar::U8,
    Scalar::U16,
    Scalar::U32,
    Scalar::U64,
    Scalar::F32,
    Scalar::F64,
    Scalar::Bool,
    Scalar::Char,
];

impl Scalar {
    pub fn name(self) -> &'static str {
        match self {
            Scalar::I8 => "i8",
            Scalar::I16 => "i16",
            Scalar::I32 => "i32",
            Scalar::I64 => "i64",
            Scalar::U8 => "u8",
            Scalar::U16 => "u16",
            Scalar::U32 => "u32",
            Scalar::U64 => "u64",
            Scalar::F32 => "f32",
            Scalar::F64 => "f64",
            Scalar::Bool => "bool",
            Scalar::Char => "char",
        }
    }

    pub fn from_name(name: &str) -> Option<Scalar> {
        SCALARS.iter().copied().find(|s| s.name() == name)
    }

    /// Пределы целого типа; у остальных скаляров их нет.
    pub fn int_range(self) -> Option<(i128, i128)> {
        Some(match self {
            Scalar::I8 => (i8::MIN as i128, i8::MAX as i128),
            Scalar::I16 => (i16::MIN as i128, i16::MAX as i128),
            Scalar::I32 => (i32::MIN as i128, i32::MAX as i128),
            Scalar::I64 => (i64::MIN as i128, i64::MAX as i128),
            Scalar::U8 => (0, u8::MAX as i128),
            Scalar::U16 => (0, u16::MAX as i128),
            Scalar::U32 => (0, u32::MAX as i128),
            Scalar::U64 => (0, u64::MAX as i128),
            _ => return None,
        })
    }

    /// Знаковое целое.
    pub fn is_signed(self) -> bool {
        matches!(self, Scalar::I8 | Scalar::I16 | Scalar::I32 | Scalar::I64)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Type {
    Scalar(Scalar),
    /// Единичный тип `()`.
    Unit,
    /// Кортеж, не меньше двух элементов.
    Tuple(Vec<Type>),
    /// Массив `Array[T, N]`.
    Array(Box<Type>, u64),
    /// Запись или перечисление, объявленные в модуле или в прелюдии (`std.Option`),
    /// с аргументами обобщения (шаг 4); у типа шага 2 аргументов нет.
    Named(String, Vec<GenArg>),
    /// Шаг 4: параметр типа из параметров обобщения.
    Param(String),
    /// Шаг 4: `Self` — в интерфейсе тип, который его реализует.
    SelfType,
    /// Опыт шага 3 (`spec/ir-borrows.md`): ссылка `ref T` или `mut ref T`. `source` — параметр,
    /// внутрь которого ведёт ссылка-результат функции: `-> ref(a) T`; в других местах его нет.
    Ref {
        mutable: bool,
        source: Option<String>,
        target: Box<Type>,
    },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Block {
    pub stmts: Vec<Stmt>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    /// `local x: T` — переменная без значения; значение даст присваивание.
    Local {
        name: String,
        ty: Type,
    },
    /// `x: T = …` — новая переменная со значением.
    Define {
        name: String,
        ty: Type,
        value: Rhs,
    },
    /// `место = …` — значение в уже объявленное место.
    Assign {
        place: Place,
        value: Rhs,
    },
    /// `drop место` — уничтожение значения.
    Drop(Place),
    /// `swap место, место` — обмен значений двух мест одного типа; ни одно место не пустеет.
    Swap(Place, Place),
    /// `call f(…)` — вызов, результат которого единичный; `await call f(…)` — с приостановкой.
    Call {
        callee: Callee,
        args: Vec<Operand>,
        awaited: bool,
    },
    /// Опыт шага 3: `end r` — конец займа, который держит переменная `r`.
    End(String),
    /// `if x { … } else { … }`; `after` — состояние после слияния, если конец достижим.
    If {
        cond: Place,
        then: Block,
        otherwise: Block,
        after: Option<State>,
    },
    /// `switch место { case … }` по варианту или по значению скаляра.
    Switch {
        on: Place,
        cases: Vec<Case>,
        otherwise: Option<Block>,
        after: Option<State>,
    },
    /// `loop L [held: …] { … }`: `head` — состояние в начале каждого прохода,
    /// `after` — после выхода из цикла, если выход есть.
    Loop {
        label: String,
        head: State,
        body: Block,
        after: Option<State>,
    },
    Break(String),
    Continue(String),
    Return(Option<Operand>),
    /// `crash "сообщение"` — авария.
    Crash(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Case {
    pub label: CaseLabel,
    pub body: Block,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CaseLabel {
    /// Вариант перечисления.
    Variant(String),
    /// Значение скаляра: целое, символ или логическое.
    Value(Const),
}

/// Правая часть: откуда берётся значение.
#[derive(Debug, Clone, PartialEq)]
pub enum Rhs {
    Use(Operand),
    /// Операция с проверкой: `add.i64(…)`; операндов столько, сколько даёт `Op::arity`.
    Op {
        op: Op,
        ty: Scalar,
        args: Vec<Operand>,
    },
    /// Преобразование числа: `conv.i64.u8(…)`; если значение не помещается — авария.
    Conv {
        from: Scalar,
        to: Scalar,
        arg: Operand,
    },
    /// `call f(…)`; `await call f(…)` — вызов с приостановкой.
    Call {
        callee: Callee,
        args: Vec<Operand>,
        awaited: bool,
    },
    /// Запись — `make T(поля)`, скобки есть всегда, даже пустые; вариант — `make T.V`,
    /// `make T.V(значение)` или `make T.V(поля)`. Шаг 4: аргументы обобщения типа —
    /// `make Pair[i64](…)`.
    Make {
        ty: String,
        targs: Vec<GenArg>,
        variant: Option<String>,
        args: Option<Vec<Arg>>,
    },
    /// Кортеж, не меньше двух элементов.
    Tuple(Vec<Operand>),
    Array(Vec<Operand>),
}

/// Кого вызывает `call`.
#[derive(Debug, Clone, PartialEq)]
pub enum Callee {
    /// Функция по имени; шаг 4 — с аргументами обобщения: `f[i64]`.
    Func { name: String, args: Vec<GenArg> },
    /// Шаг 4: собственный метод типа — `(Pair[i64]).first[…]`.
    Inherent {
        ty: Type,
        method: String,
        args: Vec<GenArg>,
    },
    /// Шаг 4: метод интерфейса у типа — `(T as Eq).eq[…]`; у параметра типа вызов символический
    /// (`spec/ir-core.md`, решение 3).
    Iface {
        ty: Type,
        iface: IfaceRef,
        method: String,
        args: Vec<GenArg>,
    },
}

impl Callee {
    /// Вызов функции по имени без аргументов обобщения — как в шаге 2.
    pub fn func(name: &str) -> Callee {
        Callee::Func {
            name: name.to_string(),
            args: Vec::new(),
        }
    }

    /// Имя функции, если это вызов шага 2: функция по имени без аргументов обобщения.
    pub fn plain(&self) -> Option<&str> {
        match self {
            Callee::Func { name, args } if args.is_empty() => Some(name),
            _ => None,
        }
    }
}

/// Аргумент `make`: с именем поля или без.
#[derive(Debug, Clone, PartialEq)]
pub struct Arg {
    pub name: Option<String>,
    pub value: Operand,
}

/// Использование значения: каждое записано явно.
#[derive(Debug, Clone, PartialEq)]
pub enum Operand {
    Copy(Place),
    Move(Place),
    /// Заимствование для чтения; живёт до конца инструкции, в которой стоит.
    Borrow(Place),
    /// Заимствование для изменения.
    BorrowMut(Place),
    Const(Const),
}

/// Место: переменная и путь внутрь неё — поле, номер в кортеже или варианте, элемент массива.
/// `deref` — опыт шага 3: место начинается с того, на что ведёт ссылка в переменной, `*r.x`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Place {
    pub base: String,
    pub deref: bool,
    pub path: Vec<Seg>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Seg {
    /// `.имя` — поле записи, вариант перечисления или поле варианта.
    Field(String),
    /// `.0` — элемент кортежа или безымянное значение варианта.
    Pos(u32),
    /// `[i]` — элемент массива.
    Elem(Index),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Index {
    Var(String),
    Lit(u64),
}

/// Состояние владения в точке слияния: места, в которых есть значение, и — опыт шага 3 —
/// живые заёмы.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct State {
    pub held: Vec<Place>,
    pub loans: Vec<Loan>,
}

/// Опыт шага 3: живой заём в записанном состоянии — `r = x.f` или `m = mut y`. Заём называется
/// по переменной, которая его получила.
#[derive(Debug, Clone, PartialEq)]
pub struct Loan {
    pub name: String,
    pub place: Place,
    pub mutable: bool,
}

/// Константа. Её тип задаёт место, где она стоит.
#[derive(Debug, Clone, PartialEq)]
pub enum Const {
    Int(i128),
    /// Число с плавающей точкой — биты f64; только конечные значения.
    Float(u64),
    Bool(bool),
    Char(char),
    Unit,
}

/// Операции с проверкой.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Neg,
    And,
    Or,
    Xor,
    Not,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

pub const OPS: [Op; 18] = [
    Op::Add,
    Op::Sub,
    Op::Mul,
    Op::Div,
    Op::Rem,
    Op::Neg,
    Op::And,
    Op::Or,
    Op::Xor,
    Op::Not,
    Op::Shl,
    Op::Shr,
    Op::Eq,
    Op::Ne,
    Op::Lt,
    Op::Le,
    Op::Gt,
    Op::Ge,
];

impl Op {
    pub fn name(self) -> &'static str {
        match self {
            Op::Add => "add",
            Op::Sub => "sub",
            Op::Mul => "mul",
            Op::Div => "div",
            Op::Rem => "rem",
            Op::Neg => "neg",
            Op::And => "and",
            Op::Or => "or",
            Op::Xor => "xor",
            Op::Not => "not",
            Op::Shl => "shl",
            Op::Shr => "shr",
            Op::Eq => "eq",
            Op::Ne => "ne",
            Op::Lt => "lt",
            Op::Le => "le",
            Op::Gt => "gt",
            Op::Ge => "ge",
        }
    }

    pub fn from_name(name: &str) -> Option<Op> {
        OPS.iter().copied().find(|o| o.name() == name)
    }

    /// Число операндов: один у `neg` и `not`, два у остальных.
    pub fn arity(self) -> usize {
        match self {
            Op::Neg | Op::Not => 1,
            _ => 2,
        }
    }

    /// Может ли операция над значениями этого типа дать аварию — при каких-то операндах:
    /// переполнение, деление на ноль, сдвиг на ширину и больше (9.11–9.13). Дробные считаются
    /// по IEEE 754, без аварий.
    pub fn can_crash(self, ty: Scalar) -> bool {
        match self {
            Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Rem => ty.int_range().is_some(),
            Op::Neg => ty.is_signed(),
            Op::Shl | Op::Shr => true,
            Op::And | Op::Or | Op::Xor | Op::Not => false,
            Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge => false,
        }
    }
}

/// Может ли преобразование числа дать аварию: какое-то значение `from` не помещается в `to`
/// (9.17, 9.18). У символа значения — скалярные значения Unicode.
pub fn conv_can_crash(from: Scalar, to: Scalar) -> bool {
    let range = |s: Scalar| match s {
        Scalar::Char => Some((0, char::MAX as i128)),
        s => s.int_range(),
    };
    match (range(from), range(to)) {
        // между числами больше D7FF и меньше E000 символов нет
        (Some((lo, hi)), Some(_)) if to == Scalar::Char && from != Scalar::Char => {
            lo < 0 || hi > 0xD7FF
        }
        (Some((lo, hi)), Some((min, max))) => lo < min || hi > max,
        // NaN, бесконечность и большие числа в целое не помещаются
        (None, Some(_)) => true,
        // целое в дробное округляется, а `f64` бывает больше любого `f32`
        (_, None) => from == Scalar::F64 && to == Scalar::F32,
    }
}
