// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded C/HLSL preprocessor with source-location diagnostics.
use crate::Diagnostic;
use std::collections::{BTreeMap, BTreeSet};

const MAX_DEPTH: usize = 24;
const MAX_EXPANSION: usize = 64;
const MAX_OUTPUT: usize = 1024 * 1024;
const MAX_TOKENS: usize = 256 * 1024;

pub trait IncludeResolver {
    /// Return complete source text for an include. `including` is the logical
    /// file containing the directive; `system` distinguishes <...> from "...".
    fn resolve(
        &self,
        name: &str,
        including: &str,
        system: bool,
    ) -> Result<Option<(String, String)>, String>;
}

pub struct NullIncludes;
impl IncludeResolver for NullIncludes {
    fn resolve(
        &self,
        _name: &str,
        _including: &str,
        _system: bool,
    ) -> Result<Option<(String, String)>, String> {
        Ok(None)
    }
}

#[derive(Clone, Debug)]
enum Macro {
    Object(String),
    Function {
        params: Vec<String>,
        variadic: bool,
        body: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PpTok {
    Ident(String),
    Number(String),
    Str(String),
    Punct(String),
    Other(char),
}

#[derive(Clone, Debug)]
struct Frame {
    parent_active: bool,
    active: bool,
    branch_taken: bool,
    else_seen: bool,
}

pub struct Preprocessor<'a> {
    resolver: &'a dyn IncludeResolver,
    macros: BTreeMap<String, Macro>,
    pack_row_major: bool,
}

impl<'a> Preprocessor<'a> {
    pub fn new(resolver: &'a dyn IncludeResolver) -> Self {
        Self {
            resolver,
            macros: BTreeMap::new(),
            pack_row_major: false,
        }
    }
    pub fn define_object(&mut self, name: &str, value: &str) {
        if valid_ident(name) {
            self.macros
                .insert(name.to_owned(), Macro::Object(value.to_owned()));
        }
    }
    pub fn pack_row_major(&self) -> bool {
        self.pack_row_major
    }

    pub fn preprocess(&mut self, source: &str, file: &str) -> Result<String, Vec<Diagnostic>> {
        let mut state = State {
            out: String::new(),
            errors: Vec::new(),
            include_stack: Vec::new(),
            expanding: BTreeSet::new(),
        };
        self.process_file(source, file, 0, &mut state);
        if state.errors.is_empty() && state.out.len() <= MAX_OUTPUT {
            Ok(state.out)
        } else {
            if state.errors.is_empty() {
                state.errors.push(Diagnostic::new(
                    file,
                    1,
                    1,
                    "preprocessed output exceeds limit",
                ));
            }
            Err(state.errors)
        }
    }

