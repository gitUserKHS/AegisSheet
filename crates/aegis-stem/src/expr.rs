//! Equation compiler: text such as `sigma*(y - x)` or `dx/dt = r*x*(1 - x/K)` is parsed into an
//! AST and compiled into a small stack program evaluated against a slot array of `f64`.
//!
//! The language is deliberately close to what people write on paper and in Excel:
//! `+ - * / ^` (right-associative power), unary minus, comparisons that yield 1/0,
//! `&&`, `||`, `!`, function calls (`sin`, `exp`, `if(c, a, b)`, `min(a, b, ...)`) and the
//! constants `pi` and `e` (a variable of the same name wins).

use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Num(f64),
    Var(String),
    Neg(Box<Node>),
    Not(Box<Node>),
    Bin(BinOp, Box<Node>, Box<Node>),
    Call(String, Vec<Node>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    And,
    Or,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExprError {
    pub message: String,
    pub position: usize,
}

impl ExprError {
    fn new(message: impl Into<String>, position: usize) -> Self {
        Self { message: message.into(), position }
    }
}

impl fmt::Display for ExprError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (at character {})", self.message, self.position + 1)
    }
}

impl std::error::Error for ExprError {}

// ---------------------------------------------------------------------------------------------
// Lexer
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    Op(&'static str),
    LParen,
    RParen,
    Comma,
    End,
}

fn lex(src: &str) -> Result<Vec<(Tok, usize)>, ExprError> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        if c.is_ascii_digit() || (c == b'.' && i + 1 < b.len() && b[i + 1].is_ascii_digit()) {
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                i += 1;
            }
            if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
                let mut j = i + 1;
                if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
                    j += 1;
                }
                if j < b.len() && b[j].is_ascii_digit() {
                    while j < b.len() && b[j].is_ascii_digit() {
                        j += 1;
                    }
                    i = j;
                }
            }
            let text = &src[start..i];
            let v: f64 = text.parse().map_err(|_| ExprError::new(format!("bad number '{text}'"), start))?;
            out.push((Tok::Num(v), start));
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' || c >= 0x80 {
            // Identifiers may contain letters (any script), digits, '_' and '.' (e.g. `k.on`)
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.' || b[i] >= 0x80) {
                i += 1;
            }
            out.push((Tok::Ident(src[start..i].to_string()), start));
            continue;
        }
        // bytes, not str: the next character may be multi-byte
        let two: &[u8] = if i + 1 < b.len() { &b[i..i + 2] } else { b"" };
        let op2: Option<&'static str> = match two {
            b"<=" => Some("<="),
            b">=" => Some(">="),
            b"==" => Some("=="),
            b"!=" => Some("!="),
            b"<>" => Some("!="),
            b"&&" => Some("&&"),
            b"||" => Some("||"),
            b"**" => Some("^"),
            _ => None,
        };
        if let Some(op) = op2 {
            out.push((Tok::Op(op), start));
            i += 2;
            continue;
        }
        let tok = match c {
            b'+' => Tok::Op("+"),
            b'-' => Tok::Op("-"),
            b'*' => Tok::Op("*"),
            b'/' => Tok::Op("/"),
            b'^' => Tok::Op("^"),
            b'<' => Tok::Op("<"),
            b'>' => Tok::Op(">"),
            b'=' => Tok::Op("=="),
            b'!' => Tok::Op("!"),
            b'(' | b'[' => Tok::LParen,
            b')' | b']' => Tok::RParen,
            b',' => Tok::Comma,
            _ => {
                let ch = src[i..].chars().next().unwrap_or('?');
                return Err(ExprError::new(format!("unexpected character '{ch}'"), i));
            }
        };
        out.push((tok, start));
        i += 1;
    }
    out.push((Tok::End, src.len()));
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Parser (precedence climbing)
// ---------------------------------------------------------------------------------------------

struct Parser {
    toks: Vec<(Tok, usize)>,
    pos: usize,
    depth: usize,
}

