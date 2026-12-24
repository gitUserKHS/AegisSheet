//! Tokenizer. MATLAB is whitespace-sensitive inside `[ ]` and `{ }` (`[1 -2]` has two
//! elements, `[1 - 2]` one) and `'` is either a transpose or the start of a string; both are
//! decided here.

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Num(f64),
    /// imaginary literal such as `2i`
    Imag(f64),
    Str(String),
    /// text in double quotes
    DStr(String),
    Ident(String),
    Keyword(&'static str),
    Op(&'static str),
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Comma,
    Semi,
    Newline,
    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    pub line: u32,
    pub space_before: bool,
    /// byte range in the source
    pub start: usize,
    pub end: usize,
}

const KEYWORDS: [&str; 16] =
    ["if", "elseif", "else", "end", "for", "parfor", "while", "switch", "case", "otherwise", "break", "continue", "return", "function", "try", "catch"];

const OPERATORS: [&str; 24] =
    ["==", "~=", "!=", "<=", ">=", "&&", "||", ".*", "./", ".\\", ".^", ".'", "+", "-", "*", "/", "\\", "^", "<", ">", "&", "|", "~", "="];

fn ends_expression(t: &Tok) -> bool {
    matches!(
        t,
        Tok::Num(_)
            | Tok::Imag(_)
            | Tok::Str(_)
            | Tok::DStr(_)
            | Tok::Ident(_)
            | Tok::RParen
            | Tok::RBracket
            | Tok::RBrace
            | Tok::Keyword("end")
            | Tok::Op("'")
            | Tok::Op(".'")
    )
}

pub fn lex(src: &str) -> Result<Vec<Token>, (u32, String)> {
    let chars: Vec<(usize, char)> = src.char_indices().collect();
    let n = chars.len();
    let peek = |i: usize| chars.get(i).map_or('\0', |c| c.1);
    let offset = |i: usize| chars.get(i).map_or(src.len(), |c| c.0);
    let mut out: Vec<Token> = Vec::new();
    let mut brackets: Vec<char> = Vec::new();
    let mut line = 1u32;
    let mut i = 0;
    let mut space = false;
    let mut line_start = true;
    while i < n {
        let c = peek(i);
        // block comment: a line holding only %{ ... a line holding only %}
        if line_start && c == '%' && peek(i + 1) == '{' && rest_is_blank(&chars, i + 2) {
            let mut depth = 0;
            while i < n {
                let mut j = i;
                while j < n && (peek(j) == ' ' || peek(j) == '\t') {
                    j += 1;
                }
                if peek(j) == '%' && peek(j + 1) == '{' && rest_is_blank(&chars, j + 2) {
                    depth += 1;
                } else if peek(j) == '%' && peek(j + 1) == '}' && rest_is_blank(&chars, j + 2) {
                    depth -= 1;
                }
                while i < n && peek(i) != '\n' {
                    i += 1;
                }
                i += 1;
                line += 1;
                if depth == 0 {
                    break;
                }
            }
            continue;
        }
        if c == ' ' || c == '\t' || c == '\r' {
            space = true;
            i += 1;
            continue;
        }
        line_start = false;
        if c == '%' {
            while i < n && peek(i) != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '.' && peek(i + 1) == '.' && peek(i + 2) == '.' {
            // continuation: ignore the rest of the line and the line break
            while i < n && peek(i) != '\n' {
                i += 1;
            }
            i += 1;
            line += 1;
            space = true;
            continue;
        }
        let in_matrix = matches!(brackets.last(), Some('[' | '{'));
        let prev_ends = out.last().is_some_and(|t| ends_expression(&t.tok));
        let start = offset(i);
        let tok;
        if c == '\n' {
            i += 1;
            tok = if in_matrix { Tok::Semi } else { Tok::Newline };
            out.push(Token { tok, line, space_before: space, start, end: offset(i) });
            line += 1;
            space = false;
            line_start = true;
            continue;
        }
        // inside a matrix, white space between two values separates them
        if in_matrix && space && prev_ends {
            let next = peek(i + 1);
            let starts = c.is_alphanumeric()
                || c == '_'
                || matches!(c, '(' | '[' | '{' | '@' | '"' | '\'')
                || (c == '.' && next.is_ascii_digit())
                || (c == '~' && next != '=')
                || (matches!(c, '+' | '-') && !matches!(next, ' ' | '\t' | '='));
            if starts {
                out.push(Token { tok: Tok::Comma, line, space_before: false, start, end: start });
            }
        }
        let prev_ends = out.last().is_some_and(|t| ends_expression(&t.tok));
        if c.is_ascii_digit() || (c == '.' && peek(i + 1).is_ascii_digit()) {
            let mut text = String::new();
            while peek(i).is_ascii_digit() {
                text.push(peek(i));
                i += 1;
            }
            // `1.^2` is 1 .^ 2, not 1. ^ 2
            if peek(i) == '.' && !matches!(peek(i + 1), '*' | '/' | '\\' | '^' | '\'') {
                text.push('.');
                i += 1;
                while peek(i).is_ascii_digit() {
                    text.push(peek(i));
                    i += 1;
                }
            }
            if matches!(peek(i), 'e' | 'E') && (peek(i + 1).is_ascii_digit() || (matches!(peek(i + 1), '+' | '-') && peek(i + 2).is_ascii_digit())) {
                text.push('e');
                i += 1;
                if matches!(peek(i), '+' | '-') {
                    text.push(peek(i));
                    i += 1;
                }
                while peek(i).is_ascii_digit() {
                    text.push(peek(i));
                    i += 1;
                }
            }
            let v: f64 = text.parse().map_err(|_| (line, format!("bad number '{text}'")))?;
            if matches!(peek(i), 'i' | 'j') && !(peek(i + 1).is_alphanumeric() || peek(i + 1) == '_') {
                i += 1;
                tok = Tok::Imag(v);
            } else {
                tok = Tok::Num(v);
            }
        } else if c.is_alphabetic() || c == '_' {
            let mut text = String::new();
            while peek(i).is_alphanumeric() || peek(i) == '_' {
                text.push(peek(i));
                i += 1;
            }
            tok = match KEYWORDS.iter().find(|k| **k == text) {
                Some(k) => Tok::Keyword(k),
                None => Tok::Ident(text),
            };
        } else if c == '"' || (c == '\'' && (!prev_ends || (in_matrix && space))) {
            i += 1;
            let mut text = String::new();
            loop {
                if i >= n || peek(i) == '\n' {
                    return Err((line, "unterminated string".into()));
                }
                if peek(i) == c {
                    if peek(i + 1) == c {
                        text.push(c);
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                text.push(peek(i));
                i += 1;
            }
            tok = if c == '"' { Tok::DStr(text) } else { Tok::Str(text) };
        } else if c == '\'' {
            i += 1;
            tok = Tok::Op("'");
        } else if let Some(op) = OPERATORS.iter().find(|op| op.chars().enumerate().all(|(k, ch)| peek(i + k) == ch)) {
            i += op.chars().count();
            tok = Tok::Op(if *op == "!=" { "~=" } else { op });
        } else {
            i += 1;
            tok = match c {
                '(' => {
                    brackets.push('(');
                    Tok::LParen
                }
                '[' => {
                    brackets.push('[');
                    Tok::LBracket
                }
                '{' => {
                    brackets.push('{');
                    Tok::LBrace
                }
                ')' => {
                    brackets.pop();
                    Tok::RParen
                }
                ']' => {
                    brackets.pop();
                    Tok::RBracket
                }
                '}' => {
                    brackets.pop();
                    Tok::RBrace
                }
                ',' => Tok::Comma,
                ';' => Tok::Semi,
                '@' => Tok::Op("@"),
                '.' => Tok::Op("."),
                ':' => Tok::Op(":"),
                '!' => Tok::Op("~"),
                other => return Err((line, format!("unexpected character '{other}'"))),
            };
        }
        out.push(Token { tok, line, space_before: space, start, end: offset(i) });
        space = false;
    }
    out.push(Token { tok: Tok::Eof, line, space_before: space, start: src.len(), end: src.len() });
    Ok(out)
}

fn rest_is_blank(chars: &[(usize, char)], mut i: usize) -> bool {
    while let Some((_, c)) = chars.get(i) {
        match c {
            '\n' => return true,
            ' ' | '\t' | '\r' => i += 1,
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commas(src: &str) -> usize {
        lex(src).unwrap().iter().filter(|t| t.tok == Tok::Comma).count()
    }

    #[test]
    fn matrix_whitespace_and_quotes() {
        assert_eq!(commas("[1 -2]"), 1);
        assert_eq!(commas("[1 - 2]"), 0);
        assert_eq!(commas("[a' b']"), 1);
        assert_eq!(commas("[f(1, 2) 'x']"), 2);
        assert_eq!(commas("[(1 -2)]"), 0);
        let t = lex("b = a' * 'it''s';").unwrap();
        assert!(t.iter().any(|t| t.tok == Tok::Op("'")));
        assert!(t.iter().any(|t| t.tok == Tok::Str("it's".into())));
        let t = lex("x = 1.^2 + 3i % comment\n%{\nblock\n%}\ny = ... trailing\n 4").unwrap();
        assert!(t.iter().any(|t| t.tok == Tok::Op(".^")) && t.iter().any(|t| t.tok == Tok::Imag(3.0)));
        assert!(!t.iter().any(|t| t.tok == Tok::Ident("block".into())));
        assert!(lex("'open").is_err());
    }
}