    fn process_file(&mut self, source: &str, file: &str, depth: usize, st: &mut State) {
        if depth >= MAX_DEPTH || st.errors.len() >= 32 {
            st.errors
                .push(Diagnostic::new(file, 1, 1, "include depth limit exceeded"));
            return;
        }
        if st.include_stack.iter().any(|f| f == file) {
            st.errors
                .push(Diagnostic::new(file, 1, 1, "circular include"));
            return;
        }
        st.include_stack.push(file.to_owned());
        let mut frames: Vec<Frame> = Vec::new();
        let lines: Vec<&str> = logical_lines(source);
        for (index, rawline) in lines.iter().enumerate() {
            let line_no = index + 1;
            let active = frames.last().is_none_or(|f| f.active);
            let trimmed = rawline.trim_start();
            if let Some(rest) = trimmed.strip_prefix('#') {
                let rest = rest.trim_start();
                let mut parts = rest.split_whitespace();
                let directive = parts.next().unwrap_or("");
                match directive {
                    "define" if active => self.do_define(rest, file, line_no, st),
                    "undef" if active => {
                        if let Some(name) = parts.next() {
                            self.macros.remove(name);
                        }
                    }
                    "include" if active => self.do_include(rest, file, line_no, depth, st),
                    "ifdef" | "ifndef" => {
                        let name = parts.next().unwrap_or("");
                        let yes = self.macros.contains_key(name) == (directive == "ifdef");
                        let parent = active;
                        frames.push(Frame {
                            parent_active: parent,
                            active: parent && yes,
                            branch_taken: yes,
                            else_seen: false,
                        });
                    }
                    "if" => {
                        let yes = if active {
                            self.eval_expr(
                                rest.strip_prefix("if").unwrap_or(rest),
                                file,
                                line_no,
                                st,
                            )
                        } else {
                            false
                        };
                        let parent = active;
                        frames.push(Frame {
                            parent_active: parent,
                            active: parent && yes,
                            branch_taken: yes,
                            else_seen: false,
                        });
                    }
                    "elif" => {
                        let Some(frame) = frames.last_mut() else {
                            st.errors
                                .push(Diagnostic::new(file, line_no, 1, "#elif without #if"));
                            continue;
                        };
                        if frame.else_seen {
                            st.errors
                                .push(Diagnostic::new(file, line_no, 1, "#elif after #else"));
                        } else if frame.branch_taken || !frame.parent_active {
                            frame.active = false;
                        } else {
                            let yes = self.eval_expr(
                                rest.strip_prefix("elif").unwrap_or(rest),
                                file,
                                line_no,
                                st,
                            );
                            frame.active = yes;
                            frame.branch_taken = yes;
                        }
                    }
                    "else" => {
                        let Some(frame) = frames.last_mut() else {
                            st.errors
                                .push(Diagnostic::new(file, line_no, 1, "#else without #if"));
                            continue;
                        };
                        if frame.else_seen {
                            st.errors
                                .push(Diagnostic::new(file, line_no, 1, "duplicate #else"));
                        }
                        frame.else_seen = true;
                        frame.active = frame.parent_active && !frame.branch_taken;
                        frame.branch_taken = true;
                    }
                    "endif" => {
                        if frames.pop().is_none() {
                            st.errors
                                .push(Diagnostic::new(file, line_no, 1, "#endif without #if"));
                        }
                    }
                    "pragma" if active => {
                        if rest.contains("pack_matrix(row_major)") {
                            self.pack_row_major = true;
                        } else if rest.contains("pack_matrix(column_major)") {
                            self.pack_row_major = false;
                        }
                    }
                    "line" if active => {}
                    "error" if active => st.errors.push(Diagnostic::new(
                        file,
                        line_no,
                        1,
                        rest.strip_prefix("error").unwrap_or(rest).trim().to_owned(),
                    )),
                    "" => {}
                    _ if active => st.errors.push(Diagnostic::new(
                        file,
                        line_no,
                        1,
                        format!("unsupported preprocessing directive #{directive}"),
                    )),
                    _ => {}
                }
            } else if active {
                let mut toks = lex_line(rawline);
                toks = self.expand_tokens(&toks, file, line_no, st, 0);
                if toks.len() > MAX_TOKENS {
                    st.errors.push(Diagnostic::new(
                        file,
                        line_no,
                        1,
                        "token count limit exceeded",
                    ));
                    break;
                }
                let text = untok(&toks);
                if st.out.len() + text.len() + 1 > MAX_OUTPUT {
                    st.errors.push(Diagnostic::new(
                        file,
                        line_no,
                        1,
                        "preprocessed output exceeds limit",
                    ));
                    break;
                }
                st.out.push_str(&text);
                st.out.push('\n');
            }
        }
        if !frames.is_empty() {
            st.errors.push(Diagnostic::new(
                file,
                lines.len().max(1),
                1,
                "unterminated conditional directive",
            ));
        }
        st.include_stack.pop();
    }

