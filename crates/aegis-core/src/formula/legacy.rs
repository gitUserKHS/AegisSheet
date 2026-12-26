//! Formulas from before dynamic arrays. An ordinary formula of an older workbook takes one cell of a
//! range where a function or an operator wants one value: the cell in its own row or column. This
//! module writes that down with `@`, as newer Excel does, and takes it out again for a file.
//!
//! What each argument wants was measured in Excel 2016.

use super::parser::{lex, parse_formula, parse_name_formula, Expr, Tok, INTERSECT, INVOKE, RANGE, UNION};
use super::rewrite::unwrap_filled;

/// Functions whose every argument wants one value.
const SCALAR: &str = "ABS ACCRINT ACCRINTM ACOS ACOSH ACOT ACOTH ADDRESS AMORDEGRC AMORLINC ARABIC ASC ASIN ASINH ATAN ATAN2 ATANH BASE \
    BETA.DIST BETA.INV BETADIST BETAINV BIN2DEC BIN2HEX BIN2OCT BINOM.DIST BINOM.DIST.RANGE BINOM.INV BINOMDIST BITAND BITLSHIFT BITOR BITRSHIFT \
    BITXOR CEILING CEILING.MATH CEILING.PRECISE CHAR CHIDIST CHIINV CHISQ.DIST CHISQ.DIST.RT CHISQ.INV CHISQ.INV.RT CLEAN CODE COMBIN COMBINA \
    CONCATENATE CONFIDENCE CONFIDENCE.NORM CONFIDENCE.T COS COSH COT COTH COUPDAYBS COUPDAYS COUPDAYSNC COUPNCD COUPNUM COUPPCD CSC CSCH CUMIPMT \
    CUMPRINC DATE DATEDIF DATESTRING DATEVALUE DAY DAYS DAYS360 DB DBCS DDB DEC2BIN DEC2HEX DEC2OCT DECIMAL DEGREES DELTA DISC DOLLAR DOLLARDE \
    DOLLARFR DURATION EDATE EFFECT EOMONTH ERF ERF.PRECISE ERFC ERFC.PRECISE ERROR.TYPE EVEN EXACT EXP EXPON.DIST EXPONDIST F.DIST F.DIST.RT F.INV \
    F.INV.RT FACT FACTDOUBLE FDIST FIND FINDB FINV FISHER FISHERINV FIXED FLOOR FLOOR.MATH FLOOR.PRECISE FV GAMMA GAMMA.DIST GAMMA.INV GAMMADIST \
    GAMMAINV GAMMALN GAMMALN.PRECISE GAUSS GESTEP HEX2BIN HEX2DEC HEX2OCT HOUR HYPERLINK HYPGEOM.DIST HYPGEOMDIST IFERROR IFNA INDIRECT INT INTRATE \
    IPMT ISBLANK ISERR ISERROR ISEVEN ISLOGICAL ISNA ISNONTEXT ISNUMBER ISO.CEILING ISODD ISOWEEKNUM ISPMT ISTEXT LEFT LEFTB LEN LENB LN LOG LOG10 \
    LOGINV LOGNORM.DIST LOGNORM.INV LOGNORMDIST LOWER MDURATION MID MIDB MINUTE MOD MONTH MROUND NEGBINOM.DIST NEGBINOMDIST NOMINAL NORM.DIST NORM.INV \
    NORM.S.DIST NORM.S.INV NORMDIST NORMINV NORMSDIST NORMSINV NOT NPER NUMBERSTRING NUMBERVALUE OCT2BIN OCT2DEC OCT2HEX ODD PDURATION PERMUT \
    PERMUTATIONA PHI PMT POISSON POISSON.DIST POWER PPMT PRICE PRICEDISC PRICEMAT PROPER PV QUOTIENT RADIANS RANDBETWEEN RATE RECEIVED REPLACE REPLACEB \
    REPT RIGHT RIGHTB ROMAN ROUND ROUNDDOWN ROUNDUP RRI SEARCH SEARCHB SEC SECH SECOND SIGN SIN SINH SLN SQRT SQRTPI STANDARDIZE SUBSTITUTE SYD T.DIST \
    T.DIST.2T T.DIST.RT T.INV T.INV.2T TAN TANH TBILLEQ TBILLPRICE TBILLYIELD TDIST TEXT TIME TIMEVALUE TINV TRIM TRUNC TYPE UNICHAR UNICODE UPPER \
    VALUE VDB WEEKDAY WEEKNUM WEIBULL WEIBULL.DIST YEAR YEARFRAC YIELD YIELDDISC YIELDMAT \
    BESSELI BESSELJ BESSELK BESSELY BAHTTEXT COMPLEX CONVERT CRITBINOM ENCODEURL IMABS IMAGINARY IMARGUMENT IMCONJUGATE IMCOS IMCOSH IMCOT IMCSC \
    IMCSCH IMDIV IMEXP IMLN IMLOG10 IMLOG2 IMPOWER IMREAL IMSEC IMSECH IMSIN IMSINH IMSQRT IMSUB IMTAN";

