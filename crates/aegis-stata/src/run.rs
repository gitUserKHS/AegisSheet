//! Running a do-file: macro expansion, loops and conditions, prefixes and command dispatch,
//! plus the helpers every command uses (variable lists, `if`/`in` selection, expressions).

use crate::dataset::{Column, Dataset};
use crate::expr::{Constants, Env, Ex, Parser, TimeIndex, Val};
use crate::matrix::{self, Mat};
use crate::program::{self, Returns};
use crate::script::{self, Command, Node};
use crate::{data_cmds, graph_cmds, look_cmds, model, more_cmds, resample, shape_cmds, stat_cmds, Session};
use aegis_core::changes::{ChangeSet, FileAccess, ScriptOutcome};
use aegis_core::value::Value;
use aegis_core::workbook::Workbook;
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_OUTPUT: usize = 400_000;

/// What follows the command that has just run.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Flow {
    Next,
    /// `continue`: the next turn of the loop
    Continue,
    /// `continue, break`
    Break,
    /// `exit`: the end of the program or do-file
    Exit,
}

pub struct Ctx<'a> {
    pub s: &'a mut Session,
    pub wb: Option<&'a Workbook>,
    pub sheet: String,
    pub files: FileAccess,
    pub changes: ChangeSet,
    pub out: String,
    /// the result table of the last command, for `STATA.RUN`
    pub table: Option<Vec<Vec<Value>>>,
    pub quiet: u32,
    /// what the running program returns, and how many programs are running
    pub returns: Returns,
    pub calls: u32,
    flow: Flow,
    /// observations of the current `by` group
    pub group: Option<(usize, usize)>,
    /// observations `by ...: keep` or `drop` removes once every group is done
    pub doomed: Vec<usize>,
    steps: u64,
    max_steps: u64,
    time: Duration,
    started: Instant,
    depth: u32,
}

impl Constants for Session {
    fn stored(&self, class: &str, name: &str) -> Option<Val> {
        match class {
            "r" => self.r.get(name).cloned(),
            "e" => self.e.get(name).cloned(),
            "c" => system_value(self, name),
            _ => None,
        }
    }

    fn coefficient(&self, standard_error: bool, name: &str) -> Option<f64> {
        let est = self.estimate.as_ref()?;
        let i = est.index_of(name)?;
        Some(if standard_error { est.v[i][i].max(0.0).sqrt() } else { est.b[i] })
    }

    fn matrix(&self, name: &str) -> Option<Arc<Mat>> {
        matrix::find(self, name)
    }

    fn matrix_number(&self, text: &str) -> Result<f64, String> {
        matrix::number(self, text)
    }

    fn scalar(&self, name: &str) -> Option<Val> {
        self.scalars.get(name).cloned()
    }
}

/// Commands `by` refuses because they change the observations of the other groups too.
const CHANGES_ROWS: &[&str] = &[
    "sort", "gsort", "collapse", "contract", "reshape", "merge", "append", "expand", "sample", "stack", "xpose", "tsfill", "fillin", "clear", "use", "import",
    "preserve", "restore", "set",
];

/// Full names of the commands with the shortest accepted abbreviation.
const COMMANDS: &[(&str, usize)] = &[
    ("summarize", 2),
    ("tabulate", 2),
    ("tabstat", 7),
    ("generate", 1),
    ("replace", 7),
    ("regress", 3),
    ("list", 1),
    ("describe", 1),
    ("correlate", 3),
    ("pwcorr", 6),
    ("display", 2),
    ("count", 3),
    ("label", 2),
    ("rename", 3),
    ("sort", 4),
    ("gsort", 5),
    ("order", 5),
    ("drop", 4),
    ("keep", 4),
    ("egen", 4),
    ("collapse", 8),
    ("reshape", 7),
    ("merge", 5),
    ("append", 6),
    ("duplicates", 9),
    ("encode", 6),
    ("decode", 6),
    ("destring", 8),
    ("tostring", 8),
    ("recode", 6),
    ("preserve", 8),
    ("restore", 7),
    ("use", 1),
    ("save", 4),
    ("import", 6),
    ("export", 6),
    ("clear", 5),
    ("set", 3),
    ("assert", 6),
    ("format", 4),
    ("local", 3),
    ("global", 2),
    ("scalar", 3),
    ("ttest", 5),
    ("oneway", 6),
    ("ranksum", 7),
    ("kwallis", 7),
    ("signrank", 8),
    ("xtile", 5),
    ("input", 3),
    ("return", 3),
    ("ereturn", 4),
    ("ci", 2),
    ("ivregress", 6),
    ("logit", 5),
    ("logistic", 8),
    ("probit", 6),
    ("poisson", 7),
    ("areg", 4),
    ("xtset", 5),
    ("tsset", 5),
    ("xtreg", 5),
    ("arima", 5),
    ("dfuller", 5),
    ("predict", 4),
    ("test", 4),
    ("lincom", 6),
    ("margins", 7),
    ("estimates", 3),
    ("estat", 5),
    ("histogram", 4),
    ("scatter", 2),
    ("line", 4),
    ("twoway", 2),
    ("graph", 2),
    ("kdensity", 4),
    ("lowess", 6),
    ("tsline", 6),
    ("connected", 9),
    ("levelsof", 7),
    ("isid", 4),
    ("ds", 2),
    ("unab", 4),
    ("misstable", 8),
    ("centile", 7),
    ("xtsum", 5),
    ("table", 5),
    ("winsor2", 7),
    ("winsor", 6),
    ("contract", 8),
    ("cumul", 5),
    ("tempvar", 7),
    ("tempname", 8),
    ("tempfile", 8),
    ("sdtest", 6),
    ("prtest", 6),
    ("swilk", 5),
    ("sktest", 6),
    ("roctab", 6),
    ("hausman", 7),
    ("newey", 5),
    ("lroc", 4),
    ("esttab", 6),
    ("outreg2", 7),
    ("matrix", 3),
    ("program", 2),
    ("args", 4),
    ("syntax", 6),
    ("tokenize", 6),
    ("gettoken", 8),
    ("marksample", 10),
    ("markout", 7),
    ("confirm", 4),
    ("error", 3),
    ("exit", 4),
    ("continue", 8),
    ("macro", 3),
    ("mkmat", 5),
    ("svmat", 5),
    ("postfile", 8),
    ("post", 4),
    ("postclose", 9),
    ("bootstrap", 4),
    ("jackknife", 9),
    ("simulate", 5),
    ("permute", 7),
    ("statsby", 7),
    ("stepwise", 6),
    ("qreg", 4),
    ("bsqreg", 6),
    ("tobit", 5),
    ("nbreg", 5),
    ("glm", 3),
    ("mixed", 5),
    ("sureg", 5),
    ("prais", 5),
    ("rreg", 4),
    ("pca", 3),
    ("expand", 6),
    ("split", 5),
    ("sample", 6),
    ("separate", 5),
    ("stack", 5),
    ("xpose", 5),
    ("tsfill", 6),
    ("fillin", 6),
    ("mvencode", 8),
    ("mvdecode", 8),
    ("codebook", 5),
    ("inspect", 3),
    ("tab1", 4),
    ("tab2", 4),
    ("spearman", 8),
    ("ktau", 4),
    ("anova", 3),
    ("constraint", 4),
    ("cnsreg", 6),
    ("reghdfe", 7),
    ("testparm", 5),
    ("nlcom", 5),
    ("ologit", 4),
    ("oprobit", 4),
    ("mlogit", 4),
];

