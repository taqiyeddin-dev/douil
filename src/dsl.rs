//! Human DSL parser: text -> rule AST, 1:1, no folding, no type
//! checking (that is `Plan::compile`'s job). Grammar and rationale:
//! `DSL_DESIGN.md` in the repository. The input is untrusted, so
//! resource limits are enforced during parsing, before any unbounded
//! structure exists, and error messages never echo raw input.

use crate::ast::{Expr, Filter, ParamDef, ParamType, RuleSet, Term, AST_VERSION};
use crate::error::{Error, Result};
use std::collections::VecDeque;

const MAX_INPUT_BYTES: usize = 256 * 1024;
const MAX_IDENT_BYTES: usize = 128;
const MAX_STRING_BYTES: usize = 1024;
const MAX_NUMBER_CHARS: usize = 64;
const MAX_MEMBERS: usize = 1024;
const MAX_BUILT_NODES: usize = 4096;
const MAX_BUILT_DEPTH: usize = 64;
const MAX_NESTING: usize = 128;
const SUPPORTED_DSL_VERSION: u64 = 1;

type BinaryMake = fn(Box<Expr>, Box<Expr>) -> Expr;

const KEYWORDS: &[&str] = &[
    "dsl_version",
    "ruleset",
    "version",
    "param",
    "filter",
    "term",
    "weight",
    "number",
    "timestamp",
    "category_set",
    "in",
    "if",
    "then",
    "else",
    "and",
    "or",
    "not",
    "true",
    "false",
];