/// What the arguments of the others want: `V` one value, `R` cells (of a calculation one value), `A`
/// all of an array, `I` what the call itself is for. The part in parentheses repeats.
const MIXED: &[(&str, &str)] = &[
    (
        "SUM AVERAGE AVERAGEA AVG MIN MAX MINA MAXA COUNT COUNTA PRODUCT SUMSQ MEDIAN STDEV STDEV.S STDEV.P STDEVP STDEVA STDEVPA VAR VAR.S VAR.P VARP \
         VARA VARPA DEVSQ AVEDEV GEOMEAN HARMEAN SKEW SKEW.P KURT AND OR XOR GCD LCM MULTINOMIAL N T",
        "(R)",
    ),
    ("IMSUM IMPRODUCT", "(R)"),
    ("ROW ROWS COLUMN COLUMNS AREAS SHEET SHEETS ISREF ISFORMULA FORMULATEXT COUNTBLANK", "(R)"),
    ("SUMPRODUCT MMULT MDETERM MINVERSE TRANSPOSE FREQUENCY MODE MODE.SNGL MODE.MULT", "(A)"),
    ("CORREL COVAR COVARIANCE.P COVARIANCE.S PEARSON RSQ SLOPE INTERCEPT STEYX SUMX2MY2 SUMX2PY2 SUMXMY2 F.TEST FTEST CHISQ.TEST CHITEST", "(A)"),
    ("LINEST LOGEST PROB T.TEST TTEST", "AAVV"),
    ("TREND GROWTH", "AAAV"),
    ("FORECAST FORECAST.LINEAR LOOKUP", "VAA"),
    ("SUBTOTAL NPV", "V(R)"),
    ("AGGREGATE", "VV(A)"),
    ("VLOOKUP HLOOKUP", "VRVV"),
    ("MATCH RANK RANK.EQ RANK.AVG", "VRV"),
    ("INDEX", "AVVV"),
    ("OFFSET", "RVVVV"),
    ("IF", "VII"),
    ("CHOOSE", "V(I)"),
    ("COUNTIF LARGE SMALL PERCENTILE PERCENTILE.INC PERCENTILE.EXC QUARTILE QUARTILE.INC QUARTILE.EXC TRIMMEAN", "RV"),
    ("COUNTIFS", "(RV)"),
    ("SUMIFS AVERAGEIFS MAXIFS MINIFS", "R(RV)"),
    ("SUMIF AVERAGEIF DSUM DAVERAGE DCOUNT DCOUNTA DMAX DMIN DGET DPRODUCT DSTDEV DSTDEVP DVAR DVARP", "RVR"),
    ("PERCENTRANK PERCENTRANK.INC PERCENTRANK.EXC Z.TEST ZTEST", "RVV"),
    ("FVSCHEDULE", "VR"),
    ("IRR", "AV"),
    ("MIRR", "AVV"),
    ("XIRR", "RRV"),
    ("XNPV", "VRR"),
    ("NETWORKDAYS WORKDAY", "VVR"),
    ("NETWORKDAYS.INTL WORKDAY.INTL SERIESSUM", "VVVR"),
    ("CELL", "VR"),
];

