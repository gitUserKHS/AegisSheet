//! Stata's functions beyond the everyday ones of `expr.rs`: distributions, dates and times,
//! text, and the grouping functions. Definitions follow the Stata Functions Reference Manual.

use crate::dataset::date_of;
use crate::dates::DAY_MS;
use crate::expr::{chi2_tail, f_tail, t_tail, ymd, Val};
use aegis_stem::rng::Rng;
use aegis_stem::special;
use std::f64::consts::PI;

/// Name, fewest and most arguments.
pub const FUNCTIONS: &[(&str, usize, usize)] = &[
    ("t", 2, 2),
    ("tden", 2, 2),
    ("invt", 2, 2),
    ("chi2den", 2, 2),
    ("invchi2", 2, 2),
    ("invchi2tail", 2, 2),
    ("Fden", 3, 3),
    ("invF", 3, 3),
    ("invFtail", 3, 3),
    ("binomial", 3, 3),
    ("binomialp", 3, 3),
    ("binomialtail", 3, 3),
    ("poisson", 2, 2),
    ("poissonp", 2, 2),
    ("poissontail", 2, 2),
    ("gammap", 2, 2),
    ("gammaptail", 2, 2),
    ("gammaden", 4, 4),
    ("invgammap", 2, 2),
    ("ibeta", 3, 3),
    ("ibetatail", 3, 3),
    ("betaden", 3, 3),
    ("invibeta", 3, 3),
    ("exponential", 2, 2),
    ("exponentialtail", 2, 2),
    ("exponentialden", 2, 2),
    ("lnnormal", 1, 1),
    ("lnnormalden", 1, 3),
    ("sinh", 1, 1),
    ("cosh", 1, 1),
    ("tanh", 1, 1),
    ("asinh", 1, 1),
    ("acosh", 1, 1),
    ("atanh", 1, 1),
    ("ln1p", 1, 1),
    ("log1p", 1, 1),
    ("ln1m", 1, 1),
    ("log1m", 1, 1),
    ("expm1", 1, 1),
    ("cloglog", 1, 1),
    ("invcloglog", 1, 1),
    ("digamma", 1, 1),
    ("trigamma", 1, 1),
    ("autocode", 4, 4),
    ("recode", 2, 255),
    ("irecode", 2, 255),
    ("float", 1, 1),
    ("clip", 3, 3),
    ("chop", 2, 2),
    ("epsdouble", 0, 0),
    ("epsfloat", 0, 0),
    ("uniform", 0, 0),
    ("rbinomial", 2, 2),
    ("rnbinomial", 2, 2),
    ("rpoisson", 1, 1),
    ("rchi2", 1, 1),
    ("rt", 1, 1),
    ("rgamma", 2, 2),
    ("rbeta", 2, 2),
    ("rexponential", 1, 1),
    ("rweibull", 2, 2),
    ("rlogistic", 0, 2),
    ("udstrlen", 1, 1),
    ("strrpos", 2, 2),
    ("ustrpos", 2, 3),
    ("ustrrpos", 2, 3),
    ("usubinstr", 4, 4),
    ("subinword", 4, 4),
    ("ustrreverse", 1, 1),
    ("ustrtrim", 1, 1),
    ("ustrltrim", 1, 1),
    ("ustrrtrim", 1, 1),
    ("ustrleft", 2, 2),
    ("ustrright", 2, 2),
    ("ustrword", 2, 3),
    ("ustrwordcount", 1, 2),
    ("ustrtitle", 1, 2),
    ("uisdigit", 1, 1),
    ("uisletter", 1, 1),
    ("plural", 2, 3),
    ("char", 1, 1),
    ("uchar", 1, 1),
    ("tobytes", 1, 2),
    ("indexnot", 2, 2),
    ("strmatch", 2, 2),
    ("strtoname", 1, 2),
    ("ustrtoname", 1, 2),
    ("soundex", 1, 1),
    ("soundex_nara", 1, 1),
    ("daily", 2, 3),
    ("weekly", 2, 3),
    ("dmy", 3, 3),
    ("hms", 3, 3),
    ("dhms", 4, 4),
    ("hours", 1, 1),
    ("minutes", 1, 1),
    ("seconds", 1, 1),
    ("msofhours", 1, 1),
    ("msofminutes", 1, 1),
    ("msofseconds", 1, 1),
    ("today", 0, 0),
    ("now", 0, 0),
    ("age", 2, 3),
    ("age_frac", 2, 3),
    ("birthday", 2, 3),
    ("nextbirthday", 2, 3),
    ("previousbirthday", 2, 3),
    ("datediff", 3, 4),
    ("datediff_frac", 3, 4),
    ("clockdiff", 3, 3),
    ("clockdiff_frac", 3, 3),
    ("datepart", 2, 2),
    ("clockpart", 2, 2),
    ("daysinmonth", 1, 1),
    ("firstdayofmonth", 1, 1),
    ("lastdayofmonth", 1, 1),
    ("isleapyear", 1, 1),
    ("nextleapyear", 1, 1),
    ("previousleapyear", 1, 1),
    ("nextweekday", 2, 2),
    ("previousweekday", 2, 2),
    ("daysuntilweekday", 2, 2),
    ("dayssinceweekday", 2, 2),
    ("firstweekdayofmonth", 3, 3),
    ("lastweekdayofmonth", 3, 3),
];

