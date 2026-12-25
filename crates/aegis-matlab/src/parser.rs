//! Recursive-descent parser. Operator precedence follows MATLAB's table.

use crate::ast::{Access, Expr, Function, Program, Stmt, Target};
use crate::lexer::{lex, Tok, Token};

/// Words that take command syntax (`hold on`, `format long`).
const COMMANDS: [&str; 11] = ["hold", "grid", "format", "clc", "clear", "close", "axis", "warning", "box", "load", "save"];
const MAX_DEPTH: usize = 200;

pub fn parse(src: &str) -> Result<Program, String> {
    let toks = lex(src).map_err(|(line, msg)| format!("line {line}: {msg}"))?;
    let mut p = Parser { src, toks, i: 0, depth: 0, index_depth: 0 };
    let mut program = Program::default();
    loop {
        p.skip_separators();
        if p.peek() == &Tok::Eof {
            break;
        }
        if p.peek() == &Tok::Keyword("function") {
            program.functions.push(p.function()?);
        } else {
            program.body.push(p.statement()?);
        }
    }
    Ok(program)
}

struct Parser<'a> {
    src: &'a str,
    toks: Vec<Token>,
    i: usize,
    depth: usize,
    /// inside `( )` or `{ }` of an index, where `end` and `:` have special meanings
    index_depth: usize,
}