/// Functions that answer with an array, of which an ordinary formula shows the first value.
const ARRAYS: &str = "TRANSPOSE MMULT MINVERSE FREQUENCY LINEST LOGEST TREND GROWTH MODE.MULT MUNIT";

#[derive(Clone, Copy, PartialEq)]
enum Want {
    Value,
    Cells,
    Array,
}

/// What argument `i` of `name` wants when the call is for `own`; None for a function not listed.
fn wants(name: &str, i: usize, own: Want) -> Option<Want> {
    use std::collections::HashMap;
    use std::sync::OnceLock;
    static ALL: OnceLock<HashMap<&str, &str>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        let scalar = SCALAR.split_ascii_whitespace().map(|n| (n, "(V)"));
        scalar.chain(MIXED.iter().flat_map(|(names, a)| names.split_ascii_whitespace().map(move |n| (n, *a)))).collect()
    });
    let list = all.get(name)?;
    let (head, again) = list.split_once('(').unwrap_or((list, ""));
    let again = again.trim_end_matches(')').as_bytes();
    let c = head.as_bytes().get(i).or_else(|| again.get((i.wrapping_sub(head.len())) % again.len().max(1))).copied().unwrap_or(b'V');
    Some(match c {
        b'V' => Want::Value,
        b'R' => Want::Cells,
        b'A' => Want::Array,
        _ => own,
    })
}

fn listed(list: &str, name: &str) -> bool {
    list.split_ascii_whitespace().any(|n| n == name)
}

/// Functions whose result can be several cells.
fn many_cells(name: &str, args: &[Expr]) -> bool {
    match name {
        "INDIRECT" => true,
        "OFFSET" => args.len() > 3 || args.first().is_some_and(|a| matches!(a, Expr::Ref(r) if r.is_range())),
        // a whole row or column
        "INDEX" => args.iter().skip(1).take(2).any(|a| matches!(a, Expr::Missing) || matches!(a, Expr::Lit(v) if v.as_f64() == Some(0.0))),
        n => listed(ARRAYS, n),
    }
}

/// Whether the formula of a name stands for several cells.
pub fn is_range_text(formula: &str) -> bool {
    match parse_name_formula(formula) {
        Ok(Expr::Ref(r)) => r.is_range() && r.sheet_span().is_none(),
        Ok(Expr::Struct(s)) => !s.at,
        Ok(Expr::Call(n, args)) => matches!(n.as_str(), RANGE | INTERSECT) || many_cells(&n, &args),
        _ => false,
    }
}

struct Walk<'a> {
    /// whether a name stands for several cells
    is_range: &'a dyn Fn(&str) -> bool,
    /// operands met so far, in the order of the text
    met: usize,
    /// operands that need an `@` before them
    marks: Vec<usize>,
}