const MISSING: f64 = f64::NAN;

/// The value of one of these functions; `None` for a name that is not among them.
pub fn call(name: &str, a: &[Val], rng: &mut Rng) -> Option<Result<Val, String>> {
    FUNCTIONS.iter().any(|f| f.0 == name).then(|| evaluate(name, a, rng))
}

fn evaluate(name: &str, a: &[Val], rng: &mut Rng) -> Result<Val, String> {
    let n = |i: usize| a[i].num();
    let s = |i: usize| a[i].str();
    let flag = |b: bool| f64::from(u8::from(b));
    let text = |x: String| Ok(Val::Str(x));
    let nl = |i: usize| a.get(i).map_or(Ok(false), |v| leap_birthday_in_february(v.str()?));
    let value = match name {
        // ---- distributions ----
        // 1 - t_tail would lose the digits of a small tail; the distribution is symmetric
        "t" => t_tail(-n(1)?, positive(n(0)?)),
        "tden" => special::t_pdf(n(1)?, positive(n(0)?)),
        "invt" => special::t_inv(n(1)?, positive(n(0)?)),
        "chi2den" => gamma_density(n(0)? / 2.0, 2.0, n(1)?),
        "invchi2" => 2.0 * inverse_gamma(positive(n(0)?) / 2.0, n(1)?, false),
        "invchi2tail" => 2.0 * inverse_gamma(positive(n(0)?) / 2.0, n(1)?, true),
        "Fden" => {
            let (d1, d2, f) = (positive(n(0)?), positive(n(1)?), n(2)?);
            if f < 0.0 {
                0.0
            } else {
                let r = d1 / d2;
                (d1 / 2.0 * r.ln() + (d1 / 2.0 - 1.0) * f.ln() - (d1 + d2) / 2.0 * (r * f).ln_1p() - ln_beta(d1 / 2.0, d2 / 2.0)).exp()
            }
        }
        "invF" | "invFtail" => inverse_f(positive(n(0)?), positive(n(1)?), n(2)?, name == "invFtail"),
        "binomial" | "binomialp" | "binomialtail" => {
            let (size, k, p) = (n(0)?.floor(), n(1)?.floor(), n(2)?);
            if !(size >= 1.0 && (0.0..=1.0).contains(&p)) || k.is_nan() {
                MISSING
            } else {
                match name {
                    "binomial" => binomial_upto(size, k, p),
                    "binomialtail" if k <= 0.0 => 1.0,
                    "binomialtail" if k > size => 0.0,
                    // the chance of k or more, exact also where it is tiny
                    "binomialtail" => special::beta_inc(k, size - k + 1.0, p),
                    _ if !(0.0..=size).contains(&k) => 0.0,
                    _ if p == 0.0 || p == 1.0 => flag(k == size * p),
                    _ => (special::ln_gamma(size + 1.0) - special::ln_gamma(k + 1.0) - special::ln_gamma(size - k + 1.0)
                        + k * p.ln()
                        + (size - k) * (-p).ln_1p())
                    .exp(),
                }
            }
        }
        "poisson" | "poissonp" | "poissontail" => {
            let (m, k) = (n(0)?, n(1)?.floor());
            if !(m > 0.0 && k >= 0.0) {
                MISSING
            } else {
                match name {
                    "poisson" => special::gamma_q(k + 1.0, m),
                    "poissontail" if k == 0.0 => 1.0,
                    "poissontail" => special::gamma_p(k, m),
                    _ => (k * m.ln() - m - special::ln_gamma(k + 1.0)).exp(),
                }
            }
        }
        "gammap" | "gammaptail" => {
            let (shape, x) = (positive(n(0)?), n(1)?);
            let lower = name == "gammap";
            if x <= 0.0 {
                flag(!lower)
            } else if lower {
                special::gamma_p(shape, x)
            } else {
                special::gamma_q(shape, x)
            }
        }
        "gammaden" => gamma_density(n(0)?, n(1)?, n(3)? - n(2)?),
        "invgammap" => inverse_gamma(positive(n(0)?), n(1)?, false),
        "ibeta" | "ibetatail" => {
            let (p, q, x) = (positive(n(0)?), positive(n(1)?), n(2)?);
            let lower = if x.is_nan() {
                x
            } else if x <= 0.0 {
                0.0
            } else if x >= 1.0 {
                1.0
            } else if name == "ibetatail" {
                1.0 - special::beta_inc(q, p, 1.0 - x)
            } else {
                special::beta_inc(p, q, x)
            };
            if name == "ibeta" {
                lower
            } else {
                1.0 - lower
            }
        }
        "betaden" => {
            let (p, q, x) = (positive(n(0)?), positive(n(1)?), n(2)?);
            if x <= 0.0 || x >= 1.0 {
                0.0
            } else {
                ((p - 1.0) * x.ln() + (q - 1.0) * (-x).ln_1p() - ln_beta(p, q)).exp()
            }
        }
        "invibeta" => {
            let (p, q, target) = (positive(n(0)?), positive(n(1)?), n(2)?);
            if (0.0..=1.0).contains(&target) {
                bisect(0.0, 1.0, |x| special::beta_inc(p, q, x) >= target)
            } else {
                MISSING
            }
        }
        "exponential" => 1.0 - (-n(1)?.max(0.0) / positive(n(0)?)).exp(),
        "exponentialtail" => (-n(1)?.max(0.0) / positive(n(0)?)).exp(),
        "exponentialden" => gamma_density(1.0, n(0)?, n(1)?),
        "lnnormal" => {
            let z = n(0)?;
            if z < -35.0 {
                // the first terms of the series for the far tail
                -0.5 * z * z - 0.5 * (2.0 * PI).ln() - (-z).ln() + (1.0 - 1.0 / (z * z) + 3.0 / z.powi(4)).ln()
            } else {
                special::norm_cdf(z).ln()
            }
        }
        "lnnormalden" => {
            let mean = if a.len() == 3 { n(1)? } else { 0.0 };
            let sd = positive(if a.len() > 1 { n(a.len() - 1)? } else { 1.0 });
            -0.5 * ((n(0)? - mean) / sd).powi(2) - sd.ln() - 0.5 * (2.0 * PI).ln()
        }
        // ---- mathematics ----
        "sinh" => n(0)?.sinh(),
        "cosh" => n(0)?.cosh(),
        "tanh" => n(0)?.tanh(),
        "asinh" => n(0)?.asinh(),
        "acosh" => n(0)?.acosh(),
        "atanh" => n(0)?.atanh(),
        "ln1p" | "log1p" => n(0)?.ln_1p(),
        "ln1m" | "log1m" => (-n(0)?).ln_1p(),
        "expm1" => n(0)?.exp_m1(),
        "cloglog" => (-(-n(0)?).ln_1p()).ln(),
        "invcloglog" => -(-n(0)?.exp()).exp_m1(),
        "digamma" => digamma(n(0)?),
        "trigamma" => trigamma(n(0)?),
        // ---- groups and precision ----
        "autocode" => {
            let (x, parts, low, high) = (n(0)?, n(1)?, n(2)?, n(3)?);
            if !(parts > 0.0 && low < high) || x.is_nan() {
                x + MISSING
            } else {
                let mut i = 1.0;
                loop {
                    if i >= parts {
                        break high;
                    }
                    let bound = low + i * (high - low) / parts;
                    if x <= bound {
                        break bound;
                    }
                    i += 1.0;
                    if i > 10_000.0 {
                        break MISSING;
                    }
                }
            }
        }
        "recode" | "irecode" => {
            let x = n(0)?;
            let bounds: Vec<f64> = a[1..].iter().map(|v| v.num().map(|b| if b.is_nan() { f64::INFINITY } else { b })).collect::<Result<_, _>>()?;
            if x.is_nan() || bounds.windows(2).any(|w| w[0] > w[1]) {
                MISSING
            } else if name == "irecode" {
                bounds.iter().take_while(|b| x > **b).count() as f64
            } else {
                bounds.iter().copied().find(|b| x <= *b).unwrap_or(bounds[bounds.len() - 1])
            }
        }
        "float" => f64::from(n(0)? as f32),
        "clip" => {
            let (x, low, high) = (n(0)?, n(1)?, n(2)?);
            if x.is_nan() || low > high {
                MISSING
            } else {
                x.max(low).min(high)
            }
        }
        "chop" => {
            let (x, tolerance) = (n(0)?, n(1)?);
            if (x - x.round()).abs() < tolerance {
                x.round()
            } else {
                x
            }
        }
        "epsdouble" => f64::EPSILON,
        "epsfloat" => f64::from(f32::EPSILON),
        // ---- random numbers ----
        "uniform" => rng.uniform(),
        "rbinomial" => random_binomial(rng, n(0)?, n(1)?),
        "rnbinomial" => {
            let (size, p) = (n(0)?, n(1)?);
            if size > 0.0 && p > 0.0 && p <= 1.0 {
                let mean = if p == 1.0 { 0.0 } else { rng.gamma(size, (1.0 - p) / p) };
                rng.poisson(mean)
            } else {
                MISSING
            }
        }
        "rpoisson" => some_if(n(0)? > 0.0, || Ok(rng.poisson(n(0)?)))?,
        "rchi2" => some_if(n(0)? > 0.0, || Ok(rng.gamma(n(0)? / 2.0, 2.0)))?,
        "rt" => some_if(n(0)? > 0.0, || Ok(rng.student_t(n(0)?)))?,
        "rgamma" => some_if(n(0)? > 0.0 && n(1)? > 0.0, || Ok(rng.gamma(n(0)?, n(1)?)))?,
        "rbeta" => some_if(n(0)? > 0.0 && n(1)? > 0.0, || Ok(rng.beta(n(0)?, n(1)?)))?,
        "rexponential" => some_if(n(0)? > 0.0, || Ok(rng.exponential(1.0 / n(0)?)))?,
        "rweibull" => some_if(n(0)? > 0.0 && n(1)? > 0.0, || Ok(n(1)? * (-rng.uniform_open().ln()).powf(1.0 / n(0)?)))?,
        "rlogistic" => {
            let mean = if a.len() == 2 { n(0)? } else { 0.0 };
            let scale = if a.is_empty() { 1.0 } else { n(a.len() - 1)? };
            let u = rng.uniform_open();
            mean + scale * (u / (1.0 - u)).ln()
        }
        // ---- text ----
        "udstrlen" => crate::table::width(s(0)?) as f64,
        // positions are counted in characters, as `strpos` does here
        "strrpos" | "ustrrpos" => {
            let (hay, needle) = (s(0)?, s(1)?);
            let hay: String = match a.get(2) {
                Some(upto) if upto.num()? > 0.0 => hay.chars().take(upto.num()? as usize).collect(),
                _ => hay.to_string(),
            };
            if needle.is_empty() {
                1.0
            } else {
                hay.rfind(needle).map_or(0.0, |b| (hay[..b].chars().count() + 1) as f64)
            }
        }
        "ustrpos" => {
            let (hay, needle) = (s(0)?, s(1)?);
            let from = if a.len() == 3 && n(2)? > 1.0 { n(2)? as usize - 1 } else { 0 };
            let at = hay.char_indices().nth(from).map_or(hay.len(), |c| c.0);
            hay[at..].find(needle).map_or(0.0, |b| (hay[..at + b].chars().count() + 1) as f64)
        }
        "usubinstr" => {
            let count = if n(3)?.is_nan() { usize::MAX } else { n(3)?.max(0.0) as usize };
            let (hay, from, to) = (s(0)?, s(1)?, s(2)?);
            if from.is_empty() {
                return text(hay.to_string());
            }
            return within_limit(hay.len() + hay.matches(from).count().saturating_mul(to.len())).and_then(|()| text(hay.replacen(from, to, count)));
        }
        "subinword" => {
            let (hay, from, to) = (s(0)?, s(1)?, s(2)?);
            let mut left = if n(3)?.is_nan() { usize::MAX } else { n(3)?.max(0.0) as usize };
            let words = hay.split(' ').map(|w| {
                if w == from && left > 0 && !from.is_empty() {
                    left -= 1;
                    to
                } else {
                    w
                }
            });
            let words: Vec<&str> = words.collect();
            within_limit(words.iter().map(|w| w.len() + 1).sum())?;
            return text(words.join(" "));
        }
        "ustrreverse" => return text(s(0)?.chars().rev().collect()),
        "ustrtrim" => return text(s(0)?.trim().to_string()),
        "ustrltrim" => return text(s(0)?.trim_start().to_string()),
        "ustrrtrim" => return text(s(0)?.trim_end().to_string()),
        "ustrleft" => return text(s(0)?.chars().take(n(1)?.max(0.0) as usize).collect()),
        "ustrright" => {
            let count = s(0)?.chars().count();
            return text(s(0)?.chars().skip(count.saturating_sub(n(1)?.max(0.0) as usize)).collect());
        }
        "ustrword" => {
            let words: Vec<&str> = s(0)?.split_whitespace().collect();
            let k = n(1)?;
            let at = if k < 0.0 { words.len() as f64 + k } else { k - 1.0 };
            return text(if at >= 0.0 { words.get(at as usize).map_or(String::new(), ToString::to_string) } else { String::new() });
        }
        "ustrwordcount" => s(0)?.split_whitespace().count() as f64,
        "ustrtitle" => {
            let mut first = true;
            let title = s(0)?.chars().flat_map(|c| {
                let out: Vec<char> = if first { c.to_uppercase().collect() } else { c.to_lowercase().collect() };
                first = !(c.is_alphanumeric() || c == '\'');
                out
            });
            return text(title.collect());
        }
        "uisdigit" => flag(s(0)?.chars().next().is_some_and(char::is_numeric)),
        "uisletter" => flag(s(0)?.chars().next().is_some_and(char::is_alphabetic)),
        "plural" => {
            let count = n(0)?;
            let word = s(1)?;
            if count == 1.0 || count == -1.0 {
                return text(word.to_string());
            }
            return text(match a.get(2).map(Val::str).transpose()? {
                None => format!("{word}s"),
                Some(change) => match (change.strip_prefix('+'), change.strip_prefix('-')) {
                    (Some(more), _) => format!("{word}{more}"),
                    (_, Some(less)) => word.strip_suffix(less).unwrap_or(word).to_string(),
                    _ => change.to_string(),
                },
            });
        }
        "char" => {
            let code = n(0)?;
            // Stata 14 and later write UTF-8, where a single byte above 127 is no character
            return text(match code {
                c if (0.0..128.0).contains(&c) => char::from(c as u8).to_string(),
                c if (128.0..256.0).contains(&c) => '\u{FFFD}'.to_string(),
                _ => String::new(),
            });
        }
        "uchar" => return text(if n(0)? >= 0.0 { char::from_u32(n(0)? as u32).map_or(String::new(), String::from) } else { String::new() }),
        "tobytes" => {
            let hex = a.len() == 2 && n(1)? != 0.0;
            return text(s(0)?.bytes().take(200).map(|b| if hex { format!("\\x{b:02x}") } else { format!("\\d{b:03}") }).collect());
        }
        "indexnot" => {
            let known = s(1)?;
            s(0)?.chars().position(|c| !known.contains(c)).map_or(0.0, |i| (i + 1) as f64)
        }
        "strmatch" => flag(crate::run::wildcard(s(1)?, s(0)?)),
        "strtoname" | "ustrtoname" => {
            let letters_only = name == "strtoname";
            let mut out: String =
                s(0)?.chars().map(|c| if c == '_' || c.is_ascii_alphanumeric() || (!letters_only && c.is_alphanumeric()) { c } else { '_' }).collect();
            if out.starts_with(|c: char| c.is_ascii_digit()) && (a.len() == 1 || n(1)? != 0.0) {
                out.insert(0, '_');
            }
            return text(out.chars().take(32).collect());
        }
        "soundex" | "soundex_nara" => return text(soundex(s(0)?, name == "soundex_nara")),
        // ---- dates and times ----
        "daily" => return crate::expr::text_date(a),
        "weekly" => crate::dates::parse_period(s(0)?, s(1)?, 52.0, top_year(a)?),
        "dmy" => ymd(n(2)?.floor(), n(1)?.floor(), n(0)?.floor()),
        "hms" => time_of_day(n(0)?, n(1)?, n(2)?),
        "dhms" => n(0)?.floor() * DAY_MS + time_of_day(n(1)?, n(2)?, n(3)?),
        "hours" => n(0)? / 3_600_000.0,
        "minutes" => n(0)? / 60_000.0,
        "seconds" => n(0)? / 1000.0,
        "msofhours" => n(0)? * 3_600_000.0,
        "msofminutes" => n(0)? * 60_000.0,
        "msofseconds" => n(0)? * 1000.0,
        "today" => today(),
        "now" => now(),
        "age" | "age_frac" => {
            let (from, to) = (n(0)?.floor(), n(1)?.floor());
            if to < from {
                MISSING
            } else {
                difference(from, to, 12.0, nl(2)?, name == "age_frac")
            }
        }
        "birthday" | "nextbirthday" | "previousbirthday" => {
            let (birth, x) = (n(0)?.floor(), n(1)?.floor());
            let february = nl(2)?;
            let in_year = |y: f64| parts(birth).map_or(MISSING, |(_, m, d)| anniversary(y, m, d, february));
            match (name, parts(x)) {
                ("birthday", _) => in_year(x),
                (_, None) => MISSING,
                ("nextbirthday", Some((y, ..))) => [in_year(y), in_year(y + 1.0)].into_iter().find(|b| *b > x).unwrap_or(MISSING),
                (_, Some((y, ..))) => [in_year(y), in_year(y - 1.0)].into_iter().find(|b| *b < x).unwrap_or(MISSING),
            }
        }
        "datediff" | "datediff_frac" => {
            let (from, to) = (n(0)?.floor(), n(1)?.floor());
            let months = match s(2)?.to_lowercase().as_str() {
                "year" | "y" => 12.0,
                "month" | "mon" | "m" => 1.0,
                "day" | "d" => return Ok(Val::Num(plain(to - from))),
                other => return Err(format!("{name}: {other} is not day, month or year")),
            };
            let fraction = name == "datediff_frac";
            if to < from {
                -difference(to, from, months, nl(3)?, fraction)
            } else {
                difference(from, to, months, nl(3)?, fraction)
            }
        }
        "clockdiff" | "clockdiff_frac" => {
            let unit = match s(2)?.to_lowercase().as_str() {
                "day" | "d" => DAY_MS,
                "hour" | "h" => 3_600_000.0,
                "minute" | "min" | "m" => 60_000.0,
                "second" | "sec" | "s" => 1000.0,
                "millisecond" | "ms" => 1.0,
                other => return Err(format!("{name}: {other} is not a unit of time")),
            };
            let difference = (n(1)? - n(0)?) / unit;
            if name == "clockdiff" {
                difference.trunc()
            } else {
                difference
            }
        }
        "datepart" | "clockpart" => {
            let x = n(0)?;
            let (day, ms) = if name == "clockpart" { ((x / DAY_MS).floor(), x.rem_euclid(DAY_MS)) } else { (x.floor(), 0.0) };
            let Some((y, m, d)) = parts(day) else { return Ok(Val::Num(MISSING)) };
            match (s(1)?.to_lowercase().as_str(), name) {
                ("year" | "y", _) => y,
                ("month" | "mon", _) | ("m", "datepart") => m,
                ("day" | "d", _) => d,
                ("hour" | "h", "clockpart") => (ms / 3_600_000.0).floor(),
                ("minute" | "min", "clockpart") => (ms / 60_000.0).floor() % 60.0,
                ("second" | "sec" | "s", "clockpart") => (ms / 1000.0).floor() % 60.0,
                ("millisecond" | "ms", "clockpart") => ms % 1000.0,
                (other, _) => return Err(format!("{name}: {other} is not a part of a date")),
            }
        }
        "daysinmonth" | "firstdayofmonth" | "lastdayofmonth" => {
            let Some((y, m, _)) = parts(n(0)?) else { return Ok(Val::Num(MISSING)) };
            let first = ymd(y, m, 1.0);
            match name {
                "firstdayofmonth" => first,
                "lastdayofmonth" => first + month_length(y, m) - 1.0,
                _ => month_length(y, m),
            }
        }
        "isleapyear" => {
            let y = n(0)?.floor();
            if (100.0..=9999.0).contains(&y) {
                flag(is_leap(y))
            } else {
                MISSING
            }
        }
        "nextleapyear" | "previousleapyear" => {
            let step = if name == "nextleapyear" { 1.0 } else { -1.0 };
            let y = n(0)?.floor();
            // at most eight years apart, around 1900 and the like
            (1..=8).map(|k| y + step * f64::from(k)).find(|y| is_leap(*y)).unwrap_or(MISSING)
        }
        "nextweekday" | "previousweekday" | "daysuntilweekday" | "dayssinceweekday" => {
            let day = n(0)?.floor();
            let Some(wanted) = weekday(&a[1])? else { return Ok(Val::Num(MISSING)) };
            let current = (day + 5.0).rem_euclid(7.0);
            let until = (wanted - current - 1.0).rem_euclid(7.0) + 1.0;
            let since = (current - wanted - 1.0).rem_euclid(7.0) + 1.0;
            match name {
                "nextweekday" => day + until,
                "previousweekday" => day - since,
                "daysuntilweekday" => until,
                _ => since,
            }
        }
        "firstweekdayofmonth" | "lastweekdayofmonth" => {
            let (m, y) = (n(0)?.floor(), n(1)?.floor());
            let Some(wanted) = weekday(&a[2])? else { return Ok(Val::Num(MISSING)) };
            let first = ymd(y, m, 1.0);
            if name == "firstweekdayofmonth" {
                first + (wanted - (first + 5.0)).rem_euclid(7.0)
            } else {
                let last = first + month_length(y, m) - 1.0;
                last - (last + 5.0 - wanted).rem_euclid(7.0)
            }
        }
        other => return Err(format!("unknown function {other}()")),
    };
    Ok(Val::Num(plain(value)))
}

