//! Running a do-file: macro expansion, loops and conditions, prefixes and command dispatch,
//! plus the helpers every command uses (variable lists, `if`/`in` selection, expressions).

use crate::dataset::{Column, Dataset};
use crate::expr::{Constants, Env, Ex, Parser, TimeIndex, Val};
use crate::script::{self, Command, Node};
use crate::{data_cmds, graph_cmds, model, stat_cmds, Session};
use aegis_core::changes::{ChangeSet, FileAccess, ScriptOutcome};
use aegis_core::value::Value;
use aegis_core::workbook::Workbook;
use std::time::{Duration, Instant};

const MAX_OUTPUT: usize = 400_000;

pub struct Ctx<'a> {
    pub s: &'a mut Session,
    pub wb: Option<&'a Workbook>,
    pub sheet: String,
    pub files: FileAccess,
    pub changes: ChangeSet,
    pub out: String,
    /// the result table of the last command, for `STATA.RUN`
    pub table: Option<Vec<Vec<Value>>>,
    quiet: u32,
    /// observations of the current `by` group
    pub group: Option<(usize, usize)>,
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
            _ => None,
        }
    }

    fn coefficient(&self, standard_error: bool, name: &str) -> Option<f64> {
        let est = self.estimate.as_ref()?;
        let i = est.index_of(name)?;
        Some(if standard_error { est.v[i][i].max(0.0).sqrt() } else { est.b[i] })
    }

    fn scalar(&self, name: &str) -> Option<Val> {
        self.scalars.get(name).cloned()
    }
}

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
];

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