/// Whether a name already means something, so that no program may take it.
pub fn is_command(name: &str) -> bool {
    const PREFIXES: [&str; 14] =
        ["quietly", "noisily", "capture", "by", "bysort", "if", "else", "foreach", "forvalues", "while", "version", "eststo", "end", "mata"];
    COMMANDS.iter().any(|c| c.0 == name) || PREFIXES.contains(&name)
}

fn full_name(word: &str) -> Option<&'static str> {
    if let Some(c) = COMMANDS.iter().find(|c| c.0 == word) {
        return Some(c.0);
    }
    COMMANDS.iter().find(|(full, min)| script::matches_abbrev(word, full, *min)).map(|c| c.0)
}

/// Splits off the first word of a command line.
fn first_word(text: &str) -> (&str, &str) {
    let text = text.trim_start();
    let end = text.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '#')).unwrap_or(text.len());
    (&text[..end], text[end..].trim_start())
}

/// `1/5`, `1(2)9`, `3 5 7`
pub fn numlist(text: &str) -> Result<Vec<f64>, String> {
    let bad = || format!("invalid numlist: {text}");
    let number = |s: &str| s.trim().parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(bad);
    let mut out = Vec::new();
    for part in script::words(&text.replace(',', " ")) {
        let (from, step, to) = if let Some((a, rest)) = part.split_once('(') {
            let (step, b) = rest.split_once(')').ok_or_else(bad)?;
            (number(a)?, number(step)?, number(b)?)
        } else if let Some((a, b)) = part.split_once('/') {
            (number(a)?, 1.0, number(b)?)
        } else {
            out.push(number(&part)?);
            continue;
        };
        if step == 0.0 {
            return Err(bad());
        }
        let n = ((to - from) / step + 1e-9).floor();
        if n > 100_000.0 {
            return Err("the numlist is too long".into());
        }
        let mut k = 0.0;
        while k <= n {
            out.push(from + step * k);
            k += 1.0;
        }
    }
    Ok(out)
}

/// `c(name)`: what a do-file may ask about the program and the day.
fn system_value(session: &Session, name: &str) -> Option<Val> {
    let text = |s: String| Some(Val::Str(s));
    let number = |x: f64| Some(Val::Num(x));
    match name {
        "current_date" => text(crate::dates::text(crate::functions::today(), "%tddd_Mon_CCYY")?),
        "current_time" => text(crate::dates::text(crate::functions::now(), "%tcHH:MM:SS")?),
        "k" => number(session.data.vars.len() as f64),
        "version" | "stata_version" => number(18.0),
        "level" => number(95.0),
        "epsdouble" => number(f64::EPSILON),
        "epsfloat" => number(f64::from(f32::EPSILON)),
        "maxbyte" => number(100.0),
        "maxint" => number(32_740.0),
        "maxlong" => number(2_147_483_620.0),
        "maxfloat" => number(1.701_411_733_192_644_3e38),
        "maxdouble" => number(8.988_465_674_311_579e307),
        "alpha" => text("a b c d e f g h i j k l m n o p q r s t u v w x y z".into()),
        "ALPHA" => text("A B C D E F G H I J K L M N O P Q R S T U V W X Y Z".into()),
        "Mons" => text("Jan Feb Mar Apr May Jun Jul Aug Sep Oct Nov Dec".into()),
        "Months" => text("January February March April May June July August September October November December".into()),
        "Wdays" => text("Sun Mon Tue Wed Thu Fri Sat".into()),
        "Weekdays" => text("Sunday Monday Tuesday Wednesday Thursday Friday Saturday".into()),
        "os" => text(if cfg!(windows) { "Windows" } else { "Unix" }.into()),
        "dirsep" => text("/".into()),
        "rc" => session.scalars.get("_rc").cloned(),
        _ => None,
    }
}

pub fn macro_number(x: f64) -> String {
    if x.is_nan() {
        crate::dataset::missing_text(x)
    } else if x.fract() == 0.0 && x.abs() < 1e16 {
        format!("{x:.0}")
    } else {
        format!("{x}")
    }
}