    fn do_define(&mut self, rest: &str, file: &str, line: usize, st: &mut State) {
        let text = rest.strip_prefix("define").unwrap_or("").trim_start();
        let Some(name_end) = text.find(|c: char| !(c == '_' || c.is_ascii_alphanumeric())) else {
            if valid_ident(text) {
                self.macros
                    .insert(text.to_owned(), Macro::Object("1".into()));
            }
            return;
        };
        let name = &text[..name_end];
        if !valid_ident(name) {
            st.errors
                .push(Diagnostic::new(file, line, 1, "invalid macro name"));
            return;
        }
        let tail = &text[name_end..];
        if tail.starts_with('(') {
            let Some(close) = tail.find(')') else {
                st.errors.push(Diagnostic::new(
                    file,
                    line,
                    1,
                    "unterminated macro parameter list",
                ));
                return;
            };
            let params_text = &tail[1..close];
            let mut params = Vec::new();
            let mut variadic = false;
            for raw in params_text.split(',') {
                let p = raw.trim();
                if p == "..." {
                    variadic = true;
                    continue;
                }
                if !p.is_empty() {
                    if !valid_ident(p) || params.contains(&p.to_owned()) {
                        st.errors
                            .push(Diagnostic::new(file, line, 1, "invalid macro parameter"));
                        return;
                    }
                    params.push(p.to_owned());
                }
            }
            self.macros.insert(
                name.to_owned(),
                Macro::Function {
                    params,
                    variadic,
                    body: tail[close + 1..].trim().to_owned(),
                },
            );
        } else {
            self.macros
                .insert(name.to_owned(), Macro::Object(tail.trim().to_owned()));
        }
    }

    fn do_include(&mut self, rest: &str, file: &str, line: usize, depth: usize, st: &mut State) {
        let text = rest.strip_prefix("include").unwrap_or("").trim_start();
        let (name, system) = if let Some(t) = text.strip_prefix('"').and_then(|x| x.split_once('"'))
        {
            (t.0.to_owned(), false)
        } else if let Some(t) = text.strip_prefix('<').and_then(|x| x.split_once('>')) {
            (t.0.to_owned(), true)
        } else {
            st.errors
                .push(Diagnostic::new(file, line, 1, "malformed #include"));
            return;
        };
        match self.resolver.resolve(&name, file, system) {
            Ok(Some((include_file, source))) => {
                self.process_file(&source, &include_file, depth + 1, st);
            }
            Ok(None) => st.errors.push(Diagnostic::new(
                file,
                line,
                1,
                format!("include not found: {name}"),
            )),
            Err(message) => st.errors.push(Diagnostic::new(
                file,
                line,
                1,
                format!("include error: {message}"),
            )),
        }
    }