impl Walk<'_> {
    fn mark(&mut self, at: usize, want: Want) {
        if want == Want::Value {
            self.marks.push(at);
        }
    }

    fn go(&mut self, e: &Expr, want: Want) {
        let start = self.met;
        match e {
            Expr::Ref(r) => {
                self.met += 1;
                if r.is_range() && r.sheet_span().is_none() {
                    self.mark(start, want);
                }
            }
            Expr::Spill(_) => self.met += 1,
            Expr::Struct(s) => {
                self.met += 1;
                if !s.at || s.last.is_some() || s.column.is_empty() {
                    self.mark(start, want);
                }
            }
            Expr::Name(n) => {
                self.met += 1;
                if (self.is_range)(n) {
                    self.mark(start, want);
                }
            }
            Expr::Neg(a) | Expr::Percent(a) => self.go(a, if want == Want::Array { want } else { Want::Value }),
            Expr::Bin(_, a, b) => {
                let inner = if want == Want::Array { want } else { Want::Value };
                self.go(a, inner);
                self.go(b, inner);
            }
            Expr::Call(n, args) if matches!(n.as_str(), RANGE | INTERSECT) => {
                args.iter().for_each(|a| self.go(a, Want::Cells));
                self.mark(start, want);
            }
            Expr::Call(n, args) if matches!(n.as_str(), UNION | INVOKE) => args.iter().for_each(|a| self.go(a, Want::Array)),
            Expr::Call(n, args) => {
                self.met += 1;
                let several = many_cells(n, args);
                // these answer with the numbers of all rows, of which even SUM takes only the first
                let rows = matches!(n.as_str(), "ROW" | "COLUMN") && args.iter().any(|a| matches!(a, Expr::Ref(r) if r.is_range()));
                if several {
                    self.mark(start, want);
                } else if rows && want != Want::Array {
                    self.marks.push(start);
                }
                for (i, a) in args.iter().enumerate() {
                    let inner = if want == Want::Array { want } else { wants(n, i, want).unwrap_or(Want::Array) };
                    self.go(a, inner);
                }
            }
            Expr::Lit(_) | Expr::Missing | Expr::Array(_) => {}
        }
    }
}

/// Whether an ordinary formula could end up with several values, through an array written in it.
fn several(e: &Expr) -> bool {
    match e {
        Expr::Array(rows) => rows.len() > 1 || rows.first().is_some_and(|r| r.len() > 1),
        Expr::Neg(a) | Expr::Percent(a) => several(a),
        Expr::Bin(_, a, b) => several(a) || several(b),
        Expr::Call(n, args) => args.iter().enumerate().any(|(i, a)| match wants(n, i, Want::Value) {
            Some(Want::Value) => several(a),
            _ => false,
        }),
        _ => false,
    }
}

/// Token positions of the operands, in the order `Walk` meets them.
fn operands(toks: &[super::parser::Spanned]) -> Vec<usize> {
    toks.iter()
        .filter(|t| match &t.tok {
            Tok::Ref(_) | Tok::Struct(..) | Tok::At => true,
            Tok::Ident(n) => !matches!(n.to_ascii_uppercase().as_str(), "TRUE" | "FALSE"),
            _ => false,
        })
        .map(|t| t.start)
        .collect()
}

/// False when nothing in a formula can stand for several cells, told without parsing it.
fn may_matter(body: &str, is_range: &dyn Fn(&str) -> bool) -> bool {
    if body.contains([':', '[', '{', '@', ' ']) || ["INDIRECT(", "OFFSET(", "INDEX(", "MUNIT("].iter().any(|n| body.contains(n)) {
        return true;
    }
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '\\');
    body.split(|c| !word(c)).any(|w| !w.is_empty() && !w.starts_with(|c: char| c.is_ascii_digit()) && is_range(w))
}

/// `text` (with its `=`) as a formula of dynamic arrays that gives what Excel gives for it as an
/// ordinary formula; None when there is nothing to write down.
pub fn with_at(text: &str, is_range: &dyn Fn(&str) -> bool) -> Option<String> {
    let body = text.strip_prefix('=')?;
    if !may_matter(body, is_range) {
        return None;
    }
    let e = parse_formula(text).ok()?;
    let toks = lex(body).ok()?;
    // TRUE() and FALSE() are calls, which the list of operands leaves out
    if toks.windows(2).any(|w| matches!(&w[0].tok, Tok::Ident(n) if matches!(n.to_ascii_uppercase().as_str(), "TRUE" | "FALSE")) && w[1].tok == Tok::LParen) {
        return None;
    }
    let mut w = Walk { is_range, met: 0, marks: Vec::new() };
    w.go(&e, Want::Value);
    let places = operands(&toks);
    if places.len() != w.met {
        return None;
    }
    let wrap = several(&e);
    if w.marks.is_empty() && !wrap {
        return None;
    }
    w.marks.sort_unstable();
    w.marks.dedup();
    let mut out = String::from(if wrap { "=@(" } else { "=" });
    let mut last = 0;
    for m in w.marks {
        out.push_str(&body[last..places[m]]);
        out.push('@');
        last = places[m];
    }
    out.push_str(&body[last..]);
    if wrap {
        out.push(')');
    }
    Some(out)
}