/// Stata has no infinities.
fn plain(x: f64) -> f64 {
    if x.is_finite() {
        x
    } else {
        MISSING
    }
}

fn within_limit(length: usize) -> Result<(), String> {
    if length > crate::expr::MAX_STRING {
        Err("a string is too long".into())
    } else {
        Ok(())
    }
}

fn some_if(valid: bool, draw: impl FnOnce() -> Result<f64, String>) -> Result<f64, String> {
    if valid {
        draw()
    } else {
        Ok(MISSING)
    }
}

fn positive(x: f64) -> f64 {
    if x > 0.0 {
        x
    } else {
        MISSING
    }
}

fn ln_beta(a: f64, b: f64) -> f64 {
    special::ln_gamma(a) + special::ln_gamma(b) - special::ln_gamma(a + b)
}

fn gamma_density(shape: f64, scale: f64, x: f64) -> f64 {
    if !(shape > 0.0 && scale > 0.0) || x.is_nan() {
        MISSING
    } else if x < 0.0 || (x == 0.0 && shape > 1.0) {
        0.0
    } else {
        ((shape - 1.0) * if shape == 1.0 { 0.0 } else { x.ln() } - x / scale - shape * scale.ln() - special::ln_gamma(shape)).exp()
    }
}

/// The smallest x between the bounds where `above` holds.
fn bisect(mut low: f64, mut high: f64, above: impl Fn(f64) -> bool) -> f64 {
    for _ in 0..200 {
        let middle = 0.5 * (low + high);
        if middle <= low || middle >= high {
            break;
        }
        if above(middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    0.5 * (low + high)
}

/// The x that leaves `p` below it (or above it, for a tail) in a distribution on positive numbers.
fn inverse(p: f64, tail: bool, lower: impl Fn(f64) -> f64, upper: impl Fn(f64) -> f64) -> f64 {
    if !(0.0..=1.0).contains(&p) || (tail && p == 0.0) || (!tail && p == 1.0) {
        return MISSING;
    }
    if (tail && p == 1.0) || (!tail && p == 0.0) {
        return 0.0;
    }
    let above = |x: f64| if tail { upper(x) <= p } else { lower(x) >= p };
    let mut high = 1.0;
    while !above(high) {
        high *= 2.0;
        if high > 1e300 {
            return MISSING;
        }
    }
    bisect(0.0, high, above)
}

fn inverse_gamma(shape: f64, p: f64, tail: bool) -> f64 {
    if shape.is_nan() {
        return MISSING;
    }
    inverse(p, tail, |x| special::gamma_p(shape, x), |x| chi2_tail(2.0 * x, 2.0 * shape))
}

fn inverse_f(d1: f64, d2: f64, p: f64, tail: bool) -> f64 {
    if d1.is_nan() || d2.is_nan() {
        return MISSING;
    }
    inverse(p, tail, |x| special::f_cdf(x, d1, d2), |x| f_tail(x, d1, d2))
}

fn binomial_upto(size: f64, k: f64, p: f64) -> f64 {
    if k < 0.0 {
        0.0
    } else if k >= size {
        1.0
    } else {
        special::beta_inc(size - k, k + 1.0, 1.0 - p)
    }
}

fn digamma(mut x: f64) -> f64 {
    if x.is_nan() || (x <= 0.0 && x.fract() == 0.0) {
        return MISSING;
    }
    if x < 0.0 {
        return digamma(1.0 - x) - PI / (PI * x).tan();
    }
    let mut shift = 0.0;
    while x < 10.0 {
        shift -= 1.0 / x;
        x += 1.0;
    }
    let y = 1.0 / (x * x);
    shift + x.ln() - 0.5 / x - y * (1.0 / 12.0 - y * (1.0 / 120.0 - y * (1.0 / 252.0 - y * (1.0 / 240.0 - y * (1.0 / 132.0)))))
}

fn trigamma(mut x: f64) -> f64 {
    if x.is_nan() || (x <= 0.0 && x.fract() == 0.0) {
        return MISSING;
    }
    if x < 0.0 {
        return (PI / (PI * x).sin()).powi(2) - trigamma(1.0 - x);
    }
    let mut shift = 0.0;
    while x < 10.0 {
        shift += 1.0 / (x * x);
        x += 1.0;
    }
    let y = 1.0 / (x * x);
    shift + 1.0 / x + y / 2.0 + y / x * (1.0 / 6.0 - y * (1.0 / 30.0 - y * (1.0 / 42.0 - y * (1.0 / 30.0 - y * (5.0 / 66.0)))))
}

/// A binomial draw; a large number of trials is halved with beta draws until few are left.
fn random_binomial(rng: &mut Rng, size: f64, p: f64) -> f64 {
    let (mut trials, mut p) = (size.floor(), p);
    if !((1.0..1e11).contains(&trials) && (0.0..=1.0).contains(&p)) {
        return MISSING;
    }
    let mut hits = 0.0;
    while trials > 40.0 {
        let a = 1.0 + (trials / 2.0).floor();
        let b = trials + 1.0 - a;
        let x = rng.beta(a, b);
        if x <= p {
            hits += a;
            trials = b - 1.0;
            p = ((p - x) / (1.0 - x)).clamp(0.0, 1.0);
        } else {
            trials = a - 1.0;
            p = (p / x).clamp(0.0, 1.0);
        }
    }
    for _ in 0..trials as u32 {
        if rng.uniform() < p {
            hits += 1.0;
        }
    }
    hits
}

fn soundex(text: &str, nara: bool) -> String {
    let code = |c: char| match c {
        'B' | 'F' | 'P' | 'V' => '1',
        'C' | 'G' | 'J' | 'K' | 'Q' | 'S' | 'X' | 'Z' => '2',
        'D' | 'T' => '3',
        'L' => '4',
        'M' | 'N' => '5',
        'R' => '6',
        'H' | 'W' => '-',
        _ => '0',
    };
    let letters: Vec<char> = text.chars().filter(char::is_ascii_alphabetic).map(|c| c.to_ascii_uppercase()).collect();
    let Some(&first) = letters.first() else { return String::new() };
    let mut out = String::from(first);
    let mut last = code(first);
    for &c in &letters[1..] {
        let digit = code(c);
        // the census code looks through H and W: the letters around them count as one
        if digit == '-' && nara {
            continue;
        }
        if digit.is_ascii_digit() && digit != '0' && digit != last {
            out.push(digit);
        }
        last = digit;
    }
    out.push_str("000");
    out.chars().take(4).collect()
}

// ---- dates --------------------------------------------------------------------------------------

/// Year, month and day of a date.
fn parts(day: f64) -> Option<(f64, f64, f64)> {
    date_of(day).map(|d| (f64::from(d.year), f64::from(d.month), f64::from(d.day)))
}

fn is_leap(y: f64) -> bool {
    (y % 4.0 == 0.0 && y % 100.0 != 0.0) || y % 400.0 == 0.0
}

fn month_length(y: f64, m: f64) -> f64 {
    match m as u32 {
        2 if is_leap(y) => 29.0,
        2 => 28.0,
        4 | 6 | 9 | 11 => 30.0,
        1..=12 => 31.0,
        _ => MISSING,
    }
}

/// Whether a birthday on 29 February falls on the 28th in other years ("28feb"), not on 1 March.
fn leap_birthday_in_february(text: &str) -> Result<bool, String> {
    match text.to_lowercase().as_str() {
        "28feb" | "feb28" => Ok(true),
        "01mar" | "1mar" | "mar01" | "mar1" => Ok(false),
        other => Err(format!("{other} is not 28feb or 01mar")),
    }
}

/// The day in month `m` of year `y` that stands for day `d`; the first of the next month when the
/// month is too short.
fn anniversary(y: f64, m: f64, d: f64, february: bool) -> f64 {
    let length = month_length(y, m);
    if d <= length {
        ymd(y, m, d)
    } else if d == 29.0 && february {
        ymd(y, m, length)
    } else {
        ymd(y, m, length) + 1.0
    }
}

/// Whole steps of `unit` months from one date to a later one, with the part of the next step that
/// has passed when `fraction` is asked for.
fn difference(from: f64, to: f64, unit: f64, february: bool, fraction: bool) -> f64 {
    let (Some((y0, m0, d0)), Some((y1, m1, _))) = (parts(from), parts(to)) else { return MISSING };
    let mark = |steps: f64| {
        let months = m0 - 1.0 + steps * unit;
        anniversary(y0 + (months / 12.0).floor(), months.rem_euclid(12.0) + 1.0, d0, february && d0 == 29.0 && m0 == 2.0)
    };
    let mut steps = (((y1 - y0) * 12.0 + m1 - m0) / unit).floor() + 1.0;
    while mark(steps) > to {
        steps -= 1.0;
    }
    if fraction {
        let (before, after) = (mark(steps), mark(steps + 1.0));
        steps + (to - before) / (after - before)
    } else {
        steps
    }
}

fn weekday(v: &Val) -> Result<Option<f64>, String> {
    Ok(match v {
        Val::Num(x) => (0.0..7.0).contains(x).then(|| x.floor()),
        Val::Str(s) => {
            let lower = s.to_lowercase();
            let names = ["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"];
            names.iter().position(|n| lower.len() >= 2 && n.starts_with(&lower)).map(|i| i as f64)
        }
    })
}

fn time_of_day(h: f64, m: f64, s: f64) -> f64 {
    let (h, m) = (h.floor(), m.floor());
    if (0.0..=23.0).contains(&h) && (0.0..=59.0).contains(&m) && (0.0..60.0).contains(&s) {
        ((h * 3600.0 + m * 60.0 + s) * 1000.0).round()
    } else {
        MISSING
    }
}

/// The third argument of `date()` and the like: the latest year a two-digit year may mean.
pub fn top_year(a: &[Val]) -> Result<Option<f64>, String> {
    a.get(2).map(|v| v.num()).transpose()
}

pub fn today() -> f64 {
    crate::dataset::stata_days(aegis_core::date::local_now().date_only())
}

pub fn now() -> f64 {
    let d = aegis_core::date::local_now();
    crate::dataset::stata_days(d.date_only()) * DAY_MS + f64::from(d.secs.max(0)) * 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(name: &str, a: &[f64]) -> f64 {
        let a: Vec<Val> = a.iter().map(|x| Val::Num(*x)).collect();
        call(name, &a, &mut Rng::new(1)).unwrap().unwrap().num().unwrap()
    }

    #[test]
    fn inverses_undo_their_distributions() {
        // scipy.stats
        for (name, a, expected) in [
            ("invchi2", vec![3.0, 0.95], 7.814727903251178),
            ("invchi2tail", vec![3.0, 1e-12], 58.919755683202155),
            ("invF", vec![2.0, 10.0, 0.95], 4.1028210151304),
            ("invFtail", vec![2.0, 10.0, 0.05], 4.1028210151304),
            ("invibeta", vec![2.0, 3.0, 0.6875], 0.5),
            ("binomial", vec![10.0, 3.0, 0.5], 0.171875),
            ("binomialtail", vec![10.0, 3.0, 0.5], 0.9453125),
            ("binomialp", vec![10.0, 3.0, 0.5], 0.1171875),
            ("poisson", vec![3.0, 2.0], 0.42319008112684364),
            ("poissontail", vec![3.0, 2.0], 0.8008517265285442),
            ("digamma", vec![1.0], -0.5772156649015329),
            ("trigamma", vec![1.0], 1.6449340668482264),
        ] {
            let got = f(name, &a);
            assert!((got - expected).abs() <= 1e-8 * expected.abs(), "{name}{a:?}: {got} {expected}");
        }
    }

    #[test]
    fn dates_apart() {
        let d = |y: i32, m: i32, day: i32| Val::Num(ymd(f64::from(y), f64::from(m), f64::from(day)));
        let apart = |a: &Val, b: &Val, unit: &str| {
            let v = [a.clone(), b.clone(), Val::Str(unit.into())];
            call("datediff", &v, &mut Rng::new(1)).unwrap().unwrap().num().unwrap()
        };
        assert_eq!(apart(&d(2025, 8, 30), &d(2025, 9, 30), "month"), 1.0);
        assert_eq!(apart(&d(2025, 8, 31), &d(2025, 9, 30), "month"), 0.0);
        assert_eq!(apart(&d(2025, 8, 31), &d(2025, 10, 1), "month"), 1.0);
        assert_eq!(apart(&d(2026, 2, 28), &d(2025, 1, 31), "month"), -12.0);
        assert_eq!(apart(&d(2000, 2, 29), &d(2026, 2, 28), "year"), 25.0);
        assert_eq!(apart(&d(2000, 2, 29), &d(2024, 2, 29), "year"), 24.0);
    }
}