impl<'a> Ctx<'a> {
    pub fn new(s: &'a mut Session, wb: Option<&'a Workbook>, sheet: &str, files: FileAccess) -> Ctx<'a> {
        Ctx {
            s,
            wb,
            sheet: sheet.to_string(),
            files,
            changes: ChangeSet::default(),
            out: String::new(),
            table: None,
            quiet: 0,
            returns: Returns::default(),
            calls: 0,
            flow: Flow::Next,
            group: None,
            doomed: Vec::new(),
            steps: 0,
            max_steps: 200_000,
            time: Duration::from_secs(60),
            started: Instant::now(),
            depth: 0,
        }
    }

    pub fn limit(&mut self, max_steps: u64, time: Duration) {
        self.max_steps = max_steps;
        self.time = time;
    }

    pub fn finish(self, error: Option<String>) -> ScriptOutcome {
        ScriptOutcome { output: self.out, changes: self.changes, error }
    }

    pub fn print(&mut self, text: &str) {
        if self.quiet > 0 || self.out.len() >= MAX_OUTPUT {
            return;
        }
        self.out.push_str(text);
        if !text.ends_with('\n') {
            self.out.push('\n');
        }
        if self.out.len() >= MAX_OUTPUT {
            self.out.push_str("... output truncated ...\n");
        }
    }

    /// Counts work and stops runaway loops.
    pub fn step(&mut self) -> Result<(), String> {
        self.steps += 1;
        if self.steps > self.max_steps || self.started.elapsed() > self.time {
            return Err("the program ran too long and was stopped".into());
        }
        Ok(())
    }

    pub fn run_script(&mut self, code: &str) -> Result<(), String> {
        let nodes = script::parse(code)?;
        let result = self.run_nodes(&nodes);
        more_cmds::drop_temporary_since(self, 0);
        result
    }

    pub fn clear_results(&mut self) {
        self.s.r.clear();
        self.s.r_mat.clear();
    }

    /// An `exit` ends the program it stands in, not the one that called it.
    pub fn end_of_program(&mut self) {
        self.flow = Flow::Next;
    }

    pub fn run_nodes(&mut self, nodes: &[Node]) -> Result<(), String> {
        // whether a branch of the `if` before this line has run; an `else` looks at it
        let mut taken: Option<bool> = None;
        for node in nodes {
            self.step()?;
            let (text, body, line) = match node {
                Node::Program { header, body, line } => {
                    program::define(self, header, body).map_err(|e| at_line(*line, header, e))?;
                    taken = None;
                    continue;
                }
                Node::Line { text, line } => (text, None, *line),
                Node::Block { header, body, line } => (header, Some(body), *line),
            };
            let fail = |e: String| at_line(line, text, e);
            let (word, rest) = first_word(text);
            let (conditional, rest) = match (word, taken) {
                ("if", _) => {
                    taken = Some(false);
                    (true, rest)
                }
                ("else", Some(true)) => continue,
                ("else", Some(false)) => match first_word(rest) {
                    ("if", rest) => (true, rest),
                    _ => (false, rest),
                },
                ("else", None) => return Err(fail("else without if".into())),
                _ => {
                    taken = None;
                    match body {
                        Some(body) => self.block(text, body, line)?,
                        None => self.execute(text).map_err(fail)?,
                    }
                    if self.flow != Flow::Next {
                        return Ok(());
                    }
                    continue;
                }
            };
            // a condition stands before the braces, or before the command on the same line
            let (go, command) = match (conditional, body) {
                (true, Some(_)) => (self.condition(rest).map_err(fail)?, String::new()),
                (true, None) => self.leading_condition(rest).map_err(fail)?,
                (false, _) => (true, rest.to_string()),
            };
            if go {
                taken = Some(true);
                match body {
                    Some(body) => self.run_nodes(body)?,
                    None => self.execute(&command).map_err(fail)?,
                }
            }
            if self.flow != Flow::Next {
                return Ok(());
            }
        }
        Ok(())
    }

    /// `exp command`: whether the expression holds, and the command.
    fn leading_condition(&mut self, text: &str) -> Result<(bool, String), String> {
        // macros in the command may belong to a branch that is not taken, but they expand the same
        let text = self.expand(text)?;
        let mut p = Parser::new(&text, &self.s.data, &*self.s)?;
        let ex = p.expr()?;
        let used = p.toks.get(p.pos).map_or(text.len(), |t| t.1);
        let slots = p.slots;
        let mut rng = self.s.rng.clone();
        let truthy = Env::new(&self.s.data, None, &mut rng, slots).eval(&ex)?.truthy()?;
        Ok((truthy, text[used..].to_string()))
    }

    /// Runs the body of a loop once; false when the loop is over.
    fn turn(&mut self, body: &[Node]) -> Result<bool, String> {
        self.step()?;
        self.run_nodes(body)?;
        Ok(match self.flow {
            Flow::Next => true,
            Flow::Continue => {
                self.flow = Flow::Next;
                true
            }
            Flow::Break => {
                self.flow = Flow::Next;
                false
            }
            Flow::Exit => false,
        })
    }

    /// Runs something without output and turns an error into its return code.
    fn captured(&mut self, noisy: bool, f: impl FnOnce(&mut Self) -> Result<(), String>) -> Result<(), String> {
        let (quiet, group) = (self.quiet, self.group);
        self.quiet = if noisy { 0 } else { quiet + 1 };
        let result = f(self);
        self.quiet = quiet;
        self.group = group;
        let code = match result {
            Ok(()) => 0,
            Err(e) => {
                if noisy {
                    self.print(&e);
                }
                program::error_code(&e)
            }
        };
        self.s.scalars.insert("_rc".into(), Val::Num(f64::from(code)));
        // a run that is out of time must not go on
        self.step()
    }

    fn block(&mut self, header: &str, body: &[Node], line: u32) -> Result<(), String> {
        let fail = |e: String| at_line(line, header, e);
        let (word, rest) = first_word(header);
        match word {
            "foreach" => {
                let (name, rest) = first_word(rest);
                let (kind, list) = first_word(rest);
                let items: Vec<String> = match kind {
                    "in" => script::words(&self.expand(list).map_err(fail)?).iter().map(|w| script::unquote(w)).collect(),
                    "of" => {
                        let (what, list) = first_word(list);
                        match what {
                            "local" => script::words(self.s.locals.get(list.trim()).map_or("", String::as_str)).iter().map(|w| script::unquote(w)).collect(),
                            "global" => script::words(self.s.globals.get(list.trim()).map_or("", String::as_str)).iter().map(|w| script::unquote(w)).collect(),
                            "varlist" => {
                                let list = self.expand(list).map_err(fail)?;
                                self.ensure_data().map_err(fail)?;
                                self.varlist(&list).map_err(fail)?.into_iter().map(|i| self.s.data.vars[i].name.clone()).collect()
                            }
                            "numlist" => numlist(&self.expand(list).map_err(fail)?).map_err(fail)?.into_iter().map(macro_number).collect(),
                            "newlist" => script::words(&self.expand(list).map_err(fail)?),
                            other => return Err(fail(format!("foreach of {other} is not supported"))),
                        }
                    }
                    _ => return Err(fail("foreach needs 'in' or 'of'".into())),
                };
                for item in items {
                    self.s.locals.insert(name.to_string(), item);
                    if !self.turn(body)? {
                        break;
                    }
                }
                self.s.locals.remove(name);
                Ok(())
            }
            "forvalues" | "forval" | "forv" => {
                let (name, rest) = first_word(rest);
                let range = rest.trim().strip_prefix('=').ok_or_else(|| fail("forvalues needs name = range".into()))?;
                let values = numlist(self.expand(range).map_err(fail)?.trim()).map_err(fail)?;
                for v in values {
                    self.s.locals.insert(name.to_string(), macro_number(v));
                    if !self.turn(body)? {
                        break;
                    }
                }
                self.s.locals.remove(name);
                Ok(())
            }
            "while" => {
                while self.condition(rest).map_err(fail)? {
                    if !self.turn(body)? {
                        break;
                    }
                }
                Ok(())
            }
            "quietly" | "qui" => {
                self.quiet += 1;
                let r = self.run_nodes(body);
                self.quiet -= 1;
                r
            }
            "noisily" | "noi" => {
                let quiet = std::mem::take(&mut self.quiet);
                let r = self.run_nodes(body);
                self.quiet = quiet;
                r
            }
            "capture" | "cap" => {
                let noisy = matches!(first_word(rest).0, "noisily" | "noi");
                self.captured(noisy, |ctx| ctx.run_nodes(body))
            }
            _ => Err(fail(format!("{word} {{ ... }} is not supported"))),
        }
    }

    fn condition(&mut self, text: &str) -> Result<bool, String> {
        let text = self.expand(text)?;
        self.evaluate(&text)?.truthy()
    }

    // ---- macros -----------------------------------------------------------------------------

    pub fn expand(&mut self, text: &str) -> Result<String, String> {
        let mut s = text.to_string();
        let mut rounds = 0;
        // innermost first: the last ` that does not open a compound quote
        loop {
            let open = s.char_indices().rev().find(|&(i, c)| c == '`' && !s[i + 1..].starts_with('"')).map(|c| c.0);
            let Some(open) = open else { break };
            let Some(close) = s[open + 1..].find('\'').map(|k| open + 1 + k) else { break };
            let name = s[open + 1..close].to_string();
            let value = self.macro_value(&name)?;
            s.replace_range(open..=close, &value);
            rounds += 1;
            if rounds > 500 || s.len() > 100_000 {
                return Err("macro expansion is too long".into());
            }
        }
        if !s.contains('$') {
            return Ok(s);
        }
        let mut out = String::new();
        let chars: Vec<char> = s.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] != '$' {
                out.push(chars[i]);
                i += 1;
                continue;
            }
            let braced = chars.get(i + 1) == Some(&'{');
            let mut j = i + if braced { 2 } else { 1 };
            let mut name = String::new();
            while chars.get(j).is_some_and(|c| c.is_alphanumeric() || *c == '_') {
                name.push(chars[j]);
                j += 1;
            }
            if name.is_empty() {
                out.push('$');
                i += 1;
                continue;
            }
            if braced && chars.get(j) == Some(&'}') {
                j += 1;
            }
            out.push_str(self.s.globals.get(&name).map_or("", String::as_str));
            i = j;
            if out.len() > 100_000 {
                return Err("macro expansion is too long".into());
            }
        }
        Ok(out)
    }

    fn macro_value(&mut self, name: &str) -> Result<String, String> {
        let name = name.trim();
        if let Some(expression) = name.strip_prefix('=') {
            return Ok(match self.evaluate(expression)? {
                Val::Num(x) => macro_number(x),
                Val::Str(s) => s,
            });
        }
        if let Some(function) = name.strip_prefix(':') {
            return program::macro_function(self, function);
        }
        for (prefix, delta) in [("++", 1.0), ("--", -1.0)] {
            if let Some(inner) = name.strip_prefix(prefix) {
                let v: f64 = self.s.locals.get(inner).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                let next = macro_number(v + delta);
                self.s.locals.insert(inner.to_string(), next.clone());
                return Ok(next);
            }
        }
        if name.starts_with("r(") || name.starts_with("e(") || name.starts_with("c(") || name.starts_with("_b[") || name.starts_with("_se[") {
            return Ok(match self.evaluate(name)? {
                Val::Num(x) => macro_number(x),
                Val::Str(s) => s,
            });
        }
        Ok(self.s.locals.get(name).cloned().unwrap_or_default())
    }

    // ---- commands ---------------------------------------------------------------------------

    pub fn execute(&mut self, line: &str) -> Result<(), String> {
        self.depth += 1;
        if self.depth > 20 {
            return Err("prefixes are nested too deeply".into());
        }
        let r = self.execute_inner(line);
        self.depth -= 1;
        r
    }

    fn execute_inner(&mut self, line: &str) -> Result<(), String> {
        let line = line.trim();
        // `local` keeps its value text unexpanded only for the name
        let line = self.expand(line)?;
        let line = line.trim();
        if line.is_empty() {
            return Ok(());
        }
        let (word, rest) = first_word(line);
        if matches!(word, "input" | "inp") {
            self.table = None;
            return data_cmds::input(self, rest);
        }
        match word {
            "quietly" | "qui" | "quiet" => {
                self.quiet += 1;
                let r = self.execute(after_colon(rest));
                self.quiet -= 1;
                return r;
            }
            "noisily" | "noi" => {
                let quiet = std::mem::take(&mut self.quiet);
                let r = self.execute(after_colon(rest));
                self.quiet = quiet;
                return r;
            }
            "capture" | "cap" => {
                let rest = after_colon(rest).to_string();
                let noisy = matches!(first_word(&rest).0, "noisily" | "noi");
                return self.captured(noisy, |ctx| ctx.execute(&rest));
            }
            "version" => return Ok(()),
            "by" | "bysort" | "bys" => return self.by(rest, word != "by"),
            "eststo" => return model::eststo(self, rest),
            "if" => {
                let (go, command) = self.leading_condition(rest)?;
                return if go { self.execute(&command) } else { Ok(()) };
            }
            "mata" => return Err("Mata is not supported; matrix and program cover the common uses".into()),
            _ => {}
        }
        // `help`-like words that only affect the screen
        if matches!(word, "set") && matches!(first_word(rest).0, "more" | "linesize" | "scheme" | "varabbrev" | "type") {
            return Ok(());
        }
        if let Some(program) = self.s.programs.get(word).cloned() {
            return program::call(self, &program, rest);
        }
        let name = full_name(word).ok_or_else(|| format!("command {word} is not supported"))?;
        match name {
            "display" => return self.display(rest),
            "matrix" => return matrix::matrix(self, rest),
            "program" => return program::manage(self, rest),
            "args" => return program::args(self, rest),
            "syntax" => return program::syntax(self, rest),
            "tokenize" => return program::tokenize(self, rest),
            "gettoken" => return program::gettoken(self, rest),
            "marksample" => return program::marksample(self, rest),
            "markout" => return program::markout(self, rest),
            "confirm" => return program::confirm(self, rest),
            "error" => {
                let code = self.evaluate(rest)?.num()?;
                return if code == 0.0 { Ok(()) } else { Err(program::error_text(code as i32)) };
            }
            "exit" => {
                let code = rest.split(',').next().unwrap_or("").trim();
                let code = if code.is_empty() { 0.0 } else { self.evaluate(code)?.num()? };
                if code != 0.0 {
                    return Err(program::error_text(code as i32));
                }
                self.flow = Flow::Exit;
                return Ok(());
            }
            "continue" => {
                self.flow = if rest.trim_start_matches(',').trim() == "break" { Flow::Break } else { Flow::Continue };
                return Ok(());
            }
            "macro" => return self.manage_macros(rest),
            "constraint" => return model::constraint(self, rest),
            "post" => return more_cmds::post(self, rest),
            "bootstrap" | "jackknife" | "simulate" | "permute" | "statsby" => return resample::prefix(self, name, rest),
            "stepwise" => return model::stepwise(self, rest),
            "mixed" => {
                self.ensure_data()?;
                return model::mixed(self, rest);
            }
            // graphs drawn over each other are cut at || and brackets first
            "scatter" | "line" | "connected" | "tsline" | "twoway" | "graph" => {
                let loaded = self.ensure_data();
                // these draw without any data
                if !["function", "scatteri"].iter().any(|k| rest.contains(k)) {
                    loaded?;
                }
                return if name == "graph" { graph_cmds::graph(self, rest) } else { graph_cmds::twoway(self, name, rest) };
            }
            "local" | "global" => return self.define_macro(name == "global", rest),
            "scalar" => return self.define_scalar(rest),
            "return" | "ereturn" if rest.trim() == "list" => return self.return_list(name == "ereturn"),
            "return" | "ereturn" => return program::give_back(self, name == "ereturn", rest),
            _ => {}
        }
        let command = script::command(name, rest)?;
        self.dispatch(&command)
    }

    fn dispatch(&mut self, c: &Command) -> Result<(), String> {
        // commands that work without any data loaded
        let needs_data =
            !matches!(
                c.name.as_str(),
                "use" | "import" | "clear" | "set" | "preserve" | "restore" | "estimates" | "assert" | "test" | "testparm" | "lincom" | "nlcom" | "ci"
            ) && !matches!(c.name.as_str(), "tempvar" | "tempname" | "tempfile" | "hausman" | "esttab" | "outreg2" | "svmat" | "postfile" | "postclose");
        if needs_data {
            self.ensure_data()?;
        }
        self.s_clear_table(&c.name);
        // `regress y x, vce(bootstrap, reps(200))` is the prefix written as an option
        if let Some(text) = c.option("vce", 3).filter(|t| t.starts_with("boot") || t.starts_with("jack")) {
            return resample::variance_option(self, c, text);
        }
        match c.name.as_str() {
            "use" => data_cmds::use_data(self, c),
            "import" => data_cmds::import(self, c),
            "export" => data_cmds::export(self, c),
            "save" => data_cmds::save(self, c),
            "clear" => data_cmds::clear(self, c),
            "set" => data_cmds::set(self, c),
            "preserve" => data_cmds::preserve(self),
            "restore" => data_cmds::restore(self),
            "describe" => data_cmds::describe(self, c),
            "list" => data_cmds::list(self, c),
            "count" => data_cmds::count(self, c),
            "assert" => data_cmds::assert(self, c),
            "generate" => data_cmds::generate(self, c),
            "replace" => data_cmds::replace(self, c),
            "egen" => data_cmds::egen(self, c),
            "drop" => data_cmds::drop_keep(self, c, false),
            "keep" => data_cmds::drop_keep(self, c, true),
            "rename" => data_cmds::rename(self, c),
            "sort" => data_cmds::sort(self, c),
            "gsort" => data_cmds::gsort(self, c),
            "order" => data_cmds::order(self, c),
            "label" => data_cmds::label(self, c),
            "format" => data_cmds::format(self, c),
            "encode" => data_cmds::encode(self, c),
            "decode" => data_cmds::decode(self, c),
            "destring" => data_cmds::destring(self, c),
            "tostring" => data_cmds::tostring(self, c),
            "recode" => data_cmds::recode(self, c),
            "collapse" => data_cmds::collapse(self, c),
            "reshape" => data_cmds::reshape(self, c),
            "merge" => data_cmds::merge(self, c),
            "append" => data_cmds::append(self, c),
            "duplicates" => data_cmds::duplicates(self, c),
            "summarize" => stat_cmds::summarize(self, c),
            "tabulate" => stat_cmds::tabulate(self, c),
            "tabstat" => stat_cmds::tabstat(self, c),
            "correlate" => stat_cmds::correlate(self, c),
            "pwcorr" => stat_cmds::pwcorr(self, c),
            "ttest" => stat_cmds::ttest(self, c),
            "oneway" => stat_cmds::oneway(self, c),
            "ranksum" => stat_cmds::ranksum(self, c),
            "kwallis" => stat_cmds::kwallis(self, c),
            "signrank" => stat_cmds::signrank(self, c),
            "xtile" => data_cmds::xtile(self, c),
            "ci" => stat_cmds::ci(self, c),
            "dfuller" => stat_cmds::dfuller(self, c),
            "xtset" => model::xtset(self, c),
            "tsset" => model::tsset(self, c),
            "regress" => model::regress(self, c),
            "ivregress" => model::ivregress(self, c),
            "logit" | "logistic" | "probit" | "poisson" => model::maximum_likelihood(self, c),
            "areg" => model::areg(self, c),
            "xtreg" => model::xtreg(self, c),
            "arima" => model::arima(self, c),
            "predict" => model::predict(self, c),
            "test" => model::test(self, c),
            "lincom" => model::lincom(self, c),
            "margins" => model::margins(self, c),
            "estimates" => model::estimates(self, c),
            "estat" => model::estat(self, c),
            "histogram" => graph_cmds::histogram(self, c),
            "kdensity" => graph_cmds::kdensity(self, c),
            "lowess" => graph_cmds::lowess(self, c),
            "levelsof" => more_cmds::levelsof(self, c),
            "isid" => more_cmds::isid(self, c),
            "ds" => more_cmds::ds(self, c),
            "unab" => more_cmds::unab(self, c),
            "misstable" => more_cmds::misstable(self, c),
            "centile" => more_cmds::centile(self, c),
            "xtsum" => more_cmds::xtsum(self, c),
            "table" => more_cmds::table(self, c),
            "winsor2" => more_cmds::winsor2(self, c),
            "winsor" => more_cmds::winsor(self, c),
            "contract" => more_cmds::contract(self, c),
            "cumul" => more_cmds::cumul(self, c),
            "tempvar" | "tempname" | "tempfile" => more_cmds::temporary(self, c),
            "sdtest" => more_cmds::sdtest(self, c),
            "prtest" => more_cmds::prtest(self, c),
            "swilk" => more_cmds::swilk(self, c),
            "sktest" => more_cmds::sktest(self, c),
            "roctab" => more_cmds::roctab(self, c),
            "hausman" => model::hausman(self, c),
            "newey" => model::newey(self, c),
            "lroc" => model::lroc(self, c),
            "esttab" => model::esttab(self, c),
            "outreg2" => model::outreg2(self, c),
            "mkmat" => matrix::mkmat(self, c),
            "svmat" => matrix::svmat(self, c),
            "postfile" => more_cmds::postfile(self, c),
            "postclose" => more_cmds::postclose(self, c),
            "qreg" | "bsqreg" => model::qreg(self, c),
            "tobit" => model::tobit(self, c),
            "nbreg" => model::nbreg(self, c),
            "glm" => model::glm(self, c),
            "sureg" => model::sureg(self, c),
            "prais" => model::prais(self, c),
            "rreg" => model::rreg(self, c),
            "pca" => model::pca(self, c),
            "expand" => shape_cmds::expand(self, c),
            "split" => shape_cmds::split(self, c),
            "sample" => shape_cmds::sample(self, c),
            "separate" => shape_cmds::separate(self, c),
            "stack" => shape_cmds::stack(self, c),
            "xpose" => shape_cmds::xpose(self, c),
            "tsfill" => shape_cmds::tsfill(self, c),
            "fillin" => shape_cmds::fillin(self, c),
            "mvencode" => shape_cmds::mvencode(self, c),
            "mvdecode" => shape_cmds::mvdecode(self, c),
            "codebook" => look_cmds::codebook(self, c),
            "inspect" => look_cmds::inspect(self, c),
            "tab1" | "tab2" => look_cmds::tables(self, c),
            "spearman" => look_cmds::spearman(self, c),
            "ktau" => look_cmds::ktau(self, c),
            "anova" => model::anova(self, c),
            "cnsreg" => model::cnsreg(self, c),
            "reghdfe" => model::reghdfe(self, c),
            "testparm" => model::testparm(self, c),
            "nlcom" => model::nlcom(self, c),
            "ologit" | "oprobit" => model::ordered(self, c),
            "mlogit" => model::multinomial(self, c),
            other => Err(format!("command {other} is not supported")),
        }
    }

    /// A new command with results replaces the table `STATA.RUN` would return.
    fn s_clear_table(&mut self, name: &str) {
        if !matches!(name, "set" | "xtset" | "tsset" | "preserve" | "restore" | "estimates" | "label" | "format" | "save" | "tempvar" | "tempname" | "tempfile")
        {
            self.table = None;
        }
    }

    fn by(&mut self, rest: &str, sort: bool) -> Result<(), String> {
        self.ensure_data()?;
        let (list, command) = rest.split_once(':').ok_or("by needs a colon: by varlist: command")?;
        let (group_list, extra) = match list.split_once('(') {
            Some((a, b)) => (a, b.trim().trim_end_matches(')')),
            None => (list, ""),
        };
        // `bysort g, sort:` and `by g, sort:`
        let (group_list, options) = group_list.split_once(',').map_or((group_list, ""), |(a, b)| (a, b));
        let keys = self.varlist(group_list)?;
        let more = if extra.is_empty() { Vec::new() } else { self.varlist(extra)? };
        if sort || options.trim().starts_with("sort") {
            let all: Vec<(usize, bool)> = keys.iter().chain(&more).map(|&k| (k, false)).collect();
            data_cmds::sort_by(&mut self.s.data, &all);
        }
        let groups = runs(&self.s.data, &keys);
        if !sort && !options.trim().starts_with("sort") {
            // `by` requires sorted data: each key combination must be one contiguous run
            let mut seen = std::collections::HashSet::new();
            for &(start, _) in &groups {
                if !seen.insert(key_of(&self.s.data, &keys, start)) {
                    return Err("not sorted: use bysort".into());
                }
            }
        }
        let (word, _) = first_word(command);
        let name = full_name(word).unwrap_or(word);
        let silent = matches!(name, "generate" | "replace" | "egen");
        let mut collected: Vec<Vec<Value>> = Vec::new();
        if silent {
            // these evaluate all groups themselves, in one pass
            let command = self.expand(command.trim())?;
            let (_, rest) = first_word(&command);
            let c = script::command(name, rest)?;
            return data_cmds::generate_by(self, &c, name, &groups);
        }
        // commands that change which observations there are have no meaning for one group
        if CHANGES_ROWS.contains(&name) {
            return Err(format!("{name} may not be combined with by"));
        }
        let before = self.s.data.n;
        self.doomed.clear();
        for (start, len) in groups {
            self.step()?;
            let header: Vec<String> = keys.iter().map(|&k| format!("{} = {}", self.s.data.vars[k].name, self.s.data.display(k, start))).collect();
            self.print(&format!("\n-> {}", header.join(", ")));
            self.group = Some((start, len));
            let result = self.execute(command);
            self.group = None;
            if let Err(e) = result {
                self.doomed.clear();
                return Err(e);
            }
            if self.s.data.n != before {
                return Err(format!("{name} changed the observations and may not be combined with by"));
            }
            if let Some(t) = self.table.take() {
                collected.push(vec![Value::text(header.join(", "))]);
                collected.extend(t);
            }
        }
        self.table = (!collected.is_empty()).then_some(collected);
        if !self.doomed.is_empty() {
            let doomed: std::collections::HashSet<usize> = self.doomed.drain(..).collect();
            let rows: Vec<usize> = (0..self.s.data.n).filter(|i| !doomed.contains(i)).collect();
            self.s.data.take_rows(&rows);
            self.print(&format!("({} observations deleted)", doomed.len()));
        }
        Ok(())
    }

    pub fn display(&mut self, text: &str) -> Result<(), String> {
        let mut out = String::new();
        let mut goes_on = false;
        let mut format: Option<String> = None;
        let mut rest = text.trim();
        let mut values = Vec::new();
        while !rest.is_empty() {
            if let Some(r) = rest.strip_prefix("as ").or_else(|| rest.strip_prefix("in ")) {
                // colour names mean nothing here
                rest = first_word(r).1;
                continue;
            }
            if rest.starts_with("_n") && !rest[2..].starts_with(|c: char| c == '(' || c.is_alphanumeric()) {
                out.push('\n');
                rest = rest[2..].trim_start();
                continue;
            }
            if let Some(r) = rest.strip_prefix("_newline") {
                out.push('\n');
                rest = r.trim_start();
                continue;
            }
            if let ("_c" | "_cont" | "_continue", r) = first_word(rest) {
                goes_on = true;
                rest = r;
                continue;
            }
            if let Some((n, r)) = rest.strip_prefix("_dup(").and_then(|r| r.split_once(')')) {
                // repeats the text that follows
                let n = self.evaluate(n)?.num()?.clamp(0.0, 1000.0) as usize;
                let toks = crate::expr::tokenize(r)?;
                let Some(crate::expr::Tok::Str(s)) = toks.first().map(|t| &t.0) else { return Err("_dup(#) needs a text after it".into()) };
                out.push_str(&s.repeat(n));
                rest = r[toks.get(1).map_or(r.len(), |t| t.1)..].trim_start();
                continue;
            }
            if let Some(r) = rest.strip_prefix("_col(").or_else(|| rest.strip_prefix("_skip(")) {
                let (n, after) = r.split_once(')').ok_or("display: missing )")?;
                let n: usize = n.trim().parse().map_err(|_| "display: bad column")?;
                let current = out.len() - out.rfind('\n').map_or(0, |i| i + 1);
                let pad = if rest.starts_with("_col") { n.saturating_sub(current + 1) } else { n };
                out.push_str(&" ".repeat(pad.min(500)));
                rest = after.trim_start();
                continue;
            }
            if rest.starts_with('%') {
                let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                format = Some(rest[..end].to_string());
                rest = rest[end..].trim_start();
                continue;
            }
            if let Some(r) = rest.strip_prefix(',') {
                out.push(' ');
                rest = r.trim_start();
                continue;
            }
            if rest.starts_with('"') || rest.starts_with("`\"") {
                let toks = crate::expr::tokenize(rest)?;
                let used = toks.get(1).map_or(rest.len(), |t| t.1);
                // a lone literal; `"a" + "b"` is an expression
                if !matches!(toks.get(1).map(|t| &t.0), Some(crate::expr::Tok::Op(_))) {
                    let text = plain(&script::unquote(rest[..used].trim_end()));
                    out.push_str(&crate::table::filled(&text, format.take().as_deref().unwrap_or("")));
                    rest = rest[used..].trim_start();
                    continue;
                }
            }
            let mut p = Parser::new(rest, &self.s.data, &*self.s)?;
            let ex = p.expr()?;
            let used = p.toks.get(p.pos).map_or(rest.len(), |t| t.1);
            let slots = p.slots;
            let mut rng = self.s.rng.clone();
            let value = Env::new(&self.s.data, None, &mut rng, slots).eval(&ex)?;
            self.s.rng = rng;
            match &value {
                Val::Str(s) => out.push_str(&crate::table::filled(s, format.take().as_deref().unwrap_or(""))),
                Val::Num(x) => {
                    let format = format.take().unwrap_or_default();
                    out.push_str(&crate::table::filled(&crate::table::format_number(*x, &format), &format));
                }
            }
            values.push(match value {
                Val::Str(s) => Value::text(s),
                Val::Num(x) => crate::dataset::number_value(x),
            });
            rest = rest[used..].trim_start();
        }
        if goes_on {
            if self.quiet == 0 && self.out.len() < MAX_OUTPUT {
                self.out.push_str(&out);
            }
        } else {
            self.print(&format!("{out}\n"));
        }
        self.table = Some(vec![if values.len() == 1 { values } else { vec![Value::text(out)] }]);
        Ok(())
    }

    fn define_macro(&mut self, global: bool, text: &str) -> Result<(), String> {
        let (mut name, rest) = first_word(text);
        let mut rest = rest.to_string();
        let mut step = None;
        if name.is_empty() {
            // `local ++i`
            let t = text.trim();
            for (prefix, delta) in [("++", 1.0), ("--", -1.0)] {
                if let Some(n) = t.strip_prefix(prefix) {
                    name = n.trim();
                    step = Some(delta);
                }
            }
            if name.is_empty() {
                return Err("a macro name is missing".into());
            }
        }
        let value = if let Some(delta) = step {
            let current: f64 = self.s.locals.get(name).and_then(|v| v.parse().ok()).unwrap_or(0.0);
            macro_number(current + delta)
        } else if let Some(expression) = rest.strip_prefix('=') {
            match self.evaluate(expression)? {
                Val::Num(x) => macro_number(x),
                Val::Str(s) => s,
            }
        } else if let Some(function) = rest.strip_prefix(':') {
            let function = function.trim().to_string();
            self.macro_value(&format!(":{function}"))?
        } else {
            if rest.starts_with('"') && rest.ends_with('"') && rest.len() >= 2 && !rest[1..rest.len() - 1].contains('"') || rest.starts_with("`\"") {
                rest = script::unquote(&rest);
            }
            rest
        };
        let map = if global { &mut self.s.globals } else { &mut self.s.locals };
        if map.len() > 5_000 || value.len() > 100_000 {
            return Err("too many or too long macros".into());
        }
        map.insert(name.to_string(), value);
        Ok(())
    }

    /// `return list`, `ereturn list`: the stored results.
    fn return_list(&mut self, estimation: bool) -> Result<(), String> {
        let class = if estimation { "e" } else { "r" };
        let stored = if estimation { &self.s.e } else { &self.s.r };
        let mut names: Vec<(String, Val)> = stored.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
        names.sort_by(|a, b| a.0.cmp(&b.0));
        let mut table = Vec::new();
        let mut numbers = String::new();
        let mut texts = String::new();
        for (name, value) in names {
            let shown = format!("{class}({name})");
            match value {
                Val::Num(x) => {
                    numbers.push_str(&format!("{shown:>20} = {}\n", macro_number(x)));
                    table.push(vec![Value::text(shown), crate::dataset::number_value(x)]);
                }
                Val::Str(s) => {
                    texts.push_str(&format!("{shown:>20} : \"{s}\"\n"));
                    table.push(vec![Value::text(shown), Value::text(s)]);
                }
            }
        }
        if !numbers.is_empty() {
            self.print(&format!("\nscalars:\n{numbers}"));
        }
        if !texts.is_empty() {
            self.print(&format!("\nmacros:\n{texts}"));
        }
        let mut names: Vec<String> = if estimation { self.s.e_mat.keys().cloned().collect() } else { self.s.r_mat.keys().cloned().collect() };
        if estimation && self.s.estimate.is_some() {
            names.extend(["b".to_string(), "V".to_string()]);
        }
        let mut matrices = String::new();
        for name in names {
            if let Some(m) = matrix::find(self.s, &format!("{class}({name})")) {
                matrices.push_str(&format!("{:>20} : {} x {}\n", format!("{class}({name})"), m.rows, m.cols));
            }
        }
        if !matrices.is_empty() {
            self.print(&format!("\nmatrices:\n{matrices}"));
        }
        self.table = Some(table);
        Ok(())
    }

    /// `macro drop a b`, `macro shift`, `macro dir`
    fn manage_macros(&mut self, rest: &str) -> Result<(), String> {
        let (word, rest) = first_word(rest);
        match word {
            "drop" => {
                for name in rest.split_whitespace() {
                    if name == "_all" {
                        self.s.globals.clear();
                    } else if let Some(local) = name.strip_prefix('_') {
                        self.s.locals.remove(local);
                    } else {
                        self.s.globals.remove(name);
                    }
                }
                Ok(())
            }
            "shift" => {
                // `2' becomes `1', and so on
                let by: usize = if rest.is_empty() { 1 } else { rest.parse().map_err(|_| "macro shift #")? };
                let words: Vec<String> = (1..).map_while(|i| self.s.locals.remove(&i.to_string())).collect();
                let left: Vec<String> = words.into_iter().skip(by).collect();
                self.s.locals.insert("*".into(), left.join(" "));
                for (i, w) in left.into_iter().enumerate() {
                    self.s.locals.insert((i + 1).to_string(), w);
                }
                Ok(())
            }
            "dir" | "list" => {
                let mut lines: Vec<String> = self.s.globals.iter().map(|(k, v)| format!("{k}: {v}")).collect();
                lines.extend(self.s.locals.iter().map(|(k, v)| format!("_{k}: {v}")));
                lines.sort();
                self.print(&lines.join("\n"));
                Ok(())
            }
            _ => Err("macro drop|shift|dir".into()),
        }
    }

    fn define_scalar(&mut self, text: &str) -> Result<(), String> {
        let text = text.trim();
        let (word, rest) = first_word(text);
        if matches!(word, "drop" | "list" | "dir") && !rest.starts_with('=') {
            let names: Vec<String> = match rest {
                "" | "_all" => self.s.scalars.keys().filter(|k| *k != "_rc").cloned().collect(),
                list => list.split_whitespace().map(String::from).collect(),
            };
            let mut lines = Vec::new();
            for name in &names {
                let value = if word == "drop" { self.s.scalars.remove(name) } else { self.s.scalars.get(name).cloned() };
                let shown = match value.ok_or_else(|| format!("scalar {name} not found"))? {
                    Val::Num(x) => crate::table::general(x, 10),
                    Val::Str(s) => s,
                };
                lines.push(format!("{name:>12} = {shown}"));
            }
            if word != "drop" {
                self.print(&lines.join("\n"));
            }
            return Ok(());
        }
        let text = text.strip_prefix("define ").unwrap_or(text);
        let (name, expression) = text.split_once('=').ok_or("scalar name = expression")?;
        let value = self.evaluate(expression.trim())?;
        crate::dataset::valid_name(name.trim())?;
        self.s.scalars.insert(name.trim().to_string(), value);
        Ok(())
    }

    // ---- shared helpers ---------------------------------------------------------------------

    /// Reads the current sheet when nothing has been loaded yet.
    pub fn ensure_data(&mut self) -> Result<(), String> {
        if !self.s.data.is_empty() {
            return Ok(());
        }
        let sheet = self.sheet.clone();
        if self.wb.and_then(|w| w.sheet(&sheet)).is_none_or(|s| s.used_size().0 == 0) {
            return Err("no data in memory: load it with 'use SheetName' or 'use file.dta'".into());
        }
        data_cmds::load_sheet(self, &sheet, None)
    }

    /// A scalar expression, evaluated on the first observation.
    pub fn evaluate(&mut self, text: &str) -> Result<Val, String> {
        let mut p = Parser::new(text.trim(), &self.s.data, &*self.s)?;
        let ex = p.expr()?;
        if !p.done() {
            return Err(format!("invalid expression: {}", text.trim()));
        }
        let slots = p.slots;
        let mut rng = self.s.rng.clone();
        let value = Env::new(&self.s.data, None, &mut rng, slots).eval(&ex);
        self.s.rng = rng;
        value
    }

    /// Parses an expression against the data; returns it with its number of running sums.
    pub fn compile(&self, text: &str) -> Result<(Ex, usize), String> {
        let mut p = Parser::new(text.trim(), &self.s.data, &*self.s)?;
        let ex = p.expr()?;
        if !p.done() {
            return Err(format!("invalid expression: {}", text.trim()));
        }
        Ok((ex, p.slots))
    }

    /// Observation neighbours for time-series operators, when `tsset`/`xtset` was given.
    pub fn time_index(&self) -> Result<Option<TimeIndex>, String> {
        let Some(time) = &self.s.time else { return Ok(None) };
        let time = self.s.data.index_of(time)?;
        let panel = match &self.s.panel {
            Some(p) => Some(self.s.data.index_of(p)?),
            None => None,
        };
        TimeIndex::new(&self.s.data, panel, time, self.s.delta).map(Some)
    }

    /// The observations a command applies to: the current `by` group, `in` and `if`.
    pub fn selection(&mut self, c: &Command) -> Result<Vec<usize>, String> {
        let n = self.s.data.n;
        let (start, len) = self.group.unwrap_or((0, n));
        let (mut lo, mut hi) = (start, start + len);
        if let Some(range) = &c.range {
            let (a, b) = range.split_once('/').unwrap_or((range.as_str(), range.as_str()));
            let bound = |s: &str| -> Result<usize, String> {
                let k: i64 = match s.trim() {
                    "f" | "F" => 1,
                    "l" | "L" => n as i64,
                    v => v.parse().map_err(|_| format!("invalid range: {range}"))?,
                };
                let k = if k < 0 { n as i64 + k + 1 } else { k };
                if k < 1 || k > n as i64 {
                    return Err(format!("observation numbers out of range: {range}"));
                }
                Ok(k as usize)
            };
            lo = lo.max(bound(a)? - 1);
            hi = hi.min(bound(b)?);
        }
        let Some(condition) = &c.condition else { return Ok((lo..hi.max(lo)).collect()) };
        let (ex, slots) = self.compile(condition)?;
        let time = self.time_index()?;
        let mut rng = self.s.rng.clone();
        let mut out = Vec::new();
        {
            let mut env = Env::new(&self.s.data, time.as_ref(), &mut rng, slots);
            env.set_group(start, len);
            for i in lo..hi {
                env.row = i;
                if env.eval(&ex)?.truthy()? {
                    out.push(i);
                }
            }
        }
        self.s.rng = rng;
        Ok(out)
    }

    /// Expands a variable list: names, abbreviations, `x*`, `x?`, `a-c`, `_all`.
    pub fn varlist(&self, text: &str) -> Result<Vec<usize>, String> {
        varlist(&self.s.data, text)
    }

    /// The listed variables, or all of them when the list is empty.
    pub fn varlist_or_all(&self, text: &str) -> Result<Vec<usize>, String> {
        if text.trim().is_empty() {
            Ok((0..self.s.data.vars.len()).collect())
        } else {
            self.varlist(text)
        }
    }

    /// Numeric variables of a list; with an empty list, every numeric variable.
    pub fn numeric_list(&self, text: &str) -> Result<Vec<usize>, String> {
        let list = self.varlist_or_all(text)?;
        if text.trim().is_empty() {
            return Ok(list.into_iter().filter(|&i| !self.s.data.vars[i].data.is_string()).collect());
        }
        for &i in &list {
            self.s.data.vars[i].numbers()?;
        }
        Ok(list)
    }

    pub fn column(&self, i: usize) -> &Column {
        &self.s.data.vars[i].data
    }
}