/// How a formula stands in an .xlsx file.
#[derive(Debug, PartialEq)]
pub enum Form {
    /// an ordinary formula
    Plain(String),
    /// an array formula, which alone keeps its meaning there
    Array(String),
    /// an array formula entered over that many rows and columns
    Filled(String, u64, u32),
}

/// The formula `text` (with its `=`) for a file; `spills` when its result fills several cells.
pub fn for_file(text: &str, spills: bool, is_range: &dyn Fn(&str) -> bool) -> Form {
    if let Some((inner, rows, cols)) = unwrap_filled(text) {
        return Form::Filled(format!("={inner}"), rows, cols);
    }
    if !spills && !may_matter(text, is_range) {
        return Form::Plain(text.to_string());
    }
    let Ok(toks) = lex(text.strip_prefix('=').unwrap_or(text)) else { return Form::Plain(text.to_string()) };
    if spills {
        return Form::Array(single(text.strip_prefix('=').unwrap_or(text), &toks));
    }
    if !toks.iter().any(|t| t.tok == Tok::At) {
        // an ordinary formula of Excel 2019 and older gives #VALUE! for these
        let is = |k: usize, name: &str| matches!(toks.get(k).map(|t| &t.tok), Some(Tok::Ident(n)) if n.eq_ignore_ascii_case(name));
        let calls = |name: &str| (0..toks.len()).any(|k| is(k, name) && matches!(toks.get(k + 1).map(|t| &t.tok), Some(Tok::LParen)));
        if calls("TRANSPOSE") || (is(0, "INDEX") && is(2, "INDEX")) {
            return Form::Array(text.to_string());
        }
        return match with_at(text, is_range) {
            // an array written in a formula works in an ordinary one as well
            Some(t) if t.trim_start_matches("=@(") != text[1..].to_string() + ")" => Form::Array(text.to_string()),
            _ => Form::Plain(text.to_string()),
        };
    }
    let body = &text[1..];
    let mut plain = String::from("=");
    let mut last = 0;
    for t in toks.iter().filter(|t| t.tok == Tok::At) {
        plain.push_str(&body[last..t.start]);
        last = t.end;
    }
    plain.push_str(&body[last..]);
    // `=@(...)` around everything was added with the marks
    let inner = body.strip_prefix("@(").and_then(|b| b.strip_suffix(')')).map(|_| format!("={}", &plain[2..plain.len() - 1]));
    for p in inner.into_iter().chain([plain]) {
        if with_at(&p, is_range).as_deref() == Some(text) {
            return Form::Plain(p);
        }
    }
    Form::Array(single(body, &toks))
}