const FUNCTIONS: &[&str] = &[
    "is_missing",
    "abs",
    "min",
    "max",
    "clamp",
    "saturate",
    "log1p",
    "decay",
    "recency",
    "field",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Pos {
    line: usize,
    column: usize,
    offset: usize,
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Str(String),
    /// Parsed value plus raw spelling (for `dsl_version` checks and
    /// error descriptions).
    Number(f64, String),
    LBrace,
    RBrace,
    LParen,
    RParen,
    Colon,
    Semi,
    Comma,
    Dollar,
    Plus,
    Minus,
    Star,
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
    Eof,
}

impl Tok {
    /// Short, safe description for error messages: kind plus at most
    /// 32 escaped characters, never raw control/bidi/format text.
    fn describe(&self) -> String {
        match self {
            Tok::Ident(name) => format!("identifier '{}'", sanitize(name)),
            Tok::Str(value) => format!("string \"{}\"", sanitize(value)),
            Tok::Number(_, raw) => format!("number '{}'", sanitize(raw)),
            Tok::LBrace => "'{'".into(),
            Tok::RBrace => "'}'".into(),
            Tok::LParen => "'('".into(),
            Tok::RParen => "')'".into(),
            Tok::Colon => "':'".into(),
            Tok::Semi => "';'".into(),
            Tok::Comma => "','".into(),
            Tok::Dollar => "'$'".into(),
            Tok::Plus => "'+'".into(),
            Tok::Minus => "'-'".into(),
            Tok::Star => "'*'".into(),
            Tok::EqEq => "'=='".into(),
            Tok::NotEq => "'!='".into(),
            Tok::Lt => "'<'".into(),
            Tok::Le => "'<='".into(),
            Tok::Gt => "'>'".into(),
            Tok::Ge => "'>='".into(),
            Tok::Eof => "end of input".into(),
        }
    }

    fn is_keyword(&self, word: &str) -> bool {
        matches!(self, Tok::Ident(name) if name == word)
    }
}

fn is_forbidden_char(c: char) -> bool {
    matches!(c,
        '\u{0000}'..='\u{001f}'
        | '\u{007f}'..='\u{009f}'
        | '\u{061c}' | '\u{200e}' | '\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2066}'..='\u{2069}'
        | '\u{200b}'..='\u{200d}'
        | '\u{feff}')
}

fn sanitize(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().take(32) {
        if is_forbidden_char(c) || c == '"' || c == '\\' {
            out.push_str(&format!("\\u{{{:x}}}", c as u32));
        } else {
            out.push(c);
        }
    }
    if text.chars().count() > 32 {
        out.push_str("...");
    }
    out
}

fn err_at(pos: Pos, message: impl Into<String>) -> Error {
    Error::InvalidDsl {
        line: pos.line,
        column: pos.column,
        offset: pos.offset,
        message: message.into(),
    }
}

// ---------------------------------------------------------------- lexer ----

struct Lexer {
    chars: Vec<(usize, char)>,
    idx: usize,
    line: usize,
    column: usize,
    input_len: usize,
    /// Bytes stripped before lexing (a leading BOM), so reported
    /// offsets are into the original input.
    base_offset: usize,
}

impl Lexer {
    fn new(text: &str, base_offset: usize) -> Lexer {
        Lexer {
            chars: text.char_indices().collect(),
            idx: 0,
            line: 1,
            column: 1,
            input_len: text.len() + base_offset,
            base_offset,
        }
    }

    fn pos(&self) -> Pos {
        Pos {
            line: self.line,
            column: self.column,
            offset: self
                .chars
                .get(self.idx)
                .map(|(offset, _)| *offset + self.base_offset)
                .unwrap_or(self.input_len),
        }
    }

    fn peek_char(&self) -> Option<char> {
        self.chars.get(self.idx).map(|(_, c)| *c)
    }

    fn peek_char_at(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.idx + ahead).map(|(_, c)| *c)
    }

    /// Advance one scalar, maintaining 1-based line/column. CR, LF,
    /// and CRLF each end a line exactly once.
    fn bump(&mut self) -> Option<char> {
        let c = self.peek_char()?;
        self.idx += 1;
        match c {
            '\r' => {
                if self.peek_char() == Some('\n') {
                    self.idx += 1;
                }
                self.line += 1;
                self.column = 1;
            }
            '\n' => {
                self.line += 1;
                self.column = 1;
            }
            _ => self.column += 1,
        }
        Some(c)
    }

    fn skip_whitespace_and_comments(&mut self) -> Result<()> {
        loop {
            match self.peek_char() {
                Some(' ' | '\t' | '\r' | '\n') => {
                    self.bump();
                }
                Some('/') if self.peek_char_at(1) == Some('/') => {
                    self.bump();
                    self.bump();
                    while let Some(c) = self.peek_char() {
                        if c == '\n' || c == '\r' {
                            break;
                        }
                        if c != '\t' && is_forbidden_char(c) {
                            return Err(err_at(
                                self.pos(),
                                "control, bidi, or zero-width character is not allowed in a comment",
                            ));
                        }
                        self.bump();
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn next_token(&mut self) -> Result<(Tok, Pos)> {
        self.skip_whitespace_and_comments()?;
        let start = self.pos();
        let Some(c) = self.peek_char() else {
            return Ok((Tok::Eof, start));
        };
        let tok = match c {
            '{' => self.single(Tok::LBrace),
            '}' => self.single(Tok::RBrace),
            '(' => self.single(Tok::LParen),
            ')' => self.single(Tok::RParen),
            ':' => self.single(Tok::Colon),
            ';' => self.single(Tok::Semi),
            ',' => self.single(Tok::Comma),
            '$' => self.single(Tok::Dollar),
            '+' => self.single(Tok::Plus),
            '-' => self.single(Tok::Minus),
            '*' => self.single(Tok::Star),
            '=' => {
                self.bump();
                if self.peek_char() == Some('=') {
                    self.bump();
                    Tok::EqEq
                } else {
                    return Err(err_at(start, "expected '==', found single '='"));
                }
            }
            '!' => {
                self.bump();
                if self.peek_char() == Some('=') {
                    self.bump();
                    Tok::NotEq
                } else {
                    return Err(err_at(
                        start,
                        "expected '!=', found single '!'; negation is 'not'",
                    ));
                }
            }
            '<' => {
                self.bump();
                if self.peek_char() == Some('=') {
                    self.bump();
                    Tok::Le
                } else {
                    Tok::Lt
                }
            }
            '>' => {
                self.bump();
                if self.peek_char() == Some('=') {
                    self.bump();
                    Tok::Ge
                } else {
                    Tok::Gt
                }
            }
            '/' => {
                return Err(err_at(
                    start,
                    "douil has no division operator; use saturate, log1p, or clamp for normalization",
                ));
            }
            '"' => Tok::Str(self.lex_string(start)?),
            c if c.is_ascii_alphabetic() || c == '_' => Tok::Ident(self.lex_ident(start)?),
            c if c.is_ascii_digit()
                || (c == '.' && self.peek_char_at(1).is_some_and(|d| d.is_ascii_digit())) =>
            {
                let (value, raw) = self.lex_number(start)?;
                Tok::Number(value, raw)
            }
            _ => {
                return Err(err_at(
                    start,
                    format!("unexpected character U+{:04X}", c as u32),
                ));
            }
        };
        Ok((tok, start))
    }

    fn single(&mut self, tok: Tok) -> Tok {
        self.bump();
        tok
    }

    fn lex_ident(&mut self, start: Pos) -> Result<String> {
        let mut name = String::new();
        while let Some(c) = self.peek_char() {
            if c.is_ascii_alphanumeric() || c == '_' {
                name.push(c);
                self.bump();
                if name.len() > MAX_IDENT_BYTES {
                    return Err(err_at(
                        start,
                        format!("identifier exceeds {MAX_IDENT_BYTES} bytes"),
                    ));
                }
            } else {
                break;
            }
        }
        Ok(name)
    }

    fn lex_string(&mut self, start: Pos) -> Result<String> {
        self.bump(); // opening quote
        let mut value = String::new();
        loop {
            let Some(c) = self.peek_char() else {
                return Err(err_at(start, "unterminated string literal"));
            };
            match c {
                '"' => {
                    self.bump();
                    return Ok(value);
                }
                '\n' | '\r' => {
                    return Err(err_at(
                        start,
                        "unterminated string literal; use \\n for a newline",
                    ));
                }
                '\\' => {
                    self.bump();
                    let esc_pos = self.pos();
                    let Some(esc) = self.peek_char() else {
                        return Err(err_at(start, "unterminated string literal"));
                    };
                    let decoded = match esc {
                        '"' => '"',
                        '\\' => '\\',
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        'u' => {
                            self.bump();
                            if self.peek_char() != Some('{') {
                                return Err(err_at(esc_pos, "expected '\\u{XXXXXX}' escape"));
                            }
                            self.bump();
                            let mut digits = String::new();
                            while let Some(d) = self.peek_char() {
                                if d == '}' {
                                    break;
                                }
                                if !d.is_ascii_hexdigit() || digits.len() >= 6 {
                                    return Err(err_at(
                                        esc_pos,
                                        "invalid '\\u{...}' escape: 1-6 hex digits",
                                    ));
                                }
                                digits.push(d);
                                self.bump();
                            }
                            if self.peek_char() != Some('}') || digits.is_empty() {
                                return Err(err_at(
                                    esc_pos,
                                    "invalid '\\u{...}' escape: 1-6 hex digits",
                                ));
                            }
                            self.bump();
                            let code = u32::from_str_radix(&digits, 16).unwrap_or(0x110000);
                            match char::from_u32(code) {
                                Some(ch) => {
                                    // Already consumed through '}'; do not
                                    // bump again below.
                                    self.push_string_char(&mut value, ch, start)?;
                                    continue;
                                }
                                None => {
                                    return Err(err_at(
                                        esc_pos,
                                        "escape is not a valid Unicode scalar value",
                                    ));
                                }
                            }
                        }
                        _ => {
                            return Err(err_at(
                                esc_pos,
                                "unknown escape; supported: \\\" \\\\ \\n \\r \\t \\u{XXXXXX}",
                            ));
                        }
                    };
                    self.bump();
                    self.push_string_char(&mut value, decoded, start)?;
                }
                _ => {
                    self.bump();
                    self.push_string_char(&mut value, c, start)?;
                }
            }
        }
    }

    fn push_string_char(&self, value: &mut String, c: char, start: Pos) -> Result<()> {
        if is_forbidden_char(c) {
            return Err(err_at(
                start,
                "control, bidi, or zero-width character is not allowed in a name or label",
            ));
        }
        value.push(c);
        if value.len() > MAX_STRING_BYTES {
            return Err(err_at(
                start,
                format!("string literal exceeds {MAX_STRING_BYTES} bytes"),
            ));
        }
        Ok(())
    }

    fn lex_number(&mut self, start: Pos) -> Result<(f64, String)> {
        let mut raw = String::new();
        let take = |lexer: &mut Lexer, raw: &mut String| -> Result<()> {
            if let Some(c) = lexer.peek_char() {
                raw.push(c);
                lexer.bump();
                if raw.len() > MAX_NUMBER_CHARS {
                    return Err(err_at(
                        start,
                        format!("number literal exceeds {MAX_NUMBER_CHARS} characters"),
                    ));
                }
            }
            Ok(())
        };
        while self.peek_char().is_some_and(|c| c.is_ascii_digit()) {
            take(self, &mut raw)?;
        }
        if self.peek_char() == Some('.') && self.peek_char_at(1).is_some_and(|c| c.is_ascii_digit())
        {
            take(self, &mut raw)?; // '.'
            while self.peek_char().is_some_and(|c| c.is_ascii_digit()) {
                take(self, &mut raw)?;
            }
        }
        if matches!(self.peek_char(), Some('e' | 'E')) {
            // Only an exponent if digits follow (after optional sign);
            // otherwise it is a malformed literal, not a field name.
            let mut ahead = 1;
            if matches!(self.peek_char_at(ahead), Some('+' | '-')) {
                ahead += 1;
            }
            if !self.peek_char_at(ahead).is_some_and(|c| c.is_ascii_digit()) {
                return Err(err_at(
                    start,
                    "malformed number literal: exponent has no digits",
                ));
            }
            take(self, &mut raw)?; // e/E
            if matches!(self.peek_char(), Some('+' | '-')) {
                take(self, &mut raw)?;
            }
            while self.peek_char().is_some_and(|c| c.is_ascii_digit()) {
                take(self, &mut raw)?;
            }
        }
        if self
            .peek_char()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(err_at(start, "malformed number literal"));
        }
        let value: f64 = raw
            .parse()
            .map_err(|_| err_at(start, "malformed number literal"))?;
        if value.is_infinite() {
            return Err(err_at(
                start,
                "number literal overflows f64; constants must be finite",
            ));
        }
        Ok((value, raw))
    }
}

// --------------------------------------------------------------- parser ----

/// An expression plus its constructed tree depth, so the depth cap is
/// enforced as nodes are built, not after an unbounded tree exists.
struct PExpr {
    expr: Expr,
    depth: usize,
}

struct Parser {
    lexer: Lexer,
    buffer: VecDeque<(Tok, Pos)>,
    nodes: usize,
    nesting: usize,
}

pub fn parse(text: &str) -> Result<RuleSet> {
    if text.len() > MAX_INPUT_BYTES {
        return Err(err_at(
            Pos {
                line: 1,
                column: 1,
                offset: 0,
            },
            format!("input exceeds {MAX_INPUT_BYTES} bytes"),
        ));
    }
    let (text, base_offset) = match text.strip_prefix('\u{feff}') {
        Some(rest) => (rest, '\u{feff}'.len_utf8()),
        None => (text, 0),
    };
    let mut parser = Parser {
        lexer: Lexer::new(text, base_offset),
        buffer: VecDeque::new(),
        nodes: 0,
        nesting: 0,
    };
    parser.document()
}

impl Parser {
    fn peek(&mut self) -> Result<&(Tok, Pos)> {
        self.peek_at(0)
    }

    fn peek_at(&mut self, ahead: usize) -> Result<&(Tok, Pos)> {
        while self.buffer.len() <= ahead {
            let token = self.lexer.next_token()?;
            let is_eof = token.0 == Tok::Eof;
            self.buffer.push_back(token);
            if is_eof {
                break;
            }
        }
        Ok(&self.buffer[ahead.min(self.buffer.len() - 1)])
    }

    fn bump(&mut self) -> Result<(Tok, Pos)> {
        self.peek()?;
        Ok(self.buffer.pop_front().unwrap())
    }

    fn at_keyword(&mut self, word: &str) -> Result<bool> {
        Ok(self.peek()?.0.is_keyword(word))
    }

    fn expect_keyword(&mut self, word: &str) -> Result<Pos> {
        let (tok, pos) = self.bump()?;
        if tok.is_keyword(word) {
            Ok(pos)
        } else {
            Err(err_at(
                pos,
                format!("expected '{word}', found {}", tok.describe()),
            ))
        }
    }

    fn expect(&mut self, want: &Tok, what: &str) -> Result<Pos> {
        let (tok, pos) = self.bump()?;
        if &tok == want {
            Ok(pos)
        } else if *want == Tok::Semi {
            Err(err_at(
                pos,
                format!("expected ';' after {what}, found {}", tok.describe()),
            ))
        } else {
            Err(err_at(
                pos,
                format!("expected {what}, found {}", tok.describe()),
            ))
        }
    }

    fn expect_string(&mut self, what: &str) -> Result<String> {
        let (tok, pos) = self.bump()?;
        match tok {
            Tok::Str(value) => Ok(value),
            other => Err(err_at(
                pos,
                format!(
                    "expected {what} as a quoted string, found {}",
                    other.describe()
                ),
            )),
        }
    }

    fn enter(&mut self, pos: Pos) -> Result<()> {
        self.nesting += 1;
        if self.nesting > MAX_NESTING {
            return Err(err_at(
                pos,
                format!("syntactic nesting exceeds {MAX_NESTING}"),
            ));
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.nesting -= 1;
    }

    fn node(&mut self, pos: Pos, expr: Expr, depth: usize) -> Result<PExpr> {
        self.nodes += 1;
        if self.nodes > MAX_BUILT_NODES {
            return Err(err_at(
                pos,
                format!("expression nodes constructed exceed {MAX_BUILT_NODES}"),
            ));
        }
        if depth > MAX_BUILT_DEPTH {
            return Err(err_at(
                pos,
                format!("expression depth constructed exceeds {MAX_BUILT_DEPTH}"),
            ));
        }
        Ok(PExpr { expr, depth })
    }

    fn leaf(&mut self, pos: Pos, expr: Expr) -> Result<PExpr> {
        self.node(pos, expr, 1)
    }

    fn unary(
        &mut self,
        pos: Pos,
        make: impl FnOnce(Box<Expr>) -> Expr,
        inner: PExpr,
    ) -> Result<PExpr> {
        let depth = inner.depth + 1;
        self.node(pos, make(Box::new(inner.expr)), depth)
    }

    fn binary(
        &mut self,
        pos: Pos,
        make: impl FnOnce(Box<Expr>, Box<Expr>) -> Expr,
        left: PExpr,
        right: PExpr,
    ) -> Result<PExpr> {
        let depth = left.depth.max(right.depth) + 1;
        self.node(pos, make(Box::new(left.expr), Box::new(right.expr)), depth)
    }

    // ------------------------------------------------------------ document

    fn document(&mut self) -> Result<RuleSet> {
        if self.at_keyword("dsl_version")? {
            self.bump()?;
            let (tok, pos) = self.bump()?;
            let Tok::Number(_, raw) = tok else {
                return Err(err_at(
                    pos,
                    format!("expected dsl_version integer, found {}", tok.describe()),
                ));
            };
            let valid_spelling = raw.len() <= 9
                && raw.bytes().all(|b| b.is_ascii_digit())
                && (raw.len() == 1 || !raw.starts_with('0'));
            if !valid_spelling {
                return Err(err_at(
                    pos,
                    "dsl_version must be an integer of at most 9 digits with no sign or leading zeros",
                ));
            }
            let version: u64 = raw.parse().unwrap_or(u64::MAX);
            if version != SUPPORTED_DSL_VERSION {
                return Err(err_at(
                    pos,
                    format!(
                        "unsupported dsl_version {version}; this build supports {SUPPORTED_DSL_VERSION}"
                    ),
                ));
            }
            self.expect(&Tok::Semi, "dsl_version directive")?;
        }
        let rules = self.ruleset()?;
        let (tok, pos) = self.bump()?;
        if tok != Tok::Eof {
            return Err(err_at(
                pos,
                format!(
                    "expected end of input after rule set, found {}",
                    tok.describe()
                ),
            ));
        }
        rules.validate_structure()?;
        Ok(rules)
    }

    fn ruleset(&mut self) -> Result<RuleSet> {
        self.expect_keyword("ruleset")?;
        let name = self.expect_string("rule set name")?;
        self.expect_keyword("version")?;
        let version = self.expect_string("rule set version")?;
        let brace_pos = self.expect(&Tok::LBrace, "'{'")?;
        let mut params = Vec::new();
        let mut filters = Vec::new();
        let mut terms = Vec::new();
        let mut members = 0usize;
        loop {
            let (tok, pos) = self.peek()?.clone();
            match &tok {
                Tok::RBrace => {
                    self.bump()?;
                    break;
                }
                Tok::Eof => {
                    return Err(err_at(brace_pos, "missing '}' for rule set opened here"));
                }
                Tok::Ident(word) if word == "dsl_version" => {
                    return Err(err_at(
                        pos,
                        "dsl_version must be the first statement and appear once",
                    ));
                }
                Tok::Ident(word) if word == "param" => {
                    members += 1;
                    self.check_members(pos, members)?;
                    params.push(self.param_decl()?);
                }
                Tok::Ident(word) if word == "filter" => {
                    members += 1;
                    self.check_members(pos, members)?;
                    filters.push(self.filter_decl()?);
                }
                Tok::Ident(word) if word == "term" => {
                    members += 1;
                    self.check_members(pos, members)?;
                    terms.push(self.term_decl()?);
                }
                other => {
                    return Err(err_at(
                        pos,
                        format!(
                            "expected 'param', 'filter', 'term', or '}}', found {}",
                            other.describe()
                        ),
                    ));
                }
            }
        }
        Ok(RuleSet {
            ast_version: AST_VERSION,
            name,
            version,
            params,
            filters,
            terms,
        })
    }

    fn check_members(&self, pos: Pos, members: usize) -> Result<()> {
        if members > MAX_MEMBERS {
            Err(err_at(pos, format!("members exceed {MAX_MEMBERS}")))
        } else {
            Ok(())
        }
    }

    fn param_decl(&mut self) -> Result<ParamDef> {
        self.bump()?; // param
        let name = self.expect_ident("parameter name")?;
        self.expect(&Tok::Colon, "':'")?;
        let (tok, pos) = self.bump()?;
        let param_type = match &tok {
            Tok::Ident(word) if word == "number" => ParamType::Number,
            Tok::Ident(word) if word == "timestamp" => ParamType::Timestamp,
            Tok::Ident(word) if word == "category_set" => ParamType::CategorySet,
            other => {
                return Err(err_at(
                    pos,
                    format!(
                        "expected parameter type 'number', 'timestamp', or 'category_set', found {}",
                        other.describe()
                    ),
                ));
            }
        };
        self.expect(&Tok::Semi, "parameter declaration")?;
        Ok(ParamDef { name, param_type })
    }

    fn filter_decl(&mut self) -> Result<Filter> {
        self.bump()?; // filter
        let name = self.expect_string("filter name")?;
        self.expect(&Tok::Colon, "':'")?;
        let expr = self.expr()?.expr;
        self.expect(&Tok::Semi, "filter declaration")?;
        Ok(Filter { name, expr })
    }

    fn term_decl(&mut self) -> Result<Term> {
        self.bump()?; // term
        let name = self.expect_string("term name")?;
        self.expect_keyword("weight")?;
        let weight = self.signed_number("term weight")?;
        self.expect(&Tok::Colon, "':'")?;
        let expr = self.expr()?.expr;
        self.expect(&Tok::Semi, "term declaration")?;
        Ok(Term { name, weight, expr })
    }

    /// An identifier that may name a field/parameter: not a keyword.
    fn expect_ident(&mut self, what: &str) -> Result<String> {
        let (tok, pos) = self.bump()?;
        match tok {
            Tok::Ident(name) if KEYWORDS.contains(&name.as_str()) => Err(err_at(
                pos,
                format!("keyword '{name}' cannot be used as a {what}"),
            )),
            Tok::Ident(name) => Ok(name),
            other => Err(err_at(
                pos,
                format!("expected {what}, found {}", other.describe()),
            )),
        }
    }

    /// Bare `f64` position: optional `-` is literal syntax, no node.
    fn signed_number(&mut self, what: &str) -> Result<f64> {
        let negative = if self.peek()?.0 == Tok::Minus {
            self.bump()?;
            true
        } else {
            false
        };
        let (tok, pos) = self.bump()?;
        match tok {
            Tok::Number(value, _) => Ok(if negative { -value } else { value }),
            other => Err(err_at(
                pos,
                format!(
                    "{what} must be a number literal fixed in the rule, not an expression or parameter; found {}",
                    other.describe()
                ),
            )),
        }
    }

    // ---------------------------------------------------------- expressions

    fn expr(&mut self) -> Result<PExpr> {
        if self.at_keyword("if")? {
            let (_, pos) = self.bump()?;
            self.enter(pos)?;
            let result = self.if_expr(pos);
            self.leave();
            result
        } else {
            self.parse_bp(2)
        }
    }

    fn if_expr(&mut self, pos: Pos) -> Result<PExpr> {
        let cond = self.parse_bp(2)?;
        self.expect_keyword("then")?;
        let then = self.expr()?;
        self.expect_keyword("else")?;
        let else_ = self.expr()?;
        let depth = cond.depth.max(then.depth).max(else_.depth) + 1;
        self.node(
            pos,
            Expr::If {
                cond: Box::new(cond.expr),
                then: Box::new(then.expr),
                else_: Box::new(else_.expr),
            },
            depth,
        )
    }

    /// Precedence-climbing expression parser. Binding powers:
    /// or 2, and 3, not 4, comparison/category 5, additive 6,
    /// multiplicative 7, unary minus 8. Few frames per nesting level
    /// keeps the nesting cap meaningful on small stacks.
    fn parse_bp(&mut self, min_bp: u8) -> Result<PExpr> {
        // Category forms are comparisons: only where a comparison
        // may appear, never as an arithmetic operand.
        let mut left_is_category = false;
        let mut left = if min_bp <= 5 {
            match self.try_category()? {
                Some(expr) => {
                    left_is_category = true;
                    expr
                }
                None => self.prefix(min_bp)?,
            }
        } else {
            self.prefix(min_bp)?
        };
        loop {
            let (tok, pos) = self.peek()?.clone();
            if tok.is_keyword("in") {
                return Err(err_at(
                    pos,
                    "comparisons do not chain; write 'a < b and b < c'",
                ));
            }
            let (bp, make): (u8, BinaryMake) = match &tok {
                Tok::Ident(w) if w == "or" => (2, |l, r| Expr::Or { left: l, right: r }),
                Tok::Ident(w) if w == "and" => (3, |l, r| Expr::And { left: l, right: r }),
                Tok::EqEq => (5, |l, r| Expr::Eq { left: l, right: r }),
                Tok::NotEq => (5, |l, r| Expr::Ne { left: l, right: r }),
                Tok::Lt => (5, |l, r| Expr::Lt { left: l, right: r }),
                Tok::Le => (5, |l, r| Expr::Le { left: l, right: r }),
                Tok::Gt => (5, |l, r| Expr::Gt { left: l, right: r }),
                Tok::Ge => (5, |l, r| Expr::Ge { left: l, right: r }),
                Tok::Plus => (6, |l, r| Expr::Add { left: l, right: r }),
                Tok::Minus => (6, |l, r| Expr::Sub { left: l, right: r }),
                Tok::Star => (7, |l, r| Expr::Mul { left: l, right: r }),
                _ => break,
            };
            if bp < min_bp {
                break;
            }
            if left_is_category && bp >= 5 {
                return Err(err_at(
                    pos,
                    "a category comparison cannot be an operand or chain; parenthesize it",
                ));
            }
            self.bump()?;
            if bp == 5 {
                if let Tok::Str(_) = self.peek()?.0 {
                    return Err(err_at(
                        pos,
                        "category label comparison needs a bare field on the left: field == \"label\"",
                    ));
                }
            }
            // Left-associative; comparison operands are additive-level.
            let right = self.parse_bp(if bp == 5 { 6 } else { bp + 1 })?;
            left = self.binary(pos, make, left, right)?;
            left_is_category = false;
            if bp == 5 {
                left = self.reject_chained(left)?;
            }
        }
        Ok(left)
    }

    #[inline]
    fn prefix(&mut self, min_bp: u8) -> Result<PExpr> {
        let (tok, pos) = self.peek()?.clone();
        if tok.is_keyword("not") {
            if min_bp > 4 {
                return Err(err_at(pos, "expected expression, found keyword 'not'"));
            }
            self.bump()?;
            self.enter(pos)?;
            let inner = self.parse_bp(4);
            self.leave();
            return self.unary(pos, |expr| Expr::Not { expr }, inner?);
        }
        if tok == Tok::Minus {
            self.bump()?;
            self.enter(pos)?;
            let inner = self.parse_bp(8);
            self.leave();
            return self.unary(pos, |expr| Expr::Neg { expr }, inner?);
        }
        self.primary()
    }

    /// If the upcoming tokens start a category form, returns the
    /// field name and how many tokens precede the operator:
    /// `IDENT` (1) or `field("...")` (4).
    fn category_field_lookahead(&mut self) -> Result<Option<(String, usize)>> {
        let (first, _) = self.peek_at(0)?.clone();
        match first {
            Tok::Ident(name) if name == "field" && self.peek_at(1)?.0 == Tok::LParen => {
                if let Tok::Str(field_name) = self.peek_at(2)?.0.clone() {
                    if self.peek_at(3)?.0 == Tok::RParen {
                        return Ok(Some((field_name, 4)));
                    }
                }
                Ok(None)
            }
            Tok::Ident(name) if !KEYWORDS.contains(&name.as_str()) => {
                if FUNCTIONS.contains(&name.as_str()) && self.peek_at(1)?.0 == Tok::LParen {
                    Ok(None)
                } else {
                    Ok(Some((name, 1)))
                }
            }
            _ => Ok(None),
        }
    }

    /// Category match/equality if the upcoming tokens form one.
    fn try_category(&mut self) -> Result<Option<PExpr>> {
        let Some((field_name, span)) = self.category_field_lookahead()? else {
            return Ok(None);
        };
        let (op, op_pos) = self.peek_at(span)?.clone();
        match op {
            Tok::EqEq | Tok::NotEq => {
                let Tok::Str(label) = self.peek_at(span + 1)?.0.clone() else {
                    return Ok(None);
                };
                for _ in 0..span + 2 {
                    self.bump()?;
                }
                let eq = self.leaf(
                    op_pos,
                    Expr::CategoryEq {
                        field: field_name,
                        label,
                    },
                )?;
                let result = if op == Tok::NotEq {
                    self.unary(op_pos, |expr| Expr::Not { expr }, eq)?
                } else {
                    eq
                };
                Ok(Some(self.reject_chained(result)?))
            }
            Tok::Ident(word) if word == "in" => {
                for _ in 0..span + 1 {
                    self.bump()?;
                }
                let param = self.expect_param("category match")?;
                let result = self.leaf(
                    op_pos,
                    Expr::CategoryMatch {
                        field: field_name,
                        param,
                    },
                )?;
                Ok(Some(self.reject_chained(result)?))
            }
            _ => Ok(None),
        }
    }

    fn reject_chained(&mut self, result: PExpr) -> Result<PExpr> {
        let (tok, pos) = self.peek()?.clone();
        if matches!(
            tok,
            Tok::EqEq | Tok::NotEq | Tok::Lt | Tok::Le | Tok::Gt | Tok::Ge
        ) || tok.is_keyword("in")
        {
            return Err(err_at(
                pos,
                "comparisons do not chain; write 'a < b and b < c'",
            ));
        }
        Ok(result)
    }

    fn expect_param(&mut self, what: &str) -> Result<String> {
        let (tok, pos) = self.bump()?;
        if tok != Tok::Dollar {
            return Err(err_at(
                pos,
                format!("{what} needs a $parameter, found {}", tok.describe()),
            ));
        }
        self.expect_ident("parameter name")
    }

    fn primary(&mut self) -> Result<PExpr> {
        let (tok, pos) = self.peek()?.clone();
        match tok {
            Tok::Number(value, _) => {
                self.bump()?;
                self.leaf(pos, Expr::Const { value })
            }
            Tok::Str(_) => Err(err_at(
                pos,
                "a string label belongs after a field: field == \"label\" (field first)",
            )),
            Tok::Dollar => {
                self.bump()?;
                let name = self.expect_ident("parameter name")?;
                self.leaf(pos, Expr::Param { name })
            }
            Tok::LParen => {
                self.bump()?;
                self.enter(pos)?;
                let inner = self.expr();
                let result = inner.and_then(|inner| {
                    self.expect(&Tok::RParen, "')'")?;
                    Ok(inner)
                });
                self.leave();
                result
            }
            Tok::Ident(name) => {
                if name == "inf" || name == "nan" || name == "infinity" {
                    return Err(err_at(
                        pos,
                        "douil has no inf/nan literal; constants must be finite",
                    ));
                }
                if name == "true" || name == "false" {
                    return Err(err_at(
                        pos,
                        "douil has no boolean literal; use a Bool field, a comparison, or 'if cond then 1 else 0' in a term",
                    ));
                }
                if name == "if" {
                    return Err(err_at(
                        pos,
                        "'if' cannot be an operand or a bare condition here; parenthesize it",
                    ));
                }
                if KEYWORDS.contains(&name.as_str()) {
                    return Err(err_at(
                        pos,
                        format!("keyword '{name}' cannot be used as a field name"),
                    ));
                }
                if self.peek_at(1)?.0 == Tok::LParen {
                    if FUNCTIONS.contains(&name.as_str()) {
                        return self.func_call(&name, pos);
                    }
                    return Err(err_at(
                        pos,
                        format!("unknown function '{}'", sanitize(&name)),
                    ));
                }
                self.bump()?;
                self.leaf(pos, Expr::Field { name })
            }
            other => Err(err_at(
                pos,
                format!("expected expression, found {}", other.describe()),
            )),
        }
    }

    /// A field argument: bare identifier or `field("...")`.
    fn field_argument(&mut self, what: &str) -> Result<String> {
        let (tok, pos) = self.peek()?.clone();
        if matches!(&tok, Tok::Ident(n) if n == "field") && self.peek_at(1)?.0 == Tok::LParen {
            self.bump()?;
            self.bump()?;
            let name = self.expect_string("field name")?;
            self.expect(&Tok::RParen, "')'")?;
            return Ok(name);
        }
        match tok {
            Tok::Ident(name) if !KEYWORDS.contains(&name.as_str()) => {
                self.bump()?;
                Ok(name)
            }
            other => Err(err_at(
                pos,
                format!("{what} takes a bare field name, found {}", other.describe()),
            )),
        }
    }

    fn func_call(&mut self, name: &str, pos: Pos) -> Result<PExpr> {
        self.bump()?; // name
        self.bump()?; // (
        self.enter(pos)?;
        let result = (|| -> Result<PExpr> {
            let result = match name {
                "field" => {
                    let field_name = self.expect_string("field name")?;
                    self.leaf(pos, Expr::Field { name: field_name })?
                }
                "is_missing" => {
                    let field_name = self.field_argument("is_missing")?;
                    self.leaf(pos, Expr::IsMissing { field: field_name })?
                }
                "abs" => {
                    let inner = self.expr()?;
                    self.unary(pos, |expr| Expr::Abs { expr }, inner)?
                }
                "log1p" => {
                    let inner = self.expr()?;
                    self.unary(pos, |expr| Expr::Log1p { expr }, inner)?
                }
                "min" | "max" => {
                    let left = self.expr()?;
                    self.expect(&Tok::Comma, "','")?;
                    let right = self.expr()?;
                    if name == "min" {
                        self.binary(pos, |l, r| Expr::Min { left: l, right: r }, left, right)?
                    } else {
                        self.binary(pos, |l, r| Expr::Max { left: l, right: r }, left, right)?
                    }
                }
                "clamp" => {
                    let inner = self.expr()?;
                    self.expect(&Tok::Comma, "','")?;
                    let lo = self.signed_number("clamp lower bound")?;
                    self.expect(&Tok::Comma, "','")?;
                    let hi = self.signed_number("clamp upper bound")?;
                    let depth = inner.depth + 1;
                    self.node(
                        pos,
                        Expr::Clamp {
                            expr: Box::new(inner.expr),
                            lo,
                            hi,
                        },
                        depth,
                    )?
                }
                "saturate" => {
                    let inner = self.expr()?;
                    self.expect(&Tok::Comma, "','")?;
                    let scale = self.signed_number("saturate scale")?;
                    let depth = inner.depth + 1;
                    self.node(
                        pos,
                        Expr::Saturate {
                            expr: Box::new(inner.expr),
                            scale,
                        },
                        depth,
                    )?
                }
                "decay" => {
                    let inner = self.expr()?;
                    self.expect(&Tok::Comma, "','")?;
                    let half_life_hours = self.signed_number("decay half-life")?;
                    let depth = inner.depth + 1;
                    self.node(
                        pos,
                        Expr::Decay {
                            expr: Box::new(inner.expr),
                            half_life_hours,
                        },
                        depth,
                    )?
                }
                "recency" => {
                    let field_name = self.field_argument("recency")?;
                    self.expect(&Tok::Comma, "','")?;
                    let now_param = self.expect_param("recency")?;
                    self.expect(&Tok::Comma, "','")?;
                    let half_life_hours = self.signed_number("recency half-life")?;
                    self.leaf(
                        pos,
                        Expr::Recency {
                            field: field_name,
                            now_param,
                            half_life_hours,
                        },
                    )?
                }
                _ => unreachable!("func_call only called for known functions"),
            };
            self.expect(&Tok::RParen, "')'")?;
            Ok(result)
        })();
        self.leave();
        result
    }
}