fn macro_number(x: f64) -> String {
    if x.is_nan() {
        ".".into()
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
            group: None,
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
        self.run_nodes(&nodes)
    }

    fn run_nodes(&mut self, nodes: &[Node]) -> Result<(), String> {
        let mut i = 0;
        while i < nodes.len() {
            self.step()?;
            match &nodes[i] {
                Node::Line { text, line } => {
                    let echo = text.clone();
                    self.execute(text).map_err(|e| at_line(*line, &echo, e))?;
                    i += 1;
                }
                Node::Block { header, body, line } => {
                    let (word, rest) = first_word(header);
                    match word {
                        "if" => {
                            // consume the whole if / else if / else chain
                            let mut taken = self.condition(rest).map_err(|e| at_line(*line, header, e))?;
                            if taken {
                                self.run_nodes(body)?;
                            }
                            i += 1;
                            while let Some(Node::Block { header, body, line }) = nodes.get(i) {
                                let (word, rest) = first_word(header);
                                if word != "else" {
                                    break;
                                }
                                if !taken {
                                    let (w, cond) = first_word(rest);
                                    let go = if w == "if" { self.condition(cond).map_err(|e| at_line(*line, header, e))? } else { true };
                                    if go {
                                        taken = true;
                                        self.run_nodes(body)?;
                                    }
                                }
                                i += 1;
                            }
                        }
                        _ => {
                            self.block(header, body, *line)?;
                            i += 1;
                        }
                    }
                }
            }
        }
        Ok(())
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
                    self.step()?;
                    self.s.locals.insert(name.to_string(), item);
                    self.run_nodes(body)?;
                }
                self.s.locals.remove(name);
                Ok(())
            }
            "forvalues" | "forval" | "forv" => {
                let (name, rest) = first_word(rest);
                let range = rest.trim().strip_prefix('=').ok_or_else(|| fail("forvalues needs name = range".into()))?;
                let values = numlist(self.expand(range).map_err(fail)?.trim()).map_err(fail)?;
                for v in values {
                    self.step()?;
                    self.s.locals.insert(name.to_string(), macro_number(v));
                    self.run_nodes(body)?;
                }
                self.s.locals.remove(name);
                Ok(())
            }
            "while" => {
                while self.condition(rest).map_err(fail)? {
                    self.step()?;
                    self.run_nodes(body)?;
                }
                Ok(())
            }
            "quietly" | "qui" => {
                self.quiet += 1;
                let r = self.run_nodes(body);
                self.quiet -= 1;
                r
            }
            "capture" | "cap" => {
                let failed = self.run_nodes(body).is_err();
                self.s.scalars.insert("_rc".into(), Val::Num(f64::from(u8::from(failed))));
                Ok(())
            }
            "else" => Err(fail("else without if".into())),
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
            let words = script::words(function);
            let lower: Vec<&str> = words.iter().map(String::as_str).collect();
            return Ok(match lower.as_slice() {
                ["word", "count", rest @ ..] => rest.iter().map(|w| script::words(&script::unquote(w)).len().max(1)).sum::<usize>().to_string(),
                ["word", n, "of", rest @ ..] => {
                    let n: usize = n.parse().map_err(|_| "word # of: not a number")?;
                    rest.get(n.wrapping_sub(1)).map_or(String::new(), |w| script::unquote(w))
                }
                ["variable", "label", v] => self.s.data.var(v)?.label.clone(),
                _ => return Err(format!("the macro function ':{function}' is not supported")),
            });
        }
        for (prefix, delta) in [("++", 1.0), ("--", -1.0)] {
            if let Some(inner) = name.strip_prefix(prefix) {
                let v: f64 = self.s.locals.get(inner).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                let next = macro_number(v + delta);
                self.s.locals.insert(inner.to_string(), next.clone());
                return Ok(next);
            }
        }
        if name.starts_with("r(") || name.starts_with("e(") || name.starts_with("_b[") || name.starts_with("_se[") {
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
                let r = self.execute(rest);
                self.quiet -= 1;
                return r;
            }
            "noisily" | "noi" => return self.execute(rest),
            "capture" | "cap" => {
                let quiet_before = self.quiet;
                self.quiet += 1;
                let failed = self.execute(rest).is_err();
                self.quiet = quiet_before;
                self.s.scalars.insert("_rc".into(), Val::Num(f64::from(u8::from(failed))));
                return Ok(());
            }
            "version" => return Ok(()),
            "by" | "bysort" | "bys" => return self.by(rest, word != "by"),
            "if" => {
                // the programming `if`: `if exp command`
                let mut p = Parser::new(rest, &self.s.data, &*self.s)?;
                let ex = p.expr()?;
                let used = p.toks.get(p.pos).map_or(rest.len(), |t| t.1);
                let slots = p.slots;
                let mut rng = self.s.rng.clone();
                let truthy = Env::new(&self.s.data, None, &mut rng, slots).eval(&ex)?.truthy()?;
                return if truthy { self.execute(&rest[used..]) } else { Ok(()) };
            }
            _ => {}
        }
        // `help`-like words that only affect the screen
        if matches!(word, "set") && matches!(first_word(rest).0, "more" | "linesize" | "scheme" | "varabbrev" | "type") {
            return Ok(());
        }
        let name = full_name(word).ok_or_else(|| format!("command {word} is not supported"))?;
        match name {
            "display" => return self.display(rest),
            "local" | "global" => return self.define_macro(name == "global", rest),
            "scalar" => return self.define_scalar(rest),
            "return" | "ereturn" => return self.return_list(name == "ereturn", rest),
            _ => {}
        }
        let command = script::command(name, rest)?;
        self.dispatch(&command)
    }

    fn dispatch(&mut self, c: &Command) -> Result<(), String> {
        // commands that work without any data loaded
        let needs_data =
            !matches!(c.name.as_str(), "use" | "import" | "clear" | "set" | "preserve" | "restore" | "estimates" | "assert" | "test" | "lincom" | "ci");
        if needs_data {
            self.ensure_data()?;
        }
        self.s_clear_table(&c.name);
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
            "scatter" => graph_cmds::scatter(self, c, false),
            "line" => graph_cmds::scatter(self, c, true),
            "twoway" => graph_cmds::twoway(self, c),
            "graph" => graph_cmds::graph(self, c),
            other => Err(format!("command {other} is not supported")),
        }
    }

    /// A new command with results replaces the table `STATA.RUN` would return.
    fn s_clear_table(&mut self, name: &str) {
        if !matches!(name, "set" | "xtset" | "tsset" | "preserve" | "restore" | "estimates" | "label" | "format" | "save") {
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
        for (start, len) in groups {
            self.step()?;
            let header: Vec<String> = keys.iter().map(|&k| format!("{} = {}", self.s.data.vars[k].name, self.s.data.display(k, start))).collect();
            self.print(&format!("\n-> {}", header.join(", ")));
            self.group = Some((start, len));
            let result = self.execute(command);
            self.group = None;
            result?;
            if let Some(t) = self.table.take() {
                collected.push(vec![Value::text(header.join(", "))]);
                collected.extend(t);
            }
        }
        self.table = (!collected.is_empty()).then_some(collected);
        Ok(())
    }

    fn display(&mut self, text: &str) -> Result<(), String> {
        let mut out = String::new();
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
                    out.push_str(&script::unquote(rest[..used].trim_end()));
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
                Val::Str(s) => out.push_str(s),
                Val::Num(x) => out.push_str(&crate::table::format_number(*x, format.take().as_deref().unwrap_or(""))),
            }
            values.push(match value {
                Val::Str(s) => Value::text(s),
                Val::Num(x) => crate::dataset::number_value(x),
            });
            rest = rest[used..].trim_start();
        }
        self.print(&format!("{out}\n"));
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
    fn return_list(&mut self, estimation: bool, rest: &str) -> Result<(), String> {
        if rest.trim() != "list" {
            return Err("only 'return list' and 'ereturn list' are supported".into());
        }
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
        self.table = Some(table);
        Ok(())
    }

    fn define_scalar(&mut self, text: &str) -> Result<(), String> {
        let text = text.trim();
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
        TimeIndex::new(&self.s.data, panel, time).map(Some)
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

fn wildcard(pattern: &str, name: &str) -> bool {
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
            Column::Num(x) => key.push_str(&format!("{:016x};", (x[row] + 0.0).to_bits())),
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