    fn eval_expr(&mut self, expr: &str, file: &str, line: usize, st: &mut State) -> bool {
        let mut replaced = String::new();
        let mut chars = expr.chars().peekable();
        while let Some(c) = chars.next() {
            if c == 'd' && chars.clone().collect::<String>().starts_with("efined") {
                for _ in 0..6 {
                    chars.next();
                }
                while chars.peek().is_some_and(|c| c.is_whitespace()) {
                    chars.next();
                }
                let paren = chars.next_if_eq(&'(').is_some();
                let mut name = String::new();
                while let Some(&c) = chars.peek() {
                    if c == '_' || c.is_ascii_alphanumeric() {
                        name.push(c);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if paren {
                    while chars.next().is_some_and(|c| c != ')') {}
                }
                replaced.push_str(if self.macros.contains_key(&name) {
                    "1"
                } else {
                    "0"
                });
            } else {
                replaced.push(c);
            }
        }
        let mut ident_free = String::new();
        let chars: Vec<char> = replaced.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == '_' || chars[i].is_ascii_alphabetic() {
                let start = i;
                while i < chars.len() && (chars[i] == '_' || chars[i].is_ascii_alphanumeric()) {
                    i += 1
                }
                let name: String = chars[start..i].iter().collect();
                match self.macros.get(&name) {
                    Some(Macro::Object(body)) => ident_free.push_str(body),
                    _ => ident_free.push('0'),
                }
            } else {
                ident_free.push(chars[i]);
                i += 1;
            }
        }
        let value = eval_int(&ident_free).unwrap_or_else(|| {
            st.errors.push(Diagnostic::new(
                file,
                line,
                1,
                "invalid preprocessing expression",
            ));
            0
        });
        value != 0
    }

    fn expand_tokens(
        &mut self,
        input: &[PpTok],
        file: &str,
        line: usize,
        st: &mut State,
        depth: usize,
    ) -> Vec<PpTok> {
        if depth >= MAX_EXPANSION {
            st.errors.push(Diagnostic::new(
                file,
                line,
                1,
                "macro expansion depth limit",
            ));
            return input.to_vec();
        }
        let mut out = Vec::new();
        let mut i = 0;
        while i < input.len() {
            let PpTok::Ident(name) = &input[i] else {
                out.push(input[i].clone());
                i += 1;
                continue;
            };
            if name == "__LINE__" {
                out.push(PpTok::Number(line.to_string()));
                i += 1;
                continue;
            }
            if name == "__FILE__" {
                out.push(PpTok::Str(format!("\"{file}\"")));
                i += 1;
                continue;
            }
            let Some(mac) = self.macros.get(name).cloned() else {
                out.push(input[i].clone());
                i += 1;
                continue;
            };
            if st.expanding.contains(name) {
                out.push(input[i].clone());
                i += 1;
                continue;
            }
            match mac {
                Macro::Object(body) => {
                    st.expanding.insert(name.clone());
                    let expanded = self.expand_tokens(&lex_line(&body), file, line, st, depth + 1);
                    st.expanding.remove(name);
                    out.extend(expanded);
                    i += 1;
                }
                Macro::Function {
                    params,
                    variadic,
                    body,
                } => {
                    let mut j = i + 1;
                    if !matches!(input.get(j), Some(PpTok::Punct(p)) if p == "(") {
                        out.push(input[i].clone());
                        i += 1;
                        continue;
                    }
                    let mut args: Vec<Vec<PpTok>> = vec![Vec::new()];
                    let mut nest = 0usize;
                    j += 1;
                    let mut closed = false;
                    while j < input.len() {
                        match &input[j] {
                            PpTok::Punct(p) if p == "(" => {
                                nest += 1;
                                args.last_mut().unwrap().push(input[j].clone());
                            }
                            PpTok::Punct(p) if p == ")" && nest == 0 => {
                                closed = true;
                                j += 1;
                                break;
                            }
                            PpTok::Punct(p) if p == ")" => {
                                nest -= 1;
                                args.last_mut().unwrap().push(input[j].clone());
                            }
                            PpTok::Punct(p) if p == "," && nest == 0 => args.push(Vec::new()),
                            _ => args.last_mut().unwrap().push(input[j].clone()),
                        }
                        j += 1;
                    }
                    if !closed
                        || args.len() < params.len()
                        || (!variadic && args.len() > params.len())
                    {
                        st.errors.push(Diagnostic::new(
                            file,
                            line,
                            1,
                            format!("wrong macro argument count for {name}"),
                        ));
                        i += 1;
                        continue;
                    }
                    let body_toks = lex_line(&body);
                    let mut substituted = Vec::new();
                    let mut k = 0;
                    while k < body_toks.len() {
                        if matches!(body_toks.get(k), Some(PpTok::Punct(p)) if p == "#")
                            && let Some(PpTok::Ident(param)) = body_toks.get(k + 1)
                            && let Some(index) = params.iter().position(|p| p == param)
                        {
                            substituted.push(PpTok::Str(format!(
                                "\"{}\"",
                                untok(&args[index])
                                    .replace('\\', "\\\\")
                                    .replace('"', "\\\"")
                            )));
                            k += 2;
                            continue;
                        }
                        if matches!(body_toks.get(k), Some(PpTok::Punct(p)) if p == "##") {
                            let replacement = substituted.pop();
                            let mut next = body_toks.get(k + 1).cloned();
                            if let Some(PpTok::Ident(param)) = &next
                                && let Some(index) = params.iter().position(|p| p == param)
                            {
                                next = args[index].first().cloned();
                            }
                            let pasted = format!(
                                "{}{}",
                                replacement.map(|t| tok_text(&t)).unwrap_or_default(),
                                next.map(|t| tok_text(&t)).unwrap_or_default()
                            );
                            substituted.push(if valid_ident(&pasted) {
                                PpTok::Ident(pasted)
                            } else {
                                PpTok::Other('?')
                            });
                            k += 2;
                            continue;
                        }
                        if let PpTok::Ident(param) = &body_toks[k]
                            && let Some(index) = params.iter().position(|p| p == param)
                        {
                            substituted.extend(self.expand_tokens(
                                &args[index],
                                file,
                                line,
                                st,
                                depth + 1,
                            ));
                        } else {
                            substituted.push(body_toks[k].clone());
                        }
                        k += 1;
                    }
                    st.expanding.insert(name.clone());
                    let expanded = self.expand_tokens(&substituted, file, line, st, depth + 1);
                    st.expanding.remove(name);
                    out.extend(expanded);
                    i = j;
                }
            }
        }
        out
    }
}

struct State {
    out: String,
    errors: Vec<Diagnostic>,
    include_stack: Vec<String>,
    expanding: BTreeSet<String>,
}

fn valid_ident(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .enumerate()
            .all(|(i, c)| c == '_' || c.is_ascii_alphanumeric() && (i > 0 || !c.is_ascii_digit()))
}
fn logical_lines(source: &str) -> Vec<&str> {
    source.lines().collect()
}
fn lex_line(line: &str) -> Vec<PpTok> {
    let chars: Vec<char> = line.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '_' || c.is_ascii_alphabetic() {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i] == '_' || chars[i].is_ascii_alphanumeric()) {
                i += 1
            }
            out.push(PpTok::Ident(chars[start..i].iter().collect()));
        } else if c.is_ascii_digit()
            || c == '.' && chars.get(i + 1).is_some_and(|c| c.is_ascii_digit())
        {
            let start = i;
            i += 1;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || matches!(chars[i], '.' | '_' | '\''))
            {
                i += 1
            }
            out.push(PpTok::Number(chars[start..i].iter().collect()));
        } else if c == '"' || c == '\'' {
            let quote = c;
            let start = i;
            i += 1;
            while i < chars.len() {
                let x = chars[i];
                i += 1;
                if x == '\\' {
                    i += 1
                } else if x == quote {
                    break;
                }
            }
            out.push(PpTok::Str(chars[start..i].iter().collect()));
        } else {
            let two: String = chars.get(i..i + 2).unwrap_or(&[]).iter().collect();
            if matches!(
                two.as_str(),
                "##" | "&&"
                    | "||"
                    | "=="
                    | "!="
                    | "<="
                    | ">="
                    | "<<"
                    | ">>"
                    | "+="
                    | "-="
                    | "*="
                    | "/="
                    | "%="
                    | "&="
                    | "|="
                    | "^="
                    | "++"
                    | "--"
                    | "->"
            ) {
                out.push(PpTok::Punct(two));
                i += 2;
            } else {
                out.push(PpTok::Punct(c.to_string()));
                i += 1;
            }
        }
    }
    out
}
fn tok_text(t: &PpTok) -> String {
    match t {
        PpTok::Ident(s) | PpTok::Number(s) | PpTok::Str(s) | PpTok::Punct(s) => s.clone(),
        PpTok::Other(c) => c.to_string(),
    }
}
fn untok(tokens: &[PpTok]) -> String {
    let mut out = String::new();
    for t in tokens {
        let text = tok_text(t);
        if out.is_empty() {
            out.push_str(&text);
            continue;
        }
        let last = out.chars().last().unwrap();
        let first = text.chars().next().unwrap_or(' ');
        let word = |c: char| c == '_' || c.is_ascii_alphanumeric();
        if word(last) && word(first) {
            out.push(' ')
        }
        out.push_str(&text);
    }
    out
}