/// What stands after the colon of `quietly: command`, or the command itself.
fn after_colon(text: &str) -> &str {
    text.trim_start().strip_prefix(':').map_or(text, str::trim_start)
}

/// Text without the marks of Stata's results window: `{txt}`, `{bf:x}`, `{hline 20}`, `{col 5}`.
fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let Some(close) = rest[open..].find('}').map(|i| open + i) else {
            rest = &rest[open..];
            break;
        };
        let inside = &rest[open + 1..close];
        let (word, argument) = inside.split_once([' ', ':']).unwrap_or((inside, ""));
        let count = |otherwise: usize| argument.trim().parse::<usize>().unwrap_or(otherwise).min(500);
        match word {
            "hline" => out.push_str(&"-".repeat(count(78))),
            "space" => out.push_str(&" ".repeat(count(1))),
            "col" => {
                let at = out.chars().count() - out.rfind('\n').map_or(0, |i| out[..=i].chars().count());
                out.push_str(&" ".repeat(count(1).saturating_sub(at + 1)));
            }
            "c" => out.push(match argument.trim() {
                "|" => '|',
                "-" => '-',
                _ => '+',
            }),
            "ralign" | "lalign" | "center" => out.push_str(argument.split_once(':').map_or(argument, |x| x.1)),
            "txt" | "text" | "res" | "result" | "err" | "error" | "inp" | "input" | "bf" | "it" | "sf" | "ul" | "cmd" | "p_end" | "smcl" | "com" | "hi"
            | "hilite" | "opt" | "ulon" | "reset" | "browse" | "p" | "pstd" | "phang" => out.push_str(argument),
            // not one of them: ordinary text in braces
            _ => out.push_str(&rest[open..=close]),
        }
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}

