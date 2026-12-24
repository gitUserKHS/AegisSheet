//! Programs: `program define`, their arguments (`args`, `syntax`, `tokenize`, `gettoken`), what
//! they give back (`return`, `ereturn`), `marksample`, `confirm`, error codes, and the macro
//! functions `local x : ...`.

use crate::dataset::{valid_name, Column, Variable};
use crate::expr::Val;
use crate::matrix;
use crate::model;
use crate::more_cmds;
use crate::run::{macro_number, numlist, Ctx};
use crate::script::{self, Node};
use std::collections::BTreeMap;
use std::sync::Arc;

const MAX_CALLS: u32 = 32;

#[derive(Clone, Debug)]
pub struct Program {
    pub class: Class,
    pub body: Arc<Vec<Node>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Class {
    None,
    R,
    E,
}

/// What `return` has collected in the running program.
#[derive(Clone, Debug, Default)]
pub struct Returns {
    pub values: BTreeMap<String, Val>,
    pub matrices: BTreeMap<String, Arc<matrix::Mat>>,
}

/// The words of a program's arguments: separated by blanks, quoted text kept together.
fn arguments(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for c in text.chars() {
        if c == '"' {
            quoted = !quoted;
        }
        if c.is_whitespace() && !quoted {
            if !current.is_empty() {
                out.push(script::unquote(&std::mem::take(&mut current)));
            }
        } else {
            current.push(c);
        }
    }
    if !current.is_empty() {
        out.push(script::unquote(&current));
    }
    out
}

/// `program define name, rclass` with its body, as the parser found it.
pub fn define(ctx: &mut Ctx, header: &str, body: &Arc<Vec<Node>>) -> Result<(), String> {
    let c = script::command("program", header)?;
    c.allow(&[("rclass", 1), ("eclass", 1), ("sclass", 1), ("sortpreserve", 5), ("byable", 2), ("properties", 4), ("nclass", 1)])?;
    let name = c.body.strip_prefix("define ").unwrap_or(&c.body).trim().to_string();
    valid_name(&name)?;
    if ctx.s.programs.contains_key(&name) {
        return Err(format!("program {name} already defined"));
    }
    if crate::run::is_command(&name) {
        return Err(format!("{name} is a built-in command; choose another name for the program"));
    }
    let class = if c.has("rclass", 1) {
        Class::R
    } else if c.has("eclass", 1) {
        Class::E
    } else {
        Class::None
    };
    ctx.s.programs.insert(name, Program { class, body: body.clone() });
    Ok(())
}

/// `program drop name`, `program dir`
pub fn manage(ctx: &mut Ctx, rest: &str) -> Result<(), String> {
    let mut words = rest.split_whitespace();
    match words.next() {
        Some("drop") => {
            for name in words {
                if name == "_all" {
                    ctx.s.programs.clear();
                } else if ctx.s.programs.remove(name).is_none() {
                    return Err(format!("program {name} not found"));
                }
            }
            Ok(())
        }
        Some("dir") => {
            let names: Vec<String> = ctx.s.programs.keys().cloned().collect();
            ctx.print(&names.join("\n"));
            Ok(())
        }
        Some("list") => Err("program list is not supported".into()),
        _ => Err("program define name ... end".into()),
    }
}

/// Runs a program with the text that followed its name.
pub fn call(ctx: &mut Ctx, program: &Program, rest: &str) -> Result<(), String> {
    if ctx.calls >= MAX_CALLS {
        return Err("programs call each other too deeply".into());
    }
    let words = arguments(rest);
    let mut locals = std::collections::HashMap::new();
    locals.insert("0".to_string(), rest.trim().to_string());
    locals.insert("*".to_string(), words.join(" "));
    for (i, w) in words.into_iter().enumerate() {
        locals.insert((i + 1).to_string(), w);
    }
    let outer = std::mem::replace(&mut ctx.s.locals, locals);
    let returns = std::mem::take(&mut ctx.returns);
    let first = ctx.s.temporary;
    let body = program.body.clone();
    ctx.calls += 1;
    let result = ctx.run_nodes(&body);
    ctx.calls -= 1;
    ctx.end_of_program();
    more_cmds::drop_temporary_since(ctx, first);
    ctx.s.locals = outer;
    let made = std::mem::replace(&mut ctx.returns, returns);
    result?;
    if program.class == Class::R {
        ctx.s.r = made.values;
        ctx.s.r_mat = made.matrices;
    }
    Ok(())
}

/// `args a b c`: names for the arguments.
pub fn args(ctx: &mut Ctx, rest: &str) -> Result<(), String> {
    for (i, name) in rest.split_whitespace().enumerate() {
        valid_name(name)?;
        let value = ctx.s.locals.get(&(i + 1).to_string()).cloned().unwrap_or_default();
        ctx.s.locals.insert(name.to_string(), value);
    }
    Ok(())
}

/// `tokenize text [, parse("chars")]`: the words become `1', `2' ...
pub fn tokenize(ctx: &mut Ctx, rest: &str) -> Result<(), String> {
    let parts = script::split_top(rest, ',');
    let text = script::unquote(&parts[0]);
    let chars = match parts.get(1).map(|p| p.trim()) {
        Some(p) => separators(p)?,
        None => " ".to_string(),
    };
    let words = split_tokens(&text, &chars);
    ctx.s.locals.retain(|k, _| k.parse::<u32>().is_err());
    ctx.s.locals.insert("*".into(), text);
    for (i, w) in words.into_iter().enumerate() {
        ctx.s.locals.insert((i + 1).to_string(), w);
    }
    Ok(())
}

/// The characters in `parse("...")`.
fn separators(option: &str) -> Result<String, String> {
    option.strip_prefix("parse(").and_then(|p| p.strip_suffix(')')).map(script::unquote_keep).ok_or_else(|| "parse(\"characters\") expected".to_string())
}

/// Blanks separate; any other separator is a word of its own.
fn split_tokens(text: &str, chars: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    for c in text.chars() {
        if c == '"' {
            quoted = !quoted;
            if !quoted && current.is_empty() {
                out.push(String::new());
            }
            if !quoted && !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            continue;
        }
        if chars.contains(c) && !quoted {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            if !c.is_whitespace() {
                out.push(c.to_string());
            }
        } else {
            current.push(c);
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// `gettoken first rest : macro [, parse(" ,")]`
pub fn gettoken(ctx: &mut Ctx, rest: &str) -> Result<(), String> {
    let (names, source) = rest.split_once(':').ok_or("gettoken first [rest] : macro")?;
    let parts = script::split_top(source, ',');
    let chars = match parts.get(1).map(|p| p.trim()) {
        Some(p) => separators(p)?,
        None => " ".to_string(),
    };
    let text = ctx.s.locals.get(parts[0].trim()).cloned().unwrap_or_default();
    let start = text.trim_start_matches(|c: char| c.is_whitespace() && chars.contains(c));
    let (first, after) = if let Some(inner) = start.strip_prefix('"') {
        inner.split_once('"').map_or((inner, ""), |(a, b)| (a, b))
    } else {
        let end = start.find(|c| chars.contains(c)).unwrap_or(start.len());
        let end = if end == 0 { start.chars().next().map_or(0, char::len_utf8) } else { end };
        start.split_at(end)
    };
    let mut names = names.split_whitespace();
    let (first, after) = (first.to_string(), after.to_string());
    ctx.s.locals.insert(names.next().ok_or("gettoken needs a macro name")?.to_string(), first);
    if let Some(name) = names.next() {
        ctx.s.locals.insert(name.to_string(), after);
    }
    Ok(())
}

// ---- syntax -------------------------------------------------------------------------------------

/// One thing `syntax` allows: its name, its settings in parentheses, and whether it may be left out.
struct Item {
    name: String,
    settings: Option<String>,
    optional: bool,
}

fn items(text: &str, optional: bool) -> Vec<Item> {
    let mut out = Vec::new();
    for word in script::words(text) {
        if let Some(inner) = word.strip_prefix('[').and_then(|w| w.strip_suffix(']')) {
            out.extend(items(inner, true));
            continue;
        }
        let (name, settings) = match word.split_once('(') {
            Some((n, s)) => (n.to_string(), Some(s.strip_suffix(')').unwrap_or(s).to_string())),
            None => (word, None),
        };
        out.push(Item { name, settings, optional });
    }
    out
}

fn invalid(code: i32, message: String) -> String {
    format!("{message} [r({code})]")
}

/// Whether a list option such as `min=2` is among the settings of a varlist.
fn setting<'t>(settings: &'t str, name: &str) -> Option<&'t str> {
    settings.split_whitespace().find_map(|w| w.split_once('=').filter(|(k, _)| *k == name).map(|x| x.1))
}

/// Checks a list of variables against `min= max= numeric string` and gives their full names.
fn check_list(ctx: &Ctx, text: &str, settings: &str) -> Result<String, String> {
    let has = |w: &str| settings.split_whitespace().any(|s| s == w);
    if has("fv") || has("ts") {
        return Ok(text.trim().to_string());
    }
    let vars = ctx.varlist(text)?;
    let limit = |name: &str| setting(settings, name).and_then(|v| v.parse::<usize>().ok());
    if limit("min").is_some_and(|m| vars.len() < m) {
        return Err(invalid(102, "too few variables specified".into()));
    }
    if limit("max").is_some_and(|m| vars.len() > m) {
        return Err(invalid(103, "too many variables specified".into()));
    }
    for &v in &vars {
        let v = &ctx.s.data.vars[v];
        if has("numeric") && v.data.is_string() {
            return Err(invalid(109, format!("string variables not allowed in varlist; {} is a string variable", v.name)));
        }
        if has("string") && !v.data.is_string() {
            return Err(invalid(109, format!("numeric variables not allowed in varlist; {} is a numeric variable", v.name)));
        }
    }
    Ok(vars.iter().map(|&v| ctx.s.data.vars[v].name.clone()).collect::<Vec<_>>().join(" "))
}

fn new_names(ctx: &Ctx, text: &str) -> Result<String, String> {
    for name in text.split_whitespace() {
        valid_name(name)?;
        if ctx.s.data.find(name).is_some() {
            return Err(format!("variable {name} already defined"));
        }
    }
    Ok(text.trim().to_string())
}

/// `syntax [varlist] [if] [in] [using/] [, options]`: reads `0' into macros.
pub fn syntax(ctx: &mut Ctx, spec: &str) -> Result<(), String> {
    let given = ctx.s.locals.get("0").cloned().unwrap_or_default();
    // required options follow a comma, optional ones stand in [, ...]
    let mut parts = script::split_top(spec, ',').into_iter();
    let mut main = Vec::new();
    let mut options = Vec::new();
    for word in script::words(&parts.next().unwrap_or_default()) {
        match word.strip_prefix('[').map(str::trim_start).and_then(|w| w.strip_prefix(',')).and_then(|w| w.strip_suffix(']')) {
            Some(inner) => options.extend(items(inner, true)),
            None => main.extend(items(&word, false)),
        }
    }
    options.extend(items(&parts.collect::<Vec<_>>().join(" "), false));

    let c = script::command("syntax", &given)?;
    let set = |ctx: &mut Ctx, name: &str, value: String| {
        ctx.s.locals.insert(name.to_string(), value);
    };
    for name in ["if", "in", "using", "exp", "options"] {
        ctx.s.locals.remove(name);
    }
    let (mut takes_if, mut takes_in, mut takes_using, mut takes_body) = (false, false, false, false);
    let mut body = c.body.trim().to_string();
    if let Some(at) = main.iter().any(|i| i.name.starts_with('=')).then(|| body.find('=')).flatten() {
        let exp = body.split_off(at);
        set(ctx, "exp", format!("= {}", exp[1..].trim()));
        body.truncate(body.trim_end().len());
    }
    for item in &main {
        let settings = item.settings.clone().unwrap_or_default();
        match item.name.as_str() {
            "if" => {
                takes_if = true;
                match &c.condition {
                    Some(x) => set(ctx, "if", format!("if {x}")),
                    None if !item.optional => return Err(invalid(100, "if required".into())),
                    None => {}
                }
            }
            "in" => {
                takes_in = true;
                match &c.range {
                    Some(x) => set(ctx, "in", format!("in {x}")),
                    None if !item.optional => return Err(invalid(100, "in required".into())),
                    None => {}
                }
            }
            "using" | "using/" => {
                takes_using = true;
                match &c.using {
                    Some(x) => set(ctx, "using", if item.name.ends_with('/') { x.clone() } else { format!("using \"{x}\"") }),
                    None if !item.optional => return Err(invalid(100, "using required".into())),
                    None => {}
                }
            }
            name if name.starts_with('=') => {
                if !item.optional && !ctx.s.locals.contains_key("exp") {
                    return Err(invalid(100, "=exp required".into()));
                }
                if name.ends_with('/') {
                    if let Some(x) = ctx.s.locals.get("exp").map(|x| x.trim_start_matches("= ").to_string()) {
                        set(ctx, "exp", x);
                    }
                }
            }
            "fweight" | "aweight" | "pweight" | "iweight" => {}
            name => {
                takes_body = true;
                if body.is_empty() {
                    let all = name == "varlist" && item.optional && setting(&settings, "default") != Some("none");
                    if !item.optional {
                        let what = if name == "anything" { "something" } else { name };
                        return Err(invalid(100, format!("{what} required")));
                    }
                    ctx.ensure_data().or_else(|e| if all { Err(e) } else { Ok(()) })?;
                    let names = if all { check_list(ctx, "_all", &settings)? } else { String::new() };
                    set(ctx, name, names);
                    continue;
                }
                let value = match name {
                    "varlist" | "varname" => {
                        ctx.ensure_data()?;
                        let settings = if name == "varname" { format!("{settings} max=1") } else { settings };
                        check_list(ctx, &body, &settings)?
                    }
                    "newvarlist" | "newvarname" => new_names(ctx, &body)?,
                    "namelist" | "name" | "anything" => body.clone(),
                    other => return Err(format!("syntax: {other} is not supported")),
                };
                // newvarlist and varname both fill `varlist'
                set(ctx, if matches!(name, "varname" | "newvarlist" | "newvarname") { "varlist" } else { name }, value);
            }
        }
    }
    for (taken, given, what) in [(takes_if, c.condition.is_some(), "if"), (takes_in, c.range.is_some(), "in"), (takes_using, c.using.is_some(), "using")] {
        if given && !taken {
            return Err(invalid(101, format!("{what} not allowed")));
        }
    }
    if !takes_body && !body.is_empty() {
        return Err(invalid(101, "varlist not allowed".into()));
    }
    let mut used = vec![false; c.options.len()];
    for item in &options {
        if item.name == "*" {
            continue;
        }
        option(ctx, item, &c.options, &mut used)?;
    }
    let rest: Vec<String> =
        c.options.iter().zip(&used).filter(|(_, used)| !**used).map(|((n, a), _)| a.as_ref().map_or_else(|| n.clone(), |a| format!("{n}({a})"))).collect();
    if options.iter().any(|i| i.name == "*") {
        set(ctx, "options", rest.join(" "));
    } else if let Some(first) = rest.first() {
        return Err(invalid(198, format!("option {} not allowed", first.split('(').next().unwrap_or(first))));
    }
    Ok(())
}

/// Reads one option into the macro that carries its name.
fn option(ctx: &mut Ctx, item: &Item, given: &[(String, Option<String>)], used: &mut [bool]) -> Result<(), String> {
    let full = item.name.to_lowercase();
    // `noCONStant` sets `constant'
    let off = item.name.starts_with("no") && item.name[2..].starts_with(|c: char| c.is_ascii_uppercase());
    let capitals = item.name.chars().skip(if off { 2 } else { 0 }).take_while(char::is_ascii_uppercase).count() + if off { 2 } else { 0 };
    let min = if capitals == 0 || (off && capitals == 2) { full.len() } else { capitals };
    let hit = given.iter().zip(used.iter()).position(|((name, _), used)| !used && script::matches_abbrev(name, &full, min));
    let target = if off { full[2..].to_string() } else { full.clone() };
    let settings = item.settings.clone().unwrap_or_default();
    let mut words = settings.split_whitespace();
    let kind = words.next().unwrap_or("").to_string();
    let default = words.next().unwrap_or("").to_string();
    let (kind, details) = match kind.split_once('(') {
        Some((k, d)) => (k.to_string(), format!("{d} {default}").trim().trim_end_matches(')').to_string()),
        None => (kind, String::new()),
    };
    let Some(at) = hit else {
        if !item.optional {
            return Err(invalid(198, format!("option {full}() required")));
        }
        ctx.s.locals.insert(target, if matches!(kind.as_str(), "integer" | "real") { default } else { String::new() });
        return Ok(());
    };
    used[at] = true;
    let value = given[at].1.clone();
    if item.settings.is_none() {
        if value.is_some() {
            return Err(invalid(198, format!("option {full} takes no argument")));
        }
        ctx.s.locals.insert(target, full);
        return Ok(());
    }
    let text = value.ok_or_else(|| invalid(198, format!("option {full}() needs an argument")))?;
    let number = |text: &str| ctx_number(text).ok_or_else(|| invalid(198, format!("option {full}() incorrectly specified: {text} is not a number")));
    let value = match kind.as_str() {
        "integer" => {
            let x = number(&text)?;
            if x.fract() != 0.0 {
                return Err(invalid(126, format!("option {full}() needs a whole number")));
            }
            macro_number(x)
        }
        "real" => macro_number(number(&text)?),
        "varlist" | "varname" => {
            ctx.ensure_data()?;
            check_list(ctx, &text, &if kind == "varname" { format!("{details} max=1") } else { details })?
        }
        "newvarlist" | "newvarname" => new_names(ctx, &text)?,
        "numlist" => numlist(&text)?.into_iter().map(macro_number).collect::<Vec<_>>().join(" "),
        "passthru" => format!("{full}({text})"),
        "name" => {
            valid_name(text.trim())?;
            text.trim().to_string()
        }
        "string" | "namelist" => {
            if default == "asis" || settings.split_whitespace().any(|w| w == "asis") {
                text
            } else {
                script::unquote(&text)
            }
        }
        other => return Err(format!("syntax: the option type {other} is not supported")),
    };
    ctx.s.locals.insert(target, value);
    Ok(())
}

fn ctx_number(text: &str) -> Option<f64> {
    text.trim().parse::<f64>().ok().filter(|x| x.is_finite())
}

// ---- samples ------------------------------------------------------------------------------------

/// `marksample touse [, novarlist strok]`: a variable that is 1 where `if', `in' and `varlist' allow.
pub fn marksample(ctx: &mut Ctx, rest: &str) -> Result<(), String> {
    let c = script::command("marksample", rest)?;
    c.allow(&[("novarlist", 5), ("strok", 5), ("zeroweight", 5)])?;
    ctx.ensure_data()?;
    let local = |ctx: &Ctx, name: &str| ctx.s.locals.get(name).cloned().unwrap_or_default();
    let clause = script::command("marksample", &format!("{} {}", local(ctx, "if"), local(ctx, "in")))?;
    let list = if c.has("novarlist", 5) { String::new() } else { local(ctx, "varlist") };
    let rows = ctx.selection(&clause)?;
    let mut keep = vec![0.0; ctx.s.data.n];
    rows.iter().for_each(|&i| keep[i] = 1.0);
    unmark(ctx, &mut keep, &list, c.has("strok", 5))?;
    let name = more_cmds::temporary_name(ctx);
    ctx.s.data.add(Variable::new(&name, Column::Num(keep)))?;
    ctx.s.locals.insert(c.body.trim().to_string(), name);
    Ok(())
}

/// Sets the mark to 0 where a listed variable is missing (or a string, unless `strok`).
fn unmark(ctx: &Ctx, keep: &mut [f64], list: &str, strok: bool) -> Result<(), String> {
    for word in list.split_whitespace() {
        // `i.group' and `L.x' are judged by the variable behind them
        let name = word.rsplit('.').next().unwrap_or(word);
        for part in name.split('#').filter(|p| !p.is_empty()) {
            for v in ctx.varlist(part)? {
                let column = ctx.column(v);
                let text = column.is_string() && !strok;
                keep.iter_mut().enumerate().filter(|(i, _)| text || column.is_missing(*i)).for_each(|(_, k)| *k = 0.0);
            }
        }
    }
    Ok(())
}

/// `markout touse varlist`
pub fn markout(ctx: &mut Ctx, rest: &str) -> Result<(), String> {
    let c = script::command("markout", rest)?;
    c.allow(&[("strok", 5)])?;
    let (mark, list) = c.body.split_once(char::is_whitespace).unwrap_or((&c.body, ""));
    let v = ctx.s.data.index_of(mark)?;
    let mut keep = ctx.s.data.vars[v].numbers()?.to_vec();
    unmark(ctx, &mut keep, list, c.has("strok", 5))?;
    ctx.s.data.vars[v].data = Column::Num(keep);
    Ok(())
}

// ---- results ------------------------------------------------------------------------------------

/// `return scalar x = 1`, `return local name text`, `return matrix M = A`, `return add`, `return clear`
pub fn give_back(ctx: &mut Ctx, estimation: bool, rest: &str) -> Result<(), String> {
    let rest = rest.trim();
    let (word, text) = rest.split_at(rest.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(rest.len()));
    let text = text.trim();
    match word {
        "scalar" => {
            let (name, exp) = text.split_once('=').ok_or("return scalar name = expression")?;
            let value = ctx.evaluate(exp)?;
            store(ctx, estimation, name.trim(), Some(value), None)
        }
        "local" => {
            let (name, value) = text.split_once(|c: char| c.is_whitespace() || c == '=').unwrap_or((text, ""));
            let value = value.trim();
            let value = match value.strip_prefix('=').or(text[name.len()..].trim_start().strip_prefix('=')) {
                Some(exp) => ctx.evaluate(exp)?,
                None => Val::Str(script::unquote(value)),
            };
            store(ctx, estimation, name, Some(value), None)
        }
        "matrix" => {
            let c = script::command("return", text)?;
            let (name, source) = c.body.split_once('=').ok_or("return matrix name = matrix")?;
            let m = matrix::value_of(ctx, source)?;
            store(ctx, estimation, name.trim(), None, Some(Arc::new(m)))
        }
        "add" if !estimation => {
            for (k, v) in ctx.s.r.clone() {
                ctx.returns.values.entry(k).or_insert(v);
            }
            for (k, v) in ctx.s.r_mat.clone() {
                ctx.returns.matrices.entry(k).or_insert(v);
            }
            Ok(())
        }
        "clear" if !estimation => {
            ctx.returns = Returns::default();
            Ok(())
        }
        "clear" => {
            ctx.s.e.clear();
            ctx.s.e_mat.clear();
            ctx.s.estimate = None;
            Ok(())
        }
        "post" if estimation => model::ereturn_post(ctx, text),
        "display" if estimation => model::ereturn_display(ctx, text),
        _ => Err(format!("{} {word} is not supported", if estimation { "ereturn" } else { "return" })),
    }
}

fn store(ctx: &mut Ctx, estimation: bool, name: &str, value: Option<Val>, m: Option<Arc<matrix::Mat>>) -> Result<(), String> {
    valid_name(name)?;
    let (values, matrices) = if estimation { (&mut ctx.s.e, &mut ctx.s.e_mat) } else { (&mut ctx.returns.values, &mut ctx.returns.matrices) };
    if let Some(v) = value {
        if let (true, Val::Num(x), Some(est)) = (estimation, &v, &mut ctx.s.estimate) {
            est.stats.retain(|s| s.0 != name);
            est.stats.push((name.to_string(), *x));
        }
        values.insert(name.to_string(), v);
    }
    if let Some(m) = m {
        matrices.insert(name.to_string(), m);
    }
    Ok(())
}

// ---- checks and errors --------------------------------------------------------------------------

/// `confirm variable x`, `confirm number 3`, `confirm new variable z` ...
pub fn confirm(ctx: &mut Ctx, rest: &str) -> Result<(), String> {
    let c = script::command("confirm", rest)?;
    c.allow(&[("exact", 5)])?;
    let words: Vec<&str> = c.body.split_whitespace().collect();
    let fail = |code: i32, text: String| Err(invalid(code, text));
    match words.as_slice() {
        ["new", "variable" | "var", names @ ..] => new_names(ctx, &names.join(" ")).map(|_| ()).map_err(|e| invalid(110, e)),
        [kind @ ("variable" | "var"), names @ ..] | [kind @ ("numeric" | "string"), "variable" | "var", names @ ..] => {
            if names.is_empty() {
                return fail(100, "a variable name is missing".into());
            }
            for name in names {
                let v =
                    if c.has("exact", 5) { ctx.s.data.find(name).ok_or_else(|| format!("variable {name} not found"))? } else { ctx.s.data.index_of(name)? };
                let text = ctx.column(v).is_string();
                if (*kind == "numeric" && text) || (*kind == "string" && !text) {
                    return fail(7, format!("{name} found where {kind} variable expected"));
                }
            }
            Ok(())
        }
        ["integer", "number", x] | ["integer", x] if ctx_number(x).is_none_or(|x| x.fract() != 0.0) => fail(7, format!("'{x}' found where integer expected")),
        ["number", x] if ctx_number(x).is_none() => fail(7, format!("'{x}' found where number expected")),
        ["integer", ..] | ["number", _] => Ok(()),
        ["number"] | ["name"] => fail(7, "'' found where something expected".into()),
        ["names" | "name", names @ ..] => names.iter().try_for_each(|n| valid_name(n)).map_err(|e| invalid(7, e)),
        ["matrix", names @ ..] => match names.iter().find(|n| matrix::find(ctx.s, n).is_none()) {
            Some(n) => fail(111, format!("matrix {n} not found")),
            None => Ok(()),
        },
        ["scalar", names @ ..] => match names.iter().find(|n| !ctx.s.scalars.contains_key(**n)) {
            Some(n) => fail(111, format!("scalar {n} not found")),
            None => Ok(()),
        },
        ["file" | "existence", ..] => {
            let name = script::unquote(c.body.split_once(char::is_whitespace).map_or("", |x| x.1));
            if name.is_empty() {
                return fail(6, "nothing found where something expected".into());
            }
            if words[0] == "existence" || ctx.s.files.contains_key(&name) || ctx.files.resolve(&name).is_ok_and(|p| p.is_file()) {
                Ok(())
            } else {
                fail(601, format!("file {name} not found"))
            }
        }
        _ => Err(format!("confirm {} is not supported", c.body)),
    }
}

/// The message of `error #`.
pub fn error_text(code: i32) -> String {
    let text = match code {
        9 => "assertion is false",
        100 => "varlist required",
        102 => "too few variables specified",
        103 => "too many variables specified",
        109 => "type mismatch",
        110 => "already defined",
        111 => "not found",
        198 => "invalid syntax",
        301 => "last estimates not found",
        430 => "convergence not achieved",
        459 => "something that should be true of your data is not",
        498 => "error",
        503 => "conformability error",
        506 => "matrix not positive definite",
        601 => "file not found",
        602 => "file already exists",
        2000 => "no observations",
        2001 => "insufficient observations",
        _ => "error",
    };
    invalid(code, text.into())
}

/// Stata's return code for a message, for `_rc`.
pub fn error_code(message: &str) -> i32 {
    if let Some(code) = message.rfind("[r(").and_then(|i| message[i + 3..].split(')').next()).and_then(|c| c.parse().ok()) {
        return code;
    }
    let has = |words: &[&str]| words.iter().any(|w| message.contains(w));
    if has(&["no sheet or file", "cannot open", "cannot read"]) {
        601
    } else if has(&["already exists"]) {
        602
    } else if has(&["already defined"]) {
        110
    } else if has(&["not found", "is ambiguous"]) {
        111
    } else if has(&["type mismatch", "is a string variable"]) {
        109
    } else if has(&["insufficient observations"]) {
        2001
    } else if has(&["no observations"]) {
        2000
    } else if has(&["assertion is false", "contradiction"]) {
        9
    } else if has(&["not sorted"]) {
        5
    } else if has(&["convergence not achieved"]) {
        430
    } else if has(&["conformability"]) {
        503
    } else if has(&["not positive definite", "singular"]) {
        506
    } else if has(&["no estimation results"]) {
        301
    } else if has(&["ran too long"]) {
        1
    } else if message.contains("command ") && message.contains("is not supported") {
        199
    } else {
        198
    }
}

// ---- macro functions ----------------------------------------------------------------------------

/// The value of `: function ...` in a macro.
pub fn macro_function(ctx: &mut Ctx, function: &str) -> Result<String, String> {
    let function = function.trim();
    let (word, rest) = function.split_once(char::is_whitespace).unwrap_or((function, ""));
    let rest = rest.trim();
    let words = script::words(function);
    let lower: Vec<&str> = words.iter().map(String::as_str).collect();
    let local = |ctx: &Ctx, name: &str| ctx.s.locals.get(name.trim()).cloned().unwrap_or_default();
    Ok(match lower.as_slice() {
        ["word", "count", rest @ ..] => rest.iter().map(|w| script::words(&script::unquote(w)).len().max(1)).sum::<usize>().to_string(),
        ["word", n, "of", ..] => {
            let n: usize = n.parse().map_err(|_| "word # of: not a number")?;
            let text = rest.split_once(" of ").map_or("", |x| x.1).trim();
            // one quoted text is taken apart, as `: word 2 of "a b c"' would be in Stata's own macros
            let parts = script::words(text);
            let parts = if parts.len() == 1 && text.starts_with('"') { script::words(&script::unquote(text)) } else { parts };
            parts.get(n.wrapping_sub(1)).map_or(String::new(), |w| script::unquote(w))
        }
        ["variable", "label", v] => ctx.s.data.var(v)?.label.clone(),
        ["value", "label", v] => ctx.s.data.var(v)?.value_label.clone(),
        ["format", v] => {
            let v = ctx.s.data.var(v)?;
            if v.format.is_empty() {
                if v.data.is_string() { "%9s" } else { "%9.0g" }.to_string()
            } else {
                v.format.clone()
            }
        }
        ["type", v] => crate::data_cmds::storage_type(&ctx.s.data.var(v)?.data),
        ["label", target, value, ..] => {
            let x: f64 = value.parse().map_err(|_| format!("{value} is not a number"))?;
            let name = target.strip_prefix('(').and_then(|t| t.strip_suffix(')'));
            let set = match name {
                Some(v) => ctx.s.data.var(v)?.value_label.clone(),
                None => target.to_string(),
            };
            ctx.s.data.value_labels.get(&set).and_then(|l| l.get(&(x as i64))).cloned().unwrap_or_else(|| macro_number(x))
        }
        ["length", "local", name] => local(ctx, name).chars().count().to_string(),
        ["length", "global", name] => ctx.s.globals.get(*name).map_or(0, |v| v.chars().count()).to_string(),
        ["display", ..] => {
            let (quiet, table) = (std::mem::take(&mut ctx.quiet), ctx.table.take());
            let before = ctx.out.len();
            let result = ctx.display(rest);
            ctx.quiet = quiet;
            ctx.table = table;
            result?;
            let text = ctx.out.split_off(before);
            text.trim_end_matches('\n').to_string()
        }
        ["subinstr", "local", name, ..] => {
            let options = script::split_top(rest, ',');
            let parts = script::words(options[0].trim_start_matches("local").trim_start().strip_prefix(*name).unwrap_or(""));
            let [from, to] = parts.as_slice() else { return Err("subinstr local name \"from\" \"to\" [, all word]".into()) };
            let (from, to) = (script::unquote(from), script::unquote(to));
            let flags: Vec<&str> = options[1..].iter().flat_map(|o| o.split_whitespace()).collect();
            let text = local(ctx, name);
            let limit = if flags.contains(&"all") { usize::MAX } else { 1 };
            if flags.contains(&"word") {
                let mut left = limit;
                let mut out = Vec::new();
                for w in text.split_whitespace() {
                    if w == from && left > 0 {
                        left -= 1;
                        out.push(to.as_str());
                    } else {
                        out.push(w);
                    }
                }
                out.retain(|w| !w.is_empty());
                out.join(" ")
            } else {
                text.replacen(&from, &to, limit)
            }
        }
        ["list", ..] => list_function(ctx, rest)?,
        ["rownames" | "colnames" | "rowfullnames" | "colfullnames" | "roweq" | "coleq", name] => {
            let m = matrix::find(ctx.s, name).ok_or_else(|| format!("matrix {name} not found"))?;
            let names = if word.starts_with("row") { &m.row_names } else { &m.col_names };
            let part = |n: &String| {
                let (eq, short) = n.split_once(':').unwrap_or(("_", n));
                if word.ends_with("eq") {
                    eq.to_string()
                } else if word.contains("full") {
                    n.clone()
                } else {
                    short.to_string()
                }
            };
            names.iter().map(part).collect::<Vec<_>>().join(" ")
        }
        ["permname", name] => name.to_string(),
        _ => return Err(format!("the macro function ':{function}' is not supported")),
    })
}

/// `: list uniq a`, `: list a | b`, `: list sizeof a` ... on macros holding words.
fn list_function(ctx: &Ctx, text: &str) -> Result<String, String> {
    let list = |name: &str| -> Vec<String> { script::words(ctx.s.locals.get(name.trim()).map_or("", String::as_str)) };
    let words = script::words(text);
    let parts: Vec<&str> = words.iter().map(String::as_str).collect();
    let join = |v: Vec<String>| v.join(" ");
    let truth = |b: bool| u8::from(b).to_string();
    Ok(match parts.as_slice() {
        ["sizeof", a] => list(a).len().to_string(),
        ["uniq", a] => {
            let mut out: Vec<String> = Vec::new();
            for w in list(a) {
                if !out.contains(&w) {
                    out.push(w);
                }
            }
            join(out)
        }
        ["dups", a] => {
            let mut seen = Vec::new();
            join(
                list(a)
                    .into_iter()
                    .filter(|w| {
                        seen.contains(w) || {
                            seen.push(w.clone());
                            false
                        }
                    })
                    .collect(),
            )
        }
        ["sort", a] => {
            let mut v = list(a);
            v.sort();
            join(v)
        }
        ["retokenize" | "clean", a] => join(list(a)),
        ["posof", x, "in", a] => list(a).iter().position(|w| script::unquote(w) == script::unquote(x)).map_or(0, |i| i + 1).to_string(),
        [a, "|", b] => {
            let mut out = list(a);
            for w in list(b) {
                if !out.contains(&w) {
                    out.push(w);
                }
            }
            join(out)
        }
        [a, "&", b] => {
            let other = list(b);
            join(list(a).into_iter().filter(|w| other.contains(w)).collect())
        }
        [a, "-", b] => {
            let other = list(b);
            join(list(a).into_iter().filter(|w| !other.contains(w)).collect())
        }
        [a, "in", b] => {
            let other = list(b);
            truth(list(a).iter().all(|w| other.contains(w)))
        }
        [a, "==" | "===", b] => truth(list(a) == list(b)),
        _ => return Err(format!("the list function '{text}' is not supported")),
    })
}
