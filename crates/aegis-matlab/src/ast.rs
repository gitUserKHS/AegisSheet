//! Syntax tree.

#[derive(Clone, Debug)]
pub enum Expr {
    Num(f64),
    Imag(f64),
    Str(String),
    /// text in double quotes: a string, not an array of characters
    DStr(String),
    Ident(String),
    /// a lone `:` inside an index
    Colon,
    /// `end` inside an index
    End,
    Unary(&'static str, Box<Expr>),
    Binary(&'static str, Box<Expr>, Box<Expr>),
    Range(Box<Expr>, Option<Box<Expr>>, Box<Expr>),
    Transpose(Box<Expr>, bool),
    Matrix(Vec<Vec<Expr>>),
    CellLiteral(Vec<Vec<Expr>>),
    /// `base(args)`: a call or an index, decided at run time
    Index(Box<Expr>, Vec<Expr>),
    CellIndex(Box<Expr>, Vec<Expr>),
    Field(Box<Expr>, String),
    DynField(Box<Expr>, Box<Expr>),
    FuncHandle(String),
    /// parameters, body, source text
    Lambda(Vec<String>, Box<Expr>, String),
}

#[derive(Clone, Debug)]
pub enum Access {
    Paren(Vec<Expr>),
    Brace(Vec<Expr>),
    Field(String),
    DynField(Expr),
}

#[derive(Clone, Debug)]
pub struct Target {
    /// "~" discards an output
    pub name: String,
    pub path: Vec<Access>,
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Expr {
        expr: Expr,
        show: bool,
        line: u32,
    },
    Assign {
        targets: Vec<Target>,
        /// `[a, b] = ...`: one target may stand for several (`[s.x] = deal(0)`)
        bracket: bool,
        value: Expr,
        show: bool,
        line: u32,
    },
    If {
        arms: Vec<(Expr, Vec<Stmt>)>,
        otherwise: Vec<Stmt>,
        line: u32,
    },
    For {
        var: String,
        over: Expr,
        body: Vec<Stmt>,
        line: u32,
    },
    While {
        cond: Expr,
        body: Vec<Stmt>,
        line: u32,
    },
    Switch {
        subject: Expr,
        cases: Vec<(Expr, Vec<Stmt>)>,
        otherwise: Vec<Stmt>,
        line: u32,
    },
    Try {
        body: Vec<Stmt>,
        error_var: Option<String>,
        handler: Vec<Stmt>,
    },
    Break,
    Continue,
    Return,
    /// command syntax such as `hold on`
    Command {
        name: String,
        args: Vec<String>,
        line: u32,
    },
}

#[derive(Clone, Debug)]
pub struct Function {
    pub name: String,
    pub params: Vec<String>,
    pub outputs: Vec<String>,
    pub body: Vec<Stmt>,
}

#[derive(Clone, Debug, Default)]
pub struct Program {
    pub body: Vec<Stmt>,
    pub functions: Vec<Function>,
}