fn at_line(line: u32, text: &str, e: String) -> String {
    if e.starts_with("line ") {
        e
    } else {
        let mut shown: String = text.chars().take(60).collect();
        if shown.len() < text.len() {
            shown.push_str("...");
        }
        format!("line {line} ({shown}): {e}")
    }
}

pub fn varlist(data: &Dataset, text: &str) -> Result<Vec<usize>, String> {
    let mut out = Vec::new();
    for word in text.split_whitespace() {
        if word == "_all" || word == "*" {
            out.extend(0..data.vars.len());
        } else if word.contains(['*', '?']) {
            let hits: Vec<usize> = (0..data.vars.len()).filter(|&i| wildcard(word, &data.vars[i].name)).collect();
            if hits.is_empty() {
                return Err(format!("no variables match {word}"));
            }
            out.extend(hits);
        } else if let Some((a, b)) = word.split_once('-') {
            let (i, j) = (data.index_of(a)?, data.index_of(b)?);
            if i > j {
                return Err(format!("{word}: {a} comes after {b}"));
            }
            out.extend(i..=j);
        } else {
            out.push(data.index_of(word)?);
        }
    }
    Ok(out)
}

pub fn wildcard(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let n: Vec<char> = name.chars().collect();
    // matching positions of the pattern after each character of the name
    let mut at = vec![false; p.len() + 1];
    at[0] = true;
    let star = |at: &mut Vec<bool>| {
        for i in 0..p.len() {
            if at[i] && p[i] == '*' {
                at[i + 1] = true;
            }
        }
    };
    star(&mut at);
    for c in n {
        let mut next = vec![false; p.len() + 1];
        for i in 0..p.len() {
            if at[i] {
                if p[i] == '*' {
                    next[i] = true;
                } else if p[i] == '?' || p[i] == c {
                    next[i + 1] = true;
                }
            }
        }
        star(&mut next);
        at = next;
    }
    at[p.len()]
}