impl Parser<'_> {
    fn peek(&self) -> &Tok {
        &self.toks[self.i].tok
    }

    fn peek_at(&self, k: usize) -> &Tok {
        &self.toks[(self.i + k).min(self.toks.len() - 1)].tok
    }

    fn line(&self) -> u32 {
        self.toks[self.i].line
    }

    fn next(&mut self) -> Tok {
        let t = self.toks[self.i].tok.clone();
        if self.i + 1 < self.toks.len() {
            self.i += 1;
        }
        t
    }

    fn eat(&mut self, t: &Tok) -> bool {
        if self.peek() == t {
            self.next();
            true
        } else {
            false
        }
    }

    fn fail<T>(&self, msg: impl std::fmt::Display) -> Result<T, String> {
        Err(format!("line {}: {msg}", self.line()))
    }

    fn expect(&mut self, t: Tok, what: &str) -> Result<(), String> {
        if self.eat(&t) {
            Ok(())
        } else {
            self.fail(format!("expected {what}"))
        }
    }

    fn ident(&mut self, what: &str) -> Result<String, String> {
        match self.peek().clone() {
            Tok::Ident(s) => {
                self.next();
                Ok(s)
            }
            _ => self.fail(format!("expected {what}")),
        }
    }

    fn skip_separators(&mut self) {
        while matches!(self.peek(), Tok::Newline | Tok::Semi | Tok::Comma) {
            self.next();
        }
    }

    // ---- statements --------------------------------------------------------------------------

    fn function(&mut self) -> Result<Function, String> {
        self.next();
        let mut outputs = Vec::new();
        let name;
        if self.eat(&Tok::LBracket) {
            while !self.eat(&Tok::RBracket) {
                if self.eat(&Tok::Comma) {
                    continue;
                }
                outputs.push(self.ident("an output name")?);
            }
            self.expect(Tok::Op("="), "'='")?;
            name = self.ident("a function name")?;
        } else {
            let first = self.ident("a function name")?;
            if self.eat(&Tok::Op("=")) {
                outputs.push(first);
                name = self.ident("a function name")?;
            } else {
                name = first;
            }
        }
        let mut params = Vec::new();
        if self.eat(&Tok::LParen) {
            while !self.eat(&Tok::RParen) {
                if self.eat(&Tok::Comma) {
                    continue;
                }
                if self.eat(&Tok::Op("~")) {
                    params.push("~".into());
                    continue;
                }
                params.push(self.ident("a parameter name")?);
            }
        }
        let body = self.block(&["end", "function"])?;
        // `end` closes the function; files without it are ended by the next function or the end
        self.eat(&Tok::Keyword("end"));
        Ok(Function { name, params, outputs, body })
    }

    /// Statements until one of `stops` (not consumed) or the end of the file.
    fn block(&mut self, stops: &[&str]) -> Result<Vec<Stmt>, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.fail("blocks are nested too deeply");
        }
        let mut out = Vec::new();
        loop {
            self.skip_separators();
            match self.peek() {
                Tok::Eof => break,
                Tok::Keyword(k) if stops.contains(k) => break,
                _ => out.push(self.statement()?),
            }
        }
        self.depth -= 1;
        Ok(out)
    }

    fn end_of(&mut self, what: &str) -> Result<(), String> {
        if self.eat(&Tok::Keyword("end")) {
            Ok(())
        } else {
            self.fail(format!("expected 'end' to close '{what}'"))
        }
    }

    /// Consumes the end of a statement; returns whether the result should be shown.
    fn terminator(&mut self) -> Result<bool, String> {
        match self.peek() {
            Tok::Semi => {
                self.next();
                Ok(false)
            }
            Tok::Comma | Tok::Newline => {
                self.next();
                Ok(true)
            }
            Tok::Eof => Ok(true),
            Tok::Keyword("end" | "else" | "elseif" | "case" | "otherwise" | "catch") => Ok(true),
            _ => self.fail("unexpected text after the statement"),
        }
    }

    fn statement(&mut self) -> Result<Stmt, String> {
        let line = self.line();
        match self.peek().clone() {
            Tok::Keyword("if") => {
                self.next();
                let mut arms = Vec::new();
                let mut otherwise = Vec::new();
                let cond = self.expr()?;
                arms.push((cond, self.block(&["elseif", "else", "end"])?));
                loop {
                    if self.eat(&Tok::Keyword("elseif")) {
                        let cond = self.expr()?;
                        arms.push((cond, self.block(&["elseif", "else", "end"])?));
                    } else if self.eat(&Tok::Keyword("else")) {
                        otherwise = self.block(&["end"])?;
                    } else {
                        break;
                    }
                }
                self.end_of("if")?;
                Ok(Stmt::If { arms, otherwise, line })
            }
            Tok::Keyword("for" | "parfor") => {
                self.next();
                let paren = self.eat(&Tok::LParen);
                let var = self.ident("a loop variable")?;
                self.expect(Tok::Op("="), "'='")?;
                let over = self.expr()?;
                if paren {
                    self.expect(Tok::RParen, "')'")?;
                }
                let body = self.block(&["end"])?;
                self.end_of("for")?;
                Ok(Stmt::For { var, over, body, line })
            }
            Tok::Keyword("while") => {
                self.next();
                let cond = self.expr()?;
                let body = self.block(&["end"])?;
                self.end_of("while")?;
                Ok(Stmt::While { cond, body, line })
            }
            Tok::Keyword("switch") => {
                self.next();
                let subject = self.expr()?;
                self.skip_separators();
                let mut cases = Vec::new();
                let mut otherwise = Vec::new();
                loop {
                    if self.eat(&Tok::Keyword("case")) {
                        let value = self.expr()?;
                        cases.push((value, self.block(&["case", "otherwise", "end"])?));
                    } else if self.eat(&Tok::Keyword("otherwise")) {
                        otherwise = self.block(&["case", "end"])?;
                    } else {
                        break;
                    }
                }
                self.end_of("switch")?;
                Ok(Stmt::Switch { subject, cases, otherwise, line })
            }
            Tok::Keyword("try") => {
                self.next();
                let body = self.block(&["catch", "end"])?;
                let mut error_var = None;
                let mut handler = Vec::new();
                if self.peek() == &Tok::Keyword("catch") {
                    let catch_line = self.line();
                    self.next();
                    if let Tok::Ident(name) = self.peek().clone() {
                        if self.line() == catch_line {
                            error_var = Some(name);
                            self.next();
                        }
                    }
                    handler = self.block(&["end"])?;
                }
                self.end_of("try")?;
                Ok(Stmt::Try { body, error_var, handler })
            }
            Tok::Keyword("break") => {
                self.next();
                self.terminator()?;
                Ok(Stmt::Break)
            }
            Tok::Keyword("continue") => {
                self.next();
                self.terminator()?;
                Ok(Stmt::Continue)
            }
            Tok::Keyword("return") => {
                self.next();
                self.terminator()?;
                Ok(Stmt::Return)
            }
            Tok::Keyword(k) => self.fail(format!("unexpected '{k}'")),
            Tok::Ident(name) if COMMANDS.contains(&name.as_str()) && self.is_command_syntax() => {
                self.next();
                // the rest of the line is words, not an expression: `save results.mat a b`
                let from = self.toks[self.i].start;
                let mut to = from;
                while !matches!(self.peek(), Tok::Newline | Tok::Semi | Tok::Comma | Tok::Eof) {
                    to = self.toks[self.i].end;
                    self.next();
                }
                let args = self.src.get(from..to).unwrap_or("").split_whitespace().map(String::from).collect();
                self.terminator()?;
                Ok(Stmt::Command { name, args, line })
            }
            Tok::LBracket if self.is_multi_assign() => {
                self.next();
                let mut targets = Vec::new();
                while !self.eat(&Tok::RBracket) {
                    if self.eat(&Tok::Comma) {
                        continue;
                    }
                    if self.eat(&Tok::Op("~")) {
                        targets.push(Target { name: "~".into(), path: Vec::new() });
                        continue;
                    }
                    let e = self.postfix()?;
                    targets.push(self.target(e)?);
                }
                self.expect(Tok::Op("="), "'='")?;
                let value = self.expr()?;
                let show = self.terminator()?;
                Ok(Stmt::Assign { targets, bracket: true, value, show, line })
            }
            _ => {
                let expr = self.expr()?;
                if self.eat(&Tok::Op("=")) {
                    let target = self.target(expr)?;
                    let value = self.expr()?;
                    let show = self.terminator()?;
                    Ok(Stmt::Assign { targets: vec![target], bracket: false, value, show, line })
                } else {
                    let show = self.terminator()?;
                    Ok(Stmt::Expr { expr, show, line })
                }
            }
        }
    }

    /// `word arg` with a space and nothing that would make it an expression.
    fn is_command_syntax(&self) -> bool {
        let next = &self.toks[(self.i + 1).min(self.toks.len() - 1)];
        match &next.tok {
            Tok::Ident(_) => next.space_before,
            Tok::Newline | Tok::Semi | Tok::Comma | Tok::Eof => true,
            _ => false,
        }
    }

    /// `[a, b] = ...`
    fn is_multi_assign(&self) -> bool {
        let mut depth = 0usize;
        for k in 0.. {
            match self.peek_at(k) {
                Tok::LBracket | Tok::LParen | Tok::LBrace => depth += 1,
                Tok::RBracket | Tok::RParen | Tok::RBrace => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return self.peek_at(k + 1) == &Tok::Op("=");
                    }
                }
                Tok::Eof | Tok::Newline => return false,
                _ => {}
            }
        }
        false
    }

    fn target(&self, e: Expr) -> Result<Target, String> {
        let mut path = Vec::new();
        let mut cur = e;
        loop {
            match cur {
                Expr::Ident(name) => {
                    path.reverse();
                    return Ok(Target { name, path });
                }
                Expr::Index(base, args) => {
                    path.push(Access::Paren(args));
                    cur = *base;
                }
                Expr::CellIndex(base, args) => {
                    path.push(Access::Brace(args));
                    cur = *base;
                }
                Expr::Field(base, name) => {
                    path.push(Access::Field(name));
                    cur = *base;
                }
                Expr::DynField(base, name) => {
                    path.push(Access::DynField(*name));
                    cur = *base;
                }
                _ => return self.fail("this expression cannot be assigned to"),
            }
        }
    }

    // ---- expressions -------------------------------------------------------------------------

    pub fn expr(&mut self) -> Result<Expr, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.fail("the expression is nested too deeply");
        }
        let e = self.binary(0);
        self.depth -= 1;
        e
    }

    fn binary(&mut self, level: usize) -> Result<Expr, String> {
        const LEVELS: [&[&str]; 5] = [&["||"], &["&&"], &["|"], &["&"], &["==", "~=", "<", "<=", ">", ">="]];
        if level == LEVELS.len() {
            return self.range();
        }
        let mut left = self.binary(level + 1)?;
        while let Tok::Op(op) = *self.peek() {
            if !LEVELS[level].contains(&op) {
                break;
            }
            self.next();
            let right = self.binary(level + 1)?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn range(&mut self) -> Result<Expr, String> {
        if self.index_depth > 0 && self.peek() == &Tok::Op(":") && matches!(self.peek_at(1), Tok::Comma | Tok::RParen | Tok::RBrace) {
            self.next();
            return Ok(Expr::Colon);
        }
        let first = self.additive()?;
        if !self.eat(&Tok::Op(":")) {
            return Ok(first);
        }
        let second = self.additive()?;
        if self.eat(&Tok::Op(":")) {
            let third = self.additive()?;
            Ok(Expr::Range(Box::new(first), Some(Box::new(second)), Box::new(third)))
        } else {
            Ok(Expr::Range(Box::new(first), None, Box::new(second)))
        }
    }

    fn additive(&mut self) -> Result<Expr, String> {
        let mut left = self.term()?;
        while let Tok::Op(op @ ("+" | "-")) = *self.peek() {
            self.next();
            let right = self.term()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn term(&mut self) -> Result<Expr, String> {
        let mut left = self.unary()?;
        while let Tok::Op(op @ ("*" | "/" | "\\" | ".*" | "./" | ".\\")) = *self.peek() {
            self.next();
            let right = self.unary()?;
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Expr, String> {
        if let Tok::Op(op @ ("-" | "+" | "~")) = *self.peek() {
            self.next();
            self.depth += 1;
            if self.depth > MAX_DEPTH {
                return self.fail("the expression is nested too deeply");
            }
            let inner = self.unary()?;
            self.depth -= 1;
            return Ok(Expr::Unary(op, Box::new(inner)));
        }
        self.power()
    }

    fn power(&mut self) -> Result<Expr, String> {
        let mut left = self.postfix()?;
        while let Tok::Op(op @ ("^" | ".^")) = *self.peek() {
            self.next();
            // the exponent may carry its own sign: 2^-1
            let right = if let Tok::Op(sign @ ("-" | "+" | "~")) = *self.peek() {
                self.next();
                Expr::Unary(sign, Box::new(self.postfix()?))
            } else {
                self.postfix()?
            };
            left = Expr::Binary(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn arguments(&mut self, close: Tok) -> Result<Vec<Expr>, String> {
        let mut args = Vec::new();
        self.index_depth += 1;
        if !self.eat(&close) {
            loop {
                args.push(self.expr()?);
                if self.eat(&close) {
                    break;
                }
                self.expect(Tok::Comma, "',' or a closing bracket")?;
            }
        }
        self.index_depth -= 1;
        Ok(args)
    }

    fn postfix(&mut self) -> Result<Expr, String> {
        let mut e = self.primary()?;
        loop {
            let spaced = self.toks[self.i].space_before;
            match self.peek() {
                // inside [ ] a space before '(' already produced a comma
                Tok::LParen => {
                    self.next();
                    e = Expr::Index(Box::new(e), self.arguments(Tok::RParen)?);
                }
                Tok::LBrace if !spaced => {
                    self.next();
                    e = Expr::CellIndex(Box::new(e), self.arguments(Tok::RBrace)?);
                }
                Tok::Op(".") => {
                    self.next();
                    if self.eat(&Tok::LParen) {
                        let name = self.expr()?;
                        self.expect(Tok::RParen, "')'")?;
                        e = Expr::DynField(Box::new(e), Box::new(name));
                    } else {
                        let name = self.ident("a field name")?;
                        e = Expr::Field(Box::new(e), name);
                    }
                }
                Tok::Op("'") => {
                    self.next();
                    e = Expr::Transpose(Box::new(e), true);
                }
                Tok::Op(".'") => {
                    self.next();
                    e = Expr::Transpose(Box::new(e), false);
                }
                _ => return Ok(e),
            }
        }
    }

    fn primary(&mut self) -> Result<Expr, String> {
        let line = self.line();
        match self.next() {
            Tok::Num(v) => Ok(Expr::Num(v)),
            Tok::Imag(v) => Ok(Expr::Imag(v)),
            Tok::Str(s) => Ok(Expr::Str(s)),
            Tok::DStr(s) => Ok(Expr::DStr(s)),
            Tok::Ident(s) => Ok(Expr::Ident(s)),
            Tok::Keyword("end") if self.index_depth > 0 => Ok(Expr::End),
            Tok::LParen => {
                // `end` stays meaningful inside parentheses of an index, a lone `:` does not
                let e = self.expr()?;
                self.expect(Tok::RParen, "')'")?;
                Ok(e)
            }
            Tok::LBracket => Ok(Expr::Matrix(self.rows(Tok::RBracket)?)),
            Tok::LBrace => Ok(Expr::CellLiteral(self.rows(Tok::RBrace)?)),
            Tok::Op("@") => {
                if self.eat(&Tok::LParen) {
                    let start = self.toks[self.i.saturating_sub(2)].start;
                    let mut params = Vec::new();
                    while !self.eat(&Tok::RParen) {
                        if self.eat(&Tok::Comma) {
                            continue;
                        }
                        if self.eat(&Tok::Op("~")) {
                            params.push("~".into());
                            continue;
                        }
                        params.push(self.ident("a parameter name")?);
                    }
                    let saved = std::mem::replace(&mut self.index_depth, 0);
                    let body = self.expr()?;
                    self.index_depth = saved;
                    let end = self.toks[self.i.saturating_sub(1)].end;
                    let source = self.src.get(start..end).map_or("@(...)".to_string(), tidy);
                    Ok(Expr::Lambda(params, Box::new(body), source))
                } else {
                    let mut name = self.ident("a function name after '@'")?;
                    while self.eat(&Tok::Op(".")) {
                        name.push('.');
                        name.push_str(&self.ident("a name")?);
                    }
                    Ok(Expr::FuncHandle(name))
                }
            }
            Tok::Eof => Err(format!("line {line}: the code ends in the middle of an expression")),
            _ => Err(format!("line {line}: unexpected symbol")),
        }
    }

    /// The rows of `[ ... ]` or `{ ... }`.
    fn rows(&mut self, close: Tok) -> Result<Vec<Vec<Expr>>, String> {
        // `end` keeps its meaning inside an index: A([1 end])
        let mut rows = Vec::new();
        let mut row = Vec::new();
        loop {
            if self.eat(&close) {
                break;
            }
            match self.peek() {
                Tok::Comma => {
                    self.next();
                }
                Tok::Semi | Tok::Newline => {
                    self.next();
                    if !row.is_empty() {
                        rows.push(std::mem::take(&mut row));
                    }
                }
                Tok::Eof => return self.fail("missing closing bracket"),
                _ => row.push(self.expr()?),
            }
        }
        if !row.is_empty() {
            rows.push(row);
        }
        Ok(rows)
    }
}

/// The source of `@(x) x + 1` as MATLAB shows it, without the spaces that mean nothing: `@(x)x+1`.
fn tidy(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut depth = 0usize;
    let mut quote = None;
    for c in source.trim().chars() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            // a quote behind a value is a transpose
            (None, '\'') if out.ends_with(|p: char| p.is_alphanumeric() || matches!(p, '_' | ')' | ']' | '}' | '\'' | '.')) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '[' | '{') => depth += 1,
            (None, ']' | '}') => depth = depth.saturating_sub(1),
            // spaces separate the elements of a matrix
            (None, ' ' | '\t') if depth == 0 => continue,
            _ => {}
        }
        out.push(c);
    }
    out
}