pub fn eval_int(expr: &str) -> Option<i64> {
    struct P<'a> {
        b: &'a [u8],
        i: usize,
    }
    impl P<'_> {
        fn ws(&mut self) {
            while self.b.get(self.i).is_some_and(u8::is_ascii_whitespace) {
                self.i += 1
            }
        }
        fn eat(&mut self, s: &str) -> bool {
            self.ws();
            if self.b[self.i..].starts_with(s.as_bytes()) {
                self.i += s.len();
                true
            } else {
                false
            }
        }
        fn number(&mut self) -> Option<i64> {
            self.ws();
            let start = self.i;
            while self.b.get(self.i).is_some_and(u8::is_ascii_alphanumeric) {
                self.i += 1
            }
            if start == self.i {
                return None;
            }
            let raw = std::str::from_utf8(&self.b[start..self.i]).ok()?;
            let raw = raw.trim_end_matches(['u', 'U', 'l', 'L']);
            if let Some(x) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
                i64::from_str_radix(x, 16).ok()
            } else {
                raw.parse().ok()
            }
        }
        fn primary(&mut self) -> Option<i64> {
            if self.eat("(") {
                let v = self.or()?;
                self.eat(")").then_some(v)
            } else if self.eat("!") {
                Some((self.primary()? == 0) as i64)
            } else if self.eat("~") {
                Some(!self.primary()?)
            } else if self.eat("+") {
                self.primary()
            } else if self.eat("-") {
                self.primary()?.checked_neg()
            } else {
                self.number()
            }
        }
        fn binary(&mut self, min: u8) -> Option<i64> {
            let mut left = self.primary()?;
            loop {
                self.ws();
                let rest = std::str::from_utf8(&self.b[self.i..]).ok()?;
                let (op, prec) = [
                    ("||", 1),
                    ("&&", 2),
                    ("|", 3),
                    ("^", 4),
                    ("&", 5),
                    ("==", 6),
                    ("!=", 6),
                    ("<=", 7),
                    (">=", 7),
                    ("<", 7),
                    (">", 7),
                    ("<<", 8),
                    (">>", 8),
                    ("+", 9),
                    ("-", 9),
                    ("*", 10),
                    ("/", 10),
                    ("%", 10),
                ]
                .into_iter()
                .find(|(op, _)| rest.starts_with(op))
                .unwrap_or(("", 0));
                if prec < min || prec == 0 {
                    return Some(left);
                }
                self.i += op.len();
                let right = self.binary(prec + 1)?;
                left = match op {
                    "+" => left.checked_add(right)?,
                    "-" => left.checked_sub(right)?,
                    "*" => left.checked_mul(right)?,
                    "/" => {
                        if right == 0 {
                            return None;
                        } else {
                            left.checked_div(right)?
                        }
                    }
                    "%" => {
                        if right == 0 {
                            return None;
                        } else {
                            left.checked_rem(right)?
                        }
                    }
                    "<<" => left.checked_shl((right & 63) as u32)?,
                    ">>" => left.checked_shr((right & 63) as u32)?,
                    "<" => (left < right) as i64,
                    ">" => (left > right) as i64,
                    "<=" => (left <= right) as i64,
                    ">=" => (left >= right) as i64,
                    "==" => (left == right) as i64,
                    "!=" => (left != right) as i64,
                    "&" => left & right,
                    "|" => left | right,
                    "^" => left ^ right,
                    "&&" => (left != 0 && right != 0) as i64,
                    "||" => (left != 0 || right != 0) as i64,
                    _ => return None,
                };
            }
        }
        fn or(&mut self) -> Option<i64> {
            self.binary(1)
        }
    }
    let mut p = P {
        b: expr.as_bytes(),
        i: 0,
    };
    let value = p.or()?;
    p.ws();
    (p.i == expr.len()).then_some(value)
}