/// A hashable key of the values of `vars` at one observation.
pub fn key_of(data: &Dataset, vars: &[usize], row: usize) -> String {
    let mut key = String::new();
    for &v in vars {
        match &data.vars[v].data {
            Column::Num(x) => key.push_str(&format!(
                "{:016x};",
                if x[row].is_nan() { crate::dataset::missing(crate::dataset::missing_letter(x[row])) } else { x[row] + 0.0 }.to_bits()
            )),
            Column::Str(s) => key.push_str(&format!("{}:{};", s[row].len(), s[row])),
        }
    }
    key
}

/// Contiguous runs of equal keys: (start, length).
pub fn runs(data: &Dataset, keys: &[usize]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0;
    for i in 1..=data.n {
        if i == data.n || keys.iter().any(|&k| data.vars[k].data.compare(i - 1, i) != std::cmp::Ordering::Equal) {
            out.push((start, i - start));
            start = i;
        }
    }
    out
}

/// Distinct key combinations of `rows`, sorted, each with its member rows.
pub fn groups(data: &Dataset, vars: &[usize], rows: &[usize]) -> Vec<Vec<usize>> {
    let mut order = rows.to_vec();
    order.sort_by(|&a, &b| vars.iter().map(|&v| data.vars[v].data.compare(a, b)).find(|o| o.is_ne()).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<Vec<usize>> = Vec::new();
    for i in order {
        match out.last_mut() {
            Some(g) if vars.iter().all(|&v| data.vars[v].data.compare(g[0], i).is_eq()) => g.push(i),
            _ => out.push(vec![i]),
        }
    }
    out
}