const MAX_DEPTH: usize = 256;

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].0
    }
    fn at(&self) -> usize {
        self.toks[self.pos].1
    }
    fn bump(&mut self) -> Tok {
        let t = self.toks[self.pos].0.clone();
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        t
    }

    fn expr(&mut self) -> Result<Node, ExprError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(ExprError::new("expression nested too deeply", self.at()));
        }
        let r = self.or();
        self.depth -= 1;
        r
    }

    fn or(&mut self) -> Result<Node, ExprError> {
        let mut lhs = self.and()?;
        while *self.peek() == Tok::Op("||") {
            self.bump();
            let rhs = self.and()?;
            lhs = Node::Bin(BinOp::Or, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn and(&mut self) -> Result<Node, ExprError> {
        let mut lhs = self.cmp()?;
        while *self.peek() == Tok::Op("&&") {
            self.bump();
            let rhs = self.cmp()?;
            lhs = Node::Bin(BinOp::And, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn cmp(&mut self) -> Result<Node, ExprError> {
        let mut lhs = self.add()?;
        loop {
            let op = match self.peek() {
                Tok::Op("<") => BinOp::Lt,
                Tok::Op("<=") => BinOp::Le,
                Tok::Op(">") => BinOp::Gt,
                Tok::Op(">=") => BinOp::Ge,
                Tok::Op("==") => BinOp::Eq,
                Tok::Op("!=") => BinOp::Ne,
                _ => return Ok(lhs),
            };
            self.bump();
            let rhs = self.add()?;
            lhs = Node::Bin(op, Box::new(lhs), Box::new(rhs));
        }
    }

    fn add(&mut self) -> Result<Node, ExprError> {
        let mut lhs = self.mul()?;
        loop {
            let op = match self.peek() {
                Tok::Op("+") => BinOp::Add,
                Tok::Op("-") => BinOp::Sub,
                _ => return Ok(lhs),
            };
            self.bump();
            let rhs = self.mul()?;
            lhs = Node::Bin(op, Box::new(lhs), Box::new(rhs));
        }
    }

    fn mul(&mut self) -> Result<Node, ExprError> {
        let mut lhs = self.unary()?;
        loop {
            let op = match self.peek() {
                Tok::Op("*") => BinOp::Mul,
                Tok::Op("/") => BinOp::Div,
                // Implicit multiplication: `2x`, `2(x+1)`, `(a)(b)`
                Tok::Ident(_) | Tok::LParen | Tok::Num(_) if self.implicit_ok() => BinOp::Mul,
                _ => return Ok(lhs),
            };
            if matches!(self.peek(), Tok::Op(_)) {
                self.bump();
            }
            let rhs = self.unary()?;
            lhs = Node::Bin(op, Box::new(lhs), Box::new(rhs));
        }
    }

    fn implicit_ok(&self) -> bool {
        // Only directly after a number or a closing parenthesis (`2x`, `(a+b)c`), never `x y`
        if self.pos == 0 {
            return false;
        }
        matches!(self.toks[self.pos - 1].0, Tok::Num(_) | Tok::RParen)
    }

    fn unary(&mut self) -> Result<Node, ExprError> {
        match self.peek() {
            Tok::Op("-") => {
                self.bump();
                // -x^2 = -(x^2), like mathematics (Excel differs; equations follow the textbook)
                let inner = self.unary()?;
                Ok(match inner {
                    Node::Num(v) => Node::Num(-v),
                    other => Node::Neg(Box::new(other)),
                })
            }
            Tok::Op("+") => {
                self.bump();
                self.unary()
            }
            Tok::Op("!") => {
                self.bump();
                Ok(Node::Not(Box::new(self.unary()?)))
            }
            _ => self.pow(),
        }
    }

    fn pow(&mut self) -> Result<Node, ExprError> {
        let base = self.primary()?;
        if *self.peek() == Tok::Op("^") {
            self.bump();
            let exp = self.unary()?; // right-associative, allows 2^-1
            return Ok(Node::Bin(BinOp::Pow, Box::new(base), Box::new(exp)));
        }
        Ok(base)
    }

    fn primary(&mut self) -> Result<Node, ExprError> {
        let at = self.at();
        match self.bump() {
            Tok::Num(v) => Ok(Node::Num(v)),
            Tok::Ident(name) => {
                if *self.peek() == Tok::LParen {
                    self.bump();
                    let mut args = Vec::new();
                    if *self.peek() != Tok::RParen {
                        loop {
                            args.push(self.expr()?);
                            if *self.peek() == Tok::Comma {
                                self.bump();
                                continue;
                            }
                            break;
                        }
                    }
                    if self.bump() != Tok::RParen {
                        return Err(ExprError::new(format!("missing ')' after arguments of {name}"), self.at()));
                    }
                    Ok(Node::Call(name.to_ascii_lowercase(), args))
                } else {
                    Ok(Node::Var(name))
                }
            }
            Tok::LParen => {
                let e = self.expr()?;
                if self.bump() != Tok::RParen {
                    return Err(ExprError::new("missing ')'", self.at()));
                }
                Ok(e)
            }
            Tok::End => Err(ExprError::new("unexpected end of expression", at)),
            t => Err(ExprError::new(format!("unexpected {}", describe(&t)), at)),
        }
    }
}

fn describe(t: &Tok) -> String {
    match t {
        Tok::Num(v) => format!("number {v}"),
        Tok::Ident(s) => format!("name '{s}'"),
        Tok::Op(o) => format!("operator '{o}'"),
        Tok::LParen => "'('".into(),
        Tok::RParen => "')'".into(),
        Tok::Comma => "','".into(),
        Tok::End => "end of input".into(),
    }
}

/// Parses an expression into an AST.
pub fn parse(src: &str) -> Result<Node, ExprError> {
    let toks = lex(src)?;
    let mut p = Parser { toks, pos: 0, depth: 0 };
    let node = p.expr()?;
    if *p.peek() != Tok::End {
        return Err(ExprError::new(format!("unexpected {}", describe(p.peek())), p.at()));
    }
    Ok(node)
}

impl Node {
    /// Every variable name the expression reads (in first-use order, without duplicates).
    pub fn variables(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.collect_vars(&mut out);
        out
    }

    fn collect_vars(&self, out: &mut Vec<String>) {
        match self {
            Node::Num(_) => {}
            Node::Var(v) => {
                if !out.contains(v) {
                    out.push(v.clone());
                }
            }
            Node::Neg(a) | Node::Not(a) => a.collect_vars(out),
            Node::Bin(_, a, b) => {
                a.collect_vars(out);
                b.collect_vars(out);
            }
            Node::Call(_, args) => args.iter().for_each(|a| a.collect_vars(out)),
        }
    }

    /// Symbolic derivative with respect to `var` (simplified lightly). Functions without a known
    /// derivative return `None`; callers then fall back to numerical differentiation.
    pub fn derivative(&self, var: &str) -> Option<Node> {
        use BinOp::*;
        let d = |n: &Node| n.derivative(var);
        let num = Node::Num;
        let bx = Box::new;
        Some(simplify(match self {
            Node::Num(_) => num(0.0),
            Node::Var(v) => num(if v == var { 1.0 } else { 0.0 }),
            Node::Neg(a) => Node::Neg(bx(d(a)?)),
            Node::Not(_) => num(0.0),
            Node::Bin(op, a, b) => match op {
                Add => Node::Bin(Add, bx(d(a)?), bx(d(b)?)),
                Sub => Node::Bin(Sub, bx(d(a)?), bx(d(b)?)),
                Mul => Node::Bin(Add, bx(Node::Bin(Mul, bx(d(a)?), b.clone())), bx(Node::Bin(Mul, a.clone(), bx(d(b)?)))),
                Div => Node::Bin(
                    Div,
                    bx(Node::Bin(Sub, bx(Node::Bin(Mul, bx(d(a)?), b.clone())), bx(Node::Bin(Mul, a.clone(), bx(d(b)?))))),
                    bx(Node::Bin(Pow, b.clone(), bx(num(2.0)))),
                ),
                Pow => {
                    if let Node::Num(n) = **b {
                        // d(a^n) = n a^(n-1) a'
                        Node::Bin(Mul, bx(Node::Bin(Mul, bx(num(n)), bx(Node::Bin(Pow, a.clone(), bx(num(n - 1.0)))))), bx(d(a)?))
                    } else {
                        // d(a^b) = a^b (b' ln a + b a'/a)
                        Node::Bin(
                            Mul,
                            bx(self.clone()),
                            bx(Node::Bin(
                                Add,
                                bx(Node::Bin(Mul, bx(d(b)?), bx(Node::Call("ln".into(), vec![(**a).clone()])))),
                                bx(Node::Bin(Div, bx(Node::Bin(Mul, b.clone(), bx(d(a)?))), a.clone())),
                            )),
                        )
                    }
                }
                _ => num(0.0),
            },
            Node::Call(f, args) => {
                if args.len() != 1 {
                    return None;
                }
                let u = &args[0];
                let du = d(u)?;
                let call = |name: &str, x: Node| Node::Call(name.into(), vec![x]);
                let outer = match f.as_str() {
                    "sin" => call("cos", u.clone()),
                    "cos" => Node::Neg(bx(call("sin", u.clone()))),
                    "tan" => Node::Bin(Div, bx(num(1.0)), bx(Node::Bin(Pow, bx(call("cos", u.clone())), bx(num(2.0))))),
                    "exp" => call("exp", u.clone()),
                    "ln" | "log" => Node::Bin(Div, bx(num(1.0)), bx(u.clone())),
                    "log10" => Node::Bin(Div, bx(num(1.0)), bx(Node::Bin(Mul, bx(u.clone()), bx(num(std::f64::consts::LN_10))))),
                    "sqrt" => Node::Bin(Div, bx(num(0.5)), bx(call("sqrt", u.clone()))),
                    "sinh" => call("cosh", u.clone()),
                    "cosh" => call("sinh", u.clone()),
                    "tanh" => Node::Bin(Sub, bx(num(1.0)), bx(Node::Bin(Pow, bx(call("tanh", u.clone())), bx(num(2.0))))),
                    "atan" => Node::Bin(Div, bx(num(1.0)), bx(Node::Bin(Add, bx(num(1.0)), bx(Node::Bin(Pow, bx(u.clone()), bx(num(2.0))))))),
                    "abs" => call("sign", u.clone()),
                    _ => return None,
                };
                Node::Bin(Mul, bx(outer), bx(du))
            }
        }))
    }
}

fn simplify(n: Node) -> Node {
    use BinOp::*;
    match n {
        Node::Bin(op, a, b) => {
            let a = simplify(*a);
            let b = simplify(*b);
            match (op, &a, &b) {
                (_, Node::Num(x), Node::Num(y)) if !matches!(op, And | Or) => Node::Num(apply_bin(op, *x, *y)),
                (Add, Node::Num(z), _) if *z == 0.0 => b,
                (Add | Sub, _, Node::Num(z)) if *z == 0.0 => a,
                (Sub, Node::Num(z), _) if *z == 0.0 => Node::Neg(Box::new(b)),
                (Mul, Node::Num(z), _) | (Mul, _, Node::Num(z)) if *z == 0.0 => Node::Num(0.0),
                (Mul, Node::Num(o), _) if *o == 1.0 => b,
                (Mul | Div, _, Node::Num(o)) if *o == 1.0 => a,
                (Pow, _, Node::Num(o)) if *o == 1.0 => a,
                (Pow, _, Node::Num(z)) if *z == 0.0 => Node::Num(1.0),
                _ => Node::Bin(op, Box::new(a), Box::new(b)),
            }
        }
        Node::Neg(a) => match simplify(*a) {
            Node::Num(v) => Node::Num(-v),
            Node::Neg(inner) => *inner,
            other => Node::Neg(Box::new(other)),
        },
        other => other,
    }
}

impl Node {
    /// Binding strength used for printing with minimal parentheses.
    fn precedence(&self) -> u8 {
        match self {
            Node::Bin(op, ..) => match op {
                BinOp::Or => 1,
                BinOp::And => 2,
                BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::Eq | BinOp::Ne => 3,
                BinOp::Add | BinOp::Sub => 4,
                BinOp::Mul | BinOp::Div => 5,
                BinOp::Pow => 7,
            },
            Node::Neg(_) | Node::Not(_) => 6,
            Node::Num(v) if *v < 0.0 => 6,
            _ => 8,
        }
    }
}

fn wrap(f: &mut fmt::Formatter<'_>, n: &Node, parens: bool) -> fmt::Result {
    if parens {
        write!(f, "({n})")
    } else {
        write!(f, "{n}")
    }
}

impl fmt::Display for Node {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Node::Num(v) => write!(f, "{v}"),
            Node::Var(v) => write!(f, "{v}"),
            Node::Neg(a) | Node::Not(a) => {
                write!(f, "{}", if matches!(self, Node::Neg(_)) { "-" } else { "!" })?;
                wrap(f, a, a.precedence() <= 6)
            }
            Node::Bin(op, a, b) => {
                let p = self.precedence();
                let s = match op {
                    BinOp::Add => " + ",
                    BinOp::Sub => " - ",
                    BinOp::Mul => "*",
                    BinOp::Div => "/",
                    BinOp::Pow => "^",
                    BinOp::Lt => " < ",
                    BinOp::Le => " <= ",
                    BinOp::Gt => " > ",
                    BinOp::Ge => " >= ",
                    BinOp::Eq => " == ",
                    BinOp::Ne => " != ",
                    BinOp::And => " && ",
                    BinOp::Or => " || ",
                };
                // `^` is right-associative and binds tighter than unary minus
                let (left_parens, right_parens) = if *op == BinOp::Pow {
                    (a.precedence() <= p, b.precedence() < p)
                } else {
                    (
                        a.precedence() < p,
                        b.precedence() <= p
                            && !(b.precedence() == p && matches!(op, BinOp::Add | BinOp::Mul) && matches!(b.as_ref(), Node::Bin(o, ..) if o == op))
                            || b.precedence() == 6,
                    )
                };
                wrap(f, a, left_parens)?;
                write!(f, "{s}")?;
                wrap(f, b, right_parens)
            }
            Node::Call(name, args) => {
                write!(f, "{name}(")?;
                for (i, a) in args.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{a}")?;
                }
                write!(f, ")")
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Compiled program
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
enum Ins {
    Const(f64),
    Load(u32),
    Neg,
    Not,
    Bin(BinOp),
    F1(fn(f64) -> f64),
    F2(fn(f64, f64) -> f64),
    If,
    Min(u32),
    Max(u32),
    Sum(u32),
}

/// A compiled expression: evaluate with a slice of slot values in the order of the symbol table
/// it was compiled against.
#[derive(Debug, Clone)]
pub struct Program {
    code: Vec<Ins>,
    max_stack: usize,
    source: String,
}

fn apply_bin(op: BinOp, a: f64, b: f64) -> f64 {
    let t = |c: bool| if c { 1.0 } else { 0.0 };
    match op {
        BinOp::Add => a + b,
        BinOp::Sub => a - b,
        BinOp::Mul => a * b,
        BinOp::Div => a / b,
        BinOp::Pow => {
            if b == 2.0 {
                a * a
            } else if b == 0.5 {
                a.sqrt()
            } else if b.fract() == 0.0 && b.abs() <= 64.0 {
                a.powi(b as i32)
            } else {
                a.powf(b)
            }
        }
        BinOp::Lt => t(a < b),
        BinOp::Le => t(a <= b),
        BinOp::Gt => t(a > b),
        BinOp::Ge => t(a >= b),
        BinOp::Eq => t(a == b),
        BinOp::Ne => t(a != b),
        BinOp::And => t(a != 0.0 && b != 0.0),
        BinOp::Or => t(a != 0.0 || b != 0.0),
    }
}

fn f1(name: &str) -> Option<fn(f64) -> f64> {
    Some(match name {
        "sin" => f64::sin,
        "cos" => f64::cos,
        "tan" => f64::tan,
        "asin" => f64::asin,
        "acos" => f64::acos,
        "atan" => f64::atan,
        "sinh" => f64::sinh,
        "cosh" => f64::cosh,
        "tanh" => f64::tanh,
        "asinh" => f64::asinh,
        "acosh" => f64::acosh,
        "atanh" => f64::atanh,
        "exp" => f64::exp,
        "ln" | "log" => f64::ln,
        "log10" => f64::log10,
        "log2" => f64::log2,
        "sqrt" => f64::sqrt,
        "cbrt" => f64::cbrt,
        "abs" => f64::abs,
        "sign" | "sgn" => |x: f64| {
            if x > 0.0 {
                1.0
            } else if x < 0.0 {
                -1.0
            } else {
                0.0
            }
        },
        "floor" => f64::floor,
        "ceil" => f64::ceil,
        "round" => f64::round,
        "trunc" => f64::trunc,
        "step" | "heaviside" => |x: f64| if x >= 0.0 { 1.0 } else { 0.0 },
        "sigmoid" | "logistic" => |x: f64| 1.0 / (1.0 + (-x).exp()),
        "erf" => crate::special::erf,
        "erfc" => crate::special::erfc,
        "gamma" => crate::special::gamma,
        "lgamma" => crate::special::ln_gamma,
        "normcdf" | "phi" => crate::special::norm_cdf,
        "normpdf" => crate::special::norm_pdf,
        "norminv" => crate::special::norm_inv,
        "relu" => |x: f64| x.max(0.0),
        "deg" => f64::to_degrees,
        "rad" => f64::to_radians,
        _ => return None,
    })
}

fn f2(name: &str) -> Option<fn(f64, f64) -> f64> {
    Some(match name {
        "atan2" => f64::atan2,
        "pow" => f64::powf,
        "hypot" => f64::hypot,
        "mod" => |a: f64, b: f64| a - b * (a / b).floor(),
        "rem" | "fmod" => |a: f64, b: f64| a % b,
        "logb" => |x: f64, b: f64| x.ln() / b.ln(),
        "root" => |x: f64, n: f64| if x < 0.0 && n % 2.0 == 1.0 { -(-x).powf(1.0 / n) } else { x.powf(1.0 / n) },
        "pulse" => |t: f64, w: f64| if t >= 0.0 && t < w { 1.0 } else { 0.0 },
        _ => return None,
    })
}

/// Names of the functions the equation language understands (for help text).
pub const FUNCTIONS: &[&str] = &[
    "sin", "cos", "tan", "asin", "acos", "atan", "atan2", "sinh", "cosh", "tanh", "asinh", "acosh", "atanh", "exp", "ln", "log", "log10", "log2", "logb",
    "sqrt", "cbrt", "root", "abs", "sign", "floor", "ceil", "round", "trunc", "mod", "rem", "pow", "hypot", "min", "max", "sum", "if", "clamp", "step",
    "pulse", "sigmoid", "relu", "erf", "erfc", "gamma", "lgamma", "normcdf", "normpdf", "norminv", "deg", "rad",
];

/// Maps variable names to slot indices.
#[derive(Debug, Clone, Default)]
pub struct Symbols {
    names: Vec<String>,
    index: HashMap<String, usize>,
}

impl Symbols {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_names<S: AsRef<str>>(names: &[S]) -> Self {
        let mut s = Self::new();
        for n in names {
            s.add(n.as_ref());
        }
        s
    }

    /// Adds a symbol (or returns the existing slot).
    pub fn add(&mut self, name: &str) -> usize {
        if let Some(&i) = self.index.get(name) {
            return i;
        }
        self.names.push(name.to_string());
        self.index.insert(name.to_string(), self.names.len() - 1);
        self.names.len() - 1
    }

    pub fn get(&self, name: &str) -> Option<usize> {
        self.index.get(name).copied()
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }
}

impl Program {
    /// Compiles an AST against a symbol table. Unknown names are an error that lists them.
    pub fn compile(node: &Node, symbols: &Symbols) -> Result<Program, ExprError> {
        let mut code = Vec::new();
        let mut unknown = Vec::new();
        emit(node, symbols, &mut code, &mut unknown)?;
        if !unknown.is_empty() {
            return Err(ExprError::new(format!("unknown name(s): {}", unknown.join(", ")), 0));
        }
        // Stack depth
        let mut depth: isize = 0;
        let mut max: isize = 0;
        for ins in &code {
            depth += match ins {
                Ins::Const(_) | Ins::Load(_) => 1,
                Ins::Neg | Ins::Not | Ins::F1(_) => 0,
                Ins::Bin(_) | Ins::F2(_) => -1,
                Ins::If => -2,
                Ins::Min(n) | Ins::Max(n) | Ins::Sum(n) => 1 - *n as isize,
            };
            max = max.max(depth);
        }
        Ok(Program { code, max_stack: max.max(1) as usize, source: node.to_string() })
    }

    /// Parses and compiles in one step.
    pub fn from_source(src: &str, symbols: &Symbols) -> Result<Program, ExprError> {
        let node = parse(src)?;
        let mut p = Self::compile(&node, symbols)?;
        p.source = src.to_string();
        Ok(p)
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    /// Returns the constant value when the program reads no variables.
    pub fn as_constant(&self) -> Option<f64> {
        match self.code.as_slice() {
            [Ins::Const(v)] => Some(*v),
            _ => None,
        }
    }

    /// Evaluates with a caller-provided scratch stack (no allocation in hot loops).
    #[inline]
    pub fn eval_with(&self, slots: &[f64], stack: &mut Vec<f64>) -> f64 {
        stack.clear();
        if stack.capacity() < self.max_stack {
            stack.reserve(self.max_stack);
        }
        for ins in &self.code {
            match *ins {
                Ins::Const(v) => stack.push(v),
                Ins::Load(i) => stack.push(slots[i as usize]),
                Ins::Neg => {
                    let a = stack.pop().unwrap_or(f64::NAN);
                    stack.push(-a);
                }
                Ins::Not => {
                    let a = stack.pop().unwrap_or(f64::NAN);
                    stack.push(if a == 0.0 { 1.0 } else { 0.0 });
                }
                Ins::Bin(op) => {
                    let b = stack.pop().unwrap_or(f64::NAN);
                    let a = stack.pop().unwrap_or(f64::NAN);
                    stack.push(apply_bin(op, a, b));
                }
                Ins::F1(f) => {
                    let a = stack.pop().unwrap_or(f64::NAN);
                    stack.push(f(a));
                }
                Ins::F2(f) => {
                    let b = stack.pop().unwrap_or(f64::NAN);
                    let a = stack.pop().unwrap_or(f64::NAN);
                    stack.push(f(a, b));
                }
                Ins::If => {
                    let e = stack.pop().unwrap_or(f64::NAN);
                    let t = stack.pop().unwrap_or(f64::NAN);
                    let c = stack.pop().unwrap_or(f64::NAN);
                    stack.push(if c.is_nan() {
                        f64::NAN
                    } else if c != 0.0 {
                        t
                    } else {
                        e
                    });
                }
                Ins::Min(n) | Ins::Max(n) | Ins::Sum(n) => {
                    let n = n as usize;
                    let start = stack.len() - n;
                    let v = match *ins {
                        Ins::Min(_) => stack[start..].iter().copied().fold(f64::INFINITY, f64::min),
                        Ins::Max(_) => stack[start..].iter().copied().fold(f64::NEG_INFINITY, f64::max),
                        _ => stack[start..].iter().sum(),
                    };
                    stack.truncate(start);
                    stack.push(v);
                }
            }
        }
        stack.pop().unwrap_or(f64::NAN)
    }

    /// Convenience evaluation (allocates a stack).
    pub fn eval(&self, slots: &[f64]) -> f64 {
        let mut st = Vec::with_capacity(self.max_stack);
        self.eval_with(slots, &mut st)
    }
}

fn emit(node: &Node, sy: &Symbols, code: &mut Vec<Ins>, unknown: &mut Vec<String>) -> Result<(), ExprError> {
    // Constant folding: a subtree without variables becomes one constant
    if !matches!(node, Node::Num(_)) && is_constant(node, sy) {
        let mut tmp = Vec::new();
        let mut unk = Vec::new();
        emit_raw(node, sy, &mut tmp, &mut unk)?;
        if unk.is_empty() {
            let p = Program { code: tmp, max_stack: 64, source: String::new() };
            code.push(Ins::Const(p.eval(&[])));
            return Ok(());
        }
    }
    emit_raw(node, sy, code, unknown)
}

fn is_constant(node: &Node, sy: &Symbols) -> bool {
    match node {
        Node::Num(_) => true,
        Node::Var(v) => sy.get(v).is_none() && matches!(v.as_str(), "pi" | "PI" | "π" | "e" | "inf" | "Inf"),
        Node::Call(_, args) => args.iter().all(|a| is_constant(a, sy)),
        Node::Neg(a) | Node::Not(a) => is_constant(a, sy),
        Node::Bin(_, a, b) => is_constant(a, sy) && is_constant(b, sy),
    }
}

fn emit_raw(node: &Node, sy: &Symbols, code: &mut Vec<Ins>, unknown: &mut Vec<String>) -> Result<(), ExprError> {
    match node {
        Node::Num(v) => code.push(Ins::Const(*v)),
        Node::Var(name) => {
            if let Some(i) = sy.get(name) {
                code.push(Ins::Load(i as u32));
            } else {
                let c = match name.as_str() {
                    "pi" | "PI" | "π" => Some(std::f64::consts::PI),
                    "e" => Some(std::f64::consts::E),
                    "inf" | "Inf" => Some(f64::INFINITY),
                    _ => None,
                };
                match c {
                    Some(v) => code.push(Ins::Const(v)),
                    None => {
                        if !unknown.contains(name) {
                            unknown.push(name.clone());
                        }
                        code.push(Ins::Const(f64::NAN));
                    }
                }
            }
        }
        Node::Neg(a) => {
            emit(a, sy, code, unknown)?;
            code.push(Ins::Neg);
        }
        Node::Not(a) => {
            emit(a, sy, code, unknown)?;
            code.push(Ins::Not);
        }
        Node::Bin(op, a, b) => {
            emit(a, sy, code, unknown)?;
            emit(b, sy, code, unknown)?;
            code.push(Ins::Bin(*op));
        }
        Node::Call(name, args) => {
            let n = args.len();
            let arity_err = |want: &str| ExprError::new(format!("{name}() takes {want} argument(s), got {n}"), 0);
            match name.as_str() {
                "if" => {
                    if n != 3 {
                        return Err(arity_err("3"));
                    }
                    for a in args {
                        emit(a, sy, code, unknown)?;
                    }
                    code.push(Ins::If);
                }
                "min" | "max" | "sum" => {
                    if n == 0 {
                        return Err(arity_err("at least 1"));
                    }
                    for a in args {
                        emit(a, sy, code, unknown)?;
                    }
                    code.push(match name.as_str() {
                        "min" => Ins::Min(n as u32),
                        "max" => Ins::Max(n as u32),
                        _ => Ins::Sum(n as u32),
                    });
                }
                "clamp" => {
                    if n != 3 {
                        return Err(arity_err("3"));
                    }
                    // clamp(x, lo, hi) = min(max(x, lo), hi)
                    emit(&args[0], sy, code, unknown)?;
                    emit(&args[1], sy, code, unknown)?;
                    code.push(Ins::Max(2));
                    emit(&args[2], sy, code, unknown)?;
                    code.push(Ins::Min(2));
                }
                _ => {
                    if let Some(f) = f1(name) {
                        if n != 1 {
                            return Err(arity_err("1"));
                        }
                        emit(&args[0], sy, code, unknown)?;
                        code.push(Ins::F1(f));
                    } else if let Some(f) = f2(name) {
                        if n != 2 {
                            return Err(arity_err("2"));
                        }
                        emit(&args[0], sy, code, unknown)?;
                        emit(&args[1], sy, code, unknown)?;
                        code.push(Ins::F2(f));
                    } else {
                        return Err(ExprError::new(format!("unknown function '{name}'"), 0));
                    }
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Parameter lists and equation systems
// ---------------------------------------------------------------------------------------------

/// Parses `name=value` pairs separated by `,`, `;` or new lines. Values may be expressions that
/// use earlier names (`k=2, m=1, w=sqrt(k/m)`).
pub fn parse_assignments(text: &str) -> Result<Vec<(String, f64)>, ExprError> {
    let mut out: Vec<(String, f64)> = Vec::new();
    for part in split_top_level(text) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let eq = part.find('=').ok_or_else(|| ExprError::new(format!("expected name=value in '{part}'"), 0))?;
        let name = part[..eq].trim();
        if !valid_name(name) {
            return Err(ExprError::new(format!("invalid name '{name}'"), 0));
        }
        let names: Vec<&str> = out.iter().map(|(n, _)| n.as_str()).collect();
        let sy = Symbols::from_names(&names);
        let vals: Vec<f64> = out.iter().map(|(_, v)| *v).collect();
        let prog = Program::from_source(&part[eq + 1..], &sy)?;
        let v = prog.eval(&vals);
        if let Some(slot) = out.iter_mut().find(|(n, _)| n == name) {
            slot.1 = v;
        } else {
            out.push((name.to_string(), v));
        }
    }
    Ok(out)
}

/// Splits on `,`, `;` and new lines that are not inside parentheses.
pub fn split_top_level(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    for (i, c) in text.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            ',' | ';' | '\n' | '\r' if depth == 0 => {
                parts.push(&text[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

pub fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_alphabetic() || c == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_alphanumeric() || c == '_' || c == '.')
}

/// One line of an equation system.
#[derive(Debug, Clone, PartialEq)]
pub enum Equation {
    /// `dx/dt = rhs` or `x' = rhs`
    Derivative { state: String, rhs: Node },
    /// `name = rhs`: an auxiliary quantity evaluated before the derivatives
    Auxiliary { name: String, rhs: Node },
}

/// A parsed system of first-order ODEs.
#[derive(Debug, Clone)]
pub struct EquationSystem {
    pub independent: String,
    pub equations: Vec<Equation>,
}

impl EquationSystem {
    /// Parses lines like `dx/dt = sigma*(y-x)`, `y' = x`, `d(theta)/dt = w`, `r = sqrt(x^2+y^2)`.
    /// Equations are separated by `;` or new lines (commas inside arguments are fine).
    pub fn parse(text: &str) -> Result<EquationSystem, ExprError> {
        let mut equations = Vec::new();
        let mut independent: Option<String> = None;
        for raw in text.split([';', '\n', '\r']) {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
                continue;
            }
            let eq = line.find('=').ok_or_else(|| ExprError::new(format!("expected '=' in '{line}'"), 0))?;
            if line[eq + 1..].starts_with('=') {
                return Err(ExprError::new(format!("use a single '=' in '{line}'"), eq));
            }
            let lhs = line[..eq].trim().replace(' ', "");
            let rhs = parse(&line[eq + 1..]).map_err(|e| ExprError::new(format!("{line}: {}", e.message), e.position))?;
            if let Some((state, ind)) = parse_derivative_lhs(&lhs) {
                if let Some(prev) = &independent {
                    if *prev != ind {
                        return Err(ExprError::new(format!("mixed independent variables '{prev}' and '{ind}'"), 0));
                    }
                } else {
                    independent = Some(ind);
                }
                if equations.iter().any(|e| matches!(e, Equation::Derivative { state: s, .. } if *s == state)) {
                    return Err(ExprError::new(format!("'{state}' has two derivative equations"), 0));
                }
                equations.push(Equation::Derivative { state, rhs });
            } else if let Some(state) = lhs.strip_suffix('\'') {
                if !valid_name(state) {
                    return Err(ExprError::new(format!("invalid state name '{state}'"), 0));
                }
                equations.push(Equation::Derivative { state: state.to_string(), rhs });
            } else {
                if !valid_name(&lhs) {
                    return Err(ExprError::new(format!("left side '{lhs}' is neither dx/dt, x' nor a name"), 0));
                }
                equations.push(Equation::Auxiliary { name: lhs, rhs });
            }
        }
        if !equations.iter().any(|e| matches!(e, Equation::Derivative { .. })) {
            return Err(ExprError::new("no derivative equation (write dx/dt = ... or x' = ...)", 0));
        }
        Ok(EquationSystem { independent: independent.unwrap_or_else(|| "t".to_string()), equations })
    }

    pub fn states(&self) -> Vec<String> {
        self.equations
            .iter()
            .filter_map(|e| match e {
                Equation::Derivative { state, .. } => Some(state.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn auxiliaries(&self) -> Vec<String> {
        self.equations
            .iter()
            .filter_map(|e| match e {
                Equation::Auxiliary { name, .. } => Some(name.clone()),
                _ => None,
            })
            .collect()
    }

    /// Names used by the equations that are neither states, auxiliaries nor the independent
    /// variable: these must be supplied as parameters.
    pub fn free_parameters(&self) -> Vec<String> {
        let states = self.states();
        let aux = self.auxiliaries();
        let mut out = Vec::new();
        for e in &self.equations {
            let rhs = match e {
                Equation::Derivative { rhs, .. } | Equation::Auxiliary { rhs, .. } => rhs,
            };
            for v in rhs.variables() {
                if v != self.independent
                    && !states.contains(&v)
                    && !aux.contains(&v)
                    && !out.contains(&v)
                    && !matches!(v.as_str(), "pi" | "PI" | "e" | "π" | "inf" | "Inf")
                {
                    out.push(v);
                }
            }
        }
        out
    }

    /// Compiles the system with the given parameter values.
    pub fn compile(&self, params: &[(String, f64)]) -> Result<CompiledSystem, ExprError> {
        let states = self.states();
        let missing: Vec<String> = self.free_parameters().into_iter().filter(|p| !params.iter().any(|(n, _)| n == p)).collect();
        if !missing.is_empty() {
            return Err(ExprError::new(format!("missing parameter value(s): {}", missing.join(", ")), 0));
        }
        let mut sy = Symbols::new();
        sy.add(&self.independent);
        for s in &states {
            sy.add(s);
        }
        let param_base = sy.len();
        for (n, _) in params {
            sy.add(n);
        }
        let mut aux = Vec::new();
        let mut rhs = vec![None; states.len()];
        for e in &self.equations {
            match e {
                Equation::Auxiliary { name, rhs: node } => {
                    let prog = Program::compile(node, &sy)?;
                    let slot = sy.add(name);
                    aux.push((slot, prog));
                }
                Equation::Derivative { .. } => {}
            }
        }
        for e in &self.equations {
            if let Equation::Derivative { state, rhs: node } = e {
                let idx = states.iter().position(|s| s == state).unwrap_or(0);
                rhs[idx] = Some(Program::compile(node, &sy)?);
            }
        }
        let mut template = vec![0.0; sy.len()];
        for (i, (n, v)) in params.iter().enumerate() {
            let slot = sy.get(n).unwrap_or(param_base + i);
            template[slot] = *v;
        }
        Ok(CompiledSystem {
            dim: states.len(),
            states,
            independent: self.independent.clone(),
            aux,
            rhs: rhs.into_iter().map(|p| p.expect("every state has an equation")).collect(),
            template,
            symbols: sy,
        })
    }
}

fn parse_derivative_lhs(lhs: &str) -> Option<(String, String)> {
    // d<x>/d<t>, d(x)/dt
    let rest = lhs.strip_prefix('d')?;
    let slash = rest.find('/')?;
    let (num, den) = (&rest[..slash], &rest[slash + 1..]);
    let num = num.trim_start_matches('(').trim_end_matches(')');
    let den = den.strip_prefix('d')?;
    let den = den.trim_start_matches('(').trim_end_matches(')');
    if valid_name(num) && valid_name(den) {
        Some((num.to_string(), den.to_string()))
    } else {
        None
    }
}

/// A compiled first-order system `y' = f(t, y)`.
#[derive(Debug, Clone)]
pub struct CompiledSystem {
    pub dim: usize,
    pub states: Vec<String>,
    pub independent: String,
    aux: Vec<(usize, Program)>,
    rhs: Vec<Program>,
    template: Vec<f64>,
    symbols: Symbols,
}

/// Reusable buffers for evaluating a compiled system without allocating.
#[derive(Debug, Clone, Default)]
pub struct SystemScratch {
    slots: Vec<f64>,
    stack: Vec<f64>,
}

impl CompiledSystem {
    pub fn scratch(&self) -> SystemScratch {
        SystemScratch { slots: self.template.clone(), stack: Vec::with_capacity(32) }
    }

    /// Sets a parameter value (returns false when the name is unknown).
    pub fn set_param(&mut self, name: &str, value: f64) -> bool {
        match self.symbols.get(name) {
            Some(i) if i > self.dim => {
                self.template[i] = value;
                true
            }
            _ => false,
        }
    }

    /// Evaluates the derivatives into `dy`.
    #[inline]
    pub fn eval(&self, t: f64, y: &[f64], dy: &mut [f64], s: &mut SystemScratch) {
        if s.slots.len() != self.template.len() {
            s.slots = self.template.clone();
        }
        s.slots[0] = t;
        s.slots[1..=self.dim].copy_from_slice(&y[..self.dim]);
        for (slot, p) in &self.aux {
            let v = p.eval_with(&s.slots, &mut s.stack);
            s.slots[*slot] = v;
        }
        for (i, p) in self.rhs.iter().enumerate() {
            dy[i] = p.eval_with(&s.slots, &mut s.stack);
        }
    }

    /// Auxiliary quantity values at a state (for output columns).
    pub fn aux_values(&self, t: f64, y: &[f64], s: &mut SystemScratch) -> Vec<(String, f64)> {
        let mut dy = vec![0.0; self.dim];
        self.eval(t, y, &mut dy, s);
        self.aux.iter().map(|(slot, _)| (self.symbols.names()[*slot].clone(), s.slots[*slot])).collect()
    }

    pub fn aux_names(&self) -> Vec<String> {
        self.aux.iter().map(|(slot, _)| self.symbols.names()[*slot].clone()).collect()
    }
}

/// A scalar function of named variables compiled from text, e.g. objective functions.
#[derive(Debug, Clone)]
pub struct Function {
    pub vars: Vec<String>,
    program: Program,
    slots: Vec<f64>,
    var_slots: Vec<usize>,
}

impl Function {
    /// `vars` are the arguments in order; `params` are fixed named values.
    pub fn new(src: &str, vars: &[String], params: &[(String, f64)]) -> Result<Function, ExprError> {
        let mut sy = Symbols::new();
        let var_slots: Vec<usize> = vars.iter().map(|v| sy.add(v)).collect();
        for (n, _) in params {
            sy.add(n);
        }
        let program = Program::from_source(src, &sy)?;
        let mut slots = vec![0.0; sy.len()];
        for (n, v) in params {
            if let Some(i) = sy.get(n) {
                if !var_slots.contains(&i) {
                    slots[i] = *v;
                }
            }
        }
        Ok(Function { vars: vars.to_vec(), program, slots, var_slots })
    }

    /// Evaluates at `x` (one value per variable). Not thread-safe; clone per thread.
    pub fn call(&mut self, x: &[f64]) -> f64 {
        for (k, &s) in self.var_slots.iter().enumerate() {
            self.slots[s] = x[k];
        }
        self.program.eval(&self.slots)
    }

    pub fn call_with(&mut self, x: &[f64], stack: &mut Vec<f64>) -> f64 {
        for (k, &s) in self.var_slots.iter().enumerate() {
            self.slots[s] = x[k];
        }
        self.program.eval_with(&self.slots, stack)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_round_trips_with_minimal_parentheses() {
        for (src, shown) in [
            ("3*x^2", "3*x^2"),
            ("-x^2", "-x^2"),
            ("(-x)^2", "(-x)^2"),
            ("a-(b-c)", "a - (b - c)"),
            ("(a+b)*c", "(a + b)*c"),
            ("2^3^2", "2^3^2"),
            ("(2^3)^2", "(2^3)^2"),
            ("a/(b*c)", "a/(b*c)"),
            ("a*-b", "a*(-b)"),
        ] {
            let n = parse(src).unwrap();
            assert_eq!(n.to_string(), shown, "{src}");
            let back = parse(&n.to_string()).unwrap();
            let sy = Symbols::from_names(&["x", "a", "b", "c"]);
            let vals = [1.7, 2.0, 3.5, 0.25];
            let p1 = Program::compile(&n, &sy).unwrap().eval(&vals);
            let p2 = Program::compile(&back, &sy).unwrap().eval(&vals);
            assert!((p1 - p2).abs() < 1e-12, "{src}");
        }
    }

    fn ev(src: &str, names: &[&str], vals: &[f64]) -> f64 {
        Program::from_source(src, &Symbols::from_names(names)).unwrap().eval(vals)
    }

    #[test]
    fn arithmetic_and_precedence() {
        assert_eq!(ev("1 + 2 * 3", &[], &[]), 7.0);
        assert_eq!(ev("2 ^ 3 ^ 2", &[], &[]), 512.0);
        assert_eq!(ev("-2 ^ 2", &[], &[]), -4.0);
        assert_eq!(ev("2^-1", &[], &[]), 0.5);
        assert_eq!(ev("2x + 1", &["x"], &[3.0]), 7.0);
        assert_eq!(ev("(1+1)(2+2)", &[], &[]), 8.0);
        assert!((ev("sin(pi/2) + e", &[], &[]) - (1.0 + std::f64::consts::E)).abs() < 1e-15);
        assert_eq!(ev("if(x > 1, 10, 20)", &["x"], &[2.0]), 10.0);
        assert_eq!(ev("max(1, x, 3)", &["x"], &[5.0]), 5.0);
        assert_eq!(ev("clamp(x, 0, 1)", &["x"], &[5.0]), 1.0);
        assert_eq!(ev("x >= 1 && x < 3", &["x"], &[2.0]), 1.0);
        assert_eq!(ev("mod(-1, 3)", &[], &[]), 2.0);
        // a variable named e wins over the constant
        assert_eq!(ev("e * 2", &["e"], &[4.0]), 8.0);
    }

    #[test]
    fn errors_are_reported() {
        assert!(parse("1 +").is_err());
        assert!(parse("(1").is_err());
        let e = Program::from_source("a + b", &Symbols::from_names(&["a"])).unwrap_err();
        assert!(e.message.contains('b'));
        assert!(Program::from_source("sin(1, 2)", &Symbols::new()).is_err());
        assert!(Program::from_source("nosuch(1)", &Symbols::new()).is_err());
    }

    #[test]
    fn constant_folding() {
        let p = Program::from_source("2*pi*3", &Symbols::new()).unwrap();
        assert!(p.as_constant().is_some());
    }

    #[test]
    fn symbolic_derivative() {
        let n = parse("x^3 + sin(x) * 2").unwrap();
        let d = n.derivative("x").unwrap();
        let p = Program::compile(&d, &Symbols::from_names(&["x"])).unwrap();
        let x: f64 = 0.7;
        assert!((p.eval(&[x]) - (3.0 * x * x + 2.0 * x.cos())).abs() < 1e-12);
        let n = parse("exp(-k*x)/x").unwrap();
        let d = n.derivative("x").unwrap();
        let p = Program::compile(&d, &Symbols::from_names(&["x", "k"])).unwrap();
        let (x, k): (f64, f64) = (1.3, 0.4);
        let want = (-k * (-k * x).exp() * x - (-k * x).exp()) / (x * x);
        assert!((p.eval(&[x, k]) - want).abs() < 1e-12);
    }

    #[test]
    fn assignments_chain() {
        let a = parse_assignments("k=4, m=1; w = sqrt(k/m)").unwrap();
        assert_eq!(a[2], ("w".to_string(), 2.0));
    }

    #[test]
    fn equation_system() {
        let s = EquationSystem::parse("dx/dt = sigma*(y-x); dy/dt = x*(rho-z)-y\ndz/dt = x*y - beta*z").unwrap();
        assert_eq!(s.states(), vec!["x", "y", "z"]);
        assert_eq!(s.free_parameters(), vec!["sigma", "rho", "beta"]);
        let params = parse_assignments("sigma=10, rho=28, beta=8/3").unwrap();
        let c = s.compile(&params).unwrap();
        let mut sc = c.scratch();
        let mut dy = [0.0; 3];
        c.eval(0.0, &[1.0, 2.0, 3.0], &mut dy, &mut sc);
        assert_eq!(dy[0], 10.0);
        assert_eq!(dy[1], 1.0 * (28.0 - 3.0) - 2.0);
        assert!((dy[2] - (2.0 - 8.0)).abs() < 1e-12);

        let s = EquationSystem::parse("r = sqrt(x^2+y^2); x' = -y/r; y' = x/r").unwrap();
        assert_eq!(s.auxiliaries(), vec!["r"]);
        let c = s.compile(&[]).unwrap();
        let mut sc = c.scratch();
        c.eval(0.0, &[3.0, 4.0], &mut dy[..2], &mut sc);
        assert!((dy[0] + 0.8).abs() < 1e-15 && (dy[1] - 0.6).abs() < 1e-15);

        let s = EquationSystem::parse("dy/dx = -2*x*y").unwrap();
        assert_eq!(s.independent, "x");
        assert!(EquationSystem::parse("x = 1").is_err());
        assert!(EquationSystem::parse("dx/dt = a").unwrap().compile(&[]).is_err());
    }
}