/// `@` as the function it is in a file.
fn single(body: &str, toks: &[super::parser::Spanned]) -> String {
    let mut out = String::from("=");
    let (mut last, mut close): (usize, Vec<usize>) = (0, Vec::new());
    for (i, t) in toks.iter().enumerate() {
        if t.tok == Tok::At {
            out.push_str(&body[last..t.start]);
            out.push_str("SINGLE(");
            last = t.end;
            // the operand: a reference, or a call or parentheses up to where they close
            let mut k = i + 1;
            if matches!(toks.get(k).map(|t| &t.tok), Some(Tok::Ident(_))) && matches!(toks.get(k + 1).map(|t| &t.tok), Some(Tok::LParen)) {
                k += 1;
            }
            if matches!(toks.get(k).map(|t| &t.tok), Some(Tok::LParen)) {
                let mut depth = 0;
                while let Some(t) = toks.get(k) {
                    depth += i32::from(t.tok == Tok::LParen) - i32::from(t.tok == Tok::RParen);
                    if depth == 0 {
                        break;
                    }
                    k += 1;
                }
            }
            close.push(toks.get(k).map_or(body.len(), |t| t.end));
        }
        while close.contains(&t.end) && t.tok != Tok::At {
            out.push_str(&body[last..t.end]);
            out.push(')');
            last = t.end;
            if let Some(p) = close.iter().rposition(|c| *c == t.end) {
                close.remove(p);
            }
        }
    }
    out.push_str(&body[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_cell_of_a_range_where_one_value_is_wanted() {
        let names = |n: &str| n == "매출";
        for (f, want) in [
            ("=A1:A5*2", "=@A1:A5*2"),
            ("=SUM(A1:A5)", "=SUM(A1:A5)"),
            ("=SUM(A1:A5*2)", "=SUM(@A1:A5*2)"),
            ("=SUMPRODUCT((A1:A5>1)*B1:B5)", "=SUMPRODUCT((A1:A5>1)*B1:B5)"),
            ("=VLOOKUP(A:A,D:E,2,0)", "=VLOOKUP(@A:A,D:E,2,0)"),
            ("=IF(A1:A5>1,B1:B5,0)", "=IF(@A1:A5>1,@B1:B5,0)"),
            ("=SUM(IF(A1>1,B1:B5,0))", "=SUM(IF(A1>1,B1:B5,0))"),
            ("=SUMIF(A:A,C1:C9,B:B)", "=SUMIF(A:A,@C1:C9,B:B)"),
            ("=매출/100", "=@매출/100"),
            ("=INDEX(A1:C9,2,3)", "=INDEX(A1:C9,2,3)"),
            ("=LINEST(B1:B5,A1:A5)", "=@LINEST(B1:B5,A1:A5)"),
            ("=ROUND(SUM(A1:A5),{1,2})", "=@(ROUND(SUM(A1:A5),{1,2}))"),
            ("=SUM(SUMIF(A:A,{\"가\",\"나\"},B:B))", "=SUM(SUMIF(A:A,{\"가\",\"나\"},B:B))"),
            ("=FILTER(A1:A5,B1:B5>1)", "=FILTER(A1:A5,B1:B5>1)"),
            ("=\"A1:A5\"&A1", "=\"A1:A5\"&A1"),
            ("=SUM(ROW(A2:A4))+ROW()", "=SUM(@ROW(A2:A4))+ROW()"),
            ("=SUMPRODUCT(LARGE(B:B,ROW(A1:A3)))", "=SUMPRODUCT(LARGE(B:B,ROW(A1:A3)))"),
        ] {
            let got = with_at(f, &names).unwrap_or_else(|| f.to_string());
            assert_eq!(got, want);
            assert_eq!(for_file(&got, false, &names), Form::Plain(f.to_string()), "{f}");
        }
        assert_eq!(for_file("=SUM(A1:A5*2)", false, &names), Form::Array("=SUM(A1:A5*2)".into()));
        assert_eq!(for_file("=SORT(@A1:A5)", true, &names), Form::Array("=SORT(SINGLE(A1:A5))".into()));
        assert!(is_range_text("OFFSET(Sheet1!$A$1,0,0,COUNT(Sheet1!$A:$A),1)") && !is_range_text("0.1") && !is_range_text("Sheet1!$A$1"));
        assert_eq!(for_file("=SUM(@A1:A5*B1:B5)", false, &names), Form::Array("=SUM(SINGLE(A1:A5)*B1:B5)".into()));
        assert_eq!(for_file("=@INDEX(A1:B5,0,1)+SUM(A1:A5*2)", false, &names), Form::Array("=SINGLE(INDEX(A1:B5,0,1))+SUM(A1:A5*2)".into()));
        assert_eq!(for_file("=TAKE(IF(SEQUENCE(3,2),A1:A2*2),3,2)", false, &names), Form::Filled("=A1:A2*2".into(), 3, 2));
    }
}
